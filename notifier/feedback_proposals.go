package notifier

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"sort"
	"strings"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
)

// Deterministic proposal engine (v0.4.0 WS-B): five threshold families
// over the noise report. Every proposal carries its evidence counts and
// either an expressible config patch or an honest report-only
// rationale (patch == nil) when the config model cannot express the
// fix — the engine never invents a patch routing cannot represent
// (zone exclusion is the standing example: routing zones are an
// allow-list, there is no "everywhere except").
//
// Proposals are recomputed from current data on every read; the id is
// a content hash of kind + dimensions + patch, so the same suggestion
// keeps its id across recomputes (dismiss/approve state sticks), and
// changed evidence that changes the patch mints a new id. Nothing here
// applies a patch: approval lives in api/v1 and is human-only.

// Proposal kinds (the five families).
const (
	ProposalQuietChannel   = "quiet_channel"   // 1: noisy camera x label -> quiet channel only
	ProposalMaxThreat      = "max_threat"      // 2: same, threat always 0/unknown -> max_threat=0 rule
	ProposalZoneExclude    = "zone_exclude"    // 3: false alarms concentrated in one zone (report-only)
	ProposalCameraCooldown = "camera_cooldown" // 4: cooldown suppressions + false alarms -> raise cooldown
	ProposalUsefulRelax    = "useful_relax"    // 5: useful but suppressed (report-only)
)

// ProposalPatch is one expressible config change. Type selects the
// shape: add_routing_rule carries Rule; set_camera_cooldown carries
// Camera/From/To.
type ProposalPatch struct {
	Type   string              `json:"type"`
	Rule   *models.RoutingRule `json:"rule,omitempty"`
	Camera string              `json:"camera,omitempty"`
	From   int                 `json:"from,omitempty"`
	To     int                 `json:"to,omitempty"`
}

// ProposalEvidence is the counts behind one proposal, shown verbatim
// in the console so the human approves numbers, not vibes.
type ProposalEvidence struct {
	WindowDays         int     `json:"window_days"`
	Sent               int     `json:"sent"`
	Marked             int     `json:"marked"`
	Useful             int     `json:"useful"`
	FalseAlarm         int     `json:"false_alarm"`
	FalseRate          float64 `json:"false_rate"`
	Coverage           float64 `json:"coverage"`
	Suppressed         int     `json:"suppressed,omitempty"`
	CooldownSuppressed int     `json:"cooldown_suppressed,omitempty"`
	Zone               string  `json:"zone,omitempty"`
	ZoneShare          float64 `json:"zone_share,omitempty"`
}

// Proposal is one suggestion. Title/Rationale/PatchSummary come in zh
// and en; the console renders the active language. Patch nil means
// report-only: the approve endpoint refuses it and the console shows
// the manual path instead of an approve button.
type Proposal struct {
	ID             string           `json:"id"`
	Kind           string           `json:"kind"`
	Camera         string           `json:"camera"`
	Label          string           `json:"label,omitempty"`
	TitleZh        string           `json:"title_zh"`
	TitleEn        string           `json:"title_en"`
	RationaleZh    string           `json:"rationale_zh"`
	RationaleEn    string           `json:"rationale_en"`
	PatchSummaryZh string           `json:"patch_summary_zh,omitempty"`
	PatchSummaryEn string           `json:"patch_summary_en,omitempty"`
	Evidence       ProposalEvidence `json:"evidence"`
	Patch          *ProposalPatch   `json:"patch,omitempty"`
	Status         string           `json:"status"` // pending | approved | dismissed
}

// proposalID hashes kind + dimensions + patch so identity is stable
// across recomputes and changes exactly when the suggestion changes.
func proposalID(kind, camera, label, zone string, patch *ProposalPatch) string {
	patchJSON := ""
	if patch != nil {
		if data, err := json.Marshal(patch); err == nil {
			patchJSON = string(data)
		}
	}
	sum := sha256.Sum256([]byte(strings.Join(
		[]string{kind, camera, label, zone, patchJSON}, "\x00")))
	return "fb-" + hex.EncodeToString(sum[:8])
}

