package util

import (
	"net/url"
	"strings"
)

// Log redaction (v0.3.0 WS-E). Several providers carry their credential
// in the request URL itself — Telegram's /bot<token>/ path, Discord and
// Mattermost webhook tokens in the path, Bark's device key as the last
// segment, Gotify's old ?token= query — so a raw URL must never reach
// the logs, the delivery ledger's error field, or the status page.
// RedactURL keeps the shape that is useful for debugging (scheme, host,
// recognisable path) and masks the credential-bearing parts.

// CompareVersions compares dotted numeric versions ("v0.2.2", "0.3.0");
// non-numeric suffixes are ignored per component. Returns -1, 0 or 1.
// Unparseable input compares equal (callers treat it as advisory).
func CompareVersions(a, b string) int {
	pa, pb := versionParts(a), versionParts(b)
	if pa == nil || pb == nil {
		return 0
	}
	for i := 0; i < len(pa) || i < len(pb); i++ {
		var x, y int
		if i < len(pa) {
			x = pa[i]
		}
		if i < len(pb) {
			y = pb[i]
		}
		if x != y {
			if x < y {
				return -1
			}
			return 1
		}
	}
	return 0
}

func versionParts(v string) []int {
	v = strings.TrimSpace(strings.TrimPrefix(v, "v"))
	if v == "" {
		return nil
	}
	parts := strings.Split(v, ".")
	out := make([]int, 0, len(parts))
	for _, p := range parts {
		n, digits := 0, 0
		for _, c := range p {
			if c < '0' || c > '9' {
				break
			}
			n = n*10 + int(c-'0')
			digits++
		}
		if digits == 0 {
			return nil
		}
		out = append(out, n)
	}
	return out
}

const redactedMark = "REDACTED"

// RedactURL masks credentials in a URL for logging: userinfo, secret
// query parameters, Telegram bot tokens, webhook token segments, and
// any long token-shaped path segment (Bark device keys and friends).
// Unparseable input is returned with userinfo stripped best-effort.
func RedactURL(raw string) string {
	u, err := url.Parse(raw)
	if err != nil || u.Host == "" {
		return stripUserinfo(raw)
	}
	if u.User != nil {
		u.User = url.User(redactedMark)
	}
	if u.RawQuery != "" {
		q := u.Query()
		for k := range q {
			if isSecretParam(k) {
				q.Set(k, redactedMark)
			}
		}
		u.RawQuery = q.Encode()
	}
	segments := strings.Split(u.Path, "/")
	for i, seg := range segments {
		switch {
		case strings.HasPrefix(seg, "bot") && len(seg) > 10:
			// Telegram: /bot<token>/method
			segments[i] = "bot" + redactedMark
		case i > 0 && (segments[i-1] == "webhooks" || segments[i-1] == "webhook") && seg != "":
			// Discord/Mattermost: /api/webhooks/<id>/<token> — the id
			// is masked too; it identifies the webhook.
			segments[i] = redactedMark
		case i > 1 && segments[i-2] == "webhooks" && seg != "":
			segments[i] = redactedMark
		case looksLikeToken(seg):
			segments[i] = redactedMark
		}
	}
	u.Path = strings.Join(segments, "/")
	return u.String()
}

func stripUserinfo(raw string) string {
	i := strings.Index(raw, "://")
	if i < 0 {
		return raw
	}
	rest := raw[i+3:]
	at := strings.Index(rest, "@")
	if at < 0 {
		return raw
	}
	if slash := strings.Index(rest, "/"); slash >= 0 && slash < at {
		return raw
	}
	return raw[:i+3] + redactedMark + "@" + rest[at+1:]
}

func isSecretParam(k string) bool {
	k = strings.ToLower(k)
	for _, frag := range []string{"token", "key", "password", "secret", "auth", "signature"} {
		if strings.Contains(k, frag) {
			return true
		}
	}
	return false
}

// looksLikeToken reports whether a path segment is long and
// token-shaped (mixed letters/digits or separators, no spaces or
// dots). Camera names, event ids (which carry a dot) and ordinary
// path words stay readable.
func looksLikeToken(seg string) bool {
	if len(seg) < 20 || strings.ContainsAny(seg, " .") {
		return false
	}
	var letter, digit bool
	for _, c := range seg {
		switch {
		case c >= 'a' && c <= 'z' || c >= 'A' && c <= 'Z':
			letter = true
		case c >= '0' && c <= '9':
			digit = true
		case c == '-' || c == '_' || c == ':':
		default:
			return false
		}
	}
	return letter && digit
}

// RedactErrorText masks a known URL inside an error message. HTTP
// client errors embed the full request URL (credential and all); the
// message is what lands in logs and the delivery ledger.
func RedactErrorText(msg, rawURL string) string {
	if rawURL == "" {
		return msg
	}
	return strings.ReplaceAll(msg, rawURL, RedactURL(rawURL))
}
