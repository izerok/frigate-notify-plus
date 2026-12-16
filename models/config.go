package models

import yaml "gopkg.in/yaml.v3"

type App struct {
	Mode     string   `koanf:"mode" yaml:"mode" json:"mode" enum:"events,reviews" doc:"Type of polling method used when connecting to Frigate" default:"reviews"`
	API      API      `koanf:"api" yaml:"api" json:"api" doc:"Frigate-Notify-Plus API settings"`
	Internal Internal `koanf:"internal" yaml:"internal,omitempty" json:"internal,omitempty" hidden:"true" doc:"Internal settings that alter the behavior of Frigate-Notify-Plus"`
}

type API struct {
	Enabled bool `koanf:"enabled" yaml:"enabled" json:"enabled" doc:"Enable Frigate-Notify-Plus API server" enum:"true,false" default:"false"`
	Port    int  `koanf:"port" yaml:"port,omitempty" json:"port,omitempty" doc:"API server port" minimum:"1" maximum:"65535" default:"8000"`
}

type Internal struct {
	HTTP HTTP `koanf:"http" yaml:"http,omitempty" json:"http,omitempty" doc:"Frigate-Notify-Plus outbound HTTP settings"`
}

type HTTP struct {
	Timeout  int `koanf:"timeout" yaml:"timeout,omitempty" json:"timeout,omitempty" doc:"Outbound HTTP timeout" default:"10"`
	Attempts int `koanf:"attempts" yaml:"attempts,omitempty" json:"attempts,omitempty" doc:"Max attempts trying to connect to HTTP endpoint" default:"6"`
}

type Frigate struct {
	Server       string              `koanf:"server" yaml:"server" json:"server" validate:"required" example:"http://192.0.2.10:5000" doc:"Server hostname, IP address, or URL for Frigate"`
	Insecure     bool                `koanf:"ignoressl" yaml:"ignoressl,omitempty" json:"ignoressl,omitempty" enum:"true,false" doc:"Ignore TLS/SSL errors" default:"false"`
	PublicURL    string              `koanf:"public_url" yaml:"public_url,omitempty" json:"public_url,omitempty" example:"https://frigate.test" doc:"Public/External-reachable URL for Frigate" default:""`
	Username     string              `koanf:"username" yaml:"username,omitempty" json:"username,omitempty" doc:"Frigate username" default:""`
	Password     string              `koanf:"password" yaml:"password,omitempty" json:"password,omitempty" doc:"Frigate password" default:""`
	Headers      []map[string]string `koanf:"headers" yaml:"headers,omitempty" json:"headers,omitempty" doc:"HTTP headers to include with requests to Frigate"`
	StartupCheck StartupCheck        `koanf:"startup_check" yaml:"startup_check,omitempty" json:"startup_check,omitempty" doc:"Check connectivity to Frigate at app startup"`
	WebAPI       WebAPI              `koanf:"webapi" yaml:"webapi,omitempty" json:"webapi,omitempty" doc:"Event collection via Frigate API"`
	MQTT         MQTT                `koanf:"mqtt" yaml:"mqtt,omitempty" json:"mqtt,omitempty" doc:"Event collection via MQTT"`
	Cameras      Cameras             `koanf:"cameras" yaml:"cameras,omitempty" json:"cameras,omitempty" doc:"Camera settings"`
}

type StartupCheck struct {
	Attempts int `koanf:"attempts" yaml:"attempts,omitempty" json:"attempts,omitempty" doc:"Maximum attempts for connecting to Frigate" minimum:"1" maximum:"10000000" default:"5"`
	Interval int `koanf:"interval" yaml:"interval,omitempty" json:"interval,omitempty" doc:"Interval for connection attempts" minimum:"1" maximum:"10000000" default:"30"`
}

type WebAPI struct {
	Enabled  bool `koanf:"enabled" yaml:"enabled" json:"enabled" enum:"true,false" doc:"Enable event collection via Frigate API" default:"false"`
	Interval int  `koanf:"interval" yaml:"interval,omitempty" json:"interval,omitempty" doc:"Interval of API event collection from Frigate" minimum:"1" maximum:"65535" default:"30"`
	TestMode bool `koanf:"testmode" yaml:"testmode,omitempty" json:"testmode,omitempty" enum:"true,false" doc:"Used for testing only" hidden:"true" default:"false"`
}

type MQTT struct {
	Enabled     bool   `koanf:"enabled" yaml:"enabled" json:"enabled" enum:"true,false" doc:"Enable event collection via MQTT" default:"false"`
	Server      string `koanf:"server" yaml:"server,omitempty" json:"server,omitempty" doc:"MQTT server address" default:""`
	Port        int    `koanf:"port" yaml:"port,omitempty" json:"port,omitempty" doc:"MQTT port" minimum:"1" maximum:"65535" default:"1883"`
	ClientID    string `koanf:"clientid" yaml:"clientid,omitempty" json:"clientid,omitempty" doc:"MQTT client ID" default:"frigate-notify-plus"`
	Username    string `koanf:"username" yaml:"username,omitempty" json:"username,omitempty" doc:"MQTT username" default:""`
	Password    string `koanf:"password" yaml:"password,omitempty" json:"password,omitempty" doc:"MQTT password" default:""`
	TopicPrefix string `koanf:"topic_prefix" yaml:"topic_prefix,omitempty" json:"topic_prefix,omitempty" doc:"MQTT topic prefix" default:"frigate"`
}

type Cameras struct {
	Exclude []string `koanf:"exclude" yaml:"exclude" json:"exclude" uniqueItems:"true" doc:"Exclude cameras from alerting"`
}

type Alerts struct {
	General      General        `koanf:"general" yaml:"general,omitempty" json:"general,omitempty" doc:"Common alert settings"`
	Quiet        Quiet          `koanf:"quiet" yaml:"quiet,omitempty" json:"quiet,omitempty" doc:"Alert quiet periods"`
	Zones        Zones          `koanf:"zones" yaml:"zones,omitempty" json:"zones,omitempty" doc:"Allow/Block zones from alerting"`
	Labels       Labels         `koanf:"labels" yaml:"labels,omitempty" json:"labels,omitempty" doc:"Allow/Block labels from alerting"`
	SubLabels    Labels         `koanf:"sublabels" yaml:"sublabels,omitempty" json:"sublabels,omitempty" doc:"Allow/Block sublabels from alerting"`
	LicensePlate LicensePlate   `koanf:"license_plate" yaml:"license_plate,omitempty" json:"license_plate,omitempty" doc:"License plate recognition settings"`
	AppriseAPI   []AppriseAPI   `koanf:"apprise_api" yaml:"apprise_api,omitempty" json:"apprise_api,omitempty" doc:"Apprise API notification settings"`
	Bark         []Bark         `koanf:"bark" yaml:"bark,omitempty" json:"bark,omitempty" doc:"Bark notification settings (iOS push via bark.day or a self-hosted server)"`
	Discord      []Discord      `koanf:"discord" yaml:"discord,omitempty" json:"discord,omitempty" doc:"Discord notification settings"`
	Gotify       []Gotify       `koanf:"gotify" yaml:"gotify,omitempty" json:"gotify,omitempty" doc:"Gotify notification settings"`
	Matrix       []Matrix       `koanf:"matrix" yaml:"matrix,omitempty" json:"matrix,omitempty" doc:"Matrix notification settings"`
	Mattermost   []Mattermost   `koanf:"mattermost" yaml:"mattermost,omitempty" json:"mattermost,omitempty" doc:"Mattermost notification settings"`
	Ntfy         []Ntfy         `koanf:"ntfy" yaml:"ntfy,omitempty" json:"ntfy,omitempty" doc:"Ntfy notification settings"`
	Pushover     []Pushover     `koanf:"pushover" yaml:"pushover,omitempty" json:"pushover,omitempty" doc:"Pushover notification settings"`
	Signal       []Signal       `koanf:"signal" yaml:"signal,omitempty" json:"signal,omitempty" doc:"Signal notification settings"`
	SMTP         []SMTP         `koanf:"smtp" yaml:"smtp,omitempty" json:"smtp,omitempty" doc:"SMTP notification settings"`
	Telegram     []Telegram     `koanf:"telegram" yaml:"telegram,omitempty" json:"telegram,omitempty" doc:"Telegram notification settings"`
	Webhook      []Webhook      `koanf:"webhook" yaml:"webhook,omitempty" json:"webhook,omitempty" doc:"Webhook notification settings"`
	Actions      ActionsConfig  `koanf:"actions" yaml:"actions,omitempty" json:"actions,omitempty" doc:"Notification action buttons (acknowledge / snooze / silence / useful / false alarm) and the callback address phones use to reach this console"`
	Feedback     FeedbackConfig `koanf:"feedback" yaml:"feedback,omitempty" json:"feedback,omitempty" doc:"Feedback loop: useful/false-alarm marking, the noise report and human-approved rule proposals (never applied automatically)"`
	Routing      Routing        `koanf:"routing" yaml:"routing,omitempty" json:"routing,omitempty" doc:"Routing rules that narrow an alert to selected providers; with no rules, or no matching rule, every eligible provider receives the alert"`
	Controls     ControlsConfig `koanf:"controls" yaml:"controls,omitempty" json:"controls,omitempty" doc:"Control-switch transports: generic MQTT publishing and the built-in HomeKit bridge"`
	Profiles     ProfilesConfig `koanf:"profiles" yaml:"profiles,omitempty" json:"profiles,omitempty" doc:"Frigate profile (0.18+) state display and manual switching over MQTT; switching is always an explicit console/scene action"`
	Signals      SignalsConfig  `koanf:"signals" yaml:"signals,omitempty" json:"signals,omitempty" doc:"State-classification and audio signal notification rules; empty (the default) means no signal notifications"`
}

// ProfilesConfig gates the Frigate profile card (v0.4.0 WS-D1).
// Pointer: nil means absent and reads as true. Enabled only turns on
// state display (the retained {prefix}/profile/state subscription)
// and allows the explicit switch actions; nothing switches by itself.
type ProfilesConfig struct {
	Enabled *bool `koanf:"enabled" yaml:"enabled,omitempty" json:"enabled,omitempty" doc:"Show the active Frigate profile and allow switching it from the console/scenes (Frigate 0.18+; switching clears Frigate runtime toggle overrides)" default:"true"`
}

// ProfilesEnabled reports whether profile display/control is on.
func (p ProfilesConfig) ProfilesEnabled() bool { return DerefBool(p.Enabled, true) }

