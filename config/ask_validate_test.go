package config

import (
	"testing"

	"github.com/izerok/frigate-notify-plus/models"
	yml "gopkg.in/yaml.v3"
)

// Old configs (no alerts.general.ask_genai_enabled) load unchanged
// and normalize to on; an explicit false survives normalization and
// a YAML round trip.
func TestAskGenAIConfigDefaultAndOff(t *testing.T) {
	var cfg Config
	old := []byte("app:\n  mode: reviews\nfrigate:\n  server: http://192.0.2.10:5000\nalerts:\n  telegram:\n    - enabled: true\n      chatid: 1\n      token: x\n")
	if err := yml.Unmarshal(old, &cfg); err != nil {
		t.Fatal(err)
	}
	if cfg.Alerts.General.AskGenAIEnabled != nil {
		t.Fatalf("old config materialized ask_genai_enabled: %v", *cfg.Alerts.General.AskGenAIEnabled)
	}
	if !cfg.Alerts.General.AskGenAIOn() {
		t.Error("unset ask_genai_enabled must read as on")
	}
	cfg.normalizePointerDefaults()
	if cfg.Alerts.General.AskGenAIEnabled == nil || !*cfg.Alerts.General.AskGenAIEnabled {
		t.Errorf("normalized ask_genai_enabled = %v, want explicit true", cfg.Alerts.General.AskGenAIEnabled)
	}

	cfg.Alerts.General.AskGenAIEnabled = models.BoolPtr(false)
	cfg.normalizePointerDefaults()
	if cfg.Alerts.General.AskGenAIOn() {
		t.Error("explicit false was normalized away")
	}
	out, err := yml.Marshal(&cfg)
	if err != nil {
		t.Fatal(err)
	}
	var back Config
	if err := yml.Unmarshal(out, &back); err != nil {
		t.Fatal(err)
	}
	if back.Alerts.General.AskGenAIOn() {
		t.Errorf("ask_genai_enabled=false lost in YAML round trip:\n%s", out)
	}
}
