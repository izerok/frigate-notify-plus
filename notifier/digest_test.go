package notifier

import (
	"net/http"
	"net/http/httptest"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
)

// seedDigestLedger records a small ledger: 2 sent (one acked, one
// partial with a failed delivery), 3 suppressed (cooldown coalesced
// twice + quiet), plus a summary and a test entry that must not count.
func seedDigestLedger(t *testing.T) {
	t.Helper()
	ClearHistory()
	t.Cleanup(ClearHistory)
	now := time.Now()
	prependHistory(HistoryEntry{
		Time: now, Camera: "front", Kind: KindAlert, Decision: DecisionSent,
		Acked: true, Routing: &RoutingExplain{Threat: 1, ThreatKnown: true},
		Deliveries: []Delivery{{Provider: "telegram", Status: DeliverySent}},
	})
	prependHistory(HistoryEntry{
		Time: now, Camera: "garage", Kind: KindAlert, Decision: DecisionPartial,
		ReasonCode: ReasonProviderFailed, Routing: &RoutingExplain{Threat: 0, ThreatKnown: true},
		Deliveries: []Delivery{
			{Provider: "telegram", Status: DeliverySent},
			{Provider: "webhook", Status: DeliveryFailed, Error: "connection refused"},
		},
	})
	ev := models.Event{Camera: "front"}
	ev.Extra.ReviewID = "rev-cooldown"
	for i := 0; i < 3; i++ {
		RecordSuppressed(ev, ReasonCooldown, nil, nil)
	}
	ev2 := models.Event{Camera: "garage"}
	ev2.Extra.ReviewID = "rev-quiet"
	RecordSuppressed(ev2, ReasonQuietGlobal, nil, nil)
	prependHistory(HistoryEntry{
		Time: now, Camera: "全部相机", Kind: KindSummary, Decision: DecisionSent,
		Detail: "定时总结 今天",
	})
	prependHistory(HistoryEntry{
		Time: now, Camera: "front", Kind: KindTest, Decision: DecisionSent, IsTest: true,
	})
}

func TestDigestFactsCounting(t *testing.T) {
	seedDigestLedger(t)
	now := time.Now()
	facts := digestFactsFor(now.Add(-time.Hour), now.Add(time.Minute))
	if facts.Basis != "ledger" {
		t.Errorf("basis = %q, want ledger", facts.Basis)
	}
	if facts.Total != 6 || facts.Sent != 1 || facts.Partial != 1 || facts.Suppressed != 4 || facts.Failed != 0 {
		t.Errorf("facts = %+v, want total 6 sent 1 partial 1 suppressed 4 (summary/test excluded, coalesced counted)", facts)
	}
	if facts.Acked != 1 || facts.ChannelFailures != 1 {
		t.Errorf("acked=%d channelFailures=%d, want 1/1", facts.Acked, facts.ChannelFailures)
	}
	if len(facts.TopReasons) != 2 || facts.TopReasons[0].Reason != ReasonCooldown || facts.TopReasons[0].Count != 3 {
		t.Errorf("topReasons = %+v, want cooldown 3 first", facts.TopReasons)
	}
	if facts.ByCamera["front"] != 4 || facts.ByCamera["garage"] != 2 {
		t.Errorf("byCamera = %v, want front 4 garage 2", facts.ByCamera)
	}
	if facts.ByThreat["1"] != 1 || facts.ByThreat["0"] != 1 || facts.ByThreat["unknown"] != 4 {
		t.Errorf("byThreat = %v, want 1:1 0:1 unknown:4", facts.ByThreat)
	}
	block := facts.promptBlock()
	for _, want := range []string{"通知账本事实", "共 6 条", "被抑制 4", "冷却 3", "安静时段 1", "已确认 1 条", "渠道失败 1 次", "口径：投递账本条目"} {
		if !strings.Contains(block, want) {
			t.Errorf("promptBlock missing %q:\n%s", want, block)
		}
	}
	para := facts.paragraph()
	for _, want := range []string{"通知情况：共发出 2 条", "1 条部分失败", "4 条被抑制", "冷却 3", "1 条已被确认", "渠道失败 1 次"} {
		if !strings.Contains(para, want) {
			t.Errorf("paragraph missing %q:\n%s", want, para)
		}
	}
	// The console ledger summary carries the same additive fields.
	sum := SummarizeLedger(time.Hour)
	if sum.Acked != 1 || sum.ChannelFailures != 1 || sum.ByCamera["front"] == 0 || sum.ByThreat["1"] != 1 {
		t.Errorf("SummarizeLedger = %+v, want acked/channel_failures/by_camera/by_threat filled", sum)
	}
}

