package notifier

import (
	"fmt"
	"io"
	"net/http"
	"strconv"
	"strings"

	"github.com/rs/zerolog/log"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
	"github.com/izerok/frigate-notify-plus/util"
)

// SendNtfyPush forwards alert messages to Ntfy server
func SendNtfyPush(event models.Event, snapshot io.Reader, provider notifMeta) DeliveryResult {
	profile := config.ConfigData.Alerts.Ntfy[provider.index]

	// Build notification
	var message string
	if profile.Template != "" {
		message = renderMessage(profile.Template, event, "message", "Ntfy")
	} else {
		message = renderMessage("plaintext", event, "message", "Ntfy")
	}

	NtfyURL := fmt.Sprintf("%s/%s", profile.Server, profile.Topic)

	// Set headers
	var title string
	if profile.Title != "" {
		title = renderMessage(profile.Title, event, "title", "ntfy")
	} else {
		title = renderMessage(config.ConfigData.Alerts.General.Title, event, "title", "ntfy")
	}
	var headers []map[string]string
	headers = append(headers, map[string]string{"Content-Type": "text/markdown"})
	headers = append(headers, map[string]string{"X-Title": title})
	headers = append(headers, profile.Headers...)

	var attachment []byte
	if event.HasSnapshot {
		headers = append(headers, map[string]string{"X-Filename": "snapshot.jpg"})
		attachment, _ = io.ReadAll(snapshot)
	}

	// Escape newlines in message
	message = strings.ReplaceAll(message, "\n", "\\n")
	headers = append(headers, map[string]string{"X-Message": message})

	// Threat-level priority: level 0 (no GenAI data) maps to the Normal
	// value, which equals Ntfy's default of 3, so this is behavior-preserving.
	if priority, ok := threatPriorityFor("ntfy", threatLevel(event)); ok {
		headers = append(headers, map[string]string{"X-Priority": strconv.Itoa(priority)})
	}

	// Action buttons (v0.3.0 WS-B): up to 3 http actions executed by
	// the phone against the console callback. They need a
	// phone-reachable callback_base_url (same LAN, VPN, or a public
	// HTTPS reverse proxy) — without one the buttons are not sent and
	// the classic view action stays. When buttons are on, the view
	// action demotes to the click URL (tap the notification body) so
	// all three slots go to actions. A user-supplied X-Actions header
	// always wins and disables the built-in buttons.
	var hasAction, hasClick bool
	for _, header := range headers {
		if _, ok := header["X-Actions"]; ok {
			hasAction = true
		}
		if _, ok := header["X-Click"]; ok {
			hasClick = true
		}
	}
	actionsOn := models.DerefBool(profile.ActionsEnabled, false) &&
		CallbackURL() != "" && event.Camera != "" && !event.Extra.IsTest
	if actionsOn && event.Extra.ReviewID != "" {
		// Stable sequence id: the GenAI update replaces this
		// notification in place, and an ack elsewhere clears it.
		headers = append(headers, map[string]string{"X-Sequence-ID": reviewSequenceID(event.Extra.ReviewID)})
	}
	if actionsOn && !hasAction {
		if rendered := ntfyActionHeader(profile, event); rendered != "" {
			headers = append(headers, map[string]string{"X-Actions": rendered})
			hasAction = true
			if !hasClick {
				link := event.Extra.ReviewLink
				if link == "" {
					link = event.Extra.EventLink
				}
				if link != "" {
					headers = append(headers, map[string]string{"X-Click": link})
				}
			}
		}
	}
	if !hasAction {
		if event.Extra.ReviewLink != "" {
			headers = append(headers, map[string]string{"X-Actions": "view, Review Event, " + event.Extra.ReviewLink + ", clear=true"})
		} else {
			headers = append(headers, map[string]string{"X-Actions": "view, View Clip, " + event.Extra.EventLink + ", clear=true"})
		}
	}

	headers = renderHTTPKV(headers, event, "headers", "Ntfy")

	resp, err := util.HTTPPostProxied(NtfyURL, profile.Insecure, profile.Proxy, attachment, "", headers...)
	if err != nil {
		log.Warn().
			Str("event_id", event.ID).
			Str("provider", "Ntfy").
			Int("provider_id", provider.index).
			Err(err).
			Msg("Unable to send alert")
		return deliveryFailureErr(err)
	}

	// Ntfy returns HTTP 200 even if there is an error, so we need to inspect returned body
	if strings.Contains(string(resp), "error") {
		log.Warn().
			Str("event_id", event.ID).
			Str("provider", "Ntfy").
			Int("provider_id", provider.index).
			Str("error", string(resp)).
			Msg("Unable to send alert")
		return deliveryFailureClassified(string(resp), util.ErrorClass{Category: util.ErrCategoryProvider})

	}

	log.Info().
		Str("event_id", event.ID).
		Int("provider_id", provider.index).
		Str("provider", "Ntfy").
		Msg("Alert sent")
	return deliverySuccess()
}

