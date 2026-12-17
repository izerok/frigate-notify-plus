package config

import (
	"fmt"
	"html/template"
	"net"
	"net/url"
	"os/exec"
	"slices"
	"strconv"
	"strings"
	"time"

	"github.com/izerok/frigate-notify-plus/models"
	"github.com/izerok/frigate-notify-plus/util"
	"github.com/izerok/frigate-notify-plus/util/proxyx"
	"github.com/rs/zerolog/log"
)

// Validate checks the config and probes Frigate connectivity. It has
// runtime side effects by design (status slices, util globals): it is
// the load/reload path for the config that is about to go live.
func (c *Config) Validate() []string {
	return c.validate(false)
}

// ValidateOffline is Validate without the Frigate connectivity probe
// and without touching runtime state (Internal status, util globals).
// It answers "is this config structurally sound" for a config that is
// not going live — backup restore rehearsal (v0.3.0 WS-D) runs it on
// the archived config while the current one keeps serving. Checks
// that need a live Frigate (reachability, server version) are skipped,
// so an offline pass does not promise the restored config can reach
// its Frigate.
func (c *Config) ValidateOffline() []string {
	return c.validate(true)
}

func (c *Config) validate(offline bool) []string {
	var validationErrors []string
	log.Debug().Msg("Starting config validation...")

	// Fill in pointer defaults left nil by an old config file (or a YAML
	// PUT that omits the key) so every later check, GET response and saved
	// file sees an explicit value. Huma fills these on a JSON PUT; this
	// covers the load paths that do not go through huma.
	c.normalizePointerDefaults()
	c.normalizeMQTTServer()

	// Check Frigate Connectivity
	if results := c.validateFrigateServer(offline); len(results) > 0 {
		validationErrors = append(validationErrors, results...)
	}

	// Validate App Mode
	if results := c.validateAppMode(offline); len(results) > 0 {
		validationErrors = append(validationErrors, results...)
	}

	// Validate API settings
	if c.App.API.Enabled {
		if results := c.validateAPI(); len(results) > 0 {
			validationErrors = append(validationErrors, results...)
		}
	}

	// Validate Internal settings
	c.validateInternal(offline)

	// Validate Frigate polling method
	if results := c.validateFrigatePolling(); len(results) > 0 {
		validationErrors = append(validationErrors, results...)
	}

	// Validate MQTT settings
	if c.Frigate.MQTT.Enabled {
		if results := c.validateMQTT(); len(results) > 0 {
			validationErrors = append(validationErrors, results...)
		}
	}

	// Validate control-switch transport settings
	if results := c.validateControls(); len(results) > 0 {
		validationErrors = append(validationErrors, results...)
	}

	// Check / Log info on Camera exclusions
	c.validateCameraExclusions()

	// Validate Quiet Hours Config
	if results := c.validateQuietHours(); len(results) > 0 {
		validationErrors = append(validationErrors, results...)
	}

	// Validate alert general section settings
	if results := c.validateAlertGeneral(); len(results) > 0 {
		validationErrors = append(validationErrors, results...)
	}

	// Validate notification action buttons + callback address
	if results := c.validateActions(); len(results) > 0 {
		validationErrors = append(validationErrors, results...)
	}

	// Validate feedback-loop settings
	if results := c.validateFeedback(); len(results) > 0 {
		validationErrors = append(validationErrors, results...)
	}

	// Validate signal rules (classification/audio)
	if results := c.validateSignals(); len(results) > 0 {
		validationErrors = append(validationErrors, results...)
	}

	// Validate per-profile standby (fallback) targets
	if results := c.validateFallbacks(); len(results) > 0 {
		validationErrors = append(validationErrors, results...)
	}

	// Validate routing rules & threat-priority mapping
	if results := c.validateRouting(); len(results) > 0 {
		validationErrors = append(validationErrors, results...)
	}

	// Validate per-profile minimum detection scores
	if results := c.validateMinScores(); len(results) > 0 {
		validationErrors = append(validationErrors, results...)
	}

	// Validate GenAI wait (send_after_genai hold bound)
	if results := c.validateGenAIWait(); len(results) > 0 {
		validationErrors = append(validationErrors, results...)
	}

	// Validate scheduled GenAI summaries
	if results := c.validateGenAISchedules(); len(results) > 0 {
		validationErrors = append(validationErrors, results...)
	}

	// Validate history retention + statistics digest
	if results := c.validateHistoryStats(); len(results) > 0 {
		validationErrors = append(validationErrors, results...)
	}

	// Validate outbound proxy settings (also publishes them for senders)
	if results := c.validateProxy(); len(results) > 0 {
		validationErrors = append(validationErrors, results...)
	}

	// Validate Zone Filters
	if results := c.validateZoneFilters(); len(results) > 0 {
		validationErrors = append(validationErrors, results...)
	}

	// Validate Label Filters
	if results := c.validateLabelFiltering(); len(results) > 0 {
		validationErrors = append(validationErrors, results...)
	}

	// Validate Apprise API
	if !offline {
		Internal.Status.Notifications.AppriseAPI = make([]models.NotifierStatus, len(c.Alerts.AppriseAPI))
	}
	for id, profile := range c.Alerts.AppriseAPI {
		if !offline {
			Internal.Status.Notifications.AppriseAPI[id].InitNotifStatus(id, profile.Enabled)
		}
		if profile.Enabled {
			if results := c.validateAppriseAPI(id); len(results) > 0 {
				validationErrors = append(validationErrors, results...)
			}
		}
	}

	// Validate Bark
	if !offline {
		Internal.Status.Notifications.Bark = make([]models.NotifierStatus, len(c.Alerts.Bark))
	}
	for id, profile := range c.Alerts.Bark {
		if !offline {
			Internal.Status.Notifications.Bark[id].InitNotifStatus(id, profile.Enabled)
		}
		if profile.Enabled {
			if results := c.validateBark(id); len(results) > 0 {
				validationErrors = append(validationErrors, results...)
			}
		}
	}

	// Validate Discord
	if !offline {
		Internal.Status.Notifications.Discord = make([]models.NotifierStatus, len(c.Alerts.Discord))
	}
	for id, profile := range c.Alerts.Discord {
		if !offline {
			Internal.Status.Notifications.Discord[id].InitNotifStatus(id, profile.Enabled)
		}
		if profile.Enabled {
			if results := c.validateDiscord(id); len(results) > 0 {
				validationErrors = append(validationErrors, results...)
			}
		}
	}

	// Validate Gotify
	if !offline {
		Internal.Status.Notifications.Gotify = make([]models.NotifierStatus, len(c.Alerts.Gotify))
	}
	for id, profile := range c.Alerts.Gotify {
		if !offline {
			Internal.Status.Notifications.Gotify[id].InitNotifStatus(id, profile.Enabled)
		}
		if profile.Enabled {
			if results := c.validateGotify(id); len(results) > 0 {
				validationErrors = append(validationErrors, results...)
			}
		}
	}

	// Validate Matrix
	if !offline {
		Internal.Status.Notifications.Matrix = make([]models.NotifierStatus, len(c.Alerts.Matrix))
	}
	for id, profile := range c.Alerts.Matrix {
		if !offline {
			Internal.Status.Notifications.Matrix[id].InitNotifStatus(id, profile.Enabled)
		}
		if profile.Enabled {
			if results := c.validateMatrix(id); len(results) > 0 {
				validationErrors = append(validationErrors, results...)
			}
		}
	}

	// Validate Mattermost
	if !offline {
		Internal.Status.Notifications.Mattermost = make([]models.NotifierStatus, len(c.Alerts.Mattermost))
	}
	for id, profile := range c.Alerts.Mattermost {
		if !offline {
			Internal.Status.Notifications.Mattermost[id].InitNotifStatus(id, profile.Enabled)
		}
		if profile.Enabled {
			if results := c.validateMattermost(id); len(results) > 0 {
				validationErrors = append(validationErrors, results...)
			}
		}
	}

	// Validate Ntfy
	if !offline {
		Internal.Status.Notifications.Ntfy = make([]models.NotifierStatus, len(c.Alerts.Ntfy))
	}
	for id, profile := range c.Alerts.Ntfy {
		if !offline {
			Internal.Status.Notifications.Ntfy[id].InitNotifStatus(id, profile.Enabled)
		}
		if profile.Enabled {
			if results := c.validateNtfy(id); len(results) > 0 {
				validationErrors = append(validationErrors, results...)
			}
		}
	}

	// Validate Pushover
	if !offline {
		Internal.Status.Notifications.Pushover = make([]models.NotifierStatus, len(c.Alerts.Pushover))
	}
	for id, profile := range c.Alerts.Pushover {
		if !offline {
			Internal.Status.Notifications.Pushover[id].InitNotifStatus(id, profile.Enabled)
		}
		if profile.Enabled {
			if results := c.validatePushover(id); len(results) > 0 {
				validationErrors = append(validationErrors, results...)
			}
		}
	}

	// Validate Signal
	if !offline {
		Internal.Status.Notifications.Signal = make([]models.NotifierStatus, len(c.Alerts.Signal))
	}
	for id, profile := range c.Alerts.Signal {
		if !offline {
			Internal.Status.Notifications.Signal[id].InitNotifStatus(id, profile.Enabled)
		}
		if profile.Enabled {
			if results := c.validateSignal(id); len(results) > 0 {
				validationErrors = append(validationErrors, results...)
			}
		}
	}

	// Validate SMTP
	if !offline {
		Internal.Status.Notifications.SMTP = make([]models.NotifierStatus, len(c.Alerts.SMTP))
	}
	for id, profile := range c.Alerts.SMTP {
		if !offline {
			Internal.Status.Notifications.SMTP[id].InitNotifStatus(id, profile.Enabled)
		}
		if profile.Enabled {
			if results := c.validateSMTP(id); len(results) > 0 {
				validationErrors = append(validationErrors, results...)
			}
		}
	}

	// Validate Telegram
	if !offline {
		Internal.Status.Notifications.Telegram = make([]models.NotifierStatus, len(c.Alerts.Telegram))
	}
	for id, profile := range c.Alerts.Telegram {
		if !offline {
			Internal.Status.Notifications.Telegram[id].InitNotifStatus(id, profile.Enabled)
		}
		if profile.Enabled {
			if results := c.validateTelegram(id); len(results) > 0 {
				validationErrors = append(validationErrors, results...)
			}
		}
	}

	// Validate Webhook
	if !offline {
		Internal.Status.Notifications.Webhook = make([]models.NotifierStatus, len(c.Alerts.Webhook))
	}
	for id, profile := range c.Alerts.Webhook {
		if !offline {
			Internal.Status.Notifications.Webhook[id].InitNotifStatus(id, profile.Enabled)
		}
		if profile.Enabled {
			if results := c.validateWebhook(id); len(results) > 0 {
				validationErrors = append(validationErrors, results...)
			}
		}
	}

	// Validate that at least one alert profile is enabled
	if result := c.validateAlertingEnabled(); result != "" {
		validationErrors = append(validationErrors, result)
	}

	// Validate app health check / monitoring config
	if c.Monitor.Enabled {
		if results := c.validateAppMonitoring(); len(results) > 0 {
			validationErrors = append(validationErrors, results...)
		}
	}
	return validationErrors
}

