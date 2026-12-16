package notifier

import (
	"encoding/json"
	"fmt"
	"strings"

	"github.com/rs/zerolog/log"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
	"github.com/izerok/frigate-notify-plus/util"
)

// gotifyError defines structure of Gotify error messages
type gotifyError struct {
	Error            string `json:"error"`
	ErrorCode        int    `json:"errorCode"`
	ErrorDescription string `json:"errorDescription"`
}

// gotifyPayload defines structure of Gotify push messages
type gotifyPayload struct {
	Message  string `json:"message"`
	Title    string `json:"title,omitempty"`
	Priority int    `json:"priority,omitempty"`
	Extras   struct {
		ClientDisplay struct {
			ContentType string `json:"contentType,omitempty"`
		} `json:"client::display"`
		ClientNotification struct {
			BigImageURL string `json:"bigImageUrl,omitempty"`
			Click       *struct {
				URL string `json:"url"`
			} `json:"click,omitempty"`
		} `json:"client::notification"`
		// ClientAction carries the action buttons (Gotify server
		// >= 3.2.0). Only the Gotify web UI renders them; the Android
		// app ignores the extra, which is harmless.
		ClientAction *struct {
			Buttons []gotifyActionButton `json:"buttons"`
		} `json:"client::action,omitempty"`
	} `json:"extras,omitempty"`
}

// gotifyActionButton is one client::action button: the browser
// executes the HTTP request (no cookies, CORS applies), so the
// callback token travels in a header.
type gotifyActionButton struct {
	Label string `json:"label"`
	HTTP  struct {
		Method  string            `json:"method"`
		URL     string            `json:"url"`
		Headers map[string]string `json:"headers,omitempty"`
	} `json:"http"`
}

// SendGotifyPush forwards alert messages to Gotify push notification server
func SendGotifyPush(event models.Event, provider notifMeta) DeliveryResult {
	profile := config.ConfigData.Alerts.Gotify[provider.index]

	snapshotURL := buildSnapshotURL(event).String()
	snapshotURL = strings.ReplaceAll(snapshotURL, config.ConfigData.Frigate.Server, config.ConfigData.Frigate.PublicURL)

	// Build notification
	var message string
	if profile.Template != "" {
		message = renderMessage(profile.Template, event, "message", "Gotify")
	} else {
		message = renderMessage("markdown", event, "message", "Gotify")
	}

	if event.HasSnapshot {
		message += fmt.Sprintf("\n\n![](%s)", snapshotURL)
	}
	var title string
	if profile.Title != "" {
		title = renderMessage(profile.Title, event, "title", "gotify")
	} else {
		title = renderMessage(config.ConfigData.Alerts.General.Title, event, "title", "gotify")
	}
	payload := gotifyPayload{
		Message:  message,
		Title:    title,
		Priority: gotifyPriority(profile, event),
	}
	payload.Extras.ClientDisplay.ContentType = "text/markdown"
	payload.Extras.ClientNotification.BigImageURL = snapshotURL
	// Tapping the notification opens the review (Android >= 2.0.10
	// honours click.url; other clients ignore it).
	if link := event.Extra.ReviewLink; link != "" {
		click := &struct {
			URL string `json:"url"`
		}{URL: link}
		payload.Extras.ClientNotification.Click = click
	} else if link := event.Extra.EventLink; link != "" {
		click := &struct {
			URL string `json:"url"`
		}{URL: link}
		payload.Extras.ClientNotification.Click = click
	}
	if models.DerefBool(profile.ActionsEnabled, false) && CallbackURL() != "" &&
		event.Camera != "" && !event.Extra.IsTest {
		if buttons := gotifyActionButtons(profile, event); len(buttons) > 0 {
			action := &struct {
				Buttons []gotifyActionButton `json:"buttons"`
			}{Buttons: buttons}
			payload.Extras.ClientAction = action
		}
	}

	data, err := json.Marshal(payload)
	if err != nil {
		log.Warn().
			Str("event_id", event.ID).
			Str("provider", "Gotify").
			Err(err).
			Int("provider_id", provider.index).
			Msg("Unable to send alert")
		return deliveryFailureErr(err)
	}

	// The app token travels in the X-Gotify-Key header, not the URL
	// query, so it stays out of proxy/access logs.
	gotifyURL := fmt.Sprintf("%s/message", strings.TrimRight(profile.Server, "/"))

	header := map[string]string{"Content-Type": "application/json", "X-Gotify-Key": profile.Token}
	response, err := util.HTTPPostProxied(gotifyURL, profile.Insecure, profile.Proxy, data, "", header)
	if err != nil {
		log.Warn().
			Str("event_id", event.ID).
			Str("provider", "Gotify").
			Err(err).
			Int("provider_id", provider.index).
			Msg("Unable to send alert")
		return deliveryFailureErr(err)
	}
	// Check for errors:
	if strings.Contains(string(response), "error") {
		var errorMessage gotifyError
		json.Unmarshal(response, &errorMessage)
		log.Warn().
			Str("event_id", event.ID).
			Str("provider", "Gotify").
			Int("provider_id", provider.index).
			Msgf("Unable to send alert: %v - %v", errorMessage.Error, errorMessage.ErrorDescription)
		return deliveryFailureClassified(errorMessage.ErrorDescription, util.ErrorClass{Category: util.ErrCategoryHTTP, HTTPStatus: errorMessage.ErrorCode, Retryable: util.RetryableHTTPStatus(errorMessage.ErrorCode)})
	}
	log.Info().
		Str("event_id", event.ID).
		Str("provider", "Gotify").
		Int("provider_id", provider.index).
		Msg("Alert sent")
	return deliverySuccess()
}

// gotifyActionButtons renders the profile's button set as
// client::action buttons POSTing to the console callback with a
// per-button signed token. Returns nil when no button could be
// signed (buttons must never break the alert).
func gotifyActionButtons(profile models.Gotify, event models.Event) []gotifyActionButton {
	kinds := dropDisabledFeedbackKinds(actionButtonsFor(profile.ActionButtons, DefaultActionButtons, 3))
	var buttons []gotifyActionButton
	for _, kind := range kinds {
		if (kind == ActionAck || kind == ActionUseful || kind == ActionFalseAlarm) && event.Extra.ReviewID == "" {
			continue
		}
		token, err := SignActionToken(Action{Kind: kind, Camera: event.Camera, ReviewID: event.Extra.ReviewID, Via: "gotify"})
		if err != nil {
			log.Warn().Err(err).Str("provider", "Gotify").Msg("Cannot sign action token; sending without buttons")
			return nil
		}
		var btn gotifyActionButton
		btn.Label = actionLabel(kind)
		btn.HTTP.Method = "POST"
		btn.HTTP.URL = CallbackURL()
		btn.HTTP.Headers = map[string]string{"X-FN-Action-Token": token}
		buttons = append(buttons, btn)
	}
	return buttons
}
