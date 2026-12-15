package notifier

import (
	"fmt"
	"strings"
	"time"
	"unicode/utf8"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
)

// Ask the notifications (v0.4.0 WS-C): a console query over the
// delivery ledger. The structured mode is deterministic and always
// available — the same HistoryQuery filters as the ledger page plus
// aggregate facts. The GenAI mode is an optional, manually triggered
// enhancement: the question, the aggregate facts and at most
// askMaxEntries entry lines go to Frigate's configured GenAI provider
// via frigateChat, with a grounding instruction to answer only from
// that data. Any GenAI failure (disabled, provider error, empty
// answer) degrades to the structured result plus a machine-readable
// genai_error code; the structured facts are never withheld. Nothing
// here runs on a schedule or asks on its own.

// Ask answer sources.
const (
	AskSourceStructured = "structured"
	AskSourceGenAI      = "genai"
)

// GenAI degradation codes (the console translates them; chat_failed
// carries the provider error after the colon).
const (
	AskErrDisabled      = "disabled"       // alerts.general.ask_genai_enabled is off
	AskErrGenAIDisabled = "genai_disabled" // alerts.general.genai.enabled is off
	AskErrChatFailed    = "chat_failed"    // Frigate chat call failed
	AskErrRateLimited   = "rate_limited"   // per-IP GenAI budget spent (set by the API layer)
)

// askMaxEntries caps both the evidence entries returned and the entry
// lines fed to the GenAI prompt. Facts always cover every match; when
// the cap bites, EntriesTruncated says so and the prompt tells the
// model the lines are the newest slice of a larger set.
const askMaxEntries = 200

// AskFilters mirrors the ledger page filters (same field names as
// GET /api/v1/history). From/To are RFC3339 strings, empty = unbounded.
type AskFilters struct {
	Camera   string `json:"camera,omitempty"`
	Result   string `json:"result,omitempty"`
	Channel  string `json:"channel,omitempty"`
	Search   string `json:"q,omitempty"`
	Reason   string `json:"reason,omitempty"`
	Kind     string `json:"kind,omitempty"`
	Decision string `json:"decision,omitempty"`
	From     string `json:"from,omitempty"`
	To       string `json:"to,omitempty"`
}

// AskRequest is one ask-the-notifications query. Lang ("zh"/"en")
// picks the GenAI answer language; empty infers from the question.
type AskRequest struct {
	Question string     `json:"question,omitempty"`
	Filters  AskFilters `json:"filters"`
	UseGenAI bool       `json:"use_genai,omitempty"`
	Lang     string     `json:"lang,omitempty"`
}

// AskFacts is the deterministic aggregate over the matched entries.
// Total counts coalesced repeats individually (like the digest
// facts); Entries is the matched entry count. Acked, feedback and
// channel failures count per entry (each happens once per entry).
type AskFacts struct {
	Total              int            `json:"total"`
	Entries            int            `json:"entries"`
	Sent               int            `json:"sent"`
	Partial            int            `json:"partial"`
	Failed             int            `json:"failed"`
	Suppressed         int            `json:"suppressed"`
	Held               int            `json:"held"`
	Acked              int            `json:"acked"`
	ChannelFailures    int            `json:"channel_failures"`
	FeedbackUseful     int            `json:"feedback_useful"`
	FeedbackFalseAlarm int            `json:"feedback_false_alarm"`
	TopReasons         []ReasonCount  `json:"top_reasons"`
	ByCamera           map[string]int `json:"by_camera"`
	ByThreat           map[string]int `json:"by_threat"`
}

// AskWindow echoes the time bounds the query ran under (nil = open).
type AskWindow struct {
	From *time.Time `json:"from,omitempty"`
	To   *time.Time `json:"to,omitempty"`
}

// AskResult is the POST /api/v1/ask response body. Source says
// whether Answer is GenAI-generated; GenAIError explains a degraded
// GenAI request. GenAIAvailable reports whether the GenAI mode may
// run at all right now (ask switch + GenAI switch), so the console
// can hide the button without a config round trip.
type AskResult struct {
	Facts            AskFacts       `json:"facts"`
	Entries          []HistoryEntry `json:"entries"`
	EntryCount       int            `json:"entry_count"`
	EntriesTruncated bool           `json:"entries_truncated,omitempty"`
	Answer           string         `json:"answer,omitempty"`
	Source           string         `json:"source"`
	GenAIError       string         `json:"genai_error,omitempty"`
	GenAIAvailable   bool           `json:"genai_available"`
	Window           AskWindow      `json:"window"`
}

