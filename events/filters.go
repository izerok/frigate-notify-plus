package events

import (
	"fmt"
	"slices"
	"strings"
	"time"

	"github.com/rs/zerolog/log"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
	"github.com/izerok/frigate-notify-plus/notifier"
)

// suppression describes one event-layer drop for the delivery ledger:
// the reason code, its arguments, and the gate chain up to the drop.
type suppression struct {
	reason string
	args   map[string]string
	gates  []notifier.GateOutcome
}

// record writes the suppression to the ledger against the event.
func (sup *suppression) record(event models.Event) {
	if sup == nil {
		return
	}
	notifier.RecordSuppressed(event, sup.reason, sup.args, sup.gates)
}

// checkEventFilters processes incoming event through configured filters to determine if it should generate a notification.
// With checkNotified false the already-notified checks are skipped and left to the caller.
// On a drop it returns the suppression for the ledger; the caller records it.
func checkEventFilters(event models.Event, checkNotified bool) (bool, *suppression) {
	var gates []notifier.GateOutcome
	pass := func(gate string) {
		gates = append(gates, notifier.GateOutcome{Gate: gate, Outcome: notifier.GatePass})
	}
	drop := func(gate, reason string, args map[string]string) (bool, *suppression) {
		gates = append(gates, notifier.GateOutcome{Gate: gate, Outcome: notifier.GateDrop, Detail: reason})
		return false, &suppression{reason: reason, args: args, gates: gates}
	}

	// Check if audio event
	if event.Data.Type == "audio" && config.ConfigData.Alerts.General.AudioOnly == "drop" {
		log.Info().Str("event_id", event.ID).Str("reason_code", notifier.ReasonAudioOnly).Msg("Event dropped - Audio only.")
		return drop("audio", notifier.ReasonAudioOnly, nil)
	}
	pass("audio")

	// Check if notifications are currently disabled
	if !config.Internal.Status.Notifications.Enabled {
		log.Info().Str("event_id", event.ID).Str("reason_code", notifier.ReasonGlobalSwitchOff).Msg("Event dropped - Notifications currently disabled.")
		return drop("notifications_enabled", notifier.ReasonGlobalSwitchOff, nil)
	}
	pass("notifications_enabled")

	// Skip excluded cameras
	if slices.Contains(config.ConfigData.Frigate.Cameras.Exclude, event.Camera) {
		log.Info().
			Str("event_id", event.ID).
			Str("camera", event.Camera).
			Str("reason_code", notifier.ReasonCameraExcluded).
			Msg("Event dropped - Camera Excluded")
		return drop("camera_excluded", notifier.ReasonCameraExcluded, map[string]string{"camera": event.Camera})
	}
	pass("camera_excluded")

	// Drop event if no snapshot or clip is available - Event is likely being filtered on Frigate side.
	// For example, if a camera has `required_zones` set - then there may not be any clip or snap until
	// object moves into required zone
	if !event.HasClip && !event.HasSnapshot {
		log.Info().
			Str("event_id", event.ID).
			Str("reason_code", notifier.ReasonNoMedia).
			Msg("Event dropped - No snapshot or clip available")
		return drop("media", notifier.ReasonNoMedia, nil)
	}
	pass("media")

	// Check if already notified on this event or its zones
	if checkNotified {
		if notified, reason := alreadyNotified(event); notified {
			return drop("already_notified", reason, map[string]string{"zones": strings.Join(event.CurrentZones, ",")})
		}
		pass("already_notified")
	}

	// Drop event if no snapshot & skip_nosnap is true
	if !event.HasSnapshot && strings.ToLower(config.ConfigData.Alerts.General.NoSnap) == "drop" {
		log.Info().
			Str("event_id", event.ID).
			Str("reason_code", notifier.ReasonNosnap).
			Msg("Event dropped - No snapshot available")
		return drop("nosnap", notifier.ReasonNosnap, nil)
	}
	pass("nosnap")

	// Check quiet hours
	if isQuietHours() {
		log.Info().
			Str("event_id", event.ID).
			Str("reason_code", notifier.ReasonQuietGlobal).
			Msg("Event dropped - Quiet hours.")
		return drop("quiet", notifier.ReasonQuietGlobal, map[string]string{
			"quiet_start": config.ConfigData.Alerts.Quiet.Start,
			"quiet_end":   config.ConfigData.Alerts.Quiet.End,
		})
	}
	pass("quiet")

	// Check Zone filter
	if ok, reason := isAllowedZone(event.ID, event.CurrentZones); !ok {
		return drop("zone", reason, map[string]string{
			"zones": strings.Join(event.CurrentZones, ","),
			"allow": strings.Join(config.ConfigData.Alerts.Zones.Allow, ","),
			"block": strings.Join(config.ConfigData.Alerts.Zones.Block, ","),
		})
	}
	pass("zone")

	// Check Label filter
	if ok, reason := isAllowedLabel(event.ID, event.Label, "label"); !ok {
		return drop("label", reason, map[string]string{"label": event.Label})
	}
	pass("label")

	// Check label score
	if !aboveMinScore(event.ID, event.TopScore) {
		return drop("min_score", notifier.ReasonMinScore, map[string]string{
			"label":     event.Label,
			"score":     fmt.Sprintf("%.0f", event.TopScore*100),
			"min_score": fmt.Sprintf("%.0f", config.ConfigData.Alerts.Labels.MinScore),
		})
	}
	pass("min_score")

	// Check Sublabel filter
	sublabel := event.SubLabel
	if ok, _ := isAllowedLabel(event.ID, sublabel, "sublabel"); !ok {
		return drop("sublabel", notifier.ReasonSublabelBlocked, map[string]string{"sublabel": sublabel})
	}
	pass("sublabel")

	// Check license plate filterd
	if ok, _ := isAllowedLabel(event.ID, event.Data.RecognizedLicensePlate, "license_plate"); !ok {
		return drop("license_plate", notifier.ReasonLicensePlate, map[string]string{"license_plate": event.Data.RecognizedLicensePlate})
	}
	pass("license_plate")

	// Default
	return true, nil
}

