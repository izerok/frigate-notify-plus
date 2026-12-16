package config

import "github.com/izerok/frigate-notify-plus/models"

// Default config values
var DefaultConfig Config = Config{
	App: models.App{
		Mode: "reviews",
		API: models.API{
			// Enabled by default in this fork: the Web UI console shares
			// this port, so it must be reachable on first run. LAN-only,
			// no authentication by design; do not expose the port publicly.
			Enabled: true,
			Port:    8000},
		Internal: models.Internal{
			HTTP: models.HTTP{
				Timeout:  10,
				Attempts: 6,
			},
		},
	},
	Frigate: models.Frigate{
		Server:    "",
		Insecure:  false,
		PublicURL: "",
		Headers:   nil,
		StartupCheck: models.StartupCheck{
			Attempts: 5,
			Interval: 30,
		},
		WebAPI: models.WebAPI{
			Enabled:  false,
			Interval: 30,
			TestMode: false,
		},
		MQTT: models.MQTT{
			Enabled:     false,
			Server:      "",
			Port:        1883,
			ClientID:    "frigate-notify-plus",
			Username:    "",
			Password:    "",
			TopicPrefix: "frigate",
		},
		Cameras: models.Cameras{
			Exclude: nil,
		},
	},
	Alerts: models.Alerts{
		General: models.General{
			Cooldown:         0,
			CameraCooldown:   nil,
			Title:            "Frigate Alert",
			TimeFormat:       "",
			NoSnap:           "allow",
			SnapBbox:         false,
			SnapTimestamp:    false,
			SnapCrop:         false,
			MaxSnapRetry:     10,
			NotifyOnce:       false,
			NotifyDetections: false,
			RecheckDelay:     0,
			AudioOnly:        "allow",
			MQTTBackfill: models.MQTTBackfill{
				Enabled: models.BoolPtr(false),
			},
			DeliveryRetry: models.DeliveryRetry{
				Enabled:     models.BoolPtr(false),
				MaxAgeHours: models.IntPtr(6),
				MaxEntries:  models.IntPtr(100),
			},
			DisconnectAlerts: models.DisconnectAlerts{
				Enabled:          models.BoolPtr(false),
				ThresholdMinutes: models.IntPtr(5),
				Frigate:          models.BoolPtr(true),
				MQTT:             models.BoolPtr(true),
				Cameras:          models.BoolPtr(true),
				ReminderMinutes:  models.IntPtr(0),
			},
			GenAI: models.GenAIConfig{
				Enabled:         models.BoolPtr(true),
				UpdateNotif:     models.BoolPtr(true),
				SummaryIdleTime: models.IntPtr(300),
			},
			ThreatPriority: models.ThreatPriority{
				NtfyNormal:               models.IntPtr(3),
				NtfySuspicious:           models.IntPtr(4),
				NtfyCritical:             models.IntPtr(5),
				GotifyNormal:             models.IntPtr(5),
				GotifySuspicious:         models.IntPtr(8),
				GotifyCritical:           models.IntPtr(10),
				PushoverNormal:           models.IntPtr(0),
				PushoverSuspicious:       models.IntPtr(1),
				PushoverCritical:         models.IntPtr(2),
				TelegramSilentNormal:     models.BoolPtr(true),
				TelegramSilentSuspicious: models.BoolPtr(false),
				TelegramSilentCritical:   models.BoolPtr(false),
			},
			ThreatReremind: models.ThreatReremind{
				Enabled:         models.BoolPtr(false),
				IntervalMinutes: models.IntPtr(10),
				MaxReminders:    models.IntPtr(2),
			},
		},
		Quiet: models.Quiet{
			Start: "",
			End:   "",
		},
		Zones: models.Zones{
			Unzoned: "allow",
			Allow:   nil,
			Block:   nil,
		},
		Labels: models.Labels{
			MinScore: 0,
			Allow:    nil,
			Block:    nil,
		},
		SubLabels: models.Labels{
			MinScore: 0,
			Allow:    nil,
			Block:    nil,
		},
		LicensePlate: models.LicensePlate{
			Enabled: false,
			Allow:   nil,
			Block:   nil,
		},
		Controls: models.ControlsConfig{
			MqttEnabled:    models.BoolPtr(true),
			TopicPrefix:    "frigate-notify-plus",
			HomekitEnabled: models.BoolPtr(true),
		},
	},
	Monitor: models.Monitor{
		Enabled:  false,
		URL:      "",
		Interval: 60,
		Insecure: false,
	},
}
