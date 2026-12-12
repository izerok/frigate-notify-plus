package apiv1

import (
	"context"
	"fmt"
	"net"
	"strings"
	"sync"
	"time"
	"unicode/utf8"

	"github.com/danielgtaylor/huma/v2"
	"github.com/rs/zerolog/log"

	"github.com/izerok/frigate-notify-plus/notifier"
)

// Ask the notifications (v0.4.0 WS-C): POST /api/v1/ask runs a
// structured ledger query (always available, deterministic) and,
// only when use_genai is set, a manually triggered GenAI answer
// grounded in the matched ledger entries. GenAI failures degrade to
// the structured result with a genai_error code instead of failing
// the request. The GenAI mode is rate-limited per client IP so a
// stuck finger cannot burn the provider; structured queries are not
// limited.

const (
	askGenAIRateLimit  = 10 // GenAI asks per minute per IP
	askGenAIRateWindow = time.Minute
	askMaxQuestionLen  = 2000 // runes
)

var (
	askRateMu   sync.Mutex
	askRateHits = map[string][]time.Time{}
)

// askRateLimited records one GenAI ask attempt for ip and reports
// whether the per-IP budget for the trailing minute is spent.
func askRateLimited(ip string, now time.Time) bool {
	askRateMu.Lock()
	defer askRateMu.Unlock()
	cutoff := now.Add(-askGenAIRateWindow)
	hits := askRateHits[ip][:0]
	for _, at := range askRateHits[ip] {
		if at.After(cutoff) {
			hits = append(hits, at)
		}
	}
	if len(hits) >= askGenAIRateLimit {
		askRateHits[ip] = hits
		return true
	}
	askRateHits[ip] = append(hits, now)
	if len(askRateHits) > 1024 {
		for k, v := range askRateHits {
			if len(v) == 0 || v[len(v)-1].Before(cutoff) {
				delete(askRateHits, k)
			}
		}
	}
	return false
}

// askClientIPKey carries the client IP from the route middleware
// (huma handlers only see context.Context) into PostAsk.
type askClientIPKey struct{}

// askIPMiddleware stashes the request's remote IP in the context.
func askIPMiddleware(ctx huma.Context, next func(huma.Context)) {
	ip, _, err := net.SplitHostPort(ctx.RemoteAddr())
	if err != nil {
		ip = ctx.RemoteAddr()
	}
	next(huma.WithValue(ctx, askClientIPKey{}, ip))
}

type AskInput struct {
	Body notifier.AskRequest
}

type AskOutput struct {
	Body notifier.AskResult
}

// PostAsk answers one ask-the-notifications query. Filters reuse the
// history endpoint's validation (result/decision enums, RFC3339
// from/to). The response always carries the structured facts and
// evidence entries; answer/source/genai_error describe the optional
// GenAI layer on top.
func PostAsk(ctx context.Context, input *AskInput) (*AskOutput, error) {
	log.Trace().
		Str("uri", V1_PREFIX+"/ask").
		Str("method", "POST").
		Msg("Received API request")

	req := input.Body
	if utf8.RuneCountInString(req.Question) > askMaxQuestionLen {
		return nil, huma.Error422UnprocessableEntity(
			fmt.Sprintf("question must be at most %d characters", askMaxQuestionLen))
	}
	switch req.Lang {
	case "", "zh", "en":
	default:
		return nil, huma.Error422UnprocessableEntity("lang must be zh or en")
	}
	hi := &HistoryInput{
		Camera:   req.Filters.Camera,
		Result:   req.Filters.Result,
		Channel:  req.Filters.Channel,
		Search:   req.Filters.Search,
		Reason:   req.Filters.Reason,
		Kind:     req.Filters.Kind,
		Decision: req.Filters.Decision,
		From:     req.Filters.From,
		To:       req.Filters.To,
	}
	q, err := hi.query()
	if err != nil {
		return nil, huma.Error422UnprocessableEntity(err.Error())
	}
	if !q.From.IsZero() && !q.To.IsZero() && q.From.After(q.To) {
		return nil, huma.Error422UnprocessableEntity("from must not be after to")
	}

	// Rate-limit only attempts that would actually reach the GenAI
	// provider; a disabled switch degrades without spending budget.
	rateLimited := false
	if req.UseGenAI && notifier.AskGenAIAvailable() {
		ip, _ := ctx.Value(askClientIPKey{}).(string)
		if strings.TrimSpace(ip) == "" {
			ip = "unknown"
		}
		rateLimited = askRateLimited(ip, time.Now())
	}
	if rateLimited {
		req.UseGenAI = false
	}
	res := notifier.AskNotifications(req, q)
	if rateLimited {
		res.GenAIError = notifier.AskErrRateLimited
	}
	return &AskOutput{Body: res}, nil
}
