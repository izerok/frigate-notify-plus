package backup

import (
	"archive/zip"
	"bytes"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func testPaths(t *testing.T) Paths {
	t.Helper()
	dir := t.TempDir()
	tpl := filepath.Join(dir, "templates")
	if err := os.MkdirAll(tpl, 0755); err != nil {
		t.Fatal(err)
	}
	files := map[string]string{
		filepath.Join(dir, "config.yml"):               "app:\n  mode: mqtt\n",
		filepath.Join(dir, "switches.json"):            `{"version":1}`,
		filepath.Join(dir, "mute.json"):                `{}`,
		filepath.Join(dir, "stats.json"):               `{"buckets":{}}`,
		filepath.Join(dir, "history.jsonl"):            "{}\n",
		filepath.Join(dir, "auth.json"):                `{"enabled":true}`,
		filepath.Join(tpl, "plaintext.template"):       "hello",
		filepath.Join(dir, "homekit", "identity.json"): "{}",
	}
	for path, content := range files {
		if err := os.MkdirAll(filepath.Dir(path), 0755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, []byte(content), 0644); err != nil {
			t.Fatal(err)
		}
	}
	return Paths{
		ConfigFile:  filepath.Join(dir, "config.yml"),
		StateDir:    dir,
		StatsFile:   filepath.Join(dir, "stats.json"),
		TemplateDir: tpl,
		BackupDir:   filepath.Join(dir, "backups"),
	}
}

func TestCreateListRestoreRoundTrip(t *testing.T) {
	p := testPaths(t)
	info, err := p.Create("manual")
	if err != nil {
		t.Fatal(err)
	}
	for _, want := range []string{"config.yml", "switches.json", "mute.json", "stats.json", "templates/plaintext.template"} {
		found := false
		for _, f := range info.Files {
			if f == want {
				found = true
			}
		}
		if !found {
			t.Errorf("backup missing %s (has %v)", want, info.Files)
		}
	}
	for _, f := range info.Files {
		if strings.Contains(f, "history") || strings.Contains(f, "auth") || strings.Contains(f, "homekit") {
			t.Errorf("backup must not contain %s", f)
		}
	}
	infos, err := p.List()
	if err != nil || len(infos) != 1 || infos[0].Trigger != "manual" {
		t.Fatalf("list = %+v, %v", infos, err)
	}

	// Mutate live state, then restore.
	if err := os.WriteFile(p.ConfigFile, []byte("changed"), 0644); err != nil {
		t.Fatal(err)
	}
	data, err := p.Read(info.Name)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := p.Restore(data); err != nil {
		t.Fatal(err)
	}
	got, _ := os.ReadFile(p.ConfigFile)
	if string(got) != "app:\n  mode: mqtt\n" {
		t.Errorf("config after restore = %q", got)
	}
	// Restore snapshots current state first.
	infos, _ = p.List()
	foundPre := false
	for _, i := range infos {
		if i.Trigger == "pre-restore" {
			foundPre = true
		}
	}
	if !foundPre {
		t.Errorf("no pre-restore snapshot in %v", infos)
	}
}

func TestRetentionPrunes(t *testing.T) {
	p := testPaths(t)
	for i := 0; i < Retention+3; i++ {
		if _, err := p.Create("manual"); err != nil {
			t.Fatal(err)
		}
	}
	infos, err := p.List()
	if err != nil {
		t.Fatal(err)
	}
	if len(infos) != Retention {
		t.Errorf("kept %d backups, want %d", len(infos), Retention)
	}
}

func TestValidateRejectsTamperedAndForeign(t *testing.T) {
	p := testPaths(t)
	info, err := p.Create("manual")
	if err != nil {
		t.Fatal(err)
	}
	data, _ := p.Read(info.Name)

	// Tamper: rebuild zip with changed config but original manifest.
	zr, _ := zip.NewReader(bytes.NewReader(data), int64(len(data)))
	var buf bytes.Buffer
	zw := zip.NewWriter(&buf)
	for _, f := range zr.File {
		rc, _ := f.Open()
		content := make([]byte, f.UncompressedSize64)
		_, _ = rc.Read(content)
		rc.Close()
		if f.Name == "config.yml" {
			content = []byte("evil: true\n")
		}
		w, _ := zw.Create(f.Name)
		_, _ = w.Write(content)
	}
	zw.Close()
	if _, _, err := p.Validate(buf.Bytes()); err == nil {
		t.Error("tampered archive validated")
	}
	if _, err := p.Restore(buf.Bytes()); err == nil {
		t.Error("tampered archive restored")
	}
	got, _ := os.ReadFile(p.ConfigFile)
	if string(got) != "app:\n  mode: mqtt\n" {
		t.Errorf("live config changed by rejected restore: %q", got)
	}

	// Foreign zip without manifest.
	buf.Reset()
	zw = zip.NewWriter(&buf)
	w, _ := zw.Create("config.yml")
	_, _ = w.Write([]byte("x"))
	zw.Close()
	if _, _, err := p.Validate(buf.Bytes()); err == nil {
		t.Error("foreign archive validated")
	}

	// Path traversal in manifest paths is rejected by allow-list.
	if _, ok := p.destination("../auth.json"); ok {
		t.Error("traversal destination allowed")
	}
	if _, ok := p.destination("templates/../auth.json"); ok {
		t.Error("template traversal allowed")
	}
}

func TestReadRejectsTraversal(t *testing.T) {
	p := testPaths(t)
	if _, err := p.Read("../config.yml"); err == nil {
		t.Error("traversal read allowed")
	}
	if err := p.Delete("../../etc/passwd.zip"); err == nil {
		t.Error("traversal delete allowed")
	}
}
