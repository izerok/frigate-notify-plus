// Package backup snapshots the persistent state files of
// frigate-notify-plus into timestamped zip archives under
// <state-dir>/backups and restores them.
//
// Included: config.yml, switches.json (switches, scenes, sensors,
// schedules), mute.json, stats.json and templates/*.template.
// Deliberately excluded:
//   - homekit/ pairing identity: restoring an old identity would
//     silently re-pair / orphan the bridge in the Home app;
//   - history.jsonl: an event log, not configuration, and by far the
//     largest file;
//   - auth.json: restoring a backup must never change (or remove) the
//     console password and lock the operator out;
//   - telegram_state.json / genai_wait.json: transient runtime state
//     (a restored Telegram offset could replay old button taps);
//   - actions_secret / ack.json: restoring must not resurrect old
//     action buttons — buttons issued before a restore stop working
//     afterwards (the console says so next to the restore button);
//   - feedback.jsonl / proposals.json: event/audit logs like history;
//     restoring must not resurrect old verdicts or dismissed noise
//     proposals (a dismissed proposal reappearing after a restore is
//     harmless and the console says so);
//   - logs/.
//
// Archives contain the same plaintext secrets as config.yml itself;
// treat them accordingly.
package backup

import (
	"archive/zip"
	"bytes"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"sync"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/notifier"
	"github.com/rs/zerolog/log"
)

// Retention is the fixed number of automatic/manual backups kept.
// Fixed rather than configurable: one less knob, and 20 snapshots of a
// few tens of KB each is negligible next to Frigate recordings.
const Retention = 20

const manifestName = "manifest.json"
const archiveVersion = 1

// Paths locates the state files and the backup directory.
type Paths struct {
	ConfigFile  string
	StateDir    string // switches.json / mute.json live here
	StatsFile   string
	TemplateDir string
	BackupDir   string
}

// DefaultPaths derives the locations from the running configuration.
func DefaultPaths() Paths {
	stateDir := filepath.Dir(config.ConfigFile)
	stats := filepath.Join(stateDir, "stats.json")
	if config.DataDir != "" {
		stats = filepath.Join(config.DataDir, "stats.json")
	}
	return Paths{
		ConfigFile:  config.ConfigFile,
		StateDir:    stateDir,
		StatsFile:   stats,
		TemplateDir: notifier.TemplateDir,
		BackupDir:   filepath.Join(stateDir, "backups"),
	}
}

// FileEntry is one archived file in the manifest.
type FileEntry struct {
	Path   string `json:"path"`
	Size   int64  `json:"size"`
	SHA256 string `json:"sha256"`
}

// Manifest describes an archive.
type Manifest struct {
	Version    int       `json:"version"`
	CreatedAt  time.Time `json:"created_at"`
	Trigger    string    `json:"trigger"`
	AppVersion string    `json:"app_version"`
	// Redacted marks an export whose config secrets were stripped
	// (see Redact). A redacted archive is for sharing/diagnosis only:
	// Restore refuses it, because applying it would silently wipe the
	// live credentials. Older builds ignore the flag and would restore
	// it — never hand a redacted archive to an older build.
	Redacted bool        `json:"redacted,omitempty"`
	Files    []FileEntry `json:"files"`
}

// Info is one stored backup as listed to the console.
type Info struct {
	Name      string    `json:"name"`
	CreatedAt time.Time `json:"created_at"`
	Trigger   string    `json:"trigger"`
	Size      int64     `json:"size"`
	Files     []string  `json:"files"`
	Redacted  bool      `json:"redacted,omitempty"`
}

var mu sync.Mutex

// sources maps archive paths to on-disk locations for existing files.
func (p Paths) sources() map[string]string {
	out := map[string]string{}
	add := func(archivePath, diskPath string) {
		if diskPath == "" {
			return
		}
		if st, err := os.Stat(diskPath); err == nil && !st.IsDir() {
			out[archivePath] = diskPath
		}
	}
	add("config.yml", p.ConfigFile)
	add("switches.json", filepath.Join(p.StateDir, "switches.json"))
	add("mute.json", filepath.Join(p.StateDir, "mute.json"))
	add("stats.json", p.StatsFile)
	if entries, err := os.ReadDir(p.TemplateDir); err == nil {
		for _, e := range entries {
			if !e.IsDir() && strings.HasSuffix(e.Name(), ".template") {
				add("templates/"+e.Name(), filepath.Join(p.TemplateDir, e.Name()))
			}
		}
	}
	return out
}

