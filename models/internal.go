package models

import (
	"sync"
	"time"
)

// notifStatusMu serializes NotifierStatus updates. Provider sends run
// concurrently — alerts, the idle summary, manual runs and scheduled
// digests can all be in flight to the same profile at once — and the
// counters below are plain fields, so without the lock concurrent
// NotifSuccess/NotifFailure calls lose increments and tear the status
// fields. The lock is package-level (not a struct field) so
// NotifierStatus values stay freely copyable for status reporting.
var notifStatusMu sync.Mutex

// Store internal-use only info
type InternalConfig struct {
	AppVersion     string
	FrigateVersion int
	Status         Status
}

type Status struct {
	Health           string              `json:"health" example:"ok" doc:"Overall health of Frigate-Notify-Plus app"`
	DataDir          string              `json:"data_dir,omitempty" example:"/data" doc:"Data directory holding config.yml and logs (empty when using the legacy layout)"`
	API              string              `json:"api" example:"v0.0.0" doc:"Health of Frigate-Notify-Plus API"`
	Frigate          FrigateConnection   `json:"frigate"`
	LastEvent        time.Time           `json:"last_event" example:"0001-01-01T00:00:00Z" doc:"Timestamp of last received event from Frigate"`
	LastNotification time.Time           `json:"last_notification" example:"0001-01-01T00:00:00Z" doc:"Timestamp of last sent notification"`
	Notifications    Notifiers           `json:"notifications" doc:"Status of notification providers"`
	Sentinel         []SentinelSource    `json:"sentinel,omitempty" doc:"Silent-failure sentinel: per-source connection state with down-since, refreshed by the disconnect monitor tick"`
	Monitor          string              `json:"monitor" example:"ok" doc:"Health of reporting state to external health monitor app: ok, error or n/a (never the raw error, which can embed the secret ping URL)"`
	MonitorDetail    MonitorStatus       `json:"monitor_detail" doc:"External heartbeat check-in detail (no URL: it is a secret)"`
	DeliveryQueue    DeliveryQueueStatus `json:"delivery_queue" doc:"Opt-in redelivery queue summary"`
	MQTTBackfill     MQTTBackfillStatus  `json:"mqtt_backfill" doc:"Last MQTT outage backfill outcome (recovered/skipped/expired counts)"`
	// Server clock (r18): quiet hours, schedules and digests run on
	// server local time; the console shows it next to those settings
	// and warns when the browser timezone differs. Explanation only.
	ServerTime            time.Time `json:"server_time" doc:"Current server local time (RFC3339 with offset)"`
	ServerTimezone        string    `json:"server_timezone" doc:"Server timezone name (IANA when TZ is set, else the zone abbreviation)"`
	ServerTZOffsetMinutes int       `json:"server_tz_offset_minutes" doc:"Server UTC offset in minutes at server_time"`
}

// MonitorStatus is the external heartbeat (dead-man's switch)
// check-in state. The ping URL is a secret and is never included.
type MonitorStatus struct {
	Enabled             bool      `json:"enabled"`
	URLConfigured       bool      `json:"url_configured"`
	IntervalSeconds     int       `json:"interval_seconds,omitempty"`
	LastAttempt         time.Time `json:"last_attempt,omitempty"`
	LastOK              time.Time `json:"last_ok,omitempty"`
	ConsecutiveFailures int       `json:"consecutive_failures"`
	// LastErrorCategory is the classified failure (network, timeout,
	// http_503, …), never the raw error text.
	LastErrorCategory string `json:"last_error_category,omitempty"`
}

// DeliveryQueueStatus summarises the redelivery queue for the
// console: how many alerts are waiting and since when. Per-entry
// detail is at GET /api/v1/delivery_queue.
type DeliveryQueueStatus struct {
	Enabled  bool      `json:"enabled"`
	Pending  int       `json:"pending"`
	OldestAt time.Time `json:"oldest_at,omitempty"`
}

