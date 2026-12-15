package notifier

import (
	"fmt"
	"sort"
	"strings"
	"sync"
	"time"

	"github.com/rs/zerolog/log"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
)

// scheduleWindow returns the [start, end] the schedule's summary covers.
// "today" starts at local midnight; "last_Nh" starts N hours back. Invalid
// values (rejected by config validation on PUT) fall back to today.
func scheduleWindow(s models.GenAISchedule, now time.Time) (time.Time, time.Time) {
	if isToday, hours, err := config.ParseScheduleWindow(s.Window); err == nil && !isToday {
		return now.Add(-time.Duration(hours) * time.Hour), now
	}
	y, m, d := now.Date()
	return time.Date(y, m, d, 0, 0, 0, 0, now.Location()), now
}

// scheduleDue reports whether schedule s should fire at now, given the date
// (YYYY-MM-DD) it last fired on. A disabled schedule never fires; otherwise
// it fires when the clock matches its HH:MM and it has not fired today yet.
// The last-fired date is the only state, kept in memory: a restart may let a
// schedule fire once more the same day.
func scheduleDue(s models.GenAISchedule, now time.Time, lastFired string) bool {
	if !models.DerefBool(s.Enabled, true) {
		return false
	}
	hour, minute, err := config.ParseScheduleTime(s.Time)
	if err != nil {
		return false
	}
	if now.Hour() != hour || now.Minute() != minute {
		return false
	}
	return lastFired != now.Format("2006-01-02")
}

// scheduleWindowLabel is the short human-readable window name recorded in
// history and shown in the UI, e.g. "今天" or "过去 11 小时".
func scheduleWindowLabel(s models.GenAISchedule) string {
	return scheduleWindowLabelLang(s, "zh")
}

func scheduleWindowLabelLang(s models.GenAISchedule, lang string) string {
	if isToday, hours, err := config.ParseScheduleWindow(s.Window); err == nil {
		if isToday {
			return pick(lang, "今天", "today")
		}
		return fmt.Sprintf(pick(lang, "过去 %d 小时", "last %d hours"), hours)
	}
	return s.Window
}

// scheduleWindowArgs is the structured window for ledger detail args:
// window=today, or window=last_hours with hours=N.
func scheduleWindowArgs(s models.GenAISchedule) map[string]string {
	if isToday, hours, err := config.ParseScheduleWindow(s.Window); err == nil {
		if isToday {
			return map[string]string{"window": "today"}
		}
		return map[string]string{"window": "last_hours", "hours": fmt.Sprintf("%d", hours)}
	}
	return map[string]string{"window": s.Window}
}

// RunGenAISchedule executes one scheduled summary now and sends the text to
// the schedule's targets (all enabled channels when targets is empty).
// Unlike the idle activity summary, a scheduled digest reports even a quiet
// period — a window with nothing suspicious still gets a "what happened"
// digest. Returns an error when GenAI is off, every fallback rung fails
// (or fallback=none and GenAI failed), or the summary is empty. The
// ledger entry records which rung produced the text (digest_source).
func RunGenAISchedule(s models.GenAISchedule) error {
	if !models.DerefBool(config.ConfigData.Alerts.General.GenAI.Enabled, true) {
		return fmt.Errorf("GenAI is not enabled")
	}
	now := time.Now()
	start, end := scheduleWindow(s, now)
	summary, source, _, err := generateDigestLang(s, start, end, notifyLang())
	if err != nil {
		return err
	}
	if summary == "" {
		return fmt.Errorf("Frigate returned an empty summary")
	}
	label := "定时总结 " + scheduleWindowLabel(s)
	dispatchSummaryCoded(summaryEvent(summary, start), s.Targets, label,
		map[string]string{"digest_source": source},
		"summary_scheduled", scheduleWindowArgs(s), "activity_title", nil)
	return nil
}

// DigestPreview is one generated-but-not-sent digest for the console.
type DigestPreview struct {
	Text   string       `json:"text"`
	Source string       `json:"source"`
	Window string       `json:"window"`
	From   time.Time    `json:"from"`
	To     time.Time    `json:"to"`
	Facts  *DigestFacts `json:"facts,omitempty"`
	Cached bool         `json:"cached"`
}

// PreviewGenAIDigest runs the real generation chain for the schedule at
// index without sending anything. It really calls Frigate's GenAI (the
// console says so); repeats for the same schedule within
// digestPreviewCacheTTL return the cached result so double-clicks do
// not burn provider calls. The cache key includes the schedule fields,
// so a config edit never serves a stale preview.
func PreviewGenAIDigest(index int) (DigestPreview, error) {
	return PreviewGenAIDigestLang(index, notifyLang())
}

