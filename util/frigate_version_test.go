package util

import (
	"net/http"
	"net/http/httptest"
	"testing"
)

func TestGetFrigateVersion(t *testing.T) {
	cases := []struct {
		body    string
		want    int
		wantErr bool
	}{
		{"0.18.2", 18, false},
		{"0.18.4", 18, false},
		{"0.19.0", 19, false},
		{"0.18.4\n", 18, false},
		{"", 0, true},
		{"dev", 0, true},
		{"<html>login</html>", 0, true},
		{"0.x.1", 0, true},
	}
	for _, tc := range cases {
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if r.URL.Path != "/api/version" {
				w.WriteHeader(http.StatusNotFound)
				return
			}
			w.Write([]byte(tc.body))
		}))
		origServer, origTimeout := FrigateServer, HTTPTimeout
		FrigateServer, HTTPTimeout = srv.URL, 3
		got, err := GetFrigateVersion(nil)
		FrigateServer, HTTPTimeout = origServer, origTimeout
		srv.Close()
		if tc.wantErr && err == nil {
			t.Errorf("body %q: want error, got version %d", tc.body, got)
		}
		if !tc.wantErr && (err != nil || got != tc.want) {
			t.Errorf("body %q: got %d err %v, want %d", tc.body, got, err, tc.want)
		}
	}
}
