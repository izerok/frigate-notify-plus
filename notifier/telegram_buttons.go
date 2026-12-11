package notifier

import (
	"fmt"
	"strings"
	"time"

	tgbotapi "github.com/OvyFlash/telegram-bot-api"
	"github.com/rs/zerolog/log"

	"github.com/izerok/frigate-notify-plus/models"
)

// Telegram inline silence buttons (v0.2.0 WS-B).
//
// Every notification from a buttons-enabled profile carries an inline
// keyboard: [静默 1 小时] [静默到明早] / [全部静默 1 小时]. Tapping applies
// a timed mute (per-camera mute, or the global timed-mute layer — never
// the HomeKit/MQTT control switches) and the keyboard is swapped in place
// to its state form [已静默至 HH:MM · 点此恢复]. The keyboard is always
// computed from the CURRENT mute state at send/edit time, never remembered
// per message, so GenAI caption edits and clip replacements (which must
// re-send reply_markup or Telegram silently deletes the keyboard) render
// the correct state even if the user tapped mute in between, and a restart
// loses nothing.
//
// callback_data is compact ASCII, hard-capped by Telegram at 64 bytes:
//   fn1:m:c:1h:<camera>   mute camera 1 hour
//   fn1:m:c:am:<camera>   mute camera until tomorrow morning (07:00 local)
//   fn1:m:g:1h            mute everything 1 hour
//   fn1:r:c:<camera>      restore camera
//   fn1:r:g               restore everything
//   fn1:t:0 / fn1:t:1     test-notification path check (alternating label)
// A camera name too long to fit degrades to no keyboard at all — buttons
// must never break the notification itself (an over-long callback_data
// fails the whole send with BUTTON_DATA_INVALID).

const telegramCallbackMaxBytes = 64

// telegramMuteUntilMorning is the local time "静默到明早" mutes until.
const telegramMuteMorningHour = 7

// muteUntilMorning returns the next 07:00 local time strictly after now
// (today's if it is still ahead, else tomorrow's).
func muteUntilMorning(now time.Time) time.Time {
	t := time.Date(now.Year(), now.Month(), now.Day(), telegramMuteMorningHour, 0, 0, 0, now.Location())
	if !t.After(now) {
		t = t.AddDate(0, 0, 1)
	}
	return t
}

func telegramButton(text, data string) (tgbotapi.InlineKeyboardButton, bool) {
	if len(data) > telegramCallbackMaxBytes {
		return tgbotapi.InlineKeyboardButton{}, false
	}
	return tgbotapi.NewInlineKeyboardButtonData(text, data), true
}

// telegramKeyboard builds the inline keyboard for one notification, or nil
// when buttons are off for the profile, the event has no camera (scheduled
// summaries), or the camera name cannot fit the callback_data budget.
func telegramKeyboard(profile models.Telegram, event models.Event) *tgbotapi.InlineKeyboardMarkup {
	if !profile.ButtonsEnabled {
		return nil
	}
	if event.Extra.IsTest {
		btn, ok := telegramButton("测试按钮 · 点此验证通路", "fn1:t:0")
		if !ok {
			return nil
		}
		markup := tgbotapi.NewInlineKeyboardMarkup(tgbotapi.NewInlineKeyboardRow(btn))
		return &markup
	}
	camera := event.Camera
	if camera == "" {
		return nil // summaries and other camera-less events carry no buttons
	}
	return telegramKeyboardForCamera(camera)
}

// telegramKeyboardForCamera renders the keyboard from current mute state:
// the state/restore form while a mute covering this camera is active
// (global wins over per-camera), else the three silence actions.
func telegramKeyboardForCamera(camera string) *tgbotapi.InlineKeyboardMarkup {
	if muted, until := GlobalMuted(); muted {
		btn, ok := telegramButton("🔇 全部已静默至 "+until.Format("15:04")+" · 点此恢复", "fn1:r:g")
		if !ok {
			return nil
		}
		markup := tgbotapi.NewInlineKeyboardMarkup(tgbotapi.NewInlineKeyboardRow(btn))
		return &markup
	}
	if muted, until := IsMuted(camera); muted {
		btn, ok := telegramButton("🔇 已静默至 "+until.Format("15:04")+" · 点此恢复", "fn1:r:c:"+camera)
		if !ok {
			return nil
		}
		markup := tgbotapi.NewInlineKeyboardMarkup(tgbotapi.NewInlineKeyboardRow(btn))
		return &markup
	}
	hour, ok1 := telegramButton("静默 1 小时", "fn1:m:c:1h:"+camera)
	morning, ok2 := telegramButton("静默到明早", "fn1:m:c:am:"+camera)
	all, ok3 := telegramButton("全部静默 1 小时", "fn1:m:g:1h")
	if !ok1 || !ok2 || !ok3 {
		log.Warn().Str("camera", camera).Msg("Camera name too long for Telegram button callback_data; sending without buttons")
		return nil
	}
	markup := tgbotapi.NewInlineKeyboardMarkup(
		tgbotapi.NewInlineKeyboardRow(hour, morning),
		tgbotapi.NewInlineKeyboardRow(all),
	)
	return &markup
}

