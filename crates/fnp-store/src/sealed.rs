//! Passphrase-sealed export of the pairing identity (SPEC §6.4,
//! M3-C): `homekit/` plus, optionally, `auth.json` — the one item
//! the default backup deliberately never carries. `actions_secret`
//! is never exported (restoring it would resurrect old action
//! buttons; buttons issued before a move stop working, by design).
//!
//! ## Algorithm choice
//!
//! Argon2id (memory-hard KDF, RFC 9106) + XChaCha20-Poly1305
//! (AEAD, 24-byte random nonce so nonce reuse is not a concern),
//! via the RustCrypto `argon2` / `chacha20poly1305` crates — pure
//! Rust, no OpenSSL/C dependency, musl-static friendly. This is the
//! age-format security level with a stronger KDF than age's scrypt
//! stanza; the trade-off is no `age` CLI interop, accepted because
//! the only consumer is this product's own import and the container
//! is versioned for future migration. Parameters: m=64MiB, t=3,
//! p=1 (OWASP password-storage guidance class; ~0.5s on a NAS CPU),
//! 16-byte random salt, 32-byte key. The full header (magic,
//! version, KDF parameters, salt, nonce) is the AEAD associated
//! data, so parameter tampering fails authentication. Decrypt-side
//! parameter bounds reject memory/CPU-exhaustion headers before any
//! KDF work. Payload is a zip (same writer as backups) with an
//! inner manifest + per-file SHA-256, validated after decryption;
//! entry allow-list is `homekit/**` and `auth.json` only.
//!
//! ## Sensitivity
//!
//! The plaintext is the HomeKit bridge private key material and
//! pairing records (and optionally the console password hash).
//! Anyone holding the file plus the passphrase can impersonate the
//! bridge in the Home app. The passphrase is the only protection:
//! minimum 8 characters enforced here, a long passphrase is the
//! operator's responsibility, and there is no recovery path.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use zeroize::Zeroize;

const MAGIC: &[u8; 8] = b"FNPSEAL1";
const FORMAT_VERSION: u16 = 1;
/// Default Argon2id parameters for new exports.
pub const KDF_M_KIB: u32 = 64 * 1024;
pub const KDF_T: u32 = 3;
pub const KDF_P: u32 = 1;
/// Decrypt-side bounds (a hostile header must not OOM the box).
const KDF_M_MAX_KIB: u32 = 256 * 1024;
const KDF_T_MAX: u32 = 10;
const KDF_P_MAX: u32 = 8;
pub const MIN_PASSPHRASE_CHARS: usize = 8;
const MAX_PAYLOAD_BYTES: usize = 64 << 20;
const MAX_ENTRIES: usize = 1024;

#[derive(Debug, Clone)]
pub struct SealedPaths {
    /// Directory holding the pairing identity (`homekit/`).
    pub homekit_dir: PathBuf,
    /// Console password file, exported only when requested.
    pub auth_file: PathBuf,
}

#[derive(Debug)]
pub enum SealedError {
    /// Wrong passphrase or corrupted/tampered file. Deliberately one
    /// message: AEAD cannot (and should not) distinguish them, but
    /// the operator is told plainly instead of a generic failure.
    WrongPassphraseOrCorrupt,
    Invalid(String),
    Io(std::io::Error),
}

impl std::fmt::Display for SealedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SealedError::WrongPassphraseOrCorrupt => write!(
                f,
                "口令错误或文件已损坏 (wrong passphrase or corrupted sealed export)"
            ),
            SealedError::Invalid(m) => write!(f, "{m}"),
            SealedError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for SealedError {}

