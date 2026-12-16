package config

import (
	"testing"

	"github.com/izerok/frigate-notify-plus/models"
)

// Backfill is opt-in: an old config without the key normalizes to
// disabled (zero migration), explicit true survives.
func TestNormalizeMQTTBackfillDefaultsOff(t *testing.T) {
	c := &Config{}
	c.normalizePointerDefaults()
	if c.Alerts.General.MQTTBackfill.Enabled == nil || *c.Alerts.General.MQTTBackfill.Enabled {
		t.Fatal("mqtt_backfill must default to off")
	}
	if c.Alerts.General.MQTTBackfillOn() {
		t.Fatal("MQTTBackfillOn must be false by default")
	}
	c.Alerts.General.MQTTBackfill.Enabled = models.BoolPtr(true)
	c.normalizePointerDefaults()
	if !c.Alerts.General.MQTTBackfillOn() {
		t.Fatal("explicit mqtt_backfill.enabled=true overwritten")
	}
}
