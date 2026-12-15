package apiv1

import (
	"context"
	"errors"
	"fmt"
	"sync"

	"github.com/danielgtaylor/huma/v2"
	"github.com/izerok/frigate-notify-plus/backup"
	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/events"
	"github.com/izerok/frigate-notify-plus/models"
	"github.com/izerok/frigate-notify-plus/notifier"
	"github.com/rs/zerolog/log"
)

type ConfigOutput struct {
	Body struct {
		Config   config.Config `json:"config"`
		Defaults config.Config `json:"defaults"`
		// Version is the opaque token of the returned config; a save
		// sends it back as base_version to prove what it edited from.
		Version string `json:"version"`
	}
}

type PutConfigInput struct {
	Body struct {
		Config       config.Config `json:"config"`
		SkipSave     bool          `json:"skipsave,omitempty" doc:"Skip writing new config to file" default:"false"`
		SkipBackup   bool          `json:"skipbackup,omitempty" doc:"Skip creating config file backup" default:"false"`
		SkipValidate bool          `json:"skipvalidate,omitempty" doc:"Skip config validation checking"`
		SkipReload   bool          `json:"skipreload,omitempty" doc:"Skip config reload after updating settings" hidden:"true"`
		// BaseVersion is the version token (from GET /config) of the
		// config this edit started from. When set and no longer current,
		// the save is refused with 409 instead of silently overwriting
		// the newer save. Absent = legacy client, no check. Force is the
		// explicit "overwrite anyway" after that 409.
		BaseVersion string `json:"base_version,omitempty" doc:"Version token of the config this edit is based on"`
		Force       bool   `json:"force,omitempty" doc:"Save even if base_version is stale"`
	}
}

type PutConfigOutput struct {
	Body struct {
		Status string   `json:"status"`
		Errors []string `json:"errors,omitempty"`
		// Version is the token of the config now in effect, so the
		// client can chain its next save without a re-read.
		Version string `json:"version,omitempty"`
	}
}

// errConfigConflict marks a save based on a stale config version.
var errConfigConflict = errors.New("config was changed by another session since it was loaded")

// GetConfig returns the current running configuration plus the factory
// defaults (config.DefaultConfig), so the Web UI can show "recommended"
// hints next to each setting.
func GetConfig(ctx context.Context, input *struct{}) (*ConfigOutput, error) {
	log.Trace().
		Str("uri", V1_PREFIX+"/config").
		Str("method", "GET").
		Msg("Received API request")

	resp := &ConfigOutput{}
	resp.Body.Config = config.ConfigData
	resp.Body.Defaults = config.DefaultConfig
	resp.Body.Version = config.CurrentVersion()

	log.Trace().
		Str("uri", V1_PREFIX+"/config").
		Interface("response_json", resp.Body).
		Msg("Sent API response")

	return resp, nil
}

// PutConfig replaces the current running configuration
func PutConfig(ctx context.Context, input *PutConfigInput) (*PutConfigOutput, error) {
	log.Trace().
		Str("uri", V1_PREFIX+"/config").
		Str("method", "PUT").
		Msg("Received API request")

	resp := &PutConfigOutput{}

	newConfig := input.Body.Config

	// Fast conflict check before validation: editing a stale copy is
	// the headline problem, field errors on it would mislead. The
	// authoritative check runs again under the reload lock.
	if input.Body.BaseVersion != "" && !input.Body.Force &&
		input.Body.BaseVersion != config.CurrentVersion() {
		resp.Body.Status = "conflict"
		resp.Body.Version = config.CurrentVersion()
		return resp, huma.NewError(409, errConfigConflict.Error())
	}

	var validationErrors []string
	if !input.Body.SkipValidate {
		log.Trace().Msg("Skipping config validation checks")
		validationErrors = newConfig.Validate()
		// send_after_genai cannot be newly enabled while GenAI is off;
		// profiles that already carry the flag keep it (inert).
		validationErrors = append(validationErrors,
			config.ValidateGenAIWaitEnable(&config.ConfigData, &newConfig)...)
	}

	if len(validationErrors) == 0 {
		// Synchronous reload: the response must mean the config is on
		// disk and live. The old fire-and-forget goroutine reported
		// success before (and regardless of) the write, and the UI's
		// immediate re-read raced it and could show the old config.
		if !input.Body.SkipReload {
			err := reloadCfgChecked(newConfig, input.Body.SkipSave, input.Body.SkipBackup,
				input.Body.BaseVersion, input.Body.Force)
			if errors.Is(err, errConfigConflict) {
				resp.Body.Status = "conflict"
				resp.Body.Version = config.CurrentVersion()
				return resp, huma.NewError(409, errConfigConflict.Error())
			}
			if err != nil {
				resp.Body.Status = "save failed"
				resp.Body.Errors = []string{err.Error()}
				resp.Body.Version = config.CurrentVersion()
				return resp, huma.NewError(500, "config save failed: "+err.Error())
			}
			resp.Body.Version = config.VersionOf(newConfig)
		} else {
			resp.Body.Version = config.CurrentVersion()
		}
		resp.Body.Status = "ok"

		log.Trace().
			Str("uri", V1_PREFIX+"/config").
			Interface("response_json", resp.Body).
			Msg("Sent API response")
		return resp, nil
	} else {
		resp.Body.Status = "validation error"
		resp.Body.Errors = validationErrors

		log.Trace().
			Str("uri", V1_PREFIX+"/config").
			Interface("response_json", resp.Body).
			Msg("Sent API response")

		// Return the individual errors in the 422 body (huma serializes
		// them as errors[].message) so the Web UI can highlight the exact
		// field each error names, instead of showing one generic message.
		errs := make([]error, len(validationErrors))
		for i, msg := range validationErrors {
			errs[i] = errors.New(msg)
		}
		return resp, huma.NewError(422, "config validation failed", errs...)
	}
}

