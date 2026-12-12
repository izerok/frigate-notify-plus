package notifier

import (
	"fmt"
	"sort"
	"strings"
	"time"

	"github.com/izerok/frigate-notify-plus/models"
)

// GenAI digest 2.0 (v0.4.0 WS-A): the scheduled digest merges a
// deterministic delivery-ledger facts block into the narrative, falls
// back chat -> summarize -> stats -> event list, and labels which rung
// produced the text (digest_source in the ledger entry's reason_args
// and detail, plus the preview API response) so a fallback never
// masquerades as GenAI output.

// Digest sources, in fallback order.
const (
	DigestSourceChat      = "chat"
	DigestSourceSummarize = "summarize"
	DigestSourceStats     = "stats"
	DigestSourceList      = "list"
)

// digestSourceLabel is the Chinese source name recorded in the ledger
// detail (the console renders reason_args.digest_source itself).
func digestSourceLabel(source string) string {
	switch source {
	case DigestSourceChat:
		return "GenAI chat"
	case DigestSourceSummarize:
		return "GenAI summarize"
	case DigestSourceStats:
		return "统计摘要"
	case DigestSourceList:
		return "事件列表"
	default:
		return source
	}
}

// DigestFacts is the deterministic ledger summary for one digest
// window. Basis names the counting source: "ledger" counts retained
// ledger entries (exact, coalesced repeats included); "stats" counts
// the hourly stats buckets, used when the window reaches past what the
// retained ledger still covers (ack / threat / channel-failure detail
// then comes from the retained entries only and may undercount).
type DigestFacts struct {
	From            time.Time      `json:"from"`
	To              time.Time      `json:"to"`
	Basis           string         `json:"basis"`
	Total           int            `json:"total"`
	Sent            int            `json:"sent"`
	Partial         int            `json:"partial"`
	Failed          int            `json:"failed"`
	Suppressed      int            `json:"suppressed"`
	Held            int            `json:"held"`
	Acked           int            `json:"acked"`
	ChannelFailures int            `json:"channel_failures"`
	TopReasons      []ReasonCount  `json:"top_reasons"`
	ByCamera        map[string]int `json:"by_camera"`
	ByThreat        map[string]int `json:"by_threat"`
}

// digestFactsFor aggregates the window's ledger facts. Summary, test
// and action entries are excluded so a digest never counts itself (or
// console test sends) as notification activity.
func digestFactsFor(from, to time.Time) DigestFacts {
	keep := func(e HistoryEntry) bool {
		switch KindOf(e) {
		case KindSummary, KindTest, KindAction:
			return false
		}
		return !e.IsTest
	}
	sum := summarizeLedgerRangeFiltered(from, to, keep)
	facts := DigestFacts{
		From: from, To: to, Basis: "ledger",
		Total:           sum.Total,
		Sent:            sum.ByDecision[DecisionSent],
		Partial:         sum.ByDecision[DecisionPartial],
		Failed:          sum.ByDecision[DecisionFailed],
		Suppressed:      sum.ByDecision[DecisionSuppressed],
		Held:            sum.ByDecision[DecisionHeld],
		Acked:           sum.Acked,
		ChannelFailures: sum.ChannelFailures,
		ByCamera:        sum.ByCamera,
		ByThreat:        sum.ByThreat,
	}
	delete(facts.ByCamera, "全部相机")
	facts.TopReasons = topSuppressionReasons(from, to, keep, 3)

	if !ledgerCoversWindow(from) {
		// The retained ledger no longer reaches back to the window
		// start (retention trimmed it): headline counts come from the
		// hourly stats buckets, which keep 90 days. The buckets count
		// summary entries too and know no ack/threat detail, so those
		// fields stay ledger-based; Basis says so in the text.
		agg := AggregateStats(from, to)
		if agg.Total > facts.Total {
			facts.Basis = "stats"
			facts.Total = agg.Total
			facts.Sent = agg.ByResult[ResultSent]
			facts.Partial = agg.ByResult[ResultPartial]
			facts.Failed = agg.ByResult[ResultFailed]
			facts.Suppressed = agg.ByResult[ResultMuted] + agg.ByResult[ResultFiltered]
			facts.Held = 0
			if len(agg.ByCamera) > 0 {
				facts.ByCamera = agg.ByCamera
				delete(facts.ByCamera, "全部相机")
			}
			if reasons := topReasonCounts(agg.ByReason, 3); len(reasons) > 0 {
				facts.TopReasons = reasons
			}
		}
	}
	if facts.TopReasons == nil {
		facts.TopReasons = []ReasonCount{}
	}
	if facts.ByCamera == nil {
		facts.ByCamera = map[string]int{}
	}
	if facts.ByThreat == nil {
		facts.ByThreat = map[string]int{}
	}
	return facts
}

