package notifier

import (
	"errors"
	"regexp"
	"strconv"
	"strings"
	"time"

	"github.com/disgoorg/disgo/rest"
	"maunium.net/go/mautrix"

	"github.com/izerok/frigate-notify-plus/util"
)

// classifyDeliveryError extends util.ClassifyError with the error
// shapes provider libraries return, where the HTTP status is buried
// in a library type or only present in the message text (Telegram).
// The result is the only form of the failure that is stored.
func classifyDeliveryError(err error) util.ErrorClass {
	if err == nil {
		return util.ErrorClass{Category: util.ErrCategoryUnknown}
	}
	// Discord (disgo): the REST error carries the HTTP response.
	var discordErr rest.Error
	if errors.As(err, &discordErr) && discordErr.Response != nil {
		code := discordErr.Response.StatusCode
		return util.ErrorClass{Category: util.ErrCategoryHTTP, HTTPStatus: code,
			Retryable:  util.RetryableHTTPStatus(code),
			RetryAfter: util.ParseRetryAfter(discordErr.Response.Header.Get("Retry-After"), time.Now())}
	}
	// Matrix (mautrix): RespError carries the HTTP status; a zero
	// status with a connection errcode is a transport failure.
	var matrixErr mautrix.RespError
	if errors.As(err, &matrixErr) {
		if matrixErr.StatusCode != 0 {
			return util.ErrorClass{Category: util.ErrCategoryHTTP, HTTPStatus: matrixErr.StatusCode,
				Retryable: util.RetryableHTTPStatus(matrixErr.StatusCode)}
		}
		switch matrixErr.ErrCode {
		case "M_CONNECTION_TIMEOUT":
			return util.ErrorClass{Category: util.ErrCategoryTimeout, Retryable: true}
		case "M_CONNECTION_FAILED", "M_BAD_STATUS":
			return util.ErrorClass{Category: util.ErrCategoryNetwork, Retryable: true}
		}
	}
	if class := util.ClassifyError(err); class.Category != util.ErrCategoryUnknown {
		return class
	}
	// Telegram Bot API errors arrive as text: "Too Many Requests:
	// retry after 12", "Unauthorized", "Bad Request: chat not
	// found", … 429 is transient and carries its delay; the rest
	// are configuration problems a redelivery cannot fix.
	msg := err.Error()
	lower := strings.ToLower(msg)
	switch {
	case strings.Contains(lower, "too many requests"):
		class := util.ErrorClass{Category: util.ErrCategoryHTTP, HTTPStatus: 429, Retryable: true}
		if m := telegramRetryAfterRe.FindStringSubmatch(lower); m != nil {
			if secs, convErr := strconv.Atoi(m[1]); convErr == nil && secs > 0 {
				class.RetryAfter = time.Duration(secs) * time.Second
				if class.RetryAfter > 30*time.Minute {
					class.RetryAfter = 30 * time.Minute
				}
			}
		}
		return class
	case strings.Contains(lower, "unauthorized"),
		strings.Contains(lower, "forbidden"),
		strings.Contains(lower, "bad request"),
		strings.Contains(lower, "chat not found"),
		strings.Contains(lower, "bot was blocked"):
		return util.ErrorClass{Category: util.ErrCategoryProvider}
	case strings.HasPrefix(lower, "pushover:"):
		// Pushover validation / API-status failures are permanent
		// for this payload; transport and HTTP failures were
		// classified above via the wrapped util error.
		return util.ErrorClass{Category: util.ErrCategoryProvider}
	}
	return util.ErrorClass{Category: util.ErrCategoryUnknown}
}

var telegramRetryAfterRe = regexp.MustCompile(`retry after (\d+)`)