// telegramCallback is one parsed, validated button tap.
type telegramCallback struct {
	action string // "m" mute, "r" restore, "t" test
	scope  string // "c" camera, "g" global (empty for test)
	dur    string // "1h", "am" (mute only)
	camera string // camera scope only
	testTo string // test only: the state the button toggles to ("0"/"1")
}

func parseTelegramCallback(data string) (telegramCallback, error) {
	parts := strings.Split(data, ":")
	if len(parts) < 2 || parts[0] != "fn1" {
		return telegramCallback{}, fmt.Errorf("unknown callback")
	}
	switch parts[1] {
	case "t":
		if len(parts) != 3 || (parts[2] != "0" && parts[2] != "1") {
			return telegramCallback{}, fmt.Errorf("bad test callback")
		}
		return telegramCallback{action: "t", testTo: parts[2]}, nil
	case "m":
		if len(parts) >= 4 && parts[2] == "g" && parts[3] == "1h" && len(parts) == 4 {
			return telegramCallback{action: "m", scope: "g", dur: "1h"}, nil
		}
		if len(parts) >= 5 && parts[2] == "c" && (parts[3] == "1h" || parts[3] == "am") {
			// Camera names may contain ':'; everything after the dur
			// segment is the name.
			camera := strings.Join(parts[4:], ":")
			if camera == "" {
				return telegramCallback{}, fmt.Errorf("empty camera")
			}
			return telegramCallback{action: "m", scope: "c", dur: parts[3], camera: camera}, nil
		}
		return telegramCallback{}, fmt.Errorf("bad mute callback")
	case "r":
		if len(parts) == 3 && parts[2] == "g" {
			return telegramCallback{action: "r", scope: "g"}, nil
		}
		if len(parts) >= 4 && parts[2] == "c" {
			camera := strings.Join(parts[3:], ":")
			if camera == "" {
				return telegramCallback{}, fmt.Errorf("empty camera")
			}
			return telegramCallback{action: "r", scope: "c", camera: camera}, nil
		}
		return telegramCallback{}, fmt.Errorf("bad restore callback")
	}
	return telegramCallback{}, fmt.Errorf("unknown callback action")
}

// applyTelegramCallback executes one validated tap against the timed-mute
// layer and returns the toast text plus the keyboard the tapped message
// should show afterwards (nil = leave the keyboard as-is).
func applyTelegramCallback(cb telegramCallback) (string, *tgbotapi.InlineKeyboardMarkup) {
	now := time.Now()
	switch cb.action {
	case "t":
		// Path check only: never mutes. The label alternates so the
		// editMessageReplyMarkup round trip is visible.
		next, label := "1", "✓ 按钮通路正常 · 再点一次"
		if cb.testTo == "1" {
			next, label = "0", "测试按钮 · 点此验证通路"
		}
		btn, _ := telegramButton(label, "fn1:t:"+next)
		markup := tgbotapi.NewInlineKeyboardMarkup(tgbotapi.NewInlineKeyboardRow(btn))
		return "测试通知：按钮通路正常（不会真的静默）", &markup
	case "m":
		var until time.Time
		if cb.dur == "am" {
			until = muteUntilMorning(now)
		} else {
			until = now.Add(time.Hour)
		}
		if cb.scope == "g" {
			MuteGlobalUntil(until)
			log.Info().Time("muted_until", until).Msg("Global timed mute set from Telegram button")
			return "全部通知已静默至 " + until.Format("15:04"), telegramKeyboardForCamera("")
		}
		if err := MuteCameraUntil(cb.camera, until); err != nil {
			return "静默失败：" + err.Error(), nil
		}
		log.Info().Str("camera", cb.camera).Time("muted_until", until).Msg("Camera muted from Telegram button")
		return cb.camera + " 已静默至 " + until.Format("15:04"), telegramKeyboardForCamera(cb.camera)
	case "r":
		if cb.scope == "g" {
			UnmuteGlobal()
			log.Info().Msg("Global timed mute cleared from Telegram button")
			// The tapped message's camera is unknown here; render the
			// no-mute action set is impossible without it, so clear to a
			// neutral state button. The next notification carries the
			// full action set again.
			btn, _ := telegramButton("✓ 全部通知已恢复", "fn1:r:g")
			markup := tgbotapi.NewInlineKeyboardMarkup(tgbotapi.NewInlineKeyboardRow(btn))
			return "全部通知已恢复", &markup
		}
		UnmuteCamera(cb.camera)
		log.Info().Str("camera", cb.camera).Msg("Camera unmuted from Telegram button")
		return cb.camera + " 已恢复通知", telegramKeyboardForCamera(cb.camera)
	}
	return "未知操作", nil
}
