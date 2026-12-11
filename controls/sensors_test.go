package controls

import (
	"testing"
	"time"
)

func TestSensorOptInTriggerAndReset(t *testing.T) {
	freshStore(t)
	sensorListeners = nil
	var kinds []ChangeKind
	RegisterSensorListener(func(s MotionSensor, kind ChangeKind) {
		kinds = append(kinds, kind)
	})
	EnsureCameraSwitch("front_door")

	// Disabled by default: listed, no aid, trigger is a no-op.
	list := ListSensors()
	if len(list) != 1 || list[0].Enabled || list[0].AID != 0 {
		t.Fatalf("default sensor list = %+v, want one disabled aid-less sensor", list)
	}
	TriggerMotion("front_door")
	if s, _ := GetSensor("front_door"); s.Motion {
		t.Fatal("disabled sensor triggered")
	}

	// Enable: aid from custom pool, structure event.
	s, err := SetSensorEnabled("front_door", true)
	if err != nil {
		t.Fatal(err)
	}
	if s.AID < 100 {
		t.Fatalf("sensor aid = %d, want custom pool 100+", s.AID)
	}
	aid := s.AID

	// Short reset, trigger, motion on + last_triggered; retrigger
	// extends without another state event.
	if err := SetMotionResetSeconds(1); err != nil {
		t.Fatal(err)
	}
	TriggerMotion("front_door")
	TriggerMotion("front_door")
	s, _ = GetSensor("front_door")
	if !s.Motion || s.LastTriggered == nil {
		t.Fatalf("sensor after trigger = %+v, want motion + last_triggered", s)
	}
	// Auto-reset after the quiet period.
	deadline := time.Now().Add(3 * time.Second)
	for {
		s, _ = GetSensor("front_door")
		if !s.Motion {
			break
		}
		if time.Now().After(deadline) {
			t.Fatal("sensor did not auto-reset")
		}
		time.Sleep(50 * time.Millisecond)
	}
	want := []ChangeKind{ChangeStructure, ChangeState, ChangeState}
	if len(kinds) != len(want) {
		t.Fatalf("sensor events = %v, want %v", kinds, want)
	}
	for i := range want {
		if kinds[i] != want[i] {
			t.Fatalf("sensor events = %v, want %v", kinds, want)
		}
	}

	// Hide keeps aid; persistence across reload keeps opt-in + aid +
	// reset period, live motion resets to no-motion.
	if _, err := SetSensorHomeKitHidden("front_door", true); err != nil {
		t.Fatal(err)
	}
	TriggerMotion("front_door")
	LoadSwitches()
	s, _ = GetSensor("front_door")
	if !s.Enabled || !s.HomeKitHidden || s.AID != aid || s.Motion {
		t.Fatalf("sensor after reload = %+v, want enabled+hidden aid %d no motion", s, aid)
	}
	if MotionResetSeconds() != 1 {
		t.Fatalf("reset seconds after reload = %d, want 1", MotionResetSeconds())
	}

	// Disable keeps the row/aid; re-enable reuses the same aid.
	if _, err := SetSensorEnabled("front_door", false); err != nil {
		t.Fatal(err)
	}
	s, err = SetSensorEnabled("front_door", true)
	if err != nil {
		t.Fatal(err)
	}
	if s.AID != aid {
		t.Fatalf("re-enabled aid = %d, want kept %d", s.AID, aid)
	}
}

func TestSensorPruneAndCameraDelete(t *testing.T) {
	freshStore(t)
	sensorListeners = nil
	EnsureCameraSwitch("front_door")
	EnsureCameraSwitch("garage")
	if _, err := SetSensorEnabled("front_door", true); err != nil {
		t.Fatal(err)
	}
	garage, err := SetSensorEnabled("garage", true)
	if err != nil {
		t.Fatal(err)
	}
	// Reconciler prune: garage gone from Frigate -> switch + sensor go.
	PruneCameraSwitches([]string{"front_door"})
	if _, ok := GetSwitch("camera_garage"); ok {
		t.Fatal("garage switch survived prune")
	}
	for _, s := range ListSensors() {
		if s.Camera == "garage" {
			t.Fatalf("garage sensor survived prune: %+v", s)
		}
	}
	// Aid never reused after prune.
	EnsureCameraSwitch("garage")
	s, err := SetSensorEnabled("garage", true)
	if err != nil {
		t.Fatal(err)
	}
	if s.AID <= garage.AID {
		t.Fatalf("new sensor aid = %d, want > pruned %d (never reused)", s.AID, garage.AID)
	}
	// Manual camera-switch delete deletes its sensor too.
	if _, err := DeleteSwitch("camera_front_door"); err != nil {
		t.Fatal(err)
	}
	for _, s := range ListSensors() {
		if s.Camera == "front_door" {
			t.Fatalf("front_door sensor survived camera delete: %+v", s)
		}
	}
}

func TestSensorValidation(t *testing.T) {
	freshStore(t)
	if _, err := SetSensorEnabled("bad/camera", true); err == nil {
		t.Fatal("camera id with slash accepted")
	}
	if _, err := SetSensorHomeKitHidden("nope", true); err == nil {
		t.Fatal("hide for unknown sensor accepted")
	}
	if err := SetMotionResetSeconds(0); err == nil {
		t.Fatal("reset 0 accepted")
	}
	if err := SetMotionResetSeconds(3601); err == nil {
		t.Fatal("reset 3601 accepted")
	}
	if MotionResetSeconds() != DefaultMotionResetSeconds {
		t.Fatalf("default reset = %d, want %d", MotionResetSeconds(), DefaultMotionResetSeconds)
	}
}