func (c *Config) validateAppMode(offline bool) []string {
	var appErrors []string
	if c.App.Mode == "" {
		c.App.Mode = "reviews"
	}
	if strings.ToLower(c.App.Mode) != "events" && strings.ToLower(c.App.Mode) != "reviews" {
		appErrors = append(appErrors, "MQTT mode must be 'events' or 'reviews'")
	}
	if !offline && Internal.FrigateVersion < 14 && strings.ToLower(c.App.Mode) == "reviews" {
		appErrors = append(appErrors, "Frigate must be version 0.14 or higher to use 'reviews' mode. Please use 'events' mode or update Frigate.")
	}
	log.Debug().Msgf("App mode: %v", c.App.Mode)
	return appErrors
}

func (c *Config) validateAPI() []string {
	var apiErrors []string
	if c.App.API.Port == 0 {
		c.App.API.Port = 8000
	}
	if c.App.API.Port <= 0 || c.App.API.Port > 65535 {
		apiErrors = append(apiErrors, "Invalid API port")
	}

	return apiErrors
}

func (c *Config) validateInternal(offline bool) {
	// Set defaults
	if c.App.Internal.HTTP.Timeout == 0 {
		c.App.Internal.HTTP.Timeout = 10
	}
	if c.App.Internal.HTTP.Attempts == 0 {
		c.App.Internal.HTTP.Attempts = 6
	}
	if !offline {
		util.HTTPMaxAttempts = c.App.Internal.HTTP.Attempts
		util.HTTPTimeout = c.App.Internal.HTTP.Timeout
	}
}

func (c *Config) validateFrigatePolling() []string {
	var pollingErrors []string
	webapi := c.Frigate.WebAPI.Enabled
	mqtt := c.Frigate.MQTT.Enabled

	if c.Frigate.WebAPI.Interval == 0 {
		c.Frigate.WebAPI.Interval = 30
	}

	// Check that only one polling method is configured
	if (webapi && mqtt) || (!webapi && !mqtt) {
		pollingErrors = append(pollingErrors, "Please configure only one polling method: Frigate Web API or MQTT")
	}
	if webapi {
		log.Debug().Msgf("Event polling method: Web API")
	}
	if mqtt {
		log.Debug().Msgf("Event polling method: MQTT")
	}

	// Warn on test mode being enabled
	if c.Frigate.WebAPI.Enabled && c.Frigate.WebAPI.TestMode {
		log.Warn().Msg("~~~~~~~~~~~~~~~~~~~")
		log.Warn().Msg("WARNING: Test Mode is enabled.")
		log.Warn().Msg("This is intended for development only & will only query Frigate for the last event.")
		log.Warn().Msg("Do not enable this in production! App will not accurately check for events.")
		log.Warn().Msg("~~~~~~~~~~~~~~~~~~~")
	}

	return pollingErrors
}

func (c *Config) validateFrigateServer(offline bool) []string {
	var err error
	var connectivityErrors []string

	url := c.Frigate.Server
	max_attempts := c.Frigate.StartupCheck.Attempts
	interval := c.Frigate.StartupCheck.Interval

	if max_attempts < 1 {
		max_attempts = 5
	}
	if interval == 0 {
		interval = 30
	}

	if c.Frigate.Server == "" {
		connectivityErrors = append(connectivityErrors, "No Frigate server specified!")
		return connectivityErrors
	}

	// Check if Frigate server URL contains protocol, assume HTTP if not specified
	if !strings.Contains(url, "http://") && !strings.Contains(url, "https://") {
		log.Warn().Msgf("No protocol specified on Frigate server URL, so we'll try http://%s. If this is incorrect, please adjust the config file.", c.Frigate.Server)
		c.Frigate.Server = fmt.Sprintf("http://%s", url)
		url = c.Frigate.Server
	}

	// Check Public / External URL if set
	if c.Frigate.PublicURL != "" {
		if !strings.Contains(c.Frigate.PublicURL, "http://") && !strings.Contains(c.Frigate.PublicURL, "https://") {
			connectivityErrors = append(connectivityErrors, "Public URL must include http:// or https://")
		}
	} else {
		// If Public URL not explicitly set, use local Frigate URL
		c.Frigate.PublicURL = c.Frigate.Server
	}
	if !offline {
		// Save Frigate server for auth checks
		util.FrigateServer = c.Frigate.Server
		util.FrigateInsecure = c.Frigate.Insecure

		// Set HTTP User Agent
		util.AppUserAgent = "Frigate-Notify-Plus/" + Internal.AppVersion
	}

	// Check username & password set
	if c.Frigate.Username != "" && c.Frigate.Password == "" {
		connectivityErrors = append(connectivityErrors, "Frigate username & password must be specified")
		return connectivityErrors
	}
	if c.Frigate.Username != "" && c.Frigate.Password != "" {
		log.Debug().Msg("Frigate authentication: enabled")
		if !offline {
			util.AuthEnabled = true
			util.FrigateUser = c.Frigate.Username
			util.FrigatePass = c.Frigate.Password
		}
	}

	// Check HTTP header template syntax
	if msg := validateTemplate("Frigate HTTP Headers", c.Alerts.General.Title); msg != "" {
		connectivityErrors = append(connectivityErrors, msg)
	}

	if offline {
		// Static checks only: no probe, no status writes.
		return connectivityErrors
	}

	// Test connectivity to Frigate
	log.Debug().Msg("Checking connection to Frigate server...")
	// attempts is the number of probes (minimum 1): probe exactly that
	// many times. The old `< max_attempts` loop probed max-1 times and,
	// at attempts=1, never probed at all yet reported "max attempts
	// reached", so a config with startup_check.attempts: 1 could never
	// start even with Frigate reachable.
	connected := false
	var version int
	for current_attempt := 1; current_attempt <= max_attempts; current_attempt++ {
		version, err = util.GetFrigateVersion(c.Frigate.Headers)
		if err == nil {
			Internal.FrigateVersion = version
			connected = true
			break
		}
		Internal.Status.Frigate.API = "unreachable"
		log.Warn().
			Err(err).
			Int("attempt", current_attempt).
			Int("max_tries", max_attempts).
			Int("interval", interval).
			Msgf("Cannot reach Frigate server at %v", url)
		if current_attempt < max_attempts {
			time.Sleep(time.Duration(interval) * time.Second)
		}
	}
	if !connected {
		Internal.Status.Frigate.API = "unreachable"
		log.Error().
			Err(err).
			Msgf("Max attempts reached - Cannot reach Frigate server at %v", url)
		connectivityErrors = append(connectivityErrors, "Max attempts reached - Cannot reach Frigate server at "+url)
		return connectivityErrors
	}

	log.Info().Msgf("Successfully connected to %v", url)
	Internal.Status.Frigate.API = "ok"
	log.Debug().Msgf("Frigate server version: %v", Internal.FrigateVersion)
	return connectivityErrors
}

// validateControls checks the control-switch transport settings. An empty
// topic prefix is filled with the default (like validateMQTT does for the
// Frigate prefix); wildcards, spaces and leading/trailing slashes are
// rejected because the prefix is interpolated into every switch topic.
func (c *Config) validateControls() []string {
	var configErrors []string
	if c.Alerts.Controls.TopicPrefix == "" {
		c.Alerts.Controls.TopicPrefix = "frigate-notify-plus"
	}
	p := c.Alerts.Controls.TopicPrefix
	if strings.ContainsAny(p, "+# ") || strings.HasPrefix(p, "/") || strings.HasSuffix(p, "/") {
		configErrors = append(configErrors, "alerts.controls.topic_prefix must be a plain MQTT topic prefix (no +/# wildcards, spaces, or leading/trailing /)")
	}
	return configErrors
}

// normalizeMQTTServer repairs a stored frigate.mqtt.server that still
// carries its port ("192.0.2.10:1883"). The setup wizard used to save
// the prefilled host:port address verbatim while port stayed a
// separate field, so the dial address became tcp://host:1883:1883 and
// MQTT could never connect. Splitting the embedded port into the port
// field is a correction of a value the user already meant, not a
// migration: plain hosts, an explicit port field and every other
// config shape are untouched, and re-running it is a no-op. The
// embedded port wins over the port field because it is the one the
// user saw in the address they typed. A scheme or trailing path
// ("tcp://host:1883/") is stripped the same way, and a bare IPv6
// literal gains brackets so the tcp://host:port dial stays valid.
func (c *Config) normalizeMQTTServer() {
	s := strings.TrimSpace(c.Frigate.MQTT.Server)
	if s == "" {
		return
	}
	if i := strings.Index(s, "://"); i >= 0 {
		s = s[i+3:]
	}
	if i := strings.Index(s, "/"); i >= 0 {
		s = s[:i]
	}
	s = strings.TrimSpace(s)
	if host, portStr, err := net.SplitHostPort(s); err == nil {
		if port, perr := strconv.Atoi(portStr); perr == nil && port >= 1 && port <= 65535 && host != "" {
			if strings.Contains(host, ":") {
				host = "[" + host + "]"
			}
			if c.Frigate.MQTT.Port != 0 && c.Frigate.MQTT.Port != port {
				log.Warn().Msgf("MQTT server %q already carries port %d; using it instead of the configured port %d", c.Frigate.MQTT.Server, port, c.Frigate.MQTT.Port)
			}
			c.Frigate.MQTT.Server = host
			c.Frigate.MQTT.Port = port
			return
		}
	}
	// Bare IPv6 literal without brackets or port: bracket it so the
	// dial URL parses. Anything else is left exactly as stored;
	// validateMQTT reports a still-embedded invalid port.
	if strings.Count(s, ":") > 1 && !strings.HasPrefix(s, "[") {
		s = "[" + s + "]"
	}
	c.Frigate.MQTT.Server = s
}

func (c *Config) validateMQTT() []string {
	var configErrors []string
	// Check MQTT Config
	log.Debug().Msg("MQTT Enabled.")
	if c.Frigate.MQTT.ClientID == "" {
		c.Frigate.MQTT.ClientID = "frigate-notify-plus"
	}
	if c.Frigate.MQTT.Server == "" {
		configErrors = append(configErrors, "No MQTT server address specified")
	}
	if c.Frigate.MQTT.Port == 0 {
		c.Frigate.MQTT.Port = 1883
	}
	// A valid embedded port was already split out by
	// normalizeMQTTServer; a colon left in a non-IPv6 server means the
	// embedded port was not a usable number, which would dial a
	// malformed address. Name the fix instead of failing silently.
	if srv := c.Frigate.MQTT.Server; strings.Contains(srv, ":") && !strings.HasPrefix(srv, "[") {
		configErrors = append(configErrors, "frigate.mqtt.server must be a host name or IP address without a port; put the port in frigate.mqtt.port")
	}
	if c.Frigate.MQTT.Port < 1 || c.Frigate.MQTT.Port > 65535 {
		configErrors = append(configErrors, "frigate.mqtt.port must be between 1 and 65535")
	}
	if c.Frigate.MQTT.TopicPrefix == "" {
		c.Frigate.MQTT.TopicPrefix = "frigate"
	}
	if c.Frigate.MQTT.Username != "" && c.Frigate.MQTT.Password == "" {
		configErrors = append(configErrors, "MQTT user provided, but no password")
	}

	return configErrors
}

