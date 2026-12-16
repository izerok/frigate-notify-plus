package models

import "testing"

// Round 6 W1: a channel that fails once and then succeeds must read as
// recovered — LastError clears on success while the cumulative failure
// count and last-failure time stay as the record.
func TestNotifSuccessClearsLastError(t *testing.T) {
	var n NotifierStatus
	n.InitNotifStatus(0, true)
	n.NotifFailure("dial tcp: connection refused")
	if n.LastError == "" || n.Failed != 1 || n.Status != "error" {
		t.Fatalf("after failure: %+v", n)
	}
	n.NotifSuccess()
	if n.LastError != "" {
		t.Errorf("LastError = %q after success, want cleared", n.LastError)
	}
	if n.Status != "ok" || n.Sent != 1 {
		t.Errorf("after success: %+v", n)
	}
	if n.Failed != 1 || n.LastFailure.IsZero() {
		t.Errorf("cumulative failure record lost: %+v", n)
	}
	if !n.LastSuccess.After(n.LastFailure) && !n.LastSuccess.Equal(n.LastFailure) {
		t.Errorf("last success %v before last failure %v", n.LastSuccess, n.LastFailure)
	}
}

// R16: consecutive failures distinguish one blip from a channel
// that is down; success resets the streak, cumulative stays.
func TestNotifConsecutiveFailures(t *testing.T) {
	var n NotifierStatus
	n.InitNotifStatus(0, true)
	n.NotifFailure("http_503")
	n.NotifFailure("http_503")
	n.NotifFailure("network")
	if n.ConsecutiveFailures != 3 || n.Failed != 3 {
		t.Fatalf("streak = %d failed = %d, want 3/3", n.ConsecutiveFailures, n.Failed)
	}
	n.NotifSuccess()
	if n.ConsecutiveFailures != 0 || n.Failed != 3 {
		t.Errorf("after success streak = %d failed = %d, want 0/3", n.ConsecutiveFailures, n.Failed)
	}
	n.NotifFailure("timeout")
	if n.ConsecutiveFailures != 1 {
		t.Errorf("new streak = %d, want 1", n.ConsecutiveFailures)
	}
}
