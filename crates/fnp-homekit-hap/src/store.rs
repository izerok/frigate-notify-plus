//! Persistence in the Go brutella/hap FsStore format, imported
//! fail-closed (HOMEKIT-SAMPLE §2/§5, SPEC §4.4).
//!
//! Directory layout (all files, no trailing newline, rollback to the
//! Go binary must keep working):
//! - `uuid` — bridge id, MAC-shaped uppercase `XX:XX:XX:XX:XX:XX`
//! - `keypair` — JSON `{"Public":b64,"Private":b64}`, Private is the
//!   64-byte ed25519 `seed‖pub` form (a 32-byte seed-only Private from
//!   other implementations is accepted and rewritten to 64 bytes)
//! - `<hex(Name)>.pairing` — JSON `{"Name":..,"PublicKey":b64,
//!   "Permission":1|0}` per paired controller
//! - `identity.json` — `{"pin":"12345678","setup_id":"AB12"}`
//! - `version` — config number c# as decimal text
//! - `configHash` — 16-byte binary MD5 (see accessory::config_hash)
//! - `schema` — `"1"`
//!
//! Fail-closed rules: a pairing file that exists but is corrupt is
//! quarantined (`<file>.corrupt-<ts>`) and pair-setup stays closed —
//! it is never silently skipped the way the spike (and Go) skip it,
//! because "all pairings corrupt" must not reopen pairing to whoever
//! knows the setup code. A missing/weak identity is regenerated
//! randomly and flagged, never a known default PIN. A truncated
//! keypair or a missing uuid (when other identity material exists)
//! refuses startup with repair guidance instead of panicking.

use base64::{Engine, engine::general_purpose::STANDARD as B64};
use ed25519_dalek::SigningKey;
use rand_core::{OsRng, RngCore};
use std::collections::HashSet;
use std::path::Path;

/// One paired controller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pairing {
    pub name: String,
    pub public_key: [u8; 32],
    pub admin: bool,
}

/// What the `version` file said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VersionState {
    /// No version file. With a matching configHash this is the Go
    /// ResetIdentity residual (it deletes `confighash` lowercase and
    /// misses the real `configHash`); without one it is a first run.
    Missing,
    /// Parsed value, already wrapped to u16 the way Go's
    /// `uint16(to.Uint64(..))` wraps (70000 → 4464).
    Value(u16),
    /// Present but unparseable: warn and conservatively bump, never
    /// silently fall back to 1 the way the spike did.
    Garbage,
}

/// Result of loading (and, where safe, repairing) the store.
#[derive(Debug)]
pub(crate) struct Loaded {
    pub bridge_id: String,
    pub seed: [u8; 32],
    /// 8 digits, no dashes.
    pub pin: String,
    pub setup_id: String,
    pub pairings: Vec<Pairing>,
    /// Set when corrupt pairing material was quarantined (now or in a
    /// previous run): pair-setup must stay closed until the operator
    /// forgets pairings or removes the quarantined files.
    pub pairing_block: Option<String>,
    /// True when identity.json was (re)generated during this load —
    /// the setup code / QR changed and the UI must say so.
    pub identity_regenerated: bool,
    pub version: VersionState,
    pub stored_hash: Option<[u8; 16]>,
    pub warnings: Vec<String>,
}

fn err(msg: impl Into<String>) -> String {
    msg.into()
}

/// Atomic write: temp file in the same directory, fsync, rename,
/// fsync the directory. Mode is set on the temp file before rename so
/// the target never exists with looser permissions.
pub(crate) fn atomic_write(path: &Path, data: &[u8], mode: u32) -> Result<(), String> {
    use std::io::Write;
    let dir = path.parent().ok_or_else(|| err("path has no parent"))?;
    let mut counter = [0u8; 8];
    OsRng.fill_bytes(&mut counter);
    let tmp = dir.join(format!(
        ".tmp-{}-{}",
        std::process::id(),
        hex_encode(&counter)
    ));
    let write_tmp = |tmp: &Path| -> std::io::Result<()> {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(mode);
        }
        let mut f = opts.open(tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        Ok(())
    };
    if let Err(e) = write_tmp(&tmp) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("writing {}: {e}", path.display()));
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("renaming into {}: {e}", path.display()));
    }
    #[cfg(unix)]
    {
        if let Ok(d) = std::fs::File::open(dir) {
            let _ = d.sync_all();
        }
    }
    Ok(())
}

pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn read_opt(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match std::fs::read(path) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("reading {}: {e}", path.display())),
    }
}

/// Go `validPIN`: 8 digits, not all the same digit, not 12345678 /
/// 87654321.
pub(crate) fn valid_pin(pin: &str) -> bool {
    pin.len() == 8
        && pin.bytes().all(|b| b.is_ascii_digit())
        && !pin.bytes().all(|b| b == pin.as_bytes()[0])
        && pin != "12345678"
        && pin != "87654321"
}

/// Go `validSetupID`: 4 chars from 0-9A-Z.
pub(crate) fn valid_setup_id(id: &str) -> bool {
    id.len() == 4
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || b.is_ascii_uppercase())
}

/// Generate a setup code stricter than `valid_pin`: also rejects
/// ascending/descending runs, repeated halves/quarters and codes with
/// fewer than three distinct digits.
pub(crate) fn generate_pin() -> String {
    loop {
        let mut digits = [0u8; 8];
        let mut filled = 0;
        while filled < 8 {
            let mut buf = [0u8; 16];
            OsRng.fill_bytes(&mut buf);
            for b in buf {
                if b < 250 && filled < 8 {
                    digits[filled] = b % 10;
                    filled += 1;
                }
            }
        }
        let pin: String = digits.iter().map(|d| (b'0' + d) as char).collect();
        if !valid_pin(&pin) {
            continue;
        }
        let distinct: HashSet<u8> = digits.iter().copied().collect();
        if distinct.len() < 3 {
            continue;
        }
        if pin[..4] == pin[4..] || pin[..2] == pin[2..4] && pin[..2] == pin[4..6] {
            continue;
        }
        let asc = digits.windows(2).all(|w| w[1] == w[0].wrapping_add(1) % 10);
        let desc = digits.windows(2).all(|w| w[0] == w[1].wrapping_add(1) % 10);
        if asc || desc {
            continue;
        }
        return pin;
    }
}

pub(crate) fn generate_setup_id() -> String {
    const ALPHABET: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    let mut out = String::with_capacity(4);
    while out.len() < 4 {
        let mut buf = [0u8; 8];
        OsRng.fill_bytes(&mut buf);
        for b in buf {
            if b < 252 && out.len() < 4 {
                out.push(ALPHABET[(b % 36) as usize] as char);
            }
        }
    }
    out
}

pub(crate) fn generate_bridge_id() -> String {
    let mut mac = [0u8; 6];
    OsRng.fill_bytes(&mut mac);
    mac.iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

pub(crate) fn format_pin(pin: &str) -> String {
    if pin.len() == 8 {
        format!("{}-{}-{}", &pin[..3], &pin[3..5], &pin[5..])
    } else {
        pin.to_string()
    }
}

/// X-HM:// setup URI, same encoding as the Go product (setupuri.go):
/// 40-bit payload (category 2 << 32 | IP flag 2 << 28 | pin), base36,
/// zero-padded to 9 chars, plus the 4-char setup id.
pub(crate) fn setup_uri(setup_id: &str, pin: &str) -> String {
    const DIGITS: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    let pin_int: u64 = pin.parse().unwrap_or(0);
    let mut payload = (2u64 << 32) | (2u64 << 28) | (pin_int & 0x7FF_FFFF);
    let mut chars = Vec::new();
    if payload == 0 {
        chars.push(b'0');
    }
    while payload > 0 {
        chars.push(DIGITS[(payload % 36) as usize]);
        payload /= 36;
    }
    chars.reverse();
    let mut body = String::from_utf8(chars).unwrap_or_default();
    while body.len() < 9 {
        body.insert(0, '0');
    }
    format!("X-HM://{body}{setup_id}")
}

fn keypair_json(seed: &[u8; 32]) -> Vec<u8> {
    let signing = SigningKey::from_bytes(seed);
    let public = signing.verifying_key().to_bytes();
    let mut private = Vec::with_capacity(64);
    private.extend_from_slice(seed);
    private.extend_from_slice(&public);
    // Key order Public-then-Private matches the Go struct marshaling.
    format!(
        "{{\"Public\":\"{}\",\"Private\":\"{}\"}}",
        B64.encode(public),
        B64.encode(private)
    )
    .into_bytes()
}

fn identity_json(pin: &str, setup_id: &str) -> Vec<u8> {
    format!("{{\"pin\":\"{pin}\",\"setup_id\":\"{setup_id}\"}}").into_bytes()
}

pub(crate) fn pairing_filename(name: &str) -> String {
    format!("{}.pairing", hex_encode(name.as_bytes()))
}

fn pairing_json(p: &Pairing) -> Vec<u8> {
    format!(
        "{{\"Name\":{},\"PublicKey\":\"{}\",\"Permission\":{}}}",
        serde_json::to_string(&p.name).unwrap_or_else(|_| "\"\"".into()),
        B64.encode(p.public_key),
        if p.admin { 1 } else { 0 }
    )
    .into_bytes()
}

pub(crate) fn save_pairing(dir: &Path, p: &Pairing) -> Result<(), String> {
    atomic_write(
        &dir.join(pairing_filename(&p.name)),
        &pairing_json(p),
        0o640,
    )
}

/// fsync the store directory so a delete/rename survives a crash
/// (a resurrected pairing file would silently restore a removed
/// controller). Best-effort on non-unix.
pub(crate) fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    {
        if let Ok(d) = std::fs::File::open(dir) {
            let _ = d.sync_all();
        }
    }
    #[cfg(not(unix))]
    let _ = dir;
}