func (c *Config) validateCameraExclusions() {
	// Check for camera exclusions
	if len(c.Frigate.Cameras.Exclude) > 0 {
		log.Debug().Msg("Cameras to exclude from alerting:")
		for _, c := range c.Frigate.Cameras.Exclude {
			log.Debug().Msgf(" - %v", c)
		}
	}
}

func (c *Config) validateQuietHours() []string {
	var quietHoursErrors []string
	// Check quiet hours config
	if c.Alerts.Quiet.Start != "" || c.Alerts.Quiet.End != "" {
		timeformat := "15:04"
		validstart := true
		validend := true
		if _, ok := time.Parse(timeformat, c.Alerts.Quiet.Start); ok != nil {
			quietHoursErrors = append(quietHoursErrors, "Start time for quiet hours does not match format: 00:00")
			validstart = false
		}
		if _, ok := time.Parse(timeformat, c.Alerts.Quiet.End); ok != nil {
			quietHoursErrors = append(quietHoursErrors, "End time for quiet hours does not match format: 00:00")
			validend = false
		}
		if validstart && validend {
			log.Debug().Msgf("Quiet hours enabled. Start: %v, End: %v", c.Alerts.Quiet.Start, c.Alerts.Quiet.End)
		}
	}
	return quietHoursErrors
}

func (c *Config) validateAlertGeneral() []string {
	var alertErrors []string
	if c.Alerts.General.Cooldown < 0 {
		alertErrors = append(alertErrors, "Global notification cooldown must be non-negative")
	}
	for camera, cooldown := range c.Alerts.General.CameraCooldown {
		if cooldown < 0 {
			alertErrors = append(alertErrors, fmt.Sprintf("Notification cooldown for camera %q must be non-negative", camera))
		}
	}
	switch c.Alerts.General.VisitMerge {
	case "", "quiet", "balanced", "sensitive", "off":
	default:
		alertErrors = append(alertErrors, "Option for visit_merge must be quiet, balanced, sensitive or off")
	}
	if c.Alerts.General.Title == "" {
		c.Alerts.General.Title = "Frigate Alert"
	}
	// Check action on no snapshot available
	if c.Alerts.General.NoSnap == "" {
		c.Alerts.General.NoSnap = "allow"
	}
	if strings.ToLower(c.Alerts.General.NoSnap) != "allow" && strings.ToLower(c.Alerts.General.NoSnap) != "drop" {
		alertErrors = append(alertErrors, "Option for nosnap must be 'allow' or 'drop'")
	} else {
		log.Debug().Msgf("Events without a snapshot: %v", strings.ToLower(c.Alerts.General.NoSnap))
	}

	// Check action on audio-only events
	if c.Alerts.General.AudioOnly == "" {
		c.Alerts.General.AudioOnly = "allow"
	}
	if strings.ToLower(c.Alerts.General.AudioOnly) != "allow" && strings.ToLower(c.Alerts.General.AudioOnly) != "drop" {
		alertErrors = append(alertErrors, "Option for audio_only must be 'allow' or 'drop'")
	} else {
		log.Debug().Msgf("Audio-only events: %v", strings.ToLower(c.Alerts.General.AudioOnly))
	}

	// Notify_Once
	log.Debug().Msgf("Notify only once per event: %v", c.Alerts.General.NotifyOnce)

	// Notify_Detections
	log.Debug().Msgf("Notify on Detections: %v", c.Alerts.General.NotifyDetections)

	// Check title template syntax
	if msg := validateTemplate("Alert Title", c.Alerts.General.Title); msg != "" {
		alertErrors = append(alertErrors, msg)
	}
	if w := c.Alerts.General.IncidentGrouping.WindowSeconds; w != nil && (*w < 30 || *w > 600) {
		alertErrors = append(alertErrors, "alerts.general.incident_grouping.window_seconds: cross-camera grouping window must be 30-600 seconds (unset means 180)")
	}
	for _, label := range c.Alerts.General.IncidentGrouping.Labels {
		if label == "" {
			alertErrors = append(alertErrors, "alerts.general.incident_grouping.labels: labels must not be empty (unset means [person])")
			break
		}
	}
	if c.Alerts.General.MaxNotificationsPerHour < 0 {
		alertErrors = append(alertErrors, "alerts.general.max_notifications_per_hour: hourly notification cap must be non-negative (0 = unlimited)")
	}
	if c.Alerts.General.MaxSnapRetry == 0 {
		c.Alerts.General.MaxSnapRetry = 10
	}
	log.Debug().Msgf("Max retry attempts for snapshots: %v", c.Alerts.General.MaxSnapRetry)

	return alertErrors
}

// normalizePointerDefaults fills in the pointer fields whose zero value is
// a legitimate setting (routing target index, min-threat levels, schedule
// enable switch, GenAI toggles and idle time, threat-priority mapping). A
// nil means the key was absent — an old config file, or a YAML PUT that
// omits it — and takes the documented default; an explicit 0 or false
// arrives as a non-nil pointer and is left alone. Without this, a nil
// would read as 0/false at every use site, silently changing "all
// profiles" to "profile #0" or disabling a schedule that was never turned
// off.
func (c *Config) normalizePointerDefaults() {
	for i := range c.Alerts.Routing.Rules {
		rule := &c.Alerts.Routing.Rules[i]
		if rule.MinThreat == nil {
			rule.MinThreat = models.IntPtr(-1)
		}
		for j := range rule.Targets {
			if rule.Targets[j].Index == nil {
				rule.Targets[j].Index = models.IntPtr(-1)
			}
		}
	}
	for i := range c.Alerts.Routing.Escalation {
		rule := &c.Alerts.Routing.Escalation[i]
		if rule.MinThreat == nil {
			rule.MinThreat = models.IntPtr(1)
		}
		for j := range rule.Targets {
			if rule.Targets[j].Index == nil {
				rule.Targets[j].Index = models.IntPtr(-1)
			}
		}
	}
	if c.Alerts.Controls.MqttEnabled == nil {
		c.Alerts.Controls.MqttEnabled = models.BoolPtr(true)
	}
	if c.Alerts.Controls.HomekitEnabled == nil {
		c.Alerts.Controls.HomekitEnabled = models.BoolPtr(true)
	}
	if c.Alerts.General.IncidentGrouping.Enabled == nil {
		c.Alerts.General.IncidentGrouping.Enabled = models.BoolPtr(false)
	}
	if c.Alerts.General.IncidentGrouping.WindowSeconds == nil {
		c.Alerts.General.IncidentGrouping.WindowSeconds = models.IntPtr(180)
	}
	if c.Alerts.General.SilenceRecap.Enabled == nil {
		c.Alerts.General.SilenceRecap.Enabled = models.BoolPtr(false)
	}
	if c.Alerts.General.MQTTBackfill.Enabled == nil {
		c.Alerts.General.MQTTBackfill.Enabled = models.BoolPtr(false)
	}
	if c.Alerts.General.AskGenAIEnabled == nil {
		c.Alerts.General.AskGenAIEnabled = models.BoolPtr(true)
	}
	if c.Alerts.Feedback.Enabled == nil {
		c.Alerts.Feedback.Enabled = models.BoolPtr(true)
	}
	if c.Alerts.Profiles.Enabled == nil {
		c.Alerts.Profiles.Enabled = models.BoolPtr(true)
	}
	for i := range c.Alerts.Signals.Classification {
		rule := &c.Alerts.Signals.Classification[i]
		if rule.CooldownSeconds == nil {
			rule.CooldownSeconds = models.IntPtr(0)
		}
		for j := range rule.Targets {
			if rule.Targets[j].Index == nil {
				rule.Targets[j].Index = models.IntPtr(-1)
			}
		}
	}
	for i := range c.Alerts.Signals.Audio {
		rule := &c.Alerts.Signals.Audio[i]
		if rule.CooldownSeconds == nil {
			rule.CooldownSeconds = models.IntPtr(300)
		}
		for j := range rule.Targets {
			if rule.Targets[j].Index == nil {
				rule.Targets[j].Index = models.IntPtr(-1)
			}
		}
	}
	if c.Alerts.Feedback.MinSamples == nil {
		c.Alerts.Feedback.MinSamples = models.IntPtr(5)
	}
	if c.Alerts.Feedback.WindowDays == nil {
		c.Alerts.Feedback.WindowDays = models.IntPtr(14)
	}
	for i := range c.Alerts.General.GenAI.Schedules {
		s := &c.Alerts.General.GenAI.Schedules[i]
		if s.Enabled == nil {
			s.Enabled = models.BoolPtr(true)
		}
		if s.IncludeLedger == nil {
			s.IncludeLedger = models.BoolPtr(true)
		}
		if s.IncludeTranscription == nil {
			s.IncludeTranscription = models.BoolPtr(false)
		}
		if s.Fallback == "" {
			s.Fallback = "stats"
		}
		for j := range s.Targets {
			if s.Targets[j].Index == nil {
				s.Targets[j].Index = models.IntPtr(-1)
			}
		}
	}
	if c.Alerts.General.LedgerRetention == nil {
		// Migration: a legacy history_retention becomes the ledger
		// retention; with neither set the ledger default applies (the
		// ledger also records suppressions, so it keeps more).
		if c.Alerts.General.HistoryRetention != nil {
			c.Alerts.General.LedgerRetention = models.IntPtr(*c.Alerts.General.HistoryRetention)
		} else {
			c.Alerts.General.LedgerRetention = models.IntPtr(2000)
		}
	}
	for i := range c.Alerts.Bark {
		if c.Alerts.Bark[i].UpdateInPlace == nil {
			c.Alerts.Bark[i].UpdateInPlace = models.BoolPtr(true)
		}
		if c.Alerts.Bark[i].AckAction == "" {
			c.Alerts.Bark[i].AckAction = "update"
		}
	}
	for i := range c.Alerts.Ntfy {
		if c.Alerts.Ntfy[i].ActionsEnabled == nil {
			c.Alerts.Ntfy[i].ActionsEnabled = models.BoolPtr(false)
		}
	}
	for i := range c.Alerts.Gotify {
		if c.Alerts.Gotify[i].ActionsEnabled == nil {
			c.Alerts.Gotify[i].ActionsEnabled = models.BoolPtr(false)
		}
	}
	if c.Alerts.General.HistoryRetention == nil {
		c.Alerts.General.HistoryRetention = models.IntPtr(100)
	}
	if c.Alerts.General.UpdateCheckEnabled == nil {
		c.Alerts.General.UpdateCheckEnabled = models.BoolPtr(true)
	}
	if c.Alerts.General.MetricsEnabled == nil {
		c.Alerts.General.MetricsEnabled = models.BoolPtr(false)
	}
	digest := &c.Alerts.General.StatsDigest
	if digest.Enabled == nil {
		digest.Enabled = models.BoolPtr(false)
	}
	if digest.Frequency == "" {
		digest.Frequency = "daily"
	}
	if digest.Time == "" {
		digest.Time = "08:00"
	}
	if digest.Weekday == nil {
		digest.Weekday = models.IntPtr(1)
	}
	for j := range digest.Targets {
		if digest.Targets[j].Index == nil {
			digest.Targets[j].Index = models.IntPtr(-1)
		}
	}
	disc := &c.Alerts.General.DisconnectAlerts
	if disc.Enabled == nil {
		disc.Enabled = models.BoolPtr(false)
	}
	if disc.ThresholdMinutes == nil {
		disc.ThresholdMinutes = models.IntPtr(5)
	}
	if disc.Frigate == nil {
		disc.Frigate = models.BoolPtr(true)
	}
	if disc.MQTT == nil {
		disc.MQTT = models.BoolPtr(true)
	}
	if disc.Cameras == nil {
		disc.Cameras = models.BoolPtr(true)
	}
	for j := range disc.Targets {
		if disc.Targets[j].Index == nil {
			disc.Targets[j].Index = models.IntPtr(-1)
		}
	}
	if disc.ReminderMinutes == nil {
		disc.ReminderMinutes = models.IntPtr(0)
	}
	dr := &c.Alerts.General.DeliveryRetry
	if dr.Enabled == nil {
		dr.Enabled = models.BoolPtr(false)
	}
	if dr.MaxAgeHours == nil {
		dr.MaxAgeHours = models.IntPtr(6)
	}
	if dr.MaxEntries == nil {
		dr.MaxEntries = models.IntPtr(100)
	}
	reremind := &c.Alerts.General.ThreatReremind
	if reremind.Enabled == nil {
		reremind.Enabled = models.BoolPtr(false)
	}
	if reremind.IntervalMinutes == nil {
		reremind.IntervalMinutes = models.IntPtr(10)
	}
	if reremind.MaxReminders == nil {
		reremind.MaxReminders = models.IntPtr(2)
	}
	genai := &c.Alerts.General.GenAI
	if genai.Enabled == nil {
		genai.Enabled = models.BoolPtr(true)
	}
	if genai.UpdateNotif == nil {
		genai.UpdateNotif = models.BoolPtr(true)
	}
	if genai.SummaryIdleTime == nil {
		genai.SummaryIdleTime = models.IntPtr(300)
	}
	if genai.WaitTimeoutSeconds == nil {
		genai.WaitTimeoutSeconds = models.IntPtr(models.DefaultGenAIWaitTimeoutSeconds)
	}
	tp := &c.Alerts.General.ThreatPriority
	if tp.NtfyNormal == nil {
		tp.NtfyNormal = models.IntPtr(3)
	}
	if tp.NtfySuspicious == nil {
		tp.NtfySuspicious = models.IntPtr(4)
	}
	if tp.NtfyCritical == nil {
		tp.NtfyCritical = models.IntPtr(5)
	}
	if tp.GotifyNormal == nil {
		tp.GotifyNormal = models.IntPtr(5)
	}
	if tp.GotifySuspicious == nil {
		tp.GotifySuspicious = models.IntPtr(8)
	}
	if tp.GotifyCritical == nil {
		tp.GotifyCritical = models.IntPtr(10)
	}
	if tp.PushoverNormal == nil {
		tp.PushoverNormal = models.IntPtr(0)
	}
	if tp.PushoverSuspicious == nil {
		tp.PushoverSuspicious = models.IntPtr(1)
	}
	if tp.PushoverCritical == nil {
		tp.PushoverCritical = models.IntPtr(2)
	}
	if tp.TelegramSilentNormal == nil {
		tp.TelegramSilentNormal = models.BoolPtr(true)
	}
	if tp.TelegramSilentSuspicious == nil {
		tp.TelegramSilentSuspicious = models.BoolPtr(false)
	}
	if tp.TelegramSilentCritical == nil {
		tp.TelegramSilentCritical = models.BoolPtr(false)
	}
}