// quietChannelTarget picks the lowest-priority enabled provider
// profile as the "quiet channel" a noisy rule would narrow to. The
// ranking is by interruptiveness: Bark/webhook/email first, Telegram
// (the loud, button-carrying channel) last. Returns nil when no
// provider profile is enabled — the proposal then degrades to
// report-only instead of pointing at a dead channel.
func quietChannelTarget(cfg config.Config) *models.RoutingTarget {
	type cand struct {
		provider string
		index    int
		rank     int
	}
	var cands []cand
	add := func(provider string, rank int, enabled func(int) bool, n int) {
		for i := 0; i < n; i++ {
			if enabled(i) {
				cands = append(cands, cand{provider, i, rank})
			}
		}
	}
	a := cfg.Alerts
	add("bark", 0, func(i int) bool { return a.Bark[i].Enabled }, len(a.Bark))
	add("webhook", 1, func(i int) bool { return a.Webhook[i].Enabled }, len(a.Webhook))
	add("smtp", 2, func(i int) bool { return a.SMTP[i].Enabled }, len(a.SMTP))
	add("mattermost", 3, func(i int) bool { return a.Mattermost[i].Enabled }, len(a.Mattermost))
	add("discord", 3, func(i int) bool { return a.Discord[i].Enabled }, len(a.Discord))
	add("matrix", 3, func(i int) bool { return a.Matrix[i].Enabled }, len(a.Matrix))
	add("signal", 3, func(i int) bool { return a.Signal[i].Enabled }, len(a.Signal))
	add("apprise_api", 3, func(i int) bool { return a.AppriseAPI[i].Enabled }, len(a.AppriseAPI))
	add("ntfy", 4, func(i int) bool { return a.Ntfy[i].Enabled }, len(a.Ntfy))
	add("gotify", 5, func(i int) bool { return a.Gotify[i].Enabled }, len(a.Gotify))
	add("pushover", 6, func(i int) bool { return a.Pushover[i].Enabled }, len(a.Pushover))
	add("telegram", 7, func(i int) bool { return a.Telegram[i].Enabled }, len(a.Telegram))
	if len(cands) == 0 {
		return nil
	}
	sort.Slice(cands, func(i, j int) bool {
		if cands[i].rank != cands[j].rank {
			return cands[i].rank < cands[j].rank
		}
		if cands[i].provider != cands[j].provider {
			return cands[i].provider < cands[j].provider
		}
		return cands[i].index < cands[j].index
	})
	return &models.RoutingTarget{Provider: cands[0].provider, Index: models.IntPtr(cands[0].index)}
}

// ruleAlreadyNarrows reports whether an enabled routing rule already
// does what a family 1/2 patch would add (same camera+label scope, and
// for family 2 the same threat cap), so an approved proposal does not
// reappear forever.
func ruleAlreadyNarrows(cfg config.Config, camera, label string, maxThreat *int) bool {
	for _, rule := range cfg.Alerts.Routing.Rules {
		if !rule.EnabledOrDefault() {
			continue
		}
		if len(rule.Cameras) != 1 || rule.Cameras[0] != camera {
			continue
		}
		if len(rule.Labels) != 1 || rule.Labels[0] != label {
			continue
		}
		if maxThreat != nil {
			if rule.MaxThreat == nil || *rule.MaxThreat != *maxThreat {
				continue
			}
		}
		return true
	}
	return false
}

func pct(f float64) int { return int(f*100 + 0.5) }

// BuildProposals recomputes the current proposal list from the noise
// window and the live config, merging dismiss/approve state. Dismissed
// proposals inside their 30 days are omitted entirely.
func BuildProposals() []Proposal {
	return buildProposalsAt(feedbackNowFunc())
}