// destinations maps archive paths back to on-disk locations.
func (p Paths) destinations() map[string]string {
	return map[string]string{
		"config.yml":    p.ConfigFile,
		"switches.json": filepath.Join(p.StateDir, "switches.json"),
		"mute.json":     filepath.Join(p.StateDir, "mute.json"),
		"stats.json":    p.StatsFile,
	}
}

func (p Paths) destination(archivePath string) (string, bool) {
	if d, ok := p.destinations()[archivePath]; ok {
		return d, true
	}
	if strings.HasPrefix(archivePath, "templates/") {
		name := strings.TrimPrefix(archivePath, "templates/")
		if name != "" && !strings.Contains(name, "/") && strings.HasSuffix(name, ".template") {
			return filepath.Join(p.TemplateDir, name), true
		}
	}
	return "", false
}

// Create writes a new archive for the current state and prunes old
// ones beyond Retention.
func (p Paths) Create(trigger string) (Info, error) {
	mu.Lock()
	defer mu.Unlock()
	return p.createLocked(trigger)
}

func (p Paths) createLocked(trigger string) (Info, error) {
	src := p.sources()
	if len(src) == 0 {
		return Info{}, fmt.Errorf("no state files found to back up")
	}
	now := time.Now()
	manifest := Manifest{
		Version:    archiveVersion,
		CreatedAt:  now,
		Trigger:    trigger,
		AppVersion: config.Internal.AppVersion,
	}
	names := make([]string, 0, len(src))
	for name := range src {
		names = append(names, name)
	}
	sort.Strings(names)

	var buf bytes.Buffer
	zw := zip.NewWriter(&buf)
	for _, name := range names {
		data, err := os.ReadFile(src[name])
		if err != nil {
			return Info{}, fmt.Errorf("read %s: %w", name, err)
		}
		sum := sha256.Sum256(data)
		manifest.Files = append(manifest.Files, FileEntry{
			Path: name, Size: int64(len(data)), SHA256: hex.EncodeToString(sum[:]),
		})
		w, err := zw.Create(name)
		if err != nil {
			return Info{}, err
		}
		if _, err := w.Write(data); err != nil {
			return Info{}, err
		}
	}
	manifestJSON, err := json.MarshalIndent(manifest, "", "  ")
	if err != nil {
		return Info{}, err
	}
	w, err := zw.Create(manifestName)
	if err != nil {
		return Info{}, err
	}
	if _, err := w.Write(manifestJSON); err != nil {
		return Info{}, err
	}
	if err := zw.Close(); err != nil {
		return Info{}, err
	}

	if err := os.MkdirAll(p.BackupDir, 0755); err != nil {
		return Info{}, err
	}
	base := fmt.Sprintf("backup-%s-%s.zip", now.Format("20060102-150405"), sanitizeTrigger(trigger))
	name := base
	for i := 2; ; i++ {
		if _, err := os.Stat(filepath.Join(p.BackupDir, name)); os.IsNotExist(err) {
			break
		}
		name = fmt.Sprintf("%s-%d.zip", strings.TrimSuffix(base, ".zip"), i)
	}
	// 0600: the archive carries the same secrets as config.yml.
	if err := os.WriteFile(filepath.Join(p.BackupDir, name), buf.Bytes(), 0600); err != nil {
		return Info{}, err
	}
	p.pruneLocked()
	files := make([]string, 0, len(manifest.Files))
	for _, f := range manifest.Files {
		files = append(files, f.Path)
	}
	log.Info().Str("backup", name).Str("trigger", trigger).Msg("State backup created")
	return Info{Name: name, CreatedAt: now, Trigger: trigger, Size: int64(buf.Len()), Files: files}, nil
}

func sanitizeTrigger(t string) string {
	var b strings.Builder
	for _, r := range t {
		if r >= 'a' && r <= 'z' || r >= '0' && r <= '9' || r == '-' {
			b.WriteRune(r)
		}
	}
	if b.Len() == 0 {
		return "manual"
	}
	return b.String()
}

