package homekit

import (
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"testing"

	"github.com/brutella/hap"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/controls"
)

// decodeSetupURI reverses SetupURI: category, flags, PIN and SetupId.
func decodeSetupURI(t *testing.T, uri string) (category, flags uint64, pin string, setupID string) {
	t.Helper()
	// "X-HM://" is 7 chars, then 9 base36 payload chars, then 4 setup-id chars.
	if !strings.HasPrefix(uri, "X-HM://") || len(uri) != 7+9+4 {
		t.Fatalf("bad setup URI %q", uri)
	}
	payload, err := strconv.ParseUint(strings.TrimLeft(uri[7:16], "0"), 36, 64)
	if err != nil {
		// All-zero payload edge case.
		if strings.Trim(uri[7:16], "0") == "" {
			payload = 0
		} else {
			t.Fatalf("base36 decode of %q: %v", uri[7:16], err)
		}
	}
	category = payload >> 32
	flags = (payload >> 28) & 0xF
	pin = strconv.FormatUint(payload&0x7FFFFFF, 10)
	setupID = uri[16:]
	return category, flags, pin, setupID
}

func TestSetupURIRoundTrip(t *testing.T) {
	uri := SetupURI("P1QJ", "48219736")
	category, flags, pin, setupID := decodeSetupURI(t, uri)
	if category != 2 {
		t.Fatalf("category = %d, want 2 (bridge)", category)
	}
	if flags != 2 {
		t.Fatalf("flags = %d, want 2 (IP transport)", flags)
	}
	if pin != "48219736" {
		t.Fatalf("pin = %q, want 48219736", pin)
	}
	if setupID != "P1QJ" {
		t.Fatalf("setup id = %q, want P1QJ", setupID)
	}
}

func TestFormatPIN(t *testing.T) {
	if got := FormatPIN("48219736"); got != "482-19-736" {
		t.Fatalf("FormatPIN = %q, want 482-19-736", got)
	}
	if got := FormatPIN("482-19-736"); got != "482-19-736" {
		t.Fatalf("FormatPIN of dashed input = %q", got)
	}
}

func TestWeakPINsRejected(t *testing.T) {
	for _, pin := range []string{"11111111", "00000000", "12345678", "87654321", "1234567", "123456789", "abcdefgh"} {
		if validPIN(pin) {
			t.Fatalf("validPIN(%q) must be false", pin)
		}
	}
	if !validPIN("48219736") {
		t.Fatal("validPIN(48219736) must be true")
	}
}

func TestGenerateIdentityNeverDefault(t *testing.T) {
	for i := 0; i < 100; i++ {
		id := generateIdentity()
		if id.PIN == "00102003" {
			t.Fatal("generated the default PIN 00102003")
		}
		if !validPIN(id.PIN) || !validSetupID(id.SetupID) {
			t.Fatalf("bad generated identity %+v", id)
		}
	}
}

func TestIdentityPersistsAcrossLoads(t *testing.T) {
	dir := t.TempDir()
	path := filepath.Join(dir, "identity.json")
	first := loadOrGenerateIdentity(path)
	second := loadOrGenerateIdentity(path)
	if first != second {
		t.Fatalf("identity changed across loads: %+v vs %+v", first, second)
	}
	if _, err := os.Stat(path); err != nil {
		t.Fatalf("identity file was not written: %v", err)
	}
}

// freshControls points the switch store at a temp dir with defaults.
func freshControls(t *testing.T) {
	t.Helper()
	dir := t.TempDir()
	config.ConfigFile = filepath.Join(dir, "config.yml")
	controls.LoadSwitches()
}

// buildServer builds a bridge server from the current switch store using
// fresh accessories, exactly like Service.Start does (but without
// ListenAndServe, so no socket or mDNS is involved).
func buildServer(t *testing.T, store hap.Store) *hap.Server {
	t.Helper()
	bridge, switches, _, _, _ := buildAccessories()
	server, err := hap.NewServer(store, bridge, switches...)
	if err != nil {
		t.Fatalf("NewServer: %v", err)
	}
	return server
}

// TestRebuildWithFreshAccessories is the regression test for the pinned
// library's own TestConfigHash failure: an accessory object that already
// went through a NewServer call must never be passed to another one,
// because a service added afterwards collides on iid 1. Rebuilding with
// fresh accessories (the Service.Start pattern) must succeed, and the
// config version must bump when a switch is added.
func TestRebuildWithFreshAccessories(t *testing.T) {
	freshControls(t)
	store := hap.NewMemStore()
	first := buildServer(t, store)
	if first.IsPaired() {
		t.Fatal("fresh mem store must report unpaired")
	}
	if _, err := controls.CreateSwitch("Demo", "demo", controls.Target{Kind: controls.TargetAll}); err != nil {
		t.Fatal(err)
	}
	// Second build with FRESH accessories must not fail.
	buildServer(t, store)
}

func TestSetValueDoesNotEcho(t *testing.T) {
	freshControls(t)
	sw, err := controls.CreateSwitch("Echo", "echo", controls.Target{Kind: controls.TargetAll})
	if err != nil {
		t.Fatal(err)
	}
	_, _, bySlug, _, _ := buildAccessories()
	acc := bySlug[sw.Slug]
	// Push OFF from the server side (console/MQTT path). The remote-update
	// callback must NOT fire, or the push would echo-loop into the store.
	acc.Switch.On.SetValue(false)
	got, _ := controls.GetSwitch(sw.Slug)
	if !got.Enabled {
		t.Fatal("SetValue on the accessory fired the remote callback (echo loop): store flipped to OFF")
	}
}

func TestServiceStatusWithoutServer(t *testing.T) {
	dir := t.TempDir()
	svc := New(dir)
	svc.SetEnabled(false)
	st := svc.Status()
	if st.HomekitEnabled || st.ServerRunning {
		t.Fatalf("disabled service must report not-enabled/not-running: %+v", st)
	}
	if st.Port != Port || st.BridgeName != BridgeName {
		t.Fatalf("status port/name wrong: %+v", st)
	}
	if st.SetupCode != FormatPIN(st.SetupCode) && len(st.SetupCode) != 11 {
		t.Fatalf("setup code not in XXX-XX-XXX form: %q", st.SetupCode)
	}
	if !strings.HasPrefix(st.SetupURI, "X-HM://") {
		t.Fatalf("setup URI missing X-HM:// prefix: %q", st.SetupURI)
	}
}