func buildProposalsAt(now time.Time) []Proposal {
	cfg := config.ConfigData
	if !cfg.Alerts.Feedback.FeedbackEnabled() {
		return []Proposal{}
	}
	windowDays := cfg.Alerts.Feedback.FeedbackWindowDays()
	minSamples := cfg.Alerts.Feedback.FeedbackMinSamples()
	rep := buildNoiseReportAt(windowDays, now)
	from := rep.From

	// Per-review facts the group rows do not carry: false-alarm zone
	// concentration and useful-but-suppressed reviews.
	reviews, _ := collectWindow(from, now)
	feedbackMu.Lock()
	latest := make(map[string]FeedbackRecord, len(feedbackLatest))
	for k, v := range feedbackLatest {
		latest[k] = v
	}
	states := make(map[string]ProposalState, len(proposalStates))
	for k, v := range proposalStates {
		states[k] = v
	}
	feedbackMu.Unlock()

	// camera\x00label -> zone -> false-alarm count (snapshot zones,
	// window-bound by mark time for snapshot-only reviews too).
	falseZones := map[string]map[string]int{}
	falseZoneTotal := map[string]int{}
	for reviewID, rec := range latest {
		if rec.Verdict != FeedbackFalseAlarm {
			continue
		}
		if rec.Time.Before(from) || rec.Time.After(now) {
			if r, ok := reviews[reviewID]; !ok || !r.sent {
				continue
			}
		}
		gk := rec.Camera + "\x00" + primaryLabel(rec.Labels)
		for _, zone := range rec.Zones {
			if falseZones[gk] == nil {
				falseZones[gk] = map[string]int{}
			}
			falseZones[gk][zone]++
			falseZoneTotal[gk]++
		}
	}
	// camera\x00label -> useful reviews that were also suppressed by
	// quiet/cooldown (the "误杀" evidence for family 5).
	usefulSuppressed := map[string]int{}
	for _, r := range reviews {
		rec, ok := latest[r.reviewID]
		if !ok || rec.Verdict != FeedbackUseful {
			continue
		}
		hit := false
		for reason := range r.suppressed {
			if reason == ReasonCooldown || strings.HasPrefix(reason, "quiet") {
				hit = true
			}
		}
		if hit {
			usefulSuppressed[r.camera+"\x00"+r.label]++
		}
	}
	// Per-camera rollup for family 4.
	type camAgg struct {
		sent, marked, falseAlarm, cooldownSuppressed int
	}
	cameras := map[string]*camAgg{}
	for _, g := range rep.ByCameraLabel {
		c := cameras[g.Camera]
		if c == nil {
			c = &camAgg{}
			cameras[g.Camera] = c
		}
		c.sent += g.Sent
		c.marked += g.Marked
		c.falseAlarm += g.FalseAlarm
		c.cooldownSuppressed += g.CooldownSuppressed
	}

	quiet := quietChannelTarget(cfg)
	var out []Proposal
	emit := func(p Proposal) {
		p.ID = proposalID(p.Kind, p.Camera, p.Label, p.Evidence.Zone, p.Patch)
		p.Status = "pending"
		if st, ok := states[p.ID]; ok {
			if st.Status == "dismissed" && now.Sub(st.At) < proposalDismissTTL {
				return // dismissed: not proposed again for 30 days
			}
			p.Status = st.Status
		}
		out = append(out, p)
	}

	for _, g := range rep.ByCameraLabel {
		if g.Camera == "" || g.Label == "" {
			continue
		}
		ev := ProposalEvidence{
			WindowDays: windowDays, Sent: g.Sent, Marked: g.Marked,
			Useful: g.Useful, FalseAlarm: g.FalseAlarm,
			FalseRate: g.FalseRate, Coverage: g.Coverage,
			Suppressed: g.Suppressed, CooldownSuppressed: g.CooldownSuppressed,
		}
		noisy := g.Marked >= minSamples && g.FalseRate >= 0.70 && g.Sent >= 10
		// routed suppresses the family-3 zone report for the same
		// group: once family 1/2 applies (or its rule already exists
		// because it was approved), a second suggestion is noise.
		routed := noisy
		if noisy {
			// Family 2 is the specific form of family 1: threat never
			// rose above Normal (or was never known), so a max_threat=0
			// rule keeps suspicious/critical alerts on every channel.
			threatAlwaysLow := g.MaxThreat == 0
			kind := ProposalQuietChannel
			var maxThreat *int
			if threatAlwaysLow {
				kind = ProposalMaxThreat
				maxThreat = models.IntPtr(0)
			}
			if !ruleAlreadyNarrows(cfg, g.Camera, g.Label, maxThreat) {
				p := Proposal{Kind: kind, Camera: g.Camera, Label: g.Label, Evidence: ev}
				ruleNameZh := fmt.Sprintf("%s %s 只发安静渠道", g.Camera, g.Label)
				ruleNameEn := fmt.Sprintf("%s %s quiet channel only", g.Camera, g.Label)
				ruleName := ruleNameZh
				if notifyLang() == "en" {
					ruleName = ruleNameEn
				}
				if quiet != nil {
					rule := models.RoutingRule{
						Name:    ruleName,
						Enabled: models.BoolPtr(true),
						Cameras: []string{g.Camera},
						Labels:  []string{g.Label},
						Targets: []models.RoutingTarget{*quiet},
					}
					if maxThreat != nil {
						rule.MaxThreat = maxThreat
					}
					p.Patch = &ProposalPatch{Type: "add_routing_rule", Rule: &rule}
					p.PatchSummaryZh = fmt.Sprintf("批准后新增路由规则「%s」：cameras=[%s]、labels=[%s]%s → %s #%d。写入前自动备份配置，失败整体回滚。",
						ruleNameZh, g.Camera, g.Label,
						map[bool]string{true: "、max_threat=0", false: ""}[maxThreat != nil],
						quiet.Provider, models.DerefInt(quiet.Index, -1))
					p.PatchSummaryEn = fmt.Sprintf("Approving adds routing rule %q: cameras=[%s], labels=[%s]%s -> %s #%d. The config is backed up first; failure rolls everything back.",
						ruleNameEn, g.Camera, g.Label,
						map[bool]string{true: ", max_threat=0", false: ""}[maxThreat != nil],
						quiet.Provider, models.DerefInt(quiet.Index, -1))
				} else {
					p.PatchSummaryZh = "当前没有已启用的渠道可作安静渠道，无法生成可应用的规则；先启用一个低优先级渠道（如 Bark / webhook），或手动在路由规则里收窄。"
					p.PatchSummaryEn = "No enabled channel can serve as the quiet channel, so no applicable rule can be generated; enable a low-priority channel (e.g. Bark / webhook) first, or narrow it manually in routing rules."
				}
				p.TitleZh = fmt.Sprintf("%s × %s 只发安静渠道", g.Camera, g.Label)
				p.TitleEn = fmt.Sprintf("%s x %s to the quiet channel only", g.Camera, g.Label)
				threatZh, threatEn := "", ""
				if threatAlwaysLow {
					threatZh = "，且威胁恒为正常/未知（max_threat=0：可疑/严重仍发全部渠道；威胁未知时该规则不命中，初始通知不受影响，GenAI 更新确认正常后才收窄）"
					threatEn = ", and threat stayed Normal/unknown (max_threat=0: suspicious/critical still go everywhere; unknown threat never matches a capped rule, so the initial alert is unaffected and narrowing starts once GenAI confirms Normal)"
				}
				p.RationaleZh = fmt.Sprintf("证据：%d 天已发 %d 条，标记 %d 条中 %d 条误报（%d%%，标记覆盖率 %d%%）%s。",
					windowDays, g.Sent, g.Marked, g.FalseAlarm, pct(g.FalseRate), pct(g.Coverage), threatZh)
				p.RationaleEn = fmt.Sprintf("Evidence: %d sent in %d days; %d of %d marked were false alarms (%d%%, marking coverage %d%%)%s.",
					g.Sent, windowDays, g.FalseAlarm, g.Marked, pct(g.FalseRate), pct(g.Coverage), threatEn)
				emit(p)
			}
		}
		// Family 3: false alarms concentrated in a single zone. Only
		// when family 1/2 did not already route this group, to avoid
		// two suggestions for the same noise.
		if !routed && g.FalseAlarm >= minSamples {
			gk := g.Camera + "\x00" + g.Label
			if total := falseZoneTotal[gk]; total >= minSamples {
				topZone, topN := "", 0
				for zone, n := range falseZones[gk] {
					if n > topN || (n == topN && zone < topZone) {
						topZone, topN = zone, n
					}
				}
				if share := float64(topN) / float64(total); share >= 0.80 {
					ev3 := ev
					ev3.Zone = topZone
					ev3.ZoneShare = share
					emit(Proposal{
						Kind: ProposalZoneExclude, Camera: g.Camera, Label: g.Label, Evidence: ev3,
						TitleZh: fmt.Sprintf("%s × %s 的误报集中在区域 %s", g.Camera, g.Label, topZone),
						TitleEn: fmt.Sprintf("%s x %s false alarms concentrate in zone %s", g.Camera, g.Label, topZone),
						RationaleZh: fmt.Sprintf("证据：%d 天标记误报 %d 条，其中 %d 条（%d%%）在区域 %s。路由规则的 zones 是允许列表，表达不了「除 %s 外都发」，所以这里只出报告、不生成补丁：建议在 Frigate 相机配置里调整该区域的对象过滤/遮罩，或给 %s 单独建一条只发安静渠道的路由规则（zones=[%s]）。",
							windowDays, g.FalseAlarm, topN, pct(share), topZone, topZone, topZone, topZone),
						RationaleEn: fmt.Sprintf("Evidence: %d marked false alarms in %d days, %d of them (%d%%) in zone %s. Routing zones are an allow-list and cannot express \"everywhere except %s\", so this is report-only with no patch: adjust the object filter/mask for that zone in the Frigate camera config, or add a quiet-channel routing rule scoped to zones=[%s].",
							g.FalseAlarm, windowDays, topN, pct(share), topZone, topZone, topZone),
					})
				}
			}
		}
		// Family 5: mostly useful, yet quiet/cooldown suppressed some
		// of the useful ones. No quiet-exemption landing spot exists in
		// the config model, so this stays a report.
		if g.Marked >= minSamples && g.Marked > 0 &&
			float64(g.Useful)/float64(g.Marked) >= 0.90 {
			if n := usefulSuppressed[g.Camera+"\x00"+g.Label]; n >= 2 {
				emit(Proposal{
					Kind: ProposalUsefulRelax, Camera: g.Camera, Label: g.Label, Evidence: ev,
					TitleZh: fmt.Sprintf("%s × %s 很有用，但被安静时段/冷却误杀", g.Camera, g.Label),
					TitleEn: fmt.Sprintf("%s x %s is useful but quiet hours/cooldown suppressed some", g.Camera, g.Label),
					RationaleZh: fmt.Sprintf("证据：%d 天标记 %d 条，有用率 %d%%，其中 %d 条有用通知曾被安静时段或冷却抑制。配置模型里没有「安静时段豁免」的落点，这里只出报告、不生成补丁：可考虑缩短安静时段、降低该相机冷却，或给它建一条威胁下限规则让高威胁直达。",
						windowDays, g.Marked, pct(float64(g.Useful)/float64(g.Marked)), n),
					RationaleEn: fmt.Sprintf("Evidence: %d marked in %d days, %d%% useful, and %d useful notifications were suppressed by quiet hours or cooldown. The config model has no quiet-hours exemption landing spot, so this is report-only with no patch: consider shortening quiet hours, lowering this camera's cooldown, or adding a minimum-threat rule so high-threat alerts get through.",
						g.Marked, windowDays, pct(float64(g.Useful)/float64(g.Marked)), n),
				})
			}
		}
	}

	// Family 4: per-camera cooldown pressure plus false alarms.
	camNames := make([]string, 0, len(cameras))
	for name := range cameras {
		camNames = append(camNames, name)
	}
	sort.Strings(camNames)
	for _, camera := range camNames {
		c := cameras[camera]
		if camera == "" || c.cooldownSuppressed < 10 || c.falseAlarm < minSamples || c.marked == 0 {
			continue
		}
		if float64(c.falseAlarm)/float64(c.marked) < 0.50 {
			continue
		}
		if denom := c.sent + c.cooldownSuppressed; denom == 0 ||
			float64(c.cooldownSuppressed)/float64(denom) < 0.30 {
			continue
		}
		current := cfg.Alerts.General.Cooldown
		if v, ok := cfg.Alerts.General.CameraCooldown[camera]; ok {
			current = v
		}
		proposed := current * 2
		if proposed < 300 {
			proposed = 300
		}
		if proposed > 3600 {
			proposed = 3600
		}
		if current >= proposed {
			continue
		}
		ev := ProposalEvidence{
			WindowDays: windowDays, Sent: c.sent, Marked: c.marked,
			FalseAlarm: c.falseAlarm, CooldownSuppressed: c.cooldownSuppressed,
		}
		if c.marked > 0 {
			ev.FalseRate = float64(c.falseAlarm) / float64(c.marked)
		}
		if c.sent > 0 {
			ev.Coverage = float64(c.marked) / float64(c.sent)
		}
		emit(Proposal{
			Kind: ProposalCameraCooldown, Camera: camera, Evidence: ev,
			TitleZh: fmt.Sprintf("%s 冷却提高到 %d 秒", camera, proposed),
			TitleEn: fmt.Sprintf("Raise %s cooldown to %ds", camera, proposed),
			RationaleZh: fmt.Sprintf("证据：%d 天 %s 已发 %d 条、冷却抑制已达 %d 次，标记 %d 条中 %d 条误报（%d%%）——同一对象在画面里反复触发。",
				windowDays, camera, c.sent, c.cooldownSuppressed, c.marked, c.falseAlarm, pct(ev.FalseRate)),
			RationaleEn: fmt.Sprintf("Evidence: in %d days %s sent %d, cooldown already suppressed %d repeats, and %d of %d marked were false alarms (%d%%) — the same object keeps re-triggering in frame.",
				windowDays, camera, c.sent, c.cooldownSuppressed, c.falseAlarm, c.marked, pct(ev.FalseRate)),
			PatchSummaryZh: fmt.Sprintf("批准后修改 camera_cooldown.%s：%d → %d 秒。写入前自动备份配置，失败整体回滚。", camera, current, proposed),
			PatchSummaryEn: fmt.Sprintf("Approving sets camera_cooldown.%s: %d -> %d seconds. The config is backed up first; failure rolls everything back.", camera, current, proposed),
			Patch:          &ProposalPatch{Type: "set_camera_cooldown", Camera: camera, From: current, To: proposed},
		})
	}

	sort.Slice(out, func(i, j int) bool {
		if out[i].Evidence.FalseAlarm != out[j].Evidence.FalseAlarm {
			return out[i].Evidence.FalseAlarm > out[j].Evidence.FalseAlarm
		}
		if out[i].Camera != out[j].Camera {
			return out[i].Camera < out[j].Camera
		}
		if out[i].Label != out[j].Label {
			return out[i].Label < out[j].Label
		}
		return out[i].Kind < out[j].Kind
	})
	if out == nil {
		out = []Proposal{}
	}
	return out
}

