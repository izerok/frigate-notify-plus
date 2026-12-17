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
	"github.com/izerok/frigate-notify-plus/models"
	"github.com/izerok/frigate-notify-plus/notifier"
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
	diagURLRe = regexp.MustCompile(`https?://[^\s"'\\]+`)
	// Bearer/Basic first: the generic rule below would mask only the
	// scheme word ("Authorization: REDACTED <token>") and leave the
	// credential itself in the bundle.
	diagAuthSchemeRe = regexp.MustCompile(`(?i)((?:authorization)["']?\s*[:=]\s*["']?)(?:bearer|basic)\s+[^\s"',}]+`)
	// Every credential-bearing config key, not just token/password:
	// a trace-level log line carries the whole config as JSON, so the
	// bundle redactor must cover the same keys the backup redactor
	// strips (userkey/topic/chatid/account/webhook/proxy included).
	diagSecretRe = regexp.MustCompile(`(?i)((?:token|password|passwd|secret|api[_-]?key|device[_-]?key|userkey|topic|chatid|account|webhook|proxy|authorization)["']?\s*[:=]\s*["']?)([^\s"',}]+)`)
	// List/object-valued credentials in that JSON dump: Apprise urls
	// embed whole service credentials (often non-http schemes the URL
	// rule never sees), Signal recipients are phone numbers, and
	// headers/params values are arbitrary auth material. The whole
	// value goes; the key name stays for diagnosis.
	diagSecretListRe = regexp.MustCompile(`(?i)("(?:urls|recipients|headers|params)"\s*:\s*)(\[[^\]]*\])`)
	// "url"/"server" values in the config dump: the heartbeat ping
	// URL and webhook server URLs carry the credential in the path,
	// possibly too short for RedactURL's token-shape heuristic.
	// Keep scheme+host, drop the rest.
	diagURLValueRe = regexp.MustCompile(`(?i)("(?:url|server)"\s*:\s*")(https?://[^"]+)(")`)
)

// redactLogLine masks credential-shaped content in one log line.
func redactLogLine(line string) string {
	line = diagURLValueRe.ReplaceAllStringFunc(line, func(m string) string {
		parts := diagURLValueRe.FindStringSubmatch(m)
		u := parts[2]
		if i := strings.Index(u, "://"); i >= 0 {
			rest := u[i+3:]
			if slash := strings.IndexAny(rest, "/?#"); slash >= 0 {
				u = u[:i+3] + rest[:slash] + "/REDACTED"
			}
		}
		return parts[1] + u + parts[3]
	})
	line = diagURLRe.ReplaceAllStringFunc(line, util.RedactURL)
	line = diagAuthSchemeRe.ReplaceAllString(line, "${1}REDACTED")
	line = diagSecretListRe.ReplaceAllString(line, "${1}[\"REDACTED\"]")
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

// channelStatusLines renders one line per configured profile from the
// live status counters: enabled, state, sent/failed this run and the
// last error (redacted). A maintainer reading the bundle should not
// have to ask "which channel, what error" as a follow-up round.
func channelStatusLines() []string {
	n := config.Internal.Status.Notifications
	groups := []struct {
		name string
		list []models.NotifierStatus
	}{
		{"apprise_api", n.AppriseAPI}, {"bark", n.Bark}, {"discord", n.Discord},
		{"gotify", n.Gotify}, {"matrix", n.Matrix}, {"mattermost", n.Mattermost},
		{"ntfy", n.Ntfy}, {"pushover", n.Pushover}, {"signal", n.Signal},
		{"smtp", n.SMTP}, {"telegram", n.Telegram}, {"webhook", n.Webhook},
	}
	var out []string
	for _, g := range groups {
		for i, p := range g.list {
			line := fmt.Sprintf("%s#%d enabled=%v status=%s sent=%d failed=%d",
				g.name, i, p.Enabled, p.Status, p.Sent, p.Failed)
			if p.LastError != "" {
				line += " last_error=" + redactLogLine(p.LastError)
			}
			out = append(out, line)
		}
	}
	return out
}

// recentFailureLines renders the newest failed/partial ledger entries
// (at most 20) with their per-channel errors, redacted.
func recentFailureLines() []string {
	entries := notifier.History()
	var out []string
	for i := len(entries) - 1; i >= 0 && len(out) < 20; i-- {
		e := entries[i]
		dec := notifier.DecisionOf(e)
		if dec != notifier.DecisionFailed && dec != notifier.DecisionPartial {
			continue
		}
		line := fmt.Sprintf("%s camera=%s decision=%s kind=%s",
			e.Time.Format(time.RFC3339), e.Camera, dec, notifier.KindOf(e))
		for _, d := range e.Deliveries {
			if d.Status == notifier.DeliveryFailed {
				line += fmt.Sprintf(" %s#%d failed: %s", d.Provider, d.Index, redactLogLine(d.Error))
			}
		}
		out = append(out, line)
	}
	return out
}

// diagnosticBundle builds the plain-text bug-report bundle (2.0):
// version / health / clock+timezone / connection state / config
// version, per-channel status with last errors, the recent failed
// ledger entries, the redacted config, and the redacted log tail.
func diagnosticBundle() string {
	var b strings.Builder
	now := time.Now()
	zone, offset := now.Zone()
	fmt.Fprintf(&b, "Frigate Notify Plus diagnostics\n")
	fmt.Fprintf(&b, "generated: %s\n", now.Format(time.RFC3339))
	fmt.Fprintf(&b, "timezone: %s (UTC%+03d:%02d)\n", zone, offset/3600, (offset%3600)/60)
	fmt.Fprintf(&b, "version: %s\n", config.Internal.AppVersion)
	fmt.Fprintf(&b, "health: %s\n", config.Internal.Status.Health)
	fmt.Fprintf(&b, "config_version: %s\n", config.CurrentVersion())
	fmt.Fprintf(&b, "frigate_api: %s\n", config.Internal.Status.Frigate.API)
	fmt.Fprintf(&b, "frigate_mqtt: %s\n", config.Internal.Status.Frigate.MQTT)
	fmt.Fprintf(&b, "last_event: %s\n", config.Internal.Status.LastEvent.Format(time.RFC3339))
	fmt.Fprintf(&b, "last_notification: %s\n", config.Internal.Status.LastNotification.Format(time.RFC3339))
	fmt.Fprintf(&b, "data_dir: %s\n", config.DataDir)
	fmt.Fprintf(&b, "config_file: %s\n", config.ConfigFile)
	fmt.Fprintf(&b, "log_path: %s\n", LogFilePath())
	b.WriteString("\n--- channels (this run) ---\n")
	if lines := channelStatusLines(); len(lines) > 0 {
		for _, l := range lines {
			b.WriteString(l + "\n")
		}
	} else {
		b.WriteString("(no channels configured)\n")
	}
	b.WriteString("\n--- recent failed deliveries (newest first, max 20) ---\n")
	if lines := recentFailureLines(); len(lines) > 0 {
		for _, l := range lines {
			b.WriteString(l + "\n")
		}
	} else {
		b.WriteString("(none recorded)\n")
	}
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