// alreadyNotified reports whether the event already alerted, with notify_once
// set, or on all of its current zones; otherwise it records those zones as
// alerted. The second return names the ledger reason on a drop.
func alreadyNotified(event models.Event) (bool, string) {
	// Check if notify_once is set & we already notified on this event
	if config.ConfigData.Alerts.General.NotifyOnce {
		// Check if cache already contains event ID
		if getCachebyID(event.ID) != nil {
			log.Info().
				Str("event_id", event.ID).
				Str("reason_code", notifier.ReasonNotifyOnce).
				Msg("Event dropped - Already notified & notify_once is set")
			return true, notifier.ReasonNotifyOnce
		}
	}

	if zoneAlreadyAlerted(event) {
		log.Info().
			Str("event_id", event.ID).
			Str("camera", event.Camera).
			Str("label", event.Label).
			Str("zones", strings.Join(event.CurrentZones, ",")).
			Str("reason_code", notifier.ReasonAlreadyNotifiedZone).
			Msg("Event dropped - Already notified on this zone")
		return true, notifier.ReasonAlreadyNotifiedZone
	}
	log.Debug().
		Str("event_id", event.ID).
		Str("camera", event.Camera).
		Str("label", event.Label).
		Str("zones", strings.Join(event.CurrentZones, ",")).
		Msg("Object entered new zone")
	return false, ""
}

// isQuietHours checks to see if current event time is within window for supressing notifications
func isQuietHours() bool {
	currentTime, _ := time.Parse("15:04:05", time.Now().Format("15:04:05"))
	start, _ := time.Parse("15:04", config.ConfigData.Alerts.Quiet.Start)
	end, _ := time.Parse("15:04", config.ConfigData.Alerts.Quiet.End)
	log.Trace().
		Time("current_time", currentTime).
		Time("quiet_start", start).
		Time("quiet_end", end).
		Msg("Check quiet hours")
	// Check if quiet period is overnight
	if end.Before(start) {
		if currentTime.After(start) || currentTime.Before(end) {
			return true
		}
	}
	// Otherwise check if between start & end times
	if currentTime.After(start) && currentTime.Before(end) {
		return true
	}
	return false
}