// AskGenAIAvailable reports whether a GenAI ask may run: the ask
// switch (alerts.general.ask_genai_enabled, default on) and the
// master GenAI switch must both be on.
func AskGenAIAvailable() bool {
	g := config.ConfigData.Alerts.General
	return g.AskGenAIOn() && models.DerefBool(g.GenAI.Enabled, true)
}

// AskNotifications runs one structured query and, when requested and
// allowed, the GenAI answer on top of it. The query must already be
// validated (the API layer maps AskFilters onto HistoryQuery).
func AskNotifications(req AskRequest, q HistoryQuery) AskResult {
	matched := QueryHistory(q).Entries // newest first, all matches
	facts := askFactsFor(matched)
	res := AskResult{
		Facts:          facts,
		EntryCount:     len(matched),
		Source:         AskSourceStructured,
		GenAIAvailable: AskGenAIAvailable(),
	}
	if !q.From.IsZero() {
		from := q.From
		res.Window.From = &from
	}
	if !q.To.IsZero() {
		to := q.To
		res.Window.To = &to
	}
	evidence := matched
	if len(evidence) > askMaxEntries {
		evidence = evidence[:askMaxEntries]
		res.EntriesTruncated = true
	}
	res.Entries = evidence
	if res.Entries == nil {
		res.Entries = []HistoryEntry{}
	}
	if !req.UseGenAI {
		return res
	}
	g := config.ConfigData.Alerts.General
	switch {
	case !g.AskGenAIOn():
		res.GenAIError = AskErrDisabled
		return res
	case !models.DerefBool(g.GenAI.Enabled, true):
		res.GenAIError = AskErrGenAIDisabled
		return res
	}
	answer, err := frigateChat(buildAskPrompt(req, facts, matched))
	if err != nil {
		res.GenAIError = AskErrChatFailed + ": " + err.Error()
		return res
	}
	res.Answer = answer
	res.Source = AskSourceGenAI
	return res
}

// askFactsFor aggregates matched entries (newest first) into facts.
func askFactsFor(matched []HistoryEntry) AskFacts {
	facts := AskFacts{
		Entries:  len(matched),
		ByCamera: map[string]int{},
		ByThreat: map[string]int{},
	}
	reasons := map[string]int{}
	for _, e := range matched {
		n := 1 + e.Coalesced
		facts.Total += n
		decision := DecisionOf(e)
		switch decision {
		case DecisionSent:
			facts.Sent += n
		case DecisionPartial:
			facts.Partial += n
		case DecisionFailed:
			facts.Failed += n
		case DecisionSuppressed:
			facts.Suppressed += n
		case DecisionHeld:
			facts.Held += n
		}
		// Top reasons cover the not-sent side (suppressed + failed),
		// so "why were some not sent" always has its main causes.
		if e.ReasonCode != "" && (decision == DecisionSuppressed || decision == DecisionFailed) {
			reasons[e.ReasonCode] += n
		}
		if e.Camera != "" {
			facts.ByCamera[e.Camera] += n
		}
		if e.Routing != nil && e.Routing.ThreatKnown {
			facts.ByThreat[fmt.Sprintf("%d", e.Routing.Threat)] += n
		} else {
			facts.ByThreat["unknown"] += n
		}
		if e.Acked {
			facts.Acked++
		}
		switch e.Feedback {
		case ActionUseful:
			facts.FeedbackUseful++
		case ActionFalseAlarm:
			facts.FeedbackFalseAlarm++
		}
		for _, d := range e.Deliveries {
			if d.Status == DeliveryFailed {
				facts.ChannelFailures++
			}
		}
	}
	facts.TopReasons = topReasonCounts(reasons, 3)
	if facts.TopReasons == nil {
		facts.TopReasons = []ReasonCount{}
	}
	return facts
}

