package controls

// Per-switch schedules (v0.2.0 WS-C): each switch may carry timed rules
// ("weekdays 08:00 OFF, 18:00 ON"). The scheduler flips switches through
// the same SetSwitch path as the console, so MQTT retained state, the
// HomeKit accessory and last_command_source （定时计划） all stay in sync.
//
// Semantics, decided in the WS-C plan:
//   - A schedule is a third, independent time layer next to quiet hours
//     (alerts.quiet, which only suppresses sending) and timed mute
//     (mute.json): it flips the switch itself, exactly like a manual
//     flip, and neither quiet hours nor mute block or alter it.
//   - A manual flip after a scheduled one stands until the next
//     scheduled transition; the scheduler never fights the user.
//   - Restart catch-up: on startup the state implied by the most recent
//     past transition is applied, but only when that transition is newer
//     than the switch's last change (UpdatedAt). A transition missed
//     while the process was down is therefore applied, while a manual
//     flip made before the restart is never undone by an older rule.
//   - Two rules landing on the same minute: the later rule in the list
//     wins (deterministic, documented for the console editor).

import (
	"fmt"
	"sort"
	"sync"
	"time"

	"github.com/rs/zerolog/log"
)

// ScheduleRule is one timed flip: on the given weekdays (0=Sunday ..
// 6=Saturday, Go's time.Weekday numbering) at Time ("HH:MM", local time)
// set the switch to On.
type ScheduleRule struct {
	Days []int  `json:"days"`
	Time string `json:"time"`
	On   bool   `json:"on"`
}

// NextTransition is a switch's next scheduled flip, computed at read
// time for the console (never persisted).
type NextTransition struct {
	At time.Time `json:"at"`
	On bool      `json:"on"`
}

// MaxScheduleRules bounds one switch's rule list.
const MaxScheduleRules = 14

// ValidateScheduleRules checks a rule list and returns it normalized
// (days sorted and deduplicated). An empty list is valid (no schedule).
func ValidateScheduleRules(rules []ScheduleRule) ([]ScheduleRule, error) {
	if len(rules) > MaxScheduleRules {
		return nil, fmt.Errorf("at most %d schedule rules per switch", MaxScheduleRules)
	}
	out := make([]ScheduleRule, 0, len(rules))
	for i, r := range rules {
		if len(r.Days) == 0 {
			return nil, fmt.Errorf("schedule rule %d: days must not be empty", i+1)
		}
		seen := map[int]bool{}
		days := make([]int, 0, len(r.Days))
		for _, d := range r.Days {
			if d < 0 || d > 6 {
				return nil, fmt.Errorf("schedule rule %d: day %d out of range (0=Sunday .. 6=Saturday)", i+1, d)
			}
			if !seen[d] {
				seen[d] = true
				days = append(days, d)
			}
		}
		sort.Ints(days)
		if _, _, err := parseRuleTime(r.Time); err != nil {
			return nil, fmt.Errorf("schedule rule %d: %v", i+1, err)
		}
		out = append(out, ScheduleRule{Days: days, Time: r.Time, On: r.On})
	}
	return out, nil
}

func parseRuleTime(s string) (hour, minute int, err error) {
	if len(s) != 5 || s[2] != ':' {
		return 0, 0, fmt.Errorf("time %q must look like \"08:00\"", s)
	}
	t, err := time.Parse("15:04", s)
	if err != nil {
		return 0, 0, fmt.Errorf("time %q must look like \"08:00\"", s)
	}
	return t.Hour(), t.Minute(), nil
}

// ruleOccurrence returns the rule's occurrence on the calendar day of
// day (local time), whether or not the rule fires that weekday.
func ruleOccurrence(r ScheduleRule, day time.Time) time.Time {
	h, m, _ := parseRuleTime(r.Time)
	return time.Date(day.Year(), day.Month(), day.Day(), h, m, 0, 0, day.Location())
}

func ruleFiresOn(r ScheduleRule, weekday time.Weekday) bool {
	for _, d := range r.Days {
		if time.Weekday(d) == weekday {
			return true
		}
	}
	return false
}

// nextTransition returns the earliest rule occurrence strictly after
// from. Ties (same minute) resolve to the later rule in the list.
func nextTransition(rules []ScheduleRule, from time.Time) (time.Time, bool, bool) {
	var best time.Time
	var bestOn, found bool
	for _, r := range rules {
		for add := 0; add <= 7; add++ {
			day := from.AddDate(0, 0, add)
			if !ruleFiresOn(r, day.Weekday()) {
				continue
			}
			occ := ruleOccurrence(r, day)
			if !occ.After(from) {
				continue
			}
			if !found || !occ.After(best) {
				best, bestOn, found = occ, r.On, true
			}
			break // earliest occurrence of this rule found
		}
	}
	return best, bestOn, found
}