// isAllowedZone verifies whether a zone should be allowed to generate a notification
func isAllowedZone(id string, zones []string) (bool, string) {
	log.Trace().
		Str("event_id", id).
		Strs("zones", zones).
		Str("allow_unzoned", config.ConfigData.Alerts.Zones.Unzoned).
		Strs("blocked", config.ConfigData.Alerts.Zones.Block).
		Strs("allowed", config.ConfigData.Alerts.Zones.Allow).
		Msg("Check allowed zone")
	// By default, send events without a zone unless specified otherwise
	if strings.ToLower(config.ConfigData.Alerts.Zones.Unzoned) == "drop" && len(zones) == 0 {
		log.Info().
			Str("event_id", id).
			Str("zones", strings.Join(zones, ",")).
			Str("reason_code", notifier.ReasonZoneUnzoned).
			Msg("Event dropped - Outside of zone.")
		return false, notifier.ReasonZoneUnzoned
	} else if len(zones) == 0 {
		return true, ""
	}
	// Check zone block list
	for _, zone := range zones {
		if slices.Contains(config.ConfigData.Alerts.Zones.Block, zone) {
			log.Info().
				Str("event_id", id).
				Str("zones", strings.Join(zones, ",")).
				Str("reason_code", notifier.ReasonZoneBlocked).
				Msg("Event dropped - Zone block list.")
			return false, notifier.ReasonZoneBlocked
		}
	}
	// If no allow list, all events are permitted
	if len(config.ConfigData.Alerts.Zones.Allow) == 0 {
		return true, ""
	}
	// Check zone allow list
	for _, zone := range zones {
		if slices.Contains(config.ConfigData.Alerts.Zones.Allow, zone) {
			return true, ""
		}
	}
	// Default drop event
	log.Info().
		Str("event_id", id).
		Str("zones", strings.Join(zones, ",")).
		Str("reason_code", notifier.ReasonZoneBlocked).
		Msg("Event dropped - Not on zone allow list.")
	return false, notifier.ReasonZoneBlocked
}

// isAllowedLabel verifies whether a label, sublabel, or license plate should be allowed to generate a notification
func isAllowedLabel(id string, label string, kind string) (bool, string) {
	var blocked []string
	var allowed []string
	if kind == "label" {
		blocked = config.ConfigData.Alerts.Labels.Block
		allowed = config.ConfigData.Alerts.Labels.Allow
		log.Trace().
			Str("event_id", id).
			Str("label", label).
			Strs("blocked", blocked).
			Strs("allowed", allowed).
			Msg("Check allowed label")
	}
	if kind == "sublabel" {
		blocked = config.ConfigData.Alerts.SubLabels.Block
		allowed = config.ConfigData.Alerts.SubLabels.Allow
		log.Trace().
			Str("event_id", id).
			Str("label", label).
			Strs("blocked", blocked).
			Strs("allowed", allowed).
			Msg("Check allowed sublabel")
	}
	if kind == "license_plate" {
		blocked = config.ConfigData.Alerts.LicensePlate.Block
		allowed = config.ConfigData.Alerts.LicensePlate.Allow
		log.Trace().
			Str("event_id", id).
			Str("license_plate", label).
			Strs("blocked", blocked).
			Strs("allowed", allowed).
			Msg("Check allowed license_plate")
	}

	blockedReason := notifier.ReasonLabelBlocked
	notAllowedReason := notifier.ReasonLabelNotAllowed
	if kind == "sublabel" {
		blockedReason = notifier.ReasonSublabelBlocked
		notAllowedReason = notifier.ReasonSublabelBlocked
	}
	if kind == "license_plate" {
		blockedReason = notifier.ReasonLicensePlate
		notAllowedReason = notifier.ReasonLicensePlate
	}
	// Check block list
	if slices.Contains(blocked, label) {
		log.Info().
			Str("event_id", id).
			Str(kind, label).
			Str("reason_code", blockedReason).
			Msgf("Event dropped - %s block list.", kind)
		return false, blockedReason
	}
	// If no allow list, all events are permitted
	if len(allowed) == 0 {
		return true, ""
	}
	// Check allow list
	if slices.Contains(allowed, label) {
		return true, ""
	}

	// Default drop event
	log.Info().
		Str("event_id", id).
		Str(kind, label).
		Str("reason_code", notAllowedReason).
		Msgf("Event dropped - Not on %s allow list.", kind)
	return false, notAllowedReason
}

// aboveMinScore checks if label score is above configured minimum
func aboveMinScore(id string, score float64) bool {
	minScore := config.ConfigData.Alerts.Labels.MinScore
	score = score * 100
	log.Trace().
		Str("event_id", id).
		Float64("event_score", score).
		Float64("min_score", minScore).
		Msg("Check minimum score")
	if score >= minScore {
		return true
	} else {
		log.Info().
			Str("event_id", id).
			Float64("score", score).
			Msg("Event dropped - Does not meet minimum label score.")
		return false
	}
}
