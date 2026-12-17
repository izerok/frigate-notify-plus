package backup

import (
	"archive/zip"
	"bytes"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"sort"
	"strings"

	"gopkg.in/yaml.v3"
)

// Redacted export (v0.3.0 WS-D): a copy of an archive whose config.yml
// secrets are stripped so it can be shared for support/diagnosis. The
// manifest is marked redacted and Restore refuses such archives —
// applying one would silently wipe the live credentials. Only
// config.yml carries secrets; switches/mute/stats/templates are copied
// verbatim (camera names and switch labels stay visible, which is the
// point of a diagnostic export).

const redactedPlaceholder = "REDACTED"

// secretKeys are config keys whose values are credentials or
// credential-equivalent identifiers (a Bark device key or an ntfy
// topic is a bearer secret in practice; a Discord/Mattermost webhook
// URL embeds its token in the path; Apprise URLs embed whole service
// credentials; a proxy URL may carry user:password).
var secretKeys = map[string]bool{
	"password":   true,
	"token":      true,
	"device_key": true,
	"userkey":    true,
	"webhook":    true,
	"topic":      true,
	"chatid":     true,
	"account":    true,
	"recipients": true,
	"urls":       true,
	"proxy":      true,
}

// isSecretKey also matches future fields by name shape, so a provider
// added later with an api_key/secret field is redacted by default.
func isSecretKey(key string) bool {
	k := strings.ToLower(key)
	if secretKeys[k] {
		return true
	}
	for _, frag := range []string{"password", "token", "secret", "api_key", "apikey", "private_key"} {
		if strings.Contains(k, frag) {
			return true
		}
	}
	return false
}

// isPathSecretValue reports whether a scalar is a credential because
// of where it sits, not what its key is called.
func isPathSecretValue(path, key string) bool {
	switch {
	case key == "url" && (path == "monitor" || strings.HasSuffix(path, ".monitor")):
		return true
	case key == "server" && strings.Contains(path, ".webhook."):
		return true
	}
	return false
}

// maskURLPath keeps scheme and host (the diagnostic value) and drops
// userinfo, path and query (where webhook secrets ride).
func maskURLPath(v string) string {
	v = stripURLUserinfo(v)
	i := strings.Index(v, "://")
	if i < 0 {
		return redactedPlaceholder
	}
	rest := v[i+3:]
	if slash := strings.IndexAny(rest, "/?#"); slash >= 0 {
		return v[:i+3] + rest[:slash] + "/" + redactedPlaceholder
	}
	return v
}

// stripURLUserinfo removes user:password@ from a URL-shaped scalar.
// Non-URL values and URLs without userinfo pass through unchanged.
func stripURLUserinfo(v string) string {
	i := strings.Index(v, "://")
	if i < 0 {
		return v
	}
	rest := v[i+3:]
	at := strings.Index(rest, "@")
	if at < 0 {
		return v
	}
	// Only userinfo before the first path slash counts.
	if slash := strings.Index(rest, "/"); slash >= 0 && slash < at {
		return v
	}
	return v[:i+3] + redactedPlaceholder + "@" + rest[at+1:]
}

// redactNode walks a YAML node tree. When mutate is set, secret values
// are replaced in place. Either way it returns the dotted paths of the
// secret fields that carried a non-empty value (paths only, never
// values) so callers can report "secrets present: alerts.telegram.0.token".
func redactNode(node *yaml.Node, path string, mutate bool, fields *[]string) {
	if node == nil {
		return
	}
	switch node.Kind {
	case yaml.DocumentNode:
		for _, c := range node.Content {
			redactNode(c, path, mutate, fields)
		}
	case yaml.MappingNode:
		for i := 0; i+1 < len(node.Content); i += 2 {
			key := node.Content[i].Value
			val := node.Content[i+1]
			child := key
			if path != "" {
				child = path + "." + key
			}
			switch {
			case key == "headers" || key == "params":
				redactHeaderList(val, child, mutate, fields)
			case isPathSecretValue(path, key) && val.Kind == yaml.ScalarNode:
				// Credential-by-path values the key name alone does
				// not flag: the external-heartbeat ping URL (the
				// UUID in its path is the credential) and a webhook
				// profile's server URL (secret commonly rides in
				// the path/query; scheme+host stay for diagnosis).
				if nodeHasValue(val) {
					*fields = append(*fields, child)
					if mutate {
						if key == "server" {
							val.Value = maskURLPath(val.Value)
						} else {
							replaceWithPlaceholder(val)
						}
					}
				}
			case isSecretKey(key) && (val.Kind == yaml.ScalarNode || key == "urls" || key == "recipients"):
				// Scalar credentials (and the two list-valued ones,
				// Apprise urls / Signal recipients). A list under a
				// secret-named key is a profile list (alerts.webhook),
				// not a credential: recurse into it instead.
				if nodeHasValue(val) {
					*fields = append(*fields, child)
					if mutate {
						replaceWithPlaceholder(val)
					}
				}
			default:
				redactNode(val, child, mutate, fields)
			}
		}
	case yaml.SequenceNode:
		for i, c := range node.Content {
			redactNode(c, fmt.Sprintf("%s.%d", path, i), mutate, fields)
		}
	case yaml.ScalarNode:
		if stripped := stripURLUserinfo(node.Value); stripped != node.Value {
			*fields = append(*fields, path)
			if mutate {
				node.Value = stripped
			}
		}
	}
}

