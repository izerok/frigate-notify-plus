package notifier

import (
	"bytes"
	"fmt"
	"html"
	"io"
	"strconv"
	"strings"
	"unicode/utf8"

	"github.com/rs/zerolog/log"

	tgbotapi "github.com/OvyFlash/telegram-bot-api"
	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
	"github.com/izerok/frigate-notify-plus/util/proxyx"
)

// telegramDefaultClipMaxSizeMB matches Telegram's cloud Bot API upload limit and
// is used when a profile does not configure clip_max_size.
const telegramDefaultClipMaxSizeMB = 50

// telegramCaptionMaxChars is the Bot API limit for media captions
// ("0-1024 characters after entities parsing").
const telegramCaptionMaxChars = 1024

// newTelegramBot constructs the Telegram bot client for one profile. It
// is a package-level seam so tests can point the bot at a mock Bot API
// server instead of api.telegram.org. The bot always gets a proxy-aware
// HTTP client: an empty setting preserves the environment's proxy
// behaviour (what the plain constructor did), a URL routes the calls
// through it, and "direct" really disables proxies — a conditional
// injection would leave "direct" profiles on the library client, which
// still honours HTTP(S)_PROXY.
var newTelegramBot = func(profile models.Telegram) (*tgbotapi.BotAPI, error) {
	return tgbotapi.NewBotAPIWithClient(profile.Token, tgbotapi.APIEndpoint, proxyx.Client(profile.Proxy, 0, false))
}

// telegramClipMaxBytes returns the configured clip size limit in bytes, falling
// back to the default when the profile leaves clip_max_size unset (<= 0).
func telegramClipMaxBytes(profile models.Telegram) int64 {
	max := profile.ClipMaxSize
	if max <= 0 {
		max = telegramDefaultClipMaxSizeMB
	}
	return int64(max) * 1024 * 1024
}

// appendTelegramObservations appends GenAI observations as HTML-escaped bullet
// lines, ahead of a trailing "Links:" line when present, adding only as many as
// keep the message within limit characters (counted including HTML tags).
func appendTelegramObservations(message string, observations []string, limit int) string {
	if len(observations) == 0 {
		return message
	}

	const separator = "\n\n"
	budget := limit - utf8.RuneCountInString(message) - utf8.RuneCountInString(separator)
	var lines []string
	for _, observation := range observations {
		observation = strings.TrimSpace(observation)
		if observation == "" {
			continue
		}
		line := "• " + html.EscapeString(observation)
		cost := utf8.RuneCountInString(line) + 1 // newline between bullets
		if cost > budget {
			break
		}
		budget -= cost
		lines = append(lines, line)
	}
	if len(lines) == 0 {
		return message
	}
	block := strings.Join(lines, "\n")

	if i := strings.LastIndex(message, "\nLinks: "); i >= 0 {
		head := strings.TrimRight(message[:i], "\n")
		return head + separator + block + separator + message[i+1:]
	}
	return strings.TrimRight(message, "\n") + separator + block
}