impl From<std::io::Error> for SealedError {
    fn from(e: std::io::Error) -> Self {
        SealedError::Io(e)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct InnerManifest {
    kind: String,
    version: u32,
    created_at: String,
    app_version: String,
    includes_auth: bool,
    files: Vec<crate::backup::FileEntry>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SealedExportInfo {
    pub files: Vec<String>,
    pub includes_auth: bool,
    pub size: usize,
    /// Entries skipped because they were symlinks (never followed).
    pub skipped_symlinks: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SealedImportInfo {
    pub files: Vec<String>,
    pub auth_imported: bool,
    /// Previous `homekit/` was renamed here, never deleted.
    pub preserved_previous_homekit: Option<String>,
    pub warnings: Vec<String>,
}

fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    crate::hex(&h.finalize())
}

fn derive_key(
    passphrase: &str,
    salt: &[u8],
    m_kib: u32,
    t: u32,
    p: u32,
) -> Result<[u8; 32], SealedError> {
    let params = argon2::Params::new(m_kib, t, p, Some(32))
        .map_err(|e| SealedError::Invalid(format!("invalid KDF parameters: {e}")))?;
    let argon = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
    let mut key = [0u8; 32];
    argon
        .hash_password_into(passphrase.as_bytes(), salt, &mut key)
        .map_err(|e| SealedError::Invalid(format!("key derivation failed: {e}")))?;
    Ok(key)
}

fn header_bytes(m_kib: u32, t: u32, p: u32, salt: &[u8], nonce: &[u8]) -> Vec<u8> {
    let mut header = Vec::with_capacity(8 + 2 + 4 + 4 + 4 + 16 + 24);
    header.extend_from_slice(MAGIC);
    header.extend_from_slice(&FORMAT_VERSION.to_be_bytes());
    header.extend_from_slice(&m_kib.to_be_bytes());
    header.extend_from_slice(&t.to_be_bytes());
    header.extend_from_slice(&p.to_be_bytes());
    header.extend_from_slice(salt);
    header.extend_from_slice(nonce);
    header
}

const HEADER_LEN: usize = 8 + 2 + 4 + 4 + 4 + 16 + 24;

/// Encrypt a payload. Split from export so tests can round-trip
/// without a filesystem layout.
pub fn seal(passphrase: &str, payload: &[u8]) -> Result<Vec<u8>, SealedError> {
    if passphrase.chars().count() < MIN_PASSPHRASE_CHARS {
        return Err(SealedError::Invalid(format!(
            "passphrase must be at least {MIN_PASSPHRASE_CHARS} characters; it is the only protection for the pairing identity"
        )));
    }
    if payload.len() > MAX_PAYLOAD_BYTES {
        return Err(SealedError::Invalid(
            "sealed payload exceeds the size cap".to_string(),
        ));
    }
    use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce, aead::Aead};
    let salt = crate::random_bytes(16);
    let nonce = crate::random_bytes(24);
    let header = header_bytes(KDF_M_KIB, KDF_T, KDF_P, &salt, &nonce);
    let mut key = derive_key(passphrase, &salt, KDF_M_KIB, KDF_T, KDF_P)?;
    let cipher = XChaCha20Poly1305::new(chacha20poly1305::Key::from_slice(&key));
    let ciphertext = cipher
        .encrypt(
            XNonce::from_slice(&nonce),
            chacha20poly1305::aead::Payload {
                msg: payload,
                aad: &header,
            },
        )
        .map_err(|_| SealedError::Invalid("encryption failed".to_string()));
    key.zeroize();
    let ciphertext = ciphertext?;
    let mut out = header;
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

/// Decrypt a sealed payload. Wrong passphrase and tampering both
/// surface as [`SealedError::WrongPassphraseOrCorrupt`].
pub fn unseal(passphrase: &str, data: &[u8]) -> Result<Vec<u8>, SealedError> {
    use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce, aead::Aead};
    if data.len() < HEADER_LEN + 16 {
        return Err(SealedError::Invalid(
            "not a sealed export (file too small)".to_string(),
        ));
    }
    if data.len() > MAX_PAYLOAD_BYTES + HEADER_LEN + 16 {
        return Err(SealedError::Invalid(
            "sealed export exceeds the size cap".to_string(),
        ));
    }
    let header = &data[..HEADER_LEN];
    if &header[..8] != MAGIC {
        return Err(SealedError::Invalid(
            "not a frigate-notify-plus sealed export (bad magic)".to_string(),
        ));
    }
    let version = u16::from_be_bytes([header[8], header[9]]);
    if version != FORMAT_VERSION {
        return Err(SealedError::Invalid(format!(
            "unsupported sealed export version {version}"
        )));
    }
    let read_u32 = |at: usize| u32::from_be_bytes(header[at..at + 4].try_into().unwrap());
    let (m_kib, t, p) = (read_u32(10), read_u32(14), read_u32(18));
    if m_kib == 0 || m_kib > KDF_M_MAX_KIB || t == 0 || t > KDF_T_MAX || p == 0 || p > KDF_P_MAX {
        return Err(SealedError::Invalid(
            "sealed export KDF parameters out of bounds".to_string(),
        ));
    }
    let salt = &header[22..38];
    let nonce = &header[38..62];
    let mut key = derive_key(passphrase, salt, m_kib, t, p)?;
    let cipher = XChaCha20Poly1305::new(chacha20poly1305::Key::from_slice(&key));
    let plaintext = cipher.decrypt(
        XNonce::from_slice(nonce),
        chacha20poly1305::aead::Payload {
            msg: &data[HEADER_LEN..],
            aad: header,
        },
    );
    key.zeroize();
    plaintext.map_err(|_| SealedError::WrongPassphraseOrCorrupt)
}

fn collect_homekit(
    dir: &Path,
    prefix: &str,
    out: &mut BTreeMap<String, Vec<u8>>,
    skipped: &mut Vec<String>,
) -> Result<(), SealedError> {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        let archive_path = format!("{prefix}{name}");
        let meta = std::fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            skipped.push(archive_path);
        } else if meta.is_dir() {
            collect_homekit(&path, &format!("{archive_path}/"), out, skipped)?;
        } else if meta.is_file() {
            if out.len() >= MAX_ENTRIES {
                return Err(SealedError::Invalid(
                    "homekit directory has too many files".to_string(),
                ));
            }
            out.insert(archive_path, std::fs::read(&path)?);
        }
    }
    Ok(())
}

