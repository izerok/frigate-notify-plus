//! Ledger: `history.jsonl` minimal landing (SPEC §5.4 R2 item 5).
//!
//! Row format stays compatible with Go rows: entries are kept as
//! JSON objects, unknown fields from old rows are preserved verbatim
//! on read, and new rows carry `kind` / `decision` / `reason_code` /
//! `gates` / `deliveries` / `parent_id` (plus `ParentID` mirroring
//! the Go field name so either reader finds the chain link).
//!
//! Counting口径 for scheduled summaries (SPEC §3.2): an `alert`
//! entry is written once per judged review — sent, partial, failed
//! or suppressed — timestamped at receipt. Summary counting reads
//! those entries, so suppressed (blocked) events are included and
//! the count reconciles with the ledger. GenAI updates, tests,
//! system and summary entries never count as events.

use serde_json::{Map, Value as Json, json};
use std::path::PathBuf;

#[derive(Debug, Clone, Default)]
pub struct LedgerEntry {
    pub id: String,
    pub parent_id: Option<String>,
    /// Unix seconds (receipt / decision time).
    pub ts: i64,
    pub kind: String,
    pub decision: String,
    pub reason_code: Option<String>,
    pub camera: String,
    pub label: String,
    pub labels: Vec<String>,
    pub review_id: String,
    pub event_id: String,
    pub title: String,
    pub detail: String,
    pub source: String,
    pub gates: Json,
    pub deliveries: Json,
    /// Extra fields merged into the row (changed_paths, counts, ...).
    pub extra: Map<String, Json>,
}

impl LedgerEntry {
    pub fn new(kind: &str, decision: &str, ts: i64) -> Self {
        Self {
            kind: kind.to_string(),
            decision: decision.to_string(),
            ts,
            gates: json!([]),
            deliveries: json!([]),
            ..Default::default()
        }
    }

    pub fn to_json(&self) -> Json {
        let mut row = Map::new();
        row.insert("id".into(), json!(self.id));
        if let Some(parent) = &self.parent_id {
            row.insert("parent_id".into(), json!(parent));
            // Go field name mirror: old readers look for ParentID.
            row.insert("ParentID".into(), json!(parent));
        }
        row.insert("time".into(), json!(crate::rfc3339_of_unix(self.ts)));
        row.insert("ts".into(), json!(self.ts));
        row.insert("kind".into(), json!(self.kind));
        row.insert("decision".into(), json!(self.decision));
        if let Some(reason) = &self.reason_code {
            row.insert("reason_code".into(), json!(reason));
        }
        if !self.camera.is_empty() {
            row.insert("camera".into(), json!(self.camera));
        }
        if !self.label.is_empty() {
            row.insert("label".into(), json!(self.label));
        }
        if !self.labels.is_empty() {
            row.insert("labels".into(), json!(self.labels));
        }
        if !self.review_id.is_empty() {
            row.insert("review_id".into(), json!(self.review_id));
        }
        if !self.event_id.is_empty() {
            row.insert("event_id".into(), json!(self.event_id));
        }
        if !self.title.is_empty() {
            row.insert("title".into(), json!(self.title));
        }
        if !self.detail.is_empty() {
            row.insert("detail".into(), json!(self.detail));
        }
        if !self.source.is_empty() {
            row.insert("source".into(), json!(self.source));
        }
        row.insert("gates".into(), self.gates.clone());
        row.insert("deliveries".into(), self.deliveries.clone());
        for (k, v) in &self.extra {
            row.entry(k.clone()).or_insert_with(|| v.clone());
        }
        Json::Object(row)
    }
}

/// Extract a field from a row tolerating Go/Rust naming variants.
pub fn row_str<'a>(row: &'a Json, keys: &[&str]) -> &'a str {
    for key in keys {
        if let Some(s) = row.get(*key).and_then(|v| v.as_str()) {
            if !s.is_empty() {
                return s;
            }
        }
    }
    ""
}

