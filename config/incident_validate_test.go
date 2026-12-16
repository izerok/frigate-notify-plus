package config

import (
	"strings"
	"testing"

	"github.com/izerok/frigate-notify-plus/models"
	yml "gopkg.in/yaml.v3"
)

// Incident grouping is opt-in: an existing config without the key
// reads as off with the documented defaults, and the key survives a
// YAML round trip when set.
func TestIncidentGroupingDefaultOffAndYAMLRoundTrip(t *testing.T) {
	cfg := Config{}
	cfg.normalizePointerDefaults()
	if cfg.Alerts.General.IncidentGroupingOn() {
		t.Fatal("incident grouping must default off for existing configs")
	}
	if got := cfg.Alerts.General.IncidentWindowSeconds(); got != 180 {
		t.Fatalf("default window=%d, want 180", got)
	}
	if got := cfg.Alerts.General.IncidentLabels(); len(got) != 1 || got[0] != "person" {
		t.Fatalf("default labels=%v, want [person]", got)
	}
	cfg.Alerts.General.IncidentGrouping = models.IncidentGrouping{
		Enabled: models.BoolPtr(true), WindowSeconds: models.IntPtr(300),
		Labels: []string{"person", "dog"}}
	data, err := yml.Marshal(&cfg)
	if err != nil {
		t.Fatalf("marshal: %v", err)
	}
	var back Config
	if err := yml.Unmarshal(data, &back); err != nil {
		t.Fatalf("unmarshal: %v", err)
	}
	g := back.Alerts.General
	if !g.IncidentGroupingOn() || g.IncidentWindowSeconds() != 300 ||
		len(g.IncidentLabels()) != 2 {
		t.Fatalf("incident_grouping lost in YAML round trip: %+v", g.IncidentGrouping)
	}
}

// Out-of-range windows and empty labels are validation errors naming
// the field, so the console can mark them.
func TestIncidentGroupingValidation(t *testing.T) {
	for _, tc := range []struct {
		name string
		ig   models.IncidentGrouping
		want string
	}{
		{"window too small", models.IncidentGrouping{WindowSeconds: models.IntPtr(10)},
			"alerts.general.incident_grouping.window_seconds"},
		{"window too large", models.IncidentGrouping{WindowSeconds: models.IntPtr(3600)},
			"alerts.general.incident_grouping.window_seconds"},
		{"empty label", models.IncidentGrouping{Labels: []string{""}},
			"alerts.general.incident_grouping.labels"},
	} {
		cfg := Config{}
		cfg.Alerts.General.IncidentGrouping = tc.ig
		found := false
		for _, e := range cfg.ValidateOffline() {
			if strings.HasPrefix(e, tc.want) {
				found = true
			}
		}
		if !found {
			t.Errorf("%s: no validation error with prefix %q", tc.name, tc.want)
		}
	}
}
