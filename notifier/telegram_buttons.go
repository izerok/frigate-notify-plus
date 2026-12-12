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
//   fn1:a:<review_id>     acknowledge the review
//   fn1:u:<review_id>     mark the review useful (feedback, v0.4.0 WS-B)
//   fn1:f:<review_id>     mark the review a false alarm (feedback)
//   fn1:m:c:30m:<camera>  snooze camera 30 minutes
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
// summaries), or the camera name cannot fit the callback_data budget. The
// button set comes from the unified action model: the profile's
// action_buttons, or the classic silence set when unconfigured.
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
	kinds := dropDisabledFeedbackKinds(actionButtonsFor(profile.ActionButtons, DefaultTelegramButtons, 4))
	custom := len(profile.ActionButtons) > 0
	var buttons []tgbotapi.InlineKeyboardButton
	for _, kind := range kinds {
		text, data, ok := telegramActionButton(kind, camera, event.Extra.ReviewID)
		if !ok {
			continue // e.g. ack without a review id
		}
		btn, fits := telegramButton(text, data)
		if !fits {
			if !custom {
				// Classic set: an over-long camera name degrades to
				// no keyboard at all, as before.
				log.Warn().Str("camera", camera).Msg("Camera name too long for Telegram button callback_data; sending without buttons")
				return nil
			}
			continue
		}
		buttons = append(buttons, btn)
	}
	if len(buttons) == 0 {
		return nil
	}
	var rows [][]tgbotapi.InlineKeyboardButton
	for i := 0; i < len(buttons); i += 2 {
		end := i + 2
		if end > len(buttons) {
			end = len(buttons)
		}
		rows = append(rows, tgbotapi.NewInlineKeyboardRow(buttons[i:end]...))
	}
	markup := tgbotapi.NewInlineKeyboardMarkup(rows...)
	return &markup
}

// telegramActionButton maps one action kind to its fn1: button. The
// encodings are the pre-WS-B ones where they existed, so buttons on
// old messages keep working.
func telegramActionButton(kind, camera, reviewID string) (text, data string, ok bool) {
	switch kind {
	case ActionAck:
		if reviewID == "" {
			return "", "", false
		}
		if IsAcked(reviewID) {
			return "✓ 已确认", "fn1:a:" + reviewID, true
		}
		return actionLabel(kind), "fn1:a:" + reviewID, true
	case ActionSnooze:
		return actionLabel(kind), "fn1:m:c:30m:" + camera, true
	case ActionSilence:
		return actionLabel(kind), "fn1:m:c:1h:" + camera, true
	case ActionSilenceMorning:
		return actionLabel(kind), "fn1:m:c:am:" + camera, true
	case ActionSilenceAll:
		return actionLabel(kind), "fn1:m:g:1h", true
	case ActionRestore:
		return actionLabel(kind), "fn1:r:c:" + camera, true
	case ActionUseful, ActionFalseAlarm:
		if reviewID == "" {
			return "", "", false
		}
		code := "u"
		if kind == ActionFalseAlarm {
			code = "f"
		}
		if rec, ok := FeedbackFor(reviewID); ok && rec.Verdict == kind {
			return "✓ " + actionLabel(kind), "fn1:" + code + ":" + reviewID, true
		}
		return actionLabel(kind), "fn1:" + code + ":" + reviewID, true
	}
	return "", "", false
}

// telegramKeyboardForCamera renders the classic keyboard from current
// mute state, for post-tap keyboard swaps where the profile's button
// set is not known.
func telegramKeyboardForCamera(camera string) *tgbotapi.InlineKeyboardMarkup {
	if camera == "" {
		// Post-tap swap for a global silence: the message's camera is
		// unknown, but the state/restore form needs none.
		if muted, until := GlobalMuted(); muted {
			btn, ok := telegramButton("🔇 全部已静默至 "+until.Format("15:04")+" · 点此恢复", "fn1:r:g")
			if !ok {
				return nil
			}
			markup := tgbotapi.NewInlineKeyboardMarkup(tgbotapi.NewInlineKeyboardRow(btn))
			return &markup
		}
		return nil
	}
	return telegramKeyboard(models.Telegram{ButtonsEnabled: true}, models.Event{Camera: camera})
}

// telegramCallback is one parsed, validated button tap.
type telegramCallback struct {
	action   string // "m" mute, "r" restore, "a" ack, "u"/"f" feedback, "t" test
	scope    string // "c" camera, "g" global (empty for test/ack)
	dur      string // "30m", "1h", "am" (mute only)
	camera   string // camera scope only
	reviewID string // ack only
	testTo   string // test only: the state the button toggles to ("0"/"1")
}

// toAction maps a parsed tap onto the unified action model.
func (cb telegramCallback) toAction() (Action, bool) {
	switch cb.action {
	case "a":
		return Action{Kind: ActionAck, ReviewID: cb.reviewID}, true
	case "u":
		return Action{Kind: ActionUseful, ReviewID: cb.reviewID}, true
	case "f":
		return Action{Kind: ActionFalseAlarm, ReviewID: cb.reviewID}, true
	case "m":
		switch {
		case cb.scope == "g":
			return Action{Kind: ActionSilenceAll}, true
		case cb.dur == "30m":
			return Action{Kind: ActionSnooze, Camera: cb.camera}, true
		case cb.dur == "am":
			return Action{Kind: ActionSilenceMorning, Camera: cb.camera}, true
		default:
			return Action{Kind: ActionSilence, Camera: cb.camera}, true
		}
	case "r":
		if cb.scope == "g" {
			return Action{Kind: ActionRestore}, true
		}
		return Action{Kind: ActionRestore, Camera: cb.camera}, true
	}
	return Action{}, false
}

