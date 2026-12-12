package config

import (
	"strings"
	"testing"

	"github.com/izerok/frigate-notify-plus/models"
	yml "gopkg.in/yaml.v3"
)

// Old configs (no alerts.feedback, no feedback buttons) load unchanged
// and normalize to the documented defaults; feedback buttons are valid
// action_buttons values within the existing per-channel caps.
func TestFeedbackConfigDefaultsAndButtons(t *testing.T) {
	var cfg Config
	old := []byte("app:\n  mode: reviews\nfrigate:\n  server: http://192.0.2.10:5000\nalerts:\n  telegram:\n    - enabled: true\n      chatid: 1\n      token: x\n")
	if err := yml.Unmarshal(old, &cfg); err != nil {
		t.Fatal(err)
	}
	cfg.normalizePointerDefaults()
	if !cfg.Alerts.Feedback.FeedbackEnabled() ||
		cfg.Alerts.Feedback.FeedbackMinSamples() != 5 ||
		cfg.Alerts.Feedback.FeedbackWindowDays() != 14 {
		t.Errorf("feedback defaults = %+v", cfg.Alerts.Feedback)
	}
	if errs := cfg.validateFeedback(); len(errs) != 0 {
		t.Errorf("default feedback config rejected: %v", errs)
	}

	cfg.Alerts.Telegram[0].ActionButtons = []string{"ack", "useful", "false_alarm", "silence"}
	cfg.Alerts.Ntfy = []models.Ntfy{{ActionButtons: []string{"useful", "false_alarm", "ack"}}}
	if errs := cfg.validateActions(); len(errs) != 0 {
		t.Errorf("feedback buttons rejected: %v", errs)
	}
	// Caps still bind: 4 feedback-inclusive buttons on ntfy is too many.
	cfg.Alerts.Ntfy[0].ActionButtons = []string{"useful", "false_alarm", "ack", "silence"}
	if errs := cfg.validateActions(); len(errs) == 0 ||
		!strings.Contains(strings.Join(errs, "\n"), "at most 3") {
		t.Errorf("ntfy cap not enforced with feedback buttons: %v", errs)
	}
}

func TestFeedbackConfigRanges(t *testing.T) {
	cfg := &Config{}
	cfg.Alerts.Feedback.MinSamples = models.IntPtr(0)
	cfg.Alerts.Feedback.WindowDays = models.IntPtr(91)
	errs := strings.Join(cfg.validateFeedback(), "\n")
	for _, want := range []string{"alerts.feedback.min_samples", "alerts.feedback.window_days"} {
		if !strings.Contains(errs, want) {
			t.Errorf("missing %q in:\n%s", want, errs)
		}
	}
	cfg.Alerts.Feedback.MinSamples = models.IntPtr(1)
	cfg.Alerts.Feedback.WindowDays = models.IntPtr(7)
	if errs := cfg.validateFeedback(); len(errs) != 0 {
		t.Errorf("boundary values rejected: %v", errs)
	}
	// Explicit disabled survives normalization.
	cfg.Alerts.Feedback.Enabled = models.BoolPtr(false)
	cfg.normalizePointerDefaults()
	if cfg.Alerts.Feedback.FeedbackEnabled() {
		t.Error("explicit feedback.enabled=false overwritten")
	}
}
