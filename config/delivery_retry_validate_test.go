package config

import (
	"strings"
	"testing"

	"github.com/izerok/frigate-notify-plus/models"
)

// The redelivery queue is opt-in: an old config without the new
// keys normalizes to disabled with safe bounds (zero migration).
func TestNormalizeDeliveryRetryDefaultsOff(t *testing.T) {
	c := &Config{}
	c.normalizePointerDefaults()
	dr := c.Alerts.General.DeliveryRetry
	if dr.Enabled == nil || *dr.Enabled {
		t.Fatal("delivery_retry must default to off")
	}
	if dr.MaxAgeHours == nil || *dr.MaxAgeHours != 6 {
		t.Fatal("max_age_hours must default to 6")
	}
	if dr.MaxEntries == nil || *dr.MaxEntries != 100 {
		t.Fatal("max_entries must default to 100")
	}
	if c.Alerts.General.DisconnectAlerts.ReminderMinutes == nil || *c.Alerts.General.DisconnectAlerts.ReminderMinutes != 0 {
		t.Fatal("disconnect reminder must default to 0 (never)")
	}
	// Explicit values survive.
	c.Alerts.General.DeliveryRetry.Enabled = models.BoolPtr(true)
	c.Alerts.General.DeliveryRetry.MaxAgeHours = models.IntPtr(24)
	c.normalizePointerDefaults()
	if !*c.Alerts.General.DeliveryRetry.Enabled || *c.Alerts.General.DeliveryRetry.MaxAgeHours != 24 {
		t.Fatal("explicit delivery_retry values overwritten")
	}
}

func TestValidateDeliveryRetryRanges(t *testing.T) {
	c := &Config{}
	c.Alerts.General.DeliveryRetry.MaxAgeHours = models.IntPtr(100)
	c.Alerts.General.DeliveryRetry.MaxEntries = models.IntPtr(0)
	c.Alerts.General.DisconnectAlerts.ReminderMinutes = models.IntPtr(2000)
	joined := strings.Join(c.validateHistoryStats(), "\n")
	for _, want := range []string{
		"delivery_retry.max_age_hours",
		"delivery_retry.max_entries",
		"disconnect_alerts.reminder_minutes",
	} {
		if !strings.Contains(joined, want) {
			t.Errorf("range error for %s missing: %v", want, joined)
		}
	}
	c.Alerts.General.DeliveryRetry.MaxAgeHours = models.IntPtr(72)
	c.Alerts.General.DeliveryRetry.MaxEntries = models.IntPtr(1000)
	c.Alerts.General.DisconnectAlerts.ReminderMinutes = models.IntPtr(1440)
	for _, e := range c.validateHistoryStats() {
		if strings.Contains(e, "delivery_retry") || strings.Contains(e, "reminder_minutes") {
			t.Fatalf("boundary values rejected: %v", e)
		}
	}
}