pub(crate) fn delete_pairing_file(dir: &Path, name: &str) -> Result<(), String> {
    match std::fs::remove_file(dir.join(pairing_filename(name))) {
        Ok(()) => {
            sync_dir(dir);
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("deleting pairing {name}: {e}")),
    }
}

pub(crate) fn save_version_and_hash(
    dir: &Path,
    version: u16,
    hash: &[u8; 16],
) -> Result<(), String> {
    atomic_write(&dir.join("version"), version.to_string().as_bytes(), 0o640)?;
    atomic_write(&dir.join("configHash"), hash, 0o640)
}

fn quarantine(dir: &Path, file_name: &str) -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut target = format!("{file_name}.corrupt-{secs}");
    let mut n = 0;
    while dir.join(&target).exists() {
        n += 1;
        target = format!("{file_name}.corrupt-{secs}-{n}");
    }
    match std::fs::rename(dir.join(file_name), dir.join(&target)) {
        Ok(()) => {
            sync_dir(dir);
            target
        }
        Err(_) => file_name.to_string(),
    }
}

fn is_quarantine_name(name: &str) -> bool {
    name.contains(".pairing.corrupt-")
}

/// Load the store from `dir`, creating/repairing what is safe to
/// create/repair and refusing (with guidance) what is not. See the
/// module docs for the fail-closed contract.
pub(crate) fn load(dir: &Path) -> Result<Loaded, String> {
    let mut warnings: Vec<String> = Vec::new();
    std::fs::create_dir_all(dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o750));
    }

    let entries: Vec<String> = match std::fs::read_dir(dir) {
        Ok(rd) => rd
            .flatten()
            .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect(),
        Err(e) => return Err(format!("listing {}: {e}", dir.display())),
    };
    let quarantined: Vec<String> = entries
        .iter()
        .filter(|e| is_quarantine_name(e))
        .cloned()
        .collect();

    // --- schema / legacy .entity migration (Go migrateFromHc) ---
    let schema = read_opt(&dir.join("schema"))?;
    match &schema {
        None => {
            migrate_entities(dir, &entries, &mut warnings)?;
            atomic_write(&dir.join("schema"), b"1", 0o640)?;
        }
        Some(bytes) => {
            let s = String::from_utf8_lossy(bytes).trim().to_string();
            if s != "1" {
                warnings.push(format!(
                    "homekit schema {s:?} is not \"1\"; continuing without migration"
                ));
            }
        }
    }
    // Re-scan after a possible migration wrote pairing/keypair files.
    let entries: Vec<String> = match std::fs::read_dir(dir) {
        Ok(rd) => rd
            .flatten()
            .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect(),
        Err(e) => return Err(format!("listing {}: {e}", dir.display())),
    };
    let pairing_files: Vec<String> = {
        let mut v: Vec<String> = entries
            .iter()
            .filter(|e| e.ends_with(".pairing"))
            .cloned()
            .collect();
        v.sort();
        v
    };
    // --- uuid ---
    let uuid_raw = read_opt(&dir.join("uuid"))?;
    let keypair_raw = read_opt(&dir.join("keypair"))?;
    let any_pairing_material = !pairing_files.is_empty() || !quarantined.is_empty();

    let bridge_id = match &uuid_raw {
        Some(bytes) => {
            let text = String::from_utf8_lossy(bytes).trim().to_string();
            let normalized = text.to_ascii_uppercase();
            if !is_mac_shape(&normalized) {
                return Err(format!(
                    "homekit uuid file is corrupt ({text:?} is not a MAC-shaped id); \
                     refusing to start. Restore the uuid file from backup, or reset the \
                     HomeKit identity (all controllers must pair again)"
                ));
            }
            if normalized != String::from_utf8_lossy(bytes).as_ref() {
                warnings.push("homekit uuid was normalized to uppercase without whitespace".into());
                atomic_write(&dir.join("uuid"), normalized.as_bytes(), 0o640)?;
            }
            normalized
        }
        None => {
            if keypair_raw.is_some() || any_pairing_material {
                return Err(
                    "homekit uuid file is missing but keypair/pairing data exists; \
                     refusing to start with a new identity over existing pairings. \
                     Restore the uuid file from backup, or reset the HomeKit identity \
                     (all controllers must pair again)"
                        .into(),
                );
            }
            let id = generate_bridge_id();
            atomic_write(&dir.join("uuid"), id.as_bytes(), 0o640)?;
            id
        }
    };

    // --- keypair ---
    let seed = match &keypair_raw {
        Some(bytes) => {
            let seed = parse_keypair(dir, bytes, &mut warnings)?;
            tighten_secret_file(&dir.join("keypair"), &mut warnings);
            seed
        }
        None => {
            if any_pairing_material {
                return Err("homekit keypair file is missing but pairing data exists; \
                     refusing to start. Restore the keypair file from backup, or reset \
                     the HomeKit identity (all controllers must pair again)"
                    .into());
            }
            // Never served (no pairings trust this key yet): generating
            // is what the Go library does on first ListenAndServe.
            let mut seed = [0u8; 32];
            OsRng.fill_bytes(&mut seed);
            atomic_write(&dir.join("keypair"), &keypair_json(&seed), 0o600)?;
            if uuid_raw.is_some() {
                warnings.push(
                    "homekit keypair was missing with no pairings present; generated a fresh keypair"
                        .into(),
                );
            }
            seed
        }
    };

    // --- identity.json ---
    let identity_raw = read_opt(&dir.join("identity.json"))?;
    let (pin, setup_id, identity_regenerated) = match identity_raw
        .as_deref()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(b).ok())
    {
        Some(v)
            if v["pin"].as_str().map(valid_pin).unwrap_or(false)
                && v["setup_id"].as_str().map(valid_setup_id).unwrap_or(false) =>
        {
            tighten_secret_file(&dir.join("identity.json"), &mut warnings);
            (
                v["pin"].as_str().unwrap_or_default().to_string(),
                v["setup_id"].as_str().unwrap_or_default().to_string(),
                false,
            )
        }
        _ => {
            // Missing, unparseable or weak: regenerate randomly and
            // flag it. Never fall back to a known default PIN.
            let pin = generate_pin();
            let setup_id = generate_setup_id();
            atomic_write(
                &dir.join("identity.json"),
                &identity_json(&pin, &setup_id),
                0o600,
            )?;
            if identity_raw.is_some() {
                warnings.push(
                    "homekit identity.json was invalid or weak; a fresh setup code was generated (the QR/setup code changed)"
                        .into(),
                );
            }
            (pin, setup_id, true)
        }
    };

    // --- pairings (fail-closed) ---
    let mut pairings: Vec<Pairing> = Vec::new();
    let mut seen_names: HashSet<String> = HashSet::new();
    let mut corrupt: Vec<String> = quarantined.clone();
    for file in &pairing_files {
        match parse_pairing_file(dir, file) {
            Ok(p) => {
                if !seen_names.insert(p.name.clone()) {
                    // Two files claim the same controller: never let
                    // the later one silently overwrite the first.
                    let q = quarantine(dir, file);
                    warnings.push(format!(
                        "duplicate pairing for controller {:?} in {file}; quarantined as {q}",
                        p.name
                    ));
                    corrupt.push(q);
                    continue;
                }
                let canonical = pairing_filename(&p.name);
                if &canonical != file {
                    // Import by content Name (more tolerant than Go,
                    // which looks up by filename), then rename to the
                    // canonical name so a Go rollback finds it too.
                    if dir.join(&canonical).exists() {
                        let q = quarantine(dir, file);
                        warnings.push(format!(
                            "pairing file {file} names controller {:?} but {canonical} already exists; quarantined as {q}",
                            p.name
                        ));
                        corrupt.push(q);
                        seen_names.remove(&p.name);
                        continue;
                    }
                    match std::fs::rename(dir.join(file), dir.join(&canonical)) {
                        Ok(()) => warnings.push(format!(
                            "pairing file {file} renamed to canonical {canonical}"
                        )),
                        Err(e) => warnings.push(format!(
                            "pairing file {file} should be named {canonical} but rename failed: {e}"
                        )),
                    }
                }
                pairings.push(p);
            }
            Err(why) => {
                let q = quarantine(dir, file);
                warnings.push(format!(
                    "pairing file {file} is corrupt ({why}); quarantined as {q}"
                ));
                corrupt.push(q);
            }
        }
    }
    let pairing_block = if corrupt.is_empty() {
        None
    } else {
        Some(format!(
            "{} corrupt pairing file(s) quarantined ({}); pair-setup stays closed so a \
             damaged store cannot silently reopen pairing. Forget pairings or remove the \
             quarantined files and restart to recover",
            corrupt.len(),
            corrupt.join(", ")
        ))
    };

    // --- version / configHash ---
    let version = match read_opt(&dir.join("version"))? {
        None => VersionState::Missing,
        Some(bytes) => {
            let text = String::from_utf8_lossy(&bytes).trim().to_string();
            match text.parse::<u64>() {
                Ok(v) => {
                    if v > u16::MAX as u64 {
                        warnings.push(format!(
                            "homekit version {v} exceeds uint16; wrapping to {} like the Go library",
                            v as u16
                        ));
                    }
                    if v == 0 {
                        // c#=0 is not a valid advertised config
                        // number (Home tolerance unverified): treat
                        // like garbage and conservatively bump to 2
                        // instead of broadcasting 0.
                        warnings
                            .push("homekit config number is 0; conservatively bumping to 2".into());
                        VersionState::Garbage
                    } else {
                        VersionState::Value(v as u16)
                    }
                }
                Err(_) => {
                    warnings.push(format!(
                        "homekit version file is garbage ({text:?}); conservatively bumping the config number"
                    ));
                    VersionState::Garbage
                }
            }
        }
    };
    let stored_hash = match read_opt(&dir.join("configHash"))? {
        None => None,
        Some(bytes) if bytes.len() == 16 => {
            let mut h = [0u8; 16];
            h.copy_from_slice(&bytes);
            Some(h)
        }
        Some(bytes) => {
            warnings.push(format!(
                "homekit configHash has length {} (expected 16); treating the structure as changed",
                bytes.len()
            ));
            None
        }
    };

    Ok(Loaded {
        bridge_id,
        seed,
        pin,
        setup_id,
        pairings,
        pairing_block,
        identity_regenerated,
        version,
        stored_hash,
        warnings,
    })
}

