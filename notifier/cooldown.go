package notifier

import (
	"sync"
	"time"

	"github.com/izerok/frigate-notify-plus/models"
)

// cooldownTracker reserves a notification slot atomically across concurrent alerts.
// History is kept in memory and resets when the application restarts.
type cooldownTracker struct {
	mu         sync.Mutex
	lastGlobal time.Time
	lastCamera map[string]time.Time
}

var notificationCooldown cooldownTracker

func (c *cooldownTracker) allow(camera string, settings models.General) bool {
	c.mu.Lock()
	defer c.mu.Unlock()
	return c.allowAt(camera, settings, time.Now())
}

// allowAt requires the caller to hold mu; the explicit time also allows deterministic tests.
func (c *cooldownTracker) allowAt(camera string, settings models.General, now time.Time) bool {
	if settings.Cooldown > 0 && !c.lastGlobal.IsZero() && now.Sub(c.lastGlobal).Seconds() < float64(settings.Cooldown) {
		return false
	}
	last := c.lastCamera[camera]
	if cooldown := settings.CameraCooldown[camera]; cooldown > 0 && !last.IsZero() && now.Sub(last).Seconds() < float64(cooldown) {
		return false
	}
	if c.lastCamera == nil {
		c.lastCamera = make(map[string]time.Time)
	}
	c.lastGlobal = now
	c.lastCamera[camera] = now
	return true
}

// cooldownReservation is one stamped slot plus the stamps it replaced,
// so a later gate that folds the alert (visit merge) can hand the slot
// back: a folded repeat must not block another camera's genuine first
// ring. Release only restores stamps nobody else has overwritten.
type cooldownReservation struct {
	camera     string
	stamp      time.Time
	prevGlobal time.Time
	prevCamera time.Time
	held       bool
}

// reserve is allow() plus a releasable reservation.
func (c *cooldownTracker) reserve(camera string, settings models.General) (bool, cooldownReservation) {
	c.mu.Lock()
	defer c.mu.Unlock()
	now := time.Now()
	prevGlobal, prevCamera := c.lastGlobal, c.lastCamera[camera]
	if !c.allowAt(camera, settings, now) {
		return false, cooldownReservation{}
	}
	return true, cooldownReservation{camera: camera, stamp: now,
		prevGlobal: prevGlobal, prevCamera: prevCamera, held: true}
}

// release hands a reservation back if its stamps are still current.
func (c *cooldownTracker) release(r cooldownReservation) {
	if !r.held {
		return
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.lastGlobal.Equal(r.stamp) {
		c.lastGlobal = r.prevGlobal
	}
	if c.lastCamera[r.camera].Equal(r.stamp) {
		if r.prevCamera.IsZero() {
			delete(c.lastCamera, r.camera)
		} else {
			c.lastCamera[r.camera] = r.prevCamera
		}
	}
}
