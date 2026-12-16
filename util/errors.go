package util

import (
	"context"
	"crypto/x509"
	"errors"
	"fmt"
	"io"
	"net"
	"net/url"
	"strconv"
	"strings"
	"syscall"
	"time"
)

// Delivery error classification (r15 W1). Provider senders return a
// classified outcome so the ledger can store only a category (never a
// raw error string, which can embed a credential-bearing URL) and the
// delivery-retry queue can tell a transient failure worth redelivering
// from a permanent one that would only fail again.
//
// Categories are stable machine strings; the console translates them.
const (
	ErrCategoryNetwork  = "network"
	ErrCategoryTimeout  = "timeout"
	ErrCategoryHTTP     = "http"
	ErrCategoryConfig   = "config"
	ErrCategoryProvider = "provider"
	ErrCategoryUnknown  = "unknown"
)

// ErrorClass is the classified form of a delivery failure.
type ErrorClass struct {
	Category   string
	HTTPStatus int
	Retryable  bool
	// RetryAfter is the server-provided delay (Retry-After header or a
	// provider equivalent), zero when none was given.
	RetryAfter time.Duration
}

// Code is the single sanitized string stored in the ledger / status
// page in place of the raw error text: "http_503", "network", ….
func (c ErrorClass) Code() string {
	if c.Category == ErrCategoryHTTP && c.HTTPStatus != 0 {
		return fmt.Sprintf("http_%d", c.HTTPStatus)
	}
	if c.Category == "" {
		return ErrCategoryUnknown
	}
	return c.Category
}

// HTTPStatusError is a non-2xx HTTP response. Error() preserves the
// historical message shapes callers and tests rely on: the bare code
// for GET ("404", which the snapshot waiter string-matches), the
// "failed to send request" form for POST deliveries, and the
// "request failed" form for one-shot method calls.
type HTTPStatusError struct {
	Code       int
	RetryAfter time.Duration
	format     int // 0 = POST form, 1 = bare code, 2 = one-shot form
}

func (e *HTTPStatusError) Error() string {
	switch e.format {
	case 1:
		return strconv.Itoa(e.Code)
	case 2:
		return fmt.Sprintf("request failed, got status code %v", e.Code)
	default:
		return fmt.Sprintf("failed to send request, got status code %v", e.Code)
	}
}

// Class classifies the status: 408/425/429 and 5xx are transient;
// other 4xx mean the request itself is wrong (bad token, bad chat id,
// malformed payload) and redelivering it unchanged cannot succeed.
func (e *HTTPStatusError) Class() ErrorClass {
	return ErrorClass{
		Category:   ErrCategoryHTTP,
		HTTPStatus: e.Code,
		Retryable:  RetryableHTTPStatus(e.Code),
		RetryAfter: e.RetryAfter,
	}
}

// RetryableHTTPStatus reports whether redelivering after a delay can
// plausibly succeed for this status.
func RetryableHTTPStatus(code int) bool {
	switch code {
	case 408, 425, 429:
		return true
	}
	return code >= 500 && code <= 599
}

// StatusRetryInRequest reports whether the in-request retry loop may
// resend after this status. It is deliberately narrower than
// RetryableHTTPStatus: 500/502 can mean the receiver accepted the
// message and then failed downstream, so resending inside the same
// dispatch risks a duplicate; those go to the (opt-in) redelivery
// queue instead, where the delay and the ledger make the extra copy
// visible. 429/503/504 mean "not accepted, try later".
func StatusRetryInRequest(code int) bool {
	switch code {
	case 429, 503, 504:
		return true
	}
	return false
}

// ParseRetryAfter parses a Retry-After header value (delta-seconds or
// HTTP-date) relative to now. The result is capped at 30 minutes: a
// longer server ask outlives the redelivery queue's usefulness, and
// the queue TTL drops the entry before then anyway. Unparseable or
// past values yield zero.
func ParseRetryAfter(v string, now time.Time) time.Duration {
	v = strings.TrimSpace(v)
	if v == "" {
		return 0
	}
	var d time.Duration
	if secs, err := strconv.Atoi(v); err == nil {
		if secs <= 0 {
			return 0
		}
		d = time.Duration(secs) * time.Second
	} else if t, err := time.Parse(time.RFC1123, v); err == nil {
		d = t.Sub(now)
		if d <= 0 {
			return 0
		}
	} else {
		return 0
	}
	if d > 30*time.Minute {
		d = 30 * time.Minute
	}
	return d
}