// FindProposal recomputes and returns the proposal with this id, or
// false when it no longer holds (evidence moved, already applied, or
// dismissed) — the approve path's stale check.
func FindProposal(id string) (Proposal, bool) {
	for _, p := range buildProposalsAt(feedbackNowFunc()) {
		if p.ID == id {
			return p, true
		}
	}
	return Proposal{}, false
}

// ApplyProposalPatch applies an expressible patch to a config copy.
// It refuses report-only proposals and unknown patch types; the caller
// validates the result and owns backup/reload/rollback.
func ApplyProposalPatch(cfg *config.Config, p Proposal) error {
	if p.Patch == nil {
		return fmt.Errorf("proposal %s is report-only and has no applicable patch", p.ID)
	}
	switch p.Patch.Type {
	case "add_routing_rule":
		if p.Patch.Rule == nil {
			return fmt.Errorf("proposal %s carries no routing rule", p.ID)
		}
		cfg.Alerts.Routing.Rules = append(cfg.Alerts.Routing.Rules, *p.Patch.Rule)
		return nil
	case "set_camera_cooldown":
		if cfg.Alerts.General.CameraCooldown == nil {
			cfg.Alerts.General.CameraCooldown = map[string]int{}
		}
		cfg.Alerts.General.CameraCooldown[p.Patch.Camera] = p.Patch.To
		return nil
	default:
		return fmt.Errorf("unknown proposal patch type %q", p.Patch.Type)
	}
}

