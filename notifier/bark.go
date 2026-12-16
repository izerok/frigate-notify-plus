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

// defaultBarkServer is the official Bark push service (bark.day). An empty
// server in the profile means this default; self-hosted servers set their
// own URL.
const defaultBarkServer = "https://api.day.app"

// barkPayload is the JSON body POSTed to {server}/{device_key}. Only
// non-empty optional fields are sent. The device key travels in the URL
// path, never in the body.
type barkPayload struct {
	Title string `json:"title"`
	Body  string `json:"body"`
	// ID is the stable per-review identifier (string, as Bark's JSON
	// API requires): re-sending with the same id updates the existing
	// notification in place instead of stacking a new one. Delete=1
	// with the same id removes it (silent push, may arrive late).
	ID     string `json:"id,omitempty"`
	Delete int    `json:"delete,omitempty"`
	Sound  string `json:"sound,omitempty"`
	Badge  *int   `json:"badge,omitempty"`
	Icon   string `json:"icon,omitempty"`
	Image  string `json:"image,omitempty"`
	URL    string `json:"url,omitempty"`
	Group  string `json:"group,omitempty"`
	Level  string `json:"level,omitempty"`
}

// barkResponse is the JSON body Bark answers with. Success is code 200;
// anything else carries the reason in message.
type barkResponse struct {
	Code      int    `json:"code"`
	Message   string `json:"message"`
	Timestamp int64  `json:"timestamp"`
}

func barkServer(profile models.Bark) string {
	server := strings.TrimRight(strings.TrimSpace(profile.Server), "/")
	if server == "" {
		server = defaultBarkServer
	}
	return server
}

// SendBark forwards an alert to a Bark server as an iOS push notification.
// The title and body are rendered through the same templates as every other
// provider, so GenAI fields flow through unchanged; Bark only delivers.
func SendBark(event models.Event, provider notifMeta) DeliveryResult {
	profile := config.ConfigData.Alerts.Bark[provider.index]

	// Build notification
	var message string
	if profile.Template != "" {
		message = renderMessage(profile.Template, event, "message", "Bark")
	} else {
		message = renderMessage("plaintext", event, "message", "Bark")
	}
	var title string
	if profile.Title != "" {
		title = renderMessage(profile.Title, event, "title", "bark")
	} else {
		title = renderMessage(config.ConfigData.Alerts.General.Title, event, "title", "bark")
	}
	payload := barkPayload{
		Title: title,
		Body:  message,
		Sound: profile.Sound,
		Icon:  profile.Icon,
		URL:   profile.URL,
		Group: profile.Group,
		Level: profile.Level,
	}
	if models.DerefBool(profile.UpdateInPlace, true) && event.Extra.ReviewID != "" && !event.Extra.IsTest {
		payload.ID = reviewSequenceID(event.Extra.ReviewID)
	}
	if profile.Badge != 0 {
		badge := profile.Badge
		payload.Badge = &badge
	}
	// Bark displays the image URL inside the notification and the phone
	// fetches it (Bark has no base64 image support — the APNs payload
	// cap rules it out). With a public URL the snapshot is addressed by
	// it, the same mechanism as Gotify's bigImageUrl. Without one, the
	// Frigate LAN address is sent as-is: a phone on the LAN or VPN
	// fetches the image fine, and outside the LAN only the image fails
	// to load — the notification itself is unaffected. Summary events
	// carry no ID and get no image.
	if event.ID != "" {
		snapshotURL := buildSnapshotURL(event).String()
		if config.ConfigData.Frigate.PublicURL != "" {
			snapshotURL = strings.ReplaceAll(snapshotURL, config.ConfigData.Frigate.Server, config.ConfigData.Frigate.PublicURL)
		}
		payload.Image = snapshotURL
	}
	return postBark(profile, payload, event.ID, provider.index)
}

// postBark POSTs one payload to {server}/{device_key} and folds the
// response into a DeliveryResult. Shared by the alert send and the
// ack sync (update/delete of the same notification id).
func postBark(profile models.Bark, payload barkPayload, eventID string, index int) DeliveryResult {
	data, err := json.Marshal(payload)
	if err != nil {
		log.Warn().
			Str("event_id", eventID).
			Str("provider", "Bark").
			Err(err).
			Int("provider_id", index).
			Msg("Unable to send alert")
		return deliveryFailureErr(err)
	}

	// Bark answers HTTP 200 with {"code":200,...} on success. On an HTTP
	// error status util.HTTPPost returns only the status code (the JSON
	// body is lost), the same as the other senders; the JSON code is
	// checked below for the 200-with-error case.
	barkURL := fmt.Sprintf("%s/%s", barkServer(profile), profile.DeviceKey)
	header := map[string]string{"Content-Type": "application/json"}
	response, err := util.HTTPPostProxied(barkURL, false, profile.Proxy, data, "", header)
	if err != nil {
		log.Warn().
			Str("event_id", eventID).
			Str("provider", "Bark").
			Err(err).
			Int("provider_id", index).
			Msg("Unable to send alert")
		return deliveryFailureErr(err)
	}
	var result barkResponse
	if err := json.Unmarshal(response, &result); err != nil {
		log.Warn().
			Str("event_id", eventID).
			Str("provider", "Bark").
			Int("provider_id", index).
			Str("response", string(response)).
			Msg("Unable to send alert: invalid Bark response")
		return deliveryFailureClassified(fmt.Sprintf("invalid Bark response: %s", string(response)), util.ErrorClass{Category: util.ErrCategoryProvider})
	}
	if result.Code != 200 {
		msg := result.Message
		if msg == "" {
			msg = fmt.Sprintf("Bark returned code %d", result.Code)
		}
		log.Warn().
			Str("event_id", eventID).
			Str("provider", "Bark").
			Int("provider_id", index).
			Str("error", msg).
			Msg("Unable to send alert")
		return deliveryFailureClassified(msg, util.ErrorClass{Category: util.ErrCategoryHTTP, HTTPStatus: result.Code, Retryable: util.RetryableHTTPStatus(result.Code)})
	}
	log.Info().
		Str("event_id", eventID).
		Str("provider", "Bark").
		Int("provider_id", index).
		Msg("Alert sent")
	return deliverySuccess()
}

// syncBarkAck reflects an acknowledgement onto the Bark copies of the
// same review: by default the notification is updated in place to an
// acknowledged, passive state (so it does not vanish without
// explanation); with ack_action=delete it is deleted instead, which
// travels as a silent push and may be delayed by iOS background
// refresh. Only profiles with update_in_place carry the id to target.
// Best effort: failures only log (postBark already logs them).
func syncBarkAck(a Action) {
	if a.ReviewID == "" {
		return
	}
	id := reviewSequenceID(a.ReviewID)
	for i, profile := range config.ConfigData.Alerts.Bark {
		if !profile.Enabled || !models.DerefBool(profile.UpdateInPlace, true) {
			continue
		}
		var payload barkPayload
		if profile.AckAction == "delete" {
			payload = barkPayload{Title: "已确认", Body: "该提醒已在其他渠道确认", ID: id, Delete: 1, Level: "passive"}
		} else {
			payload = barkPayload{
				Title: "✓ 已确认",
				Body:  "该提醒已在其他渠道确认",
				ID:    id,
				Group: profile.Group,
				Level: "passive",
			}
		}
		postBark(profile, payload, "", i)
	}
}
