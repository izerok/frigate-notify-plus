package notifier

import (
	"bytes"
	"fmt"
	"text/template"
	"time"

	"github.com/izerok/frigate-notify-plus/models"
)

// SamplePreviewEvent returns the fixed sample event used to preview message
// templates: a person at the front door, with GenAI data attached.
func SamplePreviewEvent() models.Event {
	event := models.Event{
		ID:           "preview",
		Camera:       "front_door",
		Label:        "person",
		SubLabel:     "",
		HasSnapshot:  true,
		HasClip:      true,
		StartTime:    float64(time.Now().Unix()),
		TopScore:     0.92,
		Zones:        []string{"yard"},
		CurrentZones: []string{"yard"},
	}
	event.Extra.GenAITitle = "有人在门口"
	event.Extra.GenAISummary = "门口站着一个人，正在按门铃。"
	event.Extra.GenAIThreatLevel = "Suspicious"
	event.Extra.GenAIObservations = []string{"一个人站在门口"}
	event.Extra.GenAIConfidence = "90%"
	return setExtras([]models.Event{event})
}

// TemplateFuncs is the single function set every template path registers —
// preview, save validation and runtime rendering must agree, or a template
// can preview fine yet be rejected on save (or worse, save fine and fail
// at send time). Round 4 W1: previously only preview/custom runtime had
// `env`; save validation and named-template preview did not.
func TemplateFuncs() template.FuncMap {
	return template.FuncMap{"env": includeenv}
}

// ValidateTemplate parses text with the runtime function set and executes
// it against the sample event. Parse alone cannot catch unknown fields
// ({{ .Extra.Nope }} parses, then fails at Execute), so save validation
// must run the same execute the preview does. The returned error names
// the offending field/line from the template engine.
func ValidateTemplate(name, text string) error {
	tmpl, err := template.New(name).Funcs(TemplateFuncs()).Parse(text)
	if err != nil {
		return fmt.Errorf("template %s: %w", name, err)
	}
	var rendered bytes.Buffer
	if err := tmpl.Execute(&rendered, SamplePreviewEvent()); err != nil {
		return fmt.Errorf("template %s: %w", name, err)
	}
	return nil
}

// RenderTemplatePreview renders a message template against the sample event.
// When text is non-empty it is rendered as a custom template; otherwise the
// named template (plaintext, markdown or html) is rendered. Parse and
// execute failures are returned as errors (with the engine's field/line
// detail) so the UI can show exactly what is wrong.
func RenderTemplatePreview(name, text string) (string, error) {
	event := SamplePreviewEvent()

	var tmpl *template.Template
	var err error
	if text != "" {
		tmpl, err = template.New("custom").Funcs(TemplateFuncs()).Parse(text)
		if err != nil {
			return "", fmt.Errorf("failed to parse custom template: %w", err)
		}
	} else {
		switch name {
		case "plaintext", "markdown", "html":
			tmpl, err = template.New(name+".template").Funcs(TemplateFuncs()).ParseFS(TemplateFiles, "templates/"+name+".template")
			if err != nil {
				return "", fmt.Errorf("failed to parse %s template: %w", name, err)
			}
		default:
			return "", fmt.Errorf("unknown template: %s", name)
		}
	}

	var rendered bytes.Buffer
	if err := tmpl.Execute(&rendered, event); err != nil {
		return "", fmt.Errorf("failed to render template: %w", err)
	}
	return rendered.String(), nil
}
