package events

import (
	"encoding/json"
	"fmt"
	"slices"
	"strings"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/controls"
	"github.com/izerok/frigate-notify-plus/models"
	"github.com/izerok/frigate-notify-plus/notifier"
	"github.com/izerok/frigate-notify-plus/util"
	"github.com/rs/zerolog/log"
)

// processReview handles a live review and advances the backfill
// watermark; recovered reviews enter via processReviewFrom so the
// watermark only moves by the backfill pass itself.
func processReview(review models.Review) {
	noteReviewSeen(review.StartTime)
	processReviewFrom(review, false)
}

// processReviewFrom handles querying detections under a review &
// preparing for sending an alert. backfill marks a review recovered
// after an MQTT outage; every gate still re-checks current state.
func processReviewFrom(review models.Review, backfill bool) {
	if config.ConfigData.Alerts.General.RecheckDelay != 0 {
		review = recheckReview(review)
	}

	config.Internal.Status.LastEvent = time.Now()

	// Convert to human-readable timestamp
	reviewTime := time.Unix(int64(review.StartTime), 0)
	log.Info().
		Str("review_id", review.ID).
		Str("camera", review.Camera).
		Int("num_detections", len(review.Data.Detections)).
		Str("objects", strings.Join(review.Data.Objects, ",")).
		Str("audio", strings.Join(review.Data.Audio, ",")).
		Str("zones", strings.Join(review.Data.Zones, ",")).
		Str("severity", review.Severity).
		Msg("Processing review...")
	log.Debug().
		Str("review_id", review.ID).
		Msgf("Review start time: %s", reviewTime)

	// Motion sensor (v0.2.0 WS-C): a review carrying detections is
	// Frigate seeing an object on this camera. Trigger before the
	// notification filters below — the sensor reports what Frigate
	// saw, independent of whether a notification goes out.
	// Audio-only reviews (no detections) do not trigger it.
	if len(review.Data.Detections) > 0 {
		controls.TriggerMotion(review.Camera)
	}

	if !config.ConfigData.Alerts.General.NotifyDetections && review.Severity == "detection" {
		log.Info().
			Str("review_id", review.ID).
			Str("reason_code", notifier.ReasonDetectionOnly).
			Msg("Review dropped - Event is detection only, not alert")
		var ev models.Event
		ev.Camera = review.Camera
		ev.Extra.ReviewID = review.ID
		ev.Extra.Backfill = backfill
		if len(review.Data.Objects) > 0 {
			ev.Label = review.Data.Objects[0]
		}
		notifier.RecordSuppressed(ev, notifier.ReasonDetectionOnly,
			map[string]string{"severity": review.Severity},
			[]notifier.GateOutcome{{Gate: "severity", Outcome: notifier.GateDrop, Detail: notifier.ReasonDetectionOnly}})
		return
	}

	// Check if audio-only event
	if len(review.Data.Detections) == 0 && len(review.Data.Audio) != 0 {
		if config.ConfigData.Alerts.General.AudioOnly == "allow" {
			// Assemble some info via Review item, since there is no detection event to look up
			var audioEvent models.Event
			audioEvent.StartTime = review.StartTime
			audioEvent.Extra.Audio = strings.Join(review.Data.Audio, ",")
			audioEvent.Camera = review.Camera
			audioEvent.Extra.Backfill = backfill
			audioEvent.Extra.ReviewLink = config.ConfigData.Frigate.PublicURL + "/review?id=" + review.ID
			notifier.SendAlert([]models.Event{audioEvent})
			return
		} else {
			log.Info().
				Str("review_id", review.ID).
				Str("reason_code", notifier.ReasonAudioOnly).
				Msg("Review dropped - Audio only event")
			var ev models.Event
			ev.Camera = review.Camera
			ev.Extra.ReviewID = review.ID
			ev.Extra.Backfill = backfill
			ev.Extra.Audio = strings.Join(review.Data.Audio, ",")
			if len(review.Data.Audio) > 0 {
				ev.Label = review.Data.Audio[0]
			}
			notifier.RecordSuppressed(ev, notifier.ReasonAudioOnly,
				map[string]string{"audio": ev.Extra.Audio},
				[]notifier.GateOutcome{{Gate: "audio", Outcome: notifier.GateDrop, Detail: notifier.ReasonAudioOnly}})
			return
		}
	}

	// Retrieve detailed detection information
	reviewFiltered := false
	var detections []models.Event
	for _, id := range review.Data.Detections {
		url := fmt.Sprintf("%s/api/events/%s", config.ConfigData.Frigate.Server, id)

		response, err := util.HTTPGet(url, config.ConfigData.Frigate.Insecure, "")
		if err != nil {
			config.Internal.Status.Frigate.API = "unreachable"
			log.Error().
				Err(err).
				Str("review_id", review.ID).
				Str("detection_id", id).
				Msgf("Unable to retrieve detection information")
			continue
		}
		config.Internal.Status.Frigate.API = "ok"

		var detection models.Event
		json.Unmarshal(response, &detection)

		// For events collected via API, top-level top_score value is no longer used
		// So need to replace it with data.top_score value
		if detection.TopScore == 0 {
			detection.TopScore = detection.Data.TopScore
		}

		// Wait for license plate data before notifying, if set
		if config.ConfigData.Alerts.LicensePlate.Enabled {
			waitforLPR(&detection)
		}

		// Check that event passes configured filters
		detection.CurrentZones = detection.Zones
		detection.Extra.Backfill = backfill
		if ok, sup := checkEventFilters(detection, false); !ok {
			detection.Extra.ReviewID = review.ID
			sup.record(detection)
			reviewFiltered = true
			break
		}

		// Add special link to review page
		detection.Extra.ReviewLink = config.ConfigData.Frigate.PublicURL + "/review?id=" + review.ID

		detections = append(detections, detection)
	}

	// Check to make sure at least 1 detection passed filters
	if len(detections) == 0 {
		log.Info().
			Str("review_id", review.ID).
			Msgf("Review dropped - No events eligible for notification")
		return
	}

	// If any detection would be filtered, skip notifying on this review
	if reviewFiltered {
		log.Info().
			Str("review_id", review.ID).
			Msgf("Review dropped - One or more detections are filtered")
		return
	}

	// Skip objects already notified, so they cannot keep a new object in the same
	// review from alerting. Zones are only marked here, once the review is known
	// to pass the filters.
	var newDetections []models.Event
	type notifiedDrop struct {
		detection models.Event
		reason    string
	}
	var drops []notifiedDrop
	for _, detection := range detections {
		if notified, reason := alreadyNotified(detection); !notified {
			newDetections = append(newDetections, detection)
		} else {
			drops = append(drops, notifiedDrop{detection, reason})
		}
	}
	if len(newDetections) == 0 {
		// The whole review is suppressed this way; record it (repeats
		// coalesce). A repeat object beside a fresh one is not a lost
		// alert and is not recorded.
		for _, d := range drops {
			d.detection.Extra.ReviewID = review.ID
			notifier.RecordSuppressed(d.detection, d.reason,
				map[string]string{"zones": strings.Join(d.detection.CurrentZones, ",")},
				[]notifier.GateOutcome{
					{Gate: "event_filter", Outcome: notifier.GatePass},
					{Gate: "already_notified", Outcome: notifier.GateDrop, Detail: d.reason},
				})
		}
	}
	if len(newDetections) == 0 {
		log.Info().
			Str("review_id", review.ID).
			Msg("Review dropped - All objects already notified on their zones")
		return
	}
	detections = newDetections

	// Set ReviewID for notification cache tracking
	detections[0].Extra.ReviewID = review.ID
	detections[0].Extra.Backfill = backfill

	// Populate GenAI fields from review metadata if available and enabled
	if models.DerefBool(config.ConfigData.Alerts.General.GenAI.Enabled, true) && review.Data.Metadata != nil {
		applyGenAIMetadata(&detections[0], review.Data.Metadata)
		log.Debug().
			Str("review_id", review.ID).
			Str("genai_title", review.Data.Metadata.Title).
			Str("genai_threat_level", detections[0].Extra.GenAIThreatLevel).
			Msg("GenAI metadata applied to notification")
	}

	// Send alert with snapshot; SendAlert marks the review as notified
	notifier.SendAlert(detections)
}