// SignalsConfig holds the signal notification rules (v0.4.0 WS-D2/D3).
// Both lists default empty, which is exactly the pre-0.4.0 behaviour:
// classification states are tracked in memory for the console only and
// audio events are ignored.
type SignalsConfig struct {
	Classification []ClassificationSignalRule `koanf:"classification" yaml:"classification,omitempty" json:"classification,omitempty" doc:"Notify when a Frigate state-classification model changes state ({prefix}/<camera>/classification/<model>)"`
	Audio          []AudioSignalRule          `koanf:"audio" yaml:"audio,omitempty" json:"audio,omitempty" doc:"Notify on Frigate audio events ({prefix}/<camera>/audio/<type> ON edge, e.g. smoke_alarm, glass_break, scream)"`
}

// ClassificationSignalRule notifies when one state-classification model
// enters one of States (empty = any change). Camera empty matches all
// cameras. Targets empty sends to every enabled provider.
type ClassificationSignalRule struct {
	Camera          string          `koanf:"camera" yaml:"camera,omitempty" json:"camera,omitempty" doc:"Camera this rule applies to; empty matches all cameras"`
	Model           string          `koanf:"model" yaml:"model,omitempty" json:"model,omitempty" doc:"State-classification model name as configured in Frigate (the last topic segment)"`
	States          []string        `koanf:"states" yaml:"states,omitempty" json:"states,omitempty" doc:"States that notify; empty notifies on any change"`
	CooldownSeconds *int            `koanf:"cooldown_seconds" yaml:"cooldown_seconds,omitempty" json:"cooldown_seconds,omitempty" doc:"Minimum seconds between notifications from this rule for the same camera/model (0-86400)" minimum:"0" maximum:"86400" default:"0"`
	Targets         []RoutingTarget `koanf:"targets" yaml:"targets,omitempty" json:"targets,omitempty" doc:"Provider profiles that receive this signal; empty sends to every enabled provider"`
}

// CooldownOrDefault reports the rule cooldown in seconds.
func (r ClassificationSignalRule) CooldownOrDefault() int { return DerefInt(r.CooldownSeconds, 0) }

// AudioSignalRule notifies on the ON edge of the listed audio types.
// Camera empty matches all cameras; Types empty matches every audio
// type (the dBFS/rms/transcription streams and the "all" aggregate are
// never signal types). Targets empty sends to every enabled provider.
type AudioSignalRule struct {
	Camera          string          `koanf:"camera" yaml:"camera,omitempty" json:"camera,omitempty" doc:"Camera this rule applies to; empty matches all cameras"`
	Types           []string        `koanf:"types" yaml:"types,omitempty" json:"types,omitempty" doc:"Audio types that notify, e.g. smoke_alarm, glass_break, scream; empty matches all types"`
	CooldownSeconds *int            `koanf:"cooldown_seconds" yaml:"cooldown_seconds,omitempty" json:"cooldown_seconds,omitempty" doc:"Minimum seconds between notifications from this rule for the same camera/type (0-86400)" minimum:"0" maximum:"86400" default:"300"`
	Targets         []RoutingTarget `koanf:"targets" yaml:"targets,omitempty" json:"targets,omitempty" doc:"Provider profiles that receive this signal; empty sends to every enabled provider"`
}

// CooldownOrDefault reports the rule cooldown in seconds (default 300:
// audio is a level signal and would otherwise repeat while ON).
func (r AudioSignalRule) CooldownOrDefault() int { return DerefInt(r.CooldownSeconds, 300) }

// ControlsConfig holds the control-switch transports. Switch definitions
// and states live in switches.json, not here; these settings only decide
// whether each transport runs and which MQTT topic prefix it publishes
// under. The *bool fields use pointers (see models/pointers.go): a nil
// means the key was absent and reads as the documented default, so an
// explicit false in a config PUT is never silently replaced. No `default:`
// tags on new fields.
type ControlsConfig struct {
	MqttEnabled    *bool  `koanf:"mqtt_enabled" yaml:"mqtt_enabled,omitempty" json:"mqtt_enabled,omitempty" doc:"Publish switch state to MQTT and accept set commands (needs frigate.mqtt enabled)"`
	TopicPrefix    string `koanf:"topic_prefix" yaml:"topic_prefix,omitempty" json:"topic_prefix,omitempty" doc:"MQTT topic prefix for switch state/set/availability topics"`
	HomekitEnabled *bool  `koanf:"homekit_enabled" yaml:"homekit_enabled,omitempty" json:"homekit_enabled,omitempty" doc:"Run the built-in HomeKit (HAP) bridge on :51826"`
}

// ActionsConfig holds the unified notification-action settings
// (v0.3.0 WS-B). CallbackBaseURL is the address a phone can reach this
// console at — a LAN address, a VPN address, or a public HTTPS reverse
// proxy. ntfy/Gotify action buttons are executed by the phone/browser
// itself, so without a reachable base URL those buttons are not sent at
// all. Telegram buttons do not need it (outbound long polling).
type ActionsConfig struct {
	CallbackBaseURL string `koanf:"callback_base_url" yaml:"callback_base_url,omitempty" json:"callback_base_url,omitempty" doc:"Address phones use to reach this console for ntfy/Gotify action buttons, e.g. http://192.0.2.10:8000 or a public HTTPS reverse-proxy address. Empty disables ntfy/Gotify buttons."`
}

// Action button kinds a profile may carry (alerts.<provider>[].action_buttons).
// Empty means the provider default set.
const (
	ActionAck            = "ack"
	ActionSnooze         = "snooze"
	ActionSilence        = "silence"
	ActionSilenceMorning = "silence_morning"
	ActionSilenceAll     = "silence_all"
	ActionRestore        = "restore"
	// Feedback verdicts (v0.4.0 WS-B): quality judgements, independent
	// of ack (ack = handled, useful/false_alarm = was it worth sending).
	ActionUseful     = "useful"
	ActionFalseAlarm = "false_alarm"
)

// FeedbackConfig holds the feedback-loop settings (v0.4.0 WS-B).
// Pointer fields (see models/pointers.go): nil means absent and reads
// as the documented default; Validate normalizes nil to the default.
// Enabled only gates recording + the report: the useful/false-alarm
// buttons still appear solely on profiles that explicitly select them
// in action_buttons, so turning this on changes no notification.
type FeedbackConfig struct {
	Enabled    *bool `koanf:"enabled" yaml:"enabled,omitempty" json:"enabled,omitempty" doc:"Record useful/false-alarm feedback and build the noise report with rule proposals (proposals are never applied without human approval)" default:"true"`
	MinSamples *int  `koanf:"min_samples" yaml:"min_samples,omitempty" json:"min_samples,omitempty" doc:"Minimum marked notifications before a noise proposal may fire (1-100)" minimum:"1" maximum:"100" default:"5"`
	WindowDays *int  `koanf:"window_days" yaml:"window_days,omitempty" json:"window_days,omitempty" doc:"Trailing window in days for the noise report and proposals (7-90)" minimum:"7" maximum:"90" default:"14"`
}

// FeedbackEnabled reports whether feedback recording/reporting is on.
func (f FeedbackConfig) FeedbackEnabled() bool { return DerefBool(f.Enabled, true) }

// FeedbackMinSamples reports the proposal sample floor.
func (f FeedbackConfig) FeedbackMinSamples() int { return DerefInt(f.MinSamples, 5) }

// FeedbackWindowDays reports the noise/proposal window in days.
func (f FeedbackConfig) FeedbackWindowDays() int { return DerefInt(f.WindowDays, 14) }

// MQTTEnabled reports whether switch state is published to MQTT.
func (c ControlsConfig) MQTTEnabled() bool { return DerefBool(c.MqttEnabled, true) }

// HomeKitEnabled reports whether the built-in HomeKit bridge runs.
func (c ControlsConfig) HomeKitEnabled() bool { return DerefBool(c.HomekitEnabled, true) }

// TopicPrefixOrDefault returns the configured MQTT topic prefix.
func (c ControlsConfig) TopicPrefixOrDefault() string {
	if c.TopicPrefix == "" {
		return "frigate-notify-plus"
	}
	return c.TopicPrefix
}

// Routing holds the ordered routing rules evaluated for each alert. Rules
// are tried in order; the targets of every matching rule are combined.
type Routing struct {
	// NoMatch decides what happens when rules exist but none matches:
	// "all" (the default, and the pre-v0.3.0 behaviour) sends to every
	// eligible provider; "none" is strict routing and sends nowhere.
	// Semantic-trigger alerts ignore this setting: they only ever send
	// through a rule that names their trigger.
	NoMatch          string           `koanf:"no_match" yaml:"no_match,omitempty" json:"no_match,omitempty" enum:"all,none" doc:"When no routing rule matches: all sends to every eligible provider (default, previous behaviour), none sends nowhere (strict routing)" default:"all"`
	SemanticTriggers SemanticTriggers `koanf:"semantic_triggers" yaml:"semantic_triggers,omitempty" json:"semantic_triggers,omitempty" doc:"Frigate semantic-trigger consumption (frigate/triggers MQTT topic)"`
	Rules            []RoutingRule    `koanf:"rules" yaml:"rules,omitempty" json:"rules,omitempty" doc:"Routing rules, evaluated in order"`
	Escalation       []EscalationRule `koanf:"escalation" yaml:"escalation,omitempty" json:"escalation,omitempty" doc:"GenAI escalation rules: when a GenAI update reaches MinThreat, a fresh alert is sent to the rule targets in addition to the caption edit on the originally notified channels"`
}

// NoMatchOrDefault returns the effective no-match policy: anything other
// than an explicit "none" keeps the historical send-to-all behaviour, so
// an absent or unrecognised value can never silently swallow alerts.
func (r Routing) NoMatchOrDefault() string {
	if r.NoMatch == "none" {
		return "none"
	}
	return "all"
}

// SemanticTriggers configures consumption of Frigate's semantic
// triggers. Off by default: a trigger alert is an extra notification on
// top of the review alert for the same event, so it only sends when a
// routing rule explicitly names the trigger.
type SemanticTriggers struct {
	Enabled *bool `koanf:"enabled" yaml:"enabled,omitempty" json:"enabled,omitempty" doc:"Consume Frigate semantic triggers from the {topic_prefix}/triggers MQTT topic; a trigger only notifies through a routing rule listing its name in triggers" default:"false"`
}

// SemanticTriggersEnabled reports whether semantic triggers are consumed.
func (r Routing) SemanticTriggersEnabled() bool {
	return DerefBool(r.SemanticTriggers.Enabled, false)
}

