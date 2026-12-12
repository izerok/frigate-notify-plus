package config

import (
	"testing"

	"github.com/izerok/frigate-notify-plus/models"
)

// TestLedgerRetentionMigration: ledger_retention defaults to 2000, a
// legacy history_retention becomes its initial value, and an explicit
// ledger_retention wins. Old configs load unchanged.
func TestLedgerRetentionMigration(t *testing.T) {
	var c Config
	c.normalizePointerDefaults()
	if got := models.DerefInt(c.Alerts.General.LedgerRetention, 0); got != 2000 {
		t.Errorf("neither set: ledger_retention = %d, want 2000", got)
	}

	c = Config{}
	c.Alerts.General.HistoryRetention = models.IntPtr(500)
	c.normalizePointerDefaults()
	if got := models.DerefInt(c.Alerts.General.LedgerRetention, 0); got != 500 {
		t.Errorf("legacy only: ledger_retention = %d, want 500", got)
	}

	c = Config{}
	c.Alerts.General.HistoryRetention = models.IntPtr(500)
	c.Alerts.General.LedgerRetention = models.IntPtr(3000)
	c.normalizePointerDefaults()
	if got := models.DerefInt(c.Alerts.General.LedgerRetention, 0); got != 3000 {
		t.Errorf("both set: ledger_retention = %d, want 3000", got)
	}

	c = Config{}
	c.Alerts.General.LedgerRetention = models.IntPtr(50)
	if errs := c.validateHistoryStats(); len(errs) != 1 {
		t.Errorf("below range: errs = %v, want 1", errs)
	}
	c.Alerts.General.LedgerRetention = models.IntPtr(20001)
	if errs := c.validateHistoryStats(); len(errs) != 1 {
		t.Errorf("above range: errs = %v, want 1", errs)
	}
	c.Alerts.General.LedgerRetention = models.IntPtr(20000)
	if errs := c.validateHistoryStats(); len(errs) != 0 {
		t.Errorf("at max: errs = %v, want none", errs)
	}
}
