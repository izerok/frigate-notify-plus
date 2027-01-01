//! State backup / restore (SPEC §6.4, M3-C).
//!
//! Archive format is byte-compatible with the Go build
//! (`backup/backup.go` on main): a zip holding `config.yml`,
//! `switches.json`, `mute.json`, `stats.json`,
//! `templates/*.template` plus `manifest.json`
//! (`{version:1, created_at, trigger, app_version, redacted?, files:
//! [{path,size,sha256}]}`). A Go-made snapshot restores here and a
//! snapshot made here restores on Go.
//!
//! Deliberately excluded, exactly as Go: `homekit/` pairing identity,
//! `auth.json` password hash, `actions_secret`/`ack.json`,
//! `history.jsonl`, `feedback.jsonl`, transient runtime state and
//! logs. Cross-machine pairing migration is the separate sealed
//! export (`crate::sealed`), never mixed into a default backup.
//! Note the archive still carries the plaintext channel credentials
//! inside `config.yml` — treat it like the config itself.
//!
//! Hardening beyond Go (all fail-closed, never fake success):
//! entry-count/size caps against zip bombs, duplicate-entry and
//! unlisted-entry rejection, restore writes state files 0600 (Go
//! wrote 0644), retention prunes only our own `backup-*.zip` names
//! (Go pruned every zip in the directory).

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};

/// Fixed retention, as Go: 20 snapshots.
pub const RETENTION: usize = 20;
pub const MANIFEST_NAME: &str = "manifest.json";
pub const ARCHIVE_VERSION: u32 = 1;
/// Zip-bomb guards. Go capped each file at 64MiB on read; we also cap
/// the entry count and the total expanded size.
pub const MAX_ENTRIES: usize = 512;
pub const MAX_FILE_BYTES: u64 = 64 << 20;
pub const MAX_TOTAL_BYTES: u64 = 128 << 20;
pub const MAX_ARCHIVE_BYTES: usize = 64 << 20;

const PLAIN_FILES: [&str; 4] = ["config.yml", "switches.json", "mute.json", "stats.json"];

/// Where the state files live. `mute_file`/`stats_file`/
/// `template_dir` are destinations; sources additionally probe the
/// alternate directory the other build used (Go: mute next to config,
/// stats/templates under the data dir; Rust engine: mute under the
/// data dir), so a backup taken after an in-place upgrade still
/// finds the file wherever it actually is.
#[derive(Debug, Clone)]
pub struct BackupPaths {
    pub config_file: PathBuf,
    pub state_dir: PathBuf,
    pub mute_file: PathBuf,
    pub mute_alt: Option<PathBuf>,
    pub stats_file: PathBuf,
    pub stats_alt: Option<PathBuf>,
    pub template_dir: PathBuf,
    pub template_alt: Option<PathBuf>,
    pub backup_dir: PathBuf,
}

impl BackupPaths {
    /// Simple layout: everything in one directory (tests, and the
    /// common `FN_DATA_DIR` == config-dir deployment).
    pub fn in_dir(dir: &Path) -> Self {
        Self {
            config_file: dir.join("config.yml"),
            state_dir: dir.to_path_buf(),
            mute_file: dir.join("mute.json"),
            mute_alt: None,
            stats_file: dir.join("stats.json"),
            stats_alt: None,
            template_dir: dir.join("templates"),
            template_alt: None,
            backup_dir: dir.join("backups"),
        }
    }

    fn first_existing(primary: &Path, alt: &Option<PathBuf>) -> Option<PathBuf> {
        if primary.is_file() {
            return Some(primary.to_path_buf());
        }
        alt.clone().filter(|p| p.is_file())
    }

