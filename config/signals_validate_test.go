package config

import (
	"strings"
	"testing"

	"github.com/izerok/frigate-notify-plus/models"
	yml "gopkg.in/yaml.v3"
)

// Old configs (no alerts.profiles / alerts.signals) load unchanged:
// profiles default on (display only), signal rules default empty
// (zero behaviour change), transcription defaults off.
func TestSignalsConfigDefaultsOldConfig(t *testing.T) {
	var cfg Config
	old := []byte("app:\n  mode: reviews\nfrigate:\n  server: http://192.0.2.10:5000\nalerts:\n  general:\n    genai:\n      schedules:\n        - time: \"20:00\"\n          window: today\n  webhook:\n    - enabled: true\n      server: http://127.0.0.1/hook\n")
	if err := yml.Unmarshal(old, &cfg); err != nil {
		t.Fatal(err)
	}
	cfg.normalizePointerDefaults()
	if !cfg.Alerts.Profiles.ProfilesEnabled() {
		t.Error("profiles should default on")
	}
	if len(cfg.Alerts.Signals.Classification) != 0 || len(cfg.Alerts.Signals.Audio) != 0 {
		t.Errorf("signal rules should default empty: %+v", cfg.Alerts.Signals)
	}
	if models.DerefBool(cfg.Alerts.General.GenAI.Schedules[0].IncludeTranscription, true) {
		t.Error("include_transcription should default off")
	}
	if errs := cfg.validateSignals(); len(errs) != 0 {
		t.Errorf("default signals config rejected: %v", errs)
	}
}

func TestSignalsConfigValidation(t *testing.T) {
	cfg := &Config{}
	cfg.Alerts.Webhook = []models.Webhook{{AlertCommon: models.AlertCommon{Enabled: true}}}
	cfg.Alerts.Signals.Classification = []models.ClassificationSignalRule{
		{Model: ""},
		{Model: "a/b", CooldownSeconds: models.IntPtr(-1)},
		{Model: "gate", Targets: []models.RoutingTarget{{Provider: "nope", Index: models.IntPtr(-1)}}},
		{Model: "gate", Targets: []models.RoutingTarget{{Provider: "webhook", Index: models.IntPtr(5)}}},
	}
	cfg.Alerts.Signals.Audio = []models.AudioSignalRule{
		{Types: []string{"dBFS", "smoke_alarm"}, CooldownSeconds: models.IntPtr(90000)},
	}
	errs := strings.Join(cfg.validateSignals(), "\n")
	for _, want := range []string{
		"alerts.signals.classification.0.model",
		"alerts.signals.classification.1.model",
		"alerts.signals.classification.1.cooldown_seconds",
		"alerts.signals.classification.2.targets.0.provider",
		"alerts.signals.classification.3.targets.0.index",
		"alerts.signals.audio.0.types.0",
		"alerts.signals.audio.0.cooldown_seconds",
	} {
		if !strings.Contains(errs, want) {
			t.Errorf("missing %q in:\n%s", want, errs)
		}
	}

	// A well-formed rule set passes, and normalize fills cooldowns.
	cfg.Alerts.Signals.Classification = []models.ClassificationSignalRule{
		{Camera: "front_door", Model: "gate", States: []string{"open"}},
	}
	cfg.Alerts.Signals.Audio = []models.AudioSignalRule{
		{Types: []string{"smoke_alarm", "glass_break"}},
	}
	cfg.normalizePointerDefaults()
	if cfg.Alerts.Signals.Classification[0].CooldownOrDefault() != 0 ||
		cfg.Alerts.Signals.Audio[0].CooldownOrDefault() != 300 {
		t.Errorf("cooldown defaults = %d/%d, want 0/300",
			cfg.Alerts.Signals.Classification[0].CooldownOrDefault(),
			cfg.Alerts.Signals.Audio[0].CooldownOrDefault())
	}
	if errs := cfg.validateSignals(); len(errs) != 0 {
		t.Errorf("valid signals config rejected: %v", errs)
	}
}
