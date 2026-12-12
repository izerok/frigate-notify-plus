package notifier

import (
	"fmt"
	"testing"
	"time"

	"github.com/izerok/frigate-notify-plus/models"
)

func seedHistory(t *testing.T) {
	t.Helper()
	ClearHistory()
	t.Cleanup(ClearHistory)
	base := time.Now().Add(-2 * time.Hour)
	mk := func(i int, cam string, providers []string, title string) {
		e := HistoryEntry{
			Time: base.Add(time.Duration(i) * time.Minute), Camera: cam,
			Providers: providers, GenAITitle: title, OK: len(providers) > 0,
			Detail: "detail", EventID: fmt.Sprintf("evt-%d", i),
		}
		if len(providers) > 0 {
			e.Result = ResultSent
		} else {
			e.Result = ResultFailed
		}
		historyMu.Lock()
		historyEntries = append([]HistoryEntry{e}, historyEntries...)
		historyMu.Unlock()
	}
	mk(0, "front", []string{"telegram"}, "Person at door")
	mk(1, "garage", []string{"webhook"}, "Car arrived")
	mk(2, "front", nil, "Person again") // failed
	RecordMutedDrop(models.Event{Camera: "front", Label: "person"}, time.Now().Add(time.Hour))
	RecordSwitchOffDrop(models.Event{Camera: "garage", Label: "car"}, "相机通知已关闭")
}

func TestQueryHistoryFilters(t *testing.T) {
	seedHistory(t)
	if p := QueryHistory(HistoryQuery{}); p.Total != 5 || len(p.Entries) != 5 {
		t.Fatalf("all: total=%d len=%d, want 5/5", p.Total, len(p.Entries))
	}
	if p := QueryHistory(HistoryQuery{Camera: "front"}); p.Total != 3 {
		t.Errorf("camera=front total=%d, want 3", p.Total)
	}
	if p := QueryHistory(HistoryQuery{Result: ResultSent}); p.Total != 2 {
		t.Errorf("result=sent total=%d, want 2", p.Total)
	}
	if p := QueryHistory(HistoryQuery{Result: ResultFailed}); p.Total != 1 {
		t.Errorf("result=failed total=%d, want 1", p.Total)
	}
	if p := QueryHistory(HistoryQuery{Result: ResultMuted}); p.Total != 1 {
		t.Errorf("result=muted total=%d, want 1", p.Total)
	}
	if p := QueryHistory(HistoryQuery{Result: ResultFiltered}); p.Total != 1 {
		t.Errorf("result=filtered total=%d, want 1", p.Total)
	}
	if p := QueryHistory(HistoryQuery{Channel: "telegram"}); p.Total != 1 {
		t.Errorf("channel=telegram total=%d, want 1", p.Total)
	}
	if p := QueryHistory(HistoryQuery{Search: "PERSON"}); p.Total != 3 {
		t.Errorf("q=PERSON total=%d, want 3", p.Total)
	}
	// Pagination: newest first, offset+limit.
	p := QueryHistory(HistoryQuery{Limit: 2, Offset: 1})
	if p.Total != 5 || len(p.Entries) != 2 {
		t.Fatalf("page: total=%d len=%d, want 5/2", p.Total, len(p.Entries))
	}
	all := QueryHistory(HistoryQuery{})
	if p.Entries[0].EventID != all.Entries[1].EventID {
		t.Errorf("offset page starts at %q, want %q", p.Entries[0].EventID, all.Entries[1].EventID)
	}
	// Facets.
	if len(all.Cameras) != 2 || len(all.Providers) != 2 {
		t.Errorf("facets cameras=%v providers=%v", all.Cameras, all.Providers)
	}
	// Date range: only the two drop entries are ~now.
	from := time.Now().Add(-time.Hour)
	if p := QueryHistory(HistoryQuery{From: from}); p.Total != 2 {
		t.Errorf("from=-1h total=%d, want 2", p.Total)
	}
	to := time.Now().Add(-90 * time.Minute)
	if p := QueryHistory(HistoryQuery{To: to}); p.Total != 3 {
		t.Errorf("to=-90m total=%d, want 3", p.Total)
	}
}

func TestResultOfLegacyEntries(t *testing.T) {
	cases := []struct {
		entry HistoryEntry
		want  string
	}{
		{HistoryEntry{OK: true}, ResultSent},
		{HistoryEntry{Detail: "已静默至 07:00"}, ResultMuted},
		{HistoryEntry{Detail: "全局通知已关闭"}, ResultFiltered},
		{HistoryEntry{Detail: "已达每小时上限"}, ResultFiltered},
		{HistoryEntry{Detail: "telegram, webhook · GenAI update"}, ResultFailed},
		{HistoryEntry{OK: false, Result: ResultMuted, Detail: "x"}, ResultMuted},
	}
	for _, c := range cases {
		if got := ResultOf(c.entry); got != c.want {
			t.Errorf("ResultOf(%+v) = %q, want %q", c.entry, got, c.want)
		}
	}
}

func TestHistoryRetentionTrim(t *testing.T) {
	ClearHistory()
	defer ClearHistory()
	defer SetHistoryRetention(DefaultHistoryRetention)
	SetHistoryRetention(5000)
	for i := 0; i < 150; i++ {
		RecordHistory(models.Event{Camera: "cam", ID: fmt.Sprintf("evt-%d", i)}, []string{"webhook"}, false, false)
	}
	if n := len(History()); n != 150 {
		t.Fatalf("retention 5000: len=%d, want 150", n)
	}
	SetHistoryRetention(100)
	if n := len(History()); n != 100 {
		t.Fatalf("after trim to 100: len=%d, want 100", n)
	}
	if got := History()[0].EventID; got != "evt-149" {
		t.Errorf("newest after trim = %q, want evt-149", got)
	}
	// Clamping.
	SetHistoryRetention(10)
	if HistoryRetention() != MinHistoryRetention {
		t.Errorf("clamp low: %d, want %d", HistoryRetention(), MinHistoryRetention)
	}
	SetHistoryRetention(99999)
	if HistoryRetention() != MaxHistoryRetention {
		t.Errorf("clamp high: %d, want %d", HistoryRetention(), MaxHistoryRetention)
	}
}
