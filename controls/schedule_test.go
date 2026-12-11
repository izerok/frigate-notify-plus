package controls

import (
	"testing"
	"time"
)

// monday is 2026-12-14 (a Monday) at the given local time.
func monday(hour, minute int) time.Time {
	return time.Date(2026, 12, 14, hour, minute, 0, 0, time.Local)
}

func TestNextTransition(t *testing.T) {
	// Weekdays 08:00 OFF, 18:00 ON.
	rules := []ScheduleRule{
		{Days: []int{1, 2, 3, 4, 5}, Time: "08:00", On: false},
		{Days: []int{1, 2, 3, 4, 5}, Time: "18:00", On: true},
	}
	at, on, ok := nextTransition(rules, monday(7, 0))
	if !ok || on || !at.Equal(monday(8, 0)) {
		t.Fatalf("next from Mon 07:00 = %v on=%v ok=%v, want Mon 08:00 OFF", at, on, ok)
	}
	at, on, ok = nextTransition(rules, monday(8, 0))
	if !ok || !on || !at.Equal(monday(18, 0)) {
		t.Fatalf("next from Mon 08:00 = %v on=%v, want Mon 18:00 ON (strictly after)", at, on)
	}
	// Friday evening rolls to Monday morning.
	friday := time.Date(2026, 12, 18, 19, 0, 0, 0, time.Local)
	at, on, ok = nextTransition(rules, friday)
	want := time.Date(2026, 12, 21, 8, 0, 0, 0, time.Local)
	if !ok || on || !at.Equal(want) {
		t.Fatalf("next from Fri 19:00 = %v on=%v, want %v OFF", at, on, want)
	}
}

func TestLatestTransitionTieLaterRuleWins(t *testing.T) {
	rules := []ScheduleRule{
		{Days: []int{1}, Time: "08:00", On: true},
		{Days: []int{1}, Time: "08:00", On: false},
	}
	_, on, ok := latestTransition(rules, monday(9, 0))
	if !ok || on {
		t.Fatalf("tie at 08:00 resolved on=%v, want OFF (later rule wins)", on)
	}
	_, on, ok = nextTransition(rules, monday(7, 0))
	if !ok || on {
		t.Fatalf("next tie resolved on=%v, want OFF (later rule wins)", on)
	}
}

func TestValidateScheduleRules(t *testing.T) {
	bad := [][]ScheduleRule{
		{{Days: nil, Time: "08:00", On: true}},
		{{Days: []int{7}, Time: "08:00", On: true}},
		{{Days: []int{1}, Time: "8:00", On: true}},
		{{Days: []int{1}, Time: "24:00", On: true}},
		{{Days: []int{1}, Time: "08:60", On: true}},
	}
	for i, rules := range bad {
		if _, err := ValidateScheduleRules(rules); err == nil {
			t.Fatalf("bad rule set %d accepted", i)
		}
	}
	many := make([]ScheduleRule, MaxScheduleRules+1)
	for i := range many {
		many[i] = ScheduleRule{Days: []int{1}, Time: "08:00", On: true}
	}
	if _, err := ValidateScheduleRules(many); err == nil {
		t.Fatal("over-limit rule set accepted")
	}
	got, err := ValidateScheduleRules([]ScheduleRule{{Days: []int{5, 1, 1, 3}, Time: "08:00", On: true}})
	if err != nil {
		t.Fatal(err)
	}
	if len(got[0].Days) != 3 || got[0].Days[0] != 1 || got[0].Days[2] != 5 {
		t.Fatalf("days not normalized: %v", got[0].Days)
	}
}