// EscalationRule sends a FRESH alert when a GenAI update for an already
// notified review reaches MinThreat. The initial alert carries threat 0 (no
// GenAI data yet), so a "critical goes everywhere" rule cannot fire on the
// initial alert; escalation closes that gap. Each (review, rule) pair fires
// at most once, but a later update with a still-higher threat can fire a
// higher rule.
type EscalationRule struct {
	MinThreat *int            `koanf:"min_threat" yaml:"min_threat,omitempty" json:"min_threat,omitempty" doc:"Minimum threat level (0 Normal, 1 Suspicious, 2 Critical) a GenAI update must reach to escalate" default:"1"`
	Targets   []RoutingTarget `koanf:"targets" yaml:"targets,omitempty" json:"targets,omitempty" doc:"Provider profiles that receive the fresh escalation alert"`
}

// RoutingRule narrows an alert to selected provider profiles. Every
// non-empty condition list must match (OR within a list); an empty list
// matches everything.
type RoutingRule struct {
	Name      string   `koanf:"name" yaml:"name,omitempty" json:"name,omitempty" doc:"Rule name, shown in validation errors and in the delivery ledger" default:""`
	Enabled   *bool    `koanf:"enabled" yaml:"enabled,omitempty" json:"enabled,omitempty" doc:"Whether this rule participates in routing; absent means enabled, so old configs keep working" default:"true"`
	Cameras   []string `koanf:"cameras" yaml:"cameras,omitempty" json:"cameras,omitempty" doc:"Cameras this rule applies to; empty matches all cameras"`
	Labels    []string `koanf:"labels" yaml:"labels,omitempty" json:"labels,omitempty" doc:"Labels this rule applies to; empty matches all labels"`
	Zones     []string `koanf:"zones" yaml:"zones,omitempty" json:"zones,omitempty" doc:"Zones this rule applies to; empty matches all zones"`
	Sublabels []string `koanf:"sublabels" yaml:"sublabels,omitempty" json:"sublabels,omitempty" doc:"Sublabels this rule applies to; empty matches all sublabels"`
	MinThreat *int     `koanf:"min_threat" yaml:"min_threat,omitempty" json:"min_threat,omitempty" doc:"Minimum threat level (0 Normal, 1 Suspicious, 2 Critical) an event must reach to match this rule; -1 matches any threat level" default:"-1"`
	// MaxThreat caps the threat level a rule matches, for "low threat
	// only to the quiet channel" rules. Unlike MinThreat, a capped rule
	// never matches an event whose threat is still unknown (no GenAI
	// data yet): unknown is not Normal.
	MaxThreat *int `koanf:"max_threat" yaml:"max_threat,omitempty" json:"max_threat,omitempty" doc:"Maximum threat level (0 Normal, 1 Suspicious, 2 Critical) an event may have to match this rule; -1 means no cap. A capped rule does not match events whose threat level is unknown yet" default:"-1"`
	// Triggers lists Frigate semantic-trigger names. A rule with
	// triggers only matches semantic-trigger alerts naming one of them,
	// and a trigger alert only matches such rules; ordinary review /
	// event alerts never match a trigger rule.
	Triggers        []string        `koanf:"triggers" yaml:"triggers,omitempty" json:"triggers,omitempty" doc:"Frigate semantic-trigger names this rule applies to; empty means an ordinary rule that never matches semantic-trigger alerts"`
	MinTriggerScore *float64        `koanf:"min_trigger_score" yaml:"min_trigger_score,omitempty" json:"min_trigger_score,omitempty" doc:"Minimum semantic-trigger score (0-1) required to match this rule" minimum:"0" maximum:"1" default:"0"`
	Targets         []RoutingTarget `koanf:"targets" yaml:"targets,omitempty" json:"targets,omitempty" doc:"Provider profiles that receive alerts matching this rule"`
}

// EnabledOrDefault reports whether the rule participates in routing.
func (r RoutingRule) EnabledOrDefault() bool { return DerefBool(r.Enabled, true) }

// RoutingTarget selects provider profiles by name and index. Index -1
// selects every profile of that provider.
type RoutingTarget struct {
	Provider string `koanf:"provider" yaml:"provider,omitempty" json:"provider,omitempty" doc:"Provider key, e.g. webhook, telegram, ntfy" default:""`
	Index    *int   `koanf:"index" yaml:"index,omitempty" json:"index,omitempty" doc:"Profile index within the provider (0-based); -1 selects all profiles of the provider" default:"-1"`
}

type General struct {
	Cooldown                int            `koanf:"cooldown" json:"cooldown,omitempty" yaml:"cooldown" minimum:"0" default:"0" doc:"Seconds to wait between notifications from any camera; 0 disables the global cooldown"`
	MaxNotificationsPerHour int            `koanf:"max_notifications_per_hour" yaml:"max_notifications_per_hour,omitempty" json:"max_notifications_per_hour,omitempty" doc:"Maximum dispatched alerts per rolling hour across all providers (0 = unlimited); filtered, muted and cooled-down alerts do not count, test alerts are exempt, GenAI updates and escalations do count" default:"0"`
	VisitMerge              string         `koanf:"visit_merge" json:"visit_merge,omitempty" yaml:"visit_merge,omitempty" enum:"quiet,balanced,sensitive,off" default:"balanced" doc:"One alert per visit: repeat alerts for the same camera and label inside a quiet window are merged and summarised once (quiet=10m, balanced=5m, sensitive=2m, off=never merge). Unset means balanced, unless a cooldown is already configured, in which case the existing cooldown keeps governing alone until a level is chosen explicitly"`
	CameraCooldown          map[string]int `koanf:"camera_cooldown" json:"camera_cooldown,omitempty" yaml:"camera_cooldown,omitempty" doc:"Per-camera notification cooldowns in seconds; omitted cameras have no camera-specific cooldown"`
	Title                   string         `koanf:"title" yaml:"title,omitempty" json:"title,omitempty" doc:"Notification title" default:"Frigate Alert"`
	// Language is the language of backend-generated notification text
	// (disconnect alerts, statistics/scheduled digests). Unset means zh,
	// the historical behaviour; the console UI language is separate
	// (browser-local) and never rewrites this.
	Language         string           `koanf:"language" yaml:"language,omitempty" json:"language,omitempty" enum:"zh,en" doc:"Language of backend-generated notification text (disconnect alerts, statistics and scheduled digests): zh or en; unset means zh" default:"zh"`
	TimeFormat       string           `koanf:"timeformat" yaml:"timeformat,omitempty" json:"timeformat,omitempty" doc:"Time format used in notifications" default:""`
	NoSnap           string           `koanf:"nosnap,omitempty" yaml:"nosnap,omitempty" json:"nosnap" enum:"allow,drop" doc:"Allow/Drop events if they do not have a snapshot" default:"allow"`
	SnapBbox         bool             `koanf:"snap_bbox,omitempty" yaml:"snap_bbox,omitempty" json:"snap_bbox" enum:"true,false" doc:"Include bounding box on snapshots" default:"false"`
	SnapTimestamp    bool             `koanf:"snap_timestamp,omitempty" yaml:"snap_timestamp,omitempty" json:"snap_timestamp" enum:"true,false" doc:"Include timestamp on snapshots" default:"false"`
	SnapCrop         bool             `koanf:"snap_crop,omitempty" yaml:"snap_crop,omitempty" json:"snap_crop" enum:"true,false" doc:"Crop snapshots" default:"false"`
	SnapHiRes        bool             `koanf:"snap_hires" yaml:"snap_hires,omitempty" json:"snap_hires,omitempty" enum:"true,false" doc:"Collect snapshot from camera recording stream" default:"false"`
	MaxSnapRetry     int              `koanf:"max_snap_retry,omitempty" yaml:"max_snap_retry,omitempty" json:"max_snap_retry" doc:"Maximum number of retry attempts when snapshot is not ready yet" default:"10"`
	NotifyOnce       bool             `koanf:"notify_once,omitempty" yaml:"notify_once,omitempty" json:"notify_once" enum:"true,false" doc:"Only notify once per event (For app mode: events)" default:"false"`
	NotifyDetections bool             `koanf:"notify_detections,omitempty" yaml:"notify_detections,omitempty" json:"notify_detections" enum:"true,false" doc:"Enable notifications on detection (For app mode: reviews)" default:"false"`
	RecheckDelay     int              `koanf:"recheck_delay" yaml:"recheck_delay,omitempty" json:"recheck_delay,omitempty" default:"0" doc:"Delay before re-checking event details from Frigate"`
	AudioOnly        string           `koanf:"audio_only" yaml:"audio_only,omitempty" json:"audio_only,omitempty" enum:"allow,drop" doc:"Allow/Drop events that only contain audio detections" default:"allow"`
	HistoryRetention *int             `koanf:"history_retention" yaml:"history_retention,omitempty" json:"history_retention,omitempty" doc:"Notification history entries kept in the console and history.jsonl (100-5000)" minimum:"100" maximum:"5000" default:"100"`
	LedgerRetention  *int             `koanf:"ledger_retention" yaml:"ledger_retention,omitempty" json:"ledger_retention,omitempty" doc:"Delivery ledger entries kept in the console and history.jsonl, suppressions included (100-20000); unset falls back to history_retention, then 2000" minimum:"100" maximum:"20000" default:"2000"`
	StatsDigest      StatsDigest      `koanf:"stats_digest" yaml:"stats_digest,omitempty" json:"stats_digest,omitempty" doc:"Daily/weekly notification statistics digest"`
	IncidentGrouping IncidentGrouping `koanf:"incident_grouping" yaml:"incident_grouping,omitempty" json:"incident_grouping,omitempty" doc:"Cross-camera incident grouping: one person crossing several cameras rings once, repeats on new cameras fold in, one summary follows (off by default)"`
	SilenceRecap     SilenceRecap     `koanf:"silence_recap" yaml:"silence_recap,omitempty" json:"silence_recap,omitempty" doc:"One summary after a mute or quiet hours end, covering what was held back"`
	DisconnectAlerts DisconnectAlerts `koanf:"disconnect_alerts" yaml:"disconnect_alerts,omitempty" json:"disconnect_alerts,omitempty" doc:"Alerts when Frigate, MQTT or a camera disconnects (and recovers)"`
	DeliveryRetry    DeliveryRetry    `koanf:"delivery_retry" yaml:"delivery_retry,omitempty" json:"delivery_retry,omitempty" doc:"Redeliver alerts whose channel was temporarily unreachable (off by default)"`
	MQTTBackfill     MQTTBackfill     `koanf:"mqtt_backfill" yaml:"mqtt_backfill,omitempty" json:"mqtt_backfill,omitempty" doc:"Recover reviews missed while MQTT was disconnected, on reconnect (off by default)"`
	GenAI            GenAIConfig      `koanf:"genai" yaml:"genai,omitempty" json:"genai,omitempty" doc:"GenAI feature settings"`
	ThreatPriority   ThreatPriority   `koanf:"threat_priority" yaml:"threat_priority,omitempty" json:"threat_priority,omitempty" doc:"Per-threat-level notification priority per provider"`
	ThreatReremind   ThreatReremind   `koanf:"threat_reremind" yaml:"threat_reremind,omitempty" json:"threat_reremind,omitempty" doc:"Re-remind about unacknowledged Critical-threat reviews (off by default)"`
	Proxy            Proxy            `koanf:"proxy" yaml:"proxy,omitempty" json:"proxy,omitempty" doc:"Outbound proxy for notification delivery"`
	// UpdateCheckEnabled gates the periodic GitHub releases check that
	// powers the console update banner. Pointer: unset means on. The
	// check only reads the public releases feed (no user data) and
	// never updates anything by itself; off means zero outbound calls.
	UpdateCheckEnabled *bool `koanf:"update_check_enabled" yaml:"update_check_enabled,omitempty" json:"update_check_enabled,omitempty" doc:"Check GitHub releases for a newer version and show a console banner (never self-updates); unset means on" default:"true"`
	// AskGenAIEnabled gates the console "ask the notifications" GenAI
	// answer (v0.4.0 WS-C). Pointer: unset means on. The structured
	// ledger query always works; this only controls whether the
	// manually triggered GenAI answer may send ledger text to the
	// GenAI provider configured in Frigate. Off hides the button and
	// the API refuses the GenAI mode (structured results still return).
	AskGenAIEnabled *bool `koanf:"ask_genai_enabled" yaml:"ask_genai_enabled,omitempty" json:"ask_genai_enabled,omitempty" doc:"Allow the console ask-the-notifications GenAI answer (manual click only; sends ledger text to Frigate's configured GenAI provider); unset means on" default:"true"`
	// MetricsEnabled exposes GET /metrics (Prometheus text). Pointer:
	// unset means off. When the console password is on, /metrics
	// requires it too.
	MetricsEnabled *bool `koanf:"metrics_enabled" yaml:"metrics_enabled,omitempty" json:"metrics_enabled,omitempty" doc:"Expose Prometheus metrics at /metrics; unset means off" default:"false"`
}