    /// Archive path -> on-disk source, for files that exist.
    fn sources(&self) -> BTreeMap<String, PathBuf> {
        let mut out = BTreeMap::new();
        let mut add = |archive: &str, disk: Option<PathBuf>| {
            if let Some(disk) = disk {
                out.insert(archive.to_string(), disk);
            }
        };
        add(
            "config.yml",
            self.config_file.is_file().then(|| self.config_file.clone()),
        );
        let switches = self.state_dir.join("switches.json");
        add("switches.json", switches.is_file().then_some(switches));
        add(
            "mute.json",
            Self::first_existing(&self.mute_file, &self.mute_alt),
        );
        add(
            "stats.json",
            Self::first_existing(&self.stats_file, &self.stats_alt),
        );
        for dir in [
            &self.template_dir,
            &self.template_alt.clone().unwrap_or_default(),
        ] {
            if dir.as_os_str().is_empty() {
                continue;
            }
            if let Ok(entries) = std::fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    let path = entry.path();
                    // Never follow symlinks: a `*.template` link
                    // pointing at auth/actions_secret/homekit keys
                    // must not smuggle secrets into a default
                    // backup (SPEC §6.4; sealed export skips
                    // symlinks the same way).
                    let is_symlink = entry.file_type().map(|t| t.is_symlink()).unwrap_or(true);
                    if !is_symlink
                        && path.is_file()
                        && name.ends_with(".template")
                        && !name.contains('/')
                        && !name.contains('\\')
                    {
                        out.entry(format!("templates/{name}")).or_insert(path);
                    }
                }
            }
        }
        out
    }

    /// Archive path -> restore destination, or `None` when the path
    /// is not on the allow-list (anything else in an archive is a
    /// hard error, including `homekit/…`, `auth.json`,
    /// `actions_secret`, `../` escapes and absolute paths).
    pub fn destination(&self, archive_path: &str) -> Option<PathBuf> {
        match archive_path {
            "config.yml" => Some(self.config_file.clone()),
            "switches.json" => Some(self.state_dir.join("switches.json")),
            "mute.json" => Some(self.mute_file.clone()),
            "stats.json" => Some(self.stats_file.clone()),
            _ => {
                let name = archive_path.strip_prefix("templates/")?;
                if name.is_empty()
                    || name.contains('/')
                    || name.contains('\\')
                    || !name.ends_with(".template")
                {
                    return None;
                }
                Some(self.template_dir.join(name))
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileEntry {
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub version: u32,
    pub created_at: String,
    pub trigger: String,
    pub app_version: String,
    /// Redacted exports (config secrets stripped for sharing) must
    /// never be restored: applying one would wipe live credentials.
    #[serde(default, skip_serializing_if = "is_false")]
    pub redacted: bool,
    pub files: Vec<FileEntry>,
}

fn is_false(v: &bool) -> bool {
    !*v
}

#[derive(Debug, Clone, Serialize)]
pub struct BackupInfo {
    pub name: String,
    pub created_at: String,
    pub trigger: String,
    pub size: u64,
    pub files: Vec<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub redacted: bool,
}

#[derive(Debug)]
pub enum BackupError {
    /// Archive is structurally invalid / fails integrity checks.
    Invalid(String),
    /// Redacted export presented for restore.
    Redacted,
    NotFound(String),
    Io(std::io::Error),
}

impl std::fmt::Display for BackupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BackupError::Invalid(m) => write!(f, "{m}"),
            BackupError::Redacted => write!(
                f,
                "this is a redacted export (secrets stripped for sharing); it cannot be restored"
            ),
            BackupError::NotFound(m) => write!(f, "{m}"),
            BackupError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for BackupError {}

impl From<std::io::Error> for BackupError {
    fn from(e: std::io::Error) -> Self {
        BackupError::Io(e)
    }
}

fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    crate::hex(&h.finalize())
}

fn sanitize_trigger(trigger: &str) -> String {
    let cleaned: String = trigger
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-')
        .collect();
    if cleaned.is_empty() {
        "manual".to_string()
    } else {
        cleaned
    }
}

/// `backup-YYYYMMDD-HHMMSS-<trigger>.zip` (UTC; Go used local time —
/// the name is only an identifier, the manifest carries the instant).
fn archive_name(trigger: &str, unix_secs: i64) -> String {
    let rfc = crate::rfc3339_of_unix(unix_secs);
    let stamp: String = rfc.chars().filter(|c| c.is_ascii_digit()).collect();
    format!(
        "backup-{}-{}-{}.zip",
        &stamp[..8],
        &stamp[8..14],
        sanitize_trigger(trigger)
    )
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn build_zip(
    manifest: &Manifest,
    contents: &BTreeMap<String, Vec<u8>>,
) -> Result<Vec<u8>, BackupError> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .unix_permissions(0o600);
    for (name, data) in contents {
        writer
            .start_file(name, options)
            .map_err(|e| BackupError::Invalid(format!("zip write {name}: {e}")))?;
        writer.write_all(data)?;
    }
    let manifest_json = serde_json::to_string_pretty(manifest)
        .map_err(|e| BackupError::Invalid(format!("manifest encode: {e}")))?;
    writer
        .start_file(MANIFEST_NAME, options)
        .map_err(|e| BackupError::Invalid(format!("zip write manifest: {e}")))?;
    writer.write_all(manifest_json.as_bytes())?;
    let cursor = writer
        .finish()
        .map_err(|e| BackupError::Invalid(format!("zip finish: {e}")))?;
    Ok(cursor.into_inner())
}

impl BackupPaths {
    /// Create a snapshot of the current state and prune to
    /// [`RETENTION`]. The archive file is 0600: it carries the same
    /// plaintext secrets as `config.yml`.
    pub fn create(&self, trigger: &str, app_version: &str) -> Result<BackupInfo, BackupError> {
        let sources = self.sources();
        if sources.is_empty() {
            return Err(BackupError::Invalid(
                "no state files found to back up".to_string(),
            ));
        }
        let mut contents = BTreeMap::new();
        let mut files = Vec::new();
        for (archive_path, disk) in &sources {
            let data = std::fs::read(disk)?;
            if data.len() as u64 > MAX_FILE_BYTES {
                return Err(BackupError::Invalid(format!(
                    "{archive_path} is larger than the {}MiB backup cap",
                    MAX_FILE_BYTES >> 20
                )));
            }
            files.push(FileEntry {
                path: archive_path.clone(),
                size: data.len() as u64,
                sha256: sha256_hex(&data),
            });
            contents.insert(archive_path.clone(), data);
        }
        let now = now_unix();
        let manifest = Manifest {
            version: ARCHIVE_VERSION,
            created_at: crate::rfc3339_of_unix(now),
            trigger: trigger.to_string(),
            app_version: app_version.to_string(),
            redacted: false,
            files,
        };
        let bytes = build_zip(&manifest, &contents)?;
        std::fs::create_dir_all(&self.backup_dir)?;
        let base = archive_name(trigger, now);
        let mut name = base.clone();
        for i in 2.. {
            if !self.backup_dir.join(&name).exists() {
                break;
            }
            name = format!("{}-{i}.zip", base.trim_end_matches(".zip"));
        }
        crate::atomic_write_0600(&self.backup_dir.join(&name), &bytes)?;
        self.prune();
        Ok(BackupInfo {
            name,
            created_at: manifest.created_at.clone(),
            trigger: trigger.to_string(),
            size: bytes.len() as u64,
            files: manifest.files.iter().map(|f| f.path.clone()).collect(),
            redacted: false,
        })
    }

    fn prune(&self) {
        let Ok(infos) = self.list() else { return };
        let ours: Vec<&BackupInfo> = infos
            .iter()
            .filter(|i| i.name.starts_with("backup-") && i.name.ends_with(".zip"))
            .collect();
        for info in ours.iter().skip(RETENTION) {
            let _ = std::fs::remove_file(self.backup_dir.join(&info.name));
        }
    }

    /// Stored backups, newest first. Unreadable manifests still list
    /// (trigger `unknown`) so the operator can delete them.
    pub fn list(&self) -> Result<Vec<BackupInfo>, BackupError> {
        let entries = match std::fs::read_dir(&self.backup_dir) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        let mut out = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.ends_with(".zip") || !entry.path().is_file() {
                continue;
            }
            let meta = entry.metadata().ok();
            let mut info = BackupInfo {
                name: name.clone(),
                created_at: meta
                    .as_ref()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| crate::rfc3339_of_unix(d.as_secs() as i64))
                    .unwrap_or_default(),
                trigger: "unknown".to_string(),
                size: meta.map(|m| m.len()).unwrap_or(0),
                files: Vec::new(),
                redacted: false,
            };
            if let Ok(data) = std::fs::read(entry.path()) {
                if let Ok(manifest) = read_manifest(&data) {
                    info.created_at = manifest.created_at;
                    info.trigger = manifest.trigger;
                    info.redacted = manifest.redacted;
                    info.files = manifest.files.iter().map(|f| f.path.clone()).collect();
                }
            }
            out.push(info);
        }
        out.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(b.name.cmp(&a.name)));
        Ok(out)
    }

    fn checked_name(name: &str) -> Result<(), BackupError> {
        if name.is_empty()
            || name.contains('/')
            || name.contains('\\')
            || name.contains("..")
            || name.chars().any(|c| c == '"' || c.is_control())
            || !name.ends_with(".zip")
        {
            return Err(BackupError::Invalid("invalid backup name".to_string()));
        }
        Ok(())
    }

    pub fn read(&self, name: &str) -> Result<Vec<u8>, BackupError> {
        Self::checked_name(name)?;
        std::fs::read(self.backup_dir.join(name))
            .map_err(|_| BackupError::NotFound(format!("backup {name} not found")))
    }

    pub fn delete(&self, name: &str) -> Result<(), BackupError> {
        Self::checked_name(name)?;
        std::fs::remove_file(self.backup_dir.join(name))
            .map_err(|_| BackupError::NotFound(format!("backup {name} not found")))
    }

    /// Validate an archive end to end (manifest, allow-list, sizes,
    /// checksums, caps) without touching live state. Returns the
    /// manifest and the file contents.
    pub fn validate(
        &self,
        data: &[u8],
    ) -> Result<(Manifest, BTreeMap<String, Vec<u8>>), BackupError> {
        if data.len() > MAX_ARCHIVE_BYTES {
            return Err(BackupError::Invalid(format!(
                "archive is larger than the {}MiB cap",
                MAX_ARCHIVE_BYTES >> 20
            )));
        }
        let manifest = read_manifest(data)?;
        if manifest.version != ARCHIVE_VERSION {
            return Err(BackupError::Invalid(format!(
                "unsupported backup version {}",
                manifest.version
            )));
        }
        if manifest.files.is_empty() {
            return Err(BackupError::Invalid("backup contains no files".to_string()));
        }
        if manifest.files.len() > MAX_ENTRIES {
            return Err(BackupError::Invalid(
                "backup contains too many files".to_string(),
            ));
        }
        let mut archive = zip::ZipArchive::new(Cursor::new(data.to_vec()))
            .map_err(|e| BackupError::Invalid(format!("not a zip archive: {e}")))?;
        if archive.len() > MAX_ENTRIES + 1 {
            return Err(BackupError::Invalid(
                "backup contains too many entries".to_string(),
            ));
        }
        // Every zip entry must be the manifest or a manifest-listed
        // file, exactly once. Go ignored unlisted entries; an
        // unlisted `homekit/…` riding along must not pass silently.
        let listed: std::collections::HashSet<&str> =
            manifest.files.iter().map(|f| f.path.as_str()).collect();
        if listed.len() != manifest.files.len() {
            return Err(BackupError::Invalid(
                "manifest lists a file more than once".to_string(),
            ));
        }
        let mut seen = std::collections::HashSet::new();
        for i in 0..archive.len() {
            let entry = archive
                .by_index(i)
                .map_err(|e| BackupError::Invalid(format!("zip entry {i}: {e}")))?;
            let name = entry.name().to_string();
            if !seen.insert(name.clone()) {
                return Err(BackupError::Invalid(format!(
                    "archive contains duplicate entry {name:?}"
                )));
            }
            if name != MANIFEST_NAME && !listed.contains(name.as_str()) {
                return Err(BackupError::Invalid(format!(
                    "backup contains unexpected file {name:?}"
                )));
            }
        }
        let mut contents = BTreeMap::new();
        let mut total: u64 = 0;
        for entry in &manifest.files {
            if self.destination(&entry.path).is_none() {
                return Err(BackupError::Invalid(format!(
                    "backup contains unexpected file {:?}",
                    entry.path
                )));
            }
            if entry.size > MAX_FILE_BYTES {
                return Err(BackupError::Invalid(format!(
                    "{}: larger than the {}MiB cap",
                    entry.path,
                    MAX_FILE_BYTES >> 20
                )));
            }
            total += entry.size;
            if total > MAX_TOTAL_BYTES {
                return Err(BackupError::Invalid(
                    "backup expands beyond the total size cap".to_string(),
                ));
            }
            let mut file = archive.by_name(&entry.path).map_err(|_| {
                BackupError::Invalid(format!(
                    "backup is missing {:?} listed in its manifest",
                    entry.path
                ))
            })?;
            let mut buf = Vec::with_capacity(entry.size as usize);
            file.by_ref()
                .take(MAX_FILE_BYTES + 1)
                .read_to_end(&mut buf)
                .map_err(|e| BackupError::Invalid(format!("{}: {e}", entry.path)))?;
            if buf.len() as u64 != entry.size {
                return Err(BackupError::Invalid(format!(
                    "{}: size mismatch",
                    entry.path
                )));
            }
            if sha256_hex(&buf) != entry.sha256.to_lowercase() {
                return Err(BackupError::Invalid(format!(
                    "{}: checksum mismatch",
                    entry.path
                )));
            }
            contents.insert(entry.path.clone(), buf);
        }
        Ok((manifest, contents))
    }

    /// Build the redacted copy of an archive: the caller supplies the
    /// secret-stripped `config.yml` (config redaction lives in
    /// fnp-config); the manifest is marked redacted with fresh
    /// checksums, and restore refuses the result.
    pub fn redact(
        &self,
        data: &[u8],
        redacted_config: Option<Vec<u8>>,
    ) -> Result<Vec<u8>, BackupError> {
        let (mut manifest, mut contents) = self.validate(data)?;
        if manifest.redacted {
            return Err(BackupError::Invalid(
                "archive is already redacted".to_string(),
            ));
        }
        if let Some(redacted) = redacted_config {
            contents.insert("config.yml".to_string(), redacted);
        }
        manifest.redacted = true;
        manifest.files = contents
            .iter()
            .map(|(path, data)| FileEntry {
                path: path.clone(),
                size: data.len() as u64,
                sha256: sha256_hex(data),
            })
            .collect();
        build_zip(&manifest, &contents)
    }

    /// Restore: validate, snapshot the current state
    /// (`pre-restore`), then atomically replace each file (0600).
    /// Any failure rolls already-replaced files back from the
    /// pre-restore snapshot and reports the failure — never a fake
    /// success. Returns the manifest and the pre-restore snapshot
    /// name so the caller can offer rollback.
    pub fn restore(
        &self,
        data: &[u8],
        app_version: &str,
    ) -> Result<(Manifest, String), BackupError> {
        let (manifest, contents) = self.validate(data)?;
        if manifest.redacted {
            return Err(BackupError::Redacted);
        }
        let pre = self.create("pre-restore", app_version).map_err(|e| {
            BackupError::Invalid(format!("pre-restore snapshot failed, nothing changed: {e}"))
        })?;
        let pre_data = self.read(&pre.name).map_err(|e| {
            BackupError::Invalid(format!(
                "pre-restore snapshot unreadable, nothing changed: {e}"
            ))
        })?;
        let (_, pre_contents) = self.validate(&pre_data).map_err(|e| {
            BackupError::Invalid(format!(
                "pre-restore snapshot invalid, nothing changed: {e}"
            ))
        })?;

        let mut applied: Vec<(String, PathBuf)> = Vec::new();
        for (archive_path, content) in &contents {
            let dest = self
                .destination(archive_path)
                .expect("validate checked the allow-list");
            if let Err(e) = crate::atomic_write_0600(&dest, content) {
                // Roll back what was already replaced.
                let mut rollback_errors = Vec::new();
                for (done_path, done_dest) in &applied {
                    match pre_contents.get(done_path) {
                        Some(old) => {
                            if let Err(re) = crate::atomic_write_0600(done_dest, old) {
                                rollback_errors.push(format!("{done_path}: {re}"));
                            }
                        }
                        None => {
                            if let Err(re) = std::fs::remove_file(done_dest) {
                                rollback_errors.push(format!("{done_path}: {re}"));
                            }
                        }
                    }
                }
                let mut message =
                    format!("restore failed applying {archive_path} (rolled back): {e}");
                if !rollback_errors.is_empty() {
                    message.push_str(&format!(
                        "; rollback also failed for {} — restore the pre-restore snapshot {} manually",
                        rollback_errors.join(", "),
                        pre.name
                    ));
                }
                return Err(BackupError::Invalid(message));
            }
            applied.push((archive_path.clone(), dest));
        }
        Ok((manifest, pre.name))
    }

    /// Dry-run report (Go `RehearseReport` shape): integrity, file
    /// diff against current state, switch counts, version note.
    /// Config parse/validation and secret-field listing need the
    /// config layer, so the API enriches `config`/`secrets` after
    /// calling this; `restorable` here covers the structural half
    /// and the API clears it when the config half fails.
    pub fn rehearse(&self, data: &[u8], current_version: &str) -> RehearseReport {
        let mut report = RehearseReport {
            restorable: false,
            manifest: None,
            files: Vec::new(),
            config: RehearseConfig::default(),
            switches: RehearseSwitches::default(),
            version: RehearseVersion {
                backup: String::new(),
                current: current_version.to_string(),
            },
            secrets: RehearseSecrets {
                state: "none".to_string(),
                fields: Vec::new(),
            },
            blockers: Vec::new(),
            warnings: Vec::new(),
        };
        let (manifest, contents) = match self.validate(data) {
            Ok(pair) => pair,
            Err(e) => {
                report.blockers.push(Note {
                    code: "invalid_archive".to_string(),
                    detail: e.to_string(),
                });
                return report;
            }
        };
        report.version.backup = manifest.app_version.clone();
        report.manifest = Some(ManifestSummary {
            version: manifest.version,
            created_at: manifest.created_at.clone(),
            trigger: manifest.trigger.clone(),
            app_version: manifest.app_version.clone(),
            redacted: manifest.redacted,
        });
        if manifest.redacted {
            report.blockers.push(Note {
                code: "redacted".to_string(),
                detail: String::new(),
            });
            report.secrets.state = "redacted".to_string();
        }

        let current = self.sources();
        let mut kept = Vec::new();
        for entry in &manifest.files {
            let mut change = FileChange {
                path: entry.path.clone(),
                change: "added".to_string(),
                size: entry.size,
                current_size: 0,
            };
            if let Some(disk) = current.get(&entry.path) {
                if let Ok(cur) = std::fs::read(disk) {
                    change.current_size = cur.len() as u64;
                    change.change = if cur == contents[&entry.path] {
                        "same".to_string()
                    } else {
                        "changed".to_string()
                    };
                }
            }
            report.files.push(change);
        }
        for (path, disk) in &current {
            if !contents.contains_key(path) {
                report.files.push(FileChange {
                    path: path.clone(),
                    change: "kept".to_string(),
                    size: 0,
                    current_size: std::fs::metadata(disk).map(|m| m.len()).unwrap_or(0),
                });
                kept.push(path.clone());
            }
        }
        report.files.sort_by(|a, b| a.path.cmp(&b.path));
        if !kept.is_empty() {
            report.warnings.push(Note {
                code: "files_kept".to_string(),
                detail: kept.join(", "),
            });
        }

        report.config.present = contents.contains_key("config.yml");
        if !report.config.present {
            report.warnings.push(Note {
                code: "no_config".to_string(),
                detail: String::new(),
            });
        }
        if let Some(disk) = current.get("switches.json") {
            if let Ok(cur) = std::fs::read(disk) {
                report.switches.before = count_switches(&cur);
            }
        }
        report.switches.after = match contents.get("switches.json") {
            Some(raw) => count_switches(raw),
            None => report.switches.before.clone(),
        };

        if manifest.app_version.is_empty() {
            report.warnings.push(Note {
                code: "version_unknown".to_string(),
                detail: String::new(),
            });
        } else if manifest.app_version != current_version {
            report.warnings.push(Note {
                code: "version_differs".to_string(),
                detail: manifest.app_version.clone(),
            });
        }
        // actions_secret is deliberately not backed up: buttons
        // issued before a restore stop working afterwards. Always
        // surface it before the operator commits (Go parity).
        report.warnings.push(Note {
            code: "action_buttons_invalidated".to_string(),
            detail: String::new(),
        });
        report.restorable = report.blockers.is_empty();
        report
    }
}