// SendTelegramMessage sends alert through Telegram to individual users
func SendTelegramMessage(event models.Event, snapshot io.Reader, provider notifMeta) DeliveryResult {
	profile := config.ConfigData.Alerts.Telegram[provider.index]

	// Build notification
	var message string
	if profile.Template != "" {
		message = renderMessage(profile.Template, event, "message", "Telegram")
	} else {
		message = renderMessage("html", event, "message", "Telegram")
		message = strings.ReplaceAll(message, "<br />", "")
		// GenAI updates edit the already-delivered message, so there is room to
		// append Frigate's chronological observations as a short timeline.
		if event.Extra.IsGenAIUpdate {
			message = appendTelegramObservations(message, event.Extra.GenAIObservations, telegramCaptionMaxChars)
		}
	}

	bot, err := newTelegramBot(profile)
	if err != nil {
		log.Warn().
			Str("event_id", event.ID).
			Str("review_id", event.Extra.ReviewID).
			Str("provider", "Telegram").
			Int("provider_id", provider.index).
			Err(err).
			Msg("Unable to send alert")
		return deliveryFailure(err.Error())
	}

	// Silent delivery applies only to events carrying GenAI data, at the
	// threat level's configured silent flag.
	silent := telegramSilent(event)

	providerKey := fmt.Sprintf("telegram:%d", provider.index)

	// If this is a GenAI update, try to edit the existing message
	if event.Extra.IsGenAIUpdate && event.Extra.ReviewID != "" && NotifCacheGet != nil {
		cachedMsgID := NotifCacheGet(event.Extra.ReviewID, providerKey)
		if cachedMsgID != "" {
			msgID, _ := strconv.Atoi(cachedMsgID)
			if msgID != 0 {
				editMsg := tgbotapi.NewEditMessageCaption(profile.ChatID, msgID, message)
				editMsg.ParseMode = "HTML"
				// Omitting reply_markup on an edit deletes the inline
				// keyboard; re-send it computed from current mute state.
				editMsg.ReplyMarkup = telegramKeyboard(profile, event)
				_, err = bot.Send(editMsg)
				if err != nil {
					log.Warn().
						Str("event_id", event.ID).
						Str("review_id", event.Extra.ReviewID).
						Str("provider", "Telegram").
						Int("provider_id", provider.index).
						Err(err).
						Msg("Unable to edit alert, sending new message")
				} else {
					log.Info().
						Str("event_id", event.ID).
						Str("review_id", event.Extra.ReviewID).
						Str("provider", "Telegram").
						Int("provider_id", provider.index).
						Msg("Alert updated (GenAI)")
					return deliverySuccess()
				}
			}
		}
	}

	// Snapshot-first flow: deliver the snapshot immediately, then upgrade the
	// same message to the video clip once it is available & within size limit
	if profile.SendClipAfterSnapshot {
		return sendTelegramSnapshotThenClip(bot, profile, event, snapshot, message, provider)
	}
	// Collect event clip if available & configured
	var clip io.Reader
	if event.HasClip && profile.SendClip {
		clip = GetClip(event)
		if clip != nil && profile.ClipTranscode {
			clip = transcodeTelegramClip(clip, event, profile, provider)
		}
		if clip == nil {
			event.HasClip = false
		}
	}

	keyboard := telegramKeyboard(profile, event)
	var response tgbotapi.Message
	if event.HasClip && profile.SendClip {
		msg := tgbotapi.NewVideo(profile.ChatID, tgbotapi.FileReader{Name: "Clip", Reader: clip})
		if profile.MessageThreadID != 0 {
			msg.MessageThreadID = profile.MessageThreadID
		}
		msg.Caption = message
		msg.ParseMode = "HTML"
		msg.DisableNotification = silent
		msg.ReplyMarkup = keyboard
		response, err = bot.Send(msg)
	} else if event.HasSnapshot {
		// Attach & send snapshot
		msg := tgbotapi.NewPhoto(profile.ChatID, tgbotapi.FileReader{Name: "Snapshot", Reader: snapshot})
		if profile.MessageThreadID != 0 {
			msg.MessageThreadID = profile.MessageThreadID
		}
		msg.Caption = message
		msg.ParseMode = "HTML"
		msg.DisableNotification = silent
		msg.ReplyMarkup = keyboard
		response, err = bot.Send(msg)
	} else {
		// Send plain text message if no snapshot available
		msg := tgbotapi.NewMessage(profile.ChatID, message)
		if profile.MessageThreadID != 0 {
			msg.MessageThreadID = profile.MessageThreadID
		}
		msg.ParseMode = "HTML"
		msg.DisableNotification = silent
		msg.ReplyMarkup = keyboard
		response, err = bot.Send(msg)
	}
	log.Trace().
		Interface("content", response).
		Int("provider_id", provider.index).
		Msg("Send Telegram Alert")
	if err != nil {
		log.Warn().
			Str("event_id", event.ID).
			Str("review_id", event.Extra.ReviewID).
			Str("provider", "Telegram").
			Int("provider_id", provider.index).
			Err(err).
			Msg("Unable to send alert")
		return deliveryFailure(err.Error())
	}

	// Cache message ID for potential GenAI update edits
	if event.Extra.ReviewID != "" && NotifCacheSet != nil {
		NotifCacheSet(event.Extra.ReviewID, providerKey, strconv.Itoa(response.MessageID))
	}

	log.Info().
		Str("event_id", event.ID).
		Str("review_id", event.Extra.ReviewID).
		Str("provider", "Telegram").
		Int("provider_id", provider.index).
		Msg("Alert sent")
	return deliverySuccess()
}