// ledgerCoversWindow reports whether the retained ledger can still
// speak for the whole window: either nothing was ever trimmed (fewer
// entries than the retention cap) or the oldest retained entry
// predates the window start.
func ledgerCoversWindow(from time.Time) bool {
	historyMu.Lock()
	defer historyMu.Unlock()
	if len(historyEntries) < historyRetention {
		return true
	}
	if len(historyEntries) == 0 {
		return true
	}
	oldest := historyEntries[len(historyEntries)-1]
	return !oldest.Time.After(from)
}

// topSuppressionReasons ranks suppression reason codes in the window
// (coalesced repeats count individually), most frequent first.
func topSuppressionReasons(from, to time.Time, keep func(HistoryEntry) bool, n int) []ReasonCount {
	counts := map[string]int{}
	for _, e := range History() {
		if e.Time.Before(from) || e.Time.After(to) || !keep(e) {
			continue
		}
		if DecisionOf(e) != DecisionSuppressed || e.ReasonCode == "" {
			continue
		}
		counts[e.ReasonCode] += 1 + e.Coalesced
	}
	return topReasonCounts(counts, n)
}

func topReasonCounts(counts map[string]int, n int) []ReasonCount {
	var out []ReasonCount
	for reason, count := range counts {
		out = append(out, ReasonCount{Reason: reason, Count: count})
	}
	sort.Slice(out, func(i, j int) bool {
		if out[i].Count != out[j].Count {
			return out[i].Count > out[j].Count
		}
		return out[i].Reason < out[j].Reason
	})
	if len(out) > n {
		out = out[:n]
	}
	return out
}

// reasonLabelZH is the short Chinese name for a ledger reason code,
// used in digest/stats text (the console has its own i18n table).
// Unknown codes render as themselves rather than disappearing.
func reasonLabelZH(code string) string {
	switch code {
	case ReasonCooldown:
		return "冷却"
	case ReasonQuietGlobal:
		return "安静时段"
	case ReasonMutedGlobal:
		return "全部静默"
	case ReasonMutedCamera:
		return "相机静默"
	case ReasonZoneBlocked, ReasonZoneUnzoned:
		return "区域过滤"
	case ReasonLabelBlocked, ReasonLabelNotAllowed:
		return "标签过滤"
	case ReasonSublabelBlocked:
		return "子标签过滤"
	case ReasonCameraExcluded:
		return "相机排除"
	case ReasonMinScore:
		return "分数不足"
	case ReasonHourlyCap:
		return "每小时上限"
	case ReasonGlobalSwitchOff, ReasonCameraSwitchOff, ReasonChannelSwitchOff,
		ReasonInstantSwitchOff, ReasonScheduledSwitchOff:
		return "开关关闭"
	case ReasonNoEligibleProvider:
		return "无可用渠道"
	case ReasonRoutingNoTarget:
		return "路由无目标"
	case ReasonProviderFilter:
		return "渠道过滤"
	case ReasonProviderFailed:
		return "渠道失败"
	case ReasonThreatBelow:
		return "威胁过低"
	case ReasonThreatAbove:
		return "威胁过高"
	case ReasonNotifyOnce, ReasonAlreadyNotifiedZone:
		return "已通知过"
	case ReasonDetectionOnly:
		return "仅检测"
	case ReasonAudioOnly:
		return "仅音频"
	case ReasonNoMedia, ReasonNosnap:
		return "无媒体"
	case ReasonAckedSuppressed:
		return "已确认抑制"
	default:
		return code
	}
}

// topReasonLabels renders "冷却 17 · 安静时段 9" for a reason-count map.
func topReasonLabels(counts map[string]int, n int) []string {
	var out []string
	for _, rc := range topReasonCounts(counts, n) {
		out = append(out, fmt.Sprintf("%s %d", reasonLabelZH(rc.Reason), rc.Count))
	}
	return out
}

func (f DigestFacts) reasonText() string {
	var parts []string
	for _, rc := range f.TopReasons {
		parts = append(parts, fmt.Sprintf("%s %d", reasonLabelZH(rc.Reason), rc.Count))
	}
	return strings.Join(parts, "、")
}