// processGenAIReviewUpdate handles GenAI metadata updates for a review.
// This has its own flow separate from processReview because GenAI updates
// arrive after the initial notification was already sent, so we must bypass
// zone cache and other filters that would drop the event as "already notified".
func processGenAIReviewUpdate(review models.Review) {
	if !models.DerefBool(config.ConfigData.Alerts.General.GenAI.Enabled, true) {
		log.Debug().
			Str("review_id", review.ID).
			Msg("GenAI update ignored - GenAI is disabled")
		return
	}

	// update_notif off normally ignores the update — but profiles with
	// send_after_genai are waiting on exactly this metadata as their
	// release trigger, so a review with holds still processes (the
	// dispatch then releases the holds only, no update elsewhere).
	updateNotif := models.DerefBool(config.ConfigData.Alerts.General.GenAI.UpdateNotif, true)
	if !updateNotif && !notifier.HasHeld(review.ID) {
		log.Debug().
			Str("review_id", review.ID).
			Msg("GenAI update ignored - update_notif is disabled")
		return
	}

	if review.Data.Metadata == nil {
		log.Debug().
			Str("review_id", review.ID).
			Msg("GenAI update ignored - no metadata present")
		return
	}

	// Only follow up on reviews that processReview sent an alert for
	if !reviewNotified(review.ID) {
		log.Debug().
			Str("review_id", review.ID).
			Msg("GenAI update ignored - review was not notified")
		return
	}

	log.Debug().
		Str("review_id", review.ID).
		Str("genai_title", review.Data.Metadata.Title).
		Str("genai_summary", review.Data.Metadata.ShortSummary).
		Int("genai_threat_level", review.Data.Metadata.PotentialThreatLevel).
		Msg("Processing GenAI review update")

	// Skip audio-only events with no detections
	if len(review.Data.Detections) == 0 {
		log.Debug().
			Str("review_id", review.ID).
			Msg("GenAI update ignored - no detections to enrich")
		return
	}

	// Retrieve detection details from Frigate API (bypass zone cache)
	var detections []models.Event
	for _, id := range review.Data.Detections {
		url := fmt.Sprintf("%s/api/events/%s", config.ConfigData.Frigate.Server, id)

		response, err := util.HTTPGet(url, config.ConfigData.Frigate.Insecure, "")
		if err != nil {
			log.Error().
				Err(err).
				Str("review_id", review.ID).
				Str("detection_id", id).
				Msg("GenAI update - Unable to retrieve detection information")
			continue
		}

		var detection models.Event
		json.Unmarshal(response, &detection)

		if detection.TopScore == 0 {
			detection.TopScore = detection.Data.TopScore
		}
		detection.CurrentZones = detection.Zones
		detection.Extra.ReviewLink = config.ConfigData.Frigate.PublicURL + "/review?id=" + review.ID

		detections = append(detections, detection)
	}

	if len(detections) == 0 {
		log.Debug().
			Str("review_id", review.ID).
			Msg("GenAI update dropped - No detections found")
		return
	}

	// Lead with the object the alert led with, so the update describes it again
	lead := notifiedEventID(review.ID)
	if i := slices.IndexFunc(detections, func(d models.Event) bool { return d.ID == lead }); i > 0 {
		detections[0], detections[i] = detections[i], detections[0]
	}

	// Populate GenAI fields from review metadata
	meta := review.Data.Metadata
	applyGenAIMetadata(&detections[0], meta)

	// Mark as GenAI update so providers can edit existing messages
	detections[0].Extra.ReviewID = review.ID
	detections[0].Extra.IsGenAIUpdate = true

	log.Debug().
		Str("review_id", review.ID).
		Str("genai_title", meta.Title).
		Str("genai_threat_level", detections[0].Extra.GenAIThreatLevel).
		Msg("Sending GenAI-enriched notification")

	// Send notification directly, bypassing zone cache
	if updateNotif {
		notifier.SendAlert(detections)
	} else {
		notifier.SendGenAIHeldRelease(detections)
	}
}

