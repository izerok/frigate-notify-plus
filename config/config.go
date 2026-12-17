package config

import (
	"crypto/sha256"
	"encoding/hex"
	stdjson "encoding/json"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"strings"
	"time"

	envconfig "github.com/izerok/frigate-notify-plus/config/providers/env"
	secretsconfig "github.com/izerok/frigate-notify-plus/config/providers/secrets"
	"github.com/izerok/frigate-notify-plus/models"
	"github.com/izerok/frigate-notify-plus/util"
	"github.com/izerok/frigate-notify-plus/util/proxyx"
	"github.com/knadh/koanf/parsers/json"
	"github.com/knadh/koanf/parsers/yaml"
	"github.com/knadh/koanf/providers/file"
	"github.com/knadh/koanf/providers/structs"
	"github.com/knadh/koanf/v2"
	"github.com/rs/zerolog/log"
	yml "gopkg.in/yaml.v3"
)

type Config struct {
	App     models.App     `koanf:"app" yaml:"app" json:"app" required:"false"`
	Frigate models.Frigate `koanf:"frigate" yaml:"frigate" json:"frigate" required:"true"`
	Alerts  models.Alerts  `koanf:"alerts" yaml:"alerts" json:"alerts" required:"true"`
	Monitor models.Monitor `koanf:"monitor" yaml:"monitor" json:"monitor" required:"false"`
}

var ConfigData Config
var ConfigFile string

// DataDir is the persistent data directory (config.yml, logs/, mute.json).
// Empty means the legacy layout: ./config.yml and log/app.log next to the
// working directory. Set from the -d/--data-dir flag or FN_DATA_DIR.
var DataDir string
var k = koanf.New(".")

// ResolveDataDir returns the data directory: the -d/--data-dir flag wins,
// then the FN_DATA_DIR environment variable, otherwise "" (legacy layout).
func ResolveDataDir(flagVal string) string {
	if flagVal != "" {
		return flagVal
	}
	if v, ok := os.LookupEnv("FN_DATA_DIR"); ok && v != "" {
		return v
	}
	return ""
}

// Load opens & attempts to parse configuration file, returning any validation
// errors. Callers decide how to act on an invalid config: startup aborts, while
// a runtime reload keeps the previously-running config.
func Load() []string {
	// Set config file location, in order: -c flag (already in ConfigFile),
	// FN_CONFIGFILE, $DataDir/config.yml, legacy ./config.yml.
	if ConfigFile == "" {
		var ok bool
		ConfigFile, ok = os.LookupEnv("FN_CONFIGFILE")
		if !ok {
			if DataDir != "" {
				ConfigFile = filepath.Join(DataDir, "config.yml")
			} else {
				ConfigFile = "./config.yml"
			}
		}
	}

	// Set config defaults
	k.Load(structs.Provider(DefaultConfig, "koanf"), nil)

	// Attempt to load config from file
	log.Debug().Msgf("Loading config from file: %v", ConfigFile)
	if err := k.Load(file.Provider(ConfigFile), yaml.Parser()); err != nil {
		log.Warn().Err(err).Msg("Unable to load config from file")
	}

	// Attempt to load config from env var
	log.Debug().Msg("Checking for environment variables")
	if err := k.Load(envconfig.ProviderWithValue("FN_", "__", processENV), json.Parser()); err != nil {
		log.Debug().
			Err(err).
			Msg("Unable to load environment variables")
	}

	// Attempt to load config from docker secrets
	log.Debug().Msg("Checking for docker secrets")
	if err := k.Load(secretsconfig.ProviderWithValue("FN_", "__", processENV), json.Parser()); err != nil {
		log.Debug().
			Err(err).
			Msg("Unable to load docker secrets")
	}

	k.Unmarshal("", &ConfigData)

	log.Info().Msg("Config loaded")

	// Never log the config itself, even at trace: it carries every
	// channel credential in plaintext, and trace logs are exactly
	// what gets shared for support. The diagnostic bundle redacts,
	// but the raw log file must not need it to.

	// Send config file to validation before completing
	validationErrors := ConfigData.Validate()

	log.Trace().Msg("Config file loaded & validation completed")

	if len(validationErrors) > 0 {
		fmt.Println()
		log.Error().Msg("Config validation failed:")
		for _, msg := range validationErrors {
			log.Error().Msgf(" - %v", msg)
		}
		fmt.Println()
	} else {
		log.Info().Msg("Config file validated!")
		ApplyProxyRuntime()
		ApplyDeliveryRetryRuntime()
	}

	return validationErrors
}

// ApplyProxyRuntime publishes the proxy settings of ConfigData — the config
// the app is actually running — to the proxyx package, which notification
// senders consult on every delivery. It is deliberately called when a config
// is accepted (startup load, successful reload), never from Validate: that
// also runs on candidate configs that may still be rejected, and a rejected
// save must not change how the running app delivers notifications.
func ApplyProxyRuntime() {
	proxyx.Configure(ConfigData.Alerts.General.Proxy.URL, ConfigData.Alerts.General.Proxy.NoProxy, ConfigData.Frigate.Server)
}