impl SealedPaths {
    pub fn homekit_present(&self) -> bool {
        self.homekit_dir.is_dir()
            && std::fs::read_dir(&self.homekit_dir)
                .map(|mut e| e.next().is_some())
                .unwrap_or(false)
    }

    pub fn auth_present(&self) -> bool {
        self.auth_file.is_file()
    }

    /// Build the sealed export bytes. Fails explicitly when there is
    /// nothing to export (no pairing data and auth not requested /
    /// absent) instead of sealing an empty shell.
    pub fn export(
        &self,
        passphrase: &str,
        include_auth: bool,
        app_version: &str,
    ) -> Result<(Vec<u8>, SealedExportInfo), SealedError> {
        let mut contents = BTreeMap::new();
        let mut skipped = Vec::new();
        collect_homekit(&self.homekit_dir, "homekit/", &mut contents, &mut skipped)?;
        let homekit_files = contents.len();
        let mut includes_auth = false;
        if include_auth {
            match std::fs::read(&self.auth_file) {
                Ok(data) => {
                    contents.insert("auth.json".to_string(), data);
                    includes_auth = true;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    return Err(SealedError::Invalid(
                        "auth.json not found; nothing to include (set a console password first, or export without auth)"
                            .to_string(),
                    ));
                }
                Err(e) => return Err(e.into()),
            }
        }
        if homekit_files == 0 && !includes_auth {
            return Err(SealedError::Invalid(
                "no HomeKit pairing data found to export".to_string(),
            ));
        }
        let manifest = InnerManifest {
            kind: "fnp-sealed-export".to_string(),
            version: 1,
            created_at: crate::now_rfc3339(),
            app_version: app_version.to_string(),
            includes_auth,
            files: contents
                .iter()
                .map(|(path, data)| crate::backup::FileEntry {
                    path: path.clone(),
                    size: data.len() as u64,
                    sha256: sha256_hex(data),
                })
                .collect(),
        };
        let payload = build_payload_zip(&manifest, &contents)?;
        let sealed = seal(passphrase, &payload)?;
        Ok((
            sealed.clone(),
            SealedExportInfo {
                files: contents.keys().cloned().collect(),
                includes_auth,
                size: sealed.len(),
                skipped_symlinks: skipped,
            },
        ))
    }