// TestDigestChatPromptIncludesFacts: the chat prompt carries the event
// list and the ledger facts block, the default prompt is the two-section
// one, and the ledger entry is labelled digest_source=chat. With
// include_ledger=false the prompt is the pre-0.4.0 one (no facts).
func TestDigestChatPromptIncludesFacts(t *testing.T) {
	summarizeCalled := false
	var chatPrompt string
	frigate := mockFrigate(t, &summarizeCalled, &chatPrompt, true)
	posts := setupScheduleTest(t, frigate.URL)
	seedDigestLedger(t)
	runScheduleAndCollect(t, posts)
	for _, want := range []string{"通知账本事实", "冷却 3", "通知情况：", "事件列表"} {
		if !strings.Contains(chatPrompt, want) {
			t.Errorf("chat prompt missing %q:\n%s", want, chatPrompt)
		}
	}
	found := false
	for _, e := range History() {
		if e.Kind == KindSummary && e.ReasonArgs["digest_source"] == DigestSourceChat &&
			strings.Contains(e.Detail, "来源 GenAI chat") {
			found = true
		}
	}
	if !found {
		t.Errorf("no summary entry labelled digest_source=chat: %+v", History())
	}

	config.ConfigData.Alerts.General.GenAI.Schedules = []models.GenAISchedule{
		{Enabled: models.BoolPtr(true), Time: "20:00", Window: "today", IncludeLedger: models.BoolPtr(false)},
	}
	chatPrompt = ""
	runScheduleAndCollect(t, posts)
	if strings.Contains(chatPrompt, "通知账本事实") {
		t.Errorf("include_ledger=false prompt still carries facts:\n%s", chatPrompt)
	}
	if !strings.Contains(chatPrompt, "200字以内") {
		t.Errorf("include_ledger=false should use the old default prompt:\n%s", chatPrompt)
	}
}

// TestDigestFallbackStats: chat failure with the default fallback sends
// the statistics digest for the schedule window (with the suppression
// reason line), labelled digest_source=stats — not the bare event list.
func TestDigestFallbackStats(t *testing.T) {
	resetStats(t)
	summarizeCalled := false
	var chatPrompt string
	frigate := mockFrigate(t, &summarizeCalled, &chatPrompt, false)
	posts := setupScheduleTest(t, frigate.URL)
	seedDigestLedger(t)
	p := runScheduleAndCollect(t, posts)
	if p.GenAI == nil || !strings.Contains(p.GenAI.Summary, "通知统计") {
		t.Fatalf("webhook summary = %+v, want the stats digest fallback", p.GenAI)
	}
	if !strings.Contains(p.GenAI.Summary, "抑制/失败主因") || !strings.Contains(p.GenAI.Summary, "冷却") {
		t.Errorf("stats fallback missing suppression reasons:\n%s", p.GenAI.Summary)
	}
	if strings.Contains(p.GenAI.Summary, "有人进入房间") {
		t.Errorf("stats fallback should not be the event list:\n%s", p.GenAI.Summary)
	}
	found := false
	for _, e := range History() {
		if e.Kind == KindSummary && e.ReasonArgs["digest_source"] == DigestSourceStats {
			found = true
		}
	}
	if !found {
		t.Error("no summary entry labelled digest_source=stats")
	}
}

// TestDigestFallbackListAndNone: fallback=list keeps the per-event list
// (plus the ledger paragraph); fallback=none sends nothing and errors.
func TestDigestFallbackListAndNone(t *testing.T) {
	summarizeCalled := false
	var chatPrompt string
	frigate := mockFrigate(t, &summarizeCalled, &chatPrompt, false)
	posts := setupScheduleTest(t, frigate.URL)
	seedDigestLedger(t)

	config.ConfigData.Alerts.General.GenAI.Schedules = []models.GenAISchedule{
		{Enabled: models.BoolPtr(true), Time: "20:00", Window: "today", Fallback: "list"},
	}
	p := runScheduleAndCollect(t, posts)
	if p.GenAI == nil || !strings.Contains(p.GenAI.Summary, "有人进入房间") ||
		!strings.Contains(p.GenAI.Summary, "通知情况：") {
		t.Errorf("list fallback = %+v, want event list + ledger paragraph", p.GenAI)
	}

	config.ConfigData.Alerts.General.GenAI.Schedules = []models.GenAISchedule{
		{Enabled: models.BoolPtr(true), Time: "20:00", Window: "today", Fallback: "none"},
	}
	if err := RunGenAISchedule(config.ConfigData.Alerts.General.GenAI.Schedules[0]); err == nil {
		t.Error("fallback=none with failing chat should return an error and send nothing")
	}
	select {
	case extra := <-posts:
		t.Errorf("fallback=none sent a notification: %+v", extra.GenAI)
	case <-time.After(300 * time.Millisecond):
	}
}

