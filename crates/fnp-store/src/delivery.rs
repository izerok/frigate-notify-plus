//! Delivery-infrastructure persistence (M3-B): the redelivery
//! queue (`delivery_queue.json`), MQTT backfill state
//! (`mqtt_backfill.json`) and disconnect outage state
//! (`disconnect_state.json`). All writes are atomic 0600
//! (tmp + rename via [`crate::atomic_write_0600`]); files are only
//! created by the first write, so a default-off install gains no
//! new file.
//!
//! Queue entries store the event and the sender key only — never
//! the rendered payload, target URL, headers or snapshot bytes,
//! all of which can carry credentials. The profile is re-resolved
//! from the live config at redelivery and the snapshot re-fetched
//! from Frigate (text-only when it is gone). The one exception is
//! a system alert's title/body (disconnect/recovery text, no
//! secrets), which cannot be rebuilt from the event alone.
//!
//! Go-format queue files are imported best-effort (SPEC §6.2
//! "尽量导入未发条目续投"): entries whose event/sender map onto
//! the Rust shapes continue; unmappable or expired entries are
//! counted in [`DeliveryQueue::dropped_on_load`] for the migration
//! report instead of vanishing silently.

use fnp_core::delivery::DisconnectState;
use fnp_core::judge::{Detection, GenAiMeta, ReviewEvent};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

/// One pending redelivery.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueuedDelivery {
    pub id: String,
    /// `alert` | `system` (gate shape at redelivery).
    pub kind: String,
    pub event: ReviewEvent,
    pub provider: String,
    pub index: usize,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub parent_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    #[serde(default)]
    pub allow_fallback: bool,
    /// Recovered-from-outage marker, carried into the redelivery
    /// ledger row and template context.
    #[serde(default)]
    pub backfill: bool,
    /// System-alert text (disconnect/recovery); empty for alerts,
    /// whose message is rebuilt from the event at redelivery.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub system_title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub system_body: String,
    pub attempts: u32,
    pub enqueued_at: i64,
    pub next_at: i64,
    pub expires_at: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub last_category: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_http_status: Option<u16>,
}

impl QueuedDelivery {
    pub fn sender_key(&self) -> String {
        format!("{}#{}", self.provider, self.index)
    }
    /// API view: provider, timing and classified failure only —
    /// never payloads or URLs (Go `DeliveryQueueEntry` shape, unix
    /// seconds instead of RFC3339 like the rest of the Rust API).
    pub fn snapshot_json(&self, in_flight: bool) -> Json {
        json!({
            "id": self.id,
            "provider": self.provider,
            "index": self.index,
            "kind": self.kind,
            "camera": self.event.camera,
            "event_id": self.event.review_id,
            "label": self.label,
            "attempts": self.attempts,
            "enqueued_at": self.enqueued_at,
            // UI-contract aliases (E lane retry-queue shape).
            "created_at": self.enqueued_at,
            "next_attempt_at": self.next_at,
            "next_retry_at": self.next_at,
            "expires_at": self.expires_at,
            "last_category": self.last_category,
            "last_error": self.last_category,
            "last_http_status": self.last_http_status,
            "title": if self.label.is_empty() {
                self.event.camera.clone()
            } else {
                format!("{} · {}", self.event.camera, self.label)
            },
            "status": if in_flight { "in_flight" } else { "pending" },
            "in_flight": in_flight,
        })
    }
}

/// Outcome of an enqueue attempt.
#[derive(Debug, Clone, PartialEq)]
pub enum EnqueueOutcome {
    /// Queued (or an identical entry was already pending and the
    /// original stands); carries the next attempt time and any
    /// entries evicted to make room (ledger-recorded as dropped).
    Queued {
        next_at: i64,
        evicted: Vec<QueuedDelivery>,
    },
    /// Queue full with every entry in flight: the incoming entry
    /// is dropped (ledger-recorded), evicted ones likewise.
    DroppedFull { evicted: Vec<QueuedDelivery> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueActionError {
    NotFound,
    InFlight,
}

impl std::fmt::Display for QueueActionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => write!(f, "no such pending redelivery"),
            Self::InFlight => write!(f, "redelivery already in flight"),
        }
    }
}
impl std::error::Error for QueueActionError {}

