package notifier

import (
	"fmt"
	"strings"

	"github.com/rs/zerolog/log"

	"github.com/izerok/frigate-notify-plus/controls"
	"github.com/izerok/frigate-notify-plus/models"
)

// Standby rerouting: when every channel in a dispatch failed, each
// failed profile that names a standby (alerts.<provider>[].fallback)
// reroutes the alert to that one profile. The guards are the point:
//
//   - Only when NOTHING delivered. If another channel already got
//     the alert through, a reroute would buzz the user twice for one
//     event, so it never fires.
//   - One hop. A rerouted delivery never reroutes again, so mutual
//     standbys (A->B, B->A) cannot loop.
//   - No repeats. A standby that already attempted this dispatch
//     (and failed) is not retried, and several failed primaries
//     naming the same standby produce one reroute, not several.
//   - The standby may be a disabled (standby-only) profile, but a
//     channel switch that is OFF still blocks it — the switch is
//     the user's explicit "not this channel" and wins.
//   - At most one extra delivery per failed primary, and the
//     dispatch already counted once toward the hourly cap, so a
//     dead primary cannot amplify into a flood: worst case the
//     standby receives exactly the alerts the primary would have.
//
// Every reroute is recorded in the ledger entry's deliveries with
// FallbackFrom / FallbackReason, so "why did Bark buzz when Telegram
// is my channel" has a recorded answer. Test alerts and GenAI
// caption updates never reroute (the caller decides via allow).

// deliverWithFallback delivers to senders and, when allowed and
// nothing delivered, reroutes through configured standbys.
func deliverWithFallback(senders []alertSender, event models.Event, snap []byte, allow bool) []Delivery {
	results := deliverToSenders(senders, event, snap)
	if !allow {
		return results
	}
	for _, d := range results {
		if d.Status == DeliverySent {
			return results
		}
	}
	attempted := make(map[string]bool, len(senders))
	for _, s := range senders {
		attempted[fmt.Sprintf("%s#%d", s.name, s.index)] = true
	}
	rerouted := make(map[string]bool)
	for i, sender := range senders {
		if results[i].Status != DeliveryFailed || sender.fallback == nil {
			continue
		}
		fb := sender.fallback
		key := fmt.Sprintf("%s#%d", fb.Provider, models.DerefInt(fb.Index, 0))
		from := fmt.Sprintf("%s#%d", sender.name, sender.index)
		if attempted[key] || rerouted[key] {
			// Already tried (and failed) in this dispatch, or an
			// earlier primary already rerouted to it: one attempt
			// per standby per alert, recorded so the ledger shows
			// the reroute was considered, not forgotten.
			results = append(results, Delivery{
				Provider: fb.Provider, Index: models.DerefInt(fb.Index, 0),
				Status: DeliverySkipped, Error: ReasonFallbackDuplicate,
				FallbackFrom: from, FallbackReason: truncateReason(results[i].Error),
			})
			continue
		}
		standby, ok := standbySender(fb)
		if !ok {
			results = append(results, Delivery{
				Provider: fb.Provider, Index: models.DerefInt(fb.Index, 0),
				Status: DeliverySkipped, Error: ReasonFallbackMissing,
				FallbackFrom: from, FallbackReason: truncateReason(results[i].Error),
			})
			continue
		}
		if !controls.ChannelEnabled(standby.name, standby.index) {
			results = append(results, Delivery{
				Provider: standby.name, Index: standby.index,
				Status: DeliverySkipped, Error: ReasonChannelSwitchOff,
				FallbackFrom: from, FallbackReason: truncateReason(results[i].Error),
			})
			continue
		}
		rerouted[key] = true
		log.Info().Str("from", from).Str("to", key).
			Str("reason_code", "fallback_reroute").
			Msg("Primary channel failed and nothing delivered; rerouting to standby")
		got := deliverToSenders([]alertSender{standby}, event, snap)
		for _, d := range got {
			d.FallbackFrom = from
			d.FallbackReason = truncateReason(results[i].Error)
			results = append(results, d)
		}
	}
	return results
}

// standbySender resolves a fallback target to its sender, including
// disabled standby-only profiles. The full profile list is rebuilt
// from config so a standby added by a config reload is found.
func standbySender(fb *models.FallbackTarget) (alertSender, bool) {
	idx := models.DerefInt(fb.Index, 0)
	for _, s := range allProfileSenders() {
		if s.name == fb.Provider && s.index == idx {
			return s, true
		}
	}
	return alertSender{}, false
}

// truncateReason keeps the primary's error short enough for the
// ledger row; the full error stays on the primary's own delivery.
func truncateReason(err string) string {
	err = strings.TrimSpace(err)
	if len(err) > 160 {
		return err[:160] + "…"
	}
	return err
}