    /// Decrypt and apply a sealed export. The current `homekit/`
    /// is renamed aside (`homekit.pre-import-<ts>`), never deleted;
    /// `auth.json` is backed up before replacement. Any failure
    /// before the swap leaves live state untouched.
    pub fn import(&self, passphrase: &str, data: &[u8]) -> Result<SealedImportInfo, SealedError> {
        let payload = unseal(passphrase, data)?;
        let (manifest, contents) = parse_payload_zip(&payload)?;
        // Cross-validate manifest vs contents and the auth shape
        // BEFORE touching live state: a mismatch must leave the
        // current identity and password exactly as they were.
        let has_auth = contents.contains_key("auth.json");
        if manifest.includes_auth != has_auth {
            return Err(SealedError::Invalid(
                "sealed manifest includes_auth does not match its contents".to_string(),
            ));
        }
        if let Some(auth) = contents.get("auth.json") {
            let shape_ok = serde_json::from_slice::<serde_json::Value>(auth)
                .map(|v| v.is_object())
                .unwrap_or(false);
            if !shape_ok {
                return Err(SealedError::Invalid(
                    "sealed auth.json is not a JSON object; refusing to replace the console password"
                        .to_string(),
                ));
            }
        }
        if contents.is_empty() {
            return Err(SealedError::Invalid(
                "sealed export contained nothing to import".to_string(),
            ));
        }
        let mut warnings = vec![
            "actions_secret is never exported: action buttons issued before the move stop working"
                .to_string(),
        ];
        if manifest.includes_auth {
            warnings.push(
                "console password replaced by the imported auth.json; existing sessions are invalidated"
                    .to_string(),
            );
        }

        // Stage homekit files into a sibling temp dir first.
        let parent = self
            .homekit_dir
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."));
        std::fs::create_dir_all(&parent)?;
        // Unique per import (second-resolution stamps collided on
        // same-second concurrent imports).
        let stamp = format!(
            "{}-{}-{}",
            crate::now_rfc3339().replace([':', '-'], ""),
            std::process::id(),
            crate::hex(&crate::random_bytes(4))
        );
        let staging = parent.join(format!(".homekit-import-{stamp}"));
        let _ = std::fs::remove_dir_all(&staging);
        let homekit_entries: Vec<(&String, &Vec<u8>)> = contents
            .iter()
            .filter(|(path, _)| path.starts_with("homekit/"))
            .collect();
        let mut preserved: Option<String> = None;
        if !homekit_entries.is_empty() {
            let stage_result = (|| -> Result<(), SealedError> {
                for (archive_path, content) in &homekit_entries {
                    let rel = archive_path.strip_prefix("homekit/").unwrap();
                    let dest = staging.join(rel);
                    crate::atomic_write_0600(&dest, content)?;
                }
                Ok(())
            })();
            if let Err(e) = stage_result {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(e);
            }
            if self.homekit_dir.exists() {
                let aside = parent.join(format!("homekit.pre-import-{stamp}"));
                std::fs::rename(&self.homekit_dir, &aside).map_err(|e| {
                    let _ = std::fs::remove_dir_all(&staging);
                    SealedError::Io(e)
                })?;
                preserved = Some(aside.display().to_string());
            }
            if let Err(e) = std::fs::rename(&staging, &self.homekit_dir) {
                // Try to put the previous identity back.
                if let Some(aside) = &preserved {
                    let _ = std::fs::rename(aside, &self.homekit_dir);
                }
                let _ = std::fs::remove_dir_all(&staging);
                return Err(SealedError::Io(e));
            }
        }

        let mut auth_imported = false;
        if let Some(auth) = contents.get("auth.json") {
            if let Ok(current) = std::fs::read_to_string(&self.auth_file) {
                crate::write_backup(&self.auth_file, &current);
            }
            if let Err(e) = crate::atomic_write_0600(&self.auth_file, auth) {
                // Roll the homekit swap back so a failed import is
                // all-or-nothing, not a half-moved identity.
                if !homekit_entries.is_empty() && self.homekit_dir.exists() {
                    let _ = std::fs::remove_dir_all(&self.homekit_dir);
                    if let Some(aside) = &preserved {
                        let _ = std::fs::rename(aside, &self.homekit_dir);
                    }
                }
                return Err(SealedError::Io(e));
            }
            auth_imported = true;
        }
        if homekit_entries.is_empty() && !auth_imported {
            return Err(SealedError::Invalid(
                "sealed export contained nothing to import".to_string(),
            ));
        }
        warnings.push(
            "the HomeKit bridge restarts onto the imported pairing identity automatically when enabled; when disabled it picks it up on next enable"
                .to_string(),
        );
        Ok(SealedImportInfo {
            files: contents.keys().cloned().collect(),
            auth_imported,
            preserved_previous_homekit: preserved,
            warnings,
        })
    }
}

