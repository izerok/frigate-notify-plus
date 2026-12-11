package apiv1

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/izerok/frigate-notify-plus/auth"
	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/notifier"
)

func setupStateDir(t *testing.T) string {
	t.Helper()
	dir := t.TempDir()
	oldCfg, oldData, oldTpl := config.ConfigFile, config.DataDir, notifier.TemplateDir
	config.ConfigFile = filepath.Join(dir, "config.yml")
	config.DataDir = dir
	notifier.TemplateDir = filepath.Join(dir, "templates")
	t.Cleanup(func() {
		config.ConfigFile, config.DataDir, notifier.TemplateDir = oldCfg, oldData, oldTpl
		auth.ResetForTest()
	})
	if err := os.WriteFile(config.ConfigFile, []byte("app:\n  mode: mqtt\n"), 0644); err != nil {
		t.Fatal(err)
	}
	auth.ResetForTest()
	return dir
}

func TestBackupEndpoints(t *testing.T) {
	setupStateDir(t)
	out, err := PostBackupCreate(context.Background(), &struct{}{})
	if err != nil {
		t.Fatal(err)
	}
	name := out.Body.Backup.Name
	list, err := GetBackups(context.Background(), &struct{}{})
	if err != nil || len(list.Body.Backups) != 1 || list.Body.Retention != 20 {
		t.Fatalf("list = %+v, %v", list, err)
	}
	// Download.
	rec := httptest.NewRecorder()
	GetBackupDownload(rec, httptest.NewRequest("GET", "/api/v1/backups/download?name="+name, nil))
	if rec.Code != 200 || rec.Body.Len() == 0 {
		t.Fatalf("download = %d, %d bytes", rec.Code, rec.Body.Len())
	}
	// Restore of a backup whose config fails validation is rejected
	// before anything changes: current config.yml here is not a valid
	// full config, so restore must refuse.
	if _, err := PostBackupRestore(context.Background(), &BackupNameInput{Name: name}); err == nil {
		t.Fatal("restore of invalid-config backup accepted")
	}
	if _, err := DeleteBackup(context.Background(), &BackupNameInput{Name: name}); err != nil {
		t.Fatal(err)
	}
	list, _ = GetBackups(context.Background(), &struct{}{})
	if len(list.Body.Backups) != 0 {
		t.Fatalf("backups after delete = %v", list.Body.Backups)
	}
}

func TestAuthEndpoints(t *testing.T) {
	setupStateDir(t)
	rec := httptest.NewRecorder()
	GetAuthStatus(rec, httptest.NewRequest("GET", "/api/v1/auth/status", nil))
	var status map[string]interface{}
	if err := json.Unmarshal(rec.Body.Bytes(), &status); err != nil {
		t.Fatal(err)
	}
	if status["enabled"] != false {
		t.Fatalf("status = %v", status)
	}
	// Set password.
	rec = httptest.NewRecorder()
	PutAuthPassword(rec, httptest.NewRequest("PUT", "/api/v1/auth/password",
		strings.NewReader(`{"current":"","next":"correct horse battery"}`)))
	if rec.Code != 200 {
		t.Fatalf("set password = %d %s", rec.Code, rec.Body.String())
	}
	if !auth.Enabled() {
		t.Fatal("auth not enabled")
	}
	// Login wrong / right.
	rec = httptest.NewRecorder()
	req := httptest.NewRequest("POST", "/api/v1/auth/login", strings.NewReader(`{"password":"wrong password"}`))
	req.RemoteAddr = "192.0.2.1:1234"
	PostAuthLogin(rec, req)
	if rec.Code != 401 {
		t.Fatalf("wrong login = %d", rec.Code)
	}
	rec = httptest.NewRecorder()
	req = httptest.NewRequest("POST", "/api/v1/auth/login", strings.NewReader(`{"password":"correct horse battery"}`))
	req.RemoteAddr = "192.0.2.1:1234"
	PostAuthLogin(rec, req)
	if rec.Code != 200 {
		t.Fatalf("login = %d %s", rec.Code, rec.Body.String())
	}
	if !strings.Contains(rec.Header().Get("Set-Cookie"), "fn_session=") {
		t.Fatal("no session cookie")
	}
	// Disable requires current password.
	rec = httptest.NewRecorder()
	DeleteAuth(rec, httptest.NewRequest("DELETE", "/api/v1/auth",
		strings.NewReader(`{"current":"correct horse battery"}`)))
	if rec.Code != 200 || auth.Enabled() {
		t.Fatalf("disable = %d, enabled=%v", rec.Code, auth.Enabled())
	}
	_ = http.StatusOK
}