// askLang resolves the answer language: explicit Lang wins, otherwise
// a question containing CJK reads as Chinese, anything else English.
func askLang(req AskRequest) string {
	if req.Lang == "zh" || req.Lang == "en" {
		return req.Lang
	}
	for _, r := range req.Question {
		if r >= 0x4e00 && r <= 0x9fff {
			return "zh"
		}
	}
	if req.Question == "" {
		return "zh"
	}
	return "en"
}

// buildAskPrompt renders the grounded GenAI prompt: grounding rules,
// the aggregate facts, then entry lines oldest-first (narrative
// order), capped at the newest askMaxEntries with the truncation
// stated. The model is told the facts cover every match even when
// the lines do not.
func buildAskPrompt(req AskRequest, facts AskFacts, matched []HistoryEntry) string {
	lang := askLang(req)
	question := strings.TrimSpace(req.Question)
	lines := matched
	truncated := false
	if len(lines) > askMaxEntries {
		lines = lines[:askMaxEntries]
		truncated = true
	}
	var b strings.Builder
	if lang == "zh" {
		if question == "" {
			question = "总结这段时间通知的情况：发了多少、抑制了多少及原因、有没有失败或需要处理的事。"
		}
		b.WriteString("你是家庭安防通知系统的助手。下面是投递账本的聚合事实和条目记录（每条是一次通知决策：已发送/部分失败/失败/被抑制/等待）。\n")
		b.WriteString("回答规则：只依据下面给出的数据回答，不要编造数据里没有的事件、时间或原因；引用具体时间与相机；数据不足以回答时明说不知道；不要使用工具去查账本以外的数据。用中文简洁回答。\n\n")
		fmt.Fprintf(&b, "问题：%s\n\n", question)
		b.WriteString(askFactsTextZH(facts))
		if truncated {
			fmt.Fprintf(&b, "\n（条目共 %d 条，下面只列最新 %d 条；上面的聚合事实覆盖全部 %d 条。）", len(matched), askMaxEntries, len(matched))
		}
		b.WriteString("\n账本条目（按时间先后）：\n")
	} else {
		if question == "" {
			question = "Summarize the notifications in this period: how many were sent, how many suppressed and why, and whether anything failed or needs attention."
		}
		b.WriteString("You are the assistant for a home-security notification system. Below are aggregate facts and entry lines from the delivery ledger (each entry is one notification decision: sent / partially failed / failed / suppressed / held).\n")
		b.WriteString("Rules: answer only from the data below; do not invent events, times or reasons that are not in it; cite concrete times and cameras; if the data cannot answer the question, say so plainly; do not use tools to look beyond this ledger data. Answer concisely in English.\n\n")
		fmt.Fprintf(&b, "Question: %s\n\n", question)
		b.WriteString(askFactsTextEN(facts))
		if truncated {
			fmt.Fprintf(&b, "\n(There are %d entries in total; only the newest %d lines follow. The aggregate facts above cover all %d.)", len(matched), askMaxEntries, len(matched))
		}
		b.WriteString("\nLedger entries (chronological):\n")
	}
	if len(lines) == 0 {
		if lang == "zh" {
			b.WriteString("（无匹配条目）\n")
		} else {
			b.WriteString("(no matching entries)\n")
		}
	}
	for i := len(lines) - 1; i >= 0; i-- {
		b.WriteString(askEntryLine(lines[i]))
		b.WriteString("\n")
	}
	return b.String()
}

func askFactsTextZH(f AskFacts) string {
	var b strings.Builder
	fmt.Fprintf(&b, "聚合事实：共 %d 条（%d 个账本条目），已发送 %d，部分失败 %d，失败 %d，被抑制 %d",
		f.Total, f.Entries, f.Sent, f.Partial, f.Failed, f.Suppressed)
	if f.Held > 0 {
		fmt.Fprintf(&b, "，等待 GenAI %d", f.Held)
	}
	b.WriteString("。")
	if len(f.TopReasons) > 0 {
		var parts []string
		for _, rc := range f.TopReasons {
			parts = append(parts, fmt.Sprintf("%s %d", reasonLabelZH(rc.Reason), rc.Count))
		}
		fmt.Fprintf(&b, "未发送主因：%s。", strings.Join(parts, "、"))
	}
	if cams := topCounts(f.ByCamera, 5); len(cams) > 0 {
		fmt.Fprintf(&b, "相机排行：%s。", strings.Join(cams, " · "))
	}
	df := DigestFacts{ByThreat: f.ByThreat}
	if threat := df.threatText("zh"); threat != "" {
		fmt.Fprintf(&b, "威胁分布：%s。", threat)
	}
	fmt.Fprintf(&b, "已确认 %d 条；渠道失败 %d 次；反馈有用 %d、误报 %d。",
		f.Acked, f.ChannelFailures, f.FeedbackUseful, f.FeedbackFalseAlarm)
	return b.String()
}