fn build_payload_zip(
    manifest: &InnerManifest,
    contents: &BTreeMap<String, Vec<u8>>,
) -> Result<Vec<u8>, SealedError> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .unix_permissions(0o600);
    for (name, data) in contents {
        writer
            .start_file(name, options)
            .map_err(|e| SealedError::Invalid(format!("zip write {name}: {e}")))?;
        writer.write_all(data)?;
    }
    let manifest_json = serde_json::to_string_pretty(manifest)
        .map_err(|e| SealedError::Invalid(format!("manifest encode: {e}")))?;
    writer
        .start_file("manifest.json", options)
        .map_err(|e| SealedError::Invalid(format!("zip write manifest: {e}")))?;
    writer.write_all(manifest_json.as_bytes())?;
    Ok(writer
        .finish()
        .map_err(|e| SealedError::Invalid(format!("zip finish: {e}")))?
        .into_inner())
}

fn parse_payload_zip(
    payload: &[u8],
) -> Result<(InnerManifest, BTreeMap<String, Vec<u8>>), SealedError> {
    let mut archive = zip::ZipArchive::new(Cursor::new(payload.to_vec()))
        .map_err(|e| SealedError::Invalid(format!("sealed payload is not a zip: {e}")))?;
    if archive.len() > MAX_ENTRIES + 1 {
        return Err(SealedError::Invalid(
            "sealed payload has too many entries".to_string(),
        ));
    }
    let manifest: InnerManifest = {
        let mut file = archive
            .by_name("manifest.json")
            .map_err(|_| SealedError::Invalid("sealed payload has no manifest".to_string()))?;
        let mut buf = Vec::new();
        file.by_ref().take((1 << 20) + 1).read_to_end(&mut buf)?;
        serde_json::from_slice(&buf)
            .map_err(|e| SealedError::Invalid(format!("invalid sealed manifest: {e}")))?
    };
    if manifest.kind != "fnp-sealed-export" || manifest.version != 1 {
        return Err(SealedError::Invalid(
            "sealed payload manifest kind/version not recognised".to_string(),
        ));
    }
    let listed: std::collections::HashSet<&str> =
        manifest.files.iter().map(|f| f.path.as_str()).collect();
    let mut seen = std::collections::HashSet::new();
    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| SealedError::Invalid(format!("zip entry {i}: {e}")))?;
        let name = entry.name().to_string();
        if !seen.insert(name.clone()) {
            return Err(SealedError::Invalid(format!(
                "sealed payload contains duplicate entry {name:?}"
            )));
        }
        if name != "manifest.json" && !listed.contains(name.as_str()) {
            return Err(SealedError::Invalid(format!(
                "sealed payload contains unexpected file {name:?}"
            )));
        }
    }
    let mut contents = BTreeMap::new();
    for entry in &manifest.files {
        if !valid_payload_path(&entry.path) {
            return Err(SealedError::Invalid(format!(
                "sealed payload contains unexpected file {:?}",
                entry.path
            )));
        }
        let mut file = archive.by_name(&entry.path).map_err(|_| {
            SealedError::Invalid(format!(
                "sealed payload is missing {:?} listed in its manifest",
                entry.path
            ))
        })?;
        let mut buf = Vec::new();
        file.by_ref()
            .take((MAX_PAYLOAD_BYTES as u64) + 1)
            .read_to_end(&mut buf)?;
        if buf.len() as u64 != entry.size || sha256_hex(&buf) != entry.sha256.to_lowercase() {
            return Err(SealedError::Invalid(format!(
                "{}: integrity check failed",
                entry.path
            )));
        }
        contents.insert(entry.path.clone(), buf);
    }
    Ok((manifest, contents))
}

