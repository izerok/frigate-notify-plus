package notifier

import (
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
)

// seedAskHistory loads a garage-heavy ledger: 5 sent (one acked, one
// marked useful, one partial with a failed delivery), 4 suppressed
// (3 quiet hours, 1 cooldown coalesced x2), 1 failed.
func seedAskHistory(t *testing.T) {
	t.Helper()
	ClearHistory()
	t.Cleanup(ClearHistory)
	base := time.Date(2026, 12, 11, 22, 0, 0, 0, time.Local)
	add := func(e HistoryEntry) {
		historyMu.Lock()
		historyEntries = append([]HistoryEntry{e}, historyEntries...)
		historyMu.Unlock()
	}
	mk := func(min int, cam, decision, reason, title string) HistoryEntry {
		return HistoryEntry{
			Time: base.Add(time.Duration(min) * time.Minute), Camera: cam,
			Kind: KindAlert, Decision: decision, ReasonCode: reason,
			GenAITitle: title, Labels: []string{"person"},
			Routing: &RoutingExplain{Threat: 0, ThreatKnown: true},
		}
	}
	e := mk(72, "garage", DecisionSent, "", "车辆驶入车库")
	e.Acked = true
	add(e)
	e = mk(107, "garage", DecisionSuppressed, ReasonQuietGlobal, "有人经过车库")
	e.Coalesced = 2 // counts as 3
	add(e)
	e = mk(200, "garage", DecisionSent, "", "有人经过")
	e.Feedback = ActionUseful
	add(e)
	e = mk(300, "garage", DecisionSuppressed, ReasonCooldown, "车辆活动")
	add(e)
	e = mk(478, "garage", DecisionPartial, "", "车库门开启")
	e.Deliveries = []Delivery{
		{Provider: "telegram", Status: DeliverySent},
		{Provider: "webhook", Status: DeliveryFailed, Error: "boom"},
	}
	e.Feedback = ActionFalseAlarm
	add(e)
	e = mk(511, "garage", DecisionFailed, ReasonProviderFailed, "车辆驶出")
	add(e)
	e = mk(520, "front_door", DecisionSent, "", "有人在门口")
	add(e)
}

func askTestConfig(t *testing.T, frigateURL string) {
	t.Helper()
	orig := config.ConfigData
	t.Cleanup(func() { config.ConfigData = orig })
	config.ConfigData = config.Config{
		Frigate: models.Frigate{Server: frigateURL},
	}
}

func TestAskStructuredFacts(t *testing.T) {
	seedAskHistory(t)
	askTestConfig(t, "http://127.0.0.1:1")
	res := AskNotifications(AskRequest{Filters: AskFilters{Camera: "garage"}},
		HistoryQuery{Camera: "garage"})
	if res.Source != AskSourceStructured || res.Answer != "" || res.GenAIError != "" {
		t.Fatalf("structured result = %+v", res)
	}
	if res.EntryCount != 6 || len(res.Entries) != 6 || res.EntriesTruncated {
		t.Fatalf("entries = %d/%d truncated=%v", res.EntryCount, len(res.Entries), res.EntriesTruncated)
	}
	f := res.Facts
	// Total counts the coalesced quiet entry as 3: 6 entries, 8 total.
	if f.Entries != 6 || f.Total != 8 || f.Sent != 2 || f.Partial != 1 ||
		f.Failed != 1 || f.Suppressed != 4 {
		t.Errorf("facts = %+v", f)
	}
	if f.Acked != 1 || f.ChannelFailures != 1 ||
		f.FeedbackUseful != 1 || f.FeedbackFalseAlarm != 1 {
		t.Errorf("ack/feedback/failures = %+v", f)
	}
	if len(f.TopReasons) != 3 || f.TopReasons[0].Reason != ReasonQuietGlobal ||
		f.TopReasons[0].Count != 3 {
		t.Errorf("top reasons = %+v", f.TopReasons)
	}
	if f.ByCamera["garage"] != 8 || f.ByThreat["0"] != 8 {
		t.Errorf("by camera/threat = %v %v", f.ByCamera, f.ByThreat)
	}
	if !res.GenAIAvailable {
		t.Error("GenAI should be available by default")
	}
	// Newest first.
	if res.Entries[0].GenAITitle != "车辆驶出" {
		t.Errorf("newest entry = %q", res.Entries[0].GenAITitle)
	}
}

func TestAskGenAIAnswerGrounded(t *testing.T) {
	seedAskHistory(t)
	var prompt string
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		var req struct {
			Messages []struct{ Role, Content string } `json:"messages"`
		}
		_ = json.Unmarshal(body, &req)
		for _, m := range req.Messages {
			if m.Role == "user" {
				prompt = m.Content
			}
		}
		_, _ = w.Write([]byte(`{"message":{"role":"assistant","content":"昨晚车库共 8 条，发出 3 条，4 条被抑制。"}}`))
	}))
	t.Cleanup(srv.Close)
	askTestConfig(t, srv.URL)

	res := AskNotifications(AskRequest{
		Question: "昨晚车库有几次通知？为什么有几条没发？",
		Filters:  AskFilters{Camera: "garage"},
		UseGenAI: true, Lang: "zh",
	}, HistoryQuery{Camera: "garage"})
	if res.Source != AskSourceGenAI || !strings.Contains(res.Answer, "昨晚车库") {
		t.Fatalf("genai result = %+v", res)
	}
	for _, want := range []string{
		"只依据下面给出的数据回答", "不要编造", "数据不足以回答时明说不知道",
		"共 8 条", "安静时段 3", "车辆驶入车库", "reason=quiet_global",
		"acked", "feedback=false_alarm",
	} {
		if !strings.Contains(prompt, want) {
			t.Errorf("prompt lacks %q:\n%s", want, prompt)
		}
	}
	// Entry lines are chronological: 驶入 before 驶出.
	if strings.Index(prompt, "车辆驶入车库") > strings.Index(prompt, "车辆驶出") {
		t.Errorf("prompt entries not chronological:\n%s", prompt)
	}
}