// NotifyLanguage reports the effective backend notification language
// ("zh" unless explicitly "en").
func (g General) NotifyLanguage() string {
	if g.Language == "en" {
		return "en"
	}
	return "zh"
}

// UpdateCheckOn reports whether the release check may run.
func (g General) UpdateCheckOn() bool { return DerefBool(g.UpdateCheckEnabled, true) }

// AskGenAIOn reports whether the ask-the-notifications GenAI answer
// may run (structured queries are never gated by this).
func (g General) AskGenAIOn() bool { return DerefBool(g.AskGenAIEnabled, true) }

// MetricsOn reports whether /metrics is exposed.
func (g General) MetricsOn() bool { return DerefBool(g.MetricsEnabled, false) }

// EffectiveVisitMerge reports the visit-merge level actually in force.
// An explicit level always wins. Unset defaults to balanced for new
// installs, but a config that already carries a cooldown (global or
// per-camera) keeps its existing semantics untouched: merging stays
// off ("legacy") until the user picks a level explicitly, so upgrading
// never silently changes how often an existing setup notifies.
func (g General) EffectiveVisitMerge() string {
	switch g.VisitMerge {
	case "quiet", "balanced", "sensitive", "off":
		return g.VisitMerge
	}
	if g.Cooldown > 0 {
		return "legacy"
	}
	for _, secs := range g.CameraCooldown {
		if secs > 0 {
			return "legacy"
		}
	}
	return "balanced"
}

// VisitMergeWindowSeconds is the quiet window for a level: repeats of
// the same camera+label arriving before this much silence has passed
// fold into the visit instead of notifying again. 0 disables merging.
func VisitMergeWindowSeconds(level string) int {
	switch level {
	case "quiet":
		return 600
	case "balanced":
		return 300
	case "sensitive":
		return 120
	}
	return 0
}

// Proxy configures the outbound proxy used when delivering notifications.
// It applies to notification traffic (and the monitor check-in) only;
// connections to the Frigate server itself are never proxied.
type Proxy struct {
	URL     string   `koanf:"url" yaml:"url,omitempty" json:"url,omitempty" doc:"Proxy URL for outbound notifications: http://, https://, socks5:// or socks5h://, optionally with user:password@ credentials. Empty disables the proxy."`
	NoProxy []string `koanf:"no_proxy" yaml:"no_proxy,omitempty" json:"no_proxy,omitempty" doc:"Hosts that must never be proxied: hostnames, domain suffixes, CIDRs, or localhost. The Frigate server is always bypassed."`
}

// ThreatPriority maps the GenAI threat level of an event (Normal,
// Suspicious, Critical) to a per-provider notification priority. It only
// applies when an event carries GenAI data; events without GenAI data use
// threat level 0 (Normal), which equals each provider's default.
type ThreatPriority struct {
	NtfyNormal               *int  `koanf:"ntfy_normal" yaml:"ntfy_normal,omitempty" json:"ntfy_normal,omitempty" doc:"Ntfy X-Priority for Normal threat level (1-5)" minimum:"1" maximum:"5" default:"3"`
	NtfySuspicious           *int  `koanf:"ntfy_suspicious" yaml:"ntfy_suspicious,omitempty" json:"ntfy_suspicious,omitempty" doc:"Ntfy X-Priority for Suspicious threat level (1-5)" minimum:"1" maximum:"5" default:"4"`
	NtfyCritical             *int  `koanf:"ntfy_critical" yaml:"ntfy_critical,omitempty" json:"ntfy_critical,omitempty" doc:"Ntfy X-Priority for Critical threat level (1-5)" minimum:"1" maximum:"5" default:"5"`
	GotifyNormal             *int  `koanf:"gotify_normal" yaml:"gotify_normal,omitempty" json:"gotify_normal,omitempty" doc:"Gotify priority for Normal threat level (0-10)" minimum:"0" maximum:"10" default:"5"`
	GotifySuspicious         *int  `koanf:"gotify_suspicious" yaml:"gotify_suspicious,omitempty" json:"gotify_suspicious,omitempty" doc:"Gotify priority for Suspicious threat level (0-10)" minimum:"0" maximum:"10" default:"8"`
	GotifyCritical           *int  `koanf:"gotify_critical" yaml:"gotify_critical,omitempty" json:"gotify_critical,omitempty" doc:"Gotify priority for Critical threat level (0-10)" minimum:"0" maximum:"10" default:"10"`
	PushoverNormal           *int  `koanf:"pushover_normal" yaml:"pushover_normal,omitempty" json:"pushover_normal,omitempty" doc:"Pushover priority for Normal threat level (-2-2)" minimum:"-2" maximum:"2" default:"0"`
	PushoverSuspicious       *int  `koanf:"pushover_suspicious" yaml:"pushover_suspicious,omitempty" json:"pushover_suspicious,omitempty" doc:"Pushover priority for Suspicious threat level (-2-2)" minimum:"-2" maximum:"2" default:"1"`
	PushoverCritical         *int  `koanf:"pushover_critical" yaml:"pushover_critical,omitempty" json:"pushover_critical,omitempty" doc:"Pushover priority for Critical threat level (-2-2)" minimum:"-2" maximum:"2" default:"2"`
	TelegramSilentNormal     *bool `koanf:"telegram_silent_normal" yaml:"telegram_silent_normal,omitempty" json:"telegram_silent_normal,omitempty" doc:"Send Telegram alerts for Normal threat level without sound (disable_notification)" default:"true"`
	TelegramSilentSuspicious *bool `koanf:"telegram_silent_suspicious" yaml:"telegram_silent_suspicious,omitempty" json:"telegram_silent_suspicious,omitempty" doc:"Send Telegram alerts for Suspicious threat level without sound (disable_notification)" default:"false"`
	TelegramSilentCritical   *bool `koanf:"telegram_silent_critical" yaml:"telegram_silent_critical,omitempty" json:"telegram_silent_critical,omitempty" doc:"Send Telegram alerts for Critical threat level without sound (disable_notification)" default:"false"`
}

// ThreatReremind re-sends a fresh alert when a Critical-threat review
// stays unacknowledged. Deliberately narrow (the safe subset): Critical
// only, off by default, at most MaxReminders repeats (hard cap 3) spaced
// IntervalMinutes apart (floor 5). Acknowledging the review, muting its
// camera (or everything), or turning this off stops the chain at once;
// every repeat still passes the normal send funnel (switches, mutes,
// quiet hours, routing, hourly cap) and lands in the ledger as
// kind=reremind. Pointer fields: nil reads as the documented default.
type ThreatReremind struct {
	Enabled         *bool `koanf:"enabled" yaml:"enabled,omitempty" json:"enabled,omitempty" doc:"Re-remind about unacknowledged Critical-threat reviews until acknowledged or muted" default:"false"`
	IntervalMinutes *int  `koanf:"interval_minutes" yaml:"interval_minutes,omitempty" json:"interval_minutes,omitempty" doc:"Minutes between re-reminders (5-60)" minimum:"5" maximum:"60" default:"10"`
	MaxReminders    *int  `koanf:"max_reminders" yaml:"max_reminders,omitempty" json:"max_reminders,omitempty" doc:"Maximum re-reminders per review (1-3)" minimum:"1" maximum:"3" default:"2"`
}

// EnabledOrDefault reports whether re-reminders are on (default off).
func (t ThreatReremind) EnabledOrDefault() bool { return DerefBool(t.Enabled, false) }

// IntervalOrDefault returns the repeat spacing, clamped to 5-60 minutes.
func (t ThreatReremind) IntervalOrDefault() int {
	v := DerefInt(t.IntervalMinutes, 10)
	if v < 5 {
		return 5
	}
	if v > 60 {
		return 60
	}
	return v
}

// MaxOrDefault returns the per-review repeat cap, clamped to 1-3.
func (t ThreatReremind) MaxOrDefault() int {
	v := DerefInt(t.MaxReminders, 2)
	if v < 1 {
		return 1
	}
	if v > 3 {
		return 3
	}
	return v
}