// classifiedError carries a precomputed class alongside a redacted
// message. redactErr wraps transport errors in it so classification
// survives redaction without keeping the credential-bearing original
// reachable from the returned error.
type classifiedError struct {
	msg   string
	class ErrorClass
}

func (e *classifiedError) Error() string          { return e.msg }
func (e *classifiedError) ErrorClass() ErrorClass { return e.class }

// ClassifyError folds any delivery error into its ErrorClass. It never
// inspects the message for secrets and its result is safe to store.
func ClassifyError(err error) ErrorClass {
	if err == nil {
		return ErrorClass{Category: ErrCategoryUnknown}
	}
	var statusErr *HTTPStatusError
	if errors.As(err, &statusErr) {
		return statusErr.Class()
	}
	var classified interface{ ErrorClass() ErrorClass }
	if errors.As(err, &classified) {
		return classified.ErrorClass()
	}
	// TLS verification failures are configuration problems (wrong
	// ignoressl, expired cert): redelivering unchanged cannot fix them.
	var certInvalid x509.CertificateInvalidError
	var hostErr x509.HostnameError
	var unknownAuth x509.UnknownAuthorityError
	if errors.As(err, &certInvalid) || errors.As(err, &hostErr) || errors.As(err, &unknownAuth) {
		return ErrorClass{Category: ErrCategoryConfig}
	}
	if errors.Is(err, context.DeadlineExceeded) {
		return ErrorClass{Category: ErrCategoryTimeout, Retryable: true}
	}
	var urlErr *url.Error
	if errors.As(err, &urlErr) {
		if urlErr.Op == "parse" {
			return ErrorClass{Category: ErrCategoryConfig}
		}
		if urlErr.Timeout() {
			return ErrorClass{Category: ErrCategoryTimeout, Retryable: true}
		}
	}
	var netErr net.Error
	if errors.As(err, &netErr) && netErr.Timeout() {
		return ErrorClass{Category: ErrCategoryTimeout, Retryable: true}
	}
	var dnsErr *net.DNSError
	if errors.As(err, &dnsErr) {
		// A name that does not resolve may be a typo (permanent) or a
		// DNS outage (transient); the queue's TTL bounds the cost of
		// treating it as transient.
		return ErrorClass{Category: ErrCategoryNetwork, Retryable: true}
	}
	if errors.Is(err, syscall.ECONNREFUSED) || errors.Is(err, syscall.ECONNRESET) ||
		errors.Is(err, syscall.ECONNABORTED) || errors.Is(err, syscall.EPIPE) ||
		errors.Is(err, syscall.ETIMEDOUT) || errors.Is(err, io.EOF) ||
		errors.Is(err, io.ErrUnexpectedEOF) {
		return ErrorClass{Category: ErrCategoryNetwork, Retryable: true}
	}
	// Transport errors that survived wrapping as plain text (the
	// redacted forms, library clients): match the stable fragments
	// Go's net stack produces. Anything else is unknown and NOT
	// retryable — when in doubt, do not risk a duplicate.
	msg := err.Error()
	lower := strings.ToLower(msg)
	switch {
	case strings.Contains(lower, "timeout") || strings.Contains(lower, "deadline exceeded"):
		return ErrorClass{Category: ErrCategoryTimeout, Retryable: true}
	case strings.Contains(lower, "connection refused"),
		strings.Contains(lower, "connection reset"),
		strings.Contains(lower, "connection aborted"),
		strings.Contains(lower, "broken pipe"),
		strings.Contains(lower, "no such host"),
		strings.Contains(lower, "network is unreachable"),
		strings.Contains(lower, "i/o timeout"),
		strings.Contains(lower, "eof"),
		strings.Contains(lower, "server closed"),
		strings.Contains(lower, "tls handshake"):
		return ErrorClass{Category: ErrCategoryNetwork, Retryable: true}
	case strings.Contains(lower, "certificate"):
		return ErrorClass{Category: ErrCategoryConfig}
	}
	return ErrorClass{Category: ErrCategoryUnknown}
}
