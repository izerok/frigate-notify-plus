package notifier

import (
	"strings"
	"testing"
	"testing/fstest"

	"github.com/izerok/frigate-notify-plus/models"
)

// Round 4 W1 (audit C P1): a template that fails at send time must
// degrade to fallback text, never kill the process (previously
// log.Fatal on Execute, template.Must panic on a bad file template,
// nil-template panic after a failed custom Parse).
func TestRenderMessageFallback(t *testing.T) {
	event := models.Event{ID: "ev1", Camera: "front_door", Label: "person"}

	// Unknown field: parses, fails at Execute.
	got := renderMessage("hi {{ .Extra.Nope }}", event, "plaintext", "test")
	if !strings.Contains(got, "person") || !strings.Contains(got, "front_door") {
		t.Errorf("unknown-field template: got %q, want fallback naming label+camera", got)
	}

	// Unparseable custom template.
	got = renderMessage("hi {{ .Label", event, "plaintext", "test")
	if !strings.Contains(got, "front_door") {
		t.Errorf("unparseable template: got %q, want fallback", got)
	}

	// Bad file template (unknown field) and missing file template.
	orig := TemplateFiles
	TemplateFiles = fstest.MapFS{
		"templates/plaintext.template": {Data: []byte("x {{ .Extra.Nope }}")},
	}
	t.Cleanup(func() { TemplateFiles = orig })
	got = renderMessage("plaintext", event, "plaintext", "test")
	if !strings.Contains(got, "front_door") {
		t.Errorf("bad file template: got %q, want fallback", got)
	}
	got = renderMessage("markdown", event, "markdown", "test")
	if !strings.Contains(got, "front_door") {
		t.Errorf("missing file template: got %q, want fallback", got)
	}

	// env function is available on the named-template path too
	// (preview/save/runtime function sets must agree).
	TemplateFiles = fstest.MapFS{
		"templates/plaintext.template": {Data: []byte(`{{ env "FN_W1_UNSET" }}ok {{ .Label }}`)},
	}
	got = renderMessage("plaintext", event, "plaintext", "test")
	if got != "ok person" {
		t.Errorf("env in file template: got %q, want %q", got, "ok person")
	}
}

func TestRenderHTTPKVFallback(t *testing.T) {
	event := models.Event{ID: "ev1", Camera: "front_door", Label: "person"}
	out := renderHTTPKV([]map[string]string{
		{"X-Bad-Field": "{{ .Extra.Nope }}"},
		{"X-Bad-Parse": "{{ .Label"},
		{"X-Good": "{{ .Camera }}"},
	}, event, "header", "test")
	if out[0]["X-Bad-Field"] != "{{ .Extra.Nope }}" {
		t.Errorf("bad-field header = %q, want raw value", out[0]["X-Bad-Field"])
	}
	if out[1]["X-Bad-Parse"] != "{{ .Label" {
		t.Errorf("bad-parse header = %q, want raw value", out[1]["X-Bad-Parse"])
	}
	if out[2]["X-Good"] != "front_door" {
		t.Errorf("good header = %q, want front_door", out[2]["X-Good"])
	}
}

// Save validation must execute, not just parse, and must accept the
// same env function the preview and runtime accept.
func TestValidateTemplate(t *testing.T) {
	if err := ValidateTemplate("plaintext", "hi {{ .Extra.Nope }}"); err == nil ||
		!strings.Contains(err.Error(), "Nope") {
		t.Errorf("unknown field: err = %v, want error naming the field", err)
	}
	if err := ValidateTemplate("plaintext", `{{ env "FN_W1_UNSET" }}{{ .Label }}`); err != nil {
		t.Errorf("env template rejected: %v", err)
	}
	if err := ValidateTemplate("plaintext", "hi {{ .Label }}"); err != nil {
		t.Errorf("good template rejected: %v", err)
	}
	// Preview of a named template with env must render, not 422.
	orig := TemplateFiles
	TemplateFiles = fstest.MapFS{
		"templates/plaintext.template": {Data: []byte(`{{ env "FN_W1_UNSET" }}hi {{ .Label }}`)},
	}
	t.Cleanup(func() { TemplateFiles = orig })
	got, err := RenderTemplatePreview("plaintext", "")
	if err != nil || got != "hi person" {
		t.Errorf("named preview with env: got %q err %v", got, err)
	}
	// Preview error names the field.
	if _, err := RenderTemplatePreview("plaintext", "{{ .Extra.Nope }}"); err == nil ||
		!strings.Contains(err.Error(), "Nope") {
		t.Errorf("preview unknown field: err = %v, want field named", err)
	}
}
