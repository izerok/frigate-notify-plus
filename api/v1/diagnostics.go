package apiv1

import (
	"context"
	"fmt"
	"net/http"
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"time"

	"github.com/izerok/frigate-notify-plus/backup"
	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/util"
)

// Logs & diagnostics (round 8 A1). The console used to offer no way to
// see the log file or gather a bug report: version, health, redacted
// config and recent failures were scattered across three places, and
// the log path was mentioned nowhere. These endpoints expose the log
// tail and a one-click diagnostic bundle, always redacted: URLs go
// through util.RedactURL and secret-shaped key/value pairs are masked,
// the config section reuses the backup redactor. The routes live
// under /api/v1/, so the console password gates them like everything
// else when it is set.

const diagLogLines = 100
const diagLogMaxBytes = 256 << 10

// LogFilePath mirrors main's log setup: $DATA_DIR/logs/frigate-notify.log
// with a data directory, legacy log/app.log otherwise.
func LogFilePath() string {
	if config.DataDir != "" {
		return filepath.Join(config.DataDir, "logs", "frigate-notify.log")
	}
	return filepath.Join("log", "app.log")
}

var (
	diagURLRe    = regexp.MustCompile(`https?://[^\s"'\\]+`)
	diagSecretRe = regexp.MustCompile(`(?i)((?:token|password|passwd|secret|api[_-]?key|device[_-]?key|authorization)["']?\s*[:=]\s*["']?)([^\s"',}]+)`)
)

// redactLogLine masks credential-shaped content in one log line.
func redactLogLine(line string) string {
	line = diagURLRe.ReplaceAllStringFunc(line, util.RedactURL)
	line = diagSecretRe.ReplaceAllString(line, "${1}REDACTED")
	return line
}

// recentLogLines returns the last n redacted lines of the log file.
// A missing/unreadable file yields no lines (the caller reports the
// path so the operator can look on disk).
func recentLogLines(path string, n int) []string {
	f, err := os.Open(path)
	if err != nil {
		return nil
	}
	defer f.Close()
	st, err := f.Stat()
	if err != nil {
		return nil
	}
	start := st.Size() - diagLogMaxBytes
	if start < 0 {
		start = 0
	}
	if _, err := f.Seek(start, 0); err != nil {
		return nil
	}
	buf := make([]byte, st.Size()-start)
	read, _ := f.Read(buf)
	lines := strings.Split(strings.TrimRight(string(buf[:read]), "\n"), "\n")
	if start > 0 && len(lines) > 0 {
		lines = lines[1:] // first line may be cut mid-way
	}
	if len(lines) > n {
		lines = lines[len(lines)-n:]
	}
	out := make([]string, 0, len(lines))
	for _, l := range lines {
		if strings.TrimSpace(l) == "" {
			continue
		}
		out = append(out, redactLogLine(l))
	}
	return out
}

type DiagnosticsOutput struct {
	Body struct {
		Version   string   `json:"version"`
		Health    string   `json:"health"`
		DataDir   string   `json:"data_dir,omitempty"`
		LogPath   string   `json:"log_path"`
		LogExists bool     `json:"log_exists"`
		LogSize   int64    `json:"log_size"`
		LogLines  []string `json:"log_lines"`
	}
}

func GetDiagnostics(ctx context.Context, input *struct{}) (*DiagnosticsOutput, error) {
	resp := &DiagnosticsOutput{}
	resp.Body.Version = config.Internal.AppVersion
	resp.Body.Health = config.Internal.Status.Health
	resp.Body.DataDir = config.DataDir
	resp.Body.LogPath = LogFilePath()
	if st, err := os.Stat(resp.Body.LogPath); err == nil {
		resp.Body.LogExists = true
		resp.Body.LogSize = st.Size()
	}
	resp.Body.LogLines = recentLogLines(resp.Body.LogPath, diagLogLines)
	if resp.Body.LogLines == nil {
		resp.Body.LogLines = []string{}
	}
	return resp, nil
}

// diagnosticBundle builds the plain-text bug-report bundle: version /
// health / paths, the redacted config, and the redacted log tail.
func diagnosticBundle() string {
	var b strings.Builder
	fmt.Fprintf(&b, "Frigate Notify Plus diagnostics\n")
	fmt.Fprintf(&b, "generated: %s\n", time.Now().Format(time.RFC3339))
	fmt.Fprintf(&b, "version: %s\n", config.Internal.AppVersion)
	fmt.Fprintf(&b, "health: %s\n", config.Internal.Status.Health)
	fmt.Fprintf(&b, "data_dir: %s\n", config.DataDir)
	fmt.Fprintf(&b, "config_file: %s\n", config.ConfigFile)
	fmt.Fprintf(&b, "log_path: %s\n", LogFilePath())
	b.WriteString("\n--- config.yml (secrets redacted) ---\n")
	if raw, err := os.ReadFile(config.ConfigFile); err == nil {
		if redacted, _, err := backup.RedactConfigYAML(raw); err == nil {
			b.Write(redacted)
		} else {
			b.WriteString("(config could not be redacted; omitted)\n")
		}
	} else {
		b.WriteString("(config file not readable)\n")
	}
	fmt.Fprintf(&b, "\n--- log tail (last %d lines, redacted) ---\n", diagLogLines)
	lines := recentLogLines(LogFilePath(), diagLogLines)
	if len(lines) == 0 {
		b.WriteString("(log file missing or empty)\n")
	}
	for _, l := range lines {
		b.WriteString(l)
		b.WriteString("\n")
	}
	return b.String()
}

// GetDiagnosticsDownload serves the bundle as a file download (plain
// handler: huma has no file body type).
func GetDiagnosticsDownload(w http.ResponseWriter, r *http.Request) {
	w.Header().Set("Content-Type", "text/plain; charset=utf-8")
	w.Header().Set("Content-Disposition",
		`attachment; filename="frigate-notify-diagnostics.txt"`)
	_, _ = w.Write([]byte(diagnosticBundle()))
}
