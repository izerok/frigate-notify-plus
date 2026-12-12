package apiv1

import (
	"fmt"
	"net/http"
	"sort"
	"strings"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/notifier"
)

// Prometheus metrics (v0.3.0 WS-E): hand-written text exposition, no
// client library. Default off (alerts.general.metrics_enabled); when
// off the endpoint is a plain 404. When the console password is on,
// /metrics requires it like the API (auth.Middleware). No camera label
// by default — cardinality stays bounded by decisions, reasons and
// providers.

func GetMetrics(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		http.Error(w, "method not allowed", http.StatusMethodNotAllowed)
		return
	}
	if !config.ConfigData.Alerts.General.MetricsOn() {
		http.NotFound(w, r)
		return
	}
	w.Header().Set("Content-Type", "text/plain; version=0.0.4; charset=utf-8")
	_, _ = w.Write([]byte(RenderMetrics()))
}

// RenderMetrics builds the exposition body. Split out for tests.
func RenderMetrics() string {
	snap := notifier.SnapshotMetrics()
	var b strings.Builder

	b.WriteString("# HELP fn_notifications_total Ledger entries by decision and reason_code.\n")
	b.WriteString("# TYPE fn_notifications_total counter\n")
	for _, k := range sortedKeys(snap.Notifications) {
		fmt.Fprintf(&b, "fn_notifications_total{decision=%q,reason=%q} %d\n",
			k[0], k[1], snap.Notifications[k])
	}

	b.WriteString("# HELP fn_suppressed_total Suppressed ledger entries by reason_code.\n")
	b.WriteString("# TYPE fn_suppressed_total counter\n")
	for _, k := range sortedKeys(snap.Notifications) {
		if k[0] == notifier.DecisionSuppressed {
			fmt.Fprintf(&b, "fn_suppressed_total{reason=%q} %d\n", k[1], snap.Notifications[k])
		}
	}

	b.WriteString("# HELP fn_deliveries_total Per-profile delivery results by provider and status.\n")
	b.WriteString("# TYPE fn_deliveries_total counter\n")
	for _, k := range sortedKeys(snap.Deliveries) {
		fmt.Fprintf(&b, "fn_deliveries_total{provider=%q,status=%q} %d\n",
			k[0], k[1], snap.Deliveries[k])
	}

	frigateUp := 0
	if config.Internal.Status.Frigate.API == "ok" {
		frigateUp = 1
	}
	mqttUp := 0
	if config.Internal.Status.Frigate.MQTT == "ok" {
		mqttUp = 1
	}
	b.WriteString("# HELP fn_frigate_up Whether the Frigate API last answered ok (1) or not (0).\n")
	b.WriteString("# TYPE fn_frigate_up gauge\n")
	fmt.Fprintf(&b, "fn_frigate_up %d\n", frigateUp)
	b.WriteString("# HELP fn_mqtt_up Whether the MQTT connection is up (1) or not (0).\n")
	b.WriteString("# TYPE fn_mqtt_up gauge\n")
	fmt.Fprintf(&b, "fn_mqtt_up %d\n", mqttUp)
	b.WriteString("# HELP fn_build_info Build information.\n")
	b.WriteString("# TYPE fn_build_info gauge\n")
	fmt.Fprintf(&b, "fn_build_info{version=%q} 1\n", config.Internal.AppVersion)
	return b.String()
}

func sortedKeys(m map[[2]string]uint64) [][2]string {
	keys := make([][2]string, 0, len(m))
	for k := range m {
		keys = append(keys, k)
	}
	sort.Slice(keys, func(i, j int) bool {
		if keys[i][0] != keys[j][0] {
			return keys[i][0] < keys[j][0]
		}
		return keys[i][1] < keys[j][1]
	})
	return keys
}
