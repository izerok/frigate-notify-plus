package apiv1

import (
	"context"
	"net/http"
	"net/http/httptest"
	"testing"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
)

func TestParseAvailableProfilesShapes(t *testing.T) {
	cases := []struct {
		body       string
		wantNames  []string
		wantActive string
		wantOK     bool
	}{
		{`["away","night"]`, []string{"away", "night"}, "", true},
		{`[{"name":"away"},{"name":"night"}]`, []string{"away", "night"}, "", true},
		{`{"profiles":["away"],"active":"away"}`, []string{"away"}, "away", true},
		{`{"profiles":[{"name":"night"}],"active":"none"}`, []string{"night"}, "none", true},
		{`{"away":{},"night":{},"active":"night"}`, []string{"away", "night"}, "night", true},
		{`[]`, []string{}, "", true},
		{`not json`, nil, "", false},
		{`"away"`, nil, "", false},
	}
	for _, tc := range cases {
		names, active, ok := parseAvailableProfiles([]byte(tc.body))
		if ok != tc.wantOK || active != tc.wantActive || len(names) != len(tc.wantNames) {
			t.Errorf("parse(%s) = %v,%q,%v want %v,%q,%v",
				tc.body, names, active, ok, tc.wantNames, tc.wantActive, tc.wantOK)
			continue
		}
		for i := range names {
			if names[i] != tc.wantNames[i] {
				t.Errorf("parse(%s) names = %v, want %v", tc.body, names, tc.wantNames)
			}
		}
	}
}

func TestGetFrigateProfilesSources(t *testing.T) {
	orig := config.ConfigData
	origVersion := config.Internal.FrigateVersion
	t.Cleanup(func() {
		config.ConfigData = orig
		config.Internal.FrigateVersion = origVersion
	})

	// Mock Frigate with a profiles list.
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/api/profiles" {
			w.Write([]byte(`{"profiles":["away","night"],"active":"away"}`))
			return
		}
		w.WriteHeader(http.StatusNotFound)
	}))
	defer srv.Close()
	config.ConfigData = config.Config{Frigate: models.Frigate{Server: srv.URL}}
	config.Internal.FrigateVersion = 18
	resp, err := GetFrigateProfiles(context.Background(), &struct{}{})
	if err != nil {
		t.Fatal(err)
	}
	if resp.Body.Source != "api" || len(resp.Body.Available) != 2 || !resp.Body.Enabled {
		t.Fatalf("profiles resp = %+v", resp.Body)
	}

	// <0.18: unsupported, no list fetch needed.
	config.Internal.FrigateVersion = 17
	resp, _ = GetFrigateProfiles(context.Background(), &struct{}{})
	if resp.Body.Source != "unsupported" {
		t.Fatalf("old frigate source = %q", resp.Body.Source)
	}
	// Switching is refused on <0.18 before any MQTT publish.
	input := &FrigateProfileSetInput{}
	input.Body.Name = "away"
	if _, err := PostFrigateProfile(context.Background(), input); err == nil {
		t.Fatal("profile switch allowed on Frigate 0.17")
	}

	// List endpoint failing degrades to manual.
	config.Internal.FrigateVersion = 18
	config.ConfigData.Frigate.Server = "http://127.0.0.1:1"
	resp, _ = GetFrigateProfiles(context.Background(), &struct{}{})
	if resp.Body.Source != "manual" {
		t.Fatalf("unreachable list source = %q, want manual", resp.Body.Source)
	}

	// Disabled in config.
	off := false
	config.ConfigData.Alerts.Profiles.Enabled = &off
	resp, _ = GetFrigateProfiles(context.Background(), &struct{}{})
	if resp.Body.Source != "disabled" || resp.Body.Enabled {
		t.Fatalf("disabled resp = %+v", resp.Body)
	}
}