pub fn row_ts(row: &Json) -> i64 {
    if let Some(ts) = row.get("ts").and_then(|v| v.as_i64()) {
        return ts;
    }
    for key in ["time", "timestamp", "created_at", "Time"] {
        if let Some(s) = row.get(key).and_then(|v| v.as_str()) {
            if let Some(ts) = parse_rfc3339(s) {
                return ts;
            }
        }
        if let Some(n) = row.get(key).and_then(|v| v.as_f64()) {
            return n as i64;
        }
    }
    0
}

/// Parse RFC3339 (`2027-01-01T08:00:00Z`, with offset/fraction) to
/// unix seconds without a date library.
pub fn parse_rfc3339(s: &str) -> Option<i64> {
    let (date, time) = s.split_once('T').or_else(|| s.split_once(' '))?;
    let mut d = date.split('-');
    let year: i64 = d.next()?.parse().ok()?;
    let month: i64 = d.next()?.parse().ok()?;
    let day: i64 = d.next()?.parse().ok()?;
    let (time, offset_secs) = if let Some(t) = time.strip_suffix('Z') {
        (t, 0i64)
    } else if let Some(idx) = time.rfind(['+', '-']) {
        if idx == 0 {
            (time, 0)
        } else {
            let (t, off) = time.split_at(idx);
            let sign = if off.starts_with('-') { -1 } else { 1 };
            let mut parts = off[1..].split(':');
            let oh: i64 = parts.next()?.parse().ok()?;
            let om: i64 = parts.next().unwrap_or("0").parse().ok()?;
            (t, sign * (oh * 3600 + om * 60))
        }
    } else {
        (time, 0)
    };
    let time = time.split('.').next()?;
    let mut t = time.split(':');
    let hour: i64 = t.next()?.parse().ok()?;
    let minute: i64 = t.next()?.parse().ok()?;
    let second: i64 = t.next().unwrap_or("0").parse().ok()?;
    // Days from civil (Howard Hinnant).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(days * 86400 + hour * 3600 + minute * 60 + second - offset_secs)
}

pub struct Ledger {
    path: Option<PathBuf>,
    entries: Vec<Json>,
    retention: usize,
    counter: u64,
    /// Lines that did not parse at load (kept count, never fatal).
    pub skipped_lines: usize,
    /// Last append/update failure, surfaced in status (R2 P1-9:
    /// ledger failure must not be invisible).
    pub last_error: Option<String>,
}

impl Ledger {
    pub fn in_memory(retention: usize) -> Self {
        Self {
            path: None,
            entries: Vec::new(),
            retention: retention.clamp(100, 5000),
            counter: 0,
            skipped_lines: 0,
            last_error: None,
        }
    }

