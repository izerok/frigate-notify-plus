package apiv1

import (
	"net/http"

	"github.com/danielgtaylor/huma/v2"
)

var V1_PREFIX string

func Registerv1Routes(api huma.API) {
	V1_PREFIX = "/api/v1"

	// GET /readyz
	huma.Register(api, huma.Operation{
		OperationID: "get-readyz",
		Method:      http.MethodGet,
		Path:        V1_PREFIX + "/readyz",
		Hidden:      true,
		Summary:     V1_PREFIX + "/readyz",
		Description: "Retrieve Frigate-Notify-Plus ready state",
		Tags:        []string{"Status"},
	}, GetReadyz)

	// GET /healthz
	huma.Register(api, huma.Operation{
		OperationID: "get-healthz",
		Method:      http.MethodGet,
		Path:        V1_PREFIX + "/healthz",
		Hidden:      true,
		Summary:     V1_PREFIX + "/healthz",
		Description: "Retrieve Frigate-Notify-Plus liveness state",
		Tags:        []string{"Status"},
	}, GetHealthz)

	// GET /version
	huma.Register(api, huma.Operation{
		OperationID: "get-version",
		Method:      http.MethodGet,
		Path:        V1_PREFIX + "/version",
		Summary:     V1_PREFIX + "/version",
		Description: "Retrieve Frigate-Notify-Plus application version",
		Tags:        []string{"Status"},
	}, GetVersion)

	// GET /version/check
	huma.Register(api, huma.Operation{
		OperationID: "get-version-check",
		Method:      http.MethodGet,
		Path:        V1_PREFIX + "/version/check",
		Summary:     V1_PREFIX + "/version/check",
		Description: "Whether a newer GitHub release exists (server-cached, never self-updates)",
		Tags:        []string{"Status"},
	}, GetVersionCheck)

	// GET /status
	huma.Register(api, huma.Operation{
		OperationID: "get-status",
		Method:      http.MethodGet,
		Path:        V1_PREFIX + "/status",
		Summary:     V1_PREFIX + "/status",
		Description: "Retrieve detailed health and status of Frigate-Notify-Plus",
		Tags:        []string{"Status"},
	}, GetStatus)

	// GET /config
	huma.Register(api, huma.Operation{
		OperationID: "get-config",
		Method:      http.MethodGet,
		Path:        V1_PREFIX + "/config",
		Summary:     V1_PREFIX + "/config",
		Description: "Retrieve current running configuration",
		Tags:        []string{"Config"},
	}, GetConfig)

	// PUT /config
	huma.Register(api, huma.Operation{
		OperationID:   "put-config",
		Method:        http.MethodPut,
		Path:          V1_PREFIX + "/config",
		Summary:       V1_PREFIX + "/config",
		Description:   "Set current running configuration",
		Tags:          []string{"Config"},
		DefaultStatus: http.StatusAccepted,
	}, PutConfig)

	// POST /reload
	huma.Register(api, huma.Operation{
		OperationID:   "post-reload",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/reload",
		Summary:       V1_PREFIX + "/reload",
		Description:   "Reload config from file & restart app",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusAccepted,
	}, PostReload)

	// GET /notif_state
	huma.Register(api, huma.Operation{
		OperationID: "get-notif-state",
		Method:      http.MethodGet,
		Path:        V1_PREFIX + "/notif_state",
		Summary:     V1_PREFIX + "/notif_state",
		Description: "Retrieve current state of Frigate-Notify-Plus notifications",
		Tags:        []string{"Control"},
	}, GetNotifState)

	// POST /notif_state
	huma.Register(api, huma.Operation{
		OperationID:   "post-notif_state",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/notif_state",
		Summary:       V1_PREFIX + "/notif_state",
		Description:   "Set state of Frigate-Notify-Plus alerting",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusAccepted,
	}, PostNotifState)

	// POST /notiftest
	huma.Register(api, huma.Operation{
		OperationID:   "post-notiftest",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/notif_test",
		Summary:       V1_PREFIX + "/notif_test",
		Description:   "Send test notification via configured providers",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusAccepted,
	}, PostNotifTest)

	// GET /notif_test?id= — outcome of one test dispatch (round 10)
	huma.Register(api, huma.Operation{
		OperationID: "get-notiftest-status",
		Method:      http.MethodGet,
		Path:        V1_PREFIX + "/notif_test",
		Summary:     V1_PREFIX + "/notif_test",
		Description: "Per-channel outcome of a test dispatch by test_id",
		Tags:        []string{"Control"},
	}, GetNotifTestStatus)

	// POST /genai_summarize/run
	huma.Register(api, huma.Operation{
		OperationID:   "post-genai_summarize-run",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/genai_summarize/run",
		Summary:       V1_PREFIX + "/genai_summarize/run",
		Description:   "Run one scheduled GenAI summary immediately (by index in alerts.general.genai.schedules)",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusOK,
	}, RunGenAISchedule)

	// POST /digest/preview
	huma.Register(api, huma.Operation{
		OperationID:   "post-digest-preview",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/digest/preview",
		Summary:       V1_PREFIX + "/digest/preview",
		Description:   "Generate one scheduled GenAI digest without sending it (text, digest_source, window, ledger facts; really calls Frigate GenAI, 30s cache per schedule)",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusOK,
	}, PreviewDigest)

	// GET /history
	huma.Register(api, huma.Operation{
		OperationID: "get-history",
		Method:      http.MethodGet,
		Path:        V1_PREFIX + "/history",
		Summary:     V1_PREFIX + "/history",
		Description: "Retrieve dispatched notifications (newest first), filtered and paginated server-side",
		Tags:        []string{"Status"},
	}, GetHistory)

	// POST /feedback
	huma.Register(api, huma.Operation{
		OperationID:   "post-feedback",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/feedback",
		Summary:       V1_PREFIX + "/feedback",
		Description:   "Mark one review useful / false_alarm from the console (empty verdict revokes); independent of ack",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusOK,
	}, PostFeedback)

	// GET /feedback/noise
	huma.Register(api, huma.Operation{
		OperationID: "get-feedback-noise",
		Method:      http.MethodGet,
		Path:        V1_PREFIX + "/feedback/noise",
		Summary:     V1_PREFIX + "/feedback/noise",
		Description: "Noise report over a trailing window: sent/marked/false-alarm by camera x label, camera x zone and hour, with marking coverage",
		Tags:        []string{"Status"},
	}, GetFeedbackNoise)

	// GET /feedback/proposals
	huma.Register(api, huma.Operation{
		OperationID: "get-feedback-proposals",
		Method:      http.MethodGet,
		Path:        V1_PREFIX + "/feedback/proposals",
		Summary:     V1_PREFIX + "/feedback/proposals",
		Description: "Deterministic rule proposals from the noise report (suggestions only; never applied without human approval)",
		Tags:        []string{"Status"},
	}, GetFeedbackProposals)

	// POST /config/replay-preview
	huma.Register(api, huma.Operation{
		OperationID:   "post-config-replay-preview",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/config/replay-preview",
		Summary:       V1_PREFIX + "/config/replay-preview",
		Description:   "Read-only rule replay: judge the retained ledger through a proposed (unsaved) config and report would-send / newly suppressed / newly released / unknown counts; saves and sends nothing",
		Tags:          []string{"Config"},
		DefaultStatus: http.StatusOK,
	}, PostReplayPreview)

	// POST /feedback/proposals/{id}/preview
	huma.Register(api, huma.Operation{
		OperationID:   "post-feedback-proposal-preview",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/feedback/proposals/{id}/preview",
		Summary:       V1_PREFIX + "/feedback/proposals/{id}/preview",
		Description:   "Read-only replay preview of approving one proposal: judge the ledger through the patched config without applying anything",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusOK,
	}, PostProposalPreview)

	// POST /feedback/proposals/{id}/approve
	huma.Register(api, huma.Operation{
		OperationID:   "post-feedback-proposal-approve",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/feedback/proposals/{id}/approve",
		Summary:       V1_PREFIX + "/feedback/proposals/{id}/approve",
		Description:   "Human-approved proposal application: recompute-validate, back up, reload, verify, roll back on failure",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusOK,
	}, PostProposalApprove)

	// POST /feedback/proposals/{id}/dismiss
	huma.Register(api, huma.Operation{
		OperationID:   "post-feedback-proposal-dismiss",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/feedback/proposals/{id}/dismiss",
		Summary:       V1_PREFIX + "/feedback/proposals/{id}/dismiss",
		Description:   "Dismiss one proposal for 30 days",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusOK,
	}, PostProposalDismiss)

	// POST /feedback/proposals/{id}/undismiss
	huma.Register(api, huma.Operation{
		OperationID:   "post-feedback-proposal-undismiss",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/feedback/proposals/{id}/undismiss",
		Summary:       V1_PREFIX + "/feedback/proposals/{id}/undismiss",
		Description:   "Undo a proposal dismissal so it is proposed again",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusOK,
	}, PostProposalUndismiss)

	// POST /ask
	huma.Register(api, huma.Operation{
		OperationID:   "post-ask",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/ask",
		Summary:       V1_PREFIX + "/ask",
		Description:   "Ask the notifications: structured ledger query (facts + evidence entries, always available) with an optional manually triggered GenAI answer grounded in the matched entries; GenAI failures degrade to the structured result with a genai_error code, GenAI mode rate-limited per IP",
		Tags:          []string{"Status"},
		DefaultStatus: http.StatusOK,
		Middlewares:   huma.Middlewares{askIPMiddleware},
	}, PostAsk)

	// GET /frigate/profiles
	huma.Register(api, huma.Operation{
		OperationID: "get-frigate-profiles",
		Method:      http.MethodGet,
		Path:        V1_PREFIX + "/frigate/profiles",
		Summary:     V1_PREFIX + "/frigate/profiles",
		Description: "Frigate profile state: active profile from the retained MQTT profile/state topic, available list from Frigate /api/profiles (manual-entry degradation), unsupported on Frigate < 0.18, plus tracked classification states",
		Tags:        []string{"Status"},
	}, GetFrigateProfiles)

	// POST /frigate/profile
	huma.Register(api, huma.Operation{
		OperationID:   "post-frigate-profile",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/frigate/profile",
		Summary:       V1_PREFIX + "/frigate/profile",
		Description:   "Switch the Frigate profile by publishing {name} (or none) to the MQTT profile/set topic; switching clears Frigate runtime toggle overrides",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusOK,
	}, PostFrigateProfile)

	// GET /insights
	huma.Register(api, huma.Operation{
		OperationID: "get-insights",
		Method:      http.MethodGet,
		Path:        V1_PREFIX + "/insights",
		Summary:     V1_PREFIX + "/insights",
		Description: "Read-only ledger insights: cross-camera storm suggestion with replay estimate (never auto-applied) and per-channel trailing-7-day delivery rates with a sample guard; both carry the ledger's actual coverage days and a retention-truncation mark",
		Tags:        []string{"Status"},
	}, GetInsights)

	// POST /insights/storm/dismiss
	huma.Register(api, huma.Operation{
		OperationID:   "post-insights-storm-dismiss",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/insights/storm/dismiss",
		Summary:       V1_PREFIX + "/insights/storm/dismiss",
		Description:   "Dismiss the cross-camera grouping suggestion for a cooldown (data-dir state, no config change)",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusOK,
	}, PostStormDismiss)

	// POST /insights/storm/undismiss
	huma.Register(api, huma.Operation{
		OperationID:   "post-insights-storm-undismiss",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/insights/storm/undismiss",
		Summary:       V1_PREFIX + "/insights/storm/undismiss",
		Description:   "Undo a storm-suggestion dismissal",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusOK,
	}, PostStormUndismiss)

	// GET /ledger/summary
	huma.Register(api, huma.Operation{
		OperationID: "get-ledger-summary",
		Method:      http.MethodGet,
		Path:        V1_PREFIX + "/ledger/summary",
		Summary:     V1_PREFIX + "/ledger/summary",
		Description: "Count delivery-ledger entries in a trailing window by decision and reason",
		Tags:        []string{"Status"},
	}, GetLedgerSummary)

	// GET /delivery_queue
	huma.Register(api, huma.Operation{
		OperationID: "get-delivery-queue",
		Method:      http.MethodGet,
		Path:        V1_PREFIX + "/delivery_queue",
		Summary:     V1_PREFIX + "/delivery_queue",
		Description: "Opt-in redelivery queue: pending alerts awaiting redelivery, with attempts, next attempt, expiry and classified failure (no payloads or URLs)",
		Tags:        []string{"Status"},
	}, GetDeliveryQueue)

	// POST /delivery_queue/retry
	huma.Register(api, huma.Operation{
		OperationID:   "post-delivery-queue-retry",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/delivery_queue/retry",
		Summary:       V1_PREFIX + "/delivery_queue/retry",
		Description:   "Move one pending redelivery to due-now by id (gates still apply; refused while delivery retry is off or an attempt is in flight)",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusOK,
	}, PostDeliveryQueueRetry)

	// POST /delivery_queue/cancel
	huma.Register(api, huma.Operation{
		OperationID:   "post-delivery-queue-cancel",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/delivery_queue/cancel",
		Summary:       V1_PREFIX + "/delivery_queue/cancel",
		Description:   "Drop one pending redelivery by id at the user's request; the drop is recorded in the ledger",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusOK,
	}, PostDeliveryQueueCancel)

	// POST /monitor/test
	huma.Register(api, huma.Operation{
		OperationID:   "post-monitor-test",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/monitor/test",
		Summary:       V1_PREFIX + "/monitor/test",
		Description:   "Ping the saved external-monitor check-in URL once (no URL accepted in the request) and return the classified outcome",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusOK,
	}, PostMonitorTest)

	// POST /stats_digest/preview
	huma.Register(api, huma.Operation{
		OperationID:   "post-stats_digest-preview",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/stats_digest/preview",
		Summary:       V1_PREFIX + "/stats_digest/preview",
		Description:   "Preview the statistics digest text without sending it",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusOK,
	}, PreviewStatsDigest)

	// POST /stats_digest/run
	huma.Register(api, huma.Operation{
		OperationID:   "post-stats_digest-run",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/stats_digest/run",
		Summary:       V1_PREFIX + "/stats_digest/run",
		Description:   "Send the statistics digest immediately",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusOK,
	}, RunStatsDigest)

	// GET /templates
	huma.Register(api, huma.Operation{
		OperationID: "get-templates",
		Method:      http.MethodGet,
		Path:        V1_PREFIX + "/templates",
		Summary:     V1_PREFIX + "/templates",
		Description: "Retrieve current message templates",
		Tags:        []string{"Config"},
	}, GetTemplates)

	// PUT /templates
	huma.Register(api, huma.Operation{
		OperationID:   "put-templates",
		Method:        http.MethodPut,
		Path:          V1_PREFIX + "/templates",
		Summary:       V1_PREFIX + "/templates",
		Description:   "Replace message templates (validated, then written to disk)",
		Tags:          []string{"Config"},
		DefaultStatus: http.StatusAccepted,
	}, PutTemplates)

	// GET /templates/defaults
	huma.Register(api, huma.Operation{
		OperationID: "get-templates-defaults",
		Method:      http.MethodGet,
		Path:        V1_PREFIX + "/templates/defaults",
		Summary:     V1_PREFIX + "/templates/defaults",
		Description: "Retrieve factory (embedded) message templates, ignoring disk edits",
		Tags:        []string{"Config"},
	}, GetTemplateDefaults)

	// POST /templates/render
	huma.Register(api, huma.Operation{
		OperationID: "post-templates-render",
		Method:      http.MethodPost,
		Path:        V1_PREFIX + "/templates/render",
		Summary:     V1_PREFIX + "/templates/render",
		Description: "Render a message template against the sample event",
		Tags:        []string{"Config"},
	}, PostRenderTemplate)

	// GET /mute
	huma.Register(api, huma.Operation{
		OperationID: "get-mute",
		Method:      http.MethodGet,
		Path:        V1_PREFIX + "/mute",
		Summary:     V1_PREFIX + "/mute",
		Description: "List currently muted cameras",
		Tags:        []string{"Control"},
	}, GetMute)

	// POST /mute
	huma.Register(api, huma.Operation{
		OperationID:   "post-mute",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/mute",
		Summary:       V1_PREFIX + "/mute",
		Description:   "Mute a camera for a number of minutes",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusAccepted,
	}, PostMute)

	// DELETE /mute
	huma.Register(api, huma.Operation{
		OperationID:   "delete-mute",
		Method:        http.MethodDelete,
		Path:          V1_PREFIX + "/mute",
		Summary:       V1_PREFIX + "/mute",
		Description:   "Remove a camera's mute",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusAccepted,
	}, DeleteMute)

	// GET /telegram/buttons
	huma.Register(api, huma.Operation{
		OperationID: "get-telegram-buttons",
		Method:      http.MethodGet,
		Path:        V1_PREFIX + "/telegram/buttons",
		Summary:     V1_PREFIX + "/telegram/buttons",
		Description: "Inline-button polling state per Telegram profile",
		Tags:        []string{"Status"},
	}, GetTelegramButtons)

	// POST /frigate_check
	huma.Register(api, huma.Operation{
		OperationID: "post-frigate-check",
		Method:      http.MethodPost,
		Path:        V1_PREFIX + "/frigate_check",
		Summary:     V1_PREFIX + "/frigate_check",
		Description: "Probe a Frigate server's version endpoint",
		Tags:        []string{"Control"},
	}, PostFrigateCheck)

	// GET /frigate_meta
	huma.Register(api, huma.Operation{
		OperationID: "get-frigate-meta",
		Method:      http.MethodGet,
		Path:        V1_PREFIX + "/frigate_meta",
		Summary:     V1_PREFIX + "/frigate_meta",
		Description: "Retrieve Frigate cameras, zones, labels, sub-labels, MQTT settings and version",
		Tags:        []string{"Config"},
	}, GetFrigateMeta)

	// GET /controls
	huma.Register(api, huma.Operation{
		OperationID: "get-controls",
		Method:      http.MethodGet,
		Path:        V1_PREFIX + "/controls",
		Summary:     V1_PREFIX + "/controls",
		Description: "List notification control switches (global, per-camera, custom)",
		Tags:        []string{"Control"},
	}, GetControls)

	// POST /controls
	huma.Register(api, huma.Operation{
		OperationID:   "post-controls",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/controls",
		Summary:       V1_PREFIX + "/controls",
		Description:   "Create a user-defined control switch",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusCreated,
	}, PostControls)

	// PUT /controls/schedule/{slug}
	// NOTE: literal-first, not /controls/{slug}/schedule — the latter
	// conflicts in net/http ServeMux with PUT /controls/scenes/{slug}
	// (both match /controls/scenes/schedule, neither more specific)
	// and panics at boot. Guarded by api.TestProductionRouteTableRegisters.
	huma.Register(api, huma.Operation{
		OperationID:   "put-control-schedule",
		Method:        http.MethodPut,
		Path:          V1_PREFIX + "/controls/schedule/{slug}",
		Summary:       V1_PREFIX + "/controls/schedule/{slug}",
		Description:   "Replace one switch's timed schedule rules (empty clears; flips fan out like manual flips, source 定时计划）",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusAccepted,
	}, PutControlSchedule)

	// GET /controls/scenes
	huma.Register(api, huma.Operation{
		OperationID: "get-scenes",
		Method:      http.MethodGet,
		Path:        V1_PREFIX + "/controls/scenes",
		Summary:     V1_PREFIX + "/controls/scenes",
		Description: "List scenes with reflective active state (ON when every action matches)",
		Tags:        []string{"Control"},
	}, GetScenes)

	// POST /controls/scenes
	huma.Register(api, huma.Operation{
		OperationID:   "post-scenes",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/controls/scenes",
		Summary:       V1_PREFIX + "/controls/scenes",
		Description:   "Create a scene (named set of switch target states)",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusCreated,
	}, PostScenes)

	// PUT /controls/scenes/{slug}
	huma.Register(api, huma.Operation{
		OperationID:   "put-scene",
		Method:        http.MethodPut,
		Path:          V1_PREFIX + "/controls/scenes/{slug}",
		Summary:       V1_PREFIX + "/controls/scenes/{slug}",
		Description:   "Replace a scene's name and actions (slug and HomeKit identity unchanged)",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusAccepted,
	}, PutScene)

	// DELETE /controls/scenes/{slug}
	huma.Register(api, huma.Operation{
		OperationID:   "delete-scene",
		Method:        http.MethodDelete,
		Path:          V1_PREFIX + "/controls/scenes/{slug}",
		Summary:       V1_PREFIX + "/controls/scenes/{slug}",
		Description:   "Delete a scene (member switches untouched)",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusAccepted,
	}, DeleteScene)

	// POST /controls/scenes/{slug}/activate
	huma.Register(api, huma.Operation{
		OperationID:   "post-scene-activate",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/controls/scenes/{slug}/activate",
		Summary:       V1_PREFIX + "/controls/scenes/{slug}/activate",
		Description:   "Activate a scene: apply every action through the normal flip path (source 场景）",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusAccepted,
	}, PostSceneActivate)

	// POST /controls/scenes/{slug}/homekit-hidden
	huma.Register(api, huma.Operation{
		OperationID:   "post-scene-homekit-hidden",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/controls/scenes/{slug}/homekit-hidden",
		Summary:       V1_PREFIX + "/controls/scenes/{slug}/homekit-hidden",
		Description:   "Hide or show one scene in HomeKit (aid kept; MQTT and console unaffected)",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusAccepted,
	}, PostSceneHomeKitHidden)

	// GET /controls/sensors
	huma.Register(api, huma.Operation{
		OperationID: "get-sensors",
		Method:      http.MethodGet,
		Path:        V1_PREFIX + "/controls/sensors",
		Summary:     V1_PREFIX + "/controls/sensors",
		Description: "List per-camera motion sensors (opt-in, live motion, last trigger) and the auto-reset period",
		Tags:        []string{"Control"},
	}, GetSensors)

	// PUT /controls/sensors/reset
	huma.Register(api, huma.Operation{
		OperationID:   "put-sensor-reset",
		Method:        http.MethodPut,
		Path:          V1_PREFIX + "/controls/sensors/reset",
		Summary:       V1_PREFIX + "/controls/sensors/reset",
		Description:   "Set the global motion-sensor auto-reset quiet period in seconds (default 60)",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusAccepted,
	}, PutSensorReset)

	// POST /controls/sensors/{camera}/enabled
	huma.Register(api, huma.Operation{
		OperationID:   "post-sensor-enabled",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/controls/sensors/{camera}/enabled",
		Summary:       V1_PREFIX + "/controls/sensors/{camera}/enabled",
		Description:   "Enable or disable one camera's motion sensor (HomeKit accessory + retained MQTT motion topic)",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusAccepted,
	}, PostSensorEnabled)

	// POST /controls/sensors/{camera}/homekit-hidden
	huma.Register(api, huma.Operation{
		OperationID:   "post-sensor-homekit-hidden",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/controls/sensors/{camera}/homekit-hidden",
		Summary:       V1_PREFIX + "/controls/sensors/{camera}/homekit-hidden",
		Description:   "Hide or show one motion sensor in HomeKit (aid kept; MQTT and console unaffected)",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusAccepted,
	}, PostSensorHomeKitHidden)

	// GET /controls/{slug}
	huma.Register(api, huma.Operation{
		OperationID: "get-control",
		Method:      http.MethodGet,
		Path:        V1_PREFIX + "/controls/{slug}",
		Summary:     V1_PREFIX + "/controls/{slug}",
		Description: "Retrieve one control switch by slug",
		Tags:        []string{"Control"},
	}, GetControl)

	// POST /controls/{slug}/set
	huma.Register(api, huma.Operation{
		OperationID:   "post-control-set",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/controls/{slug}/set",
		Summary:       V1_PREFIX + "/controls/{slug}/set",
		Description:   "Flip one control switch (fans out to MQTT retained state and HomeKit)",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusAccepted,
	}, PostControlSet)

	// DELETE /controls/{slug}
	huma.Register(api, huma.Operation{
		OperationID:   "delete-control",
		Method:        http.MethodDelete,
		Path:          V1_PREFIX + "/controls/{slug}",
		Summary:       V1_PREFIX + "/controls/{slug}",
		Description:   "Delete a user-defined control switch (built-ins cannot be deleted)",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusAccepted,
	}, DeleteControl)

	// POST /controls/{slug}/rename
	huma.Register(api, huma.Operation{
		OperationID:   "post-control-rename",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/controls/{slug}/rename",
		Summary:       V1_PREFIX + "/controls/{slug}/rename",
		Description:   "Rename a user-defined control switch (slug and HomeKit identity are unchanged)",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusAccepted,
	}, PostControlRename)

	// POST /controls/{slug}/homekit-hidden
	huma.Register(api, huma.Operation{
		OperationID:   "post-control-homekit-hidden",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/controls/{slug}/homekit-hidden",
		Summary:       V1_PREFIX + "/controls/{slug}/homekit-hidden",
		Description:   "Hide or show one control switch in HomeKit (aid kept; MQTT and console unaffected)",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusAccepted,
	}, PostControlHomeKitHidden)

	// GET /controls/mqtt
	huma.Register(api, huma.Operation{
		OperationID: "get-controls-mqtt",
		Method:      http.MethodGet,
		Path:        V1_PREFIX + "/controls/mqtt",
		Summary:     V1_PREFIX + "/controls/mqtt",
		Description: "Report the generic MQTT control-switch transport (enabled, connected, topics)",
		Tags:        []string{"Control"},
	}, GetControlsMQTT)

	// GET /controls/homekit
	huma.Register(api, huma.Operation{
		OperationID: "get-controls-homekit",
		Method:      http.MethodGet,
		Path:        V1_PREFIX + "/controls/homekit",
		Summary:     V1_PREFIX + "/controls/homekit",
		Description: "Report the embedded HomeKit (HAP) bridge (pairing, setup code, server state)",
		Tags:        []string{"Control"},
	}, GetControlsHomeKit)

	// POST /controls/homekit/restart
	huma.Register(api, huma.Operation{
		OperationID:   "post-homekit-restart",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/controls/homekit/restart",
		Summary:       V1_PREFIX + "/controls/homekit/restart",
		Description:   "Manually restart the HomeKit bridge (pairing unaffected; accessories rebuilt fresh)",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusAccepted,
	}, PostHomeKitRestart)

	// POST /controls/homekit/resync
	huma.Register(api, huma.Operation{
		OperationID:   "post-homekit-resync",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/controls/homekit/resync",
		Summary:       V1_PREFIX + "/controls/homekit/resync",
		Description:   "Reconcile the running HomeKit bridge with the switch store (live add/remove, state re-push)",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusAccepted,
	}, PostHomeKitResync)

	// POST /controls/homekit/forget-pairings
	huma.Register(api, huma.Operation{
		OperationID:   "post-homekit-forget-pairings",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/controls/homekit/forget-pairings",
		Summary:       V1_PREFIX + "/controls/homekit/forget-pairings",
		Description:   "Forget all HomeKit pairings and restart the bridge (identity unchanged)",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusAccepted,
	}, PostHomeKitForgetPairings)

	// POST /controls/homekit/reset-identity
	huma.Register(api, huma.Operation{
		OperationID:   "post-homekit-reset-identity",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/controls/homekit/reset-identity",
		Summary:       V1_PREFIX + "/controls/homekit/reset-identity",
		Description:   "Reset the HomeKit bridge identity (new PIN/SetupId) and restart; every iPhone must pair again",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusAccepted,
	}, PostHomeKitResetIdentity)

	// POST /controls/demo
	huma.Register(api, huma.Operation{
		OperationID:   "post-controls-demo",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/controls/demo",
		Summary:       V1_PREFIX + "/controls/demo",
		Description:   "Publish a set command to the MQTT broker (simulated MQTT client demo); the broker echoes it back through the subscription",
		Tags:          []string{"Control"},
		DefaultStatus: http.StatusAccepted,
	}, PostControlsDemo)

	// GET /diagnostics
	huma.Register(api, huma.Operation{
		OperationID: "get-diagnostics",
		Method:      http.MethodGet,
		Path:        V1_PREFIX + "/diagnostics",
		Summary:     V1_PREFIX + "/diagnostics",
		Description: "Logs & diagnostics for bug reports: version, health, data/log paths and the redacted log tail",
		Tags:        []string{"Status"},
	}, GetDiagnostics)

	// GET /backups
	huma.Register(api, huma.Operation{
		OperationID: "get-backups",
		Method:      http.MethodGet,
		Path:        V1_PREFIX + "/backups",
		Summary:     V1_PREFIX + "/backups",
		Description: "List state backups (config, switches, mutes, stats, templates)",
		Tags:        []string{"Backup"},
	}, GetBackups)

	// POST /backups
	huma.Register(api, huma.Operation{
		OperationID:   "post-backups",
		Method:        http.MethodPost,
		Path:          V1_PREFIX + "/backups",
		Summary:       V1_PREFIX + "/backups",
		Description:   "Create a state backup now",
		Tags:          []string{"Backup"},
		DefaultStatus: http.StatusCreated,
	}, PostBackupCreate)

	// POST /backups/{name}/restore
	huma.Register(api, huma.Operation{
		OperationID: "post-backup-restore",
		Method:      http.MethodPost,
		Path:        V1_PREFIX + "/backups/{name}/restore",
		Summary:     V1_PREFIX + "/backups/{name}/restore",
		Description: "Restore a state backup (current state is snapshotted first)",
		Tags:        []string{"Backup"},
	}, PostBackupRestore)

	// POST /backups/{name}/rehearse
	huma.Register(api, huma.Operation{
		OperationID: "post-backup-rehearse",
		Method:      http.MethodPost,
		Path:        V1_PREFIX + "/backups/{name}/rehearse",
		Summary:     V1_PREFIX + "/backups/{name}/rehearse",
		Description: "Dry-run a restore: integrity, offline config validation and diff against current state; changes nothing",
		Tags:        []string{"Backup"},
	}, PostBackupRehearse)

	// DELETE /backups/{name}
	huma.Register(api, huma.Operation{
		OperationID: "delete-backup",
		Method:      http.MethodDelete,
		Path:        V1_PREFIX + "/backups/{name}",
		Summary:     V1_PREFIX + "/backups/{name}",
		Description: "Delete one state backup",
		Tags:        []string{"Backup"},
	}, DeleteBackup)
}
