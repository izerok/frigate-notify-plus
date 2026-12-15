package apiv1

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"os"
	"sync"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/util"
	"github.com/rs/zerolog/log"
)

// Update check (v0.3.0 WS-E): the console banner asks this endpoint;
// the server checks the public GitHub releases feed at most every 6
// hours and caches the answer. It never downloads or installs
// anything — the banner links to the release page and the operator
// upgrades the way they always have. Failures are silent: a dead
// network or a rate-limited feed just means no banner, with a shorter
// retry throttle so a broken route is not hammered. Disabling
// alerts.general.update_check_enabled stops all outbound calls.
//
// FN_RELEASES_URL overrides the feed URL; it exists for the
// webui-verify harness (mock release endpoint) and self-hosted
// mirrors, and is not a console setting.

const defaultReleasesURL = "https://api.github.com/repos/izerok/frigate-notify-plus/releases/latest"

const (
	updateCheckTTL      = 6 * time.Hour
	updateCheckRetryTTL = 30 * time.Minute
	updateCheckTimeout  = 10 * time.Second
)

type updateCheckState struct {
	latest     string
	releaseURL string
	checkedAt  time.Time
	nextCheck  time.Time
	lastErr    string
}

var (
	updateMu    sync.Mutex
	updateState updateCheckState
	// updateFetch is swapped in tests.
	updateFetch = fetchLatestRelease
	// updateNow is swapped in tests.
	updateNow = time.Now
)

func releasesURL() string {
	if u := os.Getenv("FN_RELEASES_URL"); u != "" {
		return u
	}
	return defaultReleasesURL
}

func fetchLatestRelease(ctx context.Context, url string) (tag, htmlURL string, err error) {
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, url, nil)
	if err != nil {
		return "", "", err
	}
	req.Header.Set("Accept", "application/vnd.github+json")
	req.Header.Set("User-Agent", "Frigate-Notify-Plus/"+config.Internal.AppVersion)
	client := &http.Client{Timeout: updateCheckTimeout}
	resp, err := client.Do(req)
	if err != nil {
		return "", "", err
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		return "", "", fmt.Errorf("releases feed: HTTP %d", resp.StatusCode)
	}
	var payload struct {
		TagName string `json:"tag_name"`
		HTMLURL string `json:"html_url"`
	}
	if err := json.NewDecoder(io.LimitReader(resp.Body, 1<<20)).Decode(&payload); err != nil {
		return "", "", err
	}
	if payload.TagName == "" {
		return "", "", fmt.Errorf("releases feed: no tag_name")
	}
	return payload.TagName, payload.HTMLURL, nil
}

// checkForUpdate returns the cached state, refreshing it when due.
// The mutex is held across the fetch: checks are rare (6h TTL) and
// this keeps concurrent console loads from stampeding the feed.
// forceMinInterval rate-limits the console's "check now" button so a
// held-down click cannot hammer the releases feed.
const forceMinInterval = 30 * time.Second

func checkForUpdate(ctx context.Context) updateCheckState {
	return checkForUpdateForce(ctx, false)
}

func checkForUpdateForce(ctx context.Context, force bool) updateCheckState {
	updateMu.Lock()
	defer updateMu.Unlock()
	now := updateNow()
	if force {
		if !updateState.checkedAt.IsZero() && now.Sub(updateState.checkedAt) < forceMinInterval {
			return updateState
		}
	} else if now.Before(updateState.nextCheck) {
		return updateState
	}
	tag, htmlURL, err := updateFetch(ctx, releasesURL())
	updateState.checkedAt = now
	if err != nil {
		// Silent failure: keep the last known answer, retry later.
		// lastErr lets the console distinguish "check failed" from
		// "already on the latest version".
		log.Debug().Err(err).Msg("Update check failed; will retry later")
		updateState.lastErr = err.Error()
		updateState.nextCheck = now.Add(updateCheckRetryTTL)
		return updateState
	}
	updateState.latest = tag
	updateState.releaseURL = htmlURL
	updateState.lastErr = ""
	updateState.nextCheck = now.Add(updateCheckTTL)
	return updateState
}

// ResetUpdateCheckForTest clears the cache.
func ResetUpdateCheckForTest() {
	updateMu.Lock()
	defer updateMu.Unlock()
	updateState = updateCheckState{}
}

type VersionCheckInput struct {
	Force bool `query:"force" doc:"Bypass the 6h cache and check now (rate-limited to once per 30s)"`
}

type VersionCheckOutput struct {
	Body struct {
		Current         string    `json:"current"`
		Enabled         bool      `json:"enabled"`
		Latest          string    `json:"latest,omitempty"`
		UpdateAvailable bool      `json:"update_available"`
		ReleaseURL      string    `json:"release_url,omitempty"`
		CheckedAt       time.Time `json:"checked_at,omitempty"`
		CheckError      string    `json:"check_error,omitempty"`
	}
}

// GetVersionCheck reports whether a newer release exists. With the
// check disabled it answers enabled:false and makes no outbound call.
func GetVersionCheck(ctx context.Context, input *VersionCheckInput) (*VersionCheckOutput, error) {
	resp := &VersionCheckOutput{}
	resp.Body.Current = config.Internal.AppVersion
	resp.Body.Enabled = config.ConfigData.Alerts.General.UpdateCheckOn()
	if !resp.Body.Enabled {
		return resp, nil
	}
	state := checkForUpdateForce(ctx, input != nil && input.Force)
	resp.Body.Latest = state.latest
	resp.Body.ReleaseURL = state.releaseURL
	resp.Body.CheckedAt = state.checkedAt
	resp.Body.CheckError = state.lastErr
	resp.Body.UpdateAvailable = state.latest != "" &&
		util.CompareVersions(state.latest, resp.Body.Current) > 0
	return resp, nil
}
