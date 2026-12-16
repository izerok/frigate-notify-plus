package notifier

import (
	"fmt"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/rs/zerolog/log"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
)

// Cross-camera incident grouping (off by default): the first alert for
// a configured label rings immediately — the first ring is never
// delayed to collect members — and repeats for the same label on
// cameras the incident has not seen yet fold into it instead of
// ringing again. One summary ("front door -> side yard -> back yard,
// 3 times") follows once the incident goes quiet. Same-camera
// repeats are visit merge's job and are neither folded nor counted
// here, so A -> B -> A rings once, folds B, and the second A is left
// to visit merge / cooldown exactly as before.
//
// The grouping gate runs after mute and before cooldown: folded
// repeats never consume a cooldown slot, and the global cooldown can
// no longer blind-swallow the very repeats the summary must count.
//
// A first alert starts the incident PENDING. It only becomes active
// (able to fold repeats) once it has passed the downstream gates
// (cooldown, visit merge, hourly cap) in the same dispatch; if a
// downstream gate swallows it, the pending incident is cancelled and
// the next alert re-competes as first ring. Without this, one
// swallowed first ring would fold the whole walk-through into
// silence. Delivery success does not gate activation: a failed first
// delivery already has ledger + redelivery/fallback handling.
//
// Threat honesty: at first-ring time the GenAI threat is usually
// unknown, so grouping cannot promise "Critical never folds". A
// repeat whose threat is already known Critical is never folded; a
// Critical verdict that arrives later rides the escalation path,
// which bypasses grouping like tests, triggers and re-reminders.
//
// The decision core (incidentCore) is shared verbatim between the
// live tracker and the replay preview simulation — one
// implementation, so the preview cannot drift from live semantics.
// State is in memory; a restart drops an open incident without its
// summary (same as visit merge and cooldown).

// incidentMaxDuration caps one incident: however busy the walk, after
// this long the incident closes with its summary and the next alert
// opens a fresh one, so an evening of family activity can never fold
// into a single ring.
const incidentMaxDuration = 15 * time.Minute

type incidentState struct {
	id      string
	label   string
	first   time.Time
	last    time.Time // last folded (or first) alert
	window  time.Duration
	cameras []string // chain in first-seen order, first ring first
	merged  int      // repeats folded in after the first ring
	active  bool     // first ring passed the downstream gates
	// targets are the first ring's routed sender keys ("provider#index");
	// the summary goes to exactly those, never to every channel.
	targets []string
}

func (s *incidentState) snapshot() incidentState {
	cp := *s
	cp.cameras = slices.Clone(s.cameras)
	cp.targets = slices.Clone(s.targets)
	return cp
}

// incidentAction is the core's verdict for one alert.
type incidentAction int

const (
	incidentNone      incidentAction = iota // not eligible / seen camera / pending rival: pass through untouched
	incidentCandidate                       // first ring of a new pending incident
	incidentFold                            // repeat on a new camera: suppress, count it
)

type incidentVerdict struct {
	action  incidentAction
	id      string   // incident id for candidate/fold
	merged  int      // folded total after this alert (fold only)
	cameras []string // chain so far (fold only)
	// closed carries an expired incident this alert displaced, when it
	// had folded repeats and is owed a summary. The caller dispatches
	// (live) or counts (replay) it before handling the new alert, so
	// ordering stays chronological.
	closed *incidentState
}

// incidentCore is the pure decision state: one open incident per
// label. Not safe for concurrent use; the live tracker wraps it in a
// mutex, the replay simulation is single-threaded.
type incidentCore struct {
	groups map[string]*incidentState
	seq    int
}

func (c *incidentCore) expired(s *incidentState, now time.Time) bool {
	return now.Sub(s.last) >= s.window || now.Sub(s.first) >= incidentMaxDuration
}

