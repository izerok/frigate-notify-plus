package events

import (
	"path/filepath"
	"testing"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/controls"
	"github.com/izerok/frigate-notify-plus/notifier"
)

func setupSignalTopics(t *testing.T) *fakeMQTTClient {
	t.Helper()
	orig := config.ConfigData
	t.Cleanup(func() { config.ConfigData = orig })
	config.ConfigData.Frigate.MQTT.Enabled = true
	config.ConfigData.Frigate.MQTT.TopicPrefix = "frigate"
	config.ConfigData.Alerts.Profiles.Enabled = nil // default on
	fake := &fakeMQTTClient{}
	client = fake
	t.Cleanup(func() { client = nil })
	return fake
}

func TestSignalTopicParsing(t *testing.T) {
	setupSignalTopics(t)
	if got := signalTopics(); len(got) != 3 ||
		got[0] != "frigate/profile/state" ||
		got[1] != "frigate/+/classification/+" ||
		got[2] != "frigate/+/audio/+" {
		t.Fatalf("signalTopics = %v", got)
	}
	if !handleSignalTopic("frigate/front_door/classification/gate", []byte("open")) {
		t.Fatal("classification topic not handled")
	}
	states := notifier.ClassificationStates()
	found := false
	for _, st := range states {
		if st.Camera == "front_door" && st.Model == "gate" && st.State == "open" {
			found = true
		}
	}
	if !found {
		t.Fatalf("classification state not tracked: %+v", states)
	}
	// Numeric/aggregate audio suffixes are consumed but ignored;
	// review topics fall through.
	if !handleSignalTopic("frigate/front_door/audio/dBFS", []byte("-42")) {
		t.Fatal("dBFS topic should be consumed")
	}
	if handleSignalTopic("frigate/reviews", []byte("{}")) {
		t.Fatal("reviews topic must fall through")
	}
	if handleSignalTopic("other/front_door/audio/scream", []byte("ON")) {
		t.Fatal("foreign prefix must fall through")
	}
}

func TestPublishFrigateProfile(t *testing.T) {
	fake := setupSignalTopics(t)
	if err := PublishFrigateProfile("away"); err != nil {
		t.Fatal(err)
	}
	pub, ok := fake.lastPublish("frigate/profile/set")
	if !ok || pub.payload != "away" || pub.retained {
		t.Fatalf("profile publish = %+v ok=%v", pub, ok)
	}
	if err := PublishFrigateProfile("bad/name"); err == nil {
		t.Fatal("slash profile name accepted")
	}
	off := false
	config.ConfigData.Alerts.Profiles.Enabled = &off
	if err := PublishFrigateProfile("away"); err == nil {
		t.Fatal("publish allowed while profiles disabled")
	}
}

func TestSceneActivationPublishesProfile(t *testing.T) {
	fake := setupSignalTopics(t)
	config.ConfigFile = filepath.Join(t.TempDir(), "config.yml")
	controls.LoadSwitches()
	InitSignals()
	if _, err := controls.CreateSceneWithProfile("离家", "away_sig",
		[]controls.SceneAction{{Slug: "global", On: true}}, "away"); err != nil {
		t.Fatal(err)
	}
	if _, err := controls.ActivateScene("away_sig", controls.SourceConsole); err != nil {
		t.Fatal(err)
	}
	pub, ok := fake.lastPublish("frigate/profile/set")
	if !ok || pub.payload != "away" {
		t.Fatalf("scene profile publish = %+v ok=%v", pub, ok)
	}
	// Reflective state: bound profile not yet echoed as active, so
	// the scene must not read active until the state arrives.
	sc, _ := controls.GetScene("away_sig")
	if sc.Active {
		t.Fatal("profile-bound scene active before profile echo")
	}
	notifier.RecordProfileState("away")
	sc, _ = controls.GetScene("away_sig")
	if !sc.Active {
		t.Fatal("profile-bound scene not active after matching echo")
	}
}
