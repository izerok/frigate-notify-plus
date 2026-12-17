package backup

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

const rehearseConfig = `app:
  mode: reviews
  api:
    enabled: true
    port: 8000
frigate:
  server: http://127.0.0.1:5000
  password: frigate-secret
  mqtt:
    enabled: true
    server: 127.0.0.1
    password: mqtt-secret
alerts:
  general:
    title: Test
  telegram:
    - enabled: true
      chatid: 424242
      token: 123:telegram-secret
  webhook:
    - enabled: true
      server: https://user:hook-secret@example.com/hook
      headers:
        - Authorization: Bearer header-secret
`

func rehearsePaths(t *testing.T) Paths {
	t.Helper()
	p := testPaths(t)
	if err := os.WriteFile(p.ConfigFile, []byte(rehearseConfig), 0644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(p.StateDir, "switches.json"),
		[]byte(`{"version":1,"switches":{"a":{},"b":{}},"scenes":{"s":{}},"sensors":{}}`), 0644); err != nil {
		t.Fatal(err)
	}
	return p
}

func noteCodes(notes []Note) map[string]bool {
	out := map[string]bool{}
	for _, n := range notes {
		out[n.Code] = true
	}
	return out
}

func TestRehearseUnchangedBackup(t *testing.T) {
	p := rehearsePaths(t)
	info, err := p.Create("manual")
	if err != nil {
		t.Fatal(err)
	}
	data, _ := p.Read(info.Name)
	r := p.Rehearse(data)
	if !r.Restorable {
		t.Fatalf("not restorable: blockers=%v config errors=%v", r.Blockers, r.Config.Errors)
	}
	if !r.Config.Present || !r.Config.Valid {
		t.Errorf("config present=%v valid=%v", r.Config.Present, r.Config.Valid)
	}
	for _, f := range r.Files {
		if f.Change != "same" {
			t.Errorf("file %s change=%s, want same", f.Path, f.Change)
		}
	}
	if len(r.Config.SectionsChanged) != 0 {
		t.Errorf("sections changed = %v, want none", r.Config.SectionsChanged)
	}
	if r.Switches.Before.Switches != 2 || r.Switches.After.Switches != 2 || r.Switches.After.Scenes != 1 {
		t.Errorf("switch counts = %+v", r.Switches)
	}
	if r.Secrets.State != "present" {
		t.Errorf("secrets state = %s", r.Secrets.State)
	}
	for _, want := range []string{"frigate.password", "alerts.telegram.0.token", "alerts.webhook.0.headers.Authorization"} {
		found := false
		for _, f := range r.Secrets.Fields {
			if f == want {
				found = true
			}
		}
		if !found {
			t.Errorf("secret fields %v missing %s", r.Secrets.Fields, want)
		}
	}
	// Secret values must never appear in the report.
	blob := strings.Join(r.Secrets.Fields, " ")
	for _, secret := range []string{"frigate-secret", "telegram-secret", "header-secret", "hook-secret"} {
		if strings.Contains(blob, secret) {
			t.Errorf("report leaks %s", secret)
		}
	}
	if !noteCodes(r.Warnings)["action_buttons_invalidated"] {
		t.Errorf("warnings %v missing action_buttons_invalidated", r.Warnings)
	}
	if !noteCodes(r.Warnings)["secrets_present"] {
		t.Errorf("warnings %v missing secrets_present", r.Warnings)
	}
}

func TestRehearseDiffAndKeptFiles(t *testing.T) {
	p := rehearsePaths(t)
	info, err := p.Create("manual")
	if err != nil {
		t.Fatal(err)
	}
	data, _ := p.Read(info.Name)
	// Current state moves on: config title changes, a template is
	// added that the backup does not know.
	changed := strings.Replace(rehearseConfig, "title: Test", "title: Changed", 1)
	if err := os.WriteFile(p.ConfigFile, []byte(changed), 0644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(p.TemplateDir, "extra.template"), []byte("x"), 0644); err != nil {
		t.Fatal(err)
	}
	r := p.Rehearse(data)
	if !r.Restorable {
		t.Fatalf("not restorable: %v", r.Blockers)
	}
	byPath := map[string]string{}
	for _, f := range r.Files {
		byPath[f.Path] = f.Change
	}
	if byPath["config.yml"] != "changed" {
		t.Errorf("config change = %s", byPath["config.yml"])
	}
	if byPath["templates/extra.template"] != "kept" {
		t.Errorf("extra template change = %s", byPath["templates/extra.template"])
	}
	if !noteCodes(r.Warnings)["files_kept"] {
		t.Errorf("warnings %v missing files_kept", r.Warnings)
	}
	found := false
	for _, s := range r.Config.SectionsChanged {
		if s == "alerts.general" {
			found = true
		}
	}
	if !found {
		t.Errorf("sections changed = %v, want alerts.general", r.Config.SectionsChanged)
	}
	// Rehearsal must not touch live state.
	got, _ := os.ReadFile(p.ConfigFile)
	if string(got) != changed {
		t.Error("rehearsal modified live config")
	}
}

