package util

import (
	"errors"
	"net/http"
	"net/http/httptest"
	"sync"
	"sync/atomic"
	"testing"
	"time"
)

// retryTestSetup pins the retry seams: sleeps are recorded, not
// performed, and jitter is identity so delays are exact.
func retryTestSetup(t *testing.T, enabled bool) *[]time.Duration {
	t.Helper()
	oldEnabled, oldTimeout, oldAttempts := StatusRetryEnabled, HTTPTimeout, HTTPMaxAttempts
	oldSleep, oldJitter := httpSleepFn, httpJitterFn
	StatusRetryEnabled = enabled
	HTTPTimeout = 5
	HTTPMaxAttempts = 6
	var mu sync.Mutex
	delays := &[]time.Duration{}
	httpSleepFn = func(d time.Duration) {
		mu.Lock()
		*delays = append(*delays, d)
		mu.Unlock()
	}
	httpJitterFn = func(d time.Duration) time.Duration { return d }
	t.Cleanup(func() {
		StatusRetryEnabled, HTTPTimeout, HTTPMaxAttempts = oldEnabled, oldTimeout, oldAttempts
		httpSleepFn, httpJitterFn = oldSleep, oldJitter
	})
	return delays
}

func statusServer(t *testing.T, statuses []int, retryAfter string) (*httptest.Server, *atomic.Int32) {
	t.Helper()
	var hits atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		n := int(hits.Add(1)) - 1
		code := statuses[len(statuses)-1]
		if n < len(statuses) {
			code = statuses[n]
		}
		if retryAfter != "" {
			w.Header().Set("Retry-After", retryAfter)
		}
		w.WriteHeader(code)
		w.Write([]byte(`{"ok":true}`))
	}))
	t.Cleanup(srv.Close)
	return srv, &hits
}

// With the toggle off, a 503 is a single attempt — byte-identical
// behaviour to before the redelivery queue existed.
func TestStatusRetryOffByDefault(t *testing.T) {
	delays := retryTestSetup(t, false)
	srv, hits := statusServer(t, []int{503, 200}, "")
	if _, err := HTTPPostProxied(srv.URL, false, "direct", []byte("{}"), ""); err == nil {
		t.Fatal("expected 503 to fail")
	}
	if hits.Load() != 1 || len(*delays) != 0 {
		t.Errorf("hits=%d delays=%v, want 1 hit and no retry", hits.Load(), *delays)
	}
}

func TestStatusRetryRecoversFrom503(t *testing.T) {
	delays := retryTestSetup(t, true)
	srv, hits := statusServer(t, []int{503, 503, 200}, "")
	body, err := HTTPPostProxied(srv.URL, false, "direct", []byte("{}"), "")
	if err != nil {
		t.Fatalf("expected recovery, got %v", err)
	}
	if string(body) != `{"ok":true}` || hits.Load() != 3 {
		t.Errorf("body=%s hits=%d, want ok after 3 attempts", body, hits.Load())
	}
	want := []time.Duration{time.Second, 2 * time.Second}
	if len(*delays) != 2 || (*delays)[0] != want[0] || (*delays)[1] != want[1] {
		t.Errorf("delays=%v, want exponential %v", *delays, want)
	}
}

// 500/502 may mean "accepted then failed downstream": no in-request
// resend even with the toggle on (the queue handles them later).
func TestStatusRetrySkips500(t *testing.T) {
	retryTestSetup(t, true)
	srv, hits := statusServer(t, []int{500, 200}, "")
	_, err := HTTPPostProxied(srv.URL, false, "direct", []byte("{}"), "")
	if err == nil {
		t.Fatal("expected 500 to fail")
	}
	var statusErr *HTTPStatusError
	if !errors.As(err, &statusErr) || statusErr.Code != 500 {
		t.Errorf("err=%v, want typed HTTP 500", err)
	}
	if hits.Load() != 1 {
		t.Errorf("hits=%d, want exactly 1", hits.Load())
	}
}

func TestStatusRetryHonoursRetryAfter(t *testing.T) {
	delays := retryTestSetup(t, true)
	srv, hits := statusServer(t, []int{429, 200}, "7")
	if _, err := HTTPPostProxied(srv.URL, false, "direct", []byte("{}"), ""); err != nil {
		t.Fatalf("expected recovery after Retry-After, got %v", err)
	}
	if hits.Load() != 2 || len(*delays) != 1 || (*delays)[0] != 7*time.Second {
		t.Errorf("hits=%d delays=%v, want 2 hits and one 7s wait", hits.Load(), *delays)
	}
}

// A Retry-After beyond the in-request cap is not waited out inside
// the dispatch; the failure returns (classified, with the delay)
// for the redelivery queue.
func TestStatusRetryLongRetryAfterDefersToQueue(t *testing.T) {
	delays := retryTestSetup(t, true)
	srv, hits := statusServer(t, []int{429, 200}, "3600")
	_, err := HTTPPostProxied(srv.URL, false, "direct", []byte("{}"), "")
	if err == nil {
		t.Fatal("expected failure to defer to the queue")
	}
	class := ClassifyError(err)
	if !class.Retryable || class.HTTPStatus != 429 || class.RetryAfter != 30*time.Minute {
		t.Errorf("class=%+v, want retryable 429 with capped Retry-After", class)
	}
	if hits.Load() != 1 || len(*delays) != 0 {
		t.Errorf("hits=%d delays=%v, want no in-request retry", hits.Load(), *delays)
	}
}

// Transport-error retries keep the historical fixed 2s with the
// toggle off, and back off exponentially with it on.
func TestTransportRetryDelays(t *testing.T) {
	for _, enabled := range []bool{false, true} {
		delays := retryTestSetup(t, enabled)
		var hits atomic.Int32
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if hits.Add(1) <= 2 {
				conn, _, err := w.(http.Hijacker).Hijack()
				if err == nil {
					conn.Close()
				}
				return
			}
			w.Write([]byte("ok"))
		}))
		_, err := HTTPPostProxied(srv.URL, false, "direct", []byte("{}"), "")
		srv.Close()
		if err != nil {
			t.Fatalf("enabled=%v: expected recovery, got %v", enabled, err)
		}
		want := []time.Duration{2 * time.Second, 2 * time.Second}
		if enabled {
			want = []time.Duration{time.Second, 2 * time.Second}
		}
		if len(*delays) != 2 || (*delays)[0] != want[0] || (*delays)[1] != want[1] {
			t.Errorf("enabled=%v delays=%v, want %v", enabled, *delays, want)
		}
	}
}

// The one-shot sender (Pushover) never status-retries.
func TestOnceNeverStatusRetries(t *testing.T) {
	retryTestSetup(t, true)
	srv, hits := statusServer(t, []int{503, 200}, "")
	if _, err := HTTPPostProxiedOnce(srv.URL, false, "direct", []byte("{}"), ""); err == nil {
		t.Fatal("expected 503 to fail")
	}
	if hits.Load() != 1 {
		t.Errorf("hits=%d, want exactly 1", hits.Load())
	}
}