// step judges one alert. settings must have grouping on and the label
// eligible (callers check); bypasses (test/escalation/trigger/
// re-remind/GenAI update/known-Critical) never reach here.
func (c *incidentCore) step(camera, label string, settings models.General, now time.Time) incidentVerdict {
	if c.groups == nil {
		c.groups = make(map[string]*incidentState)
	}
	var closed *incidentState
	if s := c.groups[label]; s != nil {
		if c.expired(s, now) {
			if s.active && s.merged > 0 {
				cp := s.snapshot()
				closed = &cp
			}
			delete(c.groups, label)
		} else if s.active {
			if slices.Contains(s.cameras, camera) {
				// Same camera again: visit merge / cooldown own it;
				// not folded, not counted, window not extended.
				return incidentVerdict{action: incidentNone}
			}
			s.cameras = append(s.cameras, camera)
			s.merged++
			s.last = now
			return incidentVerdict{action: incidentFold, id: s.id, merged: s.merged,
				cameras: slices.Clone(s.cameras)}
		} else {
			// A rival first ring is still pending downstream. Folding
			// into an incident whose first ring may be swallowed would
			// silence this alert too, so pass through untouched; the
			// normal gates decide whether it rings.
			return incidentVerdict{action: incidentNone}
		}
	}
	c.seq++
	s := &incidentState{
		id:      "inc-" + strconv.Itoa(c.seq),
		label:   label,
		first:   now,
		last:    now,
		window:  time.Duration(settings.IncidentWindowSeconds()) * time.Second,
		cameras: []string{camera},
	}
	c.groups[label] = s
	return incidentVerdict{action: incidentCandidate, id: s.id, closed: closed}
}

// activate marks a pending incident's first ring as through the
// downstream gates and records where its summary must go.
func (c *incidentCore) activate(id string, targets []string) {
	for _, s := range c.groups {
		if s.id == id && !s.active {
			s.active = true
			s.targets = slices.Clone(targets)
			return
		}
	}
}

// cancel drops a pending incident whose first ring was swallowed
// downstream, so the next alert re-competes as first ring.
func (c *incidentCore) cancel(id string) {
	for label, s := range c.groups {
		if s.id == id && !s.active {
			delete(c.groups, label)
			return
		}
	}
}

// flushExpired closes incidents that have gone quiet (or hit the
// duration cap) and returns those owed a summary. Stale pending
// incidents (first ring never resolved) are dropped silently.
func (c *incidentCore) flushExpired(now time.Time) []*incidentState {
	var done []*incidentState
	for label, s := range c.groups {
		if !c.expired(s, now) {
			continue
		}
		if s.active && s.merged > 0 {
			cp := s.snapshot()
			done = append(done, &cp)
		}
		delete(c.groups, label)
	}
	return done
}

// incidentTracker is the live, mutex-guarded core.
type incidentTracker struct {
	mu   sync.Mutex
	core incidentCore
}

var incidentGroup incidentTracker

func (t *incidentTracker) step(camera, label string, settings models.General, now time.Time) incidentVerdict {
	t.mu.Lock()
	v := t.core.step(camera, label, settings, now)
	t.mu.Unlock()
	if v.closed != nil {
		incidentSummaryDispatch(v.closed)
	}
	return v
}

func (t *incidentTracker) activate(id string, targets []string) {
	t.mu.Lock()
	defer t.mu.Unlock()
	t.core.activate(id, targets)
}

func (t *incidentTracker) cancel(id string) {
	t.mu.Lock()
	defer t.mu.Unlock()
	t.core.cancel(id)
}

func (t *incidentTracker) flushExpired(now time.Time) []*incidentState {
	t.mu.Lock()
	done := t.core.flushExpired(now)
	t.mu.Unlock()
	for _, s := range done {
		incidentSummaryDispatch(s)
	}
	return done
}

// reset clears all incidents. Used by tests.
func (t *incidentTracker) reset() {
	t.mu.Lock()
	defer t.mu.Unlock()
	t.core = incidentCore{}
}