// reloadMu serializes config reloads so the version check, the disk
// write and the live swap are one atomic step: two concurrent saves
// cannot both pass the check and interleave.
var reloadMu sync.Mutex

func reloadCfg(newconfig config.Config, skipSave bool, skipBackup bool) error {
	return reloadCfgChecked(newconfig, skipSave, skipBackup, "", true)
}

// reloadCfgChecked persists (unless skipSave) and then applies a new
// config. The disk write happens BEFORE anything live changes: when it
// fails, the old config keeps running untouched and the error returns
// to the caller, so "saved" in the UI always means saved. A non-empty
// baseVersion that is no longer current (and not forced) is refused
// with errConfigConflict before anything is written.
func reloadCfgChecked(newconfig config.Config, skipSave bool, skipBackup bool, baseVersion string, force bool) error {
	reloadMu.Lock()
	defer reloadMu.Unlock()
	if baseVersion != "" && !force && baseVersion != config.CurrentVersion() {
		return errConfigConflict
	}
	log.Info().Msg("Reloading app config...")
	log.Trace().
		Bool("skipSave", skipSave).
		Bool("skipBackup", skipBackup).
		Msg("Config reload via API")
	if !skipSave {
		if err := config.SaveConfig(newconfig, skipBackup); err != nil {
			log.Error().Err(err).Msg("Config save failed; keeping the previous config")
			return fmt.Errorf("config save failed: %w", err)
		}
	}
	if config.ConfigData.Frigate.MQTT.Enabled {
		events.DisconnectMQTT()
	}

	config.ConfigData = newconfig
	// History retention follows the live config (trim applies immediately).
	notifier.SetHistoryRetention(models.DerefInt(newconfig.Alerts.General.LedgerRetention, notifier.DefaultHistoryRetention))
	// Publish the proxy settings of the config now in use. This is the
	// point where a config becomes live, so a save that failed validation
	// never reaches here and leaves the previous proxy untouched.
	config.ApplyProxyRuntime()
	// The HomeKit bridge follows alerts.controls.homekit_enabled: a config
	// PUT starts or stops it without a restart. The MQTT transport needs
	// no hook here: reloadCfg disconnects and reconnects the shared MQTT
	// client below, and the new Will/subscriptions apply on reconnect.
	if HomeKitService != nil {
		HomeKitService.SetEnabled(config.ConfigData.Alerts.Controls.HomeKitEnabled())
	}
	// Telegram button pollers follow the live config (profile/token/chat/
	// proxy changes stop the old poller before starting the new one).
	notifier.ReconcileTelegramPollers()
	if !skipSave {
		// Snapshot the full state (config + switches + mutes + stats
		// + templates) after every config save; retention is capped
		// in the backup package.
		backup.Auto("config-save")
	}

	if config.ConfigData.Frigate.MQTT.Enabled {
		events.SubscribeMQTT()
	}
	log.Info().Msg("Config reload completed")
	return nil
}
