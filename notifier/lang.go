package notifier

import "github.com/izerok/frigate-notify-plus/config"

// Backend-generated notification text (disconnect alerts, statistics
// and scheduled digests) speaks one configured language:
// alerts.general.language ("zh" default, the historical behaviour, or
// "en"). Console previews pass the UI language explicitly so an
// English console never previews Chinese text; sent notifications use
// the configured language. Ledger entries additionally carry
// detail_code/title_code so the console renders them in the UI
// language regardless of the language they were sent in.

// notifyLang is the configured language for sent notification text.
func notifyLang() string {
	return config.ConfigData.Alerts.General.NotifyLanguage()
}

// normLang canonicalises a language tag: only "en" is English,
// everything else (including unset) is Chinese.
func normLang(lang string) string {
	if lang == "en" {
		return "en"
	}
	return "zh"
}

// pick returns the zh or en variant for lang.
func pick(lang, zh, en string) string {
	if normLang(lang) == "en" {
		return en
	}
	return zh
}
