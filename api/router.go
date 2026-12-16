package api

import (
	"bytes"
	"compress/gzip"
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"io/fs"
	"net"
	"net/http"
	"strings"

	"github.com/danielgtaylor/huma/v2"
	"github.com/danielgtaylor/huma/v2/adapters/humago"
	apiv1 "github.com/izerok/frigate-notify-plus/api/v1"
	"github.com/izerok/frigate-notify-plus/auth"
	"github.com/izerok/frigate-notify-plus/backup"
	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/controls"
	"github.com/rs/zerolog/log"
)

// RunAPIServer starts the REST API server and serves the single-page Web UI
// console from the embedded webui files on the same port.
func RunAPIServer(webuiFS fs.FS) error {
	router := newRouter(webuiFS)

	log.Debug().Msg("Starting API server...")
	listenAddr := fmt.Sprintf("0.0.0.0:%v", config.ConfigData.App.API.Port)
	listener, err := net.Listen("tcp", listenAddr)
	if err != nil {
		return err
	}
	go http.Serve(listener, auth.Middleware(router))
	return nil
}

// newRouter builds the production route table: huma operations plus the
// plain handlers huma cannot express. Split out of RunAPIServer so tests
// register exactly what production registers — net/http ServeMux panics
// on conflicting patterns, and humatest does not, so a conflict here is
// a boot crash only this construction can catch.
func newRouter(webuiFS fs.FS) *http.ServeMux {
	router := http.NewServeMux()

	// Configure API
	apiConfig := huma.DefaultConfig("Frigate-Notify-Plus", config.Internal.AppVersion)
	apiConfig.Info.License = &huma.License{Name: "MIT",
		URL: "https://github.com/izerok/frigate-notify-plus/blob/main/LICENSE"}
	apiConfig.Info.Contact = &huma.Contact{Name: "frigate-notify-plus",
		URL: "https://github.com/izerok/frigate-notify-plus",
	}
	api := humago.New(router, apiConfig)

	apiv1.Registerv1Routes(api)

	// HomeKit pairing QR code (plain handler: huma has no binary body type).
	router.HandleFunc("GET /api/v1/controls/homekit/qr.png", apiv1.GetHomeKitQR)

	// Notification action buttons (plain handlers: CORS preflight +
	// token header for the callback; the callback is exempt from the
	// console password in auth.openPath, the status read is not).
	router.HandleFunc("/api/v1/actions/callback", apiv1.PostActionCallback)
	router.HandleFunc("GET /api/v1/actions/status", apiv1.GetActionsStatus)
	router.HandleFunc("POST /api/v1/actions/ack", apiv1.PostConsoleAck)

	// Prometheus metrics (plain handler: text exposition; default off,
	// 404 unless alerts.general.metrics_enabled; console password
	// applies via auth.Middleware).
	router.HandleFunc("GET /metrics", apiv1.GetMetrics)

	// History export download (plain handler: huma has no file body type).
	router.HandleFunc("GET /api/v1/history/export", apiv1.GetHistoryExport)

	// Diagnostic bundle download (plain handler: file body; redacted).
	router.HandleFunc("GET /api/v1/diagnostics/download", apiv1.GetDiagnosticsDownload)

	// State backup download/import (plain handlers: file bodies).
	router.HandleFunc("GET /api/v1/backups/download", apiv1.GetBackupDownload)
	router.HandleFunc("POST /api/v1/backups/import", apiv1.PostBackupImport)
	router.HandleFunc("POST /api/v1/backups/rehearse", apiv1.PostBackupRehearseUpload)

	// Optional console auth (plain handlers: cookies). Off unless a
	// password is set; the middleware below then gates /api/v1/*.
	router.HandleFunc("GET /api/v1/auth/status", apiv1.GetAuthStatus)
	router.HandleFunc("POST /api/v1/auth/login", apiv1.PostAuthLogin)
	router.HandleFunc("POST /api/v1/auth/logout", apiv1.PostAuthLogout)
	router.HandleFunc("PUT /api/v1/auth/password", apiv1.PutAuthPassword)
	router.HandleFunc("DELETE /api/v1/auth", apiv1.DeleteAuth)

	// Switch-store changes feed the debounced automatic backup.
	controls.OnPersist = func() { backup.AutoDebounced("switches") }

	// Raw YAML config endpoints (plain handlers: huma has no YAML body type).
	router.HandleFunc("/api/v1/config/yaml", func(w http.ResponseWriter, r *http.Request) {
		switch r.Method {
		case http.MethodGet:
			apiv1.GetConfigYAML(w, r)
		case http.MethodPut:
			apiv1.PutConfigYAML(w, r)
		default:
			http.Error(w, "method not allowed", http.StatusMethodNotAllowed)
		}
	})

	// Web UI console (LAN-only; optional password auth, off by default).
	var uiHTML []byte
	var err error
	if webuiFS != nil {
		uiHTML, err = fs.ReadFile(webuiFS, "index.html")
	} else {
		err = fs.ErrNotExist
	}
	if err != nil {
		log.Warn().Err(err).Msg("Web UI files not embedded; console will be unavailable")
		uiHTML = []byte("<h1>Frigate Notify Plus</h1><p>Web UI is unavailable in this build.</p>")
	}
	// Precompress once: the console is ~850KB of inline HTML/CSS/JS,
	// ~210KB gzipped. ETag + no-cache lets repeat loads revalidate in
	// one 304 instead of re-downloading the whole console, while an
	// upgraded binary still takes effect on the next load.
	var uiGzip []byte
	{
		var buf bytes.Buffer
		gz, _ := gzip.NewWriterLevel(&buf, gzip.BestCompression)
		_, _ = gz.Write(uiHTML)
		_ = gz.Close()
		uiGzip = buf.Bytes()
	}
	sum := sha256.Sum256(uiHTML)
	uiETag := `"` + hex.EncodeToString(sum[:16]) + `"`
	router.HandleFunc("/", func(w http.ResponseWriter, r *http.Request) {
		if r.Method != http.MethodGet && r.Method != http.MethodHead {
			http.Error(w, "method not allowed", http.StatusMethodNotAllowed)
			return
		}
		if r.URL.Path != "/" && !strings.HasPrefix(r.URL.Path, "/ui") {
			http.NotFound(w, r)
			return
		}
		h := w.Header()
		h.Set("Content-Type", "text/html; charset=utf-8")
		h.Set("ETag", uiETag)
		h.Set("Cache-Control", "no-cache")
		h.Add("Vary", "Accept-Encoding")
		if match := r.Header.Get("If-None-Match"); match == uiETag || match == "*" {
			w.WriteHeader(http.StatusNotModified)
			return
		}
		if strings.Contains(r.Header.Get("Accept-Encoding"), "gzip") {
			h.Set("Content-Encoding", "gzip")
			_, _ = w.Write(uiGzip)
			return
		}
		_, _ = w.Write(uiHTML)
	})

	return router
}