// StartIncidentMonitor flushes incident summaries as incidents go
// quiet, on the same 30s rhythm as visit merge.
func StartIncidentMonitor() {
	go func() {
		ticker := time.NewTicker(30 * time.Second)
		for range ticker.C {
			incidentGroup.flushExpired(time.Now())
		}
	}()
}

// incidentSummaryDispatch is the summary sender; tests stub it so
// unit tests never deliver through real configured channels.
var incidentSummaryDispatch = dispatchIncidentSummary

// dispatchIncidentSummary sends the one closing summary for an
// incident, to exactly the first ring's routed targets (resolved
// against currently enabled, channel-switched-on profiles). Like the
// visit summary it bypasses cooldown/hourly cap — it is the second
// half of an alert that already passed every gate — but the unified
// silence gate applies: a mute or quiet hours started after the
// first ring holds the summary back, recorded in the ledger.
func dispatchIncidentSummary(s *incidentState) {
	lang := notifyLang()
	chain := strings.Join(s.cameras, " → ")
	total := s.merged + 1
	title := fmt.Sprintf(pick(lang, "%s 先后出现在 %d 个相机", "%s seen on %d cameras"),
		s.label, len(s.cameras))
	body := fmt.Sprintf(pick(lang,
		"同一个 %s 先后出现在 %s，共触发 %d 次；期间的跨相机重复提醒已合并为这一条。",
		"The same %s appeared on %s (%d triggers); cross-camera repeats were merged into this one summary."),
		s.label, chain, total)
	args := map[string]string{
		"label": s.label, "cameras": strings.Join(s.cameras, ","),
		"chain": chain, "total": strconv.Itoa(total),
		"merged": strconv.Itoa(s.merged), "incident_id": s.id,
	}
	event := summaryEvent(body, s.first)
	event.Camera = s.cameras[0]
	event.Label = s.label
	event.Extra.GenAITitle = title
	event.Extra.CameraName = s.cameras[0]

	label := "跨相机汇总 · " + chain + " " + s.label
	if drop := summarySilenceGate(s.cameras, time.Now()); drop != nil {
		log.Info().Str("incident_id", s.id).Str("reason_code", drop.reason).
			Msg("Incident summary dropped - silence gate")
		recordSystemEntryCoded(event, nil, label+" · "+drop.suffix, drop.reason,
			"incident_summary", mergeArgs(args, drop.args), "incident_summary_title", args)
		return
	}
	want := make(map[string]bool, len(s.targets))
	for _, k := range s.targets {
		want[k] = true
	}
	var senders []alertSender
	for _, sender := range allAlertSenders() {
		if want[sender.name+"#"+strconv.Itoa(sender.index)] {
			senders = append(senders, sender)
		}
	}
	if len(senders) == 0 {
		recordSystemEntryCoded(event, nil, label+" · 没有可用渠道", ReasonNoEligibleProvider,
			"incident_summary", args, "incident_summary_title", args)
		return
	}
	config.Internal.Status.LastNotification = time.Now()
	names := senderNames(senders)
	results := deliverToSenders(senders, event, nil)
	entry := baseEntry(event)
	entry.Kind = KindSummary
	entry.Detail = strings.Join(names, ", ") + " · " + label
	entry.DetailCode = "incident_summary"
	entry.DetailArgs = mergeArgs(args, map[string]string{"providers": strings.Join(names, ", ")})
	entry.TitleCode = "incident_summary_title"
	entry.TitleArgs = args
	entry.Gates = []GateOutcome{{Gate: "incident_group", Outcome: GatePass, Detail: "summary"},
		{Gate: "delivery", Outcome: deliveryGateOutcome(results), Detail: deliveryDetail(results)}}
	recordDispatch(entry, results)
	log.Info().Str("incident_id", s.id).Int("total", total).Msg("Incident summary dispatched")
}
