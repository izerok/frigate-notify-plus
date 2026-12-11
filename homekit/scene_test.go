package homekit

import (
	"testing"

	"github.com/brutella/hap"

	"github.com/izerok/frigate-notify-plus/controls"
)

// TestSceneAccessoryBuild: scenes become Switch accessories carrying
// their reflective state and persisted aid; hidden scenes are excluded
// exactly like hidden switches; the bridge server builds with them.
func TestSceneAccessoryBuild(t *testing.T) {
	freshControls(t)
	sc, err := controls.CreateScene("离家", "away", []controls.SceneAction{
		{Slug: "global", On: true},
	})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := controls.CreateScene("夜间", "night", []controls.SceneAction{
		{Slug: "global", On: false},
	}); err != nil {
		t.Fatal(err)
	}
	_, list, _, sceneBySlug, _ := buildAccessories()
	acc := sceneBySlug["away"]
	if acc == nil {
		t.Fatal("scene accessory missing from build")
	}
	if acc.A.Id != sc.AID {
		t.Fatalf("scene accessory aid = %d, want persisted %d", acc.A.Id, sc.AID)
	}
	if !acc.Switch.On.Value() {
		t.Fatal("active scene accessory must start ON (reflective)")
	}
	if sceneBySlug["night"].Switch.On.Value() {
		t.Fatal("inactive scene accessory must start OFF (reflective)")
	}
	// global + away + night.
	if len(list) != 3 {
		t.Fatalf("accessory list = %d, want 3", len(list))
	}
	// Hidden scene excluded.
	if _, err := controls.SetSceneHomeKitHidden("night", true); err != nil {
		t.Fatal(err)
	}
	_, list, _, sceneBySlug, _ = buildAccessories()
	if sceneBySlug["night"] != nil || len(list) != 2 {
		t.Fatalf("hidden scene still built: list=%d", len(list))
	}
	// Server builds with scene accessories present.
	buildServer(t, hap.NewMemStore())
}
