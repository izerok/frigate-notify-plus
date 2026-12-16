package config

import (
	"strings"
	"testing"

	"github.com/izerok/frigate-notify-plus/models"
	yml "gopkg.in/yaml.v3"
)

// Standby rerouting + silence recap config: absent keys keep the old
// behaviour (no rerouting, recap off); a standby must name a real
// other profile; mutual standbys are allowed (one hop, no loop).
func TestValidateFallbacks(t *testing.T) {
	base := func() Config {
		cfg := Config{}
		cfg.Alerts.Telegram = []models.Telegram{{AlertCommon: models.AlertCommon{Enabled: true}}}
		cfg.Alerts.Bark = []models.Bark{{AlertCommon: models.AlertCommon{Enabled: false}}}
		return cfg
	}
	cases := []struct {
		name    string
		mutate  func(*Config)
		wantErr string
	}{
		{"absent fallback valid", func(c *Config) {}, ""},
		{"standby to disabled profile valid", func(c *Config) {
			c.Alerts.Telegram[0].Fallback = &models.FallbackTarget{Provider: "bark", Index: models.IntPtr(0)}
		}, ""},
		{"mutual standby valid", func(c *Config) {
			c.Alerts.Telegram[0].Fallback = &models.FallbackTarget{Provider: "bark", Index: models.IntPtr(0)}
			c.Alerts.Bark[0].Fallback = &models.FallbackTarget{Provider: "telegram", Index: models.IntPtr(0)}
		}, ""},
		{"self standby rejected", func(c *Config) {
			c.Alerts.Telegram[0].Fallback = &models.FallbackTarget{Provider: "telegram", Index: models.IntPtr(0)}
		}, "alerts.telegram.0.fallback:"},
		{"unknown provider rejected", func(c *Config) {
			c.Alerts.Telegram[0].Fallback = &models.FallbackTarget{Provider: "pager", Index: models.IntPtr(0)}
		}, "alerts.telegram.0.fallback.provider:"},
		{"index out of range rejected", func(c *Config) {
			c.Alerts.Telegram[0].Fallback = &models.FallbackTarget{Provider: "bark", Index: models.IntPtr(2)}
		}, "alerts.telegram.0.fallback.index:"},
		{"negative index rejected", func(c *Config) {
			c.Alerts.Telegram[0].Fallback = &models.FallbackTarget{Provider: "bark", Index: models.IntPtr(-1)}
		}, "alerts.telegram.0.fallback.index:"},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			cfg := base()
			tc.mutate(&cfg)
			errs := cfg.validateFallbacks()
			if tc.wantErr == "" {
				if len(errs) > 0 {
					t.Errorf("unexpected errors: %v", errs)
				}
				return
			}
			found := false
			for _, e := range errs {
				if strings.HasPrefix(e, tc.wantErr) {
					found = true
				}
			}
			if !found {
				t.Errorf("errors = %v, want prefix %q", errs, tc.wantErr)
			}
		})
	}
}

func TestSilenceRecapDefaultOffAndYAMLRoundTrip(t *testing.T) {
	cfg := Config{}
	cfg.normalizePointerDefaults()
	if cfg.Alerts.General.SilenceRecapOn() {
		t.Fatal("silence recap must default off for existing configs")
	}
	cfg.Alerts.General.SilenceRecap.Enabled = models.BoolPtr(true)
	cfg.Alerts.Webhook = []models.Webhook{{
		AlertCommon: models.AlertCommon{Enabled: true,
			Fallback: &models.FallbackTarget{Provider: "bark", Index: models.IntPtr(0)}},
		Server: "http://127.0.0.1/hook",
	}}
	data, err := yml.Marshal(&cfg)
	if err != nil {
		t.Fatalf("marshal: %v", err)
	}
	var back Config
	if err := yml.Unmarshal(data, &back); err != nil {
		t.Fatalf("unmarshal: %v", err)
	}
	if !back.Alerts.General.SilenceRecapOn() {
		t.Error("silence_recap.enabled lost in YAML round trip")
	}
	fb := back.Alerts.Webhook[0].Fallback
	if fb == nil || fb.Provider != "bark" || models.DerefInt(fb.Index, -1) != 0 {
		t.Errorf("webhook fallback lost in YAML round trip: %+v", fb)
	}
}
