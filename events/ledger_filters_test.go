package events

import (
	"testing"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
	"github.com/izerok/frigate-notify-plus/notifier"
)

// TestCheckEventFiltersReasons pins the ledger reason code each
// event-layer gate drops with.
func TestCheckEventFiltersReasons(t *testing.T) {
	orig := config.ConfigData
	origEnabled := config.Internal.Status.Notifications.Enabled
	t.Cleanup(func() {
		config.ConfigData = orig
		config.Internal.Status.Notifications.Enabled = origEnabled
	})
	config.Internal.Status.Notifications.Enabled = true

	base := func() models.Event {
		return models.Event{
			ID: "evt-1", Camera: "front_door", Label: "person",
			HasClip: true, HasSnapshot: true, TopScore: 0.9,
			CurrentZones: []string{"porch"},
		}
	}
	now := time.Now()
	cases := []struct {
		name   string
		mutate func(*models.Event)
		setup  func()
		want   string
	}{
		{"audio", func(e *models.Event) { e.Data.Type = "audio" },
			func() { config.ConfigData.Alerts.General.AudioOnly = "drop" }, notifier.ReasonAudioOnly},
		{"excluded", func(e *models.Event) {},
			func() { config.ConfigData.Frigate.Cameras.Exclude = []string{"front_door"} }, notifier.ReasonCameraExcluded},
		{"no media", func(e *models.Event) { e.HasClip, e.HasSnapshot = false, false },
			func() {}, notifier.ReasonNoMedia},
		{"nosnap", func(e *models.Event) { e.HasSnapshot = false },
			func() { config.ConfigData.Alerts.General.NoSnap = "drop" }, notifier.ReasonNosnap},
		{"quiet", func(e *models.Event) {},
			func() {
				config.ConfigData.Alerts.Quiet = models.Quiet{
					Start: now.Add(-time.Hour).Format("15:04"),
					End:   now.Add(time.Hour).Format("15:04"),
				}
			}, notifier.ReasonQuietGlobal},
		{"zone unzoned", func(e *models.Event) { e.CurrentZones = nil },
			func() { config.ConfigData.Alerts.Zones.Unzoned = "drop" }, notifier.ReasonZoneUnzoned},
		{"zone blocked", func(e *models.Event) {},
			func() { config.ConfigData.Alerts.Zones.Block = []string{"porch"} }, notifier.ReasonZoneBlocked},
		{"zone not allowed", func(e *models.Event) {},
			func() { config.ConfigData.Alerts.Zones.Allow = []string{"driveway"} }, notifier.ReasonZoneBlocked},
		{"label blocked", func(e *models.Event) {},
			func() { config.ConfigData.Alerts.Labels.Block = []string{"person"} }, notifier.ReasonLabelBlocked},
		{"label not allowed", func(e *models.Event) {},
			func() { config.ConfigData.Alerts.Labels.Allow = []string{"car"} }, notifier.ReasonLabelNotAllowed},
		{"min score", func(e *models.Event) { e.TopScore = 0.4 },
			func() { config.ConfigData.Alerts.Labels.MinScore = 60 }, notifier.ReasonMinScore},
		{"sublabel blocked", func(e *models.Event) { e.SubLabel = "neighbor" },
			func() { config.ConfigData.Alerts.SubLabels.Block = []string{"neighbor"} }, notifier.ReasonSublabelBlocked},
		{"license plate", func(e *models.Event) { e.Data.RecognizedLicensePlate = "ABC123" },
			func() { config.ConfigData.Alerts.LicensePlate.Block = []string{"ABC123"} }, notifier.ReasonLicensePlate},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			config.ConfigData = config.Config{}
			tc.setup()
			ev := base()
			tc.mutate(&ev)
			ok, sup := checkEventFilters(ev, false)
			if ok || sup == nil {
				t.Fatalf("checkEventFilters passed, want drop %s", tc.want)
			}
			if sup.reason != tc.want {
				t.Errorf("reason = %q, want %q", sup.reason, tc.want)
			}
			if len(sup.gates) == 0 || sup.gates[len(sup.gates)-1].Outcome != notifier.GateDrop {
				t.Errorf("gates = %+v, want last gate drop", sup.gates)
			}
		})
	}

	// A clean event passes with no suppression.
	config.ConfigData = config.Config{}
	if ok, sup := checkEventFilters(base(), false); !ok || sup != nil {
		t.Errorf("clean event: ok=%v sup=%+v, want pass", ok, sup)
	}
}