    /// Load `history.jsonl` (missing file = empty). Old Go rows are
    /// read generically; unparseable lines are counted, not fatal,
    /// and the file is not rewritten at load.
    pub fn load_file(path: PathBuf, retention: usize) -> Result<Self, std::io::Error> {
        let mut ledger = Self::in_memory(retention);
        ledger.path = Some(path.clone());
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                for line in text.lines() {
                    let line = line.trim();
                    if line.is_empty() {
                        continue;
                    }
                    match serde_json::from_str::<Json>(line) {
                        Ok(row) if row.is_object() => ledger.entries.push(row),
                        _ => ledger.skipped_lines += 1,
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        if ledger.entries.len() > ledger.retention {
            let excess = ledger.entries.len() - ledger.retention;
            ledger.entries.drain(..excess);
        }
        Ok(ledger)
    }

    pub fn set_retention(&mut self, retention: usize) {
        self.retention = retention.clamp(100, 5000);
    }

    /// Effective retention after clamping (status must show this
    /// next to the configured value, never silently differ).
    pub fn retention(&self) -> usize {
        self.retention
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    pub fn entries(&self) -> &[Json] {
        &self.entries
    }

    fn next_id(&mut self, ts: i64) -> String {
        self.counter += 1;
        let rand = crate::hex(&crate::random_bytes(4));
        format!("{ts}-{}-{rand}", self.counter)
    }

    /// Append one entry; assigns an id when empty. Returns the id.
    /// File append is best-effort durable: write + sync, 0644 like
    /// the Go ledger. Compaction rewrites when past retention+slack.
    pub fn append(&mut self, mut entry: LedgerEntry) -> std::io::Result<String> {
        if entry.id.is_empty() {
            entry.id = self.next_id(entry.ts);
        }
        let id = entry.id.clone();
        let row = entry.to_json();
        if let Some(path) = &self.path {
            use std::io::Write;
            use std::os::unix::fs::PermissionsExt;
            let write_result = (|| -> std::io::Result<()> {
                if let Some(dir) = path.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                let mut file = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)?;
                let _ = file.set_permissions(std::fs::Permissions::from_mode(0o644));
                // Single write_all of the whole line: a partial
                // writeln must not leave a torn row behind.
                let mut line = serde_json::to_string(&row).unwrap_or_default();
                line.push('\n');
                file.write_all(line.as_bytes())?;
                file.sync_all()
            })();
            if let Err(e) = write_result {
                self.last_error = Some(format!("ledger append failed: {e}"));
                return Err(e);
            }
        }
        self.entries.push(row);
        self.last_error = None;
        // Compaction: retention + slack, like Go. A compaction
        // failure must not lose the id of a row that WAS appended
        // (R2 P1-9); record it as ledger health instead.
        if self.entries.len() > self.retention + 100 {
            let excess = self.entries.len() - self.retention;
            self.entries.drain(..excess);
            if let Err(e) = self.rewrite_file() {
                self.last_error = Some(format!(
                    "ledger compaction rewrite failed (rows kept in memory, bad lines dropped on rewrite): {e}"
                ));
            }
        }
        Ok(id)
    }

    /// Update an existing row in place (placeholder-first flow:
    /// append `held` before dispatch, then finalize decision /
    /// deliveries). Rewrites the file atomically; failure is
    /// recorded in `last_error` and returned, never silent.
    pub fn update(&mut self, id: &str, entry: &LedgerEntry) -> std::io::Result<bool> {
        let Some(pos) = self
            .entries
            .iter()
            .rposition(|row| row_str(row, &["id", "ID"]) == id)
        else {
            return Ok(false);
        };
        let mut row = entry.to_json();
        if let Some(obj) = row.as_object_mut() {
            obj.insert("id".into(), json!(id));
        }
        self.entries[pos] = row;
        match self.rewrite_file() {
            Ok(()) => {
                self.last_error = None;
                Ok(true)
            }
            Err(e) => {
                self.last_error = Some(format!("ledger update rewrite failed: {e}"));
                Err(e)
            }
        }
    }

    fn rewrite_file(&self) -> std::io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let mut text = String::new();
        for row in &self.entries {
            text.push_str(&serde_json::to_string(row).unwrap_or_default());
            text.push('\n');
        }
        // Ledger is 0644 in Go; atomic_write_0600 would tighten it.
        // Write via tmp+rename manually to keep the mode.
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        let dir = path.parent().unwrap_or_else(|| std::path::Path::new("."));
        let tmp = dir.join(format!(".history.jsonl.tmp-{}", std::process::id()));
        {
            let mut f = std::fs::File::create(&tmp)?;
            f.set_permissions(std::fs::Permissions::from_mode(0o644))?;
            f.write_all(text.as_bytes())?;
            f.sync_all()?;
        }
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn get(&self, id: &str) -> Option<&Json> {
        self.entries
            .iter()
            .rev()
            .find(|row| row_str(row, &["id", "ID"]) == id)
    }

    /// Newest-first filtered list. `query` matches camera/label/
    /// title/detail/reason/review id substring (case-insensitive).
    pub fn list(
        &self,
        kind: Option<&str>,
        decision: Option<&str>,
        camera: Option<&str>,
        query: Option<&str>,
        limit: usize,
        offset: usize,
    ) -> (Vec<Json>, usize) {
        let query = query.map(|q| q.to_lowercase());
        let filtered: Vec<&Json> = self
            .entries
            .iter()
            .rev()
            .filter(|row| {
                if let Some(k) = kind {
                    if row_str(row, &["kind", "Kind"]) != k {
                        return false;
                    }
                }
                if let Some(d) = decision {
                    if row_str(row, &["decision", "Decision"]) != d {
                        return false;
                    }
                }
                if let Some(c) = camera {
                    if row_str(row, &["camera", "Camera"]) != c {
                        return false;
                    }
                }
                if let Some(q) = &query {
                    let haystack = format!(
                        "{} {} {} {} {} {}",
                        row_str(row, &["camera", "Camera"]),
                        row_str(row, &["label", "Label"]),
                        row_str(row, &["title", "Title"]),
                        row_str(row, &["detail", "Detail"]),
                        row_str(row, &["reason_code", "ReasonCode"]),
                        row_str(row, &["review_id", "ReviewID"]),
                    )
                    .to_lowercase();
                    if !haystack.contains(q.as_str()) {
                        return false;
                    }
                }
                true
            })
            .collect();
        let total = filtered.len();
        let page = filtered
            .into_iter()
            .skip(offset)
            .take(limit.min(500))
            .cloned()
            .collect();
        (page, total)
    }

    /// Recent changes for the simple home page: alert/genai entries,
    /// newest first.
    pub fn recent_changes(&self, limit: usize) -> Vec<Json> {
        self.entries
            .iter()
            .rev()
            .filter(|row| {
                matches!(
                    row_str(row, &["kind", "Kind"]),
                    "alert" | "genai_update" | "summary"
                )
            })
            .take(limit.clamp(1, 100))
            .cloned()
            .collect()
    }

    /// Raw events for summary counting: `alert` entries in window,
    /// including suppressed ones (SPEC §3.2口径).
    pub fn count_events(
        &self,
        window_start: i64,
        window_end: i64,
    ) -> Vec<fnp_core::judge::CountEvent> {
        self.entries
            .iter()
            .filter(|row| row_str(row, &["kind", "Kind"]) == "alert")
            .filter_map(|row| {
                // Malformed rows never pollute summary counts.
                if row.get("malformed").and_then(|v| v.as_bool()) == Some(true)
                    || row_str(row, &["camera", "Camera"]).is_empty()
                {
                    return None;
                }
                let ts = row_ts(row);
                if ts <= window_start || ts > window_end {
                    return None;
                }
                let labels: Vec<String> = row
                    .get("labels")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .filter(|l: &Vec<String>| !l.is_empty())
                    .unwrap_or_else(|| {
                        let label = row_str(row, &["label", "Label"]);
                        if label.is_empty() {
                            vec![]
                        } else {
                            vec![label.to_string()]
                        }
                    });
                Some(fnp_core::judge::CountEvent {
                    camera: row_str(row, &["camera", "Camera"]).to_string(),
                    labels,
                    ts,
                })
            })
            .collect()
    }

    /// Whether this review already produced an alert entry with a
    /// sending decision (dedupe + GenAI update parenting).
    /// All alert rows for a review, oldest first (dedupe upgrade /
    /// update-with-new-label decisions need the full history).
    pub fn review_alerts(&self, review_id: &str) -> Vec<Json> {
        if review_id.is_empty() {
            return Vec::new();
        }
        self.entries
            .iter()
            .filter(|row| {
                row_str(row, &["kind", "Kind"]) == "alert"
                    && row_str(row, &["review_id", "ReviewID"]) == review_id
            })
            .cloned()
            .collect()
    }

    /// Existing GenAI update row for (review, fingerprint), for
    /// GenAI dedupe (R2 P1-6).
    pub fn genai_entry(&self, review_id: &str, fingerprint: &str) -> Option<&Json> {
        self.entries.iter().rev().find(|row| {
            row_str(row, &["kind", "Kind"]) == "genai_update"
                && row_str(row, &["review_id", "ReviewID"]) == review_id
                && row.get("genai_fingerprint").and_then(|v| v.as_str()) == Some(fingerprint)
        })
    }

    pub fn review_alert(&self, review_id: &str) -> Option<&Json> {
        if review_id.is_empty() {
            return None;
        }
        self.entries.iter().rev().find(|row| {
            row_str(row, &["kind", "Kind"]) == "alert"
                && row_str(row, &["review_id", "ReviewID"]) == review_id
        })
    }
}

/// Persisted scheduled-summary state: fired slots + last summary
/// push time per task. New file (`scheduled_state.json`, 0600);
/// Go kept last-fired in memory only, persisting it is the SPEC
/// §3.2 improvement so restarts do not re-fire.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ScheduleState {
    /// task id -> fired slot keys (`<date_days>@<HH:MM>`, capped).
    #[serde(default)]
    pub fired_slots: std::collections::BTreeMap<String, Vec<String>>,
    /// task id -> unix seconds of last successful summary push.
    #[serde(default)]
    pub last_summary_at: std::collections::BTreeMap<String, i64>,
    #[serde(skip)]
    path: Option<PathBuf>,
}

impl ScheduleState {
    pub fn load_file(path: PathBuf) -> Self {
        let mut state: ScheduleState = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        state.path = Some(path);
        state
    }

