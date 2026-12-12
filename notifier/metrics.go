package notifier

import "sync"

// Delivery metrics counters (v0.3.0 WS-E). Monotonic in-process
// counters fed by the same ledger funnel that records history
// (prependHistory), so the numbers always agree with the delivery
// ledger — including coalesced repeat suppressions, which count once
// per occurrence here even though they share one ledger entry.
// Counters reset on restart, as Prometheus counters may; the scrape
// endpoint renders them only when metrics are enabled in config.

type metricsKey struct {
	decision string
	reason   string
}

type deliveryKey struct {
	provider string
	status   string
}

var (
	metricsMu         sync.Mutex
	metricsByDecision = map[metricsKey]uint64{}
	metricsByDelivery = map[deliveryKey]uint64{}
)

// recordMetrics counts one ledger entry. Called from prependHistory
// for every entry, coalesced repeats included.
func recordMetrics(entry HistoryEntry) {
	decision := DecisionOf(entry)
	metricsMu.Lock()
	defer metricsMu.Unlock()
	metricsByDecision[metricsKey{decision: decision, reason: entry.ReasonCode}]++
	for _, d := range entry.Deliveries {
		metricsByDelivery[deliveryKey{provider: d.Provider, status: d.Status}]++
	}
}

// MetricsSnapshot is a copy of the counters for exposition.
type MetricsSnapshot struct {
	// Notifications counts ledger entries by decision and reason_code
	// (reason empty for sent/held).
	Notifications map[[2]string]uint64
	// Deliveries counts per-profile results by provider and status.
	Deliveries map[[2]string]uint64
}

// SnapshotMetrics returns the current counter values.
func SnapshotMetrics() MetricsSnapshot {
	metricsMu.Lock()
	defer metricsMu.Unlock()
	out := MetricsSnapshot{
		Notifications: make(map[[2]string]uint64, len(metricsByDecision)),
		Deliveries:    make(map[[2]string]uint64, len(metricsByDelivery)),
	}
	for k, v := range metricsByDecision {
		out.Notifications[[2]string{k.decision, k.reason}] = v
	}
	for k, v := range metricsByDelivery {
		out.Deliveries[[2]string{k.provider, k.status}] = v
	}
	return out
}

// ResetMetricsForTest zeroes the counters.
func ResetMetricsForTest() {
	metricsMu.Lock()
	defer metricsMu.Unlock()
	metricsByDecision = map[metricsKey]uint64{}
	metricsByDelivery = map[deliveryKey]uint64{}
}
