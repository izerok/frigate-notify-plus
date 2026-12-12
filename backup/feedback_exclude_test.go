package backup

import (
	"os"
	"path/filepath"
	"testing"
)

// feedback.jsonl / proposals.json are event/audit logs: a state backup
// must never carry them (restoring must not resurrect old verdicts or
// dismissed proposals), same as history.jsonl and ack.json.
func TestBackupExcludesFeedbackState(t *testing.T) {
	p := testPaths(t)
	for _, name := range []string{"feedback.jsonl", "proposals.json", "ack.json", "actions_secret"} {
		if err := os.WriteFile(filepath.Join(p.StateDir, name), []byte("{}\n"), 0644); err != nil {
			t.Fatal(err)
		}
	}
	info, err := p.Create("manual")
	if err != nil {
		t.Fatal(err)
	}
	for _, f := range info.Files {
		switch f {
		case "feedback.jsonl", "proposals.json", "ack.json", "actions_secret", "history.jsonl":
			t.Errorf("backup must not contain %s (files %v)", f, info.Files)
		}
	}
}