fn read_manifest(data: &[u8]) -> Result<Manifest, BackupError> {
    let mut archive = zip::ZipArchive::new(Cursor::new(data.to_vec()))
        .map_err(|e| BackupError::Invalid(format!("not a zip archive: {e}")))?;
    let mut file = archive.by_name(MANIFEST_NAME).map_err(|_| {
        BackupError::Invalid(format!(
            "archive has no {MANIFEST_NAME}; not a frigate-notify-plus backup"
        ))
    })?;
    let mut buf = Vec::new();
    file.by_ref()
        .take((1 << 20) + 1)
        .read_to_end(&mut buf)
        .map_err(|e| BackupError::Invalid(format!("manifest: {e}")))?;
    if buf.len() > (1 << 20) {
        return Err(BackupError::Invalid("manifest too large".to_string()));
    }
    serde_json::from_slice(&buf).map_err(|e| BackupError::Invalid(format!("invalid manifest: {e}")))
}

fn count_switches(raw: &[u8]) -> SwitchCounts {
    let Ok(doc) = serde_json::from_slice::<serde_json::Value>(raw) else {
        return SwitchCounts::default();
    };
    let count = |key: &str| {
        doc.get(key)
            .and_then(|v| v.as_object())
            .map(|m| m.len())
            .unwrap_or(0)
    };
    SwitchCounts {
        switches: count("switches"),
        scenes: count("scenes"),
        sensors: count("sensors"),
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Note {
    pub code: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileChange {
    pub path: String,
    /// added | changed | same | kept (restore never deletes).
    pub change: String,
    pub size: u64,
    pub current_size: u64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct SwitchCounts {
    pub switches: usize,
    pub scenes: usize,
    pub sensors: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct ManifestSummary {
    pub version: u32,
    pub created_at: String,
    pub trigger: String,
    pub app_version: String,
    #[serde(skip_serializing_if = "is_false")]
    pub redacted: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct RehearseConfig {
    pub present: bool,
    pub valid: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sections_changed: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct RehearseSwitches {
    pub before: SwitchCounts,
    pub after: SwitchCounts,
}

#[derive(Debug, Clone, Serialize)]
pub struct RehearseVersion {
    pub backup: String,
    pub current: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RehearseSecrets {
    /// present | redacted | none (paths only, never values).
    pub state: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RehearseReport {
    pub restorable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manifest: Option<ManifestSummary>,
    pub files: Vec<FileChange>,
    pub config: RehearseConfig,
    pub switches: RehearseSwitches,
    pub version: RehearseVersion,
    pub secrets: RehearseSecrets,
    pub blockers: Vec<Note>,
    pub warnings: Vec<Note>,
}

/// The plain state files a default backup may contain, for UI copy.
pub fn included_files() -> Vec<&'static str> {
    let mut v: Vec<&'static str> = PLAIN_FILES.to_vec();
    v.push("templates/*.template");
    v
}

/// What a default backup deliberately never contains, for UI copy.
pub fn excluded_files() -> Vec<&'static str> {
    vec![
        "homekit/ (pairing identity — use the sealed export)",
        "auth.json (console password hash — sealed export, optional)",
        "actions_secret / ack.json (old action buttons stop working after restore)",
        "history.jsonl / feedback.jsonl (event logs)",
        "logs/",
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "fnp-backup-test-{}-{}-{tag}",
            std::process::id(),
            crate::hex(&crate::random_bytes(4))
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn seed(dir: &Path) {
        std::fs::write(
            dir.join("config.yml"),
            "frigate:\n  server: http://f:5000\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("switches.json"),
            r#"{"version":1,"switches":{"global":{"enabled":true}},"scenes":{},"sensors":{}}"#,
        )
        .unwrap();
        std::fs::write(dir.join("mute.json"), "{}").unwrap();
        std::fs::create_dir_all(dir.join("templates")).unwrap();
        std::fs::write(dir.join("templates/plaintext.template"), "hi").unwrap();
        // Secrets that must never enter a default backup.
        std::fs::create_dir_all(dir.join("homekit")).unwrap();
        std::fs::write(
            dir.join("homekit/identity.json"),
            r#"{"private":"HKSECRET"}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("auth.json"),
            r#"{"enabled":true,"hash":"AUTHSECRET"}"#,
        )
        .unwrap();
        std::fs::write(dir.join("actions_secret"), "ACTIONSECRET").unwrap();
        // A template symlink into a secret must not be followed.
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            dir.join("actions_secret"),
            dir.join("templates/evil.template"),
        )
        .unwrap();
        std::fs::write(dir.join("history.jsonl"), "{}\n").unwrap();
    }

    #[test]
    fn create_excludes_secrets_and_restore_round_trips() {
        let dir = temp_dir("roundtrip");
        seed(&dir);
        let paths = BackupPaths::in_dir(&dir);
        let info = paths.create("manual", "v1.0.0-rs.2").unwrap();
        assert!(info.files.contains(&"config.yml".to_string()));
        assert!(
            info.files
                .contains(&"templates/plaintext.template".to_string())
        );
        assert!(
            !info.files.contains(&"templates/evil.template".to_string()),
            "template symlink must not enter the backup: {:?}",
            info.files
        );
        let data = paths.read(&info.name).unwrap();
        for secret in ["HKSECRET", "AUTHSECRET", "ACTIONSECRET"] {
            assert!(
                !data.windows(secret.len()).any(|w| w == secret.as_bytes()),
                "default backup leaked {secret}"
            );
        }
        // Archive file itself is 0600.
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join("backups").join(&info.name))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);

        // Mutate live state, restore, expect the snapshot back + 0600.
        std::fs::write(dir.join("config.yml"), "changed: true\n").unwrap();
        let (manifest, pre) = paths.restore(&data, "v1.0.0-rs.2").unwrap();
        assert_eq!(manifest.trigger, "manual");
        assert!(pre.contains("pre-restore"));
        assert_eq!(
            std::fs::read_to_string(dir.join("config.yml")).unwrap(),
            "frigate:\n  server: http://f:5000\n"
        );
        let mode = std::fs::metadata(dir.join("config.yml"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "restored state files are 0600");
        // HomeKit/auth untouched by restore.
        assert!(dir.join("homekit/identity.json").exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn go_format_archive_validates() {
        // Hand-built exactly like Go backup.Create: deflated entries,
        // manifest last, RFC3339 created_at, version 1.
        let dir = temp_dir("goformat");
        seed(&dir);
        let paths = BackupPaths::in_dir(&dir);
        let config = b"frigate:\n  server: http://go:5000\n".to_vec();
        let mut contents = BTreeMap::new();
        contents.insert("config.yml".to_string(), config.clone());
        let manifest = Manifest {
            version: 1,
            created_at: "2026-12-01T10:00:00+08:00".to_string(),
            trigger: "manual".to_string(),
            app_version: "v0.27.0".to_string(),
            redacted: false,
            files: vec![FileEntry {
                path: "config.yml".to_string(),
                size: config.len() as u64,
                sha256: sha256_hex(&config),
            }],
        };
        let data = build_zip(&manifest, &contents).unwrap();
        let report = paths.rehearse(&data, "v1.0.0-rs.2");
        assert!(report.restorable, "{report:?}");
        assert_eq!(report.version.backup, "v0.27.0");
        let (_, pre) = paths.restore(&data, "v1.0.0-rs.2").unwrap();
        assert!(!pre.is_empty());
        assert!(
            std::fs::read_to_string(dir.join("config.yml"))
                .unwrap()
                .contains("go:5000")
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn tampered_or_hostile_archives_are_rejected() {
        let dir = temp_dir("hostile");
        seed(&dir);
        let paths = BackupPaths::in_dir(&dir);
        let info = paths.create("manual", "v1").unwrap();
        let data = paths.read(&info.name).unwrap();

        // Checksum tamper: rebuild with a lying manifest.
        let (mut manifest, contents) = paths.validate(&data).unwrap();
        manifest.files[0].sha256 = "0".repeat(64);
        let bad = build_zip(&manifest, &contents).unwrap();
        assert!(paths.validate(&bad).is_err());

        // Unlisted entry riding along (homekit identity smuggling).
        let (manifest, mut contents) = paths.validate(&data).unwrap();
        contents.insert("homekit/identity.json".to_string(), b"{}".to_vec());
        let bad = build_zip(&manifest, &contents).unwrap();
        let err = paths.validate(&bad).unwrap_err().to_string();
        assert!(err.contains("unexpected"), "{err}");

        // Listed but not allow-listed path.
        let mut manifest2 = manifest.clone();
        manifest2.files.push(FileEntry {
            path: "../auth.json".to_string(),
            size: 2,
            sha256: sha256_hex(b"{}"),
        });
        let mut contents2 = contents.clone();
        contents2.remove("homekit/identity.json");
        contents2.insert("../auth.json".to_string(), b"{}".to_vec());
        let bad = build_zip(&manifest2, &contents2).unwrap();
        assert!(paths.validate(&bad).is_err());

        // Not a zip / no manifest.
        assert!(paths.validate(b"hello").is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn redacted_archive_cannot_restore() {
        let dir = temp_dir("redacted");
        seed(&dir);
        let paths = BackupPaths::in_dir(&dir);
        let info = paths.create("manual", "v1").unwrap();
        let data = paths.read(&info.name).unwrap();
        let redacted = paths
            .redact(&data, Some(b"frigate:\n  server: REDACTED\n".to_vec()))
            .unwrap();
        let report = paths.rehearse(&redacted, "v1");
        assert!(!report.restorable);
        assert_eq!(report.secrets.state, "redacted");
        assert!(matches!(
            paths.restore(&redacted, "v1"),
            Err(BackupError::Redacted)
        ));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn retention_prunes_only_own_archives() {
        let dir = temp_dir("retention");
        seed(&dir);
        let paths = BackupPaths::in_dir(&dir);
        std::fs::create_dir_all(dir.join("backups")).unwrap();
        std::fs::write(dir.join("backups/keep-me.zip"), b"user file").unwrap();
        for _ in 0..(RETENTION + 3) {
            paths.create("manual", "v1").unwrap();
        }
        let infos = paths.list().unwrap();
        let ours = infos
            .iter()
            .filter(|i| i.name.starts_with("backup-"))
            .count();
        assert_eq!(ours, RETENTION);
        assert!(dir.join("backups/keep-me.zip").exists());
        std::fs::remove_dir_all(&dir).ok();
    }
}