pub struct DeliveryQueue {
    path: Option<PathBuf>,
    entries: Vec<QueuedDelivery>,
    in_flight: HashSet<String>,
    /// Entries dropped while loading (unmappable Go rows, corrupt
    /// rows): counted for the migration report, never silent.
    pub dropped_on_load: usize,
    /// Last persistence failure, surfaced in status.
    pub last_error: Option<String>,
}

impl DeliveryQueue {
    pub fn in_memory() -> Self {
        Self {
            path: None,
            entries: Vec::new(),
            in_flight: HashSet::new(),
            dropped_on_load: 0,
            last_error: None,
        }
    }

    /// Load `delivery_queue.json` (missing file = empty queue; the
    /// file is not created). Loading never sends anything; entries
    /// loaded while the toggle is off are kept untouched until it
    /// is turned back on.
    pub fn load_file(path: PathBuf) -> Self {
        let mut queue = Self {
            path: Some(path.clone()),
            ..Self::in_memory()
        };
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return queue,
            Err(e) => {
                queue.last_error = Some(format!("cannot read delivery queue: {e}"));
                return queue;
            }
        };
        let rows: Vec<Json> = match serde_json::from_str::<Json>(&text) {
            Ok(Json::Array(rows)) => rows,
            _ => {
                queue.dropped_on_load = 1;
                queue.last_error =
                    Some("delivery queue file unparseable; pending redeliveries dropped".into());
                return queue;
            }
        };
        for row in rows {
            match parse_entry(&row) {
                Some(entry) if !entry.id.is_empty() && !entry.provider.is_empty() => {
                    queue.entries.push(entry)
                }
                _ => queue.dropped_on_load += 1,
            }
        }
        queue
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    pub fn entries(&self) -> &[QueuedDelivery] {
        &self.entries
    }
    pub fn oldest_enqueued_at(&self) -> Option<i64> {
        self.entries.iter().map(|e| e.enqueued_at).min()
    }
    pub fn is_in_flight(&self, id: &str) -> bool {
        self.in_flight.contains(id)
    }

    fn persist(&mut self) {
        let Some(path) = &self.path else { return };
        let data = match serde_json::to_vec(&self.entries) {
            Ok(data) => data,
            Err(e) => {
                self.last_error = Some(format!("cannot encode delivery queue: {e}"));
                return;
            }
        };
        match crate::atomic_write_0600(path, &data) {
            Ok(()) => self.last_error = None,
            Err(e) => self.last_error = Some(format!("cannot write delivery queue: {e}")),
        }
    }

    /// Add one failed delivery. An identical pending entry stands
    /// (dedupe by id). At the size cap the oldest non-in-flight
    /// entries are evicted (returned for ledger recording); when
    /// every entry is in flight the incoming entry is dropped
    /// instead of breaking the cap.
    pub fn enqueue(&mut self, entry: QueuedDelivery, max_entries: usize) -> EnqueueOutcome {
        if let Some(existing) = self.entries.iter().find(|e| e.id == entry.id) {
            return EnqueueOutcome::Queued {
                next_at: existing.next_at,
                evicted: Vec::new(),
            };
        }
        let max_entries = max_entries.max(1);
        let mut evicted = Vec::new();
        while self.entries.len() >= max_entries {
            let Some(idx) = self
                .entries
                .iter()
                .position(|e| !self.in_flight.contains(&e.id))
            else {
                return EnqueueOutcome::DroppedFull { evicted };
            };
            evicted.push(self.entries.remove(idx));
        }
        let next_at = entry.next_at;
        self.entries.push(entry);
        self.persist();
        EnqueueOutcome::Queued { next_at, evicted }
    }