type GenAIConfig struct {
	Enabled         *bool `koanf:"enabled" yaml:"enabled,omitempty" json:"enabled,omitempty" doc:"Include GenAI data in notifications" default:"true"`
	UpdateNotif     *bool `koanf:"update_notif" yaml:"update_notif,omitempty" json:"update_notif,omitempty" doc:"Send updated notification when GenAI data arrives after initial alert" default:"true"`
	SummaryIdleTime *int  `koanf:"summary_idle_time" yaml:"summary_idle_time,omitempty" json:"summary_idle_time,omitempty" doc:"Seconds of inactivity after notifications before requesting a GenAI summary from Frigate (0 to disable)" default:"300"`
	// WaitTimeoutSeconds bounds how long a profile with send_after_genai
	// holds its notification waiting for GenAI metadata. On expiry the
	// held notification is sent without GenAI content, so a GenAI outage
	// delays but never swallows an alert. Pointer field, no reliance on
	// the default tag (see models/pointers.go).
	WaitTimeoutSeconds *int            `koanf:"wait_timeout_seconds" yaml:"wait_timeout_seconds,omitempty" json:"wait_timeout_seconds,omitempty" doc:"Seconds a send_after_genai profile holds its notification waiting for GenAI data before sending without it (10-1800)" minimum:"10" maximum:"1800" default:"120"`
	Schedules          []GenAISchedule `koanf:"schedules" yaml:"schedules,omitempty" json:"schedules,omitempty" doc:"Scheduled GenAI summaries (local time, at most once per schedule per day)"`
}

// DefaultGenAIWaitTimeoutSeconds is the hold bound used when
// wait_timeout_seconds is absent. Frigate GenAI latency is dominated by
// the vision model: a local model typically answers in seconds to tens of
// seconds, a loaded or remote one can take a minute-plus. 120s covers the
// slow tail without making a GenAI outage feel like a lost alert.
const DefaultGenAIWaitTimeoutSeconds = 120

// GenAIWaitTimeout reports the effective hold bound in seconds.
func (g GenAIConfig) GenAIWaitTimeout() int {
	return DerefInt(g.WaitTimeoutSeconds, DefaultGenAIWaitTimeoutSeconds)
}

// GenAISchedule requests a GenAI summary from Frigate at a fixed local time
// and sends it as a notification. Window is "today" (midnight to run time)
// or "last_Nh" (N hours back from run time, e.g. last_11h). Targets empty
// means every enabled provider; otherwise only the listed profiles.
type GenAISchedule struct {
	Enabled *bool           `koanf:"enabled" yaml:"enabled,omitempty" json:"enabled,omitempty" doc:"Enable this scheduled summary" default:"true"`
	Time    string          `koanf:"time" yaml:"time,omitempty" json:"time,omitempty" doc:"Local time (HH:MM) to run the summary" example:"20:00"`
	Window  string          `koanf:"window" yaml:"window,omitempty" json:"window,omitempty" doc:"Time window to summarize: 'today' (midnight to run time) or 'last_Nh' (N hours back)" example:"today"`
	Prompt  string          `koanf:"prompt" yaml:"prompt,omitempty" json:"prompt,omitempty" doc:"Prompt sent to Frigate's GenAI chat for this schedule; empty uses the default 'what happened in this window' prompt"`
	Targets []RoutingTarget `koanf:"targets" yaml:"targets,omitempty" json:"targets,omitempty" doc:"Provider profiles that receive the scheduled summary; empty sends to every enabled provider"`
	// IncludeLedger (v0.4.0 digest 2.0) merges the delivery-ledger
	// narrative into the digest: sent/suppressed counts, top suppression
	// reasons, acknowledgements and channel failures for the window.
	// Pointer, default true; nil (old config) behaves as true and is
	// normalized on validate. False restores the pre-0.4.0 digest.
	IncludeLedger *bool `koanf:"include_ledger" yaml:"include_ledger,omitempty" json:"include_ledger,omitempty" doc:"Include the delivery-ledger narrative (sent/suppressed counts, top suppression reasons, acks, failures) in this digest" default:"true"`
	// Fallback picks the last resort when GenAI chat (and Frigate's
	// summarize, for concern windows) fails: "stats" sends the
	// statistics digest for the window (then the event list when no
	// counters exist), "list" sends the per-event list, "none" sends
	// nothing. Empty means "stats".
	// IncludeTranscription (v0.4.0 WS-D3 stretch) merges captured
	// audio-transcription lines from the window into the digest chat
	// prompt. Pointer, default false: transcription is raw speech, so
	// it is never pushed and only enters a digest on explicit opt-in.
	// Lines are only captured at all while some schedule opts in.
	IncludeTranscription *bool  `koanf:"include_transcription" yaml:"include_transcription,omitempty" json:"include_transcription,omitempty" doc:"Include captured audio-transcription lines in this digest prompt (raw speech text; default off, never pushed as-is)" default:"false"`
	Fallback             string `koanf:"fallback" yaml:"fallback,omitempty" json:"fallback,omitempty" doc:"When GenAI fails: 'stats' (statistics digest, default), 'list' (per-event list) or 'none' (send nothing)" example:"stats"`
}

// StatsDigest configures the periodic notification statistics digest: a
// plain-text summary of notification counts (by camera, result and channel)
// aggregated from the hourly counters in the data directory, sent at a fixed
// local time. Frequency "daily" covers the last 24 hours; "weekly" covers
// the last 7 days and fires on Weekday (0=Sunday). Targets empty means every
// enabled provider. The digest respects the scheduled-kind control switches
// like the GenAI summaries.
type StatsDigest struct {
	Enabled   *bool           `koanf:"enabled" yaml:"enabled,omitempty" json:"enabled,omitempty" doc:"Enable the statistics digest" default:"false"`
	Frequency string          `koanf:"frequency" yaml:"frequency,omitempty" json:"frequency,omitempty" enum:"daily,weekly" doc:"Digest frequency: daily (last 24 hours) or weekly (last 7 days)" default:"daily"`
	Time      string          `koanf:"time" yaml:"time,omitempty" json:"time,omitempty" doc:"Local time (HH:MM) to send the digest" example:"08:00" default:"08:00"`
	Weekday   *int            `koanf:"weekday" yaml:"weekday,omitempty" json:"weekday,omitempty" doc:"Weekly digest weekday (0=Sunday, 1=Monday, ..., 6=Saturday)" minimum:"0" maximum:"6" default:"1"`
	Targets   []RoutingTarget `koanf:"targets" yaml:"targets,omitempty" json:"targets,omitempty" doc:"Provider profiles that receive the digest; empty sends to every enabled provider"`
}

// DisconnectAlerts configures system alerts when a monitored connection
// drops: the Frigate API (probed via /api/version), the MQTT broker
// connection, and individual cameras (camera_fps == 0 in /api/stats).
// An outage must last ThresholdMinutes before one alert is sent; recovery
// sends one more. Shorter blips never alert. Targets empty means every
// enabled provider. System alerts respect the global switch only — camera,
// instant/scheduled and channel switches do not gate them, and they bypass
// the hourly cap (they are rare and debounced by design).
type DisconnectAlerts struct {
	Enabled          *bool           `koanf:"enabled" yaml:"enabled,omitempty" json:"enabled,omitempty" doc:"Enable disconnect alerts" default:"false"`
	ThresholdMinutes *int            `koanf:"threshold_minutes" yaml:"threshold_minutes,omitempty" json:"threshold_minutes,omitempty" doc:"Minutes an outage must last before alerting (1-120)" minimum:"1" maximum:"120" default:"5"`
	Frigate          *bool           `koanf:"frigate" yaml:"frigate,omitempty" json:"frigate,omitempty" doc:"Alert when the Frigate API is unreachable" default:"true"`
	MQTT             *bool           `koanf:"mqtt" yaml:"mqtt,omitempty" json:"mqtt,omitempty" doc:"Alert when the MQTT broker connection drops" default:"true"`
	Cameras          *bool           `koanf:"cameras" yaml:"cameras,omitempty" json:"cameras,omitempty" doc:"Alert when a camera stops delivering frames (camera_fps 0 in Frigate stats)" default:"true"`
	Targets          []RoutingTarget `koanf:"targets" yaml:"targets,omitempty" json:"targets,omitempty" doc:"Provider profiles that receive disconnect alerts; empty sends to every enabled provider"`
	// ReminderMinutes re-sends the outage alert every this many
	// minutes while the outage lasts, so a long fault is not
	// forgotten after the first alert. 0 (the default) never
	// re-reminds. Pointer field, zero-migration like the rest.
	ReminderMinutes *int `koanf:"reminder_minutes" yaml:"reminder_minutes,omitempty" json:"reminder_minutes,omitempty" doc:"Re-send the disconnect alert every this many minutes during a long outage (0 = never, the default)" minimum:"0" maximum:"1440" default:"0"`
}

// DeliveryRetry configures the opt-in redelivery queue: when a
// channel fails transiently (network error, timeout, HTTP
// 408/425/429/5xx), the alert is kept and redelivered with backoff
// until it succeeds or ages out, instead of being lost. Off by
// default; with it off, delivery behaves exactly as before (the
// ledger still records the classified failure). SMTP and
// emergency-priority Pushover are never queued (a lost response
// there may already have delivered, and a duplicate emergency
// alert is worse than a missed retry), and neither are test
// alerts, GenAI updates/escalations, summaries or re-reminders.
type DeliveryRetry struct {
	Enabled     *bool `koanf:"enabled" yaml:"enabled,omitempty" json:"enabled,omitempty" doc:"Keep transiently failed alerts and redeliver them automatically when the channel recovers" default:"false"`
	MaxAgeHours *int  `koanf:"max_age_hours" yaml:"max_age_hours,omitempty" json:"max_age_hours,omitempty" doc:"Hours a failed alert stays queued for redelivery before it is dropped as expired (1-72)" minimum:"1" maximum:"72" default:"6"`
	MaxEntries  *int  `koanf:"max_entries" yaml:"max_entries,omitempty" json:"max_entries,omitempty" doc:"Maximum queued alerts awaiting redelivery; beyond it the oldest is dropped (1-1000)" minimum:"1" maximum:"1000" default:"100"`
}

// DeliveryRetryOn reports whether the redelivery queue is enabled.
func (d DeliveryRetry) DeliveryRetryOn() bool { return DerefBool(d.Enabled, false) }

// DeliveryRetryMaxAgeHours reports the queue TTL in hours.
func (d DeliveryRetry) DeliveryRetryMaxAgeHours() int { return DerefInt(d.MaxAgeHours, 6) }

// DeliveryRetryMaxEntries reports the queue size cap.
func (d DeliveryRetry) DeliveryRetryMaxEntries() int { return DerefInt(d.MaxEntries, 100) }

// SilenceRecap sends ONE summary when a timed mute (global or
// per-camera) or the global quiet hours end, if anything was held
// back: how many events, the highest threat seen, and the window.
// Off by default: a recap is a notification the user never asked
// for at a moment they chose for silence to end, so it is opt-in;
// when on, it is exactly one message per silence period, never one
// per held event, and nothing is sent when nothing was held.
type SilenceRecap struct {
	Enabled *bool `koanf:"enabled" yaml:"enabled,omitempty" json:"enabled,omitempty" doc:"Send one summary when a mute or quiet hours end, if events were held back (count, highest threat, window); unset means off" default:"false"`
}

