package util

import (
	"context"
	"crypto/x509"
	"errors"
	"fmt"
	"net"
	"net/url"
	"strings"
	"syscall"
	"testing"
	"time"
)

func TestClassifyErrorTable(t *testing.T) {
	cases := []struct {
		name      string
		err       error
		category  string
		code      string
		retryable bool
	}{
		{"http 503", &HTTPStatusError{Code: 503}, ErrCategoryHTTP, "http_503", true},
		{"http 429", &HTTPStatusError{Code: 429}, ErrCategoryHTTP, "http_429", true},
		{"http 408", &HTTPStatusError{Code: 408}, ErrCategoryHTTP, "http_408", true},
		{"http 500 queues but no in-request", &HTTPStatusError{Code: 500}, ErrCategoryHTTP, "http_500", true},
		{"http 401 permanent", &HTTPStatusError{Code: 401}, ErrCategoryHTTP, "http_401", false},
		{"http 400 permanent", &HTTPStatusError{Code: 400}, ErrCategoryHTTP, "http_400", false},
		{"http 404 permanent", &HTTPStatusError{Code: 404}, ErrCategoryHTTP, "http_404", false},
		{"conn refused", &url.Error{Op: "Post", URL: "https://x.test/hook", Err: syscall.ECONNREFUSED}, ErrCategoryNetwork, "network", true},
		{"dns", &net.DNSError{IsNotFound: true}, ErrCategoryNetwork, "network", true},
		{"deadline", context.DeadlineExceeded, ErrCategoryTimeout, "timeout", true},
		{"cert", x509.UnknownAuthorityError{}, ErrCategoryConfig, "config", false},
		{"url parse", &url.Error{Op: "parse", Err: errors.New("bad")}, ErrCategoryConfig, "config", false},
		{"wrapped status", fmt.Errorf("proxy: %w", &HTTPStatusError{Code: 504}), ErrCategoryHTTP, "http_504", true},
		{"unknown not retryable", errors.New("something odd"), ErrCategoryUnknown, "unknown", false},
		{"text timeout", errors.New("dial tcp: i/o timeout"), ErrCategoryTimeout, "timeout", true},
		{"text reset", errors.New("read: connection reset by peer"), ErrCategoryNetwork, "network", true},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			class := ClassifyError(tc.err)
			if class.Category != tc.category || class.Code() != tc.code || class.Retryable != tc.retryable {
				t.Errorf("ClassifyError(%v) = %+v code %q, want %s/%s retryable=%v",
					tc.err, class, class.Code(), tc.category, tc.code, tc.retryable)
			}
		})
	}
}

func TestStatusRetryInRequestNarrowerThanQueue(t *testing.T) {
	for _, code := range []int{429, 503, 504} {
		if !StatusRetryInRequest(code) {
			t.Errorf("%d should retry in-request", code)
		}
	}
	for _, code := range []int{400, 401, 408, 425, 500, 502} {
		if StatusRetryInRequest(code) {
			t.Errorf("%d must not retry in-request (queue only)", code)
		}
	}
}

func TestParseRetryAfter(t *testing.T) {
	now := time.Date(2026, 12, 16, 10, 0, 0, 0, time.UTC)
	cases := []struct {
		in   string
		want time.Duration
	}{
		{"", 0},
		{"30", 30 * time.Second},
		{"0", 0},
		{"-5", 0},
		{"99999", 30 * time.Minute}, // capped
		{"garbage", 0},
		{now.Add(2 * time.Minute).Format(time.RFC1123), 2 * time.Minute},
		{now.Add(-time.Minute).Format(time.RFC1123), 0},
	}
	for _, tc := range cases {
		if got := ParseRetryAfter(tc.in, now); got != tc.want {
			t.Errorf("ParseRetryAfter(%q) = %v, want %v", tc.in, got, tc.want)
		}
	}
}

func TestHTTPStatusErrorMessageShapes(t *testing.T) {
	if got := (&HTTPStatusError{Code: 404, format: 1}).Error(); got != "404" {
		t.Errorf("bare form = %q, want 404 (snapshot waiter string-matches it)", got)
	}
	if got := (&HTTPStatusError{Code: 503}).Error(); got != "failed to send request, got status code 503" {
		t.Errorf("post form = %q", got)
	}
	if got := (&HTTPStatusError{Code: 503, format: 2}).Error(); got != "request failed, got status code 503" {
		t.Errorf("one-shot form = %q", got)
	}
}

// A redacted transport error keeps its classification but never the
// credential-bearing URL.
func TestRedactErrClassifiedAndSanitized(t *testing.T) {
	raw := "https://api.day.app/aBcDeFgHiJkLmNoPqRsTuVwXyZ0123456789"
	err := redactErr(&url.Error{Op: "Post", URL: raw, Err: syscall.ECONNREFUSED}, raw)
	if got := err.Error(); got == "" || strings.Contains(got, "aBcDeFgHiJkLmNoPqRsTuVwXyZ0123456789") {
		t.Errorf("redacted error leaks the key: %q", got)
	}
	class := ClassifyError(err)
	if class.Category != ErrCategoryNetwork || !class.Retryable {
		t.Errorf("class = %+v, want retryable network", class)
	}
}