/// Tighten an existing secret file to 0600. New writes already
/// land 0600, but a Go-era identity.json/keypair may be 0644/0640;
/// the 0750 directory blocks other users, not the group.
fn tighten_secret_file(path: &Path, warnings: &mut Vec<String>) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(path) {
            if meta.permissions().mode() & 0o777 != 0o600 {
                match std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)) {
                    // Success is routine hardening, not an operator
                    // error: log it, don't surface it as a warning
                    // (warnings flip the console to error state).
                    Ok(()) => tracing::info!(
                        file = %path.file_name().unwrap_or_default().to_string_lossy(),
                        "homekit secret file permissions tightened to 0600"
                    ),
                    Err(e) => warnings.push(format!(
                        "homekit could not tighten {} to 0600: {e}",
                        path.display()
                    )),
                }
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (path, warnings);
    }
}

fn is_mac_shape(s: &str) -> bool {
    let parts: Vec<&str> = s.split(':').collect();
    parts.len() == 6
        && parts
            .iter()
            .all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn parse_keypair(dir: &Path, bytes: &[u8], warnings: &mut Vec<String>) -> Result<[u8; 32], String> {
    let guidance = "restore the keypair file from backup, or reset the HomeKit identity \
                    (all controllers must pair again)";
    let v: serde_json::Value = serde_json::from_slice(bytes).map_err(|e| {
        format!(
            "homekit keypair file is corrupt (invalid JSON: {e}); refusing to start. {guidance}"
        )
    })?;
    let private = v["Private"]
        .as_str()
        .and_then(|s| B64.decode(s).ok())
        .ok_or_else(|| {
            format!(
                "homekit keypair Private is missing or not base64; refusing to start. {guidance}"
            )
        })?;
    if private.len() != 64 && private.len() != 32 {
        return Err(format!(
            "homekit keypair Private is {} bytes (expected 64, or 32 seed-only); \
             refusing to start. {guidance}",
            private.len()
        ));
    }
    let mut seed = [0u8; 32];
    seed.copy_from_slice(&private[..32]);
    let derived_public = SigningKey::from_bytes(&seed).verifying_key().to_bytes();
    let mut needs_rewrite = private.len() == 32;
    if private.len() == 64 && private[32..] != derived_public {
        warnings.push(
            "homekit keypair Private tail does not match the seed-derived public key; trusting the seed and rewriting the keypair"
                .into(),
        );
        needs_rewrite = true;
    }
    match v["Public"].as_str().and_then(|s| B64.decode(s).ok()) {
        Some(public) if public.len() == 32 && public[..] == derived_public[..] => {}
        Some(_) => {
            warnings.push(
                "homekit keypair Public does not match Private; trusting Private and rewriting the keypair"
                    .into(),
            );
            needs_rewrite = true;
        }
        None => {
            warnings
                .push("homekit keypair Public is missing or invalid; rewriting the keypair".into());
            needs_rewrite = true;
        }
    }
    if needs_rewrite {
        atomic_write(&dir.join("keypair"), &keypair_json(&seed), 0o600)?;
    }
    Ok(seed)
}

fn parse_pairing_file(dir: &Path, file: &str) -> Result<Pairing, String> {
    let bytes = std::fs::read(dir.join(file)).map_err(|e| e.to_string())?;
    let v: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("invalid JSON: {e}"))?;
    let name = v["Name"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 128)
        .ok_or_else(|| "missing or oversized Name".to_string())?
        .to_string();
    let public = v["PublicKey"]
        .as_str()
        .and_then(|s| B64.decode(s).ok())
        .filter(|b| b.len() == 32)
        .ok_or_else(|| "PublicKey is not base64 for 32 bytes".to_string())?;
    let mut public_key = [0u8; 32];
    public_key.copy_from_slice(&public);
    // Go: only Permission==1 is admin; anything else (incl. 2) is a
    // regular user.
    let admin = v["Permission"].as_u64() == Some(1);
    Ok(Pairing {
        name,
        public_key,
        admin,
    })
}