func TestSchedulePersistsAndNextTransitionServed(t *testing.T) {
	freshStore(t)
	rules := []ScheduleRule{{Days: []int{0, 1, 2, 3, 4, 5, 6}, Time: "08:00", On: false}}
	sw, err := SetSwitchSchedule("global", rules)
	if err != nil {
		t.Fatal(err)
	}
	if len(sw.Schedules) != 1 || sw.NextTransition == nil || sw.NextTransition.On {
		t.Fatalf("schedule not served on switch: %+v", sw)
	}
	LoadSwitches() // restart
	sw, _ = GetSwitch("global")
	if len(sw.Schedules) != 1 || sw.Schedules[0].Time != "08:00" {
		t.Fatalf("schedule did not survive reload: %+v", sw.Schedules)
	}
	if _, err := SetSwitchSchedule("nope", rules); err == nil {
		t.Fatal("schedule for unknown switch accepted")
	}
	// Clearing works and drops next_transition.
	sw, err = SetSwitchSchedule("global", nil)
	if err != nil {
		t.Fatal(err)
	}
	if len(sw.Schedules) != 0 || sw.NextTransition != nil {
		t.Fatalf("cleared schedule still served: %+v", sw)
	}
}

func TestApplyScheduleWindow(t *testing.T) {
	freshStore(t)
	if _, err := SetSwitchSchedule("global", []ScheduleRule{
		{Days: []int{1}, Time: "08:00", On: false},
		{Days: []int{1}, Time: "18:00", On: true},
	}); err != nil {
		t.Fatal(err)
	}
	// Window covering 08:00 flips OFF with schedule source.
	flipped := ApplyScheduleWindow(monday(7, 59), monday(8, 1))
	if len(flipped) != 1 || GlobalEnabled() {
		t.Fatalf("window flip = %v enabled=%v, want [global] OFF", flipped, GlobalEnabled())
	}
	sw, _ := GetSwitch("global")
	if sw.LastCommandSource != SourceSchedule {
		t.Fatalf("source = %q, want %q", sw.LastCommandSource, SourceSchedule)
	}
	// Window with no transition flips nothing; a manual flip stands.
	if _, err := SetSwitch("global", true, SourceConsole); err != nil {
		t.Fatal(err)
	}
	if flipped := ApplyScheduleWindow(monday(9, 0), monday(10, 0)); len(flipped) != 0 {
		t.Fatalf("empty window flipped %v", flipped)
	}
	if !GlobalEnabled() {
		t.Fatal("manual flip was fought by the scheduler")
	}
	// A delayed tick covering both transitions lands the latest state.
	flipped = ApplyScheduleWindow(monday(7, 0), monday(19, 0))
	if len(flipped) != 1 || !GlobalEnabled() {
		t.Fatalf("catch-up window = %v enabled=%v, want ON (18:00 latest)", flipped, GlobalEnabled())
	}
}

func TestApplyScheduleCatchUp(t *testing.T) {
	freshStore(t)
	// Daily 08:00 OFF. Pretend the switch last changed yesterday and
	// the process was down across today's 08:00.
	if _, err := SetSwitchSchedule("global", []ScheduleRule{
		{Days: []int{0, 1, 2, 3, 4, 5, 6}, Time: "08:00", On: false},
	}); err != nil {
		t.Fatal(err)
	}
	swMu.Lock()
	row := switches["global"]
	row.UpdatedAt = monday(7, 0).AddDate(0, 0, -1)
	switches["global"] = row
	swMu.Unlock()
	flipped := ApplyScheduleCatchUp(monday(9, 0))
	if len(flipped) != 1 || GlobalEnabled() {
		t.Fatalf("catch-up = %v enabled=%v, want [global] OFF", flipped, GlobalEnabled())
	}
	// Manual flip after the transition, then restart: catch-up must
	// not undo it (transition is older than the manual change).
	if _, err := SetSwitch("global", true, SourceConsole); err != nil {
		t.Fatal(err)
	}
	swMu.Lock()
	row = switches["global"]
	row.UpdatedAt = monday(8, 30)
	switches["global"] = row
	swMu.Unlock()
	if flipped := ApplyScheduleCatchUp(monday(9, 0)); len(flipped) != 0 {
		t.Fatalf("catch-up undid a manual flip: %v", flipped)
	}
	if !GlobalEnabled() {
		t.Fatal("manual ON was undone by catch-up")
	}
}
