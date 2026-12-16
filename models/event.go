package models

// MQTTEvent stores incoming MQTT payloads from Frigate
type MQTTEvent struct {
	Before struct {
		Event
	} `json:"before,omitempty"`
	After struct {
		Event
	} `json:"after,omitempty"`
	Type string `json:"type"`
}

// Event stores Frigate alert attributes
type Event struct {
	Area   interface{} `json:"area"`
	Box    interface{} `json:"box"`
	Camera string      `json:"camera"`
	Data   struct {
		Attributes []struct {
			Label string `json:"label"`
		} `json:"attributes"`
		Box                         []float64 `json:"box"`
		Region                      []float64 `json:"region"`
		Score                       float64   `json:"score"`
		TopScore                    float64   `json:"top_score"`
		Type                        string    `json:"type"`
		RecognizedLicensePlate      string    `json:"recognized_license_plate"`
		RecognizedLicensePlateScore float64   `json:"recognized_license_plate_score"`
		Description                 string    `json:"description"`
	} `json:"data"`
	EndTime            interface{} `json:"end_time"`
	FalsePositive      interface{} `json:"false_positive"`
	HasClip            bool        `json:"has_clip"`
	HasSnapshot        bool        `json:"has_snapshot"`
	ID                 string      `json:"id"`
	Label              string      `json:"label"`
	PlusID             interface{} `json:"plus_id"`
	Ratio              interface{} `json:"ratio"`
	Region             interface{} `json:"region"`
	RetainIndefinitely bool        `json:"retain_indefinitely"`
	StartTime          float64     `json:"start_time"`
	SubLabel           string      `json:"sub_label"`
	Thumbnail          string      `json:"thumbnail"`
	TopScore           float64     `json:"top_score"`
	Zones              []string    `json:"zones"`
	CurrentZones       []string    `json:"current_zones"`
	EnteredZones       []string    `json:"entered_zones"`
	Extra              ExtraFields
}

// Additional custom fields
type ExtraFields struct {
	FormattedTime       string
	UnixStartTime       int64
	TopScorePercent     string
	LicensePlatePercent string
	LabelList           string
	SubLabelList        string
	LicensePlateList    string
	ZoneList            string
	LocalURL            string
	PublicURL           string
	FrigateMajorVersion int
	EventLink           string
	ReviewLink          string
	CameraName          string
	Audio               string
	// GenAI fields
	GenAITitle        string
	GenAISummary      string
	GenAIScene        string
	GenAIThreatLevel  string
	GenAIConcerns     string
	GenAIConfidence   string
	GenAIObservations []string
	Description       string
	// Used internally for GenAI update flow
	ReviewID      string
	IsGenAIUpdate bool
	// Backfill marks a review recovered after an MQTT outage, so the
	// ledger entry says it was not a live alert.
	Backfill bool
	// TriggerName / TriggerScore carry the Frigate semantic trigger
	// that produced this alert; empty for ordinary review/event alerts.
	// Routing keys off them: trigger alerts only match rules naming the
	// trigger, and trigger rules never match ordinary alerts.
	TriggerName  string
	TriggerScore float64
	// ReremindCount / ReremindMax mark a Critical re-reminder repeat
	// (n of max); zero on ordinary alerts.
	ReremindCount int
	ReremindMax   int
	// IsTest marks a manual test notification (set by the send path, never
	// from Frigate): Telegram test messages carry a path-check button
	// instead of real silence buttons.
	IsTest bool
}

// MQTTTrigger stores one Frigate semantic-trigger payload from the
// {topic_prefix}/triggers topic: a named GenAI judgement ("a delivery
// person is at the door") about one tracked event, with a 0-1 score.
type MQTTTrigger struct {
	Name    string  `json:"name"`
	Camera  string  `json:"camera"`
	EventID string  `json:"event_id"`
	Type    string  `json:"type"`
	Score   float64 `json:"score"`
}

// MQTTTrackedObjectUpdate stores incoming MQTT payloads for tracked
// object updates ({prefix}/tracked_object_update). Type is one of
// description (GenAI object description), classification (object
// classification reached consensus: Model + SubLabel or Attribute +
// Score), face (recognised face: Name + Score) and lpr (recognised
// plate: Name/Plate + Score). Fields a given type does not carry stay
// zero.
type MQTTTrackedObjectUpdate struct {
	ID          string  `json:"id"`
	Camera      string  `json:"camera"`
	Label       string  `json:"label"`
	Type        string  `json:"type"`
	Description string  `json:"description"`
	Model       string  `json:"model"`
	SubLabel    string  `json:"sub_label"`
	Attribute   string  `json:"attribute"`
	Name        string  `json:"name"`
	Plate       string  `json:"plate"`
	Score       float64 `json:"score"`
}

// SignalValue is the recognised value a classification/face/lpr update
// carries (the sublabel, face name or plate), or "" when it has none.
func (u MQTTTrackedObjectUpdate) SignalValue() string {
	for _, v := range []string{u.SubLabel, u.Attribute, u.Name, u.Plate} {
		if v != "" {
			return v
		}
	}
	return ""
}