// sendTelegramSnapshotThenClip delivers the snapshot (or a plain text message if
// no snapshot is available) right away, then downloads the event clip and, if it
// is within the configured size limit, replaces the snapshot in-place with the
// video via editMessageMedia. The fast snapshot is always kept on any clip
// failure, so the user never ends up with no notification.
func sendTelegramSnapshotThenClip(bot *tgbotapi.BotAPI, profile models.Telegram, event models.Event, snapshot io.Reader, message string, provider notifMeta) DeliveryResult {
	// Silent delivery applies only to events carrying GenAI data, at the
	// threat level's configured silent flag.
	silent := telegramSilent(event)
	keyboard := telegramKeyboard(profile, event)

	// 1. Send snapshot immediately (fall back to text when none is available)
	var sent tgbotapi.Message
	var err error
	if event.HasSnapshot {
		msg := tgbotapi.NewPhoto(profile.ChatID, tgbotapi.FileReader{Name: "Snapshot", Reader: snapshot})
		if profile.MessageThreadID != 0 {
			msg.MessageThreadID = profile.MessageThreadID
		}
		msg.Caption = message
		msg.ParseMode = "HTML"
		msg.DisableNotification = silent
		msg.ReplyMarkup = keyboard
		sent, err = bot.Send(msg)
	} else {
		msg := tgbotapi.NewMessage(profile.ChatID, message)
		if profile.MessageThreadID != 0 {
			msg.MessageThreadID = profile.MessageThreadID
		}
		msg.ParseMode = "HTML"
		msg.DisableNotification = silent
		msg.ReplyMarkup = keyboard
		sent, err = bot.Send(msg)
	}
	if err != nil {
		log.Warn().
			Str("event_id", event.ID).
			Str("review_id", event.Extra.ReviewID).
			Str("provider", "Telegram").
			Int("provider_id", provider.index).
			Err(err).
			Msg("Unable to send alert")
		return deliveryFailure(err.Error())
	}
	log.Info().
		Str("event_id", event.ID).
		Str("review_id", event.Extra.ReviewID).
		Str("provider", "Telegram").
		Int("provider_id", provider.index).
		Msg("Alert sent")

	// Cache the message ID so a later GenAI update can edit this message.
	// editMessageMedia preserves the message ID, so this stays valid even after
	// the snapshot is upgraded to video below.
	if event.Extra.ReviewID != "" && NotifCacheSet != nil {
		NotifCacheSet(event.Extra.ReviewID, fmt.Sprintf("telegram:%d", provider.index), strconv.Itoa(sent.MessageID))
	}

	// Nothing to upgrade to if there is no clip for this event
	if !event.HasClip {
		return deliverySuccess()
	}

	// 2. Download the clip (may block while Frigate finishes processing it)
	clip := GetClip(event)
	if clip == nil {
		log.Info().
			Str("event_id", event.ID).
			Str("review_id", event.Extra.ReviewID).
			Str("provider", "Telegram").
			Int("provider_id", provider.index).
			Msg("Clip unavailable, keeping snapshot")
		return deliverySuccess()
	}
	if profile.ClipTranscode {
		if clip = transcodeTelegramClip(clip, event, profile, provider); clip == nil {
			return deliverySuccess()
		}
	}
	clipBytes, err := io.ReadAll(clip)
	if err != nil || len(clipBytes) == 0 {
		log.Warn().
			Str("event_id", event.ID).
			Str("review_id", event.Extra.ReviewID).
			Str("provider", "Telegram").
			Int("provider_id", provider.index).
			Err(err).
			Msg("Could not read clip, keeping snapshot")
		return deliverySuccess()
	}

	// 3. Enforce the upload size limit
	maxBytes := telegramClipMaxBytes(profile)
	if int64(len(clipBytes)) > maxBytes {
		log.Info().
			Str("event_id", event.ID).
			Str("review_id", event.Extra.ReviewID).
			Str("provider", "Telegram").
			Int("provider_id", provider.index).
			Int("clip_bytes", len(clipBytes)).
			Int64("max_bytes", maxBytes).
			Msg("Clip exceeds size limit, keeping snapshot")
		return deliverySuccess()
	}

	// 4a. Without a snapshot there is no media message to edit, so send the clip
	// as a new message instead
	if !event.HasSnapshot {
		msg := tgbotapi.NewVideo(profile.ChatID, tgbotapi.FileReader{Name: "Clip", Reader: bytes.NewReader(clipBytes)})
		if profile.MessageThreadID != 0 {
			msg.MessageThreadID = profile.MessageThreadID
		}
		msg.Caption = message
		msg.ParseMode = "HTML"
		msg.SupportsStreaming = true
		msg.DisableNotification = silent
		msg.ReplyMarkup = telegramKeyboard(profile, event)
		if _, err := bot.Send(msg); err != nil {
			log.Warn().
				Str("event_id", event.ID).
				Str("review_id", event.Extra.ReviewID).
				Str("provider", "Telegram").
				Int("provider_id", provider.index).
				Err(err).
				Msg("Unable to send clip")
			return deliverySuccess()
		}
		log.Info().
			Str("event_id", event.ID).
			Str("review_id", event.Extra.ReviewID).
			Str("provider", "Telegram").
			Int("provider_id", provider.index).
			Msg("Clip sent")
		return deliverySuccess()
	}

	// 4b. Replace the snapshot photo with the video clip in-place
	media := tgbotapi.NewInputMediaVideo(tgbotapi.FileReader{Name: "Clip", Reader: bytes.NewReader(clipBytes)})
	media.Caption = message
	media.ParseMode = "HTML"
	media.SupportsStreaming = true
	edit := tgbotapi.NewEditMessageMedia(profile.ChatID, sent.MessageID, &media)
	// Omitting reply_markup on an edit deletes the inline keyboard;
	// re-send it computed from current mute state.
	edit.ReplyMarkup = telegramKeyboard(profile, event)
	if _, err := bot.Send(edit); err != nil {
		// Snapshot was already delivered, so this is not a full notification
		// failure - just log and keep the snapshot
		log.Warn().
			Str("event_id", event.ID).
			Str("review_id", event.Extra.ReviewID).
			Str("provider", "Telegram").
			Int("provider_id", provider.index).
			Err(err).
			Msg("Unable to replace snapshot with clip, keeping snapshot")
		return deliverySuccess()
	}
	log.Info().
		Str("event_id", event.ID).
		Str("review_id", event.Extra.ReviewID).
		Str("provider", "Telegram").
		Int("provider_id", provider.index).
		Int("clip_bytes", len(clipBytes)).
		Msg("Snapshot replaced with clip")
	return deliverySuccess()
}
