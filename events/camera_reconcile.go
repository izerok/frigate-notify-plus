// Camera reconciliation: per-camera switches mirror Frigate's camera
// list, but the only prune trigger used to be the console's
// GET /api/v1/frigate_meta — a camera Frigate stopped reporting stayed in
// switches.json (and therefore in the HomeKit bridge, which rebuilds from
// the store on every start) until somebody opened the console. This
// reconciler runs server-side instead: shortly after startup and then
// every 15 minutes it re-reads Frigate's camera list and prunes switches
// for cameras that are gone. It reads config.ConfigData live on every
// tick, so a config PUT takes effect without a restart (same pattern as
// the GenAI scheduler).
//
// Safety: a failed fetch, an unparsable response, or an empty camera list
// never prunes anything — a Frigate outage must not wipe the switches.
// A camera removed while the service is down is pruned on the first
// successful tick after startup; a camera the user deleted by hand stays
// deleted unless Frigate still reports it and it sends an event, which
// re-creates its switch (EnsureCameraSwitch).
package events

import (
	"encoding/json"
	"strings"
	"time"

	"github.com/rs/zerolog/log"

	"github.com/izerok/frigate-notify-plus/config"
	"github.com/izerok/frigate-notify-plus/controls"
	"github.com/izerok/frigate-notify-plus/util"
)

// cameraReconcileInterval is how often the live Frigate camera list is
// re-read for pruning. Frigate cameras change rarely; 15 minutes is
// plenty, and the first run happens shortly after startup.
const cameraReconcileInterval = 15 * time.Minute

// cameraReconcileInitialDelay gives Frigate time to be reachable after
// the service starts (and the config time to be loaded) before the first
// prune attempt.
const cameraReconcileInitialDelay = 30 * time.Second

// StartCameraReconciler starts the background camera reconciler. It runs
// for the lifetime of the process (like the GenAI scheduler); there is no
// stop path because the service never stops reconciling while it runs.
func StartCameraReconciler() {
	go func() {
		time.Sleep(cameraReconcileInitialDelay)
		reconcileCameras()
		ticker := time.NewTicker(cameraReconcileInterval)
		for range ticker.C {
			reconcileCameras()
		}
	}()
}

// reconcileCameras fetches the live Frigate camera list and prunes
// per-camera switches for cameras Frigate no longer reports. Any failure
// (no server configured, unreachable, unparsable, empty list) skips the
// prune and only logs: pruning must only ever follow a positively
// observed camera list.
func reconcileCameras() {
	server := strings.TrimSuffix(strings.TrimSpace(config.ConfigData.Frigate.Server), "/")
	if server == "" {
		return
	}
	known, err := fetchFrigateCameras(server, config.ConfigData.Frigate.Insecure, config.ConfigData.Frigate.Headers...)
	if err != nil {
		log.Warn().Err(err).Msg("Camera reconcile: unable to read Frigate camera list, skipping prune")
		return
	}
	if len(known) == 0 {
		log.Warn().Msg("Camera reconcile: Frigate reported no cameras, skipping prune")
		return
	}
	if pruned := controls.PruneCameraSwitches(known); len(pruned) > 0 {
		log.Info().Strs("cameras", pruned).Msg("Camera reconcile: pruned switches for cameras Frigate no longer reports")
	}
}

// frigateConfigCameras is the subset of Frigate's /api/config response
// the reconciler needs: the cameras map keys are the camera ids.
type frigateConfigCameras struct {
	Cameras map[string]json.RawMessage `json:"cameras"`
}

// fetchFrigateCameras returns the camera ids Frigate's /api/config
// currently reports. A fetch or parse failure returns an error; a
// successful response with no cameras returns an empty (non-nil) slice
// and no error, so the caller can tell "observed empty" from "failed".
func fetchFrigateCameras(server string, insecure bool, headers ...map[string]string) ([]string, error) {
	body, err := util.HTTPGet(server+"/api/config", insecure, "", headers...)
	if err != nil {
		return nil, err
	}
	var cfg frigateConfigCameras
	if err := json.Unmarshal(body, &cfg); err != nil {
		return nil, err
	}
	known := make([]string, 0, len(cfg.Cameras))
	for name := range cfg.Cameras {
		known = append(known, name)
	}
	return known, nil
}