func askFactsTextEN(f AskFacts) string {
	var b strings.Builder
	fmt.Fprintf(&b, "Aggregate facts: %d notifications (%d ledger entries), %d sent, %d partially failed, %d failed, %d suppressed",
		f.Total, f.Entries, f.Sent, f.Partial, f.Failed, f.Suppressed)
	if f.Held > 0 {
		fmt.Fprintf(&b, ", %d held for GenAI", f.Held)
	}
	b.WriteString(".")
	if len(f.TopReasons) > 0 {
		var parts []string
		for _, rc := range f.TopReasons {
			parts = append(parts, fmt.Sprintf("%s %d", reasonLabelLang(rc.Reason, "en"), rc.Count))
		}
		fmt.Fprintf(&b, " Top not-sent reasons: %s.", strings.Join(parts, ", "))
	}
	if cams := topCounts(f.ByCamera, 5); len(cams) > 0 {
		fmt.Fprintf(&b, " Cameras: %s.", strings.Join(cams, " · "))
	}
	var threats []string
	for _, kv := range []struct{ key, label string }{
		{"0", "normal"}, {"1", "suspicious"}, {"2", "critical"}, {"unknown", "unknown"},
	} {
		if n := f.ByThreat[kv.key]; n > 0 {
			threats = append(threats, fmt.Sprintf("%s %d", kv.label, n))
		}
	}
	if len(threats) > 0 {
		fmt.Fprintf(&b, " Threat mix: %s.", strings.Join(threats, ", "))
	}
	fmt.Fprintf(&b, " Acknowledged %d; channel failures %d; feedback useful %d, false alarm %d.",
		f.Acked, f.ChannelFailures, f.FeedbackUseful, f.FeedbackFalseAlarm)
	return b.String()
}

// askEntryLine renders one entry for the prompt: time, camera,
// decision, reason, threat, ack/feedback marks, labels and the
// GenAI title/summary (truncated so one verbose entry cannot crowd
// out the rest).
func askEntryLine(e HistoryEntry) string {
	var b strings.Builder
	fmt.Fprintf(&b, "- %s", e.Time.Format("01-02 15:04"))
	if e.Camera != "" {
		fmt.Fprintf(&b, " [%s]", e.Camera)
	}
	fmt.Fprintf(&b, " %s", DecisionOf(e))
	if e.ReasonCode != "" {
		fmt.Fprintf(&b, " reason=%s", e.ReasonCode)
	}
	if e.Coalesced > 0 {
		fmt.Fprintf(&b, " merged=%d", e.Coalesced+1)
	}
	if e.Routing != nil && e.Routing.ThreatKnown {
		fmt.Fprintf(&b, " threat=%d", e.Routing.Threat)
	}
	if e.Acked {
		b.WriteString(" acked")
	}
	if e.Feedback != "" {
		fmt.Fprintf(&b, " feedback=%s", e.Feedback)
	}
	if len(e.Labels) > 0 {
		fmt.Fprintf(&b, " labels=%s", strings.Join(e.Labels, ","))
	}
	title := strings.TrimSpace(e.GenAITitle)
	summary := strings.TrimSpace(e.GenAISummary)
	if title == "" {
		title = strings.TrimSpace(e.Description)
	}
	if title != "" {
		fmt.Fprintf(&b, " title: %s", truncateRunes(title, 120))
	}
	if summary != "" && summary != title {
		fmt.Fprintf(&b, " summary: %s", truncateRunes(summary, 200))
	}
	return b.String()
}

func truncateRunes(s string, max int) string {
	if utf8.RuneCountInString(s) <= max {
		return s
	}
	return string([]rune(s)[:max]) + "…"
}
