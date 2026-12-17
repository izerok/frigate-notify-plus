// Package auth implements the optional console/API password.
//
// Off by default: frigate-notify-plus is a LAN-only tool and stays
// unauthenticated unless the operator sets a password in the console.
// When enabled, a single admin password unlocks a server-side session
// (HttpOnly cookie for the console, the same token as a Bearer header
// for API clients). The password is stored only as a PBKDF2-HMAC-
// SHA256 hash in auth.json next to the config file — never in
// config.yml, and never inside state backups, so restoring a backup
// cannot change or remove the password.
//
// This is defence in depth for a trusted LAN (or a reverse proxy in
// front of one). It is not an invitation to expose the port to the
// internet.
package auth

import (
	"crypto/pbkdf2"
	"crypto/rand"
	"crypto/sha256"
	"crypto/subtle"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/rs/zerolog/log"
)

const (
	cookieName      = "fn_session"
	sessionTTL      = 7 * 24 * time.Hour
	pbkdf2Iter      = 210000
	minPasswordLen  = 8
	maxLoginFails   = 5
	loginLockoutFor = 5 * time.Minute
)

type storedCredential struct {
	Enabled    bool   `json:"enabled"`
	Salt       string `json:"salt"`
	Hash       string `json:"hash"`
	Iterations int    `json:"iterations"`
}

type session struct {
	expires time.Time
}

type loginAttempts struct {
	fails       int
	lockedUntil time.Time
}

var (
	mu       sync.Mutex
	cred     storedCredential
	loaded   bool
	sessions = map[string]session{}
	attempts = map[string]*loginAttempts{}
)

// FilePath is auth.json next to the config file.
func FilePath() string {
	return filepath.Join(filepath.Dir(config.ConfigFile), "auth.json")
}

func loadLocked() {
	if loaded {
		return
	}
	loaded = true
	data, err := os.ReadFile(FilePath())
	if err != nil {
		return
	}
	var c storedCredential
	if err := json.Unmarshal(data, &c); err != nil {
		log.Warn().Err(err).Msg("auth.json is unreadable; console auth stays off")
		return
	}
	cred = c
}

// Enabled reports whether a console password is set.
func Enabled() bool {
	mu.Lock()
	defer mu.Unlock()
	loadLocked()
	return cred.Enabled && cred.Hash != ""
}

func hashPassword(password string, salt []byte, iter int) []byte {
	key, err := pbkdf2.Key(sha256.New, password, salt, iter, 32)
	if err != nil {
		// pbkdf2.Key only errors on invalid parameters, which are
		// constants here.
		panic(err)
	}
	return key
}

func verifyLocked(password string) bool {
	if !cred.Enabled || cred.Hash == "" {
		return false
	}
	salt, err := base64.StdEncoding.DecodeString(cred.Salt)
	if err != nil {
		return false
	}
	want, err := base64.StdEncoding.DecodeString(cred.Hash)
	if err != nil {
		return false
	}
	got := hashPassword(password, salt, cred.Iterations)
	return subtle.ConstantTimeCompare(got, want) == 1
}

func saveLocked() error {
	data, err := json.MarshalIndent(cred, "", "  ")
	if err != nil {
		return err
	}
	return os.WriteFile(FilePath(), data, 0600)
}

// SetPassword enables auth (or changes the password). When auth is
// already enabled, current must match the existing password. All
// existing sessions are revoked except the returned new one.
func SetPassword(current, next string) (string, error) {
	if len(next) < minPasswordLen {
		return "", fmt.Errorf("password must be at least %d characters", minPasswordLen)
	}
	mu.Lock()
	defer mu.Unlock()
	loadLocked()
	if cred.Enabled && !verifyLocked(current) {
		return "", fmt.Errorf("current password is incorrect")
	}
	salt := make([]byte, 16)
	if _, err := rand.Read(salt); err != nil {
		return "", err
	}
	cred = storedCredential{
		Enabled:    true,
		Salt:       base64.StdEncoding.EncodeToString(salt),
		Hash:       base64.StdEncoding.EncodeToString(hashPassword(next, salt, pbkdf2Iter)),
		Iterations: pbkdf2Iter,
	}
	if err := saveLocked(); err != nil {
		return "", err
	}
	sessions = map[string]session{}
	log.Info().Msg("Console auth password set")
	return newSessionLocked(), nil
}

// Disable turns auth off. Requires the current password.
func Disable(current string) error {
	mu.Lock()
	defer mu.Unlock()
	loadLocked()
	if !cred.Enabled {
		return nil
	}
	if !verifyLocked(current) {
		return fmt.Errorf("current password is incorrect")
	}
	cred = storedCredential{Enabled: false}
	if err := saveLocked(); err != nil {
		return err
	}
	sessions = map[string]session{}
	log.Info().Msg("Console auth disabled")
	return nil
}

func newSessionLocked() string {
	raw := make([]byte, 32)
	if _, err := rand.Read(raw); err != nil {
		panic(err)
	}
	token := base64.RawURLEncoding.EncodeToString(raw)
	sessions[token] = session{expires: time.Now().Add(sessionTTL)}
	return token
}

