package apiv1

// Frigate profile control (v0.4.0 WS-D1).
//
// GET /frigate/profiles reports the active profile (from the
// retained MQTT profile/state topic), the available list (Frigate's
// GET /api/profiles, degrading to manual entry when that call fails
// — the endpoint is not in the published docs, so any shape change
// must degrade, not break), and the tracked classification states
// for the console. Frigate < 0.18 has no profiles: source is
// "unsupported" and switching is refused. An unknown version (probe
// has not succeeded yet) is not treated as unsupported.
//
// POST /frigate/profile {name} publishes to {prefix}/profile/set
// over the existing MQTT connection ("none" deactivates). It needs
// no Frigate admin HTTP session. Switching clears Frigate's runtime
// toggle overrides — the console says so next to the buttons.

import (
	"context"
	"encoding/json"
	"errors"
	"sort"
	"strings"
	"time"

	"github.com/danielgtaylor/huma/v2"
	"github.com/rs/zerolog/log"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/events"
	"github.com/izerok/frigate-notify-plus/notifier"
	"github.com/izerok/frigate-notify-plus/util"
)

type FrigateProfilesOutput struct {
	Body struct {
		Enabled              bool                           `json:"enabled"`
		Active               string                         `json:"active"`
		Known                bool                           `json:"known"`
		Available            []string                       `json:"available"`
		Source               string                         `json:"source"` // api|manual|unsupported|disabled
		FrigateMinorVersion  int                            `json:"frigate_minor_version"`
		UpdatedAt            *time.Time                     `json:"updated_at,omitempty"`
		ClassificationStates []notifier.ClassificationState `json:"classification_states"`
	}
}

// profileUnsupported reports whether the probed Frigate version is
// known to predate profiles (< 0.18). Version 0 means the probe has
// not succeeded; that is unknown, not unsupported.
func profileUnsupported() bool {
	v := config.Internal.FrigateVersion
	return v > 0 && v < 18
}

// fetchAvailableProfiles reads GET /api/profiles and tolerates the
// shapes it may take: a list of names, a list of {name} objects, an
// object with profiles/active, or a name-keyed map. It returns the
// names, the active profile when the payload carries one, and
// whether the call produced a usable list at all.
func fetchAvailableProfiles() ([]string, string, bool) {
	server := strings.TrimSuffix(config.ConfigData.Frigate.Server, "/")
	if server == "" {
		return nil, "", false
	}
	body, err := util.HTTPGet(server+"/api/profiles",
		config.ConfigData.Frigate.Insecure, "", config.ConfigData.Frigate.Headers...)
	if err != nil {
		log.Debug().Err(err).Msg("Frigate /api/profiles unavailable, profile list degrades to manual entry")
		return nil, "", false
	}
	return parseAvailableProfiles(body)
}

func parseAvailableProfiles(body []byte) ([]string, string, bool) {
	var raw interface{}
	if err := json.Unmarshal(body, &raw); err != nil {
		return nil, "", false
	}
	names := map[string]bool{}
	active := ""
	var walk func(v interface{})
	walk = func(v interface{}) {
		switch t := v.(type) {
		case []interface{}:
			for _, item := range t {
				walk(item)
			}
		case map[string]interface{}:
			if name, ok := t["name"].(string); ok && name != "" {
				names[name] = true
			}
			if a, ok := t["active"].(string); ok && a != "" {
				active = a
			}
			if profiles, ok := t["profiles"]; ok {
				walk(profiles)
			}
		case string:
			if t != "" {
				names[t] = true
			}
		}
	}
	switch t := raw.(type) {
	case []interface{}:
		walk(t)
	case map[string]interface{}:
		if _, hasProfiles := t["profiles"]; hasProfiles {
			walk(t)
		} else if _, hasName := t["name"]; hasName {
			walk(t)
		} else {
			// Name-keyed map: {"away": {...}, "night": {...}}.
			for name := range t {
				if name != "" && name != "active" {
					names[name] = true
				}
			}
			if a, ok := t["active"].(string); ok {
				active = a
			}
		}
	default:
		return nil, "", false
	}
	out := make([]string, 0, len(names))
	for name := range names {
		out = append(out, name)
	}
	sort.Strings(out)
	return out, active, true
}

// GetFrigateProfiles serves the profile card state.
func GetFrigateProfiles(ctx context.Context, input *struct{}) (*FrigateProfilesOutput, error) {
	resp := &FrigateProfilesOutput{}
	resp.Body.Enabled = config.ConfigData.Alerts.Profiles.ProfilesEnabled()
	resp.Body.FrigateMinorVersion = config.Internal.FrigateVersion
	resp.Body.Available = []string{}
	resp.Body.ClassificationStates = notifier.ClassificationStates()
	if resp.Body.ClassificationStates == nil {
		resp.Body.ClassificationStates = []notifier.ClassificationState{}
	}
	state := notifier.GetProfileState()
	resp.Body.Active = state.Active
	resp.Body.Known = state.Known
	if state.Known {
		at := state.UpdatedAt
		resp.Body.UpdatedAt = &at
	}
	switch {
	case !resp.Body.Enabled:
		resp.Body.Source = "disabled"
	case profileUnsupported():
		resp.Body.Source = "unsupported"
	default:
		available, apiActive, ok := fetchAvailableProfiles()
		if ok {
			resp.Body.Available = available
			resp.Body.Source = "api"
			if !resp.Body.Known && apiActive != "" {
				// MQTT state has not arrived yet; the list
				// payload's active value is better than a blank.
				resp.Body.Active = apiActive
				resp.Body.Known = true
			}
		} else {
			resp.Body.Source = "manual"
		}
	}
	return resp, nil
}

type FrigateProfileSetInput struct {
	Body struct {
		Name string `json:"name" required:"true" doc:"Profile name to activate, or \"none\" to deactivate"`
	}
}

type FrigateProfileSetOutput struct {
	Body struct {
		Status string `json:"status"`
		Name   string `json:"name"`
	}
}

// PostFrigateProfile publishes one profile switch.
func PostFrigateProfile(ctx context.Context, input *FrigateProfileSetInput) (*FrigateProfileSetOutput, error) {
	name := strings.TrimSpace(input.Body.Name)
	if !notifier.ValidProfileName(name) {
		return nil, huma.Error422UnprocessableEntity("invalid profile name")
	}
	if profileUnsupported() {
		return nil, huma.Error409Conflict("Frigate profiles require Frigate 0.18 or newer")
	}
	if err := events.PublishFrigateProfile(name); err != nil {
		switch {
		case errors.Is(err, events.ErrProfileInvalidName):
			return nil, huma.Error422UnprocessableEntity(err.Error())
		case errors.Is(err, events.ErrProfileDisabled):
			return nil, huma.Error409Conflict(err.Error())
		case errors.Is(err, events.ErrProfileMQTTDisabled), errors.Is(err, events.ErrProfileDisconnected):
			return nil, huma.Error503ServiceUnavailable(err.Error())
		default:
			return nil, huma.Error503ServiceUnavailable(err.Error())
		}
	}
	resp := &FrigateProfileSetOutput{}
	resp.Body.Status = "ok"
	resp.Body.Name = name
	return resp, nil
}
