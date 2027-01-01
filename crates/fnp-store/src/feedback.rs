//! Feedback marks + noise report (SPEC §3.3: proposal engine cut,
//! marking + report kept). `feedback.jsonl` append-only, 0600;
//! latest verdict per review wins, empty verdict is a tombstone
//! (AUDIT-GO §1.4). Dimension snapshot is stored with each mark so
//! the report survives ledger retention.

use serde_json::{Value as Json, json};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Default)]
pub struct FeedbackStore {
    path: Option<PathBuf>,
    entries: Vec<Json>,
    pub skipped_lines: usize,
}

impl FeedbackStore {
    pub fn in_memory() -> Self {
        Self::default()
    }

    pub fn load_file(path: PathBuf) -> Result<Self, std::io::Error> {
        let mut store = Self {
            path: Some(path.clone()),
            ..Self::default()
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                for line in text.lines() {
                    let line = line.trim();
                    if line.is_empty() {
                        continue;
                    }
                    match serde_json::from_str::<Json>(line) {
                        Ok(row) if row.is_object() => store.entries.push(row),
                        _ => store.skipped_lines += 1,
                    }
                }
                Ok(store)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(store),
            Err(e) => Err(e),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Append one mark. `verdict`: `useful` | `false_alarm` | ``
    /// (tombstone = withdraw). Returns the stored row.
    #[allow(clippy::too_many_arguments)]
    pub fn mark(
        &mut self,
        ts: i64,
        review_id: &str,
        ledger_id: &str,
        verdict: &str,
        camera: &str,
        label: &str,
        zones: &[String],
        source: &str,
    ) -> std::io::Result<Json> {
        let row = json!({
            "ts": ts,
            "time": crate::rfc3339_of_unix(ts),
            "review_id": review_id,
            "ledger_id": ledger_id,
            "verdict": verdict,
            "camera": camera,
            "label": label,
            "zones": zones,
            "source": source,
        });
        if let Some(path) = &self.path {
            use std::io::Write;
            use std::os::unix::fs::PermissionsExt;
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)?;
            let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
            let mut line = serde_json::to_string(&row).unwrap_or_default();
            line.push('\n');
            file.write_all(line.as_bytes())?;
            file.sync_all()?;
        }
        self.entries.push(row.clone());
        Ok(row)
    }

    /// Latest verdict per review (tombstones removed).
    pub fn latest(&self) -> BTreeMap<String, Json> {
        let mut out: BTreeMap<String, Json> = BTreeMap::new();
        for row in &self.entries {
            let review_id = row
                .get("review_id")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            if review_id.is_empty() {
                continue;
            }
            let verdict = row.get("verdict").and_then(|v| v.as_str()).unwrap_or("");
            if verdict.is_empty() {
                out.remove(review_id);
            } else {
                out.insert(review_id.to_string(), row.clone());
            }
        }
        out
    }

    pub fn verdict_for(&self, review_id: &str) -> Option<String> {
        self.latest()
            .get(review_id)
            .and_then(|r| r.get("verdict"))
            .and_then(|v| v.as_str())
            .map(str::to_string)
    }

    /// Noise report over the window. Rates are only given when the
    /// marked sample reaches `min_samples` (small-sample guard);
    /// coverage states what share of alerts was marked at all.
    /// `alert_total` is the ledger alert count in the same window,
    /// supplied by the caller so coverage reconciles with the ledger.
    /// `hour_of` maps a mark ts to local hour 0-23.
    pub fn noise_report(
        &self,
        now: i64,
        window_days: i64,
        min_samples: i64,
        alert_total: usize,
        hour_of: impl Fn(i64) -> i64,
    ) -> Json {
        let since = now - window_days.max(1) * 86400;
        let marks: Vec<Json> = self
            .latest()
            .into_values()
            .filter(|r| r.get("ts").and_then(|v| v.as_i64()).unwrap_or(0) >= since)
            .collect();
        let false_alarms = marks
            .iter()
            .filter(|r| r.get("verdict").and_then(|v| v.as_str()) == Some("false_alarm"))
            .count();
        let aggregate = |key_of: &dyn Fn(&Json) -> Vec<String>| -> Vec<Json> {
            let mut buckets: BTreeMap<String, (usize, usize)> = BTreeMap::new();
            for row in &marks {
                for key in key_of(row) {
                    let entry = buckets.entry(key).or_default();
                    entry.0 += 1;
                    if row.get("verdict").and_then(|v| v.as_str()) == Some("false_alarm") {
                        entry.1 += 1;
                    }
                }
            }
            let mut rows: Vec<Json> = buckets
                .into_iter()
                .map(|(key, (marked, false_count))| {
                    let enough = marked as i64 >= min_samples.max(1);
                    json!({
                        "key": key,
                        "marked": marked,
                        "false_alarm": false_count,
                        "useful": marked - false_count,
                        "false_alarm_rate": if enough {
                            json!(false_count as f64 / marked as f64)
                        } else {
                            Json::Null
                        },
                        "insufficient_samples": !enough,
                    })
                })
                .collect();
            rows.sort_by(|a, b| {
                b["false_alarm"]
                    .as_u64()
                    .unwrap_or(0)
                    .cmp(&a["false_alarm"].as_u64().unwrap_or(0))
            });
            rows
        };
        json!({
            "window_days": window_days,
            "min_samples": min_samples,
            "marked": marks.len(),
            "false_alarm": false_alarms,
            "useful": marks.len() - false_alarms,
            "alert_total": alert_total,
            "coverage": if alert_total > 0 {
                json!(marks.len() as f64 / alert_total as f64)
            } else {
                Json::Null
            },
            "by_camera_label": aggregate(&|r| {
                vec![format!(
                    "{}|{}",
                    r.get("camera").and_then(|v| v.as_str()).unwrap_or(""),
                    r.get("label").and_then(|v| v.as_str()).unwrap_or("")
                )]
            }),
            "by_camera_zone": aggregate(&|r| {
                let camera = r.get("camera").and_then(|v| v.as_str()).unwrap_or("");
                r.get("zones")
                    .and_then(|v| v.as_array())
                    .map(|zones| {
                        zones
                            .iter()
                            .filter_map(|z| z.as_str())
                            .map(|z| format!("{camera}|{z}"))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default()
            }),
            "by_hour": aggregate(&|r| {
                vec![format!(
                    "{:02}",
                    hour_of(r.get("ts").and_then(|v| v.as_i64()).unwrap_or(0))
                )]
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latest_wins_tombstone_and_report() {
        let mut store = FeedbackStore::in_memory();
        for i in 0..6 {
            store
                .mark(
                    1_000_000 + i,
                    &format!("r{i}"),
                    "",
                    "false_alarm",
                    "front",
                    "person",
                    &["porch".into()],
                    "api",
                )
                .unwrap();
        }
        store
            .mark(1_000_100, "r0", "", "useful", "front", "person", &[], "api")
            .unwrap();
        store
            .mark(1_000_101, "r1", "", "", "front", "person", &[], "api")
            .unwrap();
        assert_eq!(store.verdict_for("r0").as_deref(), Some("useful"));
        assert_eq!(store.verdict_for("r1"), None);
        let report = store.noise_report(1_000_200, 14, 5, 20, |_| 23);
        assert_eq!(report["marked"], 5);
        assert_eq!(report["false_alarm"], 4);
        assert_eq!(report["by_camera_label"][0]["false_alarm_rate"], 0.8);
        assert_eq!(report["coverage"], 0.25);
    }
}
