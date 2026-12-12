package controls

import "testing"

func TestSceneFrigateProfileBinding(t *testing.T) {
	freshStore(t)
	sceneActivateListeners = nil
	frigateProfileProvider = nil
	t.Cleanup(func() {
		sceneActivateListeners = nil
		frigateProfileProvider = nil
	})
	if _, err := CreateSceneWithProfile("坏", "bad_prof",
		[]SceneAction{{Slug: "global", On: true}}, "a/b"); err == nil {
		t.Fatal("slash profile binding accepted")
	}
	sc, err := CreateSceneWithProfile("离家", "away_prof",
		[]SceneAction{{Slug: "global", On: true}}, "away")
	if err != nil {
		t.Fatal(err)
	}
	if sc.FrigateProfile != "away" {
		t.Fatalf("binding = %q", sc.FrigateProfile)
	}
	// No provider registered: bound scene cannot read active.
	if sc.Active {
		t.Fatal("bound scene active with unknown profile state")
	}
	active := "none"
	SetFrigateProfileProvider(func() (string, bool) { return active, true })
	sc, _ = GetScene("away_prof")
	if sc.Active {
		t.Fatal("bound scene active while profile is none")
	}
	active = "away"
	sc, _ = GetScene("away_prof")
	if !sc.Active {
		t.Fatal("bound scene not active when profile matches")
	}
	// Activation fan-out carries the binding.
	var activated []Scene
	RegisterSceneActivateListener(func(sc Scene, source string) {
		activated = append(activated, sc)
	})
	if _, err := ActivateScene("away_prof", SourceConsole); err != nil {
		t.Fatal(err)
	}
	if len(activated) != 1 || activated[0].FrigateProfile != "away" {
		t.Fatalf("activate listeners = %+v", activated)
	}
	// Plain UpdateScene preserves the binding; WithProfile clears it.
	if _, err := UpdateScene("away_prof", "离家2", []SceneAction{{Slug: "global", On: true}}); err != nil {
		t.Fatal(err)
	}
	sc, _ = GetScene("away_prof")
	if sc.FrigateProfile != "away" {
		t.Fatalf("binding lost on plain update: %q", sc.FrigateProfile)
	}
	if _, err := UpdateSceneWithProfile("away_prof", "离家2",
		[]SceneAction{{Slug: "global", On: true}}, ""); err != nil {
		t.Fatal(err)
	}
	sc, _ = GetScene("away_prof")
	if sc.FrigateProfile != "" || !sc.Active {
		t.Fatalf("cleared binding scene = %+v", sc)
	}
	// Persistence: binding survives a reload.
	if _, err := UpdateSceneWithProfile("away_prof", "离家2",
		[]SceneAction{{Slug: "global", On: true}}, "night"); err != nil {
		t.Fatal(err)
	}
	LoadSwitches()
	sc, ok := GetScene("away_prof")
	if !ok || sc.FrigateProfile != "night" {
		t.Fatalf("binding did not survive reload: %+v ok=%v", sc, ok)
	}
}
