package notifier

import (
	"net/http"
	"net/http/httptest"
	"sync/atomic"
	"testing"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/controls"
	"github.com/izerok/frigate-notify-plus/models"
)

// standbySetup installs one disabled webhook profile as the standby
// (webhook#0) backed by a counting test server.
func standbySetup(t *testing.T) *atomic.Int32 {
	t.Helper()
	gateSetup(t)
	var hits atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		hits.Add(1)
		w.WriteHeader(http.StatusOK)
	}))
	t.Cleanup(srv.Close)
	config.ConfigData.Alerts.Webhook = []models.Webhook{{
		AlertCommon: models.AlertCommon{Enabled: false}, // standby-only
		Server:      srv.URL, Method: "POST",
	}}
	config.Internal.Status.Notifications.Webhook = make([]models.NotifierStatus, 1)
	return &hits
}

func stubSender(name string, index int, ok bool, fb *models.FallbackTarget) alertSender {
	return alertSender{name: name, index: index, enabled: true, fallback: fb,
		send: func(models.Event, []byte) DeliveryResult {
			if ok {
				return deliverySuccess()
			}
			return deliveryFailure(name + " is down")
		}}
}

func webhookStandby() *models.FallbackTarget {
	return &models.FallbackTarget{Provider: "webhook", Index: models.IntPtr(0)}
}

func TestFallbackReroutesWhenNothingDelivered(t *testing.T) {
	hits := standbySetup(t)
	senders := []alertSender{stubSender("telegram", 0, false, webhookStandby())}
	got := deliverWithFallback(senders, ledgerEvent("rev-fb1"), nil, true)
	if len(got) != 2 {
		t.Fatalf("deliveries = %+v, want primary failed + standby sent", got)
	}
	if got[0].Status != DeliveryFailed || got[1].Status != DeliverySent {
		t.Fatalf("statuses = %s/%s, want failed/sent", got[0].Status, got[1].Status)
	}
	if got[1].Provider != "webhook" || got[1].FallbackFrom != "telegram#0" {
		t.Errorf("standby delivery = %+v, want webhook rerouted from telegram#0", got[1])
	}
	if got[1].FallbackReason != "provider" {
		t.Errorf("fallback reason = %q, want the classified primary error", got[1].FallbackReason)
	}
	if hits.Load() != 1 {
		t.Errorf("standby hits = %d, want 1", hits.Load())
	}
	if decisionForDeliveries(got) != DecisionPartial {
		t.Errorf("decision = %s, want partial (primary failed, standby sent)", decisionForDeliveries(got))
	}
}

func TestFallbackNeverDuplicatesADeliveredAlert(t *testing.T) {
	hits := standbySetup(t)
	senders := []alertSender{
		stubSender("telegram", 0, false, webhookStandby()),
		stubSender("ntfy", 0, true, nil),
	}
	got := deliverWithFallback(senders, ledgerEvent("rev-fb2"), nil, true)
	if len(got) != 2 || hits.Load() != 0 {
		t.Fatalf("deliveries = %+v hits=%d, want no reroute when another channel delivered", got, hits.Load())
	}
}

func TestFallbackDisallowedForTests(t *testing.T) {
	hits := standbySetup(t)
	senders := []alertSender{stubSender("telegram", 0, false, webhookStandby())}
	got := deliverWithFallback(senders, ledgerEvent("rev-fb3"), nil, false)
	if len(got) != 1 || hits.Load() != 0 {
		t.Fatalf("deliveries = %+v hits=%d, want no reroute when disallowed", got, hits.Load())
	}
}

func TestFallbackSameStandbyReroutesOnce(t *testing.T) {
	hits := standbySetup(t)
	senders := []alertSender{
		stubSender("telegram", 0, false, webhookStandby()),
		stubSender("ntfy", 0, false, webhookStandby()),
	}
	got := deliverWithFallback(senders, ledgerEvent("rev-fb4"), nil, true)
	sent, dup := 0, 0
	for _, d := range got {
		if d.Provider == "webhook" && d.Status == DeliverySent {
			sent++
		}
		if d.Error == ReasonFallbackDuplicate {
			dup++
		}
	}
	if sent != 1 || dup != 1 || hits.Load() != 1 {
		t.Fatalf("deliveries = %+v hits=%d, want one reroute + one duplicate-skip", got, hits.Load())
	}
}

func TestFallbackStandbyAlreadyAttemptedNotRetried(t *testing.T) {
	hits := standbySetup(t)
	senders := []alertSender{
		stubSender("telegram", 0, false, webhookStandby()),
		stubSender("webhook", 0, false, nil), // standby was in the dispatch and failed
	}
	got := deliverWithFallback(senders, ledgerEvent("rev-fb5"), nil, true)
	if hits.Load() != 0 {
		t.Fatalf("standby retried (hits=%d), want no second attempt", hits.Load())
	}
	last := got[len(got)-1]
	if last.Status != DeliverySkipped || last.Error != ReasonFallbackDuplicate {
		t.Fatalf("last delivery = %+v, want skipped fallback_duplicate", last)
	}
}

func TestFallbackChannelSwitchOffBlocksStandby(t *testing.T) {
	hits := standbySetup(t)
	sw, err := controls.CreateSwitch("Standby off", "standby_off",
		controls.Target{Kind: "channel", ID: "webhook#0"})
	if err != nil {
		t.Fatalf("CreateSwitch: %v", err)
	}
	if _, err := controls.SetSwitch(sw.Slug, false, "test"); err != nil {
		t.Fatalf("SetSwitch: %v", err)
	}
	senders := []alertSender{stubSender("telegram", 0, false, webhookStandby())}
	got := deliverWithFallback(senders, ledgerEvent("rev-fb6"), nil, true)
	if hits.Load() != 0 {
		t.Fatalf("reroute fired despite channel switch off (hits=%d)", hits.Load())
	}
	last := got[len(got)-1]
	if last.Status != DeliverySkipped || last.Error != ReasonChannelSwitchOff || last.FallbackFrom != "telegram#0" {
		t.Fatalf("last delivery = %+v, want skipped channel_switch_off from telegram#0", last)
	}
}

func TestFallbackMissingStandbyRecorded(t *testing.T) {
	standbySetup(t)
	fb := &models.FallbackTarget{Provider: "bark", Index: models.IntPtr(3)}
	senders := []alertSender{stubSender("telegram", 0, false, fb)}
	got := deliverWithFallback(senders, ledgerEvent("rev-fb7"), nil, true)
	last := got[len(got)-1]
	if last.Status != DeliverySkipped || last.Error != ReasonFallbackMissing {
		t.Fatalf("last delivery = %+v, want skipped fallback_missing", last)
	}
}
