package events

// Frigate 0.18.x compatibility surface. The payloads below are
// CONSTRUCTED samples shaped after the models in models/event.go and
// models/reviews.go (no captured live Frigate traffic is in the repo);
// they pin the fields this app actually consumes. Frigate 0.19 has not
// been released, so nothing here claims 0.19 compatibility.

import (
	"encoding/json"
	"testing"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
	"github.com/izerok/frigate-notify-plus/notifier"
)

// Constructed after the frigate/reviews MQTT payload (0.18 shape):
// before/after review objects with GenAI metadata under data.metadata.
const gtBReviewPayload = `{
  "type": "update",
  "before": {"id": "1765879200.123-abc", "camera": "front_door",
    "start_time": 1765879200.123, "end_time": 0, "severity": "alert",
    "thumb_path": "/media/frigate/clips/review-thumb-front_door.jpg",
    "data": {"detections": ["1765879201.456-def"], "objects": ["person"],
             "sub_labels": [], "zones": ["porch"], "audio": []}},
  "after": {"id": "1765879200.123-abc", "camera": "front_door",
    "start_time": 1765879200.123, "end_time": 1765879260.5, "severity": "alert",
    "thumb_path": "/media/frigate/clips/review-thumb-front_door.jpg",
    "data": {"detections": ["1765879201.456-def"], "objects": ["person"],
             "sub_labels": ["courier"], "zones": ["porch"], "audio": ["speech"],
             "metadata": {
               "title": "Courier at the door",
               "scene": "A courier approaches the front door with a parcel.",
               "shortSummary": "A parcel was delivered to the porch.",
               "confidence": 0.85,
               "potential_threat_level": 1,
               "other_concerns": ["gate left open"],
               "observations": ["A van arrives.", "A parcel is left."],
               "time": "2026-12-16T10:00:00"}}}
}`

// Constructed after the frigate/events MQTT payload (0.18 shape).
const gtBEventPayload = `{
  "type": "end",
  "before": {"id": "1765879201.456-def", "camera": "front_door", "label": "person",
    "sub_label": "courier", "start_time": 1765879201.456, "end_time": null,
    "has_clip": true, "has_snapshot": true, "top_score": 0.91,
    "zones": ["porch"], "current_zones": ["porch"], "entered_zones": ["porch"],
    "false_positive": false, "retain_indefinitely": false,
    "data": {"top_score": 0.93, "score": 0.88, "type": "object",
             "attributes": [{"label": "face"}],
             "recognized_license_plate": "", "description": ""}},
  "after": {"id": "1765879201.456-def", "camera": "front_door", "label": "person",
    "sub_label": "courier", "start_time": 1765879201.456, "end_time": 1765879260.5,
    "has_clip": true, "has_snapshot": true, "top_score": 0.91,
    "zones": ["porch"], "current_zones": [], "entered_zones": ["porch"],
    "data": {"top_score": 0.93, "score": 0.88, "type": "object",
             "attributes": [{"label": "face"}]}}
}`

func TestFrigateReviewPayloadParse(t *testing.T) {
	var msg models.MQTTReview
	if err := json.Unmarshal([]byte(gtBReviewPayload), &msg); err != nil {
		t.Fatal(err)
	}
	if msg.Type != "update" {
		t.Errorf("type = %q", msg.Type)
	}
	after := msg.After.Review
	if after.ID != "1765879200.123-abc" || after.Camera != "front_door" || after.Severity != "alert" {
		t.Errorf("after = %+v", after)
	}
	if len(after.Data.Detections) != 1 || after.Data.Objects[0] != "person" ||
		after.Data.SubLabels[0] != "courier" || after.Data.Zones[0] != "porch" ||
		after.Data.Audio[0] != "speech" {
		t.Errorf("data = %+v", after.Data)
	}
	meta := after.Data.Metadata
	if meta == nil {
		t.Fatal("GenAI metadata lost in parse")
	}
	if meta.Title != "Courier at the door" || meta.ShortSummary != "A parcel was delivered to the porch." ||
		meta.Confidence != 0.85 || meta.PotentialThreatLevel != 1 ||
		len(meta.Observations) != 2 || len(meta.OtherConcerns) != 1 {
		t.Errorf("metadata = %+v", meta)
	}
	if msg.Before.Review.Data.Metadata != nil {
		t.Error("before.metadata should stay nil when absent")
	}

	// GenAI text lands in the template-facing Extra fields.
	ev := models.Event{ID: "1765879201.456-def"}
	applyGenAIMetadata(&ev, meta)
	if ev.Extra.GenAITitle != "Courier at the door" ||
		ev.Extra.GenAISummary != "A parcel was delivered to the porch." ||
		ev.Extra.GenAIThreatLevel != "Suspicious" ||
		ev.Extra.GenAIConfidence != "85%" ||
		ev.Extra.GenAIConcerns != "gate left open" ||
		len(ev.Extra.GenAIObservations) != 2 {
		t.Errorf("extra = %+v", ev.Extra)
	}
}