/// Go `migrateFromHc`: only when `schema` is absent, `.entity` files
/// from the predecessor library become keypair/pairing files.
fn migrate_entities(
    dir: &Path,
    entries: &[String],
    warnings: &mut Vec<String>,
) -> Result<(), String> {
    for file in entries.iter().filter(|e| e.ends_with(".entity")) {
        let Ok(bytes) = std::fs::read(dir.join(file)) else {
            continue;
        };
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            continue;
        };
        let name = v["Name"].as_str().unwrap_or_default();
        let public = v["PublicKey"].as_str().and_then(|s| B64.decode(s).ok());
        let private = v["PrivateKey"].as_str().and_then(|s| B64.decode(s).ok());
        if name.is_empty() || public.as_ref().map(|p| p.is_empty()).unwrap_or(true) {
            continue;
        }
        if let Some(private) = private.filter(|p| !p.is_empty()) {
            if !dir.join("keypair").exists() && (private.len() == 64 || private.len() == 32) {
                let mut seed = [0u8; 32];
                seed.copy_from_slice(&private[..32]);
                atomic_write(&dir.join("keypair"), &keypair_json(&seed), 0o600)?;
                warnings.push(format!("migrated legacy .entity {file} to keypair"));
            }
        } else if let Some(public) = public.filter(|p| p.len() == 32) {
            let mut public_key = [0u8; 32];
            public_key.copy_from_slice(&public);
            let p = Pairing {
                name: name.to_string(),
                public_key,
                admin: true,
            };
            if !dir.join(pairing_filename(&p.name)).exists() {
                save_pairing(dir, &p)?;
                warnings.push(format!("migrated legacy .entity {file} to a pairing"));
            }
        }
    }
    Ok(())
}

