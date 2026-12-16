package config

import (
	"strings"
	"testing"

	"github.com/izerok/frigate-notify-plus/models"
)

func TestValidateThreatReremindRanges(t *testing.T) {
	c := &Config{}
	c.Alerts.General.ThreatReremind.IntervalMinutes = models.IntPtr(4)
	c.Alerts.General.ThreatReremind.MaxReminders = models.IntPtr(4)
	errs := c.validateHistoryStats()
	joined := strings.Join(errs, "\n")
	if !strings.Contains(joined, "threat_reremind.interval_minutes") ||
		!strings.Contains(joined, "threat_reremind.max_reminders") {
		t.Fatalf("range errors missing: %v", errs)
	}

	c.Alerts.General.ThreatReremind.IntervalMinutes = models.IntPtr(10)
	c.Alerts.General.ThreatReremind.MaxReminders = models.IntPtr(2)
	for _, e := range c.validateHistoryStats() {
		if strings.Contains(e, "threat_reremind") {
			t.Fatalf("valid reremind config rejected: %v", e)
		}
	}
}

func TestNormalizeThreatReremindDefaults(t *testing.T) {
	c := &Config{}
	c.normalizePointerDefaults()
	rr := c.Alerts.General.ThreatReremind
	if rr.Enabled == nil || *rr.Enabled {
		t.Fatal("reremind must default to off")
	}
	if rr.IntervalMinutes == nil || *rr.IntervalMinutes != 10 {
		t.Fatal("interval must default to 10")
	}
	if rr.MaxReminders == nil || *rr.MaxReminders != 2 {
		t.Fatal("max reminders must default to 2")
	}
	// Explicit values survive normalization.
	c.Alerts.General.ThreatReremind.Enabled = models.BoolPtr(true)
	c.Alerts.General.ThreatReremind.MaxReminders = models.IntPtr(3)
	c.normalizePointerDefaults()
	if !*c.Alerts.General.ThreatReremind.Enabled || *c.Alerts.General.ThreatReremind.MaxReminders != 3 {
		t.Fatal("explicit reremind values overwritten")
	}
}
