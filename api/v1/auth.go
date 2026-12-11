package apiv1

import (
	"encoding/json"
	"net"
	"net/http"

	"github.com/izerok/frigate-notify-plus/auth"
)

// Optional console auth endpoints (v0.2.0 WS-D). Plain handlers: the
// login flow sets cookies, which huma does not model. The auth
// middleware (auth.Middleware) gates every other /api/v1 route when a
// password is set; status and login stay open.

func writeJSON(w http.ResponseWriter, status int, v interface{}) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(v)
}

func decodeJSON(r *http.Request, v interface{}) bool {
	return json.NewDecoder(r.Body).Decode(v) == nil
}

// GetAuthStatus reports whether auth is enabled and whether the
// caller already holds a session.
func GetAuthStatus(w http.ResponseWriter, r *http.Request) {
	writeJSON(w, http.StatusOK, map[string]interface{}{
		"enabled":       auth.Enabled(),
		"authenticated": auth.Authenticated(r),
	})
}

func PostAuthLogin(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		http.Error(w, "method not allowed", http.StatusMethodNotAllowed)
		return
	}
	var body struct {
		Password string `json:"password"`
	}
	if !decodeJSON(r, &body) {
		writeJSON(w, http.StatusBadRequest, map[string]interface{}{"status": "error", "errors": []string{"invalid request body"}})
		return
	}
	host, _, err := net.SplitHostPort(r.RemoteAddr)
	if err != nil {
		host = r.RemoteAddr
	}
	token, err := auth.Login(body.Password, host)
	if err != nil {
		writeJSON(w, http.StatusUnauthorized, map[string]interface{}{"status": "error", "errors": []string{err.Error()}})
		return
	}
	auth.SetSessionCookie(w, token)
	// The token is also returned for API clients to use as a Bearer
	// header; the console itself relies on the cookie.
	writeJSON(w, http.StatusOK, map[string]interface{}{"status": "ok", "token": token})
}

func PostAuthLogout(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		http.Error(w, "method not allowed", http.StatusMethodNotAllowed)
		return
	}
	auth.Logout(auth.TokenFromRequest(r))
	auth.ClearSessionCookie(w)
	writeJSON(w, http.StatusOK, map[string]interface{}{"status": "ok"})
}

// PutAuthPassword sets or changes the console password. Setting one
// enables auth; changing requires the current password (enforced in
// the auth package). The caller's session is refreshed.
func PutAuthPassword(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPut {
		http.Error(w, "method not allowed", http.StatusMethodNotAllowed)
		return
	}
	var body struct {
		Current string `json:"current"`
		Next    string `json:"next"`
	}
	if !decodeJSON(r, &body) {
		writeJSON(w, http.StatusBadRequest, map[string]interface{}{"status": "error", "errors": []string{"invalid request body"}})
		return
	}
	token, err := auth.SetPassword(body.Current, body.Next)
	if err != nil {
		writeJSON(w, http.StatusUnprocessableEntity, map[string]interface{}{"status": "error", "errors": []string{err.Error()}})
		return
	}
	auth.SetSessionCookie(w, token)
	writeJSON(w, http.StatusOK, map[string]interface{}{"status": "ok", "enabled": true})
}

// DeleteAuth disables console auth; requires the current password.
func DeleteAuth(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodDelete {
		http.Error(w, "method not allowed", http.StatusMethodNotAllowed)
		return
	}
	var body struct {
		Current string `json:"current"`
	}
	if !decodeJSON(r, &body) {
		writeJSON(w, http.StatusBadRequest, map[string]interface{}{"status": "error", "errors": []string{"invalid request body"}})
		return
	}
	if err := auth.Disable(body.Current); err != nil {
		writeJSON(w, http.StatusUnprocessableEntity, map[string]interface{}{"status": "error", "errors": []string{err.Error()}})
		return
	}
	auth.ClearSessionCookie(w)
	writeJSON(w, http.StatusOK, map[string]interface{}{"status": "ok", "enabled": false})
}
