package apiv1

import (
	"testing"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
)

func barkCfg() config.Config {
	var c config.Config
	c.Alerts.Bark = []models.Bark{{AlertCommon: models.AlertCommon{Enabled: true}, DeviceKey: "k"}}
	return c
}

func TestFirstChannelDefaultsApplied(t *testing.T) {
	oldCfg := config.Config{}
	newCfg := barkCfg()
	applyFirstChannelDefaults(&oldCfg, &newCfg)
	gen := newCfg.Alerts.General
	if gen.Cooldown != 60 || gen.MaxNotificationsPerHour != 30 {
		t.Fatalf("cooldown/cap = %d/%d, want 60/30", gen.Cooldown, gen.MaxNotificationsPerHour)
	}
	if gen.DisconnectAlerts.Enabled == nil || !*gen.DisconnectAlerts.Enabled {
		t.Fatal("disconnect alerts should default on for a new install")
	}
	if gen.GenAI.SummaryIdleTime == nil || *gen.GenAI.SummaryIdleTime != 0 {
		t.Fatal("GenAI idle summary should start off for a new install")
	}
}

func TestFirstChannelDefaultsRespectExplicit(t *testing.T) {
	oldCfg := config.Config{}
	newCfg := barkCfg()
	newCfg.Alerts.General.Cooldown = 5
	newCfg.Alerts.General.MaxNotificationsPerHour = 100
	newCfg.Alerts.General.DisconnectAlerts.Enabled = models.BoolPtr(false)
	newCfg.Alerts.General.GenAI.SummaryIdleTime = models.IntPtr(600)
	applyFirstChannelDefaults(&oldCfg, &newCfg)
	gen := newCfg.Alerts.General
	if gen.Cooldown != 5 || gen.MaxNotificationsPerHour != 100 ||
		*gen.DisconnectAlerts.Enabled || *gen.GenAI.SummaryIdleTime != 600 {
		t.Fatalf("explicit values overwritten: %+v", gen)
	}
}

func TestFirstChannelDefaultsZeroMigration(t *testing.T) {
	oldCfg := barkCfg()
	newCfg := barkCfg()
	applyFirstChannelDefaults(&oldCfg, &newCfg)
	gen := newCfg.Alerts.General
	if gen.Cooldown != 0 || gen.MaxNotificationsPerHour != 0 || gen.DisconnectAlerts.Enabled != nil {
		t.Fatalf("existing install migrated: %+v", gen)
	}
	// Removing the last channel is not a first-channel transition.
	empty := config.Config{}
	applyFirstChannelDefaults(&oldCfg, &empty)
	if empty.Alerts.General.Cooldown != 0 {
		t.Fatal("channel removal must not write defaults")
	}
}