// ProposalPatchPresent verifies a patch is reflected in a config (the
// post-reload check before an approval is declared done).
func ProposalPatchPresent(cfg config.Config, p Proposal) bool {
	if p.Patch == nil {
		return false
	}
	switch p.Patch.Type {
	case "add_routing_rule":
		if p.Patch.Rule == nil {
			return false
		}
		for _, rule := range cfg.Alerts.Routing.Rules {
			if rule.Name == p.Patch.Rule.Name &&
				strings.Join(rule.Cameras, ",") == strings.Join(p.Patch.Rule.Cameras, ",") &&
				strings.Join(rule.Labels, ",") == strings.Join(p.Patch.Rule.Labels, ",") {
				return true
			}
		}
		return false
	case "set_camera_cooldown":
		return cfg.Alerts.General.CameraCooldown[p.Patch.Camera] == p.Patch.To
	}
	return false
}

// SetProposalState records an approve/dismiss decision in
// proposals.json (audit state, not in backups).
func SetProposalState(id, status, patchSummary, backupName string) {
	feedbackMu.Lock()
	defer feedbackMu.Unlock()
	proposalStates[id] = ProposalState{
		Status: status, At: feedbackNowFunc(),
		PatchSummary: patchSummary, Backup: backupName,
	}
	persistProposalStatesLocked()
}