func TestAskGenAIDegradation(t *testing.T) {
	seedAskHistory(t)
	chatCalls := 0
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		chatCalls++
		w.WriteHeader(http.StatusInternalServerError)
		_, _ = w.Write([]byte(`{"error":"provider down"}`))
	}))
	t.Cleanup(srv.Close)
	askTestConfig(t, srv.URL)
	q := HistoryQuery{Camera: "garage"}
	req := AskRequest{Question: "昨晚车库？", UseGenAI: true}

	// Provider failure: structured facts survive, error is labelled.
	res := AskNotifications(req, q)
	if res.Source != AskSourceStructured || res.Answer != "" ||
		!strings.HasPrefix(res.GenAIError, AskErrChatFailed+":") ||
		res.Facts.Total != 8 || len(res.Entries) != 6 {
		t.Fatalf("chat failure result = %+v", res)
	}
	if chatCalls != 1 {
		t.Fatalf("chat calls = %d, want 1", chatCalls)
	}

	// Ask switch off: no provider call at all.
	config.ConfigData.Alerts.General.AskGenAIEnabled = models.BoolPtr(false)
	res = AskNotifications(req, q)
	if res.GenAIError != AskErrDisabled || res.GenAIAvailable || res.Facts.Total != 8 {
		t.Fatalf("ask-disabled result = %+v", res)
	}
	if chatCalls != 1 {
		t.Fatalf("chat called while ask disabled: %d", chatCalls)
	}

	// Master GenAI off (ask switch back on).
	config.ConfigData.Alerts.General.AskGenAIEnabled = models.BoolPtr(true)
	config.ConfigData.Alerts.General.GenAI.Enabled = models.BoolPtr(false)
	res = AskNotifications(req, q)
	if res.GenAIError != AskErrGenAIDisabled || res.GenAIAvailable {
		t.Fatalf("genai-disabled result = %+v", res)
	}
	if chatCalls != 1 {
		t.Fatalf("chat called while GenAI disabled: %d", chatCalls)
	}

	// Structured mode never touches the provider, switches or not.
	config.ConfigData.Alerts.General.GenAI.Enabled = models.BoolPtr(true)
	res = AskNotifications(AskRequest{}, q)
	if res.GenAIError != "" || chatCalls != 1 {
		t.Fatalf("structured-only result = %+v calls=%d", res, chatCalls)
	}
}

func TestAskTruncation(t *testing.T) {
	ClearHistory()
	t.Cleanup(ClearHistory)
	askTestConfig(t, "http://127.0.0.1:1")
	base := time.Now().Add(-time.Hour)
	historyMu.Lock()
	for i := askMaxEntries + 5; i >= 1; i-- {
		historyEntries = append(historyEntries, HistoryEntry{
			Time: base.Add(time.Duration(i) * time.Second), Camera: "garage",
			Kind: KindAlert, Decision: DecisionSent,
			GenAITitle: fmt.Sprintf("entry-%d", i),
		})
	}
	historyMu.Unlock()

	res := AskNotifications(AskRequest{}, HistoryQuery{})
	if res.EntryCount != askMaxEntries+5 || len(res.Entries) != askMaxEntries ||
		!res.EntriesTruncated || res.Facts.Total != askMaxEntries+5 {
		t.Fatalf("truncation result: count=%d len=%d truncated=%v total=%d",
			res.EntryCount, len(res.Entries), res.EntriesTruncated, res.Facts.Total)
	}
	prompt := buildAskPrompt(AskRequest{Lang: "en"}, res.Facts, QueryHistory(HistoryQuery{}).Entries)
	if !strings.Contains(prompt, "only the newest 200 lines follow") ||
		!strings.Contains(prompt, "cover all 205") {
		t.Errorf("prompt truncation note missing:\n%s", prompt[:600])
	}
	if strings.Contains(prompt, "entry-1\n") || strings.Contains(prompt, "entry-5 ") {
		t.Error("prompt kept the oldest entries instead of the newest")
	}
}

func TestAskPromptEnglishAndEmpty(t *testing.T) {
	facts := askFactsFor(nil)
	prompt := buildAskPrompt(AskRequest{Question: "What happened last night?"}, facts, nil)
	for _, want := range []string{"answer only from the data below", "do not invent",
		"Aggregate facts: 0 notifications", "(no matching entries)"} {
		if !strings.Contains(prompt, want) {
			t.Errorf("en prompt lacks %q:\n%s", want, prompt)
		}
	}
	// Empty question defaults per language.
	zh := buildAskPrompt(AskRequest{Lang: "zh"}, facts, nil)
	if !strings.Contains(zh, "总结这段时间通知的情况") {
		t.Errorf("zh default question missing:\n%s", zh)
	}
}
