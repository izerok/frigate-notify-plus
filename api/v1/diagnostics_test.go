package apiv1

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/izerok/frigate-notify-plus/config"
)

func TestRedactLogLine(t *testing.T) {
	cases := []struct{ in, mustNotContain, mustContain string }{
		{`POST https://api.telegram.org/bot123456:AAEsecret/sendMessage 401`,
			"AAEsecret", "botREDACTED"},
		{`{"level":"info","token":"abc123secret","msg":"x"}`,
			"abc123secret", "REDACTED"},
		{`device_key=KEYKEYKEY failed`, "KEYKEYKEY", "REDACTED"},
		{`password: hunter2hunter`, "hunter2hunter", "REDACTED"},
		{`plain line about camera front_door`, "", "front_door"},
		// Trace-level config dump shapes: every credential-bearing key
		// the backup redactor strips must also be masked in the log
		// tail, or the "always redacted" bundle leaks them.
		{`{"userkey":"USERKEYSECRET","topic":"TOPICSECRET","chatid":"CHATIDSECRET"}`,
			"USERKEYSECRET", "REDACTED"},
		{`{"topic":"TOPICSECRET"}`, "TOPICSECRET", "REDACTED"},
		{`{"chatid":"CHATIDSECRET"}`, "CHATIDSECRET", "REDACTED"},
		{`{"account":"+8613800000000","recipients":["+8613900000000"]}`,
			"+8613800000000", "REDACTED"},
		{`{"recipients":["+8613900000000"]}`, "+8613900000000", "REDACTED"},
		{`{"urls":["tgram://BOTTOKSECRET/123","mailto://user:MAILPASS@smtp.example.com"]}`,
			"BOTTOKSECRET", "REDACTED"},
		{`{"urls":["mailto://user:MAILPASS@smtp.example.com"]}`, "MAILPASS", "REDACTED"},
		{`{"headers":[{"X-Custom-Auth":"HEADERSECRET"}]}`, "HEADERSECRET", "REDACTED"},
		{`{"params":[{"api_key":"PARAMSECRET"}]}`, "PARAMSECRET", "REDACTED"},
		// The scheme word must not be the only thing masked.
		{`{"Authorization":"Bearer BEARERSECRET"}`, "BEARERSECRET", "REDACTED"},
		{`Authorization: Basic BASICSECRET`, "BASICSECRET", "REDACTED"},
		{`{"webhook":"https://discord.com/api/webhooks/123/WEBHOOKSECRET"}`,
			"WEBHOOKSECRET", "REDACTED"},
		// Short path secrets under url/server keys (heartbeat ping,
		// webhook profile): too short for the token-shape heuristic.
		{`{"monitor":{"url":"https://hc-ping.com/PINGSECRET"}}`, "PINGSECRET", "hc-ping.com/REDACTED"},
		{`{"server":"http://127.0.0.1:9000/hook/SHORTSECRET"}`, "SHORTSECRET", "127.0.0.1:9000/REDACTED"},
	}
	for _, c := range cases {
		out := redactLogLine(c.in)
		if c.mustNotContain != "" && strings.Contains(out, c.mustNotContain) {
			t.Errorf("redactLogLine(%q) = %q, still contains %q", c.in, out, c.mustNotContain)
		}
		if !strings.Contains(out, c.mustContain) {
			t.Errorf("redactLogLine(%q) = %q, want %q", c.in, out, c.mustContain)
		}
	}
}

func TestDiagnosticsBundleRedacts(t *testing.T) {
	dir := t.TempDir()
	cfgPath := filepath.Join(dir, "config.yml")
	if err := os.WriteFile(cfgPath, []byte(
		"frigate:\n  server: http://192.0.2.10:5000\nalerts:\n  bark:\n    - device_key: BARKSECRETKEY\n"),
		0o644); err != nil {
		t.Fatal(err)
	}
	logDir := filepath.Join(dir, "logs")
	if err := os.MkdirAll(logDir, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(logDir, "frigate-notify.log"),
		[]byte("{\"msg\":\"started\"}\n{\"msg\":\"token=LOGSECRET failed\"}\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	oldDir, oldCfg := config.DataDir, config.ConfigFile
	config.DataDir, config.ConfigFile = dir, cfgPath
	defer func() { config.DataDir, config.ConfigFile = oldDir, oldCfg }()

	out, err := GetDiagnostics(context.Background(), &struct{}{})
	if err != nil {
		t.Fatal(err)
	}
	if !out.Body.LogExists || len(out.Body.LogLines) != 2 {
		t.Fatalf("diagnostics log tail wrong: %+v", out.Body)
	}
	bundle := diagnosticBundle()
	for _, secret := range []string{"BARKSECRETKEY", "LOGSECRET"} {
		if strings.Contains(bundle, secret) {
			t.Errorf("bundle leaks %q:\n%s", secret, bundle)
		}
	}
	if !strings.Contains(bundle, "192.0.2.10") {
		t.Errorf("bundle lost non-secret config:\n%s", bundle)
	}
}

func TestDiagnosticsBundle2Sections(t *testing.T) {
	bundle := diagnosticBundle()
	for _, want := range []string{
		"version: " + config.Internal.AppVersion,
		"timezone:", "config_version:", "frigate_api:", "frigate_mqtt:",
		"--- channels (this run) ---",
		"--- recent failed deliveries (newest first, max 20) ---",
	} {
		if !strings.Contains(bundle, want) {
			t.Errorf("bundle missing %q:\n%s", want, bundle)
		}
	}
}
