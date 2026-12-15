package notifier

import (
	"strings"
	"testing"
)

// Round 4 W2 (audit C P5): the preview sample follows the UI language.
func TestSamplePreviewEventLang(t *testing.T) {
	en := SamplePreviewEventLang("en")
	if !strings.Contains(en.Extra.GenAITitle, "front door") {
		t.Fatalf("en sample title = %q, want English", en.Extra.GenAITitle)
	}
	zh := SamplePreviewEventLang("zh")
	if zh.Extra.GenAITitle != "有人在门口" {
		t.Fatalf("zh sample title = %q", zh.Extra.GenAITitle)
	}
	if got := SamplePreviewEventLang("fr").Extra.GenAITitle; got != zh.Extra.GenAITitle {
		t.Fatalf("unknown lang title = %q, want zh fallback", got)
	}
	out, err := RenderTemplatePreviewLang("plaintext", "{{ .Extra.GenAITitle }}", "en")
	if err != nil || !strings.Contains(out, "front door") {
		t.Fatalf("en preview = %q, err = %v", out, err)
	}
}