// ApplyDeliveryRetryRuntime publishes the delivery-retry toggle to
// the HTTP layer (in-request 429/503/504 retry). Same contract as
// ApplyProxyRuntime: called when a config is accepted, never from
// Validate, so a rejected save cannot change delivery behaviour.
func ApplyDeliveryRetryRuntime() {
	util.StatusRetryEnabled = ConfigData.Alerts.General.DeliveryRetry.DeliveryRetryOn()
}

// VersionOf returns an opaque version token for a config value: the
// SHA-256 of its canonical JSON. It is a runtime token only — nothing
// is stored in the config file (zero migration) — and it lets a save
// prove which config it was edited from, so a stale editor gets a 409
// instead of silently overwriting a newer save.
func VersionOf(cfg Config) string {
	data, err := stdjson.Marshal(cfg)
	if err != nil {
		return ""
	}
	sum := sha256.Sum256(data)
	return hex.EncodeToString(sum[:])
}

// CurrentVersion is the version token of the running config.
func CurrentVersion() string { return VersionOf(ConfigData) }

// Save writes the running config to ConfigFile. A write failure is
// returned to the caller: a save that did not reach disk must never be
// reported as saved (the old code only logged it, and the UI toasted
// success while a restart would lose the change).
func Save(skipBackup bool) error {
	return SaveConfig(ConfigData, skipBackup)
}

// SaveConfig writes cfg to ConfigFile, optionally keeping a timestamped
// backup of the previous file first. It does not touch ConfigData, so
// callers can persist a candidate config before making it live and
// keep the old config running when the write fails.
func SaveConfig(cfg Config, skipBackup bool) error {
	log.Debug().Msg("Writing new config file")

	data, err := yml.Marshal(&cfg)
	if err != nil {
		log.Error().Err(err).Msg("Unable to save config")
		return fmt.Errorf("unable to save config: %w", err)
	}

	// Store backup of original config, if requested. A missing original
	// (first save) is fine; any other backup failure aborts the save
	// rather than overwriting the only copy unprotected.
	if !skipBackup {
		original, err := os.Open(ConfigFile)
		switch {
		case err == nil:
			newFile := fmt.Sprintf("%s-%s.bak", ConfigFile, time.Now().Format("20060102150405"))
			// 0600: the backup carries the same channel secrets as
			// config.yml (state backup zips and auth.json are 0600 too).
			backupFile, cerr := os.OpenFile(newFile, os.O_CREATE|os.O_WRONLY|os.O_TRUNC, 0600)
			if cerr != nil {
				original.Close()
				log.Error().Err(cerr).Msg("Unable to create config backup")
				return fmt.Errorf("unable to create config backup: %w", cerr)
			}
			_, copyErr := io.Copy(backupFile, original)
			closeErr := backupFile.Close()
			original.Close()
			if copyErr != nil {
				return fmt.Errorf("unable to create config backup: %w", copyErr)
			}
			if closeErr != nil {
				return fmt.Errorf("unable to create config backup: %w", closeErr)
			}
			log.Info().Msgf("Created config file backup: %v", newFile)
		case os.IsNotExist(err):
			// First save: nothing to back up yet.
		default:
			log.Error().Err(err).Msg("Unable to create config backup")
			return fmt.Errorf("unable to create config backup: %w", err)
		}
	}

	// 0600: config.yml carries channel secrets. WriteFile's perm only
	// applies on creation, so chmod too — an existing 0644 file (the
	// old default) is tightened on its next console save.
	if err := os.WriteFile(ConfigFile, data, 0600); err != nil {
		log.Error().Err(err).Msg("Unable to save config")
		return fmt.Errorf("unable to save config: %w", err)
	}
	if err := os.Chmod(ConfigFile, 0600); err != nil {
		log.Warn().Err(err).Msg("Unable to tighten config file permissions to 0600")
	}

	log.Info().Msg("Config file saved")
	return nil
}

func processENV(s, v string) (string, interface{}) {
	key := strings.ToLower(strings.TrimPrefix(s, "FN_"))

	// Split multiple values separated by semicolon into slice
	// for example FN_FRIGATE__CAMERAS__EXCLUDE="camera1;camera2"
	if strings.Contains(v, ";") {
		if strings.Contains(strings.ToLower(key), "headers") {
			var headers []map[string]string
			for _, header := range strings.Split(v, ";") {
				split := strings.Split(header, ":")
				if len(split) != 2 {
					continue
				}
				newHeader := map[string]string{strings.TrimSpace(split[0]): strings.TrimSpace(split[1])}
				headers = append(headers, newHeader)
			}
			return key, headers
		}
		return key, strings.Split(v, ";")
	}

	// Ensure that single header items also get mapped correctly
	if strings.Contains(strings.ToLower(key), "headers") {
		var headers []map[string]string
		split := strings.Split(v, ":")
		newHeader := map[string]string{strings.TrimSpace(split[0]): strings.TrimSpace(split[1])}
		headers = append(headers, newHeader)
		return key, headers
	}

	return key, v
}
