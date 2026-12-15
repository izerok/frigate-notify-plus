package config

import (
	"testing"

	"github.com/izerok/frigate-notify-plus/models"
)

// Round 7 W1 (audit C C1): the wizard used to store the prefilled
// host:port MQTT address verbatim in frigate.mqtt.server, so the dial
// address became tcp://host:1883:1883. Normalization splits a stored
// embedded port back into the port field on every load/save path.
func TestNormalizeMQTTServer(t *testing.T) {
	cases := []struct {
		name       string
		server     string
		port       int
		wantServer string
		wantPort   int
	}{
		{"wizard stock value", "192.0.2.10:1883", 1883, "192.0.2.10", 1883},
		{"embedded nonstandard port wins", "192.0.2.10:8883", 1883, "192.0.2.10", 8883},
		{"hostname with port, no port field", "mqtt.local:1884", 0, "mqtt.local", 1884},
		{"plain host untouched", "192.0.2.10", 1883, "192.0.2.10", 1883},
		{"plain hostname untouched", "mqtt.local", 8883, "mqtt.local", 8883},
		{"scheme and trailing slash stripped", "tcp://192.0.2.10:1883/", 1883, "192.0.2.10", 1883},
		{"bracketed ipv6 with port", "[2001:db8::1]:8883", 1883, "[2001:db8::1]", 8883},
		{"bare ipv6 gains brackets", "2001:db8::1", 1883, "[2001:db8::1]", 1883},
		{"empty stays empty", "", 1883, "", 1883},
		{"spaces trimmed", "  192.0.2.10:1883  ", 1883, "192.0.2.10", 1883},
		{"invalid embedded port left for validation", "192.0.2.10:abc", 1883, "192.0.2.10:abc", 1883},
		{"out of range embedded port left for validation", "192.0.2.10:99999", 1883, "192.0.2.10:99999", 1883},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			c := Config{Frigate: models.Frigate{MQTT: models.MQTT{Server: tc.server, Port: tc.port}}}
			c.normalizeMQTTServer()
			if c.Frigate.MQTT.Server != tc.wantServer || c.Frigate.MQTT.Port != tc.wantPort {
				t.Errorf("normalize(%q, %d) = (%q, %d), want (%q, %d)",
					tc.server, tc.port, c.Frigate.MQTT.Server, c.Frigate.MQTT.Port, tc.wantServer, tc.wantPort)
			}
			// Idempotent: a second pass changes nothing.
			c.normalizeMQTTServer()
			if c.Frigate.MQTT.Server != tc.wantServer || c.Frigate.MQTT.Port != tc.wantPort {
				t.Errorf("second normalize changed (%q, %d)", c.Frigate.MQTT.Server, c.Frigate.MQTT.Port)
			}
		})
	}
}

func TestValidateMQTTRejectsEmbeddedInvalidPort(t *testing.T) {
	c := Config{Frigate: models.Frigate{MQTT: models.MQTT{Enabled: true, Server: "192.0.2.10:abc", Port: 1883}}}
	c.normalizeMQTTServer()
	if errs := c.validateMQTT(); len(errs) == 0 {
		t.Error("expected a validation error naming frigate.mqtt.port")
	}
	c2 := Config{Frigate: models.Frigate{MQTT: models.MQTT{Enabled: true, Server: "192.0.2.10:8883", Port: 1883}}}
	c2.normalizeMQTTServer()
	if errs := c2.validateMQTT(); len(errs) != 0 {
		t.Errorf("stock host:port value must validate clean after normalization, got %v", errs)
	}
	if c2.Frigate.MQTT.Server != "192.0.2.10" || c2.Frigate.MQTT.Port != 8883 {
		t.Errorf("got (%q, %d), want (192.0.2.10, 8883)", c2.Frigate.MQTT.Server, c2.Frigate.MQTT.Port)
	}
}