func (c *Config) validateRouting() []string {
	var routingErrors []string

	// Threat-priority mapping. Absent fields were filled with the built-in
	// defaults by normalizePointerDefaults (a config that predates
	// threat_priority, or a partial mapping); explicit values — including
	// a legitimate 0 — are validated strictly below.
	tp := &c.Alerts.General.ThreatPriority
	checkRange := func(name string, value, min, max int) {
		if value < min || value > max {
			routingErrors = append(routingErrors, fmt.Sprintf("threat priority %s must be between %d and %d", name, min, max))
		}
	}
	checkRange("ntfy_normal", models.DerefInt(tp.NtfyNormal, 3), 1, 5)
	checkRange("ntfy_suspicious", models.DerefInt(tp.NtfySuspicious, 4), 1, 5)
	checkRange("ntfy_critical", models.DerefInt(tp.NtfyCritical, 5), 1, 5)
	checkRange("gotify_normal", models.DerefInt(tp.GotifyNormal, 5), 0, 10)
	checkRange("gotify_suspicious", models.DerefInt(tp.GotifySuspicious, 8), 0, 10)
	checkRange("gotify_critical", models.DerefInt(tp.GotifyCritical, 10), 0, 10)
	checkRange("pushover_normal", models.DerefInt(tp.PushoverNormal, 0), -2, 2)
	checkRange("pushover_suspicious", models.DerefInt(tp.PushoverSuspicious, 1), -2, 2)
	checkRange("pushover_critical", models.DerefInt(tp.PushoverCritical, 2), -2, 2)

	// No-match policy: absent means "all" (the historical behaviour).
	if nm := c.Alerts.Routing.NoMatch; nm != "" && nm != "all" && nm != "none" {
		routingErrors = append(routingErrors, fmt.Sprintf("alerts.routing.no_match: no_match must be \"all\" or \"none\", got %q", nm))
	}

	// Routing rules.
	for i, rule := range c.Alerts.Routing.Rules {
		name := rule.Name
		if name == "" {
			name = fmt.Sprintf("rule #%d", i)
		}
		if models.DerefInt(rule.MinThreat, -1) < -1 || models.DerefInt(rule.MinThreat, -1) > 2 {
			routingErrors = append(routingErrors, fmt.Sprintf("alerts.routing.rules.%d.min_threat: routing rule %q: min_threat must be between -1 and 2", i, name))
		}
		if models.DerefInt(rule.MaxThreat, -1) < -1 || models.DerefInt(rule.MaxThreat, -1) > 2 {
			routingErrors = append(routingErrors, fmt.Sprintf("alerts.routing.rules.%d.max_threat: routing rule %q: max_threat must be between -1 and 2", i, name))
		}
		if minT, maxT := models.DerefInt(rule.MinThreat, -1), models.DerefInt(rule.MaxThreat, -1); minT != -1 && maxT != -1 && minT > maxT {
			routingErrors = append(routingErrors, fmt.Sprintf("alerts.routing.rules.%d.max_threat: routing rule %q: min_threat %d is above max_threat %d, the rule can never match", i, name, minT, maxT))
		}
		if score := models.DerefFloat(rule.MinTriggerScore, 0); score < 0 || score > 1 {
			routingErrors = append(routingErrors, fmt.Sprintf("alerts.routing.rules.%d.min_trigger_score: routing rule %q: min_trigger_score must be between 0 and 1", i, name))
		}
		for j, trigger := range rule.Triggers {
			if trigger == "" {
				routingErrors = append(routingErrors, fmt.Sprintf("alerts.routing.rules.%d.triggers.%d: routing rule %q: trigger name must not be empty", i, j, name))
			}
		}
		for j, target := range rule.Targets {
			count, ok := providerProfileCount(c, target.Provider)
			if !ok {
				routingErrors = append(routingErrors, fmt.Sprintf("alerts.routing.rules.%d.targets.%d.provider: routing rule %q: unknown provider %q in target", i, j, name, target.Provider))
				continue
			}
			if idx := models.DerefInt(target.Index, -1); idx < -1 || idx >= count {
				routingErrors = append(routingErrors, fmt.Sprintf("alerts.routing.rules.%d.targets.%d.index: routing rule %q: target provider %q index %d is out of range (profiles: %d, use -1 for all profiles)", i, j, name, target.Provider, idx, count))
			}
		}
	}

	// GenAI escalation rules. Same target shape as routing rules; MinThreat
	// 0-2 here (no -1: an escalation that fires on every GenAI update would
	// double-send every update, so "any threat" is not offered).
	for i, rule := range c.Alerts.Routing.Escalation {
		if mt := models.DerefInt(rule.MinThreat, 1); mt < 0 || mt > 2 {
			routingErrors = append(routingErrors, fmt.Sprintf("alerts.routing.escalation.%d.min_threat: escalation rule #%d: min_threat must be between 0 and 2", i, i))
		}
		for j, target := range rule.Targets {
			count, ok := providerProfileCount(c, target.Provider)
			if !ok {
				routingErrors = append(routingErrors, fmt.Sprintf("alerts.routing.escalation.%d.targets.%d.provider: escalation rule #%d: unknown provider %q in target", i, j, i, target.Provider))
				continue
			}
			if idx := models.DerefInt(target.Index, -1); idx < -1 || idx >= count {
				routingErrors = append(routingErrors, fmt.Sprintf("alerts.routing.escalation.%d.targets.%d.index: escalation rule #%d: target provider %q index %d is out of range (profiles: %d, use -1 for all profiles)", i, j, i, target.Provider, idx, count))
			}
		}
	}

	return routingErrors
}

// validateMinScores checks every profile's per-label minimum detection
// scores are within 0.0-1.0. Errors are prefixed with the field path so the
// Web UI can highlight the offending field.
func (c *Config) validateMinScores() []string {
	var minScoreErrors []string
	check := func(base string, filters models.AlertFilter) {
		for label, min := range filters.MinScore {
			if min < 0 || min > 1 {
				minScoreErrors = append(minScoreErrors, fmt.Sprintf("%s.filters.min_score.%s: minimum score for label %q must be between 0 and 1", base, label, label))
			}
		}
	}
	for i, p := range c.Alerts.AppriseAPI {
		check(fmt.Sprintf("alerts.apprise_api.%d", i), p.Filters)
	}
	for i, p := range c.Alerts.Bark {
		check(fmt.Sprintf("alerts.bark.%d", i), p.Filters)
	}
	for i, p := range c.Alerts.Discord {
		check(fmt.Sprintf("alerts.discord.%d", i), p.Filters)
	}
	for i, p := range c.Alerts.Gotify {
		check(fmt.Sprintf("alerts.gotify.%d", i), p.Filters)
	}
	for i, p := range c.Alerts.Matrix {
		check(fmt.Sprintf("alerts.matrix.%d", i), p.Filters)
	}
	for i, p := range c.Alerts.Mattermost {
		check(fmt.Sprintf("alerts.mattermost.%d", i), p.Filters)
	}
	for i, p := range c.Alerts.Ntfy {
		check(fmt.Sprintf("alerts.ntfy.%d", i), p.Filters)
	}
	for i, p := range c.Alerts.Pushover {
		check(fmt.Sprintf("alerts.pushover.%d", i), p.Filters)
	}
	for i, p := range c.Alerts.Signal {
		check(fmt.Sprintf("alerts.signal.%d", i), p.Filters)
	}
	for i, p := range c.Alerts.SMTP {
		check(fmt.Sprintf("alerts.smtp.%d", i), p.Filters)
	}
	for i, p := range c.Alerts.Telegram {
		check(fmt.Sprintf("alerts.telegram.%d", i), p.Filters)
	}
	for i, p := range c.Alerts.Webhook {
		check(fmt.Sprintf("alerts.webhook.%d", i), p.Filters)
	}
	return minScoreErrors
}

