package apiv1

import (
	"context"
	"encoding/csv"
	"encoding/json"
	"fmt"
	"net/http"
	"strconv"
	"strings"
	"time"

	"github.com/izerok/frigate-notify-plus/notifier"
	"github.com/rs/zerolog/log"
)

// HistoryInput carries the server-side history filters. All are optional;
// with none set the endpoint returns the whole retained history as before.
// from/to are RFC3339 timestamps bounding entry time inclusively.
type HistoryInput struct {
	Camera   string `query:"camera" doc:"Only entries for this camera."`
	Result   string `query:"result" doc:"Only entries with this result: sent, partial, failed, muted or filtered."`
	Reason   string `query:"reason" doc:"Only entries with this ledger reason code (e.g. cooldown, quiet_global, zone_blocked)."`
	Kind     string `query:"kind" doc:"Only entries of this kind: alert, genai_update, escalation, held, trigger, system, summary, test, action, signal."`
	Decision string `query:"decision" doc:"Only entries with this decision: sent, partial, failed, suppressed or held."`
	Channel  string `query:"channel" doc:"Only entries delivered via this provider (e.g. telegram)."`
	Search   string `query:"q" doc:"Case-insensitive substring match over title, summary, description, detail, camera, labels and providers."`
	From     string `query:"from" doc:"Only entries at or after this RFC3339 time."`
	To       string `query:"to" doc:"Only entries at or before this RFC3339 time."`
	Limit    string `query:"limit" doc:"Max entries to return (newest first). Omit for all matches."`
	Offset   string `query:"offset" doc:"Skip this many newest matches first (pagination)."`
}

type HistoryOutput struct {
	Body struct {
		History   []notifier.HistoryEntry `json:"history"`
		Total     int                     `json:"total"`
		Cameras   []string                `json:"cameras"`
		Providers []string                `json:"providers"`
		Reasons   []string                `json:"reasons"`
		Retention int                     `json:"retention"`
	}
}

func (in *HistoryInput) query() (notifier.HistoryQuery, error) {
	q := notifier.HistoryQuery{
		Camera:   in.Camera,
		Result:   in.Result,
		Channel:  in.Channel,
		Search:   in.Search,
		Reason:   in.Reason,
		Kind:     in.Kind,
		Decision: in.Decision,
	}
	switch q.Result {
	case "", notifier.ResultSent, notifier.ResultPartial, notifier.ResultFailed, notifier.ResultMuted, notifier.ResultFiltered:
	default:
		return q, fmt.Errorf("result must be sent, partial, failed, muted or filtered")
	}
	switch q.Decision {
	case "", notifier.DecisionSent, notifier.DecisionPartial, notifier.DecisionFailed, notifier.DecisionSuppressed, notifier.DecisionHeld:
	default:
		return q, fmt.Errorf("decision must be sent, partial, failed, suppressed or held")
	}
	var err error
	if in.From != "" {
		if q.From, err = time.Parse(time.RFC3339, in.From); err != nil {
			return q, fmt.Errorf("from must be an RFC3339 timestamp")
		}
	}
	if in.To != "" {
		if q.To, err = time.Parse(time.RFC3339, in.To); err != nil {
			return q, fmt.Errorf("to must be an RFC3339 timestamp")
		}
	}
	if in.Limit != "" {
		if q.Limit, err = strconv.Atoi(in.Limit); err != nil || q.Limit < 0 {
			return q, fmt.Errorf("limit must be a non-negative integer")
		}
	}
	if in.Offset != "" {
		if q.Offset, err = strconv.Atoi(in.Offset); err != nil || q.Offset < 0 {
			return q, fmt.Errorf("offset must be a non-negative integer")
		}
	}
	return q, nil
}

// GetHistory returns delivery-ledger entries (newest first), filtered and
// paginated server-side: sends, partial deliveries, failures, holds and
// suppressions with their reason codes and gate chains. With a data
// directory set, the ledger is loaded from $DATA_DIR/history.jsonl at
// startup and survives restarts; without one it is in-memory only.
// Retention is alerts.general.ledger_retention.
func GetHistory(ctx context.Context, input *HistoryInput) (*HistoryOutput, error) {
	log.Trace().
		Str("uri", V1_PREFIX+"/history").
		Str("method", "GET").
		Msg("Received API request")

	q, err := input.query()
	if err != nil {
		return nil, err
	}
	page := notifier.QueryHistory(q)
	resp := &HistoryOutput{}
	resp.Body.History = page.Entries
	resp.Body.Total = page.Total
	resp.Body.Cameras = page.Cameras
	resp.Body.Providers = page.Providers
	resp.Body.Reasons = page.Reasons
	resp.Body.Retention = page.Retention
	return resp, nil
}

