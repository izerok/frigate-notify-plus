package apiv1

import (
	"encoding/json"
	"net"
	"net/http"
	"strings"
	"sync"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
	"github.com/izerok/frigate-notify-plus/notifier"
)

// Notification action callback + status (v0.3.0 WS-B).
//
// POST /api/v1/actions/callback is where ntfy/Gotify action buttons
// land: the phone (ntfy app) or browser (Gotify web UI) executes the
// request itself, so this endpoint is reachable exactly when the
// configured callback_base_url is reachable from that device — same
// LAN, VPN, or a public HTTPS reverse proxy. It is exempt from the
// console password (the per-button HMAC token in X-FN-Action-Token is
// the credential), answers CORS preflights for the Gotify web UI, and
// rate-limits per source IP.
//
// GET /api/v1/actions/status feeds the console's action settings:
// whether a callback address is configured, whether the signing
// secret is ready, and per-channel button availability.

const (
	actionCallbackRateLimit  = 60 // requests per minute per IP
	actionCallbackRateWindow = time.Minute
)

var (
	actionRateMu   sync.Mutex
	actionRateHits = map[string][]time.Time{}
)

func actionRateLimited(ip string, now time.Time) bool {
	actionRateMu.Lock()
	defer actionRateMu.Unlock()
	cutoff := now.Add(-actionCallbackRateWindow)
	hits := actionRateHits[ip][:0]
	for _, at := range actionRateHits[ip] {
		if at.After(cutoff) {
			hits = append(hits, at)
		}
	}
	if len(hits) >= actionCallbackRateLimit {
		actionRateHits[ip] = hits
		return true
	}
	actionRateHits[ip] = append(hits, now)
	// Opportunistic cleanup so the map cannot grow unboundedly.
	if len(actionRateHits) > 1024 {
		for k, v := range actionRateHits {
			if len(v) == 0 || v[len(v)-1].Before(cutoff) {
				delete(actionRateHits, k)
			}
		}
	}
	return false
}

func writeActionJSON(w http.ResponseWriter, status int, body map[string]interface{}) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(body)
}

// PostActionCallback applies one signed action-button tap.
func PostActionCallback(w http.ResponseWriter, r *http.Request) {
	// CORS: the Gotify web UI runs on another origin and sends no
	// cookies; the token header is the credential, so "*" is safe.
	w.Header().Set("Access-Control-Allow-Origin", "*")
	w.Header().Set("Access-Control-Allow-Methods", "POST, OPTIONS")
	w.Header().Set("Access-Control-Allow-Headers", "X-FN-Action-Token, Content-Type")
	if r.Method == http.MethodOptions {
		w.WriteHeader(http.StatusNoContent)
		return
	}
	if r.Method != http.MethodPost {
		writeActionJSON(w, http.StatusMethodNotAllowed, map[string]interface{}{"ok": false, "error": "POST only"})
		return
	}
	ip, _, err := net.SplitHostPort(r.RemoteAddr)
	if err != nil {
		ip = r.RemoteAddr
	}
	if actionRateLimited(ip, time.Now()) {
		writeActionJSON(w, http.StatusTooManyRequests, map[string]interface{}{"ok": false, "error": "rate limited"})
		return
	}
	token := strings.TrimSpace(r.Header.Get("X-FN-Action-Token"))
	if token == "" {
		// Some clients can only set a body; accept {"token": "..."} too.
		var body struct {
			Token string `json:"token"`
		}
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 4096)).Decode(&body); err == nil {
			token = strings.TrimSpace(body.Token)
		}
	}
	if token == "" {
		writeActionJSON(w, http.StatusUnauthorized, map[string]interface{}{"ok": false, "error": "missing action token"})
		return
	}
	res, err := notifier.ApplySignedAction(token, "callback")
	if err != nil {
		writeActionJSON(w, http.StatusUnauthorized, map[string]interface{}{"ok": false, "error": err.Error()})
		return
	}
	writeActionJSON(w, http.StatusOK, map[string]interface{}{"ok": true, "state": res})
}

// GetActionsStatus reports action-button readiness for the console.
func GetActionsStatus(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		writeActionJSON(w, http.StatusMethodNotAllowed, map[string]interface{}{"ok": false, "error": "GET only"})
		return
	}
	base := notifier.CallbackBaseURL()
	type channelState struct {
		Profiles       int  `json:"profiles"`
		ActionsEnabled int  `json:"actions_enabled"`
		ButtonsReady   bool `json:"buttons_ready"`
	}
	count := func(total int, enabled func(int) bool) channelState {
		cs := channelState{Profiles: total}
		for i := 0; i < total; i++ {
			if enabled(i) {
				cs.ActionsEnabled++
			}
		}
		cs.ButtonsReady = cs.ActionsEnabled > 0 && base != ""
		return cs
	}
	telegram := channelState{Profiles: len(config.ConfigData.Alerts.Telegram)}
	for _, p := range config.ConfigData.Alerts.Telegram {
		if p.ButtonsEnabled {
			telegram.ActionsEnabled++
		}
	}
	// Telegram taps arrive by outbound polling: no callback address
	// needed, buttons work from anywhere.
	telegram.ButtonsReady = telegram.ActionsEnabled > 0

	bark := channelState{Profiles: len(config.ConfigData.Alerts.Bark)}
	for _, p := range config.ConfigData.Alerts.Bark {
		if models.DerefBool(p.UpdateInPlace, true) {
			bark.ActionsEnabled++
		}
	}
	bark.ButtonsReady = bark.ActionsEnabled > 0

	writeActionJSON(w, http.StatusOK, map[string]interface{}{
		"callback_base_url": base,
		"callback_url":      notifier.CallbackURL(),
		"secret_ready":      notifier.ActionsSecretReady(),
		"channels": map[string]channelState{
			"telegram": telegram,
			"ntfy": count(len(config.ConfigData.Alerts.Ntfy), func(i int) bool {
				return models.DerefBool(config.ConfigData.Alerts.Ntfy[i].ActionsEnabled, false)
			}),
			"gotify": count(len(config.ConfigData.Alerts.Gotify), func(i int) bool {
				return models.DerefBool(config.ConfigData.Alerts.Gotify[i].ActionsEnabled, false)
			}),
			"bark": bark,
		},
	})
}

// PostConsoleAck acknowledges one review from the console history page
// (via=console). Unlike the signed callback it carries no token: the
// console password middleware gates it like every other /api/v1 write.
// It exists so channels without action buttons (Bark, webhook, SMTP)
// still have an ack path that stops escalation and Critical
// re-reminders.
func PostConsoleAck(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		writeActionJSON(w, http.StatusMethodNotAllowed, map[string]interface{}{"ok": false, "error": "POST only"})
		return
	}
	var body struct {
		ReviewID string `json:"review_id"`
		Camera   string `json:"camera"`
	}
	if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 4096)).Decode(&body); err != nil || body.ReviewID == "" {
		writeActionJSON(w, http.StatusUnprocessableEntity, map[string]interface{}{"ok": false, "error": "review_id is required"})
		return
	}
	res, err := notifier.ApplyAction(notifier.Action{
		Kind:     notifier.ActionAck,
		ReviewID: body.ReviewID,
		Camera:   body.Camera,
	}, "console")
	if err != nil {
		writeActionJSON(w, http.StatusUnprocessableEntity, map[string]interface{}{"ok": false, "error": err.Error()})
		return
	}
	writeActionJSON(w, http.StatusOK, map[string]interface{}{"ok": true, "state": res})
}