// validateGenAIWait checks the send_after_genai hold bound. The
// per-profile flag itself is not rejected here when GenAI is disabled: a
// config file carrying that combination must still load (the flag is
// inert and sends immediately), and a user who disables GenAI while
// profiles have the flag on must not be trapped by a toggle the console
// renders disabled. Newly enabling the flag while GenAI is off is
// rejected on the config PUT path instead (ValidateGenAIWaitEnable).
func (c *Config) validateGenAIWait() []string {
	var errs []string
	if t := c.Alerts.General.GenAI.WaitTimeoutSeconds; t != nil && (*t < 10 || *t > 1800) {
		errs = append(errs, "alerts.general.genai.wait_timeout_seconds: must be between 10 and 1800")
	}
	return errs
}

// sendAfterGenAIProfiles maps "provider/index" to the profile's
// send_after_genai flag for every configured profile.
func sendAfterGenAIProfiles(c *Config) map[string]bool {
	out := make(map[string]bool)
	collect := func(provider string, flags []bool) {
		for i, f := range flags {
			out[fmt.Sprintf("%s/%d", provider, i)] = f
		}
	}
	flags := func(n int, get func(int) bool) []bool {
		fs := make([]bool, n)
		for i := range fs {
			fs[i] = get(i)
		}
		return fs
	}
	collect("apprise_api", flags(len(c.Alerts.AppriseAPI), func(i int) bool { return c.Alerts.AppriseAPI[i].SendAfterGenAI }))
	collect("bark", flags(len(c.Alerts.Bark), func(i int) bool { return c.Alerts.Bark[i].SendAfterGenAI }))
	collect("discord", flags(len(c.Alerts.Discord), func(i int) bool { return c.Alerts.Discord[i].SendAfterGenAI }))
	collect("gotify", flags(len(c.Alerts.Gotify), func(i int) bool { return c.Alerts.Gotify[i].SendAfterGenAI }))
	collect("matrix", flags(len(c.Alerts.Matrix), func(i int) bool { return c.Alerts.Matrix[i].SendAfterGenAI }))
	collect("mattermost", flags(len(c.Alerts.Mattermost), func(i int) bool { return c.Alerts.Mattermost[i].SendAfterGenAI }))
	collect("ntfy", flags(len(c.Alerts.Ntfy), func(i int) bool { return c.Alerts.Ntfy[i].SendAfterGenAI }))
	collect("pushover", flags(len(c.Alerts.Pushover), func(i int) bool { return c.Alerts.Pushover[i].SendAfterGenAI }))
	collect("signal", flags(len(c.Alerts.Signal), func(i int) bool { return c.Alerts.Signal[i].SendAfterGenAI }))
	collect("smtp", flags(len(c.Alerts.SMTP), func(i int) bool { return c.Alerts.SMTP[i].SendAfterGenAI }))
	collect("telegram", flags(len(c.Alerts.Telegram), func(i int) bool { return c.Alerts.Telegram[i].SendAfterGenAI }))
	collect("webhook", flags(len(c.Alerts.Webhook), func(i int) bool { return c.Alerts.Webhook[i].SendAfterGenAI }))
	return out
}

// ValidateGenAIWaitEnable rejects a config PUT that newly enables
// send_after_genai on a profile while GenAI is disabled in the incoming
// config ("cannot select/enable" without GenAI). Profiles that already
// had the flag on keep it: disabling GenAI makes the flag inert rather
// than trapping the save. Called by the config PUT handler with the
// currently running config as old.
func ValidateGenAIWaitEnable(old, new *Config) []string {
	if models.DerefBool(new.Alerts.General.GenAI.Enabled, true) {
		return nil
	}
	oldFlags := sendAfterGenAIProfiles(old)
	var errs []string
	for key, on := range sendAfterGenAIProfiles(new) {
		if on && !oldFlags[key] {
			parts := strings.SplitN(key, "/", 2)
			errs = append(errs, fmt.Sprintf("alerts.%s.%s.send_after_genai: requires GenAI enabled (alerts.general.genai.enabled)", parts[0], parts[1]))
		}
	}
	slices.Sort(errs)
	return errs
}

// validateGenAISchedules checks scheduled GenAI summaries: the run time must
// be HH:MM, the window "today" or "last_Nh", and every target must name a
// known provider with an in-range profile index.
func (c *Config) validateGenAISchedules() []string {
	var scheduleErrors []string
	for i, s := range c.Alerts.General.GenAI.Schedules {
		base := fmt.Sprintf("alerts.general.genai.schedules.%d", i)
		if s.Time == "" {
			scheduleErrors = append(scheduleErrors, base+".time: scheduled summary time must be set (HH:MM)")
		} else if _, _, err := ParseScheduleTime(s.Time); err != nil {
			scheduleErrors = append(scheduleErrors, base+".time: "+err.Error())
		}
		if _, _, err := ParseScheduleWindow(s.Window); err != nil {
			scheduleErrors = append(scheduleErrors, base+".window: "+err.Error())
		}
		switch s.Fallback {
		case "", "stats", "list", "none":
		default:
			scheduleErrors = append(scheduleErrors, fmt.Sprintf("%s.fallback: scheduled summary #%d: fallback must be stats, list or none, got %q", base, i, s.Fallback))
		}
		for j, target := range s.Targets {
			count, ok := providerProfileCount(c, target.Provider)
			if !ok {
				scheduleErrors = append(scheduleErrors, fmt.Sprintf("%s.targets.%d.provider: scheduled summary #%d: unknown provider %q in target", base, j, i, target.Provider))
				continue
			}
			if idx := models.DerefInt(target.Index, -1); idx < -1 || idx >= count {
				scheduleErrors = append(scheduleErrors, fmt.Sprintf("%s.targets.%d.index: scheduled summary #%d: target provider %q index %d is out of range (profiles: %d, use -1 for all profiles)", base, j, i, target.Provider, idx, count))
			}
		}
	}
	return scheduleErrors
}

// validateHistoryStats checks the history retention bound and the
// statistics digest settings (frequency, run time, weekday, targets).
func (c *Config) validateHistoryStats() []string {
	var errs []string
	if r := c.Alerts.General.HistoryRetention; r != nil && (*r < 100 || *r > 5000) {
		errs = append(errs, "alerts.general.history_retention: must be between 100 and 5000")
	}
	if r := c.Alerts.General.LedgerRetention; r != nil && (*r < 100 || *r > 20000) {
		errs = append(errs, "alerts.general.ledger_retention: must be between 100 and 20000")
	}
	if lang := c.Alerts.General.Language; lang != "" && lang != "zh" && lang != "en" {
		errs = append(errs, "alerts.general.language: must be 'zh' or 'en'")
	}
	d := c.Alerts.General.StatsDigest
	if d.Frequency != "" && d.Frequency != "daily" && d.Frequency != "weekly" {
		errs = append(errs, "alerts.general.stats_digest.frequency: must be 'daily' or 'weekly'")
	}
	if d.Time != "" {
		if _, _, err := ParseScheduleTime(d.Time); err != nil {
			errs = append(errs, "alerts.general.stats_digest.time: "+err.Error())
		}
	}
	if d.Weekday != nil && (*d.Weekday < 0 || *d.Weekday > 6) {
		errs = append(errs, "alerts.general.stats_digest.weekday: must be 0-6 (0=Sunday)")
	}
	for j, target := range d.Targets {
		count, ok := providerProfileCount(c, target.Provider)
		if !ok {
			errs = append(errs, fmt.Sprintf("alerts.general.stats_digest.targets.%d.provider: unknown provider %q in target", j, target.Provider))
			continue
		}
		if idx := models.DerefInt(target.Index, -1); idx < -1 || idx >= count {
			errs = append(errs, fmt.Sprintf("alerts.general.stats_digest.targets.%d.index: target provider %q index %d is out of range (profiles: %d, use -1 for all profiles)", j, target.Provider, idx, count))
		}
	}
	rr := c.Alerts.General.ThreatReremind
	if v := rr.IntervalMinutes; v != nil && (*v < 5 || *v > 60) {
		errs = append(errs, "alerts.general.threat_reremind.interval_minutes: must be between 5 and 60")
	}
	if v := rr.MaxReminders; v != nil && (*v < 1 || *v > 3) {
		errs = append(errs, "alerts.general.threat_reremind.max_reminders: must be between 1 and 3")
	}
	dr := c.Alerts.General.DeliveryRetry
	if v := dr.MaxAgeHours; v != nil && (*v < 1 || *v > 72) {
		errs = append(errs, "alerts.general.delivery_retry.max_age_hours: must be between 1 and 72")
	}
	if v := dr.MaxEntries; v != nil && (*v < 1 || *v > 1000) {
		errs = append(errs, "alerts.general.delivery_retry.max_entries: must be between 1 and 1000")
	}
	disc := c.Alerts.General.DisconnectAlerts
	if v := disc.ReminderMinutes; v != nil && (*v < 0 || *v > 1440) {
		errs = append(errs, "alerts.general.disconnect_alerts.reminder_minutes: must be between 0 and 1440 (0 = never re-remind)")
	}
	if t := disc.ThresholdMinutes; t != nil && (*t < 1 || *t > 120) {
		errs = append(errs, "alerts.general.disconnect_alerts.threshold_minutes: must be between 1 and 120")
	}
	for j, target := range disc.Targets {
		count, ok := providerProfileCount(c, target.Provider)
		if !ok {
			errs = append(errs, fmt.Sprintf("alerts.general.disconnect_alerts.targets.%d.provider: unknown provider %q in target", j, target.Provider))
			continue
		}
		if idx := models.DerefInt(target.Index, -1); idx < -1 || idx >= count {
			errs = append(errs, fmt.Sprintf("alerts.general.disconnect_alerts.targets.%d.index: target provider %q index %d is out of range (profiles: %d, use -1 for all profiles)", j, target.Provider, idx, count))
		}
	}
	return errs
}

