package util

import (
	"strings"
	"testing"
)

func TestRedactURLMasksCredentials(t *testing.T) {
	cases := []struct {
		in      string
		secrets []string
		keep    []string
	}{
		{"https://api.telegram.org/bot123456:AAH-secret-token/sendMessage",
			[]string{"AAH-secret-token"}, []string{"api.telegram.org", "sendMessage"}},
		{"https://discord.com/api/webhooks/123456789/webhook-secret-value",
			[]string{"webhook-secret-value", "123456789"}, []string{"discord.com", "webhooks"}},
		{"https://api.day.app/deviceKeySecret123456",
			[]string{"deviceKeySecret123456"}, []string{"api.day.app"}},
		{"http://gotify.local/message?token=gotify-secret&x=1",
			[]string{"gotify-secret"}, []string{"gotify.local", "x=1"}},
		{"https://user:pass-secret@example.com/hook",
			[]string{"pass-secret", "user:"}, []string{"example.com", "hook"}},
		{"http://127.0.0.1:5000/api/events/1712345678.123-front_door/snapshot.jpg",
			nil, []string{"snapshot.jpg", "1712345678.123-front_door"}},
		{"http://frigate.local:5000/api/version",
			nil, []string{"frigate.local", "/api/version"}},
	}
	for _, c := range cases {
		got := RedactURL(c.in)
		for _, secret := range c.secrets {
			if strings.Contains(got, secret) {
				t.Errorf("RedactURL(%q) = %q, leaks %q", c.in, got, secret)
			}
		}
		for _, keep := range c.keep {
			if !strings.Contains(got, keep) {
				t.Errorf("RedactURL(%q) = %q, lost %q", c.in, got, keep)
			}
		}
	}
}

func TestRedactErrorText(t *testing.T) {
	raw := "https://api.telegram.org/bot123:secret-token/sendMessage"
	msg := `Post "` + raw + `": dial tcp: connection refused`
	got := RedactErrorText(msg, raw)
	if strings.Contains(got, "secret-token") {
		t.Errorf("error text leaks token: %q", got)
	}
	if !strings.Contains(got, "connection refused") {
		t.Errorf("error text lost cause: %q", got)
	}
}

func TestCompareVersions(t *testing.T) {
	cases := []struct {
		a, b string
		want int
	}{
		{"v0.2.2", "v0.2.2", 0},
		{"v0.3.0", "v0.2.2", 1},
		{"v0.2.1", "v0.2.2", -1},
		{"0.10.0", "v0.9.9", 1},
		{"v1.0.0-rc1", "v0.9.9", 1},
		{"", "v0.2.2", 0},
		{"dev", "v0.2.2", 0},
	}
	for _, c := range cases {
		if got := CompareVersions(c.a, c.b); got != c.want {
			t.Errorf("CompareVersions(%q,%q) = %d, want %d", c.a, c.b, got, c.want)
		}
	}
}