// Auto creates a backup in the background of a state change; failures
// are logged, never fatal to the change that triggered it. Switch
// flips are frequent, so "switches" snapshots are rate-limited to one
// per 10 minutes — they exist to capture structural edits (new
// switches/scenes/schedules), not every ON/OFF.
func Auto(trigger string) {
	paths := DefaultPaths()
	if trigger == "switches" {
		if infos, err := paths.List(); err == nil && len(infos) > 0 &&
			time.Since(infos[0].CreatedAt) < 10*time.Minute {
			return
		}
	}
	if _, err := paths.Create(trigger); err != nil {
		log.Warn().Err(err).Str("trigger", trigger).Msg("Automatic backup failed")
	}
}

var autoMu sync.Mutex
var autoTimer *time.Timer

// AutoDebounced coalesces bursts of state changes (e.g. switch flips)
// into one backup a few seconds after the last one.
func AutoDebounced(trigger string) {
	autoMu.Lock()
	defer autoMu.Unlock()
	if autoTimer != nil {
		autoTimer.Stop()
	}
	autoTimer = time.AfterFunc(5*time.Second, func() { Auto(trigger) })
}

// List returns stored backups, newest first.
func (p Paths) List() ([]Info, error) {
	entries, err := os.ReadDir(p.BackupDir)
	if os.IsNotExist(err) {
		return []Info{}, nil
	}
	if err != nil {
		return nil, err
	}
	out := []Info{}
	for _, e := range entries {
		if e.IsDir() || !strings.HasSuffix(e.Name(), ".zip") {
			continue
		}
		st, err := e.Info()
		if err != nil {
			continue
		}
		info := Info{Name: e.Name(), CreatedAt: st.ModTime(), Size: st.Size(), Trigger: "unknown"}
		if data, err := os.ReadFile(filepath.Join(p.BackupDir, e.Name())); err == nil {
			if m, err := readManifest(data); err == nil {
				info.CreatedAt = m.CreatedAt
				info.Trigger = m.Trigger
				info.Redacted = m.Redacted
				for _, f := range m.Files {
					info.Files = append(info.Files, f.Path)
				}
			}
		}
		out = append(out, info)
	}
	sort.Slice(out, func(i, j int) bool { return out[i].CreatedAt.After(out[j].CreatedAt) })
	return out, nil
}

func (p Paths) pruneLocked() {
	infos, err := p.List()
	if err != nil {
		return
	}
	if len(infos) <= Retention {
		return
	}
	for _, info := range infos[Retention:] {
		_ = os.Remove(filepath.Join(p.BackupDir, info.Name))
	}
}

// Read returns the raw archive bytes for download. The name must be a
// plain backup file name inside BackupDir.
func (p Paths) Read(name string) ([]byte, error) {
	if name != filepath.Base(name) || !strings.HasSuffix(name, ".zip") {
		return nil, fmt.Errorf("invalid backup name")
	}
	return os.ReadFile(filepath.Join(p.BackupDir, name))
}

// Delete removes one stored backup.
func (p Paths) Delete(name string) error {
	if name != filepath.Base(name) || !strings.HasSuffix(name, ".zip") {
		return fmt.Errorf("invalid backup name")
	}
	mu.Lock()
	defer mu.Unlock()
	return os.Remove(filepath.Join(p.BackupDir, name))
}

func readManifest(data []byte) (Manifest, error) {
	zr, err := zip.NewReader(bytes.NewReader(data), int64(len(data)))
	if err != nil {
		return Manifest{}, fmt.Errorf("not a zip archive: %w", err)
	}
	for _, f := range zr.File {
		if f.Name == manifestName {
			rc, err := f.Open()
			if err != nil {
				return Manifest{}, err
			}
			defer rc.Close()
			var m Manifest
			if err := json.NewDecoder(io.LimitReader(rc, 1<<20)).Decode(&m); err != nil {
				return Manifest{}, fmt.Errorf("invalid manifest: %w", err)
			}
			return m, nil
		}
	}
	return Manifest{}, fmt.Errorf("archive has no %s; not a frigate-notify-plus backup", manifestName)
}