// validateProxy checks the outbound proxy settings: the global proxy URL
// and bypass list, plus every profile's proxy override (validated for all
// profiles, not just enabled ones, so a malformed value is caught when it
// is saved rather than when the profile is first enabled). Validation is
// pure: the accepted config is published to the proxyx package separately
// (see ApplyProxyRuntime), so a rejected save cannot change the proxy the
// running app uses.
func (c *Config) validateProxy() []string {
	var proxyErrors []string

	if url := strings.TrimSpace(c.Alerts.General.Proxy.URL); url != "" {
		if err := proxyx.ValidateURL(url); err != nil {
			proxyErrors = append(proxyErrors, fmt.Sprintf("alerts.general.proxy.url: %s", err))
		}
	}
	for i, entry := range c.Alerts.General.Proxy.NoProxy {
		if strings.Contains(entry, "://") || strings.ContainsAny(entry, " \t") {
			proxyErrors = append(proxyErrors, fmt.Sprintf("alerts.general.proxy.no_proxy.%d: bypass entries must be hostnames, domain suffixes, CIDRs or localhost, without a scheme or spaces", i))
		}
	}

	check := func(base, setting string) {
		if err := proxyx.ValidateSetting(setting); err != nil {
			proxyErrors = append(proxyErrors, fmt.Sprintf("%s: %s", base, err))
		}
	}
	for i, p := range c.Alerts.AppriseAPI {
		check(fmt.Sprintf("alerts.apprise_api.%d.proxy", i), p.Proxy)
	}
	for i, p := range c.Alerts.Bark {
		check(fmt.Sprintf("alerts.bark.%d.proxy", i), p.Proxy)
	}
	for i, p := range c.Alerts.Discord {
		check(fmt.Sprintf("alerts.discord.%d.proxy", i), p.Proxy)
	}
	for i, p := range c.Alerts.Gotify {
		check(fmt.Sprintf("alerts.gotify.%d.proxy", i), p.Proxy)
	}
	for i, p := range c.Alerts.Matrix {
		check(fmt.Sprintf("alerts.matrix.%d.proxy", i), p.Proxy)
	}
	for i, p := range c.Alerts.Mattermost {
		check(fmt.Sprintf("alerts.mattermost.%d.proxy", i), p.Proxy)
	}
	for i, p := range c.Alerts.Ntfy {
		check(fmt.Sprintf("alerts.ntfy.%d.proxy", i), p.Proxy)
	}
	for i, p := range c.Alerts.Pushover {
		check(fmt.Sprintf("alerts.pushover.%d.proxy", i), p.Proxy)
	}
	for i, p := range c.Alerts.Signal {
		check(fmt.Sprintf("alerts.signal.%d.proxy", i), p.Proxy)
	}
	for i, p := range c.Alerts.SMTP {
		check(fmt.Sprintf("alerts.smtp.%d.proxy", i), p.Proxy)
	}
	for i, p := range c.Alerts.Telegram {
		check(fmt.Sprintf("alerts.telegram.%d.proxy", i), p.Proxy)
	}
	for i, p := range c.Alerts.Webhook {
		check(fmt.Sprintf("alerts.webhook.%d.proxy", i), p.Proxy)
	}
	return proxyErrors
}

// validateFallbacks checks every profile's standby target: the
// provider must exist, the index must name a real profile, and a
// profile may not be its own standby. Mutual standbys (A->B, B->A)
// are allowed: rerouting is one hop only, so they cannot loop. A
// disabled standby is allowed on purpose (standby-only profile).
func (c *Config) validateFallbacks() []string {
	var errs []string
	check := func(provider string, index int, fb *models.FallbackTarget) {
		if fb == nil {
			return
		}
		path := fmt.Sprintf("alerts.%s.%d.fallback", provider, index)
		count, ok := providerProfileCount(c, fb.Provider)
		if !ok {
			errs = append(errs, fmt.Sprintf("%s.provider: unknown standby provider %q", path, fb.Provider))
			return
		}
		idx := models.DerefInt(fb.Index, 0)
		if idx < 0 || idx >= count {
			errs = append(errs, fmt.Sprintf("%s.index: standby provider %q index %d is out of range (profiles: %d)", path, fb.Provider, idx, count))
			return
		}
		if fb.Provider == provider && idx == index {
			errs = append(errs, fmt.Sprintf("%s: a channel cannot be its own standby", path))
		}
	}
	for i := range c.Alerts.AppriseAPI {
		check("apprise_api", i, c.Alerts.AppriseAPI[i].Fallback)
	}
	for i := range c.Alerts.Bark {
		check("bark", i, c.Alerts.Bark[i].Fallback)
	}
	for i := range c.Alerts.Discord {
		check("discord", i, c.Alerts.Discord[i].Fallback)
	}
	for i := range c.Alerts.Gotify {
		check("gotify", i, c.Alerts.Gotify[i].Fallback)
	}
	for i := range c.Alerts.Matrix {
		check("matrix", i, c.Alerts.Matrix[i].Fallback)
	}
	for i := range c.Alerts.Mattermost {
		check("mattermost", i, c.Alerts.Mattermost[i].Fallback)
	}
	for i := range c.Alerts.Ntfy {
		check("ntfy", i, c.Alerts.Ntfy[i].Fallback)
	}
	for i := range c.Alerts.Pushover {
		check("pushover", i, c.Alerts.Pushover[i].Fallback)
	}
	for i := range c.Alerts.Signal {
		check("signal", i, c.Alerts.Signal[i].Fallback)
	}
	for i := range c.Alerts.SMTP {
		check("smtp", i, c.Alerts.SMTP[i].Fallback)
	}
	for i := range c.Alerts.Telegram {
		check("telegram", i, c.Alerts.Telegram[i].Fallback)
	}
	for i := range c.Alerts.Webhook {
		check("webhook", i, c.Alerts.Webhook[i].Fallback)
	}
	return errs
}

// providerProfileCount returns how many profiles are configured for a
// provider key, and whether the key is a known provider at all.
func providerProfileCount(c *Config, provider string) (int, bool) {
	switch provider {
	case "apprise_api":
		return len(c.Alerts.AppriseAPI), true
	case "bark":
		return len(c.Alerts.Bark), true
	case "discord":
		return len(c.Alerts.Discord), true
	case "gotify":
		return len(c.Alerts.Gotify), true
	case "matrix":
		return len(c.Alerts.Matrix), true
	case "mattermost":
		return len(c.Alerts.Mattermost), true
	case "ntfy":
		return len(c.Alerts.Ntfy), true
	case "pushover":
		return len(c.Alerts.Pushover), true
	case "signal":
		return len(c.Alerts.Signal), true
	case "smtp":
		return len(c.Alerts.SMTP), true
	case "telegram":
		return len(c.Alerts.Telegram), true
	case "webhook":
		return len(c.Alerts.Webhook), true
	default:
		return 0, false
	}
}

func (c *Config) validateZoneFilters() []string {
	var filterErrors []string
	// Check Zone filtering config
	if c.Alerts.Zones.Unzoned == "" {
		c.Alerts.Zones.Unzoned = "allow"
	}
	if strings.ToLower(c.Alerts.Zones.Unzoned) != "allow" && strings.ToLower(c.Alerts.Zones.Unzoned) != "drop" {
		filterErrors = append(filterErrors, "Option for unzoned events must be 'allow' or 'drop'")
	} else {
		log.Debug().Msgf("Events outside a zone: %v", strings.ToLower(c.Alerts.Zones.Unzoned))
	}

	if len(c.Alerts.Zones.Allow) > 0 {
		log.Debug().Msg("Zones to generate alerts for:")
		for _, c := range c.Alerts.Zones.Allow {
			log.Debug().Msgf(" - %v", c)
		}
	} else {
		log.Debug().Msg("All zones included in alerts")
	}
	if len(c.Alerts.Zones.Block) > 0 {
		log.Debug().Msg("Zones to exclude from alerting:")
		for _, c := range c.Alerts.Zones.Block {
			log.Debug().Msgf(" - %v", c)
		}
	} else {
		log.Debug().Msg("No zones excluded")
	}
	return filterErrors
}

func (c *Config) validateLabelFiltering() []string {
	var labelErrors []string
	// Check Label filtering config
	if c.Alerts.Labels.MinScore > 0 {
		log.Debug().Msgf("Label required minimum score: %v", c.Alerts.Labels.MinScore)
	}
	if len(c.Alerts.Labels.Allow) > 0 {
		log.Debug().Msg("Labels to generate alerts for:")
		for _, c := range c.Alerts.Labels.Allow {
			log.Debug().Msgf(" - %v", c)
		}
	} else {
		log.Debug().Msg("All labels included in alerts")
	}
	if len(c.Alerts.Labels.Block) > 0 {
		log.Debug().Msg("Labels to exclude from alerting:")
		for _, c := range c.Alerts.Labels.Block {
			log.Debug().Msgf(" - %v", c)
		}
	} else {
		log.Debug().Msg("No labels excluded")
	}

	// Check Subabel filtering config
	if len(c.Alerts.SubLabels.Allow) > 0 {
		log.Debug().Msg("Sublabels to generate alerts for:")
		for _, c := range c.Alerts.SubLabels.Allow {
			log.Debug().Msgf(" - %v", c)
		}
	} else {
		log.Debug().Msg("All Sublabels included in alerts")
	}
	if len(c.Alerts.SubLabels.Block) > 0 {
		log.Debug().Msg("Sublabels to exclude from alerting:")
		for _, c := range c.Alerts.SubLabels.Block {
			log.Debug().Msgf(" - %v", c)
		}
	} else {
		log.Debug().Msg("No Sublabels excluded")
	}

	// Check license plate filtering config
	log.Debug().Msgf("Wait for license plate recognition: %v", c.Alerts.LicensePlate.Enabled)
	if len(c.Alerts.LicensePlate.Allow) > 0 {
		log.Debug().Msg("license plates to generate alerts for:")
		for _, c := range c.Alerts.LicensePlate.Allow {
			log.Debug().Msgf(" - %v", c)
		}
	} else {
		log.Debug().Msg("All license plates included in alerts")
	}
	if len(c.Alerts.LicensePlate.Block) > 0 {
		log.Debug().Msg("License plates to exclude from alerting:")
		for _, c := range c.Alerts.LicensePlate.Block {
			log.Debug().Msgf(" - %v", c)
		}
	} else {
		log.Debug().Msg("No license plates excluded")
	}

	return labelErrors
}

func (c *Config) validateBark(id int) []string {
	var barkErrors []string
	log.Debug().Msgf("Alerting enabled for Bark profile ID %v", id)
	// An empty server means the official Bark service.
	if c.Alerts.Bark[id].Server == "" {
		c.Alerts.Bark[id].Server = "https://api.day.app"
	}
	if c.Alerts.Bark[id].DeviceKey == "" {
		barkErrors = append(barkErrors, fmt.Sprintf("alerts.bark.%d.device_key: No Bark device key specified!", id))
	}
	if level := c.Alerts.Bark[id].Level; level != "" && level != "active" && level != "timeSensitive" && level != "passive" {
		barkErrors = append(barkErrors, fmt.Sprintf("alerts.bark.%d.level: Invalid Bark level %q (valid: active, timeSensitive, passive)", id, level))
	}
	// Check template syntax
	if msg := validateTemplate("Bark", c.Alerts.Bark[id].Template); msg != "" {
		barkErrors = append(barkErrors, fmt.Sprintf("alerts.bark.%d.template: %s", id, msg))
	}
	return barkErrors
}

