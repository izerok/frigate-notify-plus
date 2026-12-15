package api

import (
	"compress/gzip"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"testing/fstest"
)

// TestProductionRouteTableRegisters builds the exact production route
// table on a real net/http ServeMux. ServeMux panics on conflicting
// patterns (literal vs wildcard at the same position with neither more
// specific); humatest, used by the handler tests, does not — so without
// this test a route conflict is a boot crash that CI cannot see. That
// is exactly how v0.2.0 first shipped: PUT /controls/scenes/{slug}
// conflicted with PUT /controls/{slug}/schedule.
func TestProductionRouteTableRegisters(t *testing.T) {
	router := newRouter(nil) // panics here on any pattern conflict

	serve := func(method, path, body string) *httptest.ResponseRecorder {
		t.Helper()
		var r *http.Request
		if body != "" {
			r = httptest.NewRequest(method, path, strings.NewReader(body))
			r.Header.Set("Content-Type", "application/json")
		} else {
			r = httptest.NewRequest(method, path, nil)
		}
		w := httptest.NewRecorder()
		router.ServeHTTP(w, r)
		return w
	}

	if w := serve(http.MethodGet, "/api/v1/healthz", ""); w.Code != http.StatusOK {
		t.Errorf("GET /api/v1/healthz: HTTP %d, want 200 (%s)", w.Code, w.Body.String())
	}
	// Renamed schedule endpoint routes (unknown switch -> handler 404,
	// proving the pattern matched rather than falling through).
	if w := serve(http.MethodPut, "/api/v1/controls/schedule/nope", `{"rules":[]}`); w.Code != http.StatusNotFound {
		t.Errorf("PUT /api/v1/controls/schedule/nope: HTTP %d, want 404 (%s)", w.Code, w.Body.String())
	}
	if w := serve(http.MethodGet, "/api/v1/controls/scenes", ""); w.Code != http.StatusOK {
		t.Errorf("GET /api/v1/controls/scenes: HTTP %d, want 200 (%s)", w.Code, w.Body.String())
	}
	if w := serve(http.MethodGet, "/api/v1/controls/sensors", ""); w.Code != http.StatusOK {
		t.Errorf("GET /api/v1/controls/sensors: HTTP %d, want 200 (%s)", w.Code, w.Body.String())
	}
	// Plain-handler literal under a wildcard family: must reach the
	// download handler (404 "backup not found" without a name), not
	// DELETE /backups/{name}.
	if w := serve(http.MethodGet, "/api/v1/backups/download", ""); w.Code != http.StatusNotFound ||
		!strings.Contains(w.Body.String(), "backup not found") {
		t.Errorf("GET /api/v1/backups/download: HTTP %d (%s), want 404 backup not found", w.Code, w.Body.String())
	}
	// v0.3.0 endpoints (WS-A..E): each probe proves the pattern matched
	// its handler rather than falling through to the UI catch-all.
	// Point the update check at a dead local port first: the handler
	// must answer from its silent-failure path, never live GitHub.
	t.Setenv("FN_RELEASES_URL", "http://127.0.0.1:1/releases/latest")
	if w := serve(http.MethodGet, "/api/v1/ledger/summary", ""); w.Code != http.StatusOK {
		t.Errorf("GET /api/v1/ledger/summary: HTTP %d, want 200 (%s)", w.Code, w.Body.String())
	}
	if w := serve(http.MethodOptions, "/api/v1/actions/callback", ""); w.Code != http.StatusNoContent {
		t.Errorf("OPTIONS /api/v1/actions/callback: HTTP %d, want 204 CORS preflight (%s)", w.Code, w.Body.String())
	}
	if w := serve(http.MethodGet, "/api/v1/actions/status", ""); w.Code != http.StatusOK {
		t.Errorf("GET /api/v1/actions/status: HTTP %d, want 200 (%s)", w.Code, w.Body.String())
	}
	// Literal rehearsal upload under the /backups/{name} family: an
	// empty upload is a handler 400, not a wildcard match or 405.
	if w := serve(http.MethodPost, "/api/v1/backups/rehearse", ""); w.Code != http.StatusBadRequest {
		t.Errorf("POST /api/v1/backups/rehearse: HTTP %d, want 400 no file (%s)", w.Code, w.Body.String())
	}
	if w := serve(http.MethodPost, "/api/v1/backups/nope/rehearse", ""); w.Code != http.StatusNotFound {
		t.Errorf("POST /api/v1/backups/nope/rehearse: HTTP %d, want 404 (%s)", w.Code, w.Body.String())
	}
	if w := serve(http.MethodGet, "/api/v1/version/check", ""); w.Code != http.StatusOK ||
		!strings.Contains(w.Body.String(), `"current"`) {
		t.Errorf("GET /api/v1/version/check: HTTP %d (%s), want 200 with current", w.Code, w.Body.String())
	}
	// Metrics default off: a plain 404 from the handler itself.
	if w := serve(http.MethodGet, "/metrics", ""); w.Code != http.StatusNotFound {
		t.Errorf("GET /metrics (default off): HTTP %d, want 404 (%s)", w.Code, w.Body.String())
	}
	// v0.4.0 endpoints (WS-A..D): same probe discipline — each call
	// proves the pattern matched its handler (handler-level status),
	// not the UI catch-all. Bodies are chosen to fail validation
	// before any side effect (no GenAI call, no MQTT publish, no
	// config change).
	if w := serve(http.MethodPost, "/api/v1/digest/preview", `{"index":99}`); w.Code != http.StatusUnprocessableEntity {
		t.Errorf("POST /api/v1/digest/preview index=99: HTTP %d, want 422 (%s)", w.Code, w.Body.String())
	}
	if w := serve(http.MethodPost, "/api/v1/feedback", `{"review_id":"","verdict":"useful"}`); w.Code != http.StatusUnprocessableEntity {
		t.Errorf("POST /api/v1/feedback empty review: HTTP %d, want 422 (%s)", w.Code, w.Body.String())
	}
	if w := serve(http.MethodGet, "/api/v1/feedback/noise", ""); w.Code != http.StatusOK {
		t.Errorf("GET /api/v1/feedback/noise: HTTP %d, want 200 (%s)", w.Code, w.Body.String())
	}
	if w := serve(http.MethodGet, "/api/v1/feedback/noise?window=999d", ""); w.Code != http.StatusUnprocessableEntity {
		t.Errorf("GET /api/v1/feedback/noise?window=999d: HTTP %d, want 422 (%s)", w.Code, w.Body.String())
	}
	if w := serve(http.MethodGet, "/api/v1/feedback/proposals", ""); w.Code != http.StatusOK || !strings.Contains(w.Body.String(), `"proposals"`) {
		t.Errorf("GET /api/v1/feedback/proposals: HTTP %d, want 200 with proposals (%s)", w.Code, w.Body.String())
	}
	// Unknown proposal ids are refused as stale (409), never applied.
	if w := serve(http.MethodPost, "/api/v1/feedback/proposals/nope/approve", ""); w.Code != http.StatusConflict {
		t.Errorf("POST /api/v1/feedback/proposals/nope/approve: HTTP %d, want 409 (%s)", w.Code, w.Body.String())
	}
	if w := serve(http.MethodPost, "/api/v1/feedback/proposals/nope/dismiss", ""); w.Code != http.StatusConflict {
		t.Errorf("POST /api/v1/feedback/proposals/nope/dismiss: HTTP %d, want 409 (%s)", w.Code, w.Body.String())
	}
	// Structured ask with no filters is deterministic and GenAI-free.
	if w := serve(http.MethodPost, "/api/v1/ask", `{"filters":{}}`); w.Code != http.StatusOK || !strings.Contains(w.Body.String(), `"structured"`) {
		t.Errorf("POST /api/v1/ask structured: HTTP %d, want 200 structured (%s)", w.Code, w.Body.String())
	}
	if w := serve(http.MethodGet, "/api/v1/frigate/profiles", ""); w.Code != http.StatusOK || !strings.Contains(w.Body.String(), `"source"`) {
		t.Errorf("GET /api/v1/frigate/profiles: HTTP %d, want 200 with source (%s)", w.Code, w.Body.String())
	}
	// Invalid profile name fails validation before any MQTT publish.
	if w := serve(http.MethodPost, "/api/v1/frigate/profile", `{"name":"bad/name"}`); w.Code != http.StatusUnprocessableEntity {
		t.Errorf("POST /api/v1/frigate/profile bad name: HTTP %d, want 422 (%s)", w.Code, w.Body.String())
	}
}