// LedgerSummaryInput carries the summary window (a Go duration such as
// 24h or 168h; default 24h).
type LedgerSummaryInput struct {
	Window string `query:"window" doc:"Trailing window to count, as a duration like 24h or 168h. Default 24h."`
}

type LedgerSummaryOutput struct {
	Body notifier.LedgerSummary
}

// GetLedgerSummary counts retained ledger entries in the window by
// decision and reason, for the console summary chips.
func GetLedgerSummary(ctx context.Context, input *LedgerSummaryInput) (*LedgerSummaryOutput, error) {
	window := 24 * time.Hour
	if input.Window != "" {
		parsed, err := time.ParseDuration(input.Window)
		if err != nil || parsed <= 0 {
			return nil, fmt.Errorf("window must be a positive duration like 24h")
		}
		window = parsed
	}
	return &LedgerSummaryOutput{Body: notifier.SummarizeLedger(window)}, nil
}

// GetHistoryExport downloads the filtered history as JSON or CSV. Plain
// handler, not huma: it serves a file. Registered on the raw mux. The same
// filter parameters as GET /history apply (limit/offset included); format
// is "json" (default) or "csv".
func GetHistoryExport(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		http.Error(w, "method not allowed", http.StatusMethodNotAllowed)
		return
	}
	params := r.URL.Query()
	input := &HistoryInput{
		Camera:   params.Get("camera"),
		Result:   params.Get("result"),
		Channel:  params.Get("channel"),
		Search:   params.Get("q"),
		Reason:   params.Get("reason"),
		Kind:     params.Get("kind"),
		Decision: params.Get("decision"),
		From:     params.Get("from"),
		To:       params.Get("to"),
		Limit:    params.Get("limit"),
		Offset:   params.Get("offset"),
	}
	q, err := input.query()
	if err != nil {
		http.Error(w, err.Error(), http.StatusBadRequest)
		return
	}
	entries := notifier.QueryHistory(q).Entries
	stamp := time.Now().Format("20060102-150405")
	switch params.Get("format") {
	case "", "json":
		w.Header().Set("Content-Type", "application/json; charset=utf-8")
		w.Header().Set("Content-Disposition", fmt.Sprintf("attachment; filename=\"frigate-notify-history-%s.json\"", stamp))
		enc := json.NewEncoder(w)
		enc.SetIndent("", "  ")
		_ = enc.Encode(entries)
	case "csv":
		w.Header().Set("Content-Type", "text/csv; charset=utf-8")
		w.Header().Set("Content-Disposition", fmt.Sprintf("attachment; filename=\"frigate-notify-history-%s.csv\"", stamp))
		// BOM so spreadsheet apps read the Chinese text as UTF-8.
		_, _ = w.Write([]byte("\ufeff"))
		cw := csv.NewWriter(w)
		_ = cw.Write([]string{"time", "camera", "result", "kind", "decision", "reason_code", "coalesced", "providers", "deliveries", "labels", "genai_title", "genai_summary", "genai_threat", "description", "detail", "event_id", "review_id", "is_genai_update", "is_test"})
		for _, e := range entries {
			var deliveries []string
			for _, d := range e.Deliveries {
				deliveries = append(deliveries, fmt.Sprintf("%s#%d:%s", d.Provider, d.Index, d.Status))
			}
			_ = cw.Write([]string{
				e.Time.Format(time.RFC3339), e.Camera, notifier.ResultOf(e),
				notifier.KindOf(e), notifier.DecisionOf(e), e.ReasonCode,
				strconv.Itoa(e.Coalesced),
				strings.Join(e.Providers, ";"), strings.Join(deliveries, ";"),
				strings.Join(e.Labels, ";"),
				e.GenAITitle, e.GenAISummary, e.GenAIThreat, e.Description, e.Detail,
				e.EventID, e.ReviewID,
				strconv.FormatBool(e.IsGenAIUpdate), strconv.FormatBool(e.IsTest),
			})
		}
		cw.Flush()
	default:
		http.Error(w, "format must be json or csv", http.StatusBadRequest)
	}
}