// ntfyActionHeader renders the profile's button set as one X-Actions
// header value: http actions POSTing to the console callback with a
// per-button signed token in X-FN-Action-Token. Ack clears the
// notification; silence buttons keep it so ack stays tappable.
// Returns "" when no button could be signed (the caller then falls
// back to the view action — buttons must never break the alert).
func ntfyActionHeader(profile models.Ntfy, event models.Event) string {
	buttons := dropDisabledFeedbackKinds(actionButtonsFor(profile.ActionButtons, DefaultActionButtons, 3))
	var parts []string
	for _, kind := range buttons {
		if (kind == ActionAck || kind == ActionUseful || kind == ActionFalseAlarm) && event.Extra.ReviewID == "" {
			continue // nothing to acknowledge or mark without a review
		}
		token, err := SignActionToken(Action{Kind: kind, Camera: event.Camera, ReviewID: event.Extra.ReviewID, Via: "ntfy"})
		if err != nil {
			log.Warn().Err(err).Str("provider", "Ntfy").Msg("Cannot sign action token; sending without buttons")
			return ""
		}
		clear := "false"
		if kind == ActionAck {
			clear = "true"
		}
		parts = append(parts, fmt.Sprintf("http, %s, %s, method=POST, headers.X-FN-Action-Token=%s, clear=%s",
			actionLabel(kind), CallbackURL(), token, clear))
	}
	return strings.Join(parts, "; ")
}

// syncNtfyAck clears the ntfy copies of an acknowledged review via
// sequence_id (PUT /<topic>/<sequence_id>/clear: mark read + dismiss).
// Only profiles with action buttons carry a sequence id, so only they
// can be cleared. Best effort: failures only log.
func syncNtfyAck(a Action) {
	if a.ReviewID == "" {
		return
	}
	seq := reviewSequenceID(a.ReviewID)
	for i, profile := range config.ConfigData.Alerts.Ntfy {
		if !profile.Enabled || !models.DerefBool(profile.ActionsEnabled, false) {
			continue
		}
		url := fmt.Sprintf("%s/%s/%s/clear", strings.TrimRight(profile.Server, "/"), profile.Topic, seq)
		var headers []map[string]string
		for _, h := range profile.Headers {
			// Forward auth-style headers only; X-Actions/X-Title etc.
			// belong to publishing, not to the clear call.
			for k, v := range h {
				if strings.EqualFold(k, "Authorization") {
					headers = append(headers, map[string]string{k: v})
				}
			}
		}
		if _, err := util.HTTPMethodProxiedOnce(http.MethodPut, url, profile.Insecure, profile.Proxy, nil, headers...); err != nil {
			log.Warn().Err(err).Int("provider_id", i).Str("provider", "Ntfy").
				Msg("Unable to clear acknowledged ntfy notification")
		}
	}
}