// ClearProposalState removes a dismissed state (the console's undo for
// a dismiss). It only clears "dismissed": an approved proposal stays
// approved. Returns false when there was nothing to undo.
func ClearProposalState(id string) bool {
	feedbackMu.Lock()
	defer feedbackMu.Unlock()
	st, ok := proposalStates[id]
	if !ok || st.Status != "dismissed" {
		return false
	}
	delete(proposalStates, id)
	persistProposalStatesLocked()
	return true
}

// RecordProposalAction appends the kind=action ledger entry for an
// approve/dismiss decision.
func RecordProposalAction(p Proposal, status, backupName string) {
	detail := "proposal " + status + ": " + p.TitleZh
	args := map[string]string{
		"action":      "proposal_" + status,
		"via":         "console",
		"proposal_id": p.ID,
		"kind":        p.Kind,
		"state":       status,
	}
	if backupName != "" {
		args["backup"] = backupName
	}
	var labels []string
	if p.Label != "" {
		labels = []string{p.Label}
	}
	prependHistory(HistoryEntry{
		Time:       feedbackNowFunc(),
		Camera:     p.Camera,
		Labels:     labels,
		Kind:       KindAction,
		Decision:   DecisionSent,
		OK:         true,
		Result:     ResultSent,
		Detail:     detail,
		ReasonArgs: args,
	})
}