// threatLevelLabel converts Frigate's potential_threat_level into a human-readable
// string. Frigate 0.18 defines the scale as 0 = normal, 1 = suspicious,
// 2 = critical threat; anything above 2 is treated as critical.
func threatLevelLabel(level int) string {
	switch {
	case level <= 0:
		return "Normal"
	case level == 1:
		return "Suspicious"
	default:
		return "Critical"
	}
}

// applyGenAIMetadata copies GenAI review metadata from Frigate into the
// template-facing Extra fields of an event.
func applyGenAIMetadata(event *models.Event, meta *models.ReviewMetadata) {
	event.Extra.GenAITitle = meta.Title
	event.Extra.GenAISummary = meta.ShortSummary
	event.Extra.GenAIScene = meta.Scene
	event.Extra.GenAIThreatLevel = threatLevelLabel(meta.PotentialThreatLevel)
	event.Extra.GenAIObservations = meta.Observations

	if len(meta.OtherConcerns) > 0 {
		event.Extra.GenAIConcerns = strings.Join(meta.OtherConcerns, ", ")
	}

	if meta.Confidence > 0 {
		event.Extra.GenAIConfidence = fmt.Sprintf("%v%%", int(meta.Confidence*100))
	}
}

func recheckReview(review models.Review) models.Review {
	delay := config.ConfigData.Alerts.General.RecheckDelay
	log.Debug().
		Str("review_id", review.ID).
		Int("recheck_delay", delay).
		Msg("Waiting to re-check review details")
	time.Sleep(time.Duration(delay) * time.Second)
	log.Debug().
		Str("review_id", review.ID).
		Int("recheck_delay", delay).
		Msg("Re-checking review details")

	url := config.ConfigData.Frigate.Server + "/api/review/" + review.ID
	response, err := util.HTTPGet(url, config.ConfigData.Frigate.Insecure, "", config.ConfigData.Frigate.Headers...)
	if err != nil {
		config.Internal.Status.Health = "frigate webapi unreachable"
		config.Internal.Status.Frigate.API = "unreachable"
		log.Error().
			Err(err).
			Msgf("Cannot get event from %s", url)
		return review
	}
	config.Internal.Status.Health = "ok"
	config.Internal.Status.Frigate.API = "ok"

	json.Unmarshal([]byte(response), &review)
	return review
}
