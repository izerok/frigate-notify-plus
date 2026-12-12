package backup

import (
	"bytes"
	"encoding/json"
	"os"
	"sort"
	"strings"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"gopkg.in/yaml.v3"
)

// Restore rehearsal (v0.3.0 WS-D): a dry run that answers "what would
// restoring this archive do, and would it be accepted" without
// touching live state — archive integrity, offline config validation
// (no Frigate probe), a file/section diff against the current state,
// switch counts, version comparison and secret presence (paths only,
// never values). The console shows the report first; restore is a
// separate, explicit step.

// Note is one blocker or warning. Code is stable for the console to
// translate; Detail carries the raw specifics (validation messages,
// file names) and never secret values.
type Note struct {
	Code   string `json:"code"`
	Detail string `json:"detail,omitempty"`
}

// FileChange is one file's fate under a restore: added (in the
// archive, not on disk), changed, same, or kept (on disk but not in
// the archive — restore never deletes, so it stays).
type FileChange struct {
	Path        string `json:"path"`
	Change      string `json:"change"`
	Size        int64  `json:"size"`
	CurrentSize int64  `json:"current_size"`
}

// SwitchCounts summarises a switches.json.
type SwitchCounts struct {
	Switches int `json:"switches"`
	Scenes   int `json:"scenes"`
	Sensors  int `json:"sensors"`
}

// RehearseReport is the full dry-run result. Restorable mirrors what
// Restore + the API layer would accept: structurally valid archive,
// not redacted, and (when present) a config that parses and passes
// offline validation.
type RehearseReport struct {
	Restorable bool `json:"restorable"`
	Manifest   *struct {
		Version    int       `json:"version"`
		CreatedAt  time.Time `json:"created_at"`
		Trigger    string    `json:"trigger"`
		AppVersion string    `json:"app_version"`
		Redacted   bool      `json:"redacted,omitempty"`
	} `json:"manifest,omitempty"`
	Files  []FileChange `json:"files"`
	Config struct {
		Present         bool     `json:"present"`
		Valid           bool     `json:"valid"`
		Errors          []string `json:"errors,omitempty"`
		SectionsChanged []string `json:"sections_changed,omitempty"`
	} `json:"config"`
	Switches struct {
		Before SwitchCounts `json:"before"`
		After  SwitchCounts `json:"after"`
	} `json:"switches"`
	Version struct {
		Backup  string `json:"backup"`
		Current string `json:"current"`
	} `json:"version"`
	Secrets struct {
		// State: present (plaintext secrets inside), redacted
		// (stripped export), or none found.
		State  string   `json:"state"`
		Fields []string `json:"fields,omitempty"`
	} `json:"secrets"`
	Blockers []Note `json:"blockers"`
	Warnings []Note `json:"warnings"`
}

// Rehearse dry-runs a restore of data against the current on-disk
// state. It never writes anything.
func (p Paths) Rehearse(data []byte) RehearseReport {
	var r RehearseReport
	r.Files = []FileChange{}
	r.Blockers = []Note{}
	r.Warnings = []Note{}
	r.Version.Current = config.Internal.AppVersion
	r.Secrets.State = "none"

	manifest, contents, err := p.Validate(data)
	if err != nil {
		r.Blockers = append(r.Blockers, Note{Code: "invalid_archive", Detail: err.Error()})
		return r
	}
	r.Manifest = &struct {
		Version    int       `json:"version"`
		CreatedAt  time.Time `json:"created_at"`
		Trigger    string    `json:"trigger"`
		AppVersion string    `json:"app_version"`
		Redacted   bool      `json:"redacted,omitempty"`
	}{manifest.Version, manifest.CreatedAt, manifest.Trigger, manifest.AppVersion, manifest.Redacted}
	r.Version.Backup = manifest.AppVersion

	if manifest.Redacted {
		r.Blockers = append(r.Blockers, Note{Code: "redacted"})
		r.Secrets.State = "redacted"
	}

	// File diff against the current state.
	current := p.sources()
	kept := []string{}
	for _, entry := range manifest.Files {
		fc := FileChange{Path: entry.Path, Size: entry.Size, Change: "added"}
		if diskPath, ok := current[entry.Path]; ok {
			if cur, err := os.ReadFile(diskPath); err == nil {
				fc.CurrentSize = int64(len(cur))
				if bytes.Equal(cur, contents[entry.Path]) {
					fc.Change = "same"
				} else {
					fc.Change = "changed"
				}
			}
		}
		r.Files = append(r.Files, fc)
	}
	for path, diskPath := range current {
		if _, ok := contents[path]; !ok {
			var size int64
			if st, err := os.Stat(diskPath); err == nil {
				size = st.Size()
			}
			r.Files = append(r.Files, FileChange{Path: path, Change: "kept", CurrentSize: size})
			kept = append(kept, path)
		}
	}
	sort.Slice(r.Files, func(i, j int) bool { return r.Files[i].Path < r.Files[j].Path })
	if len(kept) > 0 {
		sort.Strings(kept)
		r.Warnings = append(r.Warnings, Note{Code: "files_kept", Detail: strings.Join(kept, ", ")})
	}

	// Config: offline validation + section diff + secret presence.
	if raw, ok := contents["config.yml"]; ok {
		r.Config.Present = true
		var parsed config.Config
		if err := yaml.Unmarshal(raw, &parsed); err != nil {
			r.Blockers = append(r.Blockers, Note{Code: "config_parse", Detail: err.Error()})
		} else if errs := parsed.ValidateOffline(); len(errs) > 0 {
			r.Config.Errors = errs
			r.Blockers = append(r.Blockers, Note{Code: "config_invalid", Detail: strings.Join(errs, "; ")})
		} else {
			r.Config.Valid = true
		}
		if cur, err := os.ReadFile(p.ConfigFile); err == nil {
			r.Config.SectionsChanged = sectionsChanged(cur, raw)
		}
		if !manifest.Redacted {
			if fields, err := SecretFields(raw); err == nil && len(fields) > 0 {
				r.Secrets.State = "present"
				r.Secrets.Fields = fields
				r.Warnings = append(r.Warnings, Note{Code: "secrets_present"})
			}
		}
	} else {
		r.Warnings = append(r.Warnings, Note{Code: "no_config"})
	}

	// Switch counts before/after.
	if cur, err := os.ReadFile(current["switches.json"]); err == nil {
		r.Switches.Before = countSwitches(cur)
	}
	if raw, ok := contents["switches.json"]; ok {
		r.Switches.After = countSwitches(raw)
	} else {
		r.Switches.After = r.Switches.Before
	}

	// Version comparison is advisory: the archive format is versioned
	// separately and already enforced by Validate.
	switch cmp := compareVersions(manifest.AppVersion, config.Internal.AppVersion); {
	case manifest.AppVersion == "":
		r.Warnings = append(r.Warnings, Note{Code: "version_unknown"})
	case cmp > 0:
		r.Warnings = append(r.Warnings, Note{Code: "version_newer", Detail: manifest.AppVersion})
	case cmp < 0:
		r.Warnings = append(r.Warnings, Note{Code: "version_older", Detail: manifest.AppVersion})
	}

	// The action-button signing secret is deliberately not backed up
	// (see the package doc): buttons issued before a restore stop
	// working afterwards. Always surface it before the operator
	// commits, not after.
	r.Warnings = append(r.Warnings, Note{Code: "action_buttons_invalidated"})

	r.Restorable = len(r.Blockers) == 0
	return r
}