// PreviewGenAIDigestLang previews in the console UI language: the
// deterministic rungs (stats/list/quiet line) and the default GenAI
// prompt follow lang, so an English console never previews Chinese
// text. A custom schedule prompt is user text and stays as written.
func PreviewGenAIDigestLang(index int, lang string) (DigestPreview, error) {
	lang = normLang(lang)
	schedules := config.ConfigData.Alerts.General.GenAI.Schedules
	if index < 0 || index >= len(schedules) {
		return DigestPreview{}, fmt.Errorf("no GenAI schedule at index %d", index)
	}
	if !models.DerefBool(config.ConfigData.Alerts.General.GenAI.Enabled, true) {
		return DigestPreview{}, fmt.Errorf("GenAI is not enabled")
	}
	s := schedules[index]
	key := digestPreviewKey(index, s) + "|" + lang
	digestPreviewMu.Lock()
	if hit, ok := digestPreviewCache[key]; ok && time.Since(hit.at) < digestPreviewCacheTTL {
		preview := hit.preview
		preview.Cached = true
		digestPreviewMu.Unlock()
		return preview, nil
	}
	digestPreviewMu.Unlock()

	now := time.Now()
	start, end := scheduleWindow(s, now)
	text, source, facts, err := generateDigestLang(s, start, end, lang)
	if err != nil {
		return DigestPreview{}, err
	}
	preview := DigestPreview{
		Text: text, Source: source, Window: scheduleWindowLabelLang(s, lang),
		From: start, To: end, Facts: facts,
	}
	digestPreviewMu.Lock()
	digestPreviewCache[key] = digestPreviewEntry{preview: preview, at: time.Now()}
	digestPreviewMu.Unlock()
	return preview, nil
}

const digestPreviewCacheTTL = 30 * time.Second

type digestPreviewEntry struct {
	preview DigestPreview
	at      time.Time
}

var (
	digestPreviewMu    sync.Mutex
	digestPreviewCache = map[string]digestPreviewEntry{}
)

func digestPreviewKey(index int, s models.GenAISchedule) string {
	return fmt.Sprintf("%d|%s|%s|%s|%v|%s|%v", index, s.Time, s.Window, s.Prompt,
		includeLedger(s), digestFallbackMode(s),
		models.DerefBool(s.IncludeTranscription, false))
}

// generateDigest produces the digest text for the window and names the
// rung that produced it. Chain: Frigate GenAI chat (event list + ledger
// facts block as context) -> Frigate summarize (concern windows, or
// when the review list itself is unavailable) -> statistics digest for
// the same window -> per-event list. The schedule's fallback setting
// picks the last resort: "stats" (default, then list when no counters
// exist), "list", or "none" (GenAI failure sends nothing). A window
// with no reviews at all gets a quiet-period line. Non-chat text gets
// the deterministic ledger paragraph appended when include_ledger is
// on, so the notification narrative survives every rung.
func generateDigest(s models.GenAISchedule, start, end time.Time) (string, string, *DigestFacts, error) {
	return generateDigestLang(s, start, end, notifyLang())
}