    pub fn save(&self) -> std::io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let text = serde_json::to_string_pretty(self).unwrap_or_default();
        crate::atomic_write_0600(path, text.as_bytes())
    }

    pub fn fired(&self, task_id: &str) -> &[String] {
        self.fired_slots
            .get(task_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn mark_fired(&mut self, task_id: &str, slot: &str) {
        let slots = self.fired_slots.entry(task_id.to_string()).or_default();
        if !slots.iter().any(|s| s == slot) {
            slots.push(slot.to_string());
        }
        // Prune slots from before yesterday (they can never
        // re-fire: catch-up is same-day only), then cap generously.
        // The old flat 64 cap could evict a same-day slot when a
        // task has >64 times and re-fire it (R2 P2).
        if let Some(today) = slot.split('@').next().and_then(|d| d.parse::<i64>().ok()) {
            slots.retain(|s| {
                s.split('@')
                    .next()
                    .and_then(|d| d.parse::<i64>().ok())
                    .map(|d| d >= today - 1)
                    .unwrap_or(true)
            });
        }
        if slots.len() > 512 {
            let excess = slots.len() - 512;
            slots.drain(..excess);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("fnp-ledger-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("history.jsonl")
    }

    #[test]
    fn append_read_old_rows_and_parent_chain() {
        let path = temp_path("compat");
        // Old Go-shaped row with ParentID and unknown fields.
        std::fs::write(
            &path,
            "{\"id\":\"old1\",\"ParentID\":\"p0\",\"time\":\"2027-01-01T00:00:00Z\",\"kind\":\"alert\",\"decision\":\"suppressed\",\"reason_code\":\"quiet_global\",\"camera\":\"front\",\"label\":\"person\",\"unknown_field\":{\"x\":1}}\nnot json\n",
        )
        .unwrap();
        let mut ledger = Ledger::load_file(path.clone(), 2000).unwrap();
        assert_eq!(ledger.len(), 1);
        assert_eq!(ledger.skipped_lines, 1);
        let old = ledger.get("old1").unwrap().clone();
        assert_eq!(old["unknown_field"]["x"], 1);
        assert_eq!(row_ts(&old), 1798761600);

        let mut entry = LedgerEntry::new("alert", "sent", 1798765200);
        entry.parent_id = Some("old1".into());
        entry.camera = "front".into();
        entry.labels = vec!["person".into()];
        entry.review_id = "r9".into();
        let id = ledger.append(entry).unwrap();
        let row = ledger.get(&id).unwrap();
        assert_eq!(row["parent_id"], "old1");
        assert_eq!(row["ParentID"], "old1");
        assert_eq!(row["gates"], json!([]));

        // Reload: both rows survive, counting includes suppressed.
        let ledger = Ledger::load_file(path, 2000).unwrap();
        assert_eq!(ledger.len(), 2);
        let events = ledger.count_events(1798761599, 1798765200);
        assert_eq!(events.len(), 2);
        assert!(ledger.review_alert("r9").is_some());
    }

    #[test]
    fn list_filters_and_recent() {
        let mut ledger = Ledger::in_memory(2000);
        for (kind, decision, camera) in [
            ("alert", "sent", "front"),
            ("alert", "suppressed", "back"),
            ("test", "sent", ""),
            ("system", "sent", ""),
        ] {
            let mut e = LedgerEntry::new(kind, decision, 1000);
            e.camera = camera.into();
            ledger.append(e).unwrap();
        }
        let (page, total) = ledger.list(Some("alert"), None, None, None, 10, 0);
        assert_eq!(total, 2);
        assert_eq!(page.len(), 2);
        let (page, _) = ledger.list(None, Some("suppressed"), None, None, 10, 0);
        assert_eq!(page[0]["camera"], "back");
        assert_eq!(ledger.recent_changes(10).len(), 2);
    }

    #[test]
    fn placeholder_update_finalizes_same_row() {
        let path = temp_path("placeholder");
        let mut ledger = Ledger::load_file(path.clone(), 2000).unwrap();
        let mut entry = LedgerEntry::new("alert", "held", 1000);
        entry.camera = "front".into();
        entry.review_id = "r-held".into();
        let id = ledger.append(entry.clone()).unwrap();
        entry.decision = "sent".into();
        entry.deliveries = json!([{"provider":"webhook","status":"sent"}]);
        assert!(ledger.update(&id, &entry).unwrap());
        assert_eq!(ledger.len(), 1, "update must not add a row");
        assert_eq!(ledger.get(&id).unwrap()["decision"], "sent");
        let reloaded = Ledger::load_file(path, 2000).unwrap();
        assert_eq!(reloaded.len(), 1);
        assert_eq!(reloaded.get(&id).unwrap()["decision"], "sent");
        // limit=0 returns nothing; malformed rows do not count.
        let (page, _) = ledger.list(None, None, None, None, 0, 0);
        assert!(page.is_empty());
        let mut bad = LedgerEntry::new("alert", "suppressed", 1001);
        bad.extra.insert("malformed".into(), json!(true));
        ledger.append(bad).unwrap();
        assert_eq!(ledger.count_events(999, 2000).len(), 1);
    }

    #[test]
    fn rfc3339_parse_offsets() {
        assert_eq!(parse_rfc3339("2027-01-01T00:00:00Z"), Some(1798761600));
        assert_eq!(parse_rfc3339("2027-01-01T08:00:00+08:00"), Some(1798761600));
        assert_eq!(parse_rfc3339("2027-01-01T00:00:00.123Z"), Some(1798761600));
    }

    #[test]
    fn schedule_state_persists_slots() {
        let path = temp_path("sched").with_file_name("scheduled_state.json");
        let mut state = ScheduleState::load_file(path.clone());
        state.mark_fired("simple-digest", "20000@08:00");
        state.last_summary_at.insert("simple-digest".into(), 123);
        state.save().unwrap();
        let loaded = ScheduleState::load_file(path);
        assert_eq!(loaded.fired("simple-digest"), ["20000@08:00"]);
        assert_eq!(loaded.last_summary_at["simple-digest"], 123);
    }
}

/// Persisted advanced-judgement state (`judge_state.json`, 0600,
/// atomic write). Corrupt file = start empty with the error named,
/// never a panic; the file is kept for inspection.
pub struct JudgeStateStore {
    pub state: fnp_core::advanced::JudgeState,
    path: Option<PathBuf>,
    pub load_error: Option<String>,
}

impl JudgeStateStore {
    pub fn in_memory() -> Self {
        Self {
            state: Default::default(),
            path: None,
            load_error: None,
        }
    }
    pub fn load_file(path: PathBuf) -> Self {
        let mut store = Self {
            state: Default::default(),
            path: Some(path.clone()),
            load_error: None,
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str(&text) {
                Ok(state) => store.state = state,
                Err(e) => {
                    store.load_error =
                        Some(format!("judge_state.json corrupt, starting empty: {e}"));
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                store.load_error = Some(format!("judge_state.json unreadable: {e}"));
            }
        }
        store
    }
    pub fn save(&self) -> std::io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let text = serde_json::to_string_pretty(&self.state).unwrap_or_default();
        crate::atomic_write_0600(path, format!("{text}\n").as_bytes())
    }
}

/// Full ledger filter (M2 账本筛选/搜索/分页). All fields optional;
/// `q` is a case-insensitive substring over camera/label/title/
/// detail/reason/review/event/source.
#[derive(Debug, Clone, Default)]
pub struct LedgerQuery {
    pub kind: Option<String>,
    pub decision: Option<String>,
    pub camera: Option<String>,
    pub label: Option<String>,
    pub reason_code: Option<String>,
    pub source: Option<String>,
    pub from_ts: Option<i64>,
    pub to_ts: Option<i64>,
    pub q: Option<String>,
    pub limit: usize,
    pub offset: usize,
}

impl Ledger {
    fn matches(&self, row: &Json, query: &LedgerQuery) -> bool {
        let eq = |keys: &[&str], want: &Option<String>| match want {
            None => true,
            Some(w) => row_str(row, keys) == w.as_str(),
        };
        if !eq(&["kind", "Kind"], &query.kind)
            || !eq(&["decision", "Decision"], &query.decision)
            || !eq(&["camera", "Camera"], &query.camera)
            || !eq(&["reason_code", "ReasonCode"], &query.reason_code)
            || !eq(&["source", "Source"], &query.source)
        {
            return false;
        }
        if let Some(label) = &query.label {
            let labels: Vec<String> = row
                .get("labels")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            if row_str(row, &["label", "Label"]) != label.as_str()
                && !labels.iter().any(|l| l == label)
            {
                return false;
            }
        }
        let ts = row_ts(row);
        if query.from_ts.is_some_and(|from| ts < from) || query.to_ts.is_some_and(|to| ts > to) {
            return false;
        }
        if let Some(q) = &query.q {
            if !q.is_empty() {
                let haystack = format!(
                    "{} {} {} {} {} {} {} {}",
                    row_str(row, &["camera", "Camera"]),
                    row_str(row, &["label", "Label"]),
                    row_str(row, &["title", "Title"]),
                    row_str(row, &["detail", "Detail"]),
                    row_str(row, &["reason_code", "ReasonCode"]),
                    row_str(row, &["review_id", "ReviewID"]),
                    row_str(row, &["event_id", "EventID"]),
                    row_str(row, &["source", "Source"]),
                )
                .to_lowercase();
                if !haystack.contains(&q.to_lowercase()) {
                    return false;
                }
            }
        }
        true
    }

    /// Newest-first filtered page + total (pagination contract:
    /// `total` counts every match, page is limit/offset slice).
    pub fn query(&self, query: &LedgerQuery) -> (Vec<Json>, usize) {
        let filtered: Vec<&Json> = self
            .entries
            .iter()
            .rev()
            .filter(|row| self.matches(row, query))
            .collect();
        let total = filtered.len();
        let page = filtered
            .into_iter()
            .skip(query.offset)
            .take(query.limit.min(500))
            .cloned()
            .collect();
        (page, total)
    }

    /// All matches oldest-first (export order = file order).
    pub fn export_rows(&self, query: &LedgerQuery) -> Vec<Json> {
        self.entries
            .iter()
            .filter(|row| self.matches(row, query))
            .cloned()
            .collect()
    }

    pub fn export_jsonl(&self, query: &LedgerQuery) -> String {
        let mut out = String::new();
        for row in self.export_rows(query) {
            out.push_str(&serde_json::to_string(&row).unwrap_or_default());
            out.push('\n');
        }
        out
    }

    pub fn export_csv(&self, query: &LedgerQuery) -> String {
        fn cell(value: &str) -> String {
            if value.contains([',', '"', '\n']) {
                format!("\"{}\"", value.replace('"', "\"\""))
            } else {
                value.to_string()
            }
        }
        let mut out = String::from(
            "id,time,ts,kind,decision,reason_code,camera,label,review_id,event_id,parent_id,source,title,detail\n",
        );
        for row in self.export_rows(query) {
            let fields = [
                row_str(&row, &["id", "ID"]).to_string(),
                row_str(&row, &["time", "Time"]).to_string(),
                row_ts(&row).to_string(),
                row_str(&row, &["kind", "Kind"]).to_string(),
                row_str(&row, &["decision", "Decision"]).to_string(),
                row_str(&row, &["reason_code", "ReasonCode"]).to_string(),
                row_str(&row, &["camera", "Camera"]).to_string(),
                row_str(&row, &["label", "Label"]).to_string(),
                row_str(&row, &["review_id", "ReviewID"]).to_string(),
                row_str(&row, &["event_id", "EventID"]).to_string(),
                row_str(&row, &["parent_id", "ParentID"]).to_string(),
                row_str(&row, &["source", "Source"]).to_string(),
                row_str(&row, &["title", "Title"]).to_string(),
                row_str(&row, &["detail", "Detail"]).to_string(),
            ];
            out.push_str(&fields.iter().map(|f| cell(f)).collect::<Vec<_>>().join(","));
            out.push('\n');
        }
        out
    }

    /// Aggregates over the filtered set (总览/问通知结构化查询).
    pub fn summary(&self, query: &LedgerQuery) -> Json {
        use std::collections::BTreeMap;
        let rows = self.export_rows(query);
        let count_by = |keys: &[&str]| -> Json {
            let mut counts: BTreeMap<String, usize> = BTreeMap::new();
            for row in &rows {
                let key = row_str(row, keys);
                if !key.is_empty() {
                    *counts.entry(key.to_string()).or_default() += 1;
                }
            }
            let mut pairs: Vec<(String, usize)> = counts.into_iter().collect();
            pairs.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
            json!(
                pairs
                    .into_iter()
                    .map(|(key, count)| json!({"key": key, "count": count}))
                    .collect::<Vec<_>>()
            )
        };
        let (mut sent, mut suppressed, mut failed, mut held) = (0usize, 0usize, 0usize, 0usize);
        for row in &rows {
            match row_str(row, &["decision", "Decision"]) {
                "sent" | "partial" => sent += 1,
                "suppressed" => suppressed += 1,
                "failed" => failed += 1,
                "held" => held += 1,
                _ => {}
            }
        }
        json!({
            "total": rows.len(),
            "sent": sent,
            "suppressed": suppressed,
            "failed": failed,
            "held": held,
            "by_kind": count_by(&["kind", "Kind"]),
            "by_decision": count_by(&["decision", "Decision"]),
            "by_reason": count_by(&["reason_code", "ReasonCode"]),
            "by_camera": count_by(&["camera", "Camera"]),
            "by_label": count_by(&["label", "Label"]),
            "by_source": count_by(&["source", "Source"]),
            "from_ts": rows.first().map(row_ts),
            "to_ts": rows.last().map(row_ts),
        })
    }

    /// Merge fields into an existing row (feedback/ack write-back).
    pub fn update_fields(&mut self, id: &str, fields: &Map<String, Json>) -> std::io::Result<bool> {
        let Some(pos) = self
            .entries
            .iter()
            .rposition(|row| row_str(row, &["id", "ID"]) == id)
        else {
            return Ok(false);
        };
        if let Some(obj) = self.entries[pos].as_object_mut() {
            for (key, value) in fields {
                obj.insert(key.clone(), value.clone());
            }
        }
        match self.rewrite_file() {
            Ok(()) => {
                self.last_error = None;
                Ok(true)
            }
            Err(e) => {
                self.last_error = Some(format!("ledger update_fields rewrite failed: {e}"));
                Err(e)
            }
        }
    }

    /// Parent chain for one entry: ancestors oldest-first + children.
    pub fn chain(&self, id: &str) -> Json {
        let mut ancestors: Vec<Json> = Vec::new();
        let mut current = self.get(id).cloned();
        let mut seen = std::collections::HashSet::new();
        while let Some(row) = current {
            let parent = row_str(&row, &["parent_id", "ParentID"]).to_string();
            if parent.is_empty() || !seen.insert(parent.clone()) {
                break;
            }
            match self.get(&parent) {
                Some(parent_row) => {
                    ancestors.push(parent_row.clone());
                    current = Some(parent_row.clone());
                }
                None => break,
            }
        }
        ancestors.reverse();
        let children: Vec<Json> = self
            .entries
            .iter()
            .filter(|row| row_str(row, &["parent_id", "ParentID"]) == id)
            .cloned()
            .collect();
        json!({"ancestors": ancestors, "children": children})
    }

    /// Alert count in a window (feedback coverage denominator).
    pub fn alert_count(&self, from_ts: i64, to_ts: i64) -> usize {
        self.entries
            .iter()
            .filter(|row| {
                row_str(row, &["kind", "Kind"]) == "alert"
                    && row_ts(row) >= from_ts
                    && row_ts(row) <= to_ts
            })
            .count()
    }
}
