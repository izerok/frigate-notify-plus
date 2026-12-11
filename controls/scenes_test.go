package controls

import "testing"

func TestSceneLifecycleAndReflectiveState(t *testing.T) {
	freshStore(t)
	sceneListeners = nil
	var events []ChangeKind
	RegisterSceneListener(func(sc Scene, kind ChangeKind, source string) {
		events = append(events, kind)
	})
	if _, err := CreateSwitch("即时通知", "instant_sw", Target{Kind: TargetInstant}); err != nil {
		t.Fatal(err)
	}
	sc, err := CreateScene("离家", "away", []SceneAction{
		{Slug: "global", On: true},
		{Slug: "instant_sw", On: true},
	})
	if err != nil {
		t.Fatal(err)
	}
	if sc.AID < 100 {
		t.Fatalf("scene aid = %d, want from custom pool (100+)", sc.AID)
	}
	if !sc.Active {
		t.Fatal("scene with all members matching must read active")
	}
	// Flip a member by hand: reflective state drops.
	if _, err := SetSwitch("instant_sw", false, SourceConsole); err != nil {
		t.Fatal(err)
	}
	sc, _ = GetScene("away")
	if sc.Active {
		t.Fatal("scene still active after member flipped away")
	}
	// Activate: members flip with scene source, scene reads active.
	sc, err = ActivateScene("away", SourceConsole)
	if err != nil {
		t.Fatal(err)
	}
	if !sc.Active {
		t.Fatal("scene not active after activation")
	}
	sw, _ := GetSwitch("instant_sw")
	if !sw.Enabled || sw.LastCommandSource != SourceScene {
		t.Fatalf("member after activation: enabled=%v source=%q", sw.Enabled, sw.LastCommandSource)
	}
	// Persistence across reload, aid stable.
	LoadSwitches()
	sc, ok := GetScene("away")
	if !ok || !sc.Active || len(sc.Actions) != 2 {
		t.Fatalf("scene did not survive reload: %+v ok=%v", sc, ok)
	}
	// Update + hide + delete notify listeners.
	if _, err := UpdateScene("away", "离家模式", []SceneAction{{Slug: "global", On: false}}); err != nil {
		t.Fatal(err)
	}
	sc, _ = GetScene("away")
	if sc.Active {
		t.Fatal("updated scene (global OFF) must not read active while global is ON")
	}
	if _, err := SetSceneHomeKitHidden("away", true); err != nil {
		t.Fatal(err)
	}
	if _, err := DeleteScene("away"); err != nil {
		t.Fatal(err)
	}
	if _, ok := GetScene("away"); ok {
		t.Fatal("deleted scene still present")
	}
	want := []ChangeKind{ChangeStructure, ChangeRename, ChangeVisibility, ChangeStructure}
	if len(events) != len(want) {
		t.Fatalf("scene listener events = %v, want %v", events, want)
	}
	for i := range want {
		if events[i] != want[i] {
			t.Fatalf("scene listener events = %v, want %v", events, want)
		}
	}
}

func TestSceneValidation(t *testing.T) {
	freshStore(t)
	if _, err := CreateScene("空", "empty", nil); err == nil {
		t.Fatal("scene with no actions accepted")
	}
	if _, err := CreateScene("坏", "bad", []SceneAction{{Slug: "nope", On: true}}); err == nil {
		t.Fatal("scene with unknown switch accepted")
	}
	if _, err := CreateScene("重", "dup", []SceneAction{
		{Slug: "global", On: true}, {Slug: "global", On: false},
	}); err == nil {
		t.Fatal("scene with duplicate switch accepted")
	}
	if _, err := CreateScene("保留", "global", []SceneAction{{Slug: "global", On: true}}); err == nil {
		t.Fatal("scene with reserved slug accepted")
	}
	if _, err := CreateScene("在家", "home", []SceneAction{{Slug: "global", On: true}}); err != nil {
		t.Fatal(err)
	}
	if _, err := CreateScene("在家2", "home", []SceneAction{{Slug: "global", On: true}}); err == nil {
		t.Fatal("duplicate scene slug accepted")
	}
	if _, err := ActivateScene("nope", SourceAPI); err == nil {
		t.Fatal("activating unknown scene accepted")
	}
}

func TestSceneDanglingAction(t *testing.T) {
	freshStore(t)
	if _, err := CreateSwitch("临时", "temp_sw", Target{Kind: TargetAll}); err != nil {
		t.Fatal(err)
	}
	if _, err := CreateScene("夜间", "night", []SceneAction{
		{Slug: "global", On: false},
		{Slug: "temp_sw", On: false},
	}); err != nil {
		t.Fatal(err)
	}
	if _, err := DeleteSwitch("temp_sw"); err != nil {
		t.Fatal(err)
	}
	sc, _ := GetScene("night")
	if sc.Active {
		t.Fatal("scene with dangling action must not read active")
	}
	// Activation skips the missing member, applies the rest.
	sc, err := ActivateScene("night", SourceAPI)
	if err != nil {
		t.Fatal(err)
	}
	if GlobalEnabled() {
		t.Fatal("activation did not apply the surviving action")
	}
	if sc.Active {
		t.Fatal("scene with dangling action reads active after activation")
	}
}

func TestSceneAIDNeverReused(t *testing.T) {
	freshStore(t)
	a, err := CreateScene("一", "scene_a", []SceneAction{{Slug: "global", On: true}})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := DeleteScene("scene_a"); err != nil {
		t.Fatal(err)
	}
	b, err := CreateSwitch("开关", "after_scene", Target{Kind: TargetAll})
	if err != nil {
		t.Fatal(err)
	}
	if b.AID <= a.AID {
		t.Fatalf("aid reused across scene/switch pool: scene %d, switch %d", a.AID, b.AID)
	}
}