// TestDigestSummarizeFallbackAppendsFacts: a concern window whose chat
// fails uses Frigate summarize and appends the ledger paragraph,
// labelled digest_source=summarize.
func TestDigestSummarizeFallbackAppendsFacts(t *testing.T) {
	frigate := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch {
		case strings.HasPrefix(r.URL.Path, "/api/chat/completion"):
			w.WriteHeader(http.StatusInternalServerError)
			w.Write([]byte(`{"error":"boom"}`))
		case strings.HasPrefix(r.URL.Path, "/api/review/summarize"):
			w.Write([]byte(`{"success":true,"summary":"有人在门口停留。"}`))
		default:
			w.Write([]byte(`[{"camera":"front","start_time":1700000100,"data":{"metadata":{"title":"有人在门口","potential_threat_level":1,"other_concerns":[]}}}]`))
		}
	}))
	t.Cleanup(frigate.Close)
	posts := setupScheduleTest(t, frigate.URL)
	seedDigestLedger(t)
	p := runScheduleAndCollect(t, posts)
	if p.GenAI == nil || !strings.Contains(p.GenAI.Summary, "有人在门口停留") ||
		!strings.Contains(p.GenAI.Summary, "通知情况：") {
		t.Errorf("summarize fallback = %+v, want summarize text + ledger paragraph", p.GenAI)
	}
	found := false
	for _, e := range History() {
		if e.Kind == KindSummary && e.ReasonArgs["digest_source"] == DigestSourceSummarize {
			found = true
		}
	}
	if !found {
		t.Error("no summary entry labelled digest_source=summarize")
	}
}

// TestPreviewGenAIDigestCache: preview runs the chain without sending,
// returns source/window/facts, and repeats within 30s hit the cache
// (one Frigate chat call). A schedule edit busts the cache key.
func TestPreviewGenAIDigestCache(t *testing.T) {
	var chatCalls atomic.Int32
	frigate := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch {
		case strings.HasPrefix(r.URL.Path, "/api/chat/completion"):
			chatCalls.Add(1)
			w.Write([]byte(`{"message":{"role":"assistant","content":"今天一切正常。"},"finish_reason":"stop"}`))
		case strings.HasPrefix(r.URL.Path, "/api/review/summarize"):
			w.Write([]byte(`{"success":true,"summary":"不应走 summarize"}`))
		default:
			w.Write([]byte(benignReviewsJSON))
		}
	}))
	t.Cleanup(frigate.Close)
	posts := setupScheduleTest(t, frigate.URL)
	seedDigestLedger(t)
	config.ConfigData.Alerts.General.GenAI.Schedules = []models.GenAISchedule{
		{Enabled: models.BoolPtr(true), Time: "20:00", Window: "today"},
	}
	// The preview cache is process-global; start clean.
	digestPreviewMu.Lock()
	digestPreviewCache = map[string]digestPreviewEntry{}
	digestPreviewMu.Unlock()

	preview, err := PreviewGenAIDigest(0)
	if err != nil {
		t.Fatalf("PreviewGenAIDigest: %v", err)
	}
	if preview.Source != DigestSourceChat || preview.Cached || preview.Facts == nil || preview.Facts.Total != 6 {
		t.Errorf("preview = %+v facts=%+v, want chat/uncached/facts total 6", preview, preview.Facts)
	}
	again, err := PreviewGenAIDigest(0)
	if err != nil || !again.Cached {
		t.Errorf("second preview = %+v, %v; want cached", again, err)
	}
	if chatCalls.Load() != 1 {
		t.Errorf("chat calls = %d, want 1 (cache)", chatCalls.Load())
	}
	select {
	case extra := <-posts:
		t.Errorf("preview sent a notification: %+v", extra.GenAI)
	case <-time.After(200 * time.Millisecond):
	}
	if _, err := PreviewGenAIDigest(99); err == nil {
		t.Error("preview index 99 should error")
	}
}

// TestStatsByReasonAggregate: the hourly buckets' reason counts are
// aggregated (the pre-0.4.0 gap) and rendered in the stats digest.
func TestStatsByReasonAggregate(t *testing.T) {
	resetStats(t)
	ev := models.Event{Camera: "front"}
	ev.Extra.ReviewID = "rev-stats-cooldown"
	RecordSuppressed(ev, ReasonCooldown, nil, nil)
	RecordSuppressed(ev, ReasonCooldown, nil, nil)
	now := time.Now()
	agg := AggregateStats(now.Add(-time.Hour), now.Add(time.Minute))
	if agg.ByReason[ReasonCooldown] != 2 {
		t.Errorf("agg.ByReason = %v, want cooldown 2", agg.ByReason)
	}
	text := BuildStatsDigest("daily", now)
	if !strings.Contains(text, "抑制/失败主因：冷却 2") {
		t.Errorf("stats digest missing reason line:\n%s", text)
	}
}