// latestTransition returns the most recent rule occurrence at or before
// from (searching back 8 days, which always covers a weekly rule).
// Ties resolve to the later rule in the list.
func latestTransition(rules []ScheduleRule, from time.Time) (time.Time, bool, bool) {
	var best time.Time
	var bestOn, found bool
	for _, r := range rules {
		for sub := 0; sub <= 7; sub++ {
			day := from.AddDate(0, 0, -sub)
			if !ruleFiresOn(r, day.Weekday()) {
				continue
			}
			occ := ruleOccurrence(r, day)
			if occ.After(from) {
				continue
			}
			if !found || !occ.Before(best) {
				best, bestOn, found = occ, r.On, true
			}
			break
		}
	}
	return best, bestOn, found
}

// SetSwitchSchedule replaces one switch's schedule rules (empty clears
// the schedule). The switch state itself is not flipped: the next rule
// occurrence applies, and startup catch-up compares against the
// UpdatedAt stamped here, so a rule whose time already passed today
// does not fire retroactively.
func SetSwitchSchedule(slug string, rules []ScheduleRule) (Switch, error) {
	normalized, err := ValidateScheduleRules(rules)
	if err != nil {
		return Switch{}, err
	}
	swMu.Lock()
	row, ok := switches[slug]
	if !ok {
		swMu.Unlock()
		return Switch{}, fmt.Errorf("unknown switch %q", slug)
	}
	row.Schedules = normalized
	row.UpdatedAt = time.Now()
	switches[slug] = row
	sw := toSwitch(slug, row)
	swMu.Unlock()
	saveSwitches()
	return sw, nil
}

// scheduledSwitch is one switch's rules snapshot for the scheduler.
type scheduledSwitch struct {
	slug      string
	rules     []ScheduleRule
	updatedAt time.Time
}

func scheduledSwitches() []scheduledSwitch {
	swMu.RLock()
	defer swMu.RUnlock()
	var out []scheduledSwitch
	for slug, row := range switches {
		if len(row.Schedules) > 0 {
			out = append(out, scheduledSwitch{slug, row.Schedules, row.UpdatedAt})
		}
	}
	sort.Slice(out, func(i, j int) bool { return out[i].slug < out[j].slug })
	return out
}

// ApplyScheduleCatchUp applies, per scheduled switch, the state implied
// by the most recent past transition when that transition is newer than
// the switch's last change. Run once at startup (see the package
// comment for the semantics). Returns the slugs flipped.
func ApplyScheduleCatchUp(now time.Time) []string {
	var flipped []string
	for _, ss := range scheduledSwitches() {
		occ, on, ok := latestTransition(ss.rules, now)
		if !ok || !occ.After(ss.updatedAt) {
			continue
		}
		if _, err := SetSwitch(ss.slug, on, SourceSchedule); err != nil {
			log.Warn().Err(err).Str("switch", ss.slug).Msg("Schedule catch-up flip failed")
			continue
		}
		log.Info().Str("switch", ss.slug).Bool("on", on).Time("transition", occ).
			Msg("Applied missed schedule transition after restart")
		flipped = append(flipped, ss.slug)
	}
	return flipped
}

// ApplyScheduleWindow applies every transition in (from, to]: per
// switch the latest occurrence in the window wins. This is the tick
// path; a delayed tick (system sleep) still lands the right state.
// Returns the slugs flipped.
func ApplyScheduleWindow(from, to time.Time) []string {
	var flipped []string
	for _, ss := range scheduledSwitches() {
		occ, on, ok := latestTransition(ss.rules, to)
		if !ok || !occ.After(from) {
			continue
		}
		if _, err := SetSwitch(ss.slug, on, SourceSchedule); err != nil {
			log.Warn().Err(err).Str("switch", ss.slug).Msg("Scheduled flip failed")
			continue
		}
		log.Info().Str("switch", ss.slug).Bool("on", on).Time("transition", occ).
			Msg("Applied scheduled switch flip")
		flipped = append(flipped, ss.slug)
	}
	return flipped
}

var schedulerOnce sync.Once

// StartScheduler runs startup catch-up and then ticks every 15 seconds
// applying due transitions. Called once from main after the transports
// are registered and the HomeKit bridge is up, so catch-up flips fan
// out live. Schedules are read from the store on every tick, so console
// edits take effect without a restart.
func StartScheduler() {
	schedulerOnce.Do(func() {
		go func() {
			last := time.Now()
			ApplyScheduleCatchUp(last)
			ticker := time.NewTicker(15 * time.Second)
			defer ticker.Stop()
			for now := range ticker.C {
				ApplyScheduleWindow(last, now)
				last = now
			}
		}()
	})
}