func TestRehearseInvalidAndForeign(t *testing.T) {
	p := rehearsePaths(t)
	r := p.Rehearse([]byte("not a zip"))
	if r.Restorable || !noteCodes(r.Blockers)["invalid_archive"] {
		t.Errorf("foreign archive report = %+v", r)
	}
	// Backup of an invalid config: restorable must be false with the
	// validation errors surfaced.
	if err := os.WriteFile(p.ConfigFile, []byte("app:\n  mode: mqtt\n"), 0644); err != nil {
		t.Fatal(err)
	}
	info, err := p.Create("manual")
	if err != nil {
		t.Fatal(err)
	}
	data, _ := p.Read(info.Name)
	r = p.Rehearse(data)
	if r.Restorable || !noteCodes(r.Blockers)["config_invalid"] {
		t.Errorf("invalid config report blockers = %v", r.Blockers)
	}
	if len(r.Config.Errors) == 0 {
		t.Error("config errors empty")
	}
}

func TestRedactExportBlocksRestore(t *testing.T) {
	p := rehearsePaths(t)
	info, err := p.Create("manual")
	if err != nil {
		t.Fatal(err)
	}
	data, _ := p.Read(info.Name)
	redacted, fields, err := p.Redact(data)
	if err != nil {
		t.Fatal(err)
	}
	if len(fields) == 0 {
		t.Error("no fields redacted")
	}
	manifest, contents, err := p.Validate(redacted)
	if err != nil {
		t.Fatal(err)
	}
	if !manifest.Redacted {
		t.Error("manifest not marked redacted")
	}
	cfg := string(contents["config.yml"])
	for _, secret := range []string{"frigate-secret", "mqtt-secret", "telegram-secret", "header-secret", "hook-secret", "424242"} {
		if strings.Contains(cfg, secret) {
			t.Errorf("redacted config still contains %s:\n%s", secret, cfg)
		}
	}
	if !strings.Contains(cfg, "REDACTED") || !strings.Contains(cfg, "title: Test") {
		t.Errorf("redacted config lost structure:\n%s", cfg)
	}
	// Restore refuses, rehearsal explains, live state untouched.
	if _, err := p.Restore(redacted); err == nil || !strings.Contains(err.Error(), "redacted") {
		t.Errorf("restore of redacted = %v", err)
	}
	r := p.Rehearse(redacted)
	if r.Restorable || !noteCodes(r.Blockers)["redacted"] {
		t.Errorf("redacted rehearsal blockers = %v", r.Blockers)
	}
	if r.Secrets.State != "redacted" {
		t.Errorf("secrets state = %s", r.Secrets.State)
	}
	got, _ := os.ReadFile(p.ConfigFile)
	if string(got) != rehearseConfig {
		t.Error("live config changed")
	}
	// Double redaction is refused.
	if _, _, err := p.Redact(redacted); err == nil {
		t.Error("double redaction accepted")
	}
}

// Credential-by-path values: the heartbeat ping URL and a webhook
// server URL whose secret rides in the path must not survive a
// redacted export (or the diagnostic bundle's config section, which
// reuses this redactor), while scheme+host stay for diagnosis.
func TestRedactConfigYAMLPathSecrets(t *testing.T) {
	raw := []byte("monitor:\n  enabled: true\n  url: https://hc-ping.com/PINGUUIDSECRET\n" +
		"alerts:\n  webhook:\n    - enabled: true\n      server: https://example.com/hook/WEBHOOKPATHSECRET?key=QUERYSECRET\n" +
		"  bark:\n    - enabled: true\n      server: https://api.day.app\n      device_key: BARKSECRET\n")
	out, fields, err := RedactConfigYAML(raw)
	if err != nil {
		t.Fatal(err)
	}
	for _, secret := range []string{"PINGUUIDSECRET", "WEBHOOKPATHSECRET", "QUERYSECRET", "BARKSECRET"} {
		if strings.Contains(string(out), secret) {
			t.Errorf("redacted config still contains %s:\n%s", secret, out)
		}
	}
	if !strings.Contains(string(out), "https://example.com/REDACTED") {
		t.Errorf("webhook host lost:\n%s", out)
	}
	if !strings.Contains(string(out), "https://api.day.app") {
		t.Errorf("non-secret bark server lost:\n%s", out)
	}
	joined := strings.Join(fields, ",")
	for _, want := range []string{"monitor.url", "alerts.webhook.0.server", "alerts.bark.0.device_key"} {
		if !strings.Contains(joined, want) {
			t.Errorf("fields %v missing %s", fields, want)
		}
	}
}