// MQTTBackfillStatus is the outcome of the last outage-backfill
// pass: how long MQTT was down and how many reviews were recovered,
// skipped as already known, expired past the replay age, or folded
// into the overflow summary. Zero LastCheckAt means never ran.
// The honesty fields are additive: Effective says whether the
// toggle can actually run under the current mode/MQTT config (and
// EffectiveReason names why not), FetchTruncated marks a fetch that
// hit the pull cap so the counts may understate a long outage, and
// LastError/LastErrorAt record a failed attempt without overwriting
// the last successful counts.
type MQTTBackfillStatus struct {
	Enabled     bool      `json:"enabled"`
	LastCheckAt time.Time `json:"last_check_at,omitempty"`
	DownMinutes int       `json:"down_minutes,omitempty"`
	Recovered   int       `json:"recovered"`
	Skipped     int       `json:"skipped"`
	Expired     int       `json:"expired"`
	Overflow    int       `json:"overflow"`
	// Effective is true only when backfill can really run: toggle
	// on, Frigate MQTT enabled, and reviews mode. Computed from the
	// live config on every read, like Enabled.
	Effective bool `json:"effective"`
	// EffectiveReason is "" when Effective (or the toggle is off),
	// else "mode_not_reviews" or "mqtt_disabled".
	EffectiveReason string `json:"effective_reason,omitempty"`
	// FetchTruncated marks a pass whose review fetch returned the
	// full pull cap (FetchLimit): older reviews in the gap may not
	// have been pulled at all, so the counts are a floor.
	FetchTruncated bool `json:"fetch_truncated,omitempty"`
	FetchLimit     int  `json:"fetch_limit,omitempty"`
	// LastError is the category of the last failed attempt
	// ("fetch_failed" / "undecodable", never raw error text) and
	// LastErrorAt when it happened. Cleared by the next success.
	LastError   string    `json:"last_error,omitempty"`
	LastErrorAt time.Time `json:"last_error_at,omitempty"`
}

// SentinelSource is one watched connection (frigate, mqtt or a camera)
// in the silent-failure sentinel. State is ok, down or unknown;
// DownSince is set while down so the console can show how long.
type SentinelSource struct {
	Key       string    `json:"key"`
	State     string    `json:"state"`
	DownSince time.Time `json:"down_since,omitempty"`
}

type FrigateConnection struct {
	API  string `json:"api" example:"ok" doc:"Health of connection to Frigate via API"`
	MQTT string `json:"mqtt" example:"ok" doc:"Health of connection to Frigate via MQTT"`
}

type Notifiers struct {
	Enabled    bool             `json:"enabled" example:"true" doc:"State of whether Frigate-Notify-Plus is enabled for notifications"`
	AppriseAPI []NotifierStatus `json:"apprise_api" doc:"Status of Apprise API notifications"`
	Bark       []NotifierStatus `json:"bark" doc:"Status of Bark notifications"`
	Discord    []NotifierStatus `json:"discord" doc:"Status of Discord notifications"`
	Gotify     []NotifierStatus `json:"gotify" doc:"Status of Gotify notifications"`
	Matrix     []NotifierStatus `json:"matrix" doc:"Status of Matrix notifications"`
	Mattermost []NotifierStatus `json:"mattermost" doc:"Status of Mattermost notifications"`
	Ntfy       []NotifierStatus `json:"ntfy" doc:"Status of Ntfy notifications"`
	Pushover   []NotifierStatus `json:"pushover" doc:"Status of Pushover notifications"`
	Signal     []NotifierStatus `json:"signal" doc:"Status of Signal notifications"`
	SMTP       []NotifierStatus `json:"smtp" doc:"Status of SMTP notifications"`
	Telegram   []NotifierStatus `json:"telegram" doc:"Status of Telegram notifications"`
	Webhook    []NotifierStatus `json:"webhook" doc:"Status of Webhook notifications"`
}

type NotifierStatus struct {
	ID          int       `json:"id"`
	Enabled     bool      `json:"enabled" doc:"Whether notification provider is enabled"`
	Status      string    `json:"status" default:"not enabled"`
	Sent        int64     `json:"sent" doc:"Number of notifications sent via this provider"`
	Failed      int64     `json:"failed" doc:"Number of errors while attempting to send notifications via this provider"`
	LastSuccess time.Time `json:"last_success" doc:"Timestamp of last successful notification sent"`
	LastFailure time.Time `json:"last_failure" doc:"Timestamp of last failure to send notification"`
	LastError   string    `json:"last_error" doc:"Error message from last failure, if applicable" default:"n/a"`
	// ConsecutiveFailures counts failures since the last success, so
	// the console can tell one blip from a channel that is down.
	// Resets to zero on the next success; Failed stays cumulative.
	ConsecutiveFailures int `json:"consecutive_failures"`
}

func (n *NotifierStatus) InitNotifStatus(id int, enabled bool) {
	notifStatusMu.Lock()
	defer notifStatusMu.Unlock()
	n.ID = id
	n.Enabled = enabled
	n.Status = "configured, not used yet"
}

func (n *NotifierStatus) NotifSuccess() {
	notifStatusMu.Lock()
	defer notifStatusMu.Unlock()
	n.LastSuccess = time.Now()
	n.Sent += 1
	n.Status = "ok"
	// A success clears the last error: the channel has recovered, and
	// a stale LastError must not keep it flagged as failing until the
	// next restart. Failed/LastFailure stay as the cumulative record.
	n.LastError = ""
	n.ConsecutiveFailures = 0
}

func (n *NotifierStatus) NotifFailure(message string) {
	notifStatusMu.Lock()
	defer notifStatusMu.Unlock()
	n.LastFailure = time.Now()
	n.LastError = message
	n.Failed += 1
	n.ConsecutiveFailures += 1
	n.Status = "error"
}
