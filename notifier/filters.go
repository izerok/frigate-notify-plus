package notifier

import (
	"slices"
	"time"

	"github.com/izerok/frigate-notify-plus/models"
	"github.com/rs/zerolog/log"
)

// checkAlertFilters will determine which notification provider is able to
// send this alert. On a drop it also returns the sub-reason (quiet,
// camera, zone, label, sublabel, min_score) and its arguments, for the
// ledger's provider_filter explanation.
func checkAlertFilters(events []models.Event, filters models.AlertFilter, provider notifMeta) (bool, string, map[string]string) {
	return checkAlertFiltersAt(events, filters, provider, time.Now())
}

// checkAlertFiltersAt is checkAlertFilters with the clock injected:
// the replay preview judges a historical entry by the quiet hours in
// force at the entry's own time, not by "now". Live behaviour is the
// wrapper above, unchanged.
func checkAlertFiltersAt(events []models.Event, filters models.AlertFilter, provider notifMeta, now time.Time) (bool, string, map[string]string) {
	log.Trace().
		Str("provider", provider.name).
		Int("provider_id", provider.index).
		Msg("Checking alert filters")

	// Collect event details
	var cameras, labels, sublabels, zones []string
	for _, event := range events {
		if !slices.Contains(cameras, event.Camera) {
			cameras = append(cameras, event.Camera)
		}
		if !slices.Contains(labels, event.Label) {
			labels = append(labels, event.Label)
		}
		if !slices.Contains(sublabels, event.SubLabel) {
			sublabels = append(sublabels, event.SubLabel)
		}
		for _, zone := range eventZones(event) {
			if !slices.Contains(zones, zone) {
				zones = append(zones, zone)
			}
		}
	}

	// Check against quiet hours
	currentTime, _ := time.Parse("15:04:05", now.Format("15:04:05"))
	start, _ := time.Parse("15:04", filters.Quiet.Start)
	end, _ := time.Parse("15:04", filters.Quiet.End)
	log.Trace().
		Time("current_time", currentTime).
		Time("quiet_start", start).
		Time("quiet_end", end).
		Str("provider", provider.name).
		Int("provider_id", provider.index).
		Msg("Check quiet hours")
	// Check if quiet period is overnight
	if end.Before(start) {
		if currentTime.After(start) || currentTime.Before(end) {
			log.Debug().
				Str("provider", provider.name).
				Int("provider_id", provider.index).
				Msg("Notification droppped - Quiet hours")
			return false, "quiet", map[string]string{"quiet_start": filters.Quiet.Start, "quiet_end": filters.Quiet.End}
		}
	}
	// Otherwise check if between start & end times
	if currentTime.After(start) && currentTime.Before(end) {
		log.Debug().
			Str("provider", provider.name).
			Int("provider_id", provider.index).
			Msg("Notification droppped - Quiet hours")
		return false, "quiet", map[string]string{"quiet_start": filters.Quiet.Start, "quiet_end": filters.Quiet.End}
	}

	// Check filtered cameras
	log.Trace().
		Str("provider", provider.name).
		Int("provider_id", provider.index).
		Strs("cameras", cameras).
		Strs("allowed", filters.Cameras).
		Msg("Check allowed cameras")
	if len(filters.Cameras) >= 1 {
		match := false
		for _, camera := range cameras {
			if slices.Contains(filters.Cameras, camera) {
				match = true
				break
			}
		}
		if !match {
			log.Debug().
				Str("provider", provider.name).
				Int("provider_id", provider.index).
				Msg("Notification droppped - Camera not on filter list")
			return false, "camera", nil
		}
	}

	// Check filtered zones
	log.Trace().
		Str("provider", provider.name).
		Int("provider_id", provider.index).
		Strs("zones", zones).
		Strs("allowed", filters.Zones).
		Msg("Check allowed zone")
	if len(filters.Zones) >= 1 {
		match := false
		for _, zone := range zones {
			if slices.Contains(filters.Zones, zone) {
				match = true
				break
			}
		}
		if !match {
			log.Debug().
				Str("provider", provider.name).
				Int("provider_id", provider.index).
				Msg("Notification droppped - Zone not on filter list")
			return false, "zone", nil
		}
	}

	// Check filtered Labels
	log.Trace().
		Str("provider", provider.name).
		Int("provider_id", provider.index).
		Strs("labels", labels).
		Strs("allowed", filters.Labels).
		Msg("Check allowed label")
	if len(filters.Labels) >= 1 {
		match := false
		for _, label := range labels {
			if slices.Contains(filters.Labels, label) {
				match = true
				break
			}
		}
		if !match {
			log.Debug().
				Str("provider", provider.name).
				Int("provider_id", provider.index).
				Msg("Notification droppped - Label not on filter list")
			return false, "label", nil
		}
	}

	// Check filtered Sublabels
	log.Trace().
		Str("provider", provider.name).
		Int("provider_id", provider.index).
		Strs("sublabels", sublabels).
		Strs("allowed", filters.Sublabels).
		Msg("Check allowed sublabel")
	if len(filters.Sublabels) >= 1 {
		match := false
		for _, sublabel := range sublabels {
			if slices.Contains(filters.Sublabels, sublabel) {
				match = true
				break
			}
		}
		if !match {
			log.Debug().
				Str("provider", provider.name).
				Int("provider_id", provider.index).
				Msg("Notification droppped - Sublabel not on filter list")
			return false, "sublabel", nil
		}
	}

	// Check per-label minimum detection scores (upstream #164). An event is
	// dropped only if some configured label has scored detections and every
	// scored detection of that label is below its minimum. Labels without a
	// configured minimum are unaffected, and detections without a score
	// (TopScore 0: audio-only events, test alerts, Frigate list items) fail
	// open — a missing score never drops an alert.
	if len(filters.MinScore) > 0 {
		for label, min := range filters.MinScore {
			scored := 0
			anyAbove := false
			for _, event := range events {
				if event.Label != label || event.TopScore <= 0 {
					continue
				}
				scored++
				if event.TopScore >= min {
					anyAbove = true
				}
			}
			if scored > 0 && !anyAbove {
				log.Debug().
					Str("provider", provider.name).
					Int("provider_id", provider.index).
					Str("label", label).
					Float64("min_score", min).
					Msg("Notification droppped - Label score below minimum")
				return false, "min_score", map[string]string{"label": label}
			}
		}
	}

	// Alert permitted if all conditions pass
	log.Trace().
		Str("provider", provider.name).
		Int("provider_id", provider.index).
		Msg("Alert filters passed!")
	return true, "", nil
}