// IncidentGrouping folds a cross-camera walk-through into one alert:
// the first alert for a configured label rings immediately; repeats
// for the same label on cameras the incident has not seen yet, inside
// the quiet window, fold in instead of ringing again, and one summary
// ("front door -> side yard -> back yard, 3 times") follows once the
// incident goes quiet. Same-camera repeats stay with visit merge and
// are not counted here. Off by default: unset means off, exactly the
// pre-grouping behaviour, so upgrading never changes how often an
// existing setup notifies. State is in memory; a restart drops an
// open incident without its summary (same as visit merge).
type IncidentGrouping struct {
	Enabled       *bool    `koanf:"enabled" yaml:"enabled,omitempty" json:"enabled,omitempty" doc:"Fold cross-camera repeats of the same label into one alert plus one summary; unset means off" default:"false"`
	WindowSeconds *int     `koanf:"window_seconds" yaml:"window_seconds,omitempty" json:"window_seconds,omitempty" doc:"Quiet window in seconds: a repeat on a new camera folds in only if it arrives before this much silence since the last folded alert (30-600); unset means 180" minimum:"30" maximum:"600" default:"180"`
	Labels        []string `koanf:"labels" yaml:"labels,omitempty" json:"labels,omitempty" doc:"Labels eligible for cross-camera grouping; unset means [person] only (a car on two cameras may be two cars)"`
}

// IncidentGroupingOn reports whether cross-camera grouping may fold.
func (g General) IncidentGroupingOn() bool { return DerefBool(g.IncidentGrouping.Enabled, false) }

// IncidentWindowSeconds is the effective quiet window, clamped to the
// documented 30-600 range; unset takes the 180s default.
func (g General) IncidentWindowSeconds() int {
	w := DerefInt(g.IncidentGrouping.WindowSeconds, 180)
	if w < 30 {
		w = 30
	}
	if w > 600 {
		w = 600
	}
	return w
}

// IncidentLabels is the effective label set; unset means person only.
func (g General) IncidentLabels() []string {
	if len(g.IncidentGrouping.Labels) == 0 {
		return []string{"person"}
	}
	return g.IncidentGrouping.Labels
}

// SilenceRecapOn reports whether the silence-end recap may send.
func (g General) SilenceRecapOn() bool { return DerefBool(g.SilenceRecap.Enabled, false) }

// MQTTBackfill recovers reviews Frigate published while the MQTT
// connection was down. Delivery here is QoS 0 with no persistent
// session, so an outage silently loses those reviews; on reconnect
// (and at startup) the gap is fetched once from the Frigate WebAPI
// and replayed through the normal gates. Off by default: replaying
// after an outage is a behaviour the user opts into, and off is
// exactly the pre-backfill behaviour. Reviews mode only.
type MQTTBackfill struct {
	Enabled *bool `koanf:"enabled" yaml:"enabled,omitempty" json:"enabled,omitempty" doc:"On MQTT reconnect, recover reviews missed during the outage (last 45 minutes, at most 5 replayed, the rest summarised); unset means off" default:"false"`
}

// MQTTBackfillOn reports whether outage backfill may run.
func (g General) MQTTBackfillOn() bool { return DerefBool(g.MQTTBackfill.Enabled, false) }

type LicensePlate struct {
	Enabled bool     `koanf:"enabled" yaml:"enabled,omitempty" json:"enabled,omitempty" enum:"true,false" doc:"Enable waiting for license plate recognition when car & license plate are detected" default:"false"`
	Allow   []string `koanf:"allow" yaml:"allow,omitempty" json:"allow,omitempty" doc:"List of license plates to allow alerts from"`
	Block   []string `koanf:"block" yaml:"block,omitempty" json:"block,omitempty" doc:"List of license plates to always block"`
}

type Quiet struct {
	Start string `koanf:"start" yaml:"start,omitempty" json:"start,omitempty" example:"02:30" pattern:"(\\d)?\\d:\\d\\d" doc:"Start time for quiet hours" default:""`
	End   string `koanf:"end" yaml:"end,omitempty" json:"end,omitempty" example:"05:45" pattern:"(\\d)?\\d:\\d\\d" doc:"End time for quiet hours" default:""`
}

type Zones struct {
	Unzoned string   `koanf:"unzoned" yaml:"unzoned,omitempty" json:"unzoned,omitempty" enum:"allow,drop" doc:"Allow/Drop events when object is outside a zone" default:"allow"`
	Allow   []string `koanf:"allow" yaml:"allow,omitempty" json:"allow,omitempty" doc:"List of zones to allow alerts from"`
	Block   []string `koanf:"block" yaml:"block,omitempty" json:"block,omitempty" doc:"List of zones to always block"`
}

type Labels struct {
	MinScore float64  `koanf:"min_score" yaml:"min_score" json:"min_score" minimum:"0" maximum:"100" doc:"Set minimum score before events will notify" default:"0"`
	Allow    []string `koanf:"allow" yaml:"allow,omitempty" json:"allow,omitempty" doc:"List of labels to allow alerts from"`
	Block    []string `koanf:"block" yaml:"block,omitempty" json:"block,omitempty" doc:"List of labels to always block"`
}

type AlertFilter struct {
	Cameras   []string           `koanf:"cameras" yaml:"cameras,omitempty" json:"cameras,omitempty" doc:"List of cameras that will use this alert provider"`
	Zones     []string           `koanf:"zones" yaml:"zones,omitempty" json:"zones,omitempty" doc:"List of zones that will use this alert provider"`
	Quiet     Quiet              `koanf:"quiet" yaml:"quiet,omitempty" json:"quiet,omitempty" doc:"Quiet period for this alert provider"`
	Labels    []string           `koanf:"labels" yaml:"labels,omitempty" json:"labels,omitempty" doc:"List of labels that will use this alert provider"`
	Sublabels []string           `koanf:"sublabels" yaml:"sublabels,omitempty" json:"sublabels,omitempty" doc:"List of sublabels that will use this alert provider"`
	MinScore  map[string]float64 `koanf:"min_score" yaml:"min_score,omitempty" json:"min_score,omitempty" doc:"Per-label minimum detection score (0.0-1.0); a label's detections are dropped only when every scored detection of that label is below its minimum; detections without a score are never dropped"`
}

// FallbackTarget names one standby provider profile. Unlike a
// routing target there is no "all profiles" form: a reroute goes to
// exactly one named profile, so Index must be a real profile index.
type FallbackTarget struct {
	Provider string `koanf:"provider" yaml:"provider,omitempty" json:"provider,omitempty" doc:"Standby provider key, e.g. bark, telegram, webhook" default:""`
	Index    *int   `koanf:"index" yaml:"index,omitempty" json:"index,omitempty" doc:"Standby profile index within the provider (0-based)" default:"0"`
}

type AlertCommon struct {
	Enabled  bool        `koanf:"enabled" yaml:"enabled" json:"enabled" enum:"true,false" doc:"Enable notifications via this provider" default:"false"`
	Title    string      `koanf:"title" yaml:"title,omitempty" json:"title,omitempty" doc:"Title for alerts from this provider"`
	Template string      `koanf:"template" yaml:"template,omitempty" json:"template,omitempty" doc:"Custom message template" default:""`
	Filters  AlertFilter `koanf:"filters" yaml:"filters,omitempty" json:"filters,omitempty" doc:"Filter notifications sent via this provider"`
	// SendAfterGenAI holds this profile's notification until the review's
	// GenAI metadata arrives, then sends ONE notification carrying the
	// GenAI content instead of an immediate alert plus a GenAI update.
	// Requires GenAI enabled (alerts.general.genai.enabled): the console
	// disables the toggle while GenAI is off and a config PUT that newly
	// enables it in that state is rejected. If GenAI is turned off later
	// the flag stays but is inert (immediate send). Reviews mode only —
	// events mode has no GenAI review update to wait for. The hold is
	// bounded by alerts.general.genai.wait_timeout_seconds; on expiry the
	// notification goes out without GenAI content.
	// Fallback is the standby profile that receives the alert when
	// this profile's delivery fails AND no other channel delivered
	// it either (so a reroute never duplicates a notification the
	// user already got). One hop only: the standby's own fallback
	// never fires for a rerouted alert. The standby may be a
	// disabled profile (standby-only); a channel switch that is off
	// still blocks it. Absent (the default) means no rerouting.
	Fallback       *FallbackTarget `koanf:"fallback" yaml:"fallback,omitempty" json:"fallback,omitempty" doc:"Standby profile that receives the alert when this profile fails and no other channel delivered it; absent means no rerouting"`
	SendAfterGenAI bool            `koanf:"send_after_genai" yaml:"send_after_genai,omitempty" json:"send_after_genai,omitempty" doc:"Hold this profile's notification until GenAI data arrives, then send one notification with the GenAI content (requires GenAI enabled; reviews mode)" default:"false"`
}

type AppriseAPI struct {
	AlertCommon `koanf:",squash" yaml:",inline"`
	Server      string   `koanf:"server" yaml:"server,omitempty" json:"server,omitempty" doc:"Apprise API URL to send alerts" default:""`
	Token       string   `koanf:"token" yaml:"token,omitempty" json:"token,omitempty" doc:"Apprise API config token"`
	Tags        []string `koanf:"tags" yaml:"tags,omitempty" json:"tags,omitempty" doc:"Notification group tags to receive alert"`
	URLs        []string `koanf:"urls" yaml:"urls,omitempty" json:"urls,omitempty" doc:"Apprise notification URLs to send alerts to"`
	Insecure    bool     `koanf:"ignoressl" yaml:"ignoressl,omitempty" json:"ignoressl,omitempty" doc:"Ignore TLS/SSL errors" default:"false"`
	Proxy       string   `koanf:"proxy" yaml:"proxy,omitempty" json:"proxy,omitempty" doc:"Per-profile proxy override: empty follows alerts.general.proxy, 'direct' forces a direct connection, or a proxy URL of its own."`
}

