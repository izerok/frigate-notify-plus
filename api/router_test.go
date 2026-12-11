package api

import (
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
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
}
