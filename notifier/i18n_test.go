package notifier

import (
	"strings"
	"testing"
	"time"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/models"
)

func hasCJK(s string) bool {
	for _, r := range s {
		if r >= 0x3400 && r <= 0x9fff {
			return true
		}
	}
	return false
}

// English digest/stats text carries no Chinese; Chinese stays Chinese.
func TestDigestTextLanguages(t *testing.T) {
	ClearHistory()
	defer ClearHistory()
	facts := DigestFacts{
		From: time.Now().Add(-time.Hour), To: time.Now(), Basis: "ledger",
		Total: 10, Sent: 6, Partial: 1, Failed: 1, Suppressed: 2, Held: 1,
		Acked: 3, ChannelFailures: 2,
		TopReasons: []ReasonCount{{Reason: ReasonCooldown, Count: 2}},
		ByCamera:   map[string]int{"front_door": 7},
		ByThreat:   map[string]int{"0": 5, "1": 2},
	}
	for _, txt := range []string{
		facts.promptBlockLang("en"), facts.paragraphLang("en"), facts.supplementLang("en"),
		buildStatsDigestLang("daily", time.Now(), "en"),
		scheduleWindowLabelLang(models.GenAISchedule{Window: "last_11h"}, "en"),
		digestSourceLabelLang(DigestSourceStats, "en"),
	} {
		if hasCJK(txt) {
			t.Errorf("en text contains CJK: %q", txt)
		}
	}
	for _, txt := range []string{
		facts.promptBlockLang("zh"), facts.paragraphLang("zh"),
		buildStatsDigestLang("daily", time.Now(), "zh"),
	} {
		if !hasCJK(txt) {
			t.Errorf("zh text has no CJK: %q", txt)
		}
	}
	if got := digestSourceLabelLang(DigestSourceChat, "zh"); got != "GenAI 对话" {
		t.Errorf("zh chat source = %q", got)
	}
}

// Ledger entries carry structured detail/title codes; the legacy
// Chinese detail text is still recorded for exports/old clients.
func TestLedgerDetailCodes(t *testing.T) {
	ClearHistory()
	defer ClearHistory()
	var event models.Event
	event.Camera = "front_door"
	RecordHeldHistory(event, []string{"telegram"}, "held")
	RecordMutedDrop(event, time.Now().Add(time.Hour))
	RecordCapDrop(event)
	entries := History()
	if len(entries) != 3 {
		t.Fatalf("entries = %d", len(entries))
	}
	byCode := map[string]HistoryEntry{}
	for _, e := range entries {
		byCode[e.DetailCode] = e
		if e.Detail == "" {
			t.Errorf("legacy detail missing for %q", e.DetailCode)
		}
	}
	if e, ok := byCode["genai_held"]; !ok || e.DetailArgs["providers"] != "telegram" {
		t.Errorf("held entry = %+v", e)
	}
	if e, ok := byCode["reason"]; !ok {
		t.Errorf("no reason-coded entry in %v", byCode)
	} else if e.ReasonCode != ReasonHourlyCap && e.ReasonCode != ReasonMutedCamera {
		t.Errorf("reason entry code = %q", e.ReasonCode)
	}
}

// Summary/system entries record label codes for console rendering.
func TestSummarySystemDetailCodes(t *testing.T) {
	ClearHistory()
	defer ClearHistory()
	event := summaryEvent("body", time.Now())
	recordSummaryEntryCoded(event, nil, "定时总结 今天 · 全局通知已关闭",
		ReasonGlobalSwitchOff, map[string]string{"digest_source": DigestSourceStats},
		"summary_scheduled", map[string]string{"window": "today"}, "activity_title", nil)
	recordSystemEntryCoded(event, nil, "系统告警 · Frigate 断连 · 没有可用渠道",
		ReasonNoEligibleProvider, "system_down",
		map[string]string{"source_key": "frigate", "source_name": "Frigate"},
		"system_down_title", map[string]string{"source_key": "frigate", "source_name": "Frigate"})
	entries := History()
	if len(entries) != 2 {
		t.Fatalf("entries = %d", len(entries))
	}
	var sawSummary, sawSystem bool
	for _, e := range entries {
		switch e.DetailCode {
		case "summary":
			sawSummary = true
			if e.DetailArgs["label_code"] != "summary_scheduled" ||
				e.DetailArgs["digest_source"] != DigestSourceStats ||
				e.DetailArgs["drop_reason"] != ReasonGlobalSwitchOff ||
				e.TitleCode != "activity_title" {
				t.Errorf("summary entry = %+v", e)
			}
		case "system":
			sawSystem = true
			if e.DetailArgs["label_code"] != "system_down" || e.TitleCode != "system_down_title" {
				t.Errorf("system entry = %+v", e)
			}
		}
		if !strings.Contains(e.Detail, "·") {
			t.Errorf("legacy detail lost: %q", e.Detail)
		}
	}
	if !sawSummary || !sawSystem {
		t.Errorf("sawSummary=%v sawSystem=%v", sawSummary, sawSystem)
	}
}

// The configured notification language defaults to zh and only "en"
// switches it (zero migration for existing configs).
func TestNotifyLanguageDefault(t *testing.T) {
	old := config.ConfigData.Alerts.General.Language
	defer func() { config.ConfigData.Alerts.General.Language = old }()
	config.ConfigData.Alerts.General.Language = ""
	if got := notifyLang(); got != "zh" {
		t.Errorf("unset language = %q, want zh", got)
	}
	config.ConfigData.Alerts.General.Language = "en"
	if got := notifyLang(); got != "en" {
		t.Errorf("en language = %q", got)
	}
	config.ConfigData.Alerts.General.Language = "fr"
	if got := notifyLang(); got != "zh" {
		t.Errorf("unknown language = %q, want zh", got)
	}
}
