package homekit

import (
	"testing"

	"github.com/brutella/hap"

	"github.com/izerok/frigate-notify-plus/controls"
)

// TestSensorAccessoryBuild: an enabled sensor becomes a MotionSensor
// accessory carrying its persisted aid and live motion state; a
// disabled or hidden sensor is excluded exactly like a hidden switch;
// the bridge server builds with it present.
func TestSensorAccessoryBuild(t *testing.T) {
	freshControls(t)
	controls.EnsureCameraSwitch("front_door")
	controls.EnsureCameraSwitch("garage")
	sensor, err := controls.SetSensorEnabled("front_door", true)
	if err != nil {
		t.Fatal(err)
	}
	controls.TriggerMotion("front_door")

	_, list, _, _, sensorByCamera := buildAccessories()
	acc := sensorByCamera["front_door"]
	if acc == nil {
		t.Fatal("sensor accessory missing from build")
	}
	if acc.A.Id != sensor.AID {
		t.Fatalf("sensor accessory aid = %d, want persisted %d", acc.A.Id, sensor.AID)
	}
	if !acc.MotionSensor.MotionDetected.Value() {
		t.Fatal("triggered sensor accessory must start motion-detected")
	}
	if sensorByCamera["garage"] != nil {
		t.Fatal("disabled sensor built an accessory")
	}
	// global + 2 camera switches + 1 sensor.
	if len(list) != 4 {
		t.Fatalf("accessory list = %d, want 4", len(list))
	}
	// Hidden sensor excluded, aid kept in the store.
	if _, err := controls.SetSensorHomeKitHidden("front_door", true); err != nil {
		t.Fatal(err)
	}
	_, list, _, _, sensorByCamera = buildAccessories()
	if sensorByCamera["front_door"] != nil || len(list) != 3 {
		t.Fatalf("hidden sensor still built: list=%d", len(list))
	}
	if cur, _ := controls.GetSensor("front_door"); cur.AID != sensor.AID {
		t.Fatalf("hidden sensor aid = %d, want kept %d", cur.AID, sensor.AID)
	}
	buildServer(t, hap.NewMemStore())
}
