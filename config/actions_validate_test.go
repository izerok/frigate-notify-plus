package config

import (
	"strings"
	"testing"

	"github.com/izerok/frigate-notify-plus/models"
)

func TestValidateActions(t *testing.T) {
	cfg := &Config{}
	cfg.Alerts.Actions.CallbackBaseURL = "http://192.0.2.10:8000"
	cfg.Alerts.Ntfy = []models.Ntfy{{ActionButtons: []string{"ack", "silence"}}}
	cfg.Alerts.Bark = []models.Bark{{AckAction: "delete"}}
	if errs := cfg.validateActions(); len(errs) != 0 {
		t.Errorf("valid actions config rejected: %v", errs)
	}

	cfg.Alerts.Actions.CallbackBaseURL = "192.0.2.10:8000"
	cfg.Alerts.Ntfy[0].ActionButtons = []string{"ack", "ack", "bogus", "silence", "restore"}
	cfg.Alerts.Telegram = []models.Telegram{{ActionButtons: []string{"ack", "snooze", "silence", "silence_all", "restore"}}}
	cfg.Alerts.Bark[0].AckAction = "explode"
	errs := cfg.validateActions()
	joined := strings.Join(errs, "\n")
	for _, want := range []string{
		"alerts.actions.callback_base_url",
		"alerts.ntfy.0.action_buttons: at most 3",
		"duplicate action button",
		"unknown action button",
		"alerts.telegram.0.action_buttons: at most 4",
		"alerts.bark.0.ack_action",
	} {
		if !strings.Contains(joined, want) {
			t.Errorf("missing validation error %q in:\n%s", want, joined)
		}
	}
}

func TestActionsPointerDefaults(t *testing.T) {
	cfg := &Config{}
	cfg.Alerts.Bark = []models.Bark{{}}
	cfg.Alerts.Ntfy = []models.Ntfy{{}}
	cfg.Alerts.Gotify = []models.Gotify{{}}
	cfg.normalizePointerDefaults()
	if !models.DerefBool(cfg.Alerts.Bark[0].UpdateInPlace, false) {
		t.Error("bark update_in_place should default on")
	}
	if cfg.Alerts.Bark[0].AckAction != "update" {
		t.Errorf("bark ack_action = %q, want update", cfg.Alerts.Bark[0].AckAction)
	}
	if models.DerefBool(cfg.Alerts.Ntfy[0].ActionsEnabled, true) {
		t.Error("ntfy actions_enabled should default off")
	}
	if models.DerefBool(cfg.Alerts.Gotify[0].ActionsEnabled, true) {
		t.Error("gotify actions_enabled should default off")
	}
	// Explicit false survives normalization.
	cfg.Alerts.Bark[0].UpdateInPlace = models.BoolPtr(false)
	cfg.normalizePointerDefaults()
	if models.DerefBool(cfg.Alerts.Bark[0].UpdateInPlace, true) {
		t.Error("explicit update_in_place=false was overwritten")
	}
}