func (c *Config) validateAppriseAPI(id int) []string {
	var appriseapiErrors []string
	log.Debug().Msgf("Alerting enabled for Apprise API profile ID %v", id)
	if c.Alerts.AppriseAPI[id].Server == "" {
		appriseapiErrors = append(appriseapiErrors, fmt.Sprintf("No Apprise API server specified! Profile ID %v", id))
	}
	if c.Alerts.AppriseAPI[id].Token == "" && len(c.Alerts.AppriseAPI[id].URLs) == 0 {
		appriseapiErrors = append(appriseapiErrors, fmt.Sprintf("No Apprise API token or notification URLs specified! Profile ID %v", id))
	}
	if c.Alerts.AppriseAPI[id].Token != "" && len(c.Alerts.AppriseAPI[id].URLs) != 0 {
		appriseapiErrors = append(appriseapiErrors, fmt.Sprintf("Only Apprise API token or notification URLs may be configured, not both! Profile ID %v", id))
	}
	if c.Alerts.AppriseAPI[id].Token != "" && len(c.Alerts.AppriseAPI[id].Tags) == 0 {
		appriseapiErrors = append(appriseapiErrors, fmt.Sprintf("If using Apprise API token, tags must also be configured! Profile ID %v", id))
	}

	// Check if Apprise API server URL contains protocol, assume HTTP if not specified
	if !strings.Contains(c.Alerts.AppriseAPI[id].Server, "http://") && !strings.Contains(c.Alerts.AppriseAPI[id].Server, "https://") {
		log.Debug().Msgf("No protocol specified on Apprise API Server. Assuming http://. If this is incorrect, please adjust the config file. Profile ID %v", id)
		c.Alerts.AppriseAPI[id].Server = fmt.Sprintf("http://%s", c.Alerts.AppriseAPI[id].Server)
	}
	// Check template syntax
	if msg := validateTemplate("Apprise API", c.Alerts.AppriseAPI[id].Template); msg != "" {
		appriseapiErrors = append(appriseapiErrors, msg+fmt.Sprintf(" Profile ID %v", id))
	}
	return appriseapiErrors
}

func (c *Config) validateDiscord(id int) []string {
	var discordErrors []string
	log.Debug().Msgf("Alerting enabled for Discord profile ID %v", id)
	if c.Alerts.Discord[id].Webhook == "" {
		discordErrors = append(discordErrors, fmt.Sprintf("No Discord webhook specified! Profile ID %v", id))
	}
	// Check template syntax
	if msg := validateTemplate("Discord", c.Alerts.Discord[id].Template); msg != "" {
		discordErrors = append(discordErrors, msg+fmt.Sprintf(" Profile ID %v", id))
	}
	return discordErrors
}

func (c *Config) validateGotify(id int) []string {
	var gotifyErrors []string
	log.Debug().Msgf("Alerting enabled for Gotify profile ID %v", id)
	if c.Alerts.Gotify[id].Server == "" {
		gotifyErrors = append(gotifyErrors, fmt.Sprintf("No Gotify server specified! Profile ID %v", id))
	}
	if c.Alerts.Gotify[id].Token == "" {
		gotifyErrors = append(gotifyErrors, fmt.Sprintf("No Gotify token specified! Profile ID %v", id))
	}
	// Check if Gotify server URL contains protocol, assume HTTP if not specified
	if !strings.Contains(c.Alerts.Gotify[id].Server, "http://") && !strings.Contains(c.Alerts.Gotify[id].Server, "https://") {
		log.Debug().Msgf("No protocol specified on Gotify Server. Assuming http://. If this is incorrect, please adjust the config file. Profile ID %v", id)
		c.Alerts.Gotify[id].Server = fmt.Sprintf("http://%s", c.Alerts.Gotify[id].Server)
	}
	// Check template syntax
	if msg := validateTemplate("Gotify", c.Alerts.Gotify[id].Template); msg != "" {
		gotifyErrors = append(gotifyErrors, msg+fmt.Sprintf(" Profile ID %v", id))
	}
	return gotifyErrors
}

func (c *Config) validateMatrix(id int) []string {
	var matrixErrors []string
	log.Debug().Msgf("Alerting enabled for Matrix profile ID %v", id)
	if c.Alerts.Matrix[id].Server == "" {
		matrixErrors = append(matrixErrors, fmt.Sprintf("No Matrix homeserver specified! Profile ID %v", id))
	}
	// Check username / auth token
	if c.Alerts.Matrix[id].Username == "" {
		matrixErrors = append(matrixErrors, fmt.Sprintf("No Matrix username specified! Profile ID %v", id))
	}
	if c.Alerts.Matrix[id].Password == "" {
		matrixErrors = append(matrixErrors, fmt.Sprintf("No Matrix password specified! Profile ID %v", id))
	}
	if c.Alerts.Matrix[id].RoomID == "" {
		matrixErrors = append(matrixErrors, fmt.Sprintf("No Matrix room ID specified! Profile ID %v", id))
	}
	// Check template syntax
	if msg := validateTemplate("Matrix", c.Alerts.Matrix[id].Template); msg != "" {
		matrixErrors = append(matrixErrors, msg+fmt.Sprintf(" Profile ID %v", id))
	}
	return matrixErrors
}

func (c *Config) validateMattermost(id int) []string {
	var mattermostErrors []string
	log.Debug().Msgf("Alerting enabled for Mattermost profile ID %v", id)
	if c.Alerts.Mattermost[id].Webhook == "" {
		mattermostErrors = append(mattermostErrors, fmt.Sprintf("No Mattermost webhook specified! Profile ID %v", id))
	}
	// Set default priority if not specified
	if c.Alerts.Mattermost[id].Priority == "" {
		c.Alerts.Mattermost[id].Priority = "standard"
	}
	// Check valid priority if set
	validPriorities := []string{"standard", "important", "urgent"}
	if !slices.Contains(validPriorities, strings.ToLower(c.Alerts.Mattermost[id].Priority)) {
		mattermostErrors = append(mattermostErrors, fmt.Sprintf("Invalid priority for Mattermost (valid: standard, urgent, or important). Profile ID %v", id))
	}
	// Check template syntax
	if msg := validateTemplate("Mattermost", c.Alerts.Mattermost[id].Template); msg != "" {
		mattermostErrors = append(mattermostErrors, msg+fmt.Sprintf(" Profile ID %v", id))
	}
	return mattermostErrors
}

func (c *Config) validateNtfy(id int) []string {
	var ntfyErrors []string
	log.Debug().Msgf("Alerting enabled for Ntfy profile ID %v", id)
	if c.Alerts.Ntfy[id].Server == "" {
		ntfyErrors = append(ntfyErrors, fmt.Sprintf("No Ntfy server specified! Profile ID %v", id))
	}
	if c.Alerts.Ntfy[id].Topic == "" {
		ntfyErrors = append(ntfyErrors, fmt.Sprintf("No Ntfy topic specified! Profile ID %v", id))
	}
	// Check template syntax
	if msg := validateTemplate("Ntfy", c.Alerts.Ntfy[id].Template); msg != "" {
		ntfyErrors = append(ntfyErrors, msg+fmt.Sprintf("Profile ID %v", id))
	}

	// Check HTTP header template syntax
	if msg := validateTemplate("Ntfy HTTP Headers", c.Alerts.General.Title); msg != "" {
		ntfyErrors = append(ntfyErrors, msg+fmt.Sprintf("Profile ID %v", id))
	}

	return ntfyErrors
}

func (c *Config) validatePushover(id int) []string {
	var pushoverErrors []string
	log.Debug().Msgf("Alerting enabled for Pushover profile ID %v", id)
	if c.Alerts.Pushover[id].Token == "" {
		pushoverErrors = append(pushoverErrors, fmt.Sprintf("No Pushover API token specified! Profile ID %v", id))
	}
	if c.Alerts.Pushover[id].Userkey == "" {
		pushoverErrors = append(pushoverErrors, fmt.Sprintf("No Pushover user key specified! Profile ID %v", id))
	}
	if c.Alerts.Pushover[id].Priority < -2 || c.Alerts.Pushover[id].Priority > 2 {
		pushoverErrors = append(pushoverErrors, fmt.Sprintf("Pushover priority must be between -2 and 2! Profile ID %v", id))
	}
	// Priority 2 is emergency, needs a retry interval & expiration set
	if c.Alerts.Pushover[id].Priority == 2 {
		if c.Alerts.Pushover[id].Retry == 0 || c.Alerts.Pushover[id].Expire == 0 {
			pushoverErrors = append(pushoverErrors, fmt.Sprintf("Pushover retry interval & expiration must be set with priority 2! Profile ID %v", id))
		}
		if c.Alerts.Pushover[id].Retry < 30 {
			pushoverErrors = append(pushoverErrors, fmt.Sprintf("Pushover retry cannot be less than 30 seconds! Profile ID %v", id))
		}
	}
	if c.Alerts.Pushover[id].TTL < 0 {
		pushoverErrors = append(pushoverErrors, fmt.Sprintf("Pushover TTL cannot be negative! Profile ID %v", id))
	}

	// Check template syntax
	if msg := validateTemplate("Pushover", c.Alerts.Pushover[id].Template); msg != "" {
		pushoverErrors = append(pushoverErrors, msg+fmt.Sprintf("Profile ID %v", id))
	}
	return pushoverErrors
}

func (c *Config) validateSignal(id int) []string {
	var signalErrors []string
	log.Debug().Msgf("Alerting enabled for Signal profile ID %v", id)
	if c.Alerts.Signal[id].Server == "" {
		signalErrors = append(signalErrors, fmt.Sprintf("No Signal server specified! Profile ID %v", id))
	}
	if c.Alerts.Signal[id].Account == "" {
		signalErrors = append(signalErrors, fmt.Sprintf("No Signal account specified! Profile ID %v", id))
	}
	// Check if Signal server URL contains protocol, assume HTTP if not specified
	if !strings.Contains(c.Alerts.Signal[id].Server, "http://") && !strings.Contains(c.Alerts.Signal[id].Server, "https://") {
		log.Debug().Msgf("No protocol specified on Signal Server. Assuming http://. If this is incorrect, please adjust the config file. Profile ID %v", id)
		c.Alerts.Signal[id].Server = fmt.Sprintf("http://%s", c.Alerts.Signal[id].Server)
	}
	// Check recipients list
	if len(c.Alerts.Signal[id].Recipients) == 0 {
		log.Debug().Msgf("No message recipients configured for Signal. Profile ID %v", id)
	}
	// Check template syntax
	if msg := validateTemplate("Signal", c.Alerts.Signal[id].Template); msg != "" {
		signalErrors = append(signalErrors, msg+fmt.Sprintf(" Profile ID %v", id))
	}
	return signalErrors
}

func (c *Config) validateSMTP(id int) []string {
	var smtpErrors []string
	authTypes := []string{"plain", "plain-noenc", "login", "login-noenc", "noauth", "cram-md5", "xoauth2", "scram-sha-1", "scram-sha-1-plus", "scram-sha-256", "scram-sha-256-plus", "autodiscover"}
	validThreading := []string{"day", "camera", "zone"}
	log.Debug().Msgf("Alerting enabled for SMTP profile ID %v", id)
	if c.Alerts.SMTP[id].Server == "" {
		smtpErrors = append(smtpErrors, fmt.Sprintf("No SMTP server specified! Profile ID %v", id))
	}
	if c.Alerts.SMTP[id].Recipient == "" {
		smtpErrors = append(smtpErrors, fmt.Sprintf("No SMTP recipients specified! Profile ID %v", id))
	}
	if c.Alerts.SMTP[id].AuthType == "" {
		c.Alerts.SMTP[id].AuthType = "plain"
	}
	if !slices.Contains(authTypes, strings.ToLower(c.Alerts.SMTP[id].AuthType)) {
		smtpErrors = append(smtpErrors, fmt.Sprintf("Invalid SMTP Authentication type. Profile ID %v", id))
	}
	if c.Alerts.SMTP[id].User != "" && c.Alerts.SMTP[id].Password == "" {
		smtpErrors = append(smtpErrors, fmt.Sprintf("SMTP username in config, but no password provided! Profile ID %v", id))
	}
	if c.Alerts.SMTP[id].Port == 0 {
		c.Alerts.SMTP[id].Port = 25
	}
	if c.Alerts.SMTP[id].Thread == "" {
		c.Alerts.SMTP[id].Thread = "day"
	}
	if !slices.Contains(validThreading, c.Alerts.SMTP[id].Thread) {
		smtpErrors = append(smtpErrors, fmt.Sprintf("SMTP threading must be `day` or `camera`. Profile ID %v", id))
	}
	// Copy `user` to `from` if `from` not explicitly configured
	if c.Alerts.SMTP[id].From == "" && c.Alerts.SMTP[id].User != "" {
		c.Alerts.SMTP[id].From = c.Alerts.SMTP[id].User
	}
	// Check template syntax
	if msg := validateTemplate("SMTP", c.Alerts.SMTP[id].Template); msg != "" {
		smtpErrors = append(smtpErrors, msg+fmt.Sprintf(" Profile ID %v", id))
	}

	return smtpErrors
}

