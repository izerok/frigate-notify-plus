package events

import (
	"path/filepath"
	"testing"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/controls"
)

// TestSensorMQTTContract: motion state is retained ON/OFF on
// <prefix>/sensor/<camera>/motion while the sensor is enabled;
// disabling clears the retained state.
func TestSensorMQTTContract(t *testing.T) {
	config.ConfigFile = filepath.Join(t.TempDir(), "config.yml")
	config.ConfigData.Frigate.MQTT.Enabled = true
	controls.LoadSwitches()
	fake := &fakeMQTTClient{}
	client = fake
	defer func() {
		client = nil
		config.ConfigData.Frigate.MQTT.Enabled = false
	}()

	controls.EnsureCameraSwitch("front_door")
	if _, err := controls.SetSensorEnabled("front_door", true); err != nil {
		t.Fatal(err)
	}
	onSensorChanged(controls.MotionSensor{Camera: "front_door"}, controls.ChangeStructure)
	pub, ok := fake.lastPublish("frigate-notify-plus/sensor/front_door/motion")
	if !ok || !pub.retained || pub.payload != "OFF" {
		t.Fatalf("sensor enable publish = %+v ok=%v, want retained OFF", pub, ok)
	}

	controls.TriggerMotion("front_door")
	onSensorChanged(controls.MotionSensor{Camera: "front_door"}, controls.ChangeState)
	pub, _ = fake.lastPublish("frigate-notify-plus/sensor/front_door/motion")
	if pub.payload != "ON" || !pub.retained {
		t.Fatalf("sensor motion publish = %+v, want retained ON", pub)
	}

	// Reconnect republishes enabled sensors.
	onControlsConnected(fake)
	pub, _ = fake.lastPublish("frigate-notify-plus/sensor/front_door/motion")
	if pub.payload != "ON" {
		t.Fatalf("reconnect sensor publish = %+v, want ON", pub)
	}

	// Disable clears retained state.
	if _, err := controls.SetSensorEnabled("front_door", false); err != nil {
		t.Fatal(err)
	}
	onSensorChanged(controls.MotionSensor{Camera: "front_door"}, controls.ChangeStructure)
	pub, _ = fake.lastPublish("frigate-notify-plus/sensor/front_door/motion")
	if pub.payload != "" || !pub.retained {
		t.Fatalf("sensor disable publish = %+v, want retained empty", pub)
	}
}
