package config

import (
	"testing"

	"github.com/izerok/frigate-notify-plus/models"
)

func genaiWaitConfig(genaiEnabled, flag bool) *Config {
	c := &Config{}
	c.Alerts.General.GenAI.Enabled = models.BoolPtr(genaiEnabled)
	c.Alerts.Bark = []models.Bark{{
		AlertCommon: models.AlertCommon{Enabled: true, SendAfterGenAI: flag},
		DeviceKey:   "key",
	}}
	return c
}

func TestValidateGenAIWaitEnable(t *testing.T) {
	// Newly enabling while GenAI is off: rejected.
	if errs := ValidateGenAIWaitEnable(genaiWaitConfig(false, false), genaiWaitConfig(false, true)); len(errs) != 1 {
		t.Errorf("newly enabling with GenAI off: got %v, want 1 error", errs)
	}
	// Pre-existing flag + GenAI turned off: allowed (inert, no trap).
	if errs := ValidateGenAIWaitEnable(genaiWaitConfig(true, true), genaiWaitConfig(false, true)); len(errs) != 0 {
		t.Errorf("pre-existing flag with GenAI off: got %v, want no errors", errs)
	}
	// Enabling with GenAI on: allowed.
	if errs := ValidateGenAIWaitEnable(genaiWaitConfig(true, false), genaiWaitConfig(true, true)); len(errs) != 0 {
		t.Errorf("enabling with GenAI on: got %v, want no errors", errs)
	}
	// GenAI absent (nil) reads as enabled: allowed.
	new := genaiWaitConfig(true, true)
	new.Alerts.General.GenAI.Enabled = nil
	if errs := ValidateGenAIWaitEnable(genaiWaitConfig(false, false), new); len(errs) != 0 {
		t.Errorf("enabling with GenAI absent: got %v, want no errors", errs)
	}
}

func TestValidateGenAIWaitTimeoutRange(t *testing.T) {
	c := &Config{}
	c.Alerts.General.GenAI.WaitTimeoutSeconds = models.IntPtr(5)
	if errs := c.validateGenAIWait(); len(errs) != 1 {
		t.Errorf("timeout 5: got %v, want 1 error", errs)
	}
	c.Alerts.General.GenAI.WaitTimeoutSeconds = models.IntPtr(1801)
	if errs := c.validateGenAIWait(); len(errs) != 1 {
		t.Errorf("timeout 1801: got %v, want 1 error", errs)
	}
	c.Alerts.General.GenAI.WaitTimeoutSeconds = models.IntPtr(120)
	if errs := c.validateGenAIWait(); len(errs) != 0 {
		t.Errorf("timeout 120: got %v, want no errors", errs)
	}
	c.Alerts.General.GenAI.WaitTimeoutSeconds = nil
	if errs := c.validateGenAIWait(); len(errs) != 0 {
		t.Errorf("timeout absent: got %v, want no errors", errs)
	}
}