    /// Expire aged-out entries (not in flight, `now >= expires_at`)
    /// and return them for ledger recording.
    pub fn expire_due(&mut self, now: i64) -> Vec<QueuedDelivery> {
        let mut expired = Vec::new();
        let mut kept = Vec::with_capacity(self.entries.len());
        for entry in self.entries.drain(..) {
            if !self.in_flight.contains(&entry.id) && now >= entry.expires_at {
                expired.push(entry);
            } else {
                kept.push(entry);
            }
        }
        self.entries = kept;
        if !expired.is_empty() {
            self.persist();
        }
        expired
    }

    /// Claim due redeliveries: per-profile FIFO single-flight (only
    /// the head entry per profile may run; later entries wait even
    /// when the head is not due yet), at most `concurrency`
    /// profiles at once. Claimed entries are marked in flight; a
    /// crash mid-redelivery leaves them queued and they send again
    /// after restart (at-least-once).
    pub fn claim_due(&mut self, now: i64, concurrency: usize) -> Vec<QueuedDelivery> {
        let mut busy: HashSet<String> = self
            .entries
            .iter()
            .filter(|e| self.in_flight.contains(&e.id))
            .map(|e| e.sender_key())
            .collect();
        let mut in_flight_count = self.in_flight.len();
        let mut head_seen: HashSet<String> = HashSet::new();
        let mut launch = Vec::new();
        for entry in &self.entries {
            let key = entry.sender_key();
            if !head_seen.insert(key.clone()) {
                continue;
            }
            if self.in_flight.contains(&entry.id) || busy.contains(&key) || now < entry.next_at {
                continue;
            }
            if in_flight_count >= concurrency {
                continue;
            }
            in_flight_count += 1;
            busy.insert(key);
            launch.push(entry.clone());
        }
        for entry in &launch {
            self.in_flight.insert(entry.id.clone());
        }
        launch
    }

    /// Fold a finished attempt back in: remove the entry
    /// (delivered / dropped) or reschedule it with a new next time
    /// and attempt count. Returns the stored entry after the fold.
    pub fn finish(
        &mut self,
        id: &str,
        attempts: u32,
        last_category: &str,
        last_http_status: Option<u16>,
        reschedule_next_at: Option<i64>,
    ) -> Option<QueuedDelivery> {
        self.in_flight.remove(id);
        let idx = self.entries.iter().position(|e| e.id == id)?;
        self.entries[idx].attempts = attempts;
        self.entries[idx].last_category = last_category.to_string();
        self.entries[idx].last_http_status = last_http_status;
        let stored = match reschedule_next_at {
            Some(next_at) => {
                self.entries[idx].next_at = next_at;
                self.entries[idx].clone()
            }
            None => self.entries.remove(idx),
        };
        self.persist();
        Some(stored)
    }

    /// Manual retry-now: move one pending entry to due-now. FIFO
    /// still applies at claim time — an entry behind another for
    /// the same profile waits for the head.
    pub fn retry_now(&mut self, id: &str, now: i64) -> Result<(), QueueActionError> {
        let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) else {
            return Err(QueueActionError::NotFound);
        };
        if self.in_flight.contains(id) {
            return Err(QueueActionError::InFlight);
        }
        entry.next_at = now;
        self.persist();
        Ok(())
    }

    /// Manual cancel: drop one pending entry and return it for
    /// ledger recording (never a silent disappearance). Allowed
    /// while the toggle is off — clearing a paused queue is
    /// exactly when it is needed.
    pub fn cancel(&mut self, id: &str) -> Result<QueuedDelivery, QueueActionError> {
        let Some(idx) = self.entries.iter().position(|e| e.id == id) else {
            return Err(QueueActionError::NotFound);
        };
        if self.in_flight.contains(id) {
            return Err(QueueActionError::InFlight);
        }
        let entry = self.entries.remove(idx);
        self.persist();
        Ok(entry)
    }

    pub fn snapshot_json(&self, enabled: bool) -> Json {
        json!({
            "enabled": enabled,
            "pending": self.entries.len(),
            "total": self.entries.len(),
            "oldest_at": self.oldest_enqueued_at(),
            "dropped_on_load": self.dropped_on_load,
            "last_error": self.last_error,
            "entries": self.entries.iter()
                .map(|e| e.snapshot_json(self.in_flight.contains(&e.id)))
                .collect::<Vec<_>>(),
        })
    }
}