// Login verifies the password and returns a session token. Repeated
// failures from one address lock that address out for a few minutes.
func Login(password, remoteAddr string) (string, error) {
	mu.Lock()
	defer mu.Unlock()
	loadLocked()
	if !cred.Enabled {
		return "", fmt.Errorf("console auth is not enabled")
	}
	now := time.Now()
	att := attempts[remoteAddr]
	if att != nil && now.Before(att.lockedUntil) {
		return "", fmt.Errorf("too many failed attempts; try again later")
	}
	if !verifyLocked(password) {
		if att == nil {
			att = &loginAttempts{}
			attempts[remoteAddr] = att
		}
		att.fails++
		if att.fails >= maxLoginFails {
			att.fails = 0
			att.lockedUntil = now.Add(loginLockoutFor)
		}
		return "", fmt.Errorf("incorrect password")
	}
	delete(attempts, remoteAddr)
	return newSessionLocked(), nil
}

// Logout revokes one session token.
func Logout(token string) {
	mu.Lock()
	defer mu.Unlock()
	delete(sessions, token)
}

func validToken(token string) bool {
	if token == "" {
		return false
	}
	mu.Lock()
	defer mu.Unlock()
	s, ok := sessions[token]
	if !ok {
		return false
	}
	if time.Now().After(s.expires) {
		delete(sessions, token)
		return false
	}
	return true
}

// TokenFromRequest extracts the session token from the cookie or an
// Authorization: Bearer header.
func TokenFromRequest(r *http.Request) string {
	if c, err := r.Cookie(cookieName); err == nil && c.Value != "" {
		return c.Value
	}
	if h := r.Header.Get("Authorization"); strings.HasPrefix(h, "Bearer ") {
		return strings.TrimPrefix(h, "Bearer ")
	}
	return ""
}

// Authenticated reports whether the request carries a valid session.
// When auth is disabled every request counts as authenticated.
func Authenticated(r *http.Request) bool {
	if !Enabled() {
		return true
	}
	return validToken(TokenFromRequest(r))
}

// SetSessionCookie writes the session cookie. Secure is left off on
// purpose: the console is plain HTTP on the LAN, and a Secure cookie
// would never be sent back.
func SetSessionCookie(w http.ResponseWriter, token string) {
	http.SetCookie(w, &http.Cookie{
		Name:     cookieName,
		Value:    token,
		Path:     "/",
		HttpOnly: true,
		SameSite: http.SameSiteLaxMode,
		MaxAge:   int(sessionTTL.Seconds()),
	})
}

// ClearSessionCookie expires the session cookie.
func ClearSessionCookie(w http.ResponseWriter) {
	http.SetCookie(w, &http.Cookie{
		Name: cookieName, Value: "", Path: "/", HttpOnly: true,
		SameSite: http.SameSiteLaxMode, MaxAge: -1,
	})
}

// openPaths stay reachable without a session even when auth is on:
// liveness/readiness probes and the login flow itself.
func openPath(path string) bool {
	switch path {
	case "/api/v1/healthz", "/api/v1/readyz",
		"/api/v1/auth/status", "/api/v1/auth/login",
		// Action-button callback: the per-button HMAC token is the
		// credential; phones cannot carry a console session.
		"/api/v1/actions/callback":
		return true
	}
	return false
}

// gatedPath reports whether a path needs a session when auth is on:
// the API, /metrics, and the generated API docs/schema (the schema
// names every endpoint and field; no reason to publish it to anyone
// who can reach the port once a password is set).
func gatedPath(path string) bool {
	return strings.HasPrefix(path, "/api/v1/") || path == "/metrics" ||
		path == "/docs" || path == "/openapi.json" || path == "/openapi.yaml" ||
		strings.HasPrefix(path, "/schemas/")
}

// Middleware gates /api/v1/* (and /metrics, when enabled) behind the
// session when auth is enabled.
// The console HTML itself is served openly; it renders the login
// screen when the API answers 401.
func Middleware(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("X-Content-Type-Options", "nosniff")
		w.Header().Set("X-Frame-Options", "DENY")
		w.Header().Set("Referrer-Policy", "no-referrer")
		if Enabled() && gatedPath(r.URL.Path) &&
			!openPath(r.URL.Path) && !validToken(TokenFromRequest(r)) {
			w.Header().Set("Content-Type", "application/json")
			w.WriteHeader(http.StatusUnauthorized)
			_, _ = w.Write([]byte(`{"status":"unauthorized","errors":["console password required"]}`))
			return
		}
		next.ServeHTTP(w, r)
	})
}

// ResetForTest clears in-memory state; tests point config.ConfigFile
// at a temp dir first.
func ResetForTest() {
	mu.Lock()
	defer mu.Unlock()
	cred = storedCredential{}
	loaded = false
	sessions = map[string]session{}
	attempts = map[string]*loginAttempts{}
}