func parseTelegramCallback(data string) (telegramCallback, error) {
	parts := strings.Split(data, ":")
	if len(parts) < 2 || parts[0] != "fn1" {
		return telegramCallback{}, fmt.Errorf("unknown callback")
	}
	switch parts[1] {
	case "u", "f":
		if len(parts) < 3 {
			return telegramCallback{}, fmt.Errorf("bad feedback callback")
		}
		reviewID := strings.Join(parts[2:], ":")
		if reviewID == "" {
			return telegramCallback{}, fmt.Errorf("empty review id")
		}
		return telegramCallback{action: parts[1], reviewID: reviewID}, nil
	case "a":
		if len(parts) < 3 {
			return telegramCallback{}, fmt.Errorf("bad ack callback")
		}
		reviewID := strings.Join(parts[2:], ":")
		if reviewID == "" {
			return telegramCallback{}, fmt.Errorf("empty review id")
		}
		return telegramCallback{action: "a", reviewID: reviewID}, nil
	case "t":
		if len(parts) != 3 || (parts[2] != "0" && parts[2] != "1") {
			return telegramCallback{}, fmt.Errorf("bad test callback")
		}
		return telegramCallback{action: "t", testTo: parts[2]}, nil
	case "m":
		if len(parts) >= 4 && parts[2] == "g" && parts[3] == "1h" && len(parts) == 4 {
			return telegramCallback{action: "m", scope: "g", dur: "1h"}, nil
		}
		if len(parts) >= 5 && parts[2] == "c" && (parts[3] == "30m" || parts[3] == "1h" || parts[3] == "am") {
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

// applyTelegramCallback executes one validated tap through the unified
// action model (ApplyAction: mute layer, ack store, ledger) and returns
// the toast text plus the keyboard the tapped message should show
// afterwards (nil = leave the keyboard as-is).
func applyTelegramCallback(cb telegramCallback) (string, *tgbotapi.InlineKeyboardMarkup) {
	if cb.action == "t" {
		// Path check only: never mutes. The label alternates so the
		// editMessageReplyMarkup round trip is visible.
		next, label := "1", "✓ 按钮通路正常 · 再点一次"
		if cb.testTo == "1" {
			next, label = "0", "测试按钮 · 点此验证通路"
		}
		btn, _ := telegramButton(label, "fn1:t:"+next)
		markup := tgbotapi.NewInlineKeyboardMarkup(tgbotapi.NewInlineKeyboardRow(btn))
		return "测试通知：按钮通路正常（不会真的静默）", &markup
	}
	action, ok := cb.toAction()
	if !ok {
		return "未知操作", nil
	}
	res, err := ApplyAction(action, "telegram")
	if err != nil {
		return "操作失败：" + err.Error(), nil
	}
	switch action.Kind {
	case ActionUseful, ActionFalseAlarm:
		// Swap to the two feedback buttons with the current verdict
		// checked, so a mis-tap can be corrected in place.
		var row []tgbotapi.InlineKeyboardButton
		for _, k := range []string{ActionUseful, ActionFalseAlarm} {
			text, data, ok := telegramActionButton(k, cb.camera, cb.reviewID)
			if !ok {
				continue
			}
			if btn, fits := telegramButton(text, data); fits {
				row = append(row, btn)
			}
		}
		var markup *tgbotapi.InlineKeyboardMarkup
		if len(row) > 0 {
			m := tgbotapi.NewInlineKeyboardMarkup(tgbotapi.NewInlineKeyboardRow(row...))
			markup = &m
		}
		if res.Already {
			return "已经标为" + actionLabel(action.Kind) + "了", markup
		}
		return "已标记为" + actionLabel(action.Kind) + "，计入噪音报告", markup
	case ActionAck:
		btn, _ := telegramButton("✓ 已确认", "fn1:a:"+cb.reviewID)
		markup := tgbotapi.NewInlineKeyboardMarkup(tgbotapi.NewInlineKeyboardRow(btn))
		if res.Already {
			return "已经确认过了", &markup
		}
		return "已确认，不再升级提醒", &markup
	case ActionSilenceAll:
		return "全部通知已静默至 " + res.MutedUntil.Format("15:04"), telegramKeyboardForCamera("")
	case ActionSnooze, ActionSilence, ActionSilenceMorning:
		return cb.camera + " 已静默至 " + res.MutedUntil.Format("15:04"), telegramKeyboardForCamera(cb.camera)
	case ActionRestore:
		if cb.scope == "g" {
			// The tapped message's camera is unknown here; render a
			// neutral state button. The next notification carries the
			// full action set again.
			btn, _ := telegramButton("✓ 全部通知已恢复", "fn1:r:g")
			markup := tgbotapi.NewInlineKeyboardMarkup(tgbotapi.NewInlineKeyboardRow(btn))
			return "全部通知已恢复", &markup
		}
		return cb.camera + " 已恢复通知", telegramKeyboardForCamera(cb.camera)
	}
	return "未知操作", nil
}
