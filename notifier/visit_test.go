package notifier

import (
	"testing"
	"time"

	"github.com/izerok/frigate-notify-plus/models"
)

// Audit A1 acceptance: 20 same-label triggers in 10 minutes at the
// default (balanced) level produce at most 2 notifications — the first
// alert plus one closing summary — and the three levels are monotonic.
func stubVisitDispatch(t *testing.T) *[]*visitState {
	t.Helper()
	var got []*visitState
	old := visitSummaryDispatch
	visitSummaryDispatch = func(v *visitState) { got = append(got, v) }
	t.Cleanup(func() { visitSummaryDispatch = old })
	return &got
}

func TestVisitMergeFloodSimulation(t *testing.T) {
	stubVisitDispatch(t)
	base := time.Date(2026, 12, 16, 12, 0, 0, 0, time.UTC)
	for _, tc := range []struct {
		level string
		want  int // alerts that pass the gate in 10 min, every 30s
	}{
		{"quiet", 1},
		{"balanced", 1},
		{"sensitive", 1},
		{"off", 20},
	} {
		tr := &visitTracker{}
		settings := models.General{VisitMerge: tc.level}
		passed := 0
		for i := 0; i < 20; i++ {
			merged, _, _ := tr.check("front_door", "person", settings, base.Add(time.Duration(i*30)*time.Second))
			if !merged {
				passed++
			}
		}
		if passed != tc.want {
			t.Errorf("%s: %d alerts passed, want %d", tc.level, passed, tc.want)
		}
		// After a full quiet window the visit closes with one summary
		// (suppressed dispatch in tests: no senders configured, the
		// ledger entry is the record) and state is dropped.
		window := time.Duration(models.VisitMergeWindowSeconds(tc.level)) * time.Second
		done := tr.flushExpired(base.Add(10*time.Minute + window))
		if tc.level == "off" {
			if len(done) != 0 {
				t.Errorf("off: %d summaries, want 0", len(done))
			}
			continue
		}
		if len(done) != 1 || done[0].merged != 19 {
			t.Errorf("%s: summaries=%d merged=%v, want 1 summary folding 19", tc.level, len(done), done)
		}
		if passed+len(done) > 2 {
			t.Errorf("%s: %d notifications total, want <=2", tc.level, passed+len(done))
		}
	}
}

// A new visit after a quiet gap notifies immediately; different
// camera/label pairs never fold into each other.
func TestVisitMergeNewVisitAndKeys(t *testing.T) {
	stubVisitDispatch(t)
	base := time.Date(2026, 12, 16, 12, 0, 0, 0, time.UTC)
	tr := &visitTracker{}
	settings := models.General{VisitMerge: "sensitive"} // 2m window
	if merged, _, _ := tr.check("front_door", "person", settings, base); merged {
		t.Fatal("first alert merged")
	}
	if merged, _, _ := tr.check("front_door", "car", settings, base.Add(time.Minute)); merged {
		t.Fatal("different label merged")
	}
	if merged, _, _ := tr.check("garage", "person", settings, base.Add(time.Minute)); merged {
		t.Fatal("different camera merged")
	}
	if merged, _, n := tr.check("front_door", "person", settings, base.Add(time.Minute)); !merged || n != 1 {
		t.Fatalf("repeat merged=%v n=%d, want true/1", merged, n)
	}
	// 2m of silence after the last repeat: a new visit passes.
	if merged, _, _ := tr.check("front_door", "person", settings, base.Add(3*time.Minute)); merged {
		t.Fatal("new visit after quiet gap merged")
	}
}

// Stock configs keep their semantics: unset level + an existing
// cooldown means merging stays off until a level is chosen explicitly;
// unset with no cooldown defaults to balanced.
func TestEffectiveVisitMergeLegacy(t *testing.T) {
	cases := []struct {
		g    models.General
		want string
	}{
		{models.General{}, "balanced"},
		{models.General{Cooldown: 60}, "legacy"},
		{models.General{CameraCooldown: map[string]int{"front_door": 120}}, "legacy"},
		{models.General{CameraCooldown: map[string]int{"front_door": 0}}, "balanced"},
		{models.General{Cooldown: 60, VisitMerge: "quiet"}, "quiet"},
		{models.General{VisitMerge: "off"}, "off"},
		{models.General{VisitMerge: "bogus"}, "balanced"},
	}
	for _, tc := range cases {
		if got := tc.g.EffectiveVisitMerge(); got != tc.want {
			t.Errorf("%+v: %q, want %q", tc.g, got, tc.want)
		}
	}
	if models.VisitMergeWindowSeconds("legacy") != 0 || models.VisitMergeWindowSeconds("off") != 0 {
		t.Error("legacy/off must disable merging")
	}
}