func generateDigestLang(s models.GenAISchedule, start, end time.Time, lang string) (string, string, *DigestFacts, error) {
	var facts *DigestFacts
	if includeLedger(s) {
		f := digestFactsFor(start, end)
		facts = &f
	}
	appendFacts := func(text string) string {
		if facts == nil {
			return text
		}
		if p := facts.paragraphLang(lang); p != "" {
			return text + "\n\n" + p
		}
		return text
	}

	reviews, err := windowReviews(start, end)
	if err != nil {
		// Without the review list we cannot tell concerns from routine
		// activity, so try Frigate's summarize endpoint directly, then
		// the configured last resort.
		log.Warn().Err(err).Msg("Digest review list unavailable, trying summarize")
		if summary, serr := requestFrigateSummary(start, end); serr == nil && summary != "" {
			return appendFacts(summary), DigestSourceSummarize, facts, nil
		} else if serr != nil {
			log.Warn().Err(serr).Msg("Frigate summarize failed, falling back")
		}
		return digestLastResortLang(s, start, end, nil, 0, facts, lang)
	}
	if len(reviews) == 0 {
		return appendFacts(scheduleWindowLabelLang(s, lang) + pick(lang, "没有检测到活动", ": no activity detected")), DigestSourceList, facts, nil
	}
	lines := digestLines(reviews)
	if len(lines) > 0 {
		prompt := s.Prompt
		if prompt == "" {
			if facts != nil {
				prompt = pick(lang, defaultDigestPromptLedger, defaultDigestPromptLedgerEN)
			} else {
				prompt = pick(lang, defaultDigestPrompt, defaultDigestPromptEN)
			}
		}
		prompt += pick(lang, "\n\n事件列表（时间 相机: 描述）：\n", "\n\nEvent list (time camera: description):\n") + digestRender(lines, digestPromptMaxLines)
		if facts != nil {
			prompt += "\n\n" + facts.promptBlockLang(lang)
		}
		if models.DerefBool(s.IncludeTranscription, false) {
			if block := transcriptionPromptBlock(start, end); block != "" {
				prompt += "\n\n" + block
			}
		}
		if summary, err := frigateChat(prompt); err != nil {
			log.Warn().Err(err).Msg("Frigate chat summary failed, falling back")
		} else if summary != "" {
			return summary, DigestSourceChat, facts, nil
		}
	}
	if reviewsHaveConcerns(reviews) {
		if summary, err := requestFrigateSummary(start, end); err == nil && summary != "" {
			return appendFacts(summary), DigestSourceSummarize, facts, nil
		} else if err != nil {
			log.Warn().Err(err).Msg("Frigate summarize failed, falling back")
		}
	}
	return digestLastResortLang(s, start, end, lines, len(reviews), facts, lang)
}

// digestLastResort is the bottom of the fallback chain, per the
// schedule's fallback setting. lines/reviewCount may be empty when the
// review list itself was unavailable.
func digestLastResortLang(s models.GenAISchedule, start, end time.Time, lines []digestLine, reviewCount int, facts *DigestFacts, lang string) (string, string, *DigestFacts, error) {
	mode := digestFallbackMode(s)
	if mode == "none" {
		return "", "", facts, fmt.Errorf("GenAI digest failed and fallback is none; nothing sent")
	}
	if mode == "stats" {
		if agg := AggregateStats(start, end); agg.Total > 0 {
			text := buildStatsDigestWindowLang(start, end, scheduleWindowLabelLang(s, lang), lang)
			if facts != nil {
				if sup := facts.supplementLang(lang); sup != "" {
					text += "\n" + sup
				}
			}
			return text, DigestSourceStats, facts, nil
		}
		// No counters for the window yet: the event list is the only
		// readable text left.
	}
	if len(lines) > 0 {
		text := digestRender(lines, digestMaxLines)
		if facts != nil {
			if p := facts.paragraphLang(lang); p != "" {
				text += "\n\n" + p
			}
		}
		return text, DigestSourceList, facts, nil
	}
	if reviewCount > 0 {
		text := fmt.Sprintf(pick(lang, "%s检测到 %d 条活动（无 GenAI 描述）", "%s: %d activities detected (no GenAI descriptions)"), scheduleWindowLabelLang(s, lang), reviewCount)
		if facts != nil {
			if p := facts.paragraphLang(lang); p != "" {
				text += "\n\n" + p
			}
		}
		return text, DigestSourceList, facts, nil
	}
	return "", "", facts, fmt.Errorf("GenAI digest failed and no fallback text is available")
}

// defaultDigestPrompt is used when a schedule has no custom prompt.
const defaultDigestPrompt = "请用简体中文总结下面事件列表里这段时间家里发生了什么：按时间顺序概述，把同类或连续的活动合并（例如多次进出、持续的工作或休息），点出值得注意的情况。不要逐条罗列，不要编造列表中没有的信息，总长度控制在200字以内。"

// defaultDigestPromptLedger is the default prompt when the ledger
// narrative is included: two sections, activity then notifications,
// citing only the facts block numbers for the second.
const defaultDigestPromptLedger = "请用简体中文写一份定时摘要，分两段：第一段总结下面事件列表里这段时间家里发生了什么，按时间顺序概述，把同类或连续的活动合并（例如多次进出、持续的工作或休息），点出值得注意的情况，不要逐条罗列；第二段以“通知情况：”开头，依据通知账本事实说明发出了多少条、被抑制多少条及主因、确认与失败情况，有需要处理的问题要点明。不要编造事件列表和账本事实中没有的信息，总长度控制在300字以内。"

const defaultDigestPromptEN = "Summarize in English what happened at home during this period from the event list below: chronological, merge similar or continuous activities (for example repeated entries/exits, ongoing work or rest), flag anything noteworthy. Do not list every event, do not invent details not in the list, keep it under 120 words."