func TestFrigateEventPayloadParse(t *testing.T) {
	var msg models.MQTTEvent
	if err := json.Unmarshal([]byte(gtBEventPayload), &msg); err != nil {
		t.Fatal(err)
	}
	if msg.Type != "end" {
		t.Errorf("type = %q", msg.Type)
	}
	after := msg.After.Event
	if after.ID != "1765879201.456-def" || after.Camera != "front_door" ||
		after.Label != "person" || after.SubLabel != "courier" ||
		!after.HasClip || !after.HasSnapshot {
		t.Errorf("after = %+v", after)
	}
	if after.Data.TopScore != 0.93 || len(after.Data.Attributes) != 1 ||
		after.Data.Attributes[0].Label != "face" {
		t.Errorf("data = %+v", after.Data)
	}
	if len(after.EnteredZones) != 1 || after.EnteredZones[0] != "porch" {
		t.Errorf("entered_zones = %v", after.EnteredZones)
	}
}

// Unknown extra fields (a future Frigate adding keys) must not break
// parsing of the fields we consume.
func TestFrigatePayloadUnknownFieldsTolerated(t *testing.T) {
	payload := `{"type":"new","after":{"id":"x","camera":"cam","severity":"detection",
		"future_field":{"nested":true},
		"data":{"detections":[],"objects":["car"],"zones":[],"audio":[],
		        "metadata":{"title":"T","shortSummary":"S","future_genai":1}}}}`
	var msg models.MQTTReview
	if err := json.Unmarshal([]byte(payload), &msg); err != nil {
		t.Fatal(err)
	}
	if msg.After.Review.Data.Metadata == nil || msg.After.Review.Data.Metadata.Title != "T" {
		t.Errorf("metadata = %+v", msg.After.Review.Data.Metadata)
	}
}

func TestFrigateProfileTopics(t *testing.T) {
	orig := config.ConfigData
	t.Cleanup(func() { config.ConfigData = orig })
	config.ConfigData.Frigate.MQTT.TopicPrefix = "frigate"
	if got := profileStateTopic(); got != "frigate/profile/state" {
		t.Errorf("state topic = %q", got)
	}
	if got := profileSetTopic(); got != "frigate/profile/set" {
		t.Errorf("set topic = %q", got)
	}
	// A custom prefix (with stray slashes) is honoured.
	config.ConfigData.Frigate.MQTT.TopicPrefix = "/home/frigate/"
	if got := profileSetTopic(); got != "home/frigate/profile/set" {
		t.Errorf("custom set topic = %q", got)
	}
}

func TestFrigateProfilePublishAndStateEcho(t *testing.T) {
	fake := setupSignalTopics(t)
	if err := PublishFrigateProfile("away"); err != nil {
		t.Fatal(err)
	}
	pub, ok := fake.lastPublish("frigate/profile/set")
	if !ok || pub.payload != "away" || pub.retained {
		t.Fatalf("publish = %+v ok=%v, want frigate/profile/set away non-retained", pub, ok)
	}
	// "none" deactivates.
	if err := PublishFrigateProfile("none"); err != nil {
		t.Fatal(err)
	}
	if pub, _ := fake.lastPublish("frigate/profile/set"); pub.payload != "none" {
		t.Errorf("deactivate payload = %q", pub.payload)
	}
	// Retained state echo is consumed as a signal topic.
	if !handleSignalTopic("frigate/profile/state", []byte("away")) {
		t.Fatal("profile/state not handled")
	}
	if got, known := notifier.ProfileActive(); got != "away" || !known {
		t.Errorf("active profile = %q known=%v, want away", got, known)
	}
	if !handleSignalTopic("frigate/profile/state", []byte("none")) {
		t.Fatal("profile/state none not handled")
	}
}