// Validate checks an archive end to end (manifest, allow-listed
// paths, sizes and checksums) without touching live state.
func (p Paths) Validate(data []byte) (Manifest, map[string][]byte, error) {
	manifest, err := readManifest(data)
	if err != nil {
		return Manifest{}, nil, err
	}
	if manifest.Version != archiveVersion {
		return Manifest{}, nil, fmt.Errorf("unsupported backup version %d", manifest.Version)
	}
	if len(manifest.Files) == 0 {
		return Manifest{}, nil, fmt.Errorf("backup contains no files")
	}
	zr, err := zip.NewReader(bytes.NewReader(data), int64(len(data)))
	if err != nil {
		return Manifest{}, nil, err
	}
	byName := map[string]*zip.File{}
	for _, f := range zr.File {
		byName[f.Name] = f
	}
	contents := map[string][]byte{}
	for _, entry := range manifest.Files {
		if _, ok := p.destination(entry.Path); !ok {
			return Manifest{}, nil, fmt.Errorf("backup contains unexpected file %q", entry.Path)
		}
		f, ok := byName[entry.Path]
		if !ok {
			return Manifest{}, nil, fmt.Errorf("backup is missing %q listed in its manifest", entry.Path)
		}
		rc, err := f.Open()
		if err != nil {
			return Manifest{}, nil, err
		}
		content, err := io.ReadAll(io.LimitReader(rc, 64<<20))
		rc.Close()
		if err != nil {
			return Manifest{}, nil, err
		}
		if int64(len(content)) != entry.Size {
			return Manifest{}, nil, fmt.Errorf("%s: size mismatch", entry.Path)
		}
		sum := sha256.Sum256(content)
		if hex.EncodeToString(sum[:]) != entry.SHA256 {
			return Manifest{}, nil, fmt.Errorf("%s: checksum mismatch", entry.Path)
		}
		contents[entry.Path] = content
	}
	return manifest, contents, nil
}

// Restore validates the archive, snapshots the current state
// (trigger "pre-restore"), then applies the archived files. Files are
// staged to temp files in their destination directories and renamed
// into place; if any step fails, already-replaced files are rolled
// back from the pre-restore snapshot. The caller reloads runtime
// state (config, switches, mutes) after a successful restore.
func (p Paths) Restore(data []byte) (Manifest, error) {
	mu.Lock()
	defer mu.Unlock()
	manifest, contents, err := p.Validate(data)
	if err != nil {
		return Manifest{}, err
	}
	if manifest.Redacted {
		return Manifest{}, fmt.Errorf("this is a redacted export (secrets stripped for sharing); it cannot be restored")
	}
	pre, err := p.createLocked("pre-restore")
	if err != nil {
		return Manifest{}, fmt.Errorf("pre-restore snapshot failed, nothing changed: %w", err)
	}
	preData, err := p.Read(pre.Name)
	if err != nil {
		return Manifest{}, fmt.Errorf("pre-restore snapshot unreadable, nothing changed: %w", err)
	}
	_, preContents, err := p.Validate(preData)
	if err != nil {
		return Manifest{}, fmt.Errorf("pre-restore snapshot invalid, nothing changed: %w", err)
	}

	type staged struct {
		archivePath string
		dest        string
		tmp         string
	}
	var stagedFiles []staged
	cleanup := func() {
		for _, s := range stagedFiles {
			_ = os.Remove(s.tmp)
		}
	}
	for path, content := range contents {
		dest, _ := p.destination(path)
		if err := os.MkdirAll(filepath.Dir(dest), 0755); err != nil {
			cleanup()
			return Manifest{}, err
		}
		tmp, err := os.CreateTemp(filepath.Dir(dest), ".restore-*")
		if err != nil {
			cleanup()
			return Manifest{}, err
		}
		if _, err := tmp.Write(content); err != nil {
			tmp.Close()
			cleanup()
			return Manifest{}, err
		}
		if err := tmp.Chmod(0644); err != nil {
			tmp.Close()
			cleanup()
			return Manifest{}, err
		}
		if err := tmp.Close(); err != nil {
			cleanup()
			return Manifest{}, err
		}
		stagedFiles = append(stagedFiles, staged{archivePath: path, dest: dest, tmp: tmp.Name()})
	}
	var applied []staged
	for _, s := range stagedFiles {
		if err := os.Rename(s.tmp, s.dest); err != nil {
			// Roll back what was already replaced.
			for _, a := range applied {
				if old, ok := preContents[a.archivePath]; ok {
					_ = os.WriteFile(a.dest, old, 0644)
				} else {
					_ = os.Remove(a.dest)
				}
			}
			cleanup()
			return Manifest{}, fmt.Errorf("restore failed applying %s (rolled back): %w", s.archivePath, err)
		}
		applied = append(applied, s)
	}
	log.Info().Str("trigger", manifest.Trigger).Time("created_at", manifest.CreatedAt).Msg("State backup restored")
	return manifest, nil
}
