package controls

// Global-test D line: switch-state restart consistency under many toggles.

import (
	"fmt"
	"testing"
)

func TestGTSwitchStormRestart(t *testing.T) {
	freshStore(t)
	want := map[string]bool{}
	for i := 0; i < 50; i++ {
		cam := fmt.Sprintf("cam_%d", i)
		EnsureCameraSwitch(cam)
		slug := "camera_" + cam
		enabled := i%3 != 0
		if _, err := SetSwitch(slug, enabled, SourceAPI); err != nil {
			t.Fatal(err)
		}
		want[slug] = enabled
	}
	if _, err := SetSwitch("global", false, SourceAPI); err != nil {
		t.Fatal(err)
	}
	// Restart.
	LoadSwitches()
	if GlobalEnabled() {
		t.Fatal("global OFF lost across restart")
	}
	for slug, enabled := range want {
		sw, ok := GetSwitch(slug)
		if !ok {
			t.Fatalf("switch %s missing after restart", slug)
		}
		if sw.Enabled != enabled {
			t.Fatalf("switch %s enabled=%v want %v after restart", slug, sw.Enabled, enabled)
		}
	}
}
