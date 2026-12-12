package auth

import (
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/izerok/frigate-notify-plus/config"
)

func setupAuth(t *testing.T) {
	t.Helper()
	dir := t.TempDir()
	old := config.ConfigFile
	config.ConfigFile = filepath.Join(dir, "config.yml")
	t.Cleanup(func() { config.ConfigFile = old; ResetForTest() })
	ResetForTest()
}

func TestAuthOffByDefault(t *testing.T) {
	setupAuth(t)
	if Enabled() {
		t.Fatal("auth enabled without password")
	}
	req := httptest.NewRequest("GET", "/api/v1/config", nil)
	if !Authenticated(req) {
		t.Fatal("unauthenticated while auth off")
	}
	rec := httptest.NewRecorder()
	Middleware(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(200)
	})).ServeHTTP(rec, req)
	if rec.Code != 200 {
		t.Fatalf("middleware blocked while off: %d", rec.Code)
	}
}

func TestSetPasswordLoginSessionAndMiddleware(t *testing.T) {
	setupAuth(t)
	if _, err := SetPassword("", "short"); err == nil {
		t.Fatal("short password accepted")
	}
	token, err := SetPassword("", "correct horse battery")
	if err != nil {
		t.Fatal(err)
	}
	if !Enabled() {
		t.Fatal("auth not enabled after set")
	}
	// Stored file holds no plaintext.
	data, _ := os.ReadFile(FilePath())
	if strings.Contains(string(data), "correct horse") {
		t.Fatal("plaintext password stored")
	}

	handler := Middleware(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(200)
	}))
	// No session → 401 JSON.
	rec := httptest.NewRecorder()
	handler.ServeHTTP(rec, httptest.NewRequest("GET", "/api/v1/config", nil))
	if rec.Code != 401 {
		t.Fatalf("no-session status = %d", rec.Code)
	}
	// healthz stays open.
	rec = httptest.NewRecorder()
	handler.ServeHTTP(rec, httptest.NewRequest("GET", "/api/v1/healthz", nil))
	if rec.Code != 200 {
		t.Fatalf("healthz status = %d", rec.Code)
	}
	// /metrics is gated like the API when a password is set.
	rec = httptest.NewRecorder()
	handler.ServeHTTP(rec, httptest.NewRequest("GET", "/metrics", nil))
	if rec.Code != 401 {
		t.Fatalf("metrics no-session status = %d", rec.Code)
	}
	// Cookie session works.
	req := httptest.NewRequest("GET", "/api/v1/config", nil)
	req.AddCookie(&http.Cookie{Name: cookieName, Value: token})
	rec = httptest.NewRecorder()
	handler.ServeHTTP(rec, req)
	if rec.Code != 200 {
		t.Fatalf("cookie session status = %d", rec.Code)
	}
	// Bearer works.
	req = httptest.NewRequest("GET", "/api/v1/config", nil)
	req.Header.Set("Authorization", "Bearer "+token)
	rec = httptest.NewRecorder()
	handler.ServeHTTP(rec, req)
	if rec.Code != 200 {
		t.Fatalf("bearer status = %d", rec.Code)
	}
	// Wrong password, then right password.
	if _, err := Login("wrong password", "192.0.2.1"); err == nil {
		t.Fatal("wrong password logged in")
	}
	token2, err := Login("correct horse battery", "192.0.2.1")
	if err != nil || token2 == "" {
		t.Fatalf("login: %v", err)
	}
	// Change requires current; revokes old sessions.
	if _, err := SetPassword("nope nope nope", "new password 123"); err == nil {
		t.Fatal("change with wrong current accepted")
	}
	if _, err := SetPassword("correct horse battery", "new password 123"); err != nil {
		t.Fatal(err)
	}
	req = httptest.NewRequest("GET", "/api/v1/config", nil)
	req.AddCookie(&http.Cookie{Name: cookieName, Value: token2})
	if Authenticated(req) {
		t.Fatal("old session survived password change")
	}
	// Disable requires current.
	if err := Disable("correct horse battery"); err == nil {
		t.Fatal("disable with old password accepted")
	}
	if err := Disable("new password 123"); err != nil {
		t.Fatal(err)
	}
	if Enabled() {
		t.Fatal("auth still enabled after disable")
	}
}

func TestLoginLockout(t *testing.T) {
	setupAuth(t)
	if _, err := SetPassword("", "correct horse battery"); err != nil {
		t.Fatal(err)
	}
	for i := 0; i < maxLoginFails; i++ {
		_, _ = Login("wrong password", "192.0.2.9")
	}
	if _, err := Login("correct horse battery", "192.0.2.9"); err == nil {
		t.Fatal("login succeeded during lockout")
	}
	// Other addresses unaffected.
	if _, err := Login("correct horse battery", "192.0.2.10"); err != nil {
		t.Fatalf("other address locked out: %v", err)
	}
}
