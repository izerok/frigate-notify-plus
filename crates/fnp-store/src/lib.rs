//! Data-directory persistence (SPEC §4.1/§4.4/§6.2).
//!
//! M1 write boundary for `switches.json`: only `enabled`/`updated_at`
//! on existing rows, plus canonical `instant_notify` creation and
//! camera reconciliation creation. aid values, both high-water
//! counters (except allocation for a newly created row), `hidden`
//! flags, scenes, sensors and unknown fields are preserved verbatim —
//! the whole document is kept as JSON and mutated surgically.
//! The `homekit/` directory is owned by the HAP bridge
//! (fnp-homekit-hap) and moved only by the sealed export/import
//! on explicit user action (passphrase-sealed, SPEC §6.4);
//! default backups never include it.

pub mod auth;
pub mod backup;
pub mod delivery;
pub mod feedback;
pub mod ledger;
pub mod mute;
pub mod sealed;
pub mod switches;

pub use auth::{AuthError, AuthStore};
pub use delivery::{
    BackfillStatus, BackfillStore, DeliveryQueue, DisconnectStore, EnqueueOutcome,
    QueueActionError, QueuedDelivery,
};
pub use feedback::FeedbackStore;
pub use ledger::{JudgeStateStore, Ledger, LedgerEntry, LedgerQuery, ScheduleState};
pub use mute::MuteStore;
pub use switches::{
    ControlsCommand, InstantState, SCHEDULED_NOTIFY_SLUG, ScheduleEntry, SwitchError, SwitchesDoc,
    clear_messages, ha_discovery_messages, parse_controls_command, retained_messages,
    valid_custom_slug,
};

use std::path::Path;

/// Atomic write with 0600 (tmp in same dir + rename). Config has its own
/// copy so the crates stay independent.
pub fn atomic_write_0600(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir)?;
    static TMP_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let unique = TMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = dir.join(format!(
        ".{}.tmp-{}-{nanos}-{unique}",
        path.file_name().unwrap_or_default().to_string_lossy(),
        std::process::id()
    ));
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        f.write_all(contents)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

/// SHA-256 hex of file contents, for external-edit detection.
pub fn content_hash(text: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(text.as_bytes());
    hex(&h.finalize())
}

/// Reject duplicate object keys anywhere in a JSON document.
/// serde_json silently keeps the last value; for switches/auth that
/// means a hand-edited duplicate silently discards a row/field.
/// Assumes the text already parsed as valid JSON.
pub fn reject_duplicate_keys(text: &str) -> Result<(), String> {
    #[derive(PartialEq)]
    enum Frame {
        Object {
            keys: std::collections::HashSet<String>,
            expecting_key: bool,
        },
        Array,
    }
    let bytes = text.as_bytes();
    let mut stack: Vec<Frame> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => {
                stack.push(Frame::Object {
                    keys: std::collections::HashSet::new(),
                    expecting_key: true,
                });
                i += 1;
            }
            b'[' => {
                stack.push(Frame::Array);
                i += 1;
            }
            b'}' | b']' => {
                stack.pop();
                i += 1;
            }
            b',' => {
                if let Some(Frame::Object { expecting_key, .. }) = stack.last_mut() {
                    *expecting_key = true;
                }
                i += 1;
            }
            b'"' => {
                // Parse the string token (with escapes) to its value.
                let start = i;
                i += 1;
                while i < bytes.len() {
                    match bytes[i] {
                        b'\\' => i += 2,
                        b'"' => {
                            i += 1;
                            break;
                        }
                        _ => i += 1,
                    }
                }
                if let Some(Frame::Object {
                    keys,
                    expecting_key,
                }) = stack.last_mut()
                {
                    if *expecting_key {
                        let key: String = serde_json::from_str(&text[start..i]).unwrap_or_default();
                        if !keys.insert(key.clone()) {
                            return Err(format!("duplicate key {key:?}"));
                        }
                        *expecting_key = false;
                    }
                }
            }
            _ => i += 1,
        }
    }
    Ok(())
}

/// Write a `<name>.bak.<secs>-<nanos>` copy of the current file
/// contents before overwriting, pruning only our own backup names
/// (never user files sharing the prefix) to the newest 20 by mtime.
pub fn write_backup(path: &Path, contents: &str) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let backup = path.with_file_name(format!(
        "{name}.bak.{}-{}",
        now.as_secs(),
        now.subsec_nanos()
    ));
    if atomic_write_0600(&backup, contents.as_bytes()).is_err() {
        return;
    }
    if let Some(dir) = path.parent() {
        if let Ok(entries) = std::fs::read_dir(dir) {
            let mut baks: Vec<(std::time::SystemTime, std::path::PathBuf)> = entries
                .flatten()
                .filter(|e| is_own_backup(&e.file_name().to_string_lossy(), &name))
                .filter(|e| e.path() != backup)
                .map(|e| {
                    (
                        e.metadata()
                            .and_then(|m| m.modified())
                            .unwrap_or(std::time::UNIX_EPOCH),
                        e.path(),
                    )
                })
                .collect();
            baks.sort();
            while baks.len() >= 20 {
                let (_, old) = baks.remove(0);
                let _ = std::fs::remove_file(old);
            }
        }
    }
}

fn is_own_backup(file_name: &str, base_name: &str) -> bool {
    let Some(rest) = file_name
        .strip_prefix(base_name)
        .and_then(|r| r.strip_prefix(".bak."))
    else {
        return false;
    };
    let mut parts = rest.split('-');
    let secs_ok = parts
        .next()
        .map(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
        .unwrap_or(false);
    let nanos_ok = match parts.next() {
        None => true,
        Some(p) => !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()),
    };
    secs_ok && nanos_ok && parts.next().is_none()
}

pub fn random_bytes(n: usize) -> Vec<u8> {
    use std::io::Read;
    let mut buf = vec![0u8; n];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut buf))
        .expect("/dev/urandom must be readable");
    buf
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// UTC RFC3339 seconds, e.g. `2027-01-01T00:00:00Z` (Go time.Time JSON).
pub fn now_rfc3339() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    rfc3339_of_unix(secs)
}

pub fn rfc3339_of_unix(secs: i64) -> String {
    let days = secs.div_euclid(86400);
    let tod = secs.rem_euclid(86400);
    let (h, m, s) = (tod / 3600, (tod % 3600) / 60, tod % 60);
    // Civil-from-days (Howard Hinnant's algorithm).
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!("{year:04}-{month:02}-{d:02}T{h:02}:{m:02}:{s:02}Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_known_instants() {
        assert_eq!(rfc3339_of_unix(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339_of_unix(1798761600), "2027-01-01T00:00:00Z");
    }
}