// Bark sends iOS push notifications via a Bark server (bark.day). The
// device key travels in the request path (POST {server}/{device_key}) and is
// never part of the JSON body.
type Bark struct {
	AlertCommon `koanf:",squash" yaml:",inline"`
	Server      string `koanf:"server" yaml:"server,omitempty" json:"server,omitempty" doc:"Bark server URL (default https://api.day.app)" default:"https://api.day.app"`
	DeviceKey   string `koanf:"device_key" yaml:"device_key,omitempty" json:"device_key,omitempty" doc:"Bark device key"`
	Sound       string `koanf:"sound" yaml:"sound,omitempty" json:"sound,omitempty" doc:"Bark notification sound (e.g. alarm.caf)"`
	Badge       int    `koanf:"badge" yaml:"badge,omitempty" json:"badge,omitempty" doc:"Bark badge number; 0 omits the badge field" default:"0"`
	Icon        string `koanf:"icon" yaml:"icon,omitempty" json:"icon,omitempty" doc:"Bark notification icon URL"`
	URL         string `koanf:"url" yaml:"url,omitempty" json:"url,omitempty" doc:"URL opened when the Bark notification is tapped"`
	Group       string `koanf:"group" yaml:"group,omitempty" json:"group,omitempty" doc:"Bark notification group"`
	Level       string `koanf:"level" yaml:"level,omitempty" json:"level,omitempty" enum:"active,timeSensitive,passive" doc:"Bark notification level (active, timeSensitive, passive); empty sends the server default"`
	// UpdateInPlace sends a stable per-review id so the GenAI update
	// replaces the initial notification instead of stacking a second
	// one. Pointer: unset means on. Needs Bark app >= 1.5.2 and
	// bark-server >= 2.2.5; older versions ignore the id.
	UpdateInPlace *bool  `koanf:"update_in_place" yaml:"update_in_place,omitempty" json:"update_in_place,omitempty" doc:"Update the same notification in place for the GenAI update (stable id); unset means on. Needs Bark app >= 1.5.2 and bark-server >= 2.2.5."`
	AckAction     string `koanf:"ack_action" yaml:"ack_action,omitempty" json:"ack_action,omitempty" enum:"update,delete" doc:"When the alert is acknowledged on another channel: update this notification to an acknowledged state (default) or delete it (delete travels as a silent push and may arrive late)"`
	Proxy         string `koanf:"proxy" yaml:"proxy,omitempty" json:"proxy,omitempty" doc:"Per-profile proxy override: empty follows alerts.general.proxy, 'direct' forces a direct connection, or a proxy URL of its own."`
}

type Discord struct {
	AlertCommon  `koanf:",squash" yaml:",inline"`
	Webhook      string `koanf:"webhook" yaml:"webhook,omitempty" json:"webhook,omitempty" doc:"Discord webhook URL to send alerts" default:""`
	DisableEmbed bool   `koanf:"disable_embed" yaml:"disable_embed,omitempty" json:"disable_embed,omitempty" doc:"Disable sending notification as Discord embedded message"`
	Proxy        string `koanf:"proxy" yaml:"proxy,omitempty" json:"proxy,omitempty" doc:"Per-profile proxy override: empty follows alerts.general.proxy, 'direct' forces a direct connection, or a proxy URL of its own."`
}

type Gotify struct {
	AlertCommon `koanf:",squash" yaml:",inline"`
	Server      string `koanf:"server" yaml:"server,omitempty" json:"server,omitempty" doc:"Gotify server URL" default:""`
	Token       string `koanf:"token" yaml:"token,omitempty" json:"token,omitempty" doc:"Gotify app token" default:""`
	Insecure    bool   `koanf:"ignoressl" yaml:"ignoressl,omitempty" json:"ignoressl,omitempty" doc:"Ignore TLS/SSL errors" default:"false"`
	Priority    int    `koanf:"priority" yaml:"priority,omitempty" json:"priority,omitempty" minimum:"0" maximum:"10" doc:"Gotify message priority" default:"0"`
	// ActionsEnabled attaches client::action buttons. They render only
	// in the Gotify web UI >= 3.2.0; the Android app does not show them.
	ActionsEnabled *bool    `koanf:"actions_enabled" yaml:"actions_enabled,omitempty" json:"actions_enabled,omitempty" doc:"Attach action buttons (acknowledge / silence). Visible only in the Gotify web UI >= 3.2.0, not in the Android app; needs alerts.actions.callback_base_url reachable from the browser."`
	ActionButtons  []string `koanf:"action_buttons" yaml:"action_buttons,omitempty" json:"action_buttons,omitempty" doc:"Which action buttons to attach (ack, snooze, silence, silence_morning, silence_all, restore, useful, false_alarm; at most 3). Empty means ack + silence + silence_morning."`
	Proxy          string   `koanf:"proxy" yaml:"proxy,omitempty" json:"proxy,omitempty" doc:"Per-profile proxy override: empty follows alerts.general.proxy, 'direct' forces a direct connection, or a proxy URL of its own."`
}

type Matrix struct {
	AlertCommon `koanf:",squash" yaml:",inline"`
	Server      string `koanf:"server" yaml:"server,omitempty" json:"server,omitempty" doc:"Matrix Homeserver address" default:""`
	Username    string `koanf:"username" yaml:"username,omitempty" json:"username,omitempty" doc:"Matrix username" default:""`
	Password    string `koanf:"password" yaml:"password,omitempty" json:"password,omitempty" doc:"Matrix password" default:""`
	RoomID      string `koanf:"roomid" yaml:"roomid,omitempty" json:"roomid,omitempty" doc:"Room ID to send notifications to" default:""`
	Insecure    bool   `koanf:"ignoressl" yaml:"ignoressl,omitempty" json:"ignoressl,omitempty" doc:"Ignore TLS/SSL errors" default:"false"`
	Proxy       string `koanf:"proxy" yaml:"proxy,omitempty" json:"proxy,omitempty" doc:"Per-profile proxy override: empty follows alerts.general.proxy, 'direct' forces a direct connection, or a proxy URL of its own."`
}

type Mattermost struct {
	AlertCommon `koanf:",squash" yaml:",inline"`
	Webhook     string              `koanf:"webhook" yaml:"webhook,omitempty" json:"webhook,omitempty" doc:"Mattermost webhook URL" default:""`
	Channel     string              `koanf:"channel" yaml:"channel,omitempty" json:"channel,omitempty" doc:"Mattermost channel" default:""`
	Priority    string              `koanf:"priority" yaml:"priority,omitempty" json:"priority,omitempty" enum:"standard,important,urgent" doc:"Mattermost message priority" default:"standard"`
	Username    string              `koanf:"username" yaml:"username,omitempty" json:"username,omitempty" doc:"Override Mattermost username for messages"`
	Insecure    bool                `koanf:"ignoressl" yaml:"ignoressl,omitempty" json:"ignoressl,omitempty" doc:"Ignore TLS/SSL errors" default:"false"`
	Headers     []map[string]string `koanf:"headers" yaml:"headers,omitempty" json:"headers,omitempty" doc:"HTTP headers to include with Mattermost notifications"`
	Proxy       string              `koanf:"proxy" yaml:"proxy,omitempty" json:"proxy,omitempty" doc:"Per-profile proxy override: empty follows alerts.general.proxy, 'direct' forces a direct connection, or a proxy URL of its own."`
}

type Ntfy struct {
	AlertCommon `koanf:",squash" yaml:",inline"`
	Server      string `koanf:"server" yaml:"server,omitempty" json:"server,omitempty" doc:"Ntfy Server address" default:""`
	Topic       string `koanf:"topic" yaml:"topic,omitempty" json:"topic,omitempty" doc:"Ntfy topic" default:""`
	// ActionsEnabled attaches up to 3 http action buttons, executed by
	// the phone against alerts.actions.callback_base_url.
	ActionsEnabled *bool               `koanf:"actions_enabled" yaml:"actions_enabled,omitempty" json:"actions_enabled,omitempty" doc:"Attach action buttons (acknowledge / silence) executed by the phone; needs alerts.actions.callback_base_url reachable from the phone (same LAN, VPN, or public HTTPS reverse proxy)."`
	ActionButtons  []string            `koanf:"action_buttons" yaml:"action_buttons,omitempty" json:"action_buttons,omitempty" doc:"Which action buttons to attach (ack, snooze, silence, silence_morning, silence_all, restore, useful, false_alarm; at most 3). Empty means ack + silence + silence_morning."`
	Insecure       bool                `koanf:"ignoressl" yaml:"ignoressl,omitempty" json:"ignoressl,omitempty" doc:"Ignore TLS/SSL errors" default:"false"`
	Headers        []map[string]string `koanf:"headers" yaml:"headers,omitempty" json:"headers,omitempty" doc:"HTTP headers to include with Ntfy notifications"`
	Proxy          string              `koanf:"proxy" yaml:"proxy,omitempty" json:"proxy,omitempty" doc:"Per-profile proxy override: empty follows alerts.general.proxy, 'direct' forces a direct connection, or a proxy URL of its own."`
}

type Pushover struct {
	AlertCommon `koanf:",squash" yaml:",inline"`
	Token       string `koanf:"token" yaml:"token,omitempty" json:"token,omitempty" doc:"Pushover app token" default:""`
	Userkey     string `koanf:"userkey" yaml:"userkey,omitempty" json:"userkey,omitempty" doc:"Pushover user key" default:""`
	Devices     string `koanf:"devices" yaml:"devices,omitempty" json:"devices,omitempty" doc:"Pushover devices to target for notification" default:""`
	Sound       string `koanf:"sound" yaml:"sound,omitempty" json:"sound,omitempty" doc:"Pushover notification sound" default:"pushover"`
	Priority    int    `koanf:"priority" yaml:"priority,omitempty" json:"priority,omitempty" minimum:"-2" maximum:"2" doc:"Pushover message priority" default:"0"`
	Retry       int    `koanf:"retry" yaml:"retry,omitempty" json:"retry,omitempty" doc:"Retry interval for emergency notifications (Priority 2)" default:"0"`
	Expire      int    `koanf:"expire" yaml:"expire,omitempty" json:"expire,omitempty" doc:"Expiration timer for emergency notifications (Priority 2)" default:"0"`
	TTL         int    `koanf:"ttl" yaml:"ttl,omitempty" json:"ttl,omitempty" doc:"Time to Live for notification messages" default:"0"`
	Proxy       string `koanf:"proxy" yaml:"proxy,omitempty" json:"proxy,omitempty" doc:"Per-profile proxy override: empty follows alerts.general.proxy, 'direct' forces a direct connection, or a proxy URL of its own."`
}

type Signal struct {
	AlertCommon `koanf:",squash" yaml:",inline"`
	Server      string   `koanf:"server" yaml:"server,omitempty" json:"server,omitempty" doc:"Signal REST API server hostname or IP address" default:""`
	Account     string   `koanf:"account" yaml:"account,omitempty" json:"account,omitempty" doc:"Number of account used to send messages" default:""`
	Recipients  []string `koanf:"recipients" yaml:"recipients,omitempty" json:"recipients,omitempty" doc:"List of recipients to receive messages"`
	Insecure    bool     `koanf:"ignoressl" yaml:"ignoressl,omitempty" enum:"true,false" json:"ignoressl,omitempty" default:"false"`
	Proxy       string   `koanf:"proxy" yaml:"proxy,omitempty" json:"proxy,omitempty" doc:"Per-profile proxy override: empty follows alerts.general.proxy, 'direct' forces a direct connection, or a proxy URL of its own."`
}