// promptBlock renders the facts for the GenAI chat prompt: every number
// the narrative may cite, with the counting basis named so the model
// (and a reader of the prompt) knows what the counts cover.
func (f DigestFacts) promptBlock() string {
	basis := "投递账本条目"
	if f.Basis == "stats" {
		basis = "小时统计桶（账本保留期不足以覆盖整个窗口，确认/威胁/渠道失败数仅来自保留条目）"
	}
	var b strings.Builder
	fmt.Fprintf(&b, "通知账本事实（窗口 %s – %s，口径：%s）：共 %d 条，已发送 %d，部分失败 %d，失败 %d，被抑制 %d",
		f.From.Format("01-02 15:04"), f.To.Format("01-02 15:04"), basis,
		f.Total, f.Sent, f.Partial, f.Failed, f.Suppressed)
	if f.Held > 0 {
		fmt.Fprintf(&b, "，等待 GenAI %d", f.Held)
	}
	b.WriteString("。")
	if reasons := f.reasonText(); reasons != "" {
		fmt.Fprintf(&b, "抑制主因：%s。", reasons)
	}
	if cams := topCounts(f.ByCamera, 5); len(cams) > 0 {
		fmt.Fprintf(&b, "相机排行：%s。", strings.Join(cams, " · "))
	}
	if threat := f.threatText(); threat != "" {
		fmt.Fprintf(&b, "威胁分布：%s。", threat)
	}
	fmt.Fprintf(&b, "已确认 %d 条；渠道失败 %d 次。", f.Acked, f.ChannelFailures)
	return b.String()
}

func (f DigestFacts) threatText() string {
	var parts []string
	for _, kv := range []struct{ key, label string }{
		{"0", "正常"}, {"1", "可疑"}, {"2", "严重"}, {"unknown", "未知"},
	} {
		if n := f.ByThreat[kv.key]; n > 0 {
			parts = append(parts, fmt.Sprintf("%s %d", kv.label, n))
		}
	}
	return strings.Join(parts, "、")
}

// paragraph renders the deterministic notification paragraph appended
// to non-chat digest text (summarize / list / quiet), so the ledger
// narrative is present even when no LLM wrote it. Empty when the
// window saw no notification activity at all.
func (f DigestFacts) paragraph() string {
	if f.Total == 0 {
		return ""
	}
	var b strings.Builder
	fmt.Fprintf(&b, "通知情况：共发出 %d 条", f.Sent+f.Partial)
	if f.Partial > 0 {
		fmt.Fprintf(&b, "（其中 %d 条部分失败）", f.Partial)
	}
	if f.Failed > 0 {
		fmt.Fprintf(&b, "，%d 条发送失败", f.Failed)
	}
	fmt.Fprintf(&b, "，另有 %d 条被抑制", f.Suppressed)
	if reasons := f.reasonText(); reasons != "" {
		fmt.Fprintf(&b, "（%s）", reasons)
	}
	fmt.Fprintf(&b, "，%d 条已被确认", f.Acked)
	if f.ChannelFailures > 0 {
		fmt.Fprintf(&b, "；渠道失败 %d 次", f.ChannelFailures)
	}
	b.WriteString("。")
	if f.Basis == "stats" {
		b.WriteString("（计数来自小时统计桶，账本保留期不足以覆盖整个窗口。）")
	}
	return b.String()
}

// supplement renders the facts the stats-digest text does not already
// carry (acks, threat mix, channel failures), for the stats rung.
func (f DigestFacts) supplement() string {
	var parts []string
	if f.Acked > 0 {
		parts = append(parts, fmt.Sprintf("已确认 %d 条", f.Acked))
	}
	if threat := f.threatText(); threat != "" {
		parts = append(parts, "威胁分布："+threat)
	}
	if f.ChannelFailures > 0 {
		parts = append(parts, fmt.Sprintf("渠道失败 %d 次", f.ChannelFailures))
	}
	if len(parts) == 0 {
		return ""
	}
	return "账本补充：" + strings.Join(parts, "；") + "。"
}

// includeLedger reports the schedule's effective include_ledger
// (pointer, default true — old configs without the key get the
// ledger narrative, which the changelog calls out).
func includeLedger(s models.GenAISchedule) bool {
	return models.DerefBool(s.IncludeLedger, true)
}

// digestFallbackMode reports the effective fallback rung ("" = stats).
func digestFallbackMode(s models.GenAISchedule) string {
	switch s.Fallback {
	case "list", "none":
		return s.Fallback
	default:
		return "stats"
	}
}
