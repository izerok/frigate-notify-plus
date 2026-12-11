package events

import (
	"path/filepath"
	"testing"
	"time"

	mqtt "github.com/eclipse/paho.mqtt.golang"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/controls"
)

// fakeMQTTClient records publishes/subscribes for the controls
// transport tests. Only the methods the transport calls do anything.
type fakeMQTTClient struct {
	published   []fakePublish
	subscribed  []string
	unsubscribe []string
}

type fakePublish struct {
	topic    string
	retained bool
	payload  string
}

type fakeToken struct{}

func (fakeToken) Wait() bool                     { return true }
func (fakeToken) WaitTimeout(time.Duration) bool { return true }
func (fakeToken) Done() <-chan struct{}          { ch := make(chan struct{}); close(ch); return ch }
func (fakeToken) Error() error                   { return nil }

func (f *fakeMQTTClient) IsConnected() bool      { return true }
func (f *fakeMQTTClient) IsConnectionOpen() bool { return true }
func (f *fakeMQTTClient) Connect() mqtt.Token    { return fakeToken{} }
func (f *fakeMQTTClient) Disconnect(uint)        {}
func (f *fakeMQTTClient) Publish(topic string, qos byte, retained bool, payload interface{}) mqtt.Token {
	f.published = append(f.published, fakePublish{topic, retained, payload.(string)})
	return fakeToken{}
}
func (f *fakeMQTTClient) Subscribe(topic string, qos byte, callback mqtt.MessageHandler) mqtt.Token {
	f.subscribed = append(f.subscribed, topic)
	return fakeToken{}
}
func (f *fakeMQTTClient) SubscribeMultiple(filters map[string]byte, callback mqtt.MessageHandler) mqtt.Token {
	return fakeToken{}
}
func (f *fakeMQTTClient) Unsubscribe(topics ...string) mqtt.Token {
	f.unsubscribe = append(f.unsubscribe, topics...)
	return fakeToken{}
}
func (f *fakeMQTTClient) AddRoute(topic string, callback mqtt.MessageHandler) {}
func (f *fakeMQTTClient) OptionsReader() mqtt.ClientOptionsReader {
	return mqtt.ClientOptionsReader{}
}

type fakeMessage struct {
	topic   string
	payload []byte
}

func (m fakeMessage) Duplicate() bool   { return false }
func (m fakeMessage) Qos() byte         { return 1 }
func (m fakeMessage) Retained() bool    { return false }
func (m fakeMessage) Topic() string     { return m.topic }
func (m fakeMessage) MessageID() uint16 { return 1 }
func (m fakeMessage) Payload() []byte   { return m.payload }
func (m fakeMessage) Ack()              {}

func (f *fakeMQTTClient) lastPublish(topic string) (fakePublish, bool) {
	for i := len(f.published) - 1; i >= 0; i-- {
		if f.published[i].topic == topic {
			return f.published[i], true
		}
	}
	return fakePublish{}, false
}

// TestSceneMQTTContract: scene state is retained reflective state, set
// ON activates, set OFF re-publishes state without flipping members,
// delete clears retained state and unsubscribes.
func TestSceneMQTTContract(t *testing.T) {
	config.ConfigFile = filepath.Join(t.TempDir(), "config.yml")
	config.ConfigData.Frigate.MQTT.Enabled = true
	controls.LoadSwitches()
	fake := &fakeMQTTClient{}
	client = fake
	defer func() {
		client = nil
		// Restore shared state other tests in this package rely on:
		// the scene activation flipped the global switch OFF.
		_, _ = controls.SetSwitch("global", true, controls.SourceAPI)
		config.ConfigData.Frigate.MQTT.Enabled = false
	}()

	if _, err := controls.CreateScene("夜间", "night", []controls.SceneAction{
		{Slug: "global", On: false},
	}); err != nil {
		t.Fatal(err)
	}
	// Structure event: state published retained (OFF, global still ON),
	// set topic subscribed.
	onSceneChanged(controls.Scene{Slug: "night"}, controls.ChangeStructure, controls.SourceConsole)
	pub, ok := fake.lastPublish("frigate-notify-plus/scene/night/state")
	if !ok || !pub.retained || pub.payload != "OFF" {
		t.Fatalf("scene state publish = %+v ok=%v, want retained OFF", pub, ok)
	}
	foundSub := false
	for _, topic := range fake.subscribed {
		if topic == "frigate-notify-plus/scene/night/set" {
			foundSub = true
		}
	}
	if !foundSub {
		t.Fatalf("scene set topic not subscribed: %v", fake.subscribed)
	}

	// Set ON activates: global flips OFF.
	onSceneSetMessage(fake, fakeMessage{"frigate-notify-plus/scene/night/set", []byte("ON")})
	if controls.GlobalEnabled() {
		t.Fatal("scene set ON did not activate")
	}
	// Reflective state now ON when republished (switch flip path).
	publishAllSceneStates(fake)
	pub, _ = fake.lastPublish("frigate-notify-plus/scene/night/state")
	if pub.payload != "ON" {
		t.Fatalf("reflective scene state = %q, want ON", pub.payload)
	}

	// Set OFF: no inverse — members unchanged, state re-published ON.
	onSceneSetMessage(fake, fakeMessage{"frigate-notify-plus/scene/night/set", []byte("OFF")})
	if controls.GlobalEnabled() {
		t.Fatal("scene set OFF flipped members (must be a no-op)")
	}
	pub, _ = fake.lastPublish("frigate-notify-plus/scene/night/state")
	if pub.payload != "ON" {
		t.Fatalf("after set OFF state = %q, want re-published ON", pub.payload)
	}

	// Unknown payload / unknown scene are ignored.
	onSceneSetMessage(fake, fakeMessage{"frigate-notify-plus/scene/night/set", []byte("TOGGLE")})
	onSceneSetMessage(fake, fakeMessage{"frigate-notify-plus/scene/nope/set", []byte("ON")})

	// Delete: retained cleared, unsubscribed.
	if _, err := controls.DeleteScene("night"); err != nil {
		t.Fatal(err)
	}
	onSceneChanged(controls.Scene{Slug: "night"}, controls.ChangeStructure, controls.SourceConsole)
	pub, _ = fake.lastPublish("frigate-notify-plus/scene/night/state")
	if pub.payload != "" || !pub.retained {
		t.Fatalf("delete publish = %+v, want retained empty", pub)
	}
	foundUnsub := false
	for _, topic := range fake.unsubscribe {
		if topic == "frigate-notify-plus/scene/night/set" {
			foundUnsub = true
		}
	}
	if !foundUnsub {
		t.Fatalf("scene set topic not unsubscribed: %v", fake.unsubscribe)
	}
}