func countSwitches(raw []byte) SwitchCounts {
	var doc struct {
		Switches map[string]json.RawMessage `json:"switches"`
		Scenes   map[string]json.RawMessage `json:"scenes"`
		Sensors  map[string]json.RawMessage `json:"sensors"`
	}
	if err := json.Unmarshal(raw, &doc); err != nil {
		return SwitchCounts{}
	}
	return SwitchCounts{Switches: len(doc.Switches), Scenes: len(doc.Scenes), Sensors: len(doc.Sensors)}
}

// sectionsChanged lists the config sections whose content differs
// between current and backup: top-level keys, with alerts expanded one
// level (alerts.telegram, alerts.routing, ...) because that is where
// operators think. Comparison is on canonical re-encoded YAML, so
// formatting/comment-only differences do not count.
func sectionsChanged(current, backup []byte) []string {
	cur := yamlSections(current)
	bak := yamlSections(backup)
	changed := []string{}
	keys := map[string]bool{}
	for k := range cur {
		keys[k] = true
	}
	for k := range bak {
		keys[k] = true
	}
	for k := range keys {
		if cur[k] != bak[k] {
			changed = append(changed, k)
		}
	}
	sort.Strings(changed)
	return changed
}

func yamlSections(raw []byte) map[string]string {
	out := map[string]string{}
	var doc yaml.Node
	if err := yaml.Unmarshal(raw, &doc); err != nil || len(doc.Content) == 0 {
		return out
	}
	root := doc.Content[0]
	if root.Kind != yaml.MappingNode {
		return out
	}
	for i := 0; i+1 < len(root.Content); i += 2 {
		key := root.Content[i].Value
		val := root.Content[i+1]
		if key == "alerts" && val.Kind == yaml.MappingNode {
			for j := 0; j+1 < len(val.Content); j += 2 {
				out["alerts."+val.Content[j].Value] = canonicalYAML(val.Content[j+1])
			}
			continue
		}
		out[key] = canonicalYAML(val)
	}
	return out
}

func canonicalYAML(node *yaml.Node) string {
	// Decode to plain values and re-encode: drops comments, anchors
	// and key order noise inside maps is normalised by the encoder.
	var v interface{}
	if err := node.Decode(&v); err != nil {
		return ""
	}
	b, err := yaml.Marshal(v)
	if err != nil {
		return ""
	}
	return string(b)
}

// compareVersions compares dotted numeric versions ("v0.2.2",
// "0.3.0"); non-numeric suffixes are ignored per component. Returns
// -1, 0 or 1. Unparseable input compares equal (advisory only).
func compareVersions(a, b string) int {
	pa, pb := versionParts(a), versionParts(b)
	if pa == nil || pb == nil {
		return 0
	}
	for i := 0; i < len(pa) || i < len(pb); i++ {
		var x, y int
		if i < len(pa) {
			x = pa[i]
		}
		if i < len(pb) {
			y = pb[i]
		}
		if x != y {
			if x < y {
				return -1
			}
			return 1
		}
	}
	return 0
}

func versionParts(v string) []int {
	v = strings.TrimSpace(strings.TrimPrefix(v, "v"))
	if v == "" {
		return nil
	}
	parts := strings.Split(v, ".")
	out := make([]int, 0, len(parts))
	for _, p := range parts {
		n := 0
		digits := 0
		for _, c := range p {
			if c < '0' || c > '9' {
				break
			}
			n = n*10 + int(c-'0')
			digits++
		}
		if digits == 0 {
			return nil
		}
		out = append(out, n)
	}
	return out
}