const defaultDigestPromptLedgerEN = "Write a scheduled digest in English in two sections: first summarize what happened at home during this period from the event list below (chronological, merge similar activities, flag anything noteworthy, do not list every event); then a \"Notifications:\" section from the delivery-ledger facts (sent, suppressed and why, acknowledgements, failures, anything needing attention). Do not invent details not in the list or facts; keep it under 180 words."

const digestMaxLines = 30

// digestPromptMaxLines caps the per-event list attached to the chat prompt,
// so the prompt stays within the context of small local models.
const digestPromptMaxLines = 100

// digestLine is one condensed activity in the digest.
type digestLine struct {
	when   time.Time
	camera string
	text   string
}

// digestLines assembles the digest lines from the individual reviews' GenAI
// metadata: one line per distinct activity, ordered by start time.
// Consecutive segments with the same camera and text are collapsed (Frigate
// splits long activities into multiple review segments).
func digestLines(reviews []windowReview) []digestLine {
	var lines []digestLine
	for _, review := range reviews {
		meta := review.Data.Metadata
		if meta == nil {
			continue
		}
		text := strings.TrimSpace(meta.Title)
		if text == "" {
			text = strings.TrimSpace(meta.ShortSummary)
		}
		if text == "" {
			continue
		}
		lines = append(lines, digestLine{
			when:   time.Unix(int64(review.StartTime), 0),
			camera: review.Camera,
			text:   text,
		})
	}
	if len(lines) == 0 {
		return nil
	}
	sort.Slice(lines, func(i, j int) bool {
		if !lines[i].when.Equal(lines[j].when) {
			return lines[i].when.Before(lines[j].when)
		}
		return lines[i].camera < lines[j].camera
	})

	var kept []digestLine
	for i, l := range lines {
		if i > 0 && l.camera == kept[len(kept)-1].camera && l.text == kept[len(kept)-1].text {
			continue
		}
		kept = append(kept, l)
	}
	return kept
}

// digestRender formats the digest lines, at most maxLines (0 = all). The
// cap keeps a plain list message readable; the LLM condensation path passes
// all lines.
func digestRender(lines []digestLine, maxLines int) string {
	if len(lines) == 0 {
		return ""
	}
	var b strings.Builder
	for i, l := range lines {
		if maxLines > 0 && i >= maxLines {
			fmt.Fprintf(&b, "\n…（共 %d 条，已省略后续）", len(lines))
			break
		}
		if i > 0 {
			b.WriteByte('\n')
		}
		fmt.Fprintf(&b, "%s %s: %s", l.when.Format("15:04"), l.camera, l.text)
	}
	return b.String()
}

// runDueSchedules fires every schedule that is due at now and has not
// fired today yet, marking each one fired as it is dispatched. Each due
// schedule runs in its own goroutine: a single run can take minutes (a
// GenAI chat doing tool rounds), and running them sequentially in the
// tick loop would push a neighbouring schedule past its exact HH:MM
// minute, silently skipping it for the whole day. Marking at dispatch
// time (not completion) keeps a schedule from double-firing while its
// run is still in flight.
func runDueSchedules(now time.Time, lastFired map[int]string) {
	for i, s := range config.ConfigData.Alerts.General.GenAI.Schedules {
		if !scheduleDue(s, now, lastFired[i]) {
			continue
		}
		lastFired[i] = now.Format("2006-01-02")
		log.Info().
			Int("schedule", i).
			Str("time", s.Time).
			Str("window", s.Window).
			Msg("Scheduled GenAI summary due, running")
		go func(s models.GenAISchedule, i int) {
			if err := RunGenAISchedule(s); err != nil {
				log.Warn().
					Err(err).
					Int("schedule", i).
					Msg("Scheduled GenAI summary failed")
			}
		}(s, i)
	}
}

// StartGenAIScheduler starts the in-process scheduler: a one-minute ticker
// that fires each enabled schedule at most once per day, at its HH:MM in
// container local time. It reads config.ConfigData live on every tick, so a
// config PUT takes effect without a restart.
func StartGenAIScheduler() {
	lastFired := make(map[int]string)
	digestLastFired := ""
	ticker := time.NewTicker(time.Minute)
	go func() {
		for now := range ticker.C {
			runDueSchedules(now, lastFired)
			// The stats digest rides the same ticker (own last-fired date,
			// in memory like the schedules: a restart may re-send once).
			if statsDigestDue(config.ConfigData.Alerts.General.StatsDigest, now, digestLastFired) {
				digestLastFired = now.Format("2006-01-02")
				log.Info().Msg("Stats digest due, sending")
				go RunStatsDigest()
			}
		}
	}()
}
