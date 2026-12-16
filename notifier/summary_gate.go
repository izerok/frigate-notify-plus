package notifier

import (
	"strings"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/controls"
)

// Unified silence gate for summary-class notifications (r21): the
// cross-camera incident summary, the visit summary, the silence-end
// recap and the MQTT-backfill overflow summary are the second half
// of alerts that already rang, so they bypass cooldown and the
// per-profile filters — but a silence the user turned on AFTER the
// first ring must hold them back exactly as it holds a new alert:
// the global switch, the all-camera timed mute, the global quiet
// hours, and (for summaries tied to specific cameras) a timed mute
// covering every camera the summary names. One camera of an
// incident chain being muted does not silence the summary for the
// others. Threat does not exempt a summary: Critical semantics are
// unchanged (a known-Critical repeat never folds, escalations ride
// their own path), and a summary is not a new alert.
//
// The gate only judges; each caller records the drop in the ledger
// in its own detail_code shape (drop_reason carries the reason), or
// — for the recap — keeps its bucket and retries when the silence
// ends, so held counts are never lost.

type summaryGateDrop struct {
	reason string
	args   map[string]string
	// suffix is the legacy Chinese detail tail ("全部静默至 23:00");
	// the console renders the reason from drop_reason instead.
	suffix string
}

// summarySilenceGate returns nil when a summary may ring now, or the
// silence layer holding it back. cameras names the summary's scope:
// empty means all cameras (per-camera mutes do not apply).
func summarySilenceGate(cameras []string, now time.Time) *summaryGateDrop {
	if !controls.GlobalEnabled() {
		return &summaryGateDrop{reason: ReasonGlobalSwitchOff, suffix: "全局通知已关闭"}
	}
	if muted, until := GlobalMuted(); muted {
		return &summaryGateDrop{
			reason: ReasonMutedGlobal,
			args:   map[string]string{"muted_until": until.Format(time.RFC3339)},
			suffix: "全部静默至 " + until.Format("15:04"),
		}
	}
	if q := config.ConfigData.Alerts.Quiet; quietAt(q, now) {
		return &summaryGateDrop{
			reason: ReasonQuietGlobal,
			args:   map[string]string{"quiet_start": q.Start, "quiet_end": q.End},
			suffix: "静默时段中",
		}
	}
	if len(cameras) > 0 {
		var latest time.Time
		allMuted := true
		for _, camera := range cameras {
			muted, until := IsMuted(camera)
			if !muted {
				allMuted = false
				break
			}
			if until.After(latest) {
				latest = until
			}
		}
		if allMuted {
			return &summaryGateDrop{
				reason: ReasonMutedCamera,
				args: map[string]string{
					"camera":      strings.Join(cameras, ","),
					"muted_until": latest.Format(time.RFC3339),
				},
				suffix: "相机静默至 " + latest.Format("15:04"),
			}
		}
	}
	return nil
}
