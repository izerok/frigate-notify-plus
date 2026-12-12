package config

import (
	"strings"
	"testing"

	"github.com/izerok/frigate-notify-plus/models"
	yml "gopkg.in/yaml.v3"
)

// WS-C routing config: new fields validate with field paths, and a
// config written before they existed loads with the defaults that keep
// the old behaviour (no_match=all, semantic triggers off, rules on).

func TestValidateRoutingExtensions(t *testing.T) {
	base := func() Config {
		cfg := Config{}
		cfg.Alerts.Webhook = []models.Webhook{{AlertCommon: models.AlertCommon{Enabled: true}}}
		return cfg
	}
	cases := []struct {
		name    string
		mutate  func(*Config)
		wantErr string // prefix; "" means valid
	}{
		{"absent fields valid", func(c *Config) {
			c.Alerts.Routing.Rules = []models.RoutingRule{{Name: "old", Targets: []models.RoutingTarget{{Provider: "webhook", Index: models.IntPtr(0)}}}}
		}, ""},
		{"no_match none valid", func(c *Config) { c.Alerts.Routing.NoMatch = "none" }, ""},
		{"no_match bogus", func(c *Config) { c.Alerts.Routing.NoMatch = "some" },
			"alerts.routing.no_match:"},
		{"max_threat out of range", func(c *Config) {
			c.Alerts.Routing.Rules = []models.RoutingRule{{Name: "r", MaxThreat: models.IntPtr(3)}}
		}, "alerts.routing.rules.0.max_threat:"},
		{"min above max can never match", func(c *Config) {
			c.Alerts.Routing.Rules = []models.RoutingRule{{Name: "r", MinThreat: models.IntPtr(2), MaxThreat: models.IntPtr(0)}}
		}, "alerts.routing.rules.0.max_threat:"},
		{"band valid", func(c *Config) {
			c.Alerts.Routing.Rules = []models.RoutingRule{{Name: "r", MinThreat: models.IntPtr(1), MaxThreat: models.IntPtr(1),
				Targets: []models.RoutingTarget{{Provider: "webhook", Index: models.IntPtr(-1)}}}}
		}, ""},
		{"trigger score out of range", func(c *Config) {
			c.Alerts.Routing.Rules = []models.RoutingRule{{Name: "r", Triggers: []string{"x"}, MinTriggerScore: models.FloatPtr(1.5)}}
		}, "alerts.routing.rules.0.min_trigger_score:"},
		{"empty trigger name", func(c *Config) {
			c.Alerts.Routing.Rules = []models.RoutingRule{{Name: "r", Triggers: []string{""}}}
		}, "alerts.routing.rules.0.triggers.0:"},
		{"full trigger rule valid", func(c *Config) {
			c.Alerts.Routing.SemanticTriggers.Enabled = models.BoolPtr(true)
			c.Alerts.Routing.Rules = []models.RoutingRule{{Name: "r", Enabled: models.BoolPtr(false),
				Triggers: []string{"delivery_person"}, MinTriggerScore: models.FloatPtr(0.7),
				Targets: []models.RoutingTarget{{Provider: "webhook", Index: models.IntPtr(0)}}}}
		}, ""},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			cfg := base()
			tc.mutate(&cfg)
			errs := cfg.validateRouting()
			if tc.wantErr == "" {
				if len(errs) != 0 {
					t.Errorf("expected no errors, got %v", errs)
				}
				return
			}
			if len(errs) != 1 || !strings.HasPrefix(errs[0], tc.wantErr) {
				t.Errorf("errors = %v, want one with prefix %q", errs, tc.wantErr)
			}
		})
	}
}

// TestOldRoutingConfigLoadsUnchanged unmarshals a pre-WS-C routing
// block and checks the defaults, then round-trips a WS-C block through
// YAML to prove the new keys survive a save/load cycle.
func TestOldRoutingConfigLoadsUnchanged(t *testing.T) {
	old := []byte(`
alerts:
  routing:
    rules:
      - name: front door
        cameras: [front_door]
        min_threat: -1
        targets:
          - provider: webhook
            index: 0
`)
	var cfg Config
	if err := yml.Unmarshal(old, &cfg); err != nil {
		t.Fatal(err)
	}
	r := cfg.Alerts.Routing
	if r.NoMatchOrDefault() != "all" || r.SemanticTriggersEnabled() {
		t.Errorf("defaults = no_match %q semantic %v, want all/off", r.NoMatchOrDefault(), r.SemanticTriggersEnabled())
	}
	if len(r.Rules) != 1 || !r.Rules[0].EnabledOrDefault() ||
		models.DerefInt(r.Rules[0].MaxThreat, -1) != -1 || len(r.Rules[0].Triggers) != 0 {
		t.Errorf("old rule = %+v, want enabled, uncapped, no triggers", r.Rules)
	}

	cfg.Alerts.Routing.NoMatch = "none"
	cfg.Alerts.Routing.SemanticTriggers.Enabled = models.BoolPtr(true)
	cfg.Alerts.Routing.Rules[0].Enabled = models.BoolPtr(false)
	cfg.Alerts.Routing.Rules[0].MaxThreat = models.IntPtr(0)
	cfg.Alerts.Routing.Rules[0].Triggers = []string{"delivery_person"}
	cfg.Alerts.Routing.Rules[0].MinTriggerScore = models.FloatPtr(0.7)
	data, err := yml.Marshal(&cfg)
	if err != nil {
		t.Fatal(err)
	}
	var back Config
	if err := yml.Unmarshal(data, &back); err != nil {
		t.Fatal(err)
	}
	br := back.Alerts.Routing
	if br.NoMatch != "none" || !br.SemanticTriggersEnabled() ||
		br.Rules[0].EnabledOrDefault() || models.DerefInt(br.Rules[0].MaxThreat, -1) != 0 ||
		len(br.Rules[0].Triggers) != 1 || models.DerefFloat(br.Rules[0].MinTriggerScore, 0) != 0.7 {
		t.Errorf("round-tripped routing = %+v rule=%+v", br, br.Rules[0])
	}
}