/// Parse one queue row: Rust shape first, then the Go shape
/// (`sender{name,index}`, RFC3339 times, `models.Event` event).
fn parse_entry(row: &Json) -> Option<QueuedDelivery> {
    if let Ok(entry) = serde_json::from_value::<QueuedDelivery>(row.clone()) {
        if !entry.provider.is_empty() {
            return Some(entry);
        }
    }
    let sender = row.get("sender")?;
    let provider = sender.get("name")?.as_str()?.to_string();
    let index = sender.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    let go_event = row.get("event")?;
    let extra = go_event.get("Extra");
    let extra_str = |key: &str| {
        extra
            .and_then(|e| e.get(key))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    };
    let label = go_event
        .get("label")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let detection_id = go_event
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let detections = if label.is_empty() && detection_id.is_empty() {
        Vec::new()
    } else {
        vec![Detection {
            id: detection_id,
            label,
            sub_label: go_event
                .get("sub_label")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            score: go_event
                .get("data")
                .and_then(|d| d.get("score"))
                .and_then(|v| v.as_f64())
                .filter(|s| *s > 0.0),
            zones: str_list(go_event.get("zones")),
            has_snapshot: go_event
                .get("has_snapshot")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            has_clip: go_event
                .get("has_clip")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            media_known: true,
            ..Detection::default()
        }]
    };
    let genai_title = extra_str("GenAITitle");
    let genai_summary = extra_str("GenAISummary");
    let event = ReviewEvent {
        review_id: extra_str("ReviewID"),
        camera: go_event
            .get("camera")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        severity: "alert".to_string(),
        message_type: "new".to_string(),
        detections,
        zones: str_list(go_event.get("zones")),
        audio: Vec::new(),
        start_time: go_event
            .get("start_time")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0),
        end_time: go_event.get("end_time").and_then(|v| v.as_f64()),
        // Thumbnail bytes never enter the queue (Go strips them).
        thumb_path: String::new(),
        genai: if genai_title.is_empty() && genai_summary.is_empty() {
            None
        } else {
            Some(GenAiMeta {
                title: genai_title,
                summary: genai_summary,
                threat_level: extra_str("GenAIThreatLevel"),
                confidence: extra_str("GenAIConfidence"),
                ..GenAiMeta::default()
            })
        },
    };
    let ts = |key: &str| -> i64 {
        match row.get(key) {
            Some(Json::Number(n)) => n.as_i64().unwrap_or(0),
            Some(Json::String(s)) => crate::ledger::parse_rfc3339(s).unwrap_or(0),
            _ => 0,
        }
    };
    Some(QueuedDelivery {
        id: row.get("id")?.as_str()?.to_string(),
        kind: row
            .get("kind")
            .and_then(|v| v.as_str())
            .unwrap_or("alert")
            .to_string(),
        event,
        provider,
        index,
        parent_id: row
            .get("parent_id")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        label: row
            .get("label")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        allow_fallback: row
            .get("allow_fallback")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        backfill: extra
            .and_then(|e| e.get("Backfill"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        system_title: String::new(),
        system_body: String::new(),
        attempts: row.get("attempts").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
        enqueued_at: ts("enqueued_at"),
        next_at: ts("next_at"),
        expires_at: ts("expires_at"),
        last_category: row
            .get("last_category")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        last_http_status: row
            .get("last_http_status")
            .and_then(|v| v.as_u64())
            .map(|v| v as u16),
    })
}

fn str_list(v: Option<&Json>) -> Vec<String> {
    v.and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

// ---------------------------------------------------------------------
// MQTT backfill state (`mqtt_backfill.json`)
// ---------------------------------------------------------------------

/// Last backfill pass outcome (Go `MQTTBackfillStatus` shape, unix
/// seconds). `enabled`/`effective` are recomputed from live config
/// on every read by the runtime, never trusted from disk.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BackfillStatus {
    #[serde(default)]
    pub last_check_at: i64,
    #[serde(default)]
    pub down_minutes: i64,
    #[serde(default)]
    pub recovered: usize,
    #[serde(default)]
    pub skipped: usize,
    #[serde(default)]
    pub expired: usize,
    #[serde(default)]
    pub overflow: usize,
    #[serde(default)]
    pub fetch_truncated: bool,
    #[serde(default)]
    pub fetch_limit: usize,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub last_error: String,
    #[serde(default)]
    pub last_error_at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct BackfillFile {
    #[serde(default)]
    last_review_time: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_result: Option<BackfillStatus>,
}

/// Backfill watermark + last result, persisted only while backfill
/// is enabled (a crash during the outage must not lose the
/// position). Go files (`last_result` with RFC3339 times) load
/// tolerantly: the watermark carries over, result times that do
/// not parse as unix seconds reset to 0.
pub struct BackfillStore {
    path: Option<PathBuf>,
    pub watermark: f64,
    pub last_result: Option<BackfillStatus>,
    pub last_error: Option<String>,
}

impl BackfillStore {
    pub fn in_memory() -> Self {
        Self {
            path: None,
            watermark: 0.0,
            last_result: None,
            last_error: None,
        }
    }

    pub fn load_file(path: PathBuf) -> Self {
        let mut store = Self {
            path: Some(path.clone()),
            ..Self::in_memory()
        };
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(root) = serde_json::from_str::<Json>(&text) {
                store.watermark = root
                    .get("last_review_time")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0);
                if let Some(result) = root.get("last_result") {
                    store.last_result = parse_backfill_status(result);
                }
            }
        }
        store
    }

    /// Advance the watermark for a live review; persists when
    /// `persist` (backfill enabled) so an outage crash keeps it.
    pub fn note_review_seen(&mut self, start_time: f64, persist: bool) {
        if start_time > self.watermark {
            self.watermark = start_time;
            if persist {
                self.save();
            }
        }
    }

    pub fn save(&mut self) {
        let Some(path) = &self.path else { return };
        let file = BackfillFile {
            last_review_time: self.watermark,
            last_result: self.last_result.clone(),
        };
        match serde_json::to_vec(&file) {
            Ok(data) => match crate::atomic_write_0600(path, &data) {
                Ok(()) => self.last_error = None,
                Err(e) => self.last_error = Some(format!("cannot write backfill state: {e}")),
            },
            Err(e) => self.last_error = Some(format!("cannot encode backfill state: {e}")),
        }
    }
}

