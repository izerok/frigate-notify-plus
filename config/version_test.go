package config

import (
	"regexp"
	"testing"
)

func TestAppVersionFormat(t *testing.T) {
	if !regexp.MustCompile(`^v\d+\.\d+\.\d+$`).MatchString(Version) {
		t.Fatalf("Version = %q, want vX.Y.Z", Version)
	}
	if Internal.AppVersion != Version {
		t.Fatalf("Internal.AppVersion = %q, want Version %q", Internal.AppVersion, Version)
	}
}