func (c *Config) validateTelegram(id int) []string {
	var telegramErrors []string
	log.Debug().Msgf("Alerting enabled for Telegram profile ID %v", id)
	if c.Alerts.Telegram[id].ChatID == 0 {
		telegramErrors = append(telegramErrors, fmt.Sprintf("No Telegram Chat ID specified! Profile ID %v", id))
	}
	if c.Alerts.Telegram[id].Token == "" {
		telegramErrors = append(telegramErrors, fmt.Sprintf("No Telegram bot token specified! Profile ID %v", id))
	}
	// Check template syntax
	if msg := validateTemplate("Telegram", c.Alerts.Telegram[id].Template); msg != "" {
		telegramErrors = append(telegramErrors, msg+fmt.Sprintf(" Profile ID %v", id))
	}
	// Check ffmpeg is available if clips are to be transcoded
	if c.Alerts.Telegram[id].ClipTranscode {
		if _, err := exec.LookPath("ffmpeg"); err != nil {
			telegramErrors = append(telegramErrors, fmt.Sprintf("Telegram clip_transcode requires ffmpeg, which was not found! Profile ID %v", id))
		}
	}
	return telegramErrors
}

func (c *Config) validateWebhook(id int) []string {
	var webhookErrors []string
	log.Debug().Msgf("Alerting enabled for Webhook profile ID %v", id)
	if c.Alerts.Webhook[id].Server == "" {
		webhookErrors = append(webhookErrors, fmt.Sprintf("No Webhook server specified! Profile ID %v", id))
	}
	// Check HTTP header template syntax
	if msg := validateTemplate("Webhook HTTP Headers", c.Alerts.General.Title); msg != "" {
		webhookErrors = append(webhookErrors, msg+fmt.Sprintf("Profile ID %v", id))
	}

	return webhookErrors
}

func (c *Config) validateAlertingEnabled() string {
	// Check to ensure at least one alert provider is configured
	for _, profile := range c.Alerts.AppriseAPI {
		if profile.Enabled {
			return ""
		}
	}
	for _, profile := range c.Alerts.Bark {
		if profile.Enabled {
			return ""
		}
	}
	for _, profile := range c.Alerts.Discord {
		if profile.Enabled {
			return ""
		}
	}
	for _, profile := range c.Alerts.Gotify {
		if profile.Enabled {
			return ""
		}
	}
	for _, profile := range c.Alerts.Matrix {
		if profile.Enabled {
			return ""
		}
	}
	for _, profile := range c.Alerts.Mattermost {
		if profile.Enabled {
			return ""
		}
	}
	for _, profile := range c.Alerts.Ntfy {
		if profile.Enabled {
			return ""
		}
	}
	for _, profile := range c.Alerts.Pushover {
		if profile.Enabled {
			return ""
		}
	}
	for _, profile := range c.Alerts.Signal {
		if profile.Enabled {
			return ""
		}
	}
	for _, profile := range c.Alerts.SMTP {
		if profile.Enabled {
			return ""
		}
	}
	for _, profile := range c.Alerts.Telegram {
		if profile.Enabled {
			return ""
		}
	}
	for _, profile := range c.Alerts.Webhook {
		if profile.Enabled {
			return ""
		}
	}

	return "No alerting methods have been configured. Please check config file syntax!"
}

func (c *Config) validateAppMonitoring() []string {
	var monitoringErrors []string
	log.Debug().Msg("App monitoring enabled.")
	if c.Monitor.Interval == 0 {
		c.Monitor.Interval = 60
	}
	if c.Monitor.URL == "" {
		monitoringErrors = append(monitoringErrors, "App monitor enabled but no URL specified!")
	}
	return monitoringErrors
}

func validateTemplate(provider, customTemplate string) string {
	var templateError string
	_, err := template.New("").Parse(customTemplate)
	if err != nil {
		templateError = fmt.Sprintf("Failed to parse %s template: %s", provider, err.Error())
	}
	return templateError
}

// validateActions checks the unified action-button settings
// (alerts.actions.callback_base_url and the per-profile
// actions_enabled / action_buttons / bark update fields). All profiles
// are checked, enabled or not, so a malformed value is caught at save
// time. A missing callback base URL is not an error: ntfy/Gotify
// buttons simply are not sent, and the console explains why.
func (c *Config) validateActions() []string {
	var errs []string
	if base := strings.TrimSpace(c.Alerts.Actions.CallbackBaseURL); base != "" {
		u, err := url.Parse(base)
		if err != nil || (u.Scheme != "http" && u.Scheme != "https") || u.Host == "" {
			errs = append(errs, "alerts.actions.callback_base_url: must be an http:// or https:// address the phone can reach, e.g. http://192.0.2.10:8000")
		} else if u.RawQuery != "" || u.Fragment != "" {
			errs = append(errs, "alerts.actions.callback_base_url: must not carry a query string or fragment")
		}
	}
	valid := map[string]bool{
		models.ActionAck: true, models.ActionSnooze: true,
		models.ActionSilence: true, models.ActionSilenceMorning: true,
		models.ActionSilenceAll: true, models.ActionRestore: true,
		models.ActionUseful: true, models.ActionFalseAlarm: true,
	}
	checkButtons := func(path string, buttons []string, max int) {
		if len(buttons) > max {
			errs = append(errs, fmt.Sprintf("%s: at most %d action buttons", path, max))
		}
		seen := map[string]bool{}
		for _, b := range buttons {
			if !valid[b] {
				errs = append(errs, fmt.Sprintf("%s: unknown action button %q (ack, snooze, silence, silence_morning, silence_all, restore, useful, false_alarm)", path, b))
			}
			if seen[b] {
				errs = append(errs, fmt.Sprintf("%s: duplicate action button %q", path, b))
			}
			seen[b] = true
		}
	}
	for i, p := range c.Alerts.Ntfy {
		checkButtons(fmt.Sprintf("alerts.ntfy.%d.action_buttons", i), p.ActionButtons, 3)
	}
	for i, p := range c.Alerts.Gotify {
		checkButtons(fmt.Sprintf("alerts.gotify.%d.action_buttons", i), p.ActionButtons, 3)
	}
	for i, p := range c.Alerts.Telegram {
		checkButtons(fmt.Sprintf("alerts.telegram.%d.action_buttons", i), p.ActionButtons, 4)
	}
	for i, p := range c.Alerts.Bark {
		if p.AckAction != "" && p.AckAction != "update" && p.AckAction != "delete" {
			errs = append(errs, fmt.Sprintf("alerts.bark.%d.ack_action: must be 'update' or 'delete'", i))
		}
	}
	return errs
}

// validateFeedback checks alerts.feedback (v0.4.0 WS-B). The fields are
// normalized to their defaults before this runs, so only explicit
// out-of-range values land here.
// validateSignals checks alerts.signals (v0.4.0 WS-D2/D3). Empty
// lists are the default and always valid; a rule that can never
// match (no model, a wildcard in a name, an out-of-range target) is
// rejected at save time instead of silently never firing.
func (c *Config) validateSignals() []string {
	var errs []string
	checkTargets := func(path string, targets []models.RoutingTarget) {
		for j, target := range targets {
			count, ok := providerProfileCount(c, target.Provider)
			if !ok {
				errs = append(errs, fmt.Sprintf("%s.targets.%d.provider: unknown provider %q in target", path, j, target.Provider))
				continue
			}
			if idx := models.DerefInt(target.Index, -1); idx < -1 || idx >= count {
				errs = append(errs, fmt.Sprintf("%s.targets.%d.index: target provider %q index %d is out of range (profiles: %d, use -1 for all profiles)", path, j, target.Provider, idx, count))
			}
		}
	}
	for i, rule := range c.Alerts.Signals.Classification {
		path := fmt.Sprintf("alerts.signals.classification.%d", i)
		if rule.Model == "" {
			errs = append(errs, path+".model: classification model must not be empty")
		} else if strings.ContainsAny(rule.Model, "/+#") {
			errs = append(errs, fmt.Sprintf("%s.model: model %q must be a single topic segment (no /, + or #)", path, rule.Model))
		}
		if strings.ContainsAny(rule.Camera, "/+#") {
			errs = append(errs, fmt.Sprintf("%s.camera: camera %q must be a single topic segment (no /, + or #)", path, rule.Camera))
		}
		for j, state := range rule.States {
			if strings.TrimSpace(state) == "" {
				errs = append(errs, fmt.Sprintf("%s.states.%d: state must not be empty", path, j))
			}
		}
		if n := rule.CooldownOrDefault(); n < 0 || n > 86400 {
			errs = append(errs, path+".cooldown_seconds: must be between 0 and 86400")
		}
		checkTargets(path, rule.Targets)
	}
	for i, rule := range c.Alerts.Signals.Audio {
		path := fmt.Sprintf("alerts.signals.audio.%d", i)
		if strings.ContainsAny(rule.Camera, "/+#") {
			errs = append(errs, fmt.Sprintf("%s.camera: camera %q must be a single topic segment (no /, + or #)", path, rule.Camera))
		}
		for j, typ := range rule.Types {
			if typ == "" || strings.ContainsAny(typ, "/+#") {
				errs = append(errs, fmt.Sprintf("%s.types.%d: audio type %q must be a single topic segment (no /, + or #)", path, j, typ))
			} else if typ == "dBFS" || typ == "rms" || typ == "transcription" || typ == "all" {
				errs = append(errs, fmt.Sprintf("%s.types.%d: %q is not an audio event type (numeric stream, aggregate or transcription)", path, j, typ))
			}
		}
		if n := rule.CooldownOrDefault(); n < 0 || n > 86400 {
			errs = append(errs, path+".cooldown_seconds: must be between 0 and 86400")
		}
		checkTargets(path, rule.Targets)
	}
	return errs
}

func (c *Config) validateFeedback() []string {
	var errs []string
	if n := c.Alerts.Feedback.FeedbackMinSamples(); n < 1 || n > 100 {
		errs = append(errs, "alerts.feedback.min_samples: must be between 1 and 100")
	}
	if n := c.Alerts.Feedback.FeedbackWindowDays(); n < 7 || n > 90 {
		errs = append(errs, "alerts.feedback.window_days: must be between 7 and 90")
	}
	return errs
}