fn parse_backfill_status(row: &Json) -> Option<BackfillStatus> {
    let ts = |key: &str| -> i64 {
        match row.get(key) {
            Some(Json::Number(n)) => n.as_i64().unwrap_or(0),
            Some(Json::String(s)) => crate::ledger::parse_rfc3339(s).unwrap_or(0),
            _ => 0,
        }
    };
    let count = |key: &str| row.get(key).and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    Some(BackfillStatus {
        last_check_at: ts("last_check_at"),
        down_minutes: row
            .get("down_minutes")
            .and_then(|v| v.as_i64())
            .unwrap_or(0),
        recovered: count("recovered"),
        skipped: count("skipped"),
        expired: count("expired"),
        overflow: count("overflow"),
        fetch_truncated: row
            .get("fetch_truncated")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        fetch_limit: count("fetch_limit"),
        last_error: row
            .get("last_error")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        last_error_at: ts("last_error_at"),
    })
}

// ---------------------------------------------------------------------
// Disconnect outage state (`disconnect_state.json`)
// ---------------------------------------------------------------------

/// Per-source outage states, so an outage spanning a restart still
/// sends its recovery and does not re-alert from scratch. The file
/// is only written while disconnect alerts are enabled; loading a
/// stale file after alerts were turned off is harmless because
/// the sentinel tracks state either way and firings stay gated by
/// the toggle. Go rows (RFC3339 times) load tolerantly.
pub struct DisconnectStore {
    path: Option<PathBuf>,
    pub states: BTreeMap<String, DisconnectState>,
    last_serialized: String,
    pub last_error: Option<String>,
}