// redactHeaderList handles headers/params: a list of single-key maps
// whose values may carry Authorization-style credentials. Header names
// stay (they are the diagnostic value); values go.
func redactHeaderList(node *yaml.Node, path string, mutate bool, fields *[]string) {
	if node.Kind != yaml.SequenceNode {
		if nodeHasValue(node) {
			*fields = append(*fields, path)
			if mutate {
				replaceWithPlaceholder(node)
			}
		}
		return
	}
	for _, item := range node.Content {
		if item.Kind != yaml.MappingNode {
			continue
		}
		for i := 0; i+1 < len(item.Content); i += 2 {
			name := item.Content[i].Value
			val := item.Content[i+1]
			if nodeHasValue(val) {
				*fields = append(*fields, path+"."+name)
				if mutate {
					replaceWithPlaceholder(val)
				}
			}
		}
	}
}

func nodeHasValue(node *yaml.Node) bool {
	switch node.Kind {
	case yaml.ScalarNode:
		return strings.TrimSpace(node.Value) != "" && node.Value != redactedPlaceholder
	case yaml.SequenceNode, yaml.MappingNode:
		return len(node.Content) > 0
	}
	return false
}

func replaceWithPlaceholder(node *yaml.Node) {
	node.Kind = yaml.ScalarNode
	node.Tag = "!!str"
	node.Value = redactedPlaceholder
	node.Content = nil
	node.Anchor = ""
	node.Alias = nil
}

// SecretFields lists the dotted paths of secret-bearing fields with a
// non-empty value in a config.yml, without modifying it.
func SecretFields(configYAML []byte) ([]string, error) {
	var doc yaml.Node
	if err := yaml.Unmarshal(configYAML, &doc); err != nil {
		return nil, err
	}
	fields := []string{}
	redactNode(&doc, "", false, &fields)
	sort.Strings(fields)
	return fields, nil
}

// RedactConfigYAML returns config.yml with secret values replaced by
// REDACTED, plus the paths that were stripped.
func RedactConfigYAML(configYAML []byte) ([]byte, []string, error) {
	var doc yaml.Node
	if err := yaml.Unmarshal(configYAML, &doc); err != nil {
		return nil, nil, err
	}
	fields := []string{}
	redactNode(&doc, "", true, &fields)
	sort.Strings(fields)
	var buf bytes.Buffer
	enc := yaml.NewEncoder(&buf)
	enc.SetIndent(2)
	if err := enc.Encode(&doc); err != nil {
		return nil, nil, err
	}
	if err := enc.Close(); err != nil {
		return nil, nil, err
	}
	return buf.Bytes(), fields, nil
}

// Redact builds the redacted copy of an archive: same files, config
// secrets stripped, manifest marked redacted with fresh sizes and
// checksums. The original archive is untouched.
func (p Paths) Redact(data []byte) ([]byte, []string, error) {
	manifest, contents, err := p.Validate(data)
	if err != nil {
		return nil, nil, err
	}
	if manifest.Redacted {
		return nil, nil, fmt.Errorf("archive is already redacted")
	}
	fields := []string{}
	if raw, ok := contents["config.yml"]; ok {
		redacted, f, err := RedactConfigYAML(raw)
		if err != nil {
			return nil, nil, fmt.Errorf("redact config.yml: %w", err)
		}
		contents["config.yml"] = redacted
		fields = f
	}
	manifest.Redacted = true
	manifest.Files = nil
	names := make([]string, 0, len(contents))
	for name := range contents {
		names = append(names, name)
	}
	sort.Strings(names)

	var buf bytes.Buffer
	zw := zip.NewWriter(&buf)
	for _, name := range names {
		content := contents[name]
		sum := sha256.Sum256(content)
		manifest.Files = append(manifest.Files, FileEntry{
			Path: name, Size: int64(len(content)), SHA256: hex.EncodeToString(sum[:]),
		})
		w, err := zw.Create(name)
		if err != nil {
			return nil, nil, err
		}
		if _, err := w.Write(content); err != nil {
			return nil, nil, err
		}
	}
	manifestJSON, err := json.MarshalIndent(manifest, "", "  ")
	if err != nil {
		return nil, nil, err
	}
	w, err := zw.Create(manifestName)
	if err != nil {
		return nil, nil, err
	}
	if _, err := w.Write(manifestJSON); err != nil {
		return nil, nil, err
	}
	if err := zw.Close(); err != nil {
		return nil, nil, err
	}
	return buf.Bytes(), fields, nil
}