type SMTP struct {
	AlertCommon `koanf:",squash" yaml:",inline"`
	Server      string `koanf:"server" yaml:"server,omitempty" json:"server,omitempty" doc:"SMTP server hostname or IP address" default:""`
	Port        int    `koanf:"port" yaml:"port,omitempty" json:"port,omitempty" minimum:"1" maximum:"65535" doc:"SMTP server port" default:"25"`
	TLS         bool   `koanf:"tls" yaml:"tls,omitempty" json:"tls,omitempty" enum:"true,false" doc:"Enable/Disable TLS connection" default:"false"`
	AuthType    string `koanf:"authtype" yaml:"authtype,omitempty" json:"authtype,omitempty" enum:"plain,plain-noenc,login,login-noenc,noauth,cram-md5,xoauth2,scram-sha-1,scram-sha-1-plus,scram-sha-256,scram-sha-256-plus,autodiscover" doc:"SMTP Authentication type" default:"plain"`
	User        string `koanf:"user" yaml:"user,omitempty" json:"user,omitempty" doc:"SMTP user for authentication" default:""`
	Password    string `koanf:"password" yaml:"password,omitempty" json:"password,omitempty" doc:"SMTP password for authentication" default:""`
	From        string `koanf:"from" yaml:"from,omitempty" json:"from,omitempty" format:"email" doc:"SMTP sender" default:""`
	Recipient   string `koanf:"recipient" yaml:"recipient,omitempty" json:"recipient,omitempty" format:"email" doc:"SMTP recipient" default:""`
	Thread      string `koanf:"thread" yaml:"thread" json:"thread" enum:"day,camera" doc:"Specify method of email threading" default:"day"`
	Insecure    bool   `koanf:"ignoressl" yaml:"ignoressl,omitempty" enum:"true,false" json:"ignoressl,omitempty" default:"false"`
	MsgUUID     bool   `koanf:"msguuid" yaml:"msguuid,omitempty" json:"msguuid,omitempty" enum:"true,false" doc:"Generate message-id from uuid" default:"false"`
	Proxy       string `koanf:"proxy" yaml:"proxy,omitempty" json:"proxy,omitempty" doc:"Per-profile proxy override: empty follows alerts.general.proxy, 'direct' forces a direct connection, or a proxy URL of its own."`
}

type Telegram struct {
	AlertCommon              `koanf:",squash" yaml:",inline"`
	ChatID                   int64    `koanf:"chatid" yaml:"chatid,omitempty" json:"chatid,omitempty" doc:"Telegram chat ID" default:"0"`
	MessageThreadID          int      `koanf:"message_thread_id" yaml:"message_thread_id,omitempty" json:"message_thread_id,omitempty" doc:"Send message to thread by ID" default:"0"`
	Token                    string   `koanf:"token" yaml:"token,omitempty" json:"token,omitempty" doc:"Telegram bot token" default:""`
	SendClip                 bool     `koanf:"send_clip" yaml:"send_clip,omitempty" json:"send_clip,omitempty" doc:"Send event video clip instead of snapshot image" default:"false"`
	SendClipAfterSnapshot    bool     `koanf:"send_clip_after_snapshot" yaml:"send_clip_after_snapshot,omitempty" json:"send_clip_after_snapshot,omitempty" doc:"Send snapshot first, then replace it with the event video clip once available (within clip_max_size)" default:"false"`
	ClipMaxSize              int      `koanf:"clip_max_size" yaml:"clip_max_size,omitempty" json:"clip_max_size,omitempty" doc:"Maximum clip size (MB) to upload when replacing the snapshot. Telegram's cloud Bot API caps uploads at 50 MB; a self-hosted local Bot API server allows up to 2000 MB" default:"50"`
	ClipTranscode            bool     `koanf:"clip_transcode" yaml:"clip_transcode,omitempty" json:"clip_transcode,omitempty" doc:"Re-encode the clip with ffmpeg to a smaller H.264/AAC video before uploading it (requires ffmpeg)" default:"false"`
	ClipTranscodeHeight      int      `koanf:"clip_transcode_height" yaml:"clip_transcode_height,omitempty" json:"clip_transcode_height,omitempty" doc:"Maximum height (pixels) of the transcoded clip. Smaller clips are not upscaled" default:"720"`
	ClipTranscodeBitrate     int      `koanf:"clip_transcode_bitrate" yaml:"clip_transcode_bitrate,omitempty" json:"clip_transcode_bitrate,omitempty" doc:"Maximum video bitrate (kbit/s) of the transcoded clip" default:"1000"`
	ClipTranscodeTimeout     int      `koanf:"clip_transcode_timeout" yaml:"clip_transcode_timeout,omitempty" json:"clip_transcode_timeout,omitempty" doc:"Seconds to wait for ffmpeg before giving up on the clip" default:"120"`
	ClipTranscodeVAAPIDevice string   `koanf:"clip_transcode_vaapi_device" yaml:"clip_transcode_vaapi_device,omitempty" json:"clip_transcode_vaapi_device,omitempty" doc:"VAAPI render device (e.g. /dev/dri/renderD128) to transcode on the GPU, falling back to software if it fails" default:""`
	Proxy                    string   `koanf:"proxy" yaml:"proxy,omitempty" json:"proxy,omitempty" doc:"Per-profile proxy override: empty follows alerts.general.proxy, 'direct' forces a direct connection, or a proxy URL of its own."`
	ActionButtons            []string `koanf:"action_buttons" yaml:"action_buttons,omitempty" json:"action_buttons,omitempty" doc:"Which action buttons to attach when buttons_enabled is on (ack, snooze, silence, silence_morning, silence_all, restore, useful, false_alarm; at most 4). Empty keeps the classic silence / silence-until-morning / silence-all set."`
	ButtonsEnabled           bool     `koanf:"buttons_enabled" yaml:"buttons_enabled,omitempty" json:"buttons_enabled,omitempty" doc:"Attach inline silence buttons to notifications and receive button taps via getUpdates long polling. Enabling this takes over ALL updates for this bot token: the same bot cannot be used for updates anywhere else (Home Assistant, scripts, a webhook). Use a dedicated bot." default:"false"`
}

type Webhook struct {
	AlertCommon `koanf:",squash" yaml:",inline"`
	Server      string              `koanf:"server" yaml:"server,omitempty" json:"server,omitempty" doc:"Webhook address" default:""`
	Insecure    bool                `koanf:"ignoressl" yaml:"ignoressl,omitempty" json:"insecure,omitempty" doc:"Ignore TLS/SSL errors" default:"false"`
	Method      string              `koanf:"method" yaml:"method,omitempty" json:"method,omitempty" enum:"GET,POST" doc:"HTTP method for webhook notifications" default:"POST"`
	Params      []map[string]string `fix:"params" json:"params,omitempty" yaml:"params,omitempty" doc:"URL parameters for webhook notifications"`
	Headers     []map[string]string `koanf:"headers" yaml:"headers,omitempty" json:"headers,omitempty" doc:"HTTP headers for webhook notifications"`
	Template    interface{}         `koanf:"template" yaml:"template,omitempty" json:"template,omitempty" doc:"Custom message template"`
	Proxy       string              `koanf:"proxy" yaml:"proxy,omitempty" json:"proxy,omitempty" doc:"Per-profile proxy override: empty follows alerts.general.proxy, 'direct' forces a direct connection, or a proxy URL of its own."`
}

// webhookYAML is the YAML shape of a webhook profile. yaml.v3 panics on the
// Webhook struct itself because the embedded AlertCommon.Template and the
// outer Template field both map to the "template" key. This mirrors the JSON
// behavior, where the outer field shadows the embedded one: "template" holds
// the custom JSON body, and a template name on a webhook is meaningless (the
// webhook sender never renders a named template).
type webhookYAML struct {
	Enabled        bool                `yaml:"enabled,omitempty"`
	Title          string              `yaml:"title,omitempty"`
	Filters        AlertFilter         `yaml:"filters,omitempty"`
	SendAfterGenAI bool                `yaml:"send_after_genai,omitempty"`
	Fallback       *FallbackTarget     `yaml:"fallback,omitempty"`
	Server         string              `yaml:"server,omitempty"`
	Insecure       bool                `yaml:"ignoressl,omitempty"`
	Method         string              `yaml:"method,omitempty"`
	Params         []map[string]string `yaml:"params,omitempty"`
	Headers        []map[string]string `yaml:"headers,omitempty"`
	Template       interface{}         `yaml:"template,omitempty"`
	Proxy          string              `yaml:"proxy,omitempty"`
}

// MarshalYAML renders a webhook profile through webhookYAML.
func (w Webhook) MarshalYAML() (interface{}, error) {
	return webhookYAML{
		Enabled:        w.Enabled,
		Title:          w.Title,
		Filters:        w.Filters,
		SendAfterGenAI: w.SendAfterGenAI,
		Fallback:       w.Fallback,
		Server:         w.Server,
		Insecure:       w.Insecure,
		Method:         w.Method,
		Params:         w.Params,
		Headers:        w.Headers,
		Template:       w.Template,
		Proxy:          w.Proxy,
	}, nil
}

// UnmarshalYAML restores a webhook profile from webhookYAML.
func (w *Webhook) UnmarshalYAML(value *yaml.Node) error {
	var aux webhookYAML
	if err := value.Decode(&aux); err != nil {
		return err
	}
	w.Enabled = aux.Enabled
	w.Title = aux.Title
	w.Filters = aux.Filters
	w.SendAfterGenAI = aux.SendAfterGenAI
	w.Fallback = aux.Fallback
	w.Server = aux.Server
	w.Insecure = aux.Insecure
	w.Method = aux.Method
	w.Params = aux.Params
	w.Headers = aux.Headers
	w.Template = aux.Template
	w.Proxy = aux.Proxy
	return nil
}

type Monitor struct {
	Enabled  bool   `koanf:"enabled" yaml:"enabled" json:"enabled" enum:"true,false" doc:"Enable monitoring via external uptime application" default:"false"`
	URL      string `koanf:"url" yaml:"url,omitempty" json:"url,omitempty" doc:"Address of monitoring server" default:""`
	Interval int    `koanf:"interval" yaml:"interval,omitempty" json:"interval,omitempty" minimum:"1" maximum:"10000000" doc:"Interval between check-in messages" default:"60"`
	Insecure bool   `koanf:"ignoressl" yaml:"ignoressl,omitempty" json:"ignoressl,omitempty" enum:"true,false" doc:"Ignore TLS/SSL errors" default:"false"`
}