/// Allow-list: `auth.json` or a relative path under `homekit/` with
/// no escapes. `actions_secret` is rejected like everything else.
fn valid_payload_path(path: &str) -> bool {
    if path == "auth.json" {
        return true;
    }
    let Some(rel) = path.strip_prefix("homekit/") else {
        return false;
    };
    !rel.is_empty()
        && !rel.starts_with('/')
        && !rel.contains('\\')
        && rel
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "fnp-sealed-test-{}-{}-{tag}",
            std::process::id(),
            crate::hex(&crate::random_bytes(4))
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn seal_unseal_round_trip_and_wrong_passphrase() {
        let sealed = seal("correct horse battery", b"pairing-private-key").unwrap();
        assert!(
            !sealed.windows(19).any(|w| w == b"pairing-private-key"),
            "plaintext must not appear in the sealed bytes"
        );
        assert_eq!(
            unseal("correct horse battery", &sealed).unwrap(),
            b"pairing-private-key"
        );
        let err = unseal("wrong passphrase!", &sealed).unwrap_err();
        assert!(matches!(err, SealedError::WrongPassphraseOrCorrupt));
        assert!(err.to_string().contains("口令错误"));
        // Tamper with a header parameter: AAD catches it.
        let mut tampered = sealed.clone();
        tampered[13] ^= 1;
        assert!(unseal("correct horse battery", &tampered).is_err());
        // Tamper with ciphertext.
        let mut tampered = sealed.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 1;
        assert!(matches!(
            unseal("correct horse battery", &tampered),
            Err(SealedError::WrongPassphraseOrCorrupt)
        ));
        // Short passphrase refused at export.
        assert!(seal("short", b"x").is_err());
        // Hostile KDF parameters rejected before derivation.
        let mut hostile = sealed.clone();
        hostile[10..14].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(matches!(
            unseal("correct horse battery", &hostile),
            Err(SealedError::Invalid(_))
        ));
    }

    #[test]
    fn export_import_round_trip_preserves_previous() {
        let src = temp_dir("src");
        std::fs::create_dir_all(src.join("homekit")).unwrap();
        std::fs::write(src.join("homekit/identity.json"), r#"{"private":"HK1"}"#).unwrap();
        std::fs::write(src.join("homekit/pairing-a.json"), r#"{"name":"iphone"}"#).unwrap();
        std::fs::write(src.join("auth.json"), r#"{"enabled":true,"hash":"H"}"#).unwrap();
        std::fs::write(src.join("actions_secret"), "NEVER-EXPORT").unwrap();
        let src_paths = SealedPaths {
            homekit_dir: src.join("homekit"),
            auth_file: src.join("auth.json"),
        };
        let (sealed, info) = src_paths
            .export("a-long-passphrase", true, "v1.0.0-rs.2")
            .unwrap();
        assert!(info.includes_auth);
        assert_eq!(info.files.len(), 3);
        assert!(
            !sealed.windows(12).any(|w| w == b"NEVER-EXPORT"),
            "actions_secret must never be exported"
        );

        let dst = temp_dir("dst");
        std::fs::create_dir_all(dst.join("homekit")).unwrap();
        std::fs::write(dst.join("homekit/identity.json"), r#"{"private":"OLD"}"#).unwrap();
        let dst_paths = SealedPaths {
            homekit_dir: dst.join("homekit"),
            auth_file: dst.join("auth.json"),
        };
        // Wrong passphrase: explicit error, live state untouched.
        assert!(matches!(
            dst_paths.import("not-the-passphrase", &sealed),
            Err(SealedError::WrongPassphraseOrCorrupt)
        ));
        assert_eq!(
            std::fs::read_to_string(dst.join("homekit/identity.json")).unwrap(),
            r#"{"private":"OLD"}"#
        );

        let imported = dst_paths.import("a-long-passphrase", &sealed).unwrap();
        assert!(imported.auth_imported);
        assert_eq!(
            std::fs::read_to_string(dst.join("homekit/identity.json")).unwrap(),
            r#"{"private":"HK1"}"#
        );
        assert!(dst.join("homekit/pairing-a.json").exists());
        assert!(dst.join("auth.json").exists());
        let preserved = imported.preserved_previous_homekit.unwrap();
        assert!(
            Path::new(&preserved).join("identity.json").exists(),
            "previous identity preserved aside, not deleted"
        );
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dst.join("homekit/identity.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        std::fs::remove_dir_all(&src).ok();
        std::fs::remove_dir_all(&dst).ok();
    }

    #[test]
    fn import_manifest_mismatch_leaves_live_state_untouched() {
        // Manifest claims auth but contents carry none (and a
        // malformed auth shape): both rejected before any swap.
        let dst = temp_dir("mismatch");
        std::fs::create_dir_all(dst.join("homekit")).unwrap();
        std::fs::write(dst.join("homekit/identity.json"), r#"{"private":"OLD"}"#).unwrap();
        std::fs::write(dst.join("auth.json"), r#"{"enabled":true,"hash":"KEEP"}"#).unwrap();
        let dst_paths = SealedPaths {
            homekit_dir: dst.join("homekit"),
            auth_file: dst.join("auth.json"),
        };
        let craft = |includes_auth: bool, contents: BTreeMap<String, Vec<u8>>| {
            let manifest = InnerManifest {
                kind: "fnp-sealed-export".into(),
                version: 1,
                created_at: crate::now_rfc3339(),
                app_version: "test".into(),
                includes_auth,
                files: contents
                    .iter()
                    .map(|(path, data)| crate::backup::FileEntry {
                        path: path.clone(),
                        size: data.len() as u64,
                        sha256: sha256_hex(data),
                    })
                    .collect(),
            };
            seal(
                "a-long-passphrase",
                &build_payload_zip(&manifest, &contents).unwrap(),
            )
            .unwrap()
        };
        let mut only_homekit = BTreeMap::new();
        only_homekit.insert(
            "homekit/identity.json".to_string(),
            br#"{"private":"NEW"}"#.to_vec(),
        );
        let sealed = craft(true, only_homekit);
        assert!(matches!(
            dst_paths.import("a-long-passphrase", &sealed),
            Err(SealedError::Invalid(_))
        ));
        let mut bad_auth = BTreeMap::new();
        bad_auth.insert("auth.json".to_string(), b"not-json".to_vec());
        bad_auth.insert(
            "homekit/identity.json".to_string(),
            br#"{"private":"NEW"}"#.to_vec(),
        );
        let sealed = craft(true, bad_auth);
        assert!(matches!(
            dst_paths.import("a-long-passphrase", &sealed),
            Err(SealedError::Invalid(_))
        ));
        assert_eq!(
            std::fs::read_to_string(dst.join("homekit/identity.json")).unwrap(),
            r#"{"private":"OLD"}"#,
            "live identity untouched"
        );
        assert_eq!(
            std::fs::read_to_string(dst.join("auth.json")).unwrap(),
            r#"{"enabled":true,"hash":"KEEP"}"#,
            "live auth untouched"
        );
        std::fs::remove_dir_all(&dst).ok();
    }

    #[test]
    fn export_without_pairing_data_fails_explicitly() {
        let dir = temp_dir("empty");
        let paths = SealedPaths {
            homekit_dir: dir.join("homekit"),
            auth_file: dir.join("auth.json"),
        };
        assert!(paths.export("a-long-passphrase", false, "v1").is_err());
        assert!(paths.export("a-long-passphrase", true, "v1").is_err());
        std::fs::remove_dir_all(&dir).ok();
    }
}