impl DisconnectStore {
    pub fn in_memory() -> Self {
        Self {
            path: None,
            states: BTreeMap::new(),
            last_serialized: String::new(),
            last_error: None,
        }
    }

    pub fn load_file(path: PathBuf) -> Self {
        let mut store = Self {
            path: Some(path.clone()),
            ..Self::in_memory()
        };
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(Json::Object(map)) = serde_json::from_str::<Json>(&text) {
                for (key, row) in map {
                    let ts = |field: &str| -> i64 {
                        match row.get(field) {
                            Some(Json::Number(n)) => n.as_i64().unwrap_or(0),
                            Some(Json::String(s)) => crate::ledger::parse_rfc3339(s).unwrap_or(0),
                            _ => 0,
                        }
                    };
                    store.states.insert(
                        key,
                        DisconnectState {
                            down_since: ts("down_since"),
                            alerted: row
                                .get("alerted")
                                .and_then(|v| v.as_bool())
                                .unwrap_or(false),
                            last_remind: ts("last_remind"),
                        },
                    );
                }
            }
            store.last_serialized = store.serialize();
        }
        store
    }

    fn serialize(&self) -> String {
        let stored: BTreeMap<&String, &DisconnectState> = self
            .states
            .iter()
            .filter(|(_, st)| st.down_since != 0 || st.alerted)
            .collect();
        serde_json::to_string(&stored).unwrap_or_default()
    }

    /// Persist when changed (no-op writes skipped). Caller gates
    /// on disconnect alerts being enabled.
    pub fn save_if_changed(&mut self) {
        let Some(path) = self.path.clone() else {
            return;
        };
        let data = self.serialize();
        if data == self.last_serialized {
            return;
        }
        match crate::atomic_write_0600(&path, data.as_bytes()) {
            Ok(()) => {
                self.last_serialized = data;
                self.last_error = None;
            }
            Err(e) => self.last_error = Some(format!("cannot write disconnect state: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, provider: &str, next_at: i64, expires_at: i64) -> QueuedDelivery {
        QueuedDelivery {
            id: id.into(),
            kind: "alert".into(),
            event: ReviewEvent {
                review_id: format!("rev-{id}"),
                camera: "front".into(),
                severity: "alert".into(),
                message_type: "new".into(),
                start_time: 900.0,
                ..ReviewEvent::default()
            },
            provider: provider.into(),
            index: 0,
            parent_id: String::new(),
            label: String::new(),
            allow_fallback: true,
            backfill: false,
            system_title: String::new(),
            system_body: String::new(),
            attempts: 0,
            enqueued_at: 1_000,
            next_at,
            expires_at,
            last_category: "http".into(),
            last_http_status: Some(503),
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("fnp-store-delivery-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn queue_persists_0600_and_recovers_after_restart() {
        let dir = temp_dir("recover");
        let path = dir.join("delivery_queue.json");
        {
            let mut q = DeliveryQueue::load_file(path.clone());
            assert!(q.is_empty());
            assert!(!path.exists(), "load must not create the file");
            let out = q.enqueue(entry("a", "telegram", 1_030, 1_000 + 6 * 3600), 100);
            assert!(matches!(out, EnqueueOutcome::Queued { next_at: 1_030, .. }));
            // Dedupe: identical id stands, no second entry.
            let out = q.enqueue(entry("a", "telegram", 9_999, 9_999), 100);
            assert!(matches!(out, EnqueueOutcome::Queued { next_at: 1_030, .. }));
            assert_eq!(q.len(), 1);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // Restart: entry recovered, due claim + finish removes it.
        let mut q = DeliveryQueue::load_file(path.clone());
        assert_eq!(q.len(), 1);
        assert_eq!(q.entries()[0].event.review_id, "rev-a");
        let claimed = q.claim_due(1_030, 2);
        assert_eq!(claimed.len(), 1);
        assert!(q.is_in_flight("a"));
        // In-flight cannot be cancelled or retry-now'd.
        assert_eq!(q.cancel("a"), Err(QueueActionError::InFlight));
        assert_eq!(q.retry_now("a", 1_031), Err(QueueActionError::InFlight));
        let done = q.finish("a", 1, "", None, None).unwrap();
        assert_eq!(done.attempts, 1);
        assert!(q.is_empty());
        assert_eq!(q.cancel("a"), Err(QueueActionError::NotFound));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn queue_fifo_single_flight_and_concurrency_cap() {
        let mut q = DeliveryQueue::in_memory();
        // Two entries for telegram (head not due), one each for
        // bark/ntfy/gotify due now.
        q.enqueue(entry("t1", "telegram", 5_000, 99_999), 100);
        q.enqueue(entry("t2", "telegram", 1_000, 99_999), 100);
        q.enqueue(entry("b1", "bark", 1_000, 99_999), 100);
        q.enqueue(entry("n1", "ntfy", 1_000, 99_999), 100);
        q.enqueue(entry("g1", "gotify", 1_000, 99_999), 100);
        let claimed = q.claim_due(2_000, 2);
        let ids: Vec<&str> = claimed.iter().map(|e| e.id.as_str()).collect();
        // t2 waits behind t1 (FIFO); concurrency caps at 2 profiles.
        assert_eq!(ids, vec!["b1", "n1"]);
        // Reschedule b1, finish n1: gotify may now run, telegram
        // still blocked by its head.
        q.finish("b1", 1, "http", Some(503), Some(2_060));
        q.finish("n1", 1, "", None, None);
        let claimed = q.claim_due(2_000, 2);
        let ids: Vec<&str> = claimed.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, vec!["g1"]);
        // Manual retry-now on t2 does not jump the FIFO head.
        q.finish("g1", 1, "", None, None);
        q.retry_now("t2", 2_000).unwrap();
        assert!(q.claim_due(2_000, 2).is_empty());
        // Head due: t1 runs (t2 still waits, single-flight); b1's
        // rescheduled time has also passed, so it runs alongside.
        let claimed = q.claim_due(5_000, 2);
        let ids: Vec<&str> = claimed.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, vec!["t1", "b1"]);
    }

    #[test]
    fn queue_overflow_evicts_oldest_and_full_in_flight_drops() {
        let mut q = DeliveryQueue::in_memory();
        q.enqueue(entry("a", "telegram", 1_000, 99_999), 2);
        q.enqueue(entry("b", "bark", 1_000, 99_999), 2);
        // Cap 2: oldest non-in-flight (a) evicted for c.
        match q.enqueue(entry("c", "ntfy", 1_000, 99_999), 2) {
            EnqueueOutcome::Queued { evicted, .. } => {
                assert_eq!(evicted.len(), 1);
                assert_eq!(evicted[0].id, "a");
            }
            other => panic!("expected queued, got {other:?}"),
        }
        assert_eq!(q.len(), 2);
        // Everything in flight: incoming dropped, cap intact.
        let claimed = q.claim_due(2_000, 2);
        assert_eq!(claimed.len(), 2);
        match q.enqueue(entry("d", "gotify", 1_000, 99_999), 2) {
            EnqueueOutcome::DroppedFull { evicted } => assert!(evicted.is_empty()),
            other => panic!("expected dropped-full, got {other:?}"),
        }
        assert_eq!(q.len(), 2);
    }

    #[test]
    fn queue_expiry_skips_in_flight() {
        let mut q = DeliveryQueue::in_memory();
        q.enqueue(entry("a", "telegram", 1_000, 2_000), 100);
        q.enqueue(entry("b", "bark", 1_000, 2_000), 100);
        let claimed = q.claim_due(1_500, 1);
        assert_eq!(claimed[0].id, "a");
        let expired = q.expire_due(2_000);
        assert_eq!(expired.len(), 1);
        assert_eq!(expired[0].id, "b");
        assert_eq!(q.len(), 1, "in-flight entry survives expiry");
    }

    #[test]
    fn go_format_queue_imports_best_effort() {
        let dir = temp_dir("goimport");
        let path = dir.join("delivery_queue.json");
        std::fs::write(
            &path,
            r#"[
              {"id":"alert|telegram#0|rev1","kind":"alert",
               "event":{"camera":"front","id":"ev1","label":"person","sub_label":"",
                        "zones":["driveway"],"start_time":1700000000.5,"end_time":null,
                        "has_snapshot":true,"has_clip":false,"thumbnail":"",
                        "data":{"score":0.9},
                        "Extra":{"ReviewID":"rev1","Backfill":true,"GenAITitle":"t","GenAISummary":"s"}},
               "sender":{"name":"telegram","index":0},"parent_id":"led1","label":"",
               "allow_fallback":true,"attempts":2,
               "enqueued_at":"2023-11-14T22:13:20Z","next_at":"2023-11-14T22:14:20Z",
               "expires_at":"2023-11-15T04:13:20Z","last_category":"http","last_http_status":503},
              {"id":"","kind":"alert","event":{},"sender":{"name":"","index":0}},
              {"bogus":true}
            ]"#,
        )
        .unwrap();
        let q = DeliveryQueue::load_file(path);
        assert_eq!(q.len(), 1);
        assert_eq!(q.dropped_on_load, 2);
        let e = &q.entries()[0];
        assert_eq!(e.provider, "telegram");
        assert_eq!(e.event.review_id, "rev1");
        assert_eq!(e.event.camera, "front");
        assert_eq!(e.event.labels(), vec!["person"]);
        assert!(e.backfill);
        assert_eq!(e.attempts, 2);
        assert_eq!(e.enqueued_at, 1_700_000_000);
        assert_eq!(e.expires_at, 1_700_000_000 + 6 * 3600);
        assert_eq!(e.last_http_status, Some(503));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn backfill_and_disconnect_state_round_trip() {
        let dir = temp_dir("state");
        let bf_path = dir.join("mqtt_backfill.json");
        let mut bf = BackfillStore::load_file(bf_path.clone());
        assert!(!bf_path.exists());
        bf.note_review_seen(1_700_000_000.5, false);
        assert!(!bf_path.exists(), "disabled backfill writes no file");
        bf.note_review_seen(1_700_000_100.0, true);
        bf.last_result = Some(BackfillStatus {
            last_check_at: 1_700_000_200,
            down_minutes: 12,
            recovered: 3,
            skipped: 1,
            expired: 2,
            overflow: 4,
            ..BackfillStatus::default()
        });
        bf.save();
        let bf2 = BackfillStore::load_file(bf_path);
        assert_eq!(bf2.watermark, 1_700_000_100.0);
        assert_eq!(bf2.last_result.unwrap().recovered, 3);

        // Go disconnect file (RFC3339) loads; save skips no-ops.
        let dc_path = dir.join("disconnect_state.json");
        std::fs::write(
            &dc_path,
            r#"{"mqtt":{"down_since":"2023-11-14T22:13:20Z","alerted":true,"last_remind":"2023-11-14T22:20:00Z"}}"#,
        )
        .unwrap();
        let mut dc = DisconnectStore::load_file(dc_path.clone());
        assert_eq!(dc.states["mqtt"].down_since, 1_700_000_000);
        assert!(dc.states["mqtt"].alerted);
        dc.states.insert(
            "frigate".into(),
            DisconnectState {
                down_since: 1_700_001_000,
                alerted: false,
                last_remind: 0,
            },
        );
        dc.save_if_changed();
        let dc2 = DisconnectStore::load_file(dc_path);
        assert_eq!(dc2.states.len(), 2);
        assert_eq!(dc2.states["frigate"].down_since, 1_700_001_000);
        std::fs::remove_dir_all(&dir).ok();
    }
}
