package config

import "github.com/izerok/frigate-notify-plus/models"

var Internal models.InternalConfig

// Version is the single source of truth for the app version. Release
// builds inject the tag via -ldflags "-X .../config.Version=vX.Y.Z"
// (Dockerfile ARG VERSION, GoReleaser {{.Tag}}); the literal below is
// the fallback for plain `go build` and MUST be bumped in the same
// commit that prepares a release — scripts/check-version.sh gates the
// release workflows on tag == fallback, after v0.14.0 shipped a binary
// that reported v0.13.0 in the version API, diagnostics bundle, update
// check, backup manifest, metrics and HomeKit firmware version.
var Version = "v0.16.0"

func init() {
	Internal.Status.Notifications.Enabled = true
	Internal.AppVersion = Version
	Internal.Status.Health = "n/a"
	Internal.Status.API = "n/a"
	Internal.Status.Frigate.API = "n/a"
	Internal.Status.Frigate.MQTT = "n/a"
	Internal.Status.Monitor = "n/a"
}
