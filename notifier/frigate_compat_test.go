package notifier

// Frigate media URL construction against a mock Frigate HTTP API.
// Samples are constructed; no live Frigate is contacted.

import (
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync/atomic"
	"testing"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
	"github.com/izerok/frigate-notify-plus/util"
)

func gtBFrigateSetup(t *testing.T, handler http.HandlerFunc) *httptest.Server {
	t.Helper()
	srv := httptest.NewServer(handler)
	t.Cleanup(srv.Close)
	origConfig := config.ConfigData
	origInternal := config.Internal
	origTimeout := util.HTTPTimeout
	util.HTTPTimeout = 3
	config.ConfigData = config.Config{
		Frigate: models.Frigate{Server: srv.URL, PublicURL: "https://frigate.example.com"},
		Alerts:  models.Alerts{General: models.General{MaxSnapRetry: 3}},
	}
	t.Cleanup(func() {
		config.ConfigData = origConfig
		config.Internal = origInternal
		util.HTTPTimeout = origTimeout
	})
	return srv
}

func TestBuildSnapshotURLVariants(t *testing.T) {
	gtBFrigateSetup(t, func(w http.ResponseWriter, r *http.Request) {})
	ev := models.Event{ID: "evt-1", Camera: "front_door", StartTime: 1765879200.5}

	if got := buildSnapshotURL(ev).String(); !strings.HasSuffix(got, "/api/events/evt-1/snapshot.jpg") {
		t.Errorf("plain snapshot URL = %s", got)
	}
	config.ConfigData.Alerts.General.SnapBbox = true
	config.ConfigData.Alerts.General.SnapTimestamp = true
	config.ConfigData.Alerts.General.SnapCrop = true
	got := buildSnapshotURL(ev).String()
	for _, want := range []string{"bbox=1", "timestamp=1", "crop=1"} {
		if !strings.Contains(got, want) {
			t.Errorf("snapshot URL %s missing %s", got, want)
		}
	}
	config.ConfigData.Alerts.General.SnapHiRes = true
	got = buildSnapshotURL(ev).String()
	if !strings.Contains(got, "/api/front_door/recordings/") || !strings.HasSuffix(got, "/snapshot.jpg") {
		t.Errorf("hires snapshot URL = %s", got)
	}
}

func TestGetSnapshotAndClipFromMockFrigate(t *testing.T) {
	var snapHits atomic.Int32
	gtBFrigateSetup(t, func(w http.ResponseWriter, r *http.Request) {
		switch {
		case strings.HasSuffix(r.URL.Path, "/snapshot.jpg"):
			// Frigate answers 404 until the snapshot is written.
			if snapHits.Add(1) < 2 {
				w.WriteHeader(http.StatusNotFound)
				return
			}
			w.Write([]byte("jpeg-bytes"))
		case strings.HasSuffix(r.URL.Path, "/clip.mp4"):
			w.Write([]byte("mp4-bytes"))
		default:
			w.WriteHeader(http.StatusNotFound)
		}
	})
	ev := models.Event{ID: "evt-1", Camera: "front_door", StartTime: 1765879200}
	snap := GetSnapshot(ev)
	if snap == nil {
		t.Fatal("snapshot nil after 404-then-200")
	}
	if data, _ := io.ReadAll(snap); string(data) != "jpeg-bytes" {
		t.Errorf("snapshot = %q", data)
	}
	clip := GetClip(ev)
	if clip == nil {
		t.Fatal("clip nil")
	}
	if data, _ := io.ReadAll(clip); string(data) != "mp4-bytes" {
		t.Errorf("clip = %q", data)
	}
}

func TestSetExtrasLinks(t *testing.T) {
	gtBFrigateSetup(t, func(w http.ResponseWriter, r *http.Request) {})
	config.Internal.FrigateVersion = 18
	ev := setExtras([]models.Event{{ID: "evt-1", Camera: "front_door"}})
	if ev.Extra.EventLink != "https://frigate.example.com/api/events/evt-1/clip.mp4" {
		t.Errorf("EventLink = %q", ev.Extra.EventLink)
	}
	if ev.Extra.CameraName != "Front Door" {
		t.Errorf("CameraName = %q", ev.Extra.CameraName)
	}
	if ev.Extra.FrigateMajorVersion != 18 {
		t.Errorf("FrigateMajorVersion = %d, want 18", ev.Extra.FrigateMajorVersion)
	}
}