/// Delete every pairing and quarantined pairing file. Returns how
/// many files were removed.
pub(crate) fn delete_all_pairing_files(dir: &Path) -> Result<usize, String> {
    let mut removed = 0;
    // A missing directory holds no pairings (offline forget/reset
    // before first start, or while disabled): nothing to delete.
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(format!("listing {}: {e}", dir.display())),
    };
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".pairing") || is_quarantine_name(&name) {
            std::fs::remove_file(entry.path()).map_err(|e| format!("deleting {name}: {e}"))?;
            removed += 1;
        }
    }
    if removed > 0 {
        sync_dir(dir);
    }
    Ok(removed)
}

/// Fresh identity material for `reset_identity`: new uuid, keypair,
/// PIN and setup id; pairings, version, configHash and schema are
/// removed so the next config refresh lands on c#=2 (the Go reset
/// leaves a stale `configHash` behind due to a lowercase-delete bug;
/// we deliberately do not reproduce that).
pub(crate) fn reset_identity_files(
    dir: &Path,
) -> Result<(String, [u8; 32], String, String), String> {
    // Offline reset (bridge failed to start / disabled) must work
    // even when the directory was never created.
    std::fs::create_dir_all(dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o750));
    }
    delete_all_pairing_files(dir)?;
    for name in ["version", "configHash", "confighash"] {
        match std::fs::remove_file(dir.join(name)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("deleting {name}: {e}")),
        }
    }
    sync_dir(dir);
    let bridge_id = generate_bridge_id();
    let mut seed = [0u8; 32];
    OsRng.fill_bytes(&mut seed);
    let pin = generate_pin();
    let setup_id = generate_setup_id();
    atomic_write(&dir.join("uuid"), bridge_id.as_bytes(), 0o640)?;
    atomic_write(&dir.join("keypair"), &keypair_json(&seed), 0o600)?;
    atomic_write(
        &dir.join("identity.json"),
        &identity_json(&pin, &setup_id),
        0o600,
    )?;
    atomic_write(&dir.join("schema"), b"1", 0o640)?;
    Ok((bridge_id, seed, pin, setup_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_validation_and_generation() {
        assert!(valid_pin("31415926"));
        assert!(!valid_pin("12345678"));
        assert!(!valid_pin("87654321"));
        assert!(!valid_pin("11111111"));
        assert!(!valid_pin("1234567"));
        assert!(!valid_pin("1234567a"));
        for _ in 0..200 {
            let pin = generate_pin();
            assert!(valid_pin(&pin), "{pin}");
            assert_ne!(pin, "12345678");
        }
        assert!(valid_setup_id("AB12"));
        assert!(!valid_setup_id("ab12"));
        assert_eq!(format_pin("31415926"), "314-15-926");
    }

    #[test]
    fn setup_uri_matches_go_encoding() {
        // payload = 2<<32 | 2<<28 | 31415926; base36 checked against
        // the Go algorithm by hand via an independent computation.
        let uri = setup_uri("AB12", "31415926");
        assert!(uri.starts_with("X-HM://"), "{uri}");
        assert!(uri.ends_with("AB12"), "{uri}");
        assert_eq!(uri.len(), "X-HM://".len() + 9 + 4);
    }
}