// TestConsoleAssetGzipAndETag: the embedded console is served
// precompressed with an ETag; revalidation answers 304 (round 4 W3).
func TestConsoleAssetGzipAndETag(t *testing.T) {
	ui := fstest.MapFS{"index.html": {Data: []byte("<html>" + strings.Repeat("x", 4096) + "</html>")}}
	router := newRouter(ui)

	req := httptest.NewRequest(http.MethodGet, "/", nil)
	req.Header.Set("Accept-Encoding", "gzip")
	w := httptest.NewRecorder()
	router.ServeHTTP(w, req)
	if w.Code != http.StatusOK {
		t.Fatalf("GET /: HTTP %d, want 200", w.Code)
	}
	if enc := w.Header().Get("Content-Encoding"); enc != "gzip" {
		t.Errorf("Content-Encoding = %q, want gzip", enc)
	}
	etag := w.Header().Get("ETag")
	if etag == "" {
		t.Error("ETag missing")
	}
	if cc := w.Header().Get("Cache-Control"); !strings.Contains(cc, "no-cache") {
		t.Errorf("Cache-Control = %q, want no-cache revalidation", cc)
	}
	gz, err := gzip.NewReader(w.Body)
	if err != nil {
		t.Fatalf("gzip body: %v", err)
	}
	plain, err := io.ReadAll(gz)
	if err != nil || !strings.Contains(string(plain), "xxxx") {
		t.Errorf("gunzipped body wrong: err=%v len=%d", err, len(plain))
	}

	req2 := httptest.NewRequest(http.MethodGet, "/", nil)
	req2.Header.Set("If-None-Match", etag)
	w2 := httptest.NewRecorder()
	router.ServeHTTP(w2, req2)
	if w2.Code != http.StatusNotModified {
		t.Errorf("revalidate: HTTP %d, want 304", w2.Code)
	}

	// No Accept-Encoding: identity body, still ETagged.
	w3 := httptest.NewRecorder()
	router.ServeHTTP(w3, httptest.NewRequest(http.MethodGet, "/", nil))
	if w3.Header().Get("Content-Encoding") != "" || !strings.Contains(w3.Body.String(), "xxxx") {
		t.Errorf("identity body wrong: enc=%q", w3.Header().Get("Content-Encoding"))
	}
}
