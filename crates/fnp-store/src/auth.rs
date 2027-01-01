//! Console password, byte-compatible with the Go `auth.json`
//! (`{enabled,salt,hash,iterations}`, PBKDF2-HMAC-SHA256, 210k rounds,
//! 16-byte salt, 32-byte key, standard base64). Old passwords log in
//! unchanged (SPEC §3.1). Default is no password, with the risk surfaced
//! to the UI — the refactor must not lock out upgrading users.

use base64::{Engine, engine::general_purpose::STANDARD};
use hmac::{Hmac, Mac};
use serde_json::{Value as Json, json};
use sha2::Sha256;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub const PBKDF2_ITERATIONS: u32 = 210_000;
pub const MIN_PASSWORD_LEN: usize = 8;
const SESSION_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
const MAX_LOGIN_FAILS: u32 = 5;
const LOGIN_LOCKOUT: Duration = Duration::from_secs(5 * 60);
/// Session/attempt tables are capped so a LAN flooder cannot grow
/// them without bound (oldest sessions evicted first).
const MAX_SESSIONS: usize = 32;
const MAX_ATTEMPT_KEYS: usize = 1024;
/// Bounds for a stored credential: iterations/hash/salt outside
/// these are a corrupt (or hostile) file, not a login to attempt —
/// an unbounded iterations count is a CPU DoS on every login.
const MAX_ITERATIONS: u64 = 2_000_000;
const MIN_SALT_LEN: usize = 8;
const MAX_SALT_LEN: usize = 64;
const MIN_HASH_LEN: usize = 16;
const MAX_HASH_LEN: usize = 64;

#[derive(Debug)]
pub enum AuthError {
    NotEnabled,
    IncorrectPassword,
    TooManyAttempts,
    PasswordTooShort,
    /// auth.json exists but is corrupt/inconsistent. Fail closed:
    /// never degrade to "no password" (that hands the console to
    /// whoever sets the first password after a truncation).
    Corrupt(String),
    /// File changed on disk since load; refusing to overwrite.
    ExternalChange,
    Io(std::io::Error),
}

impl std::fmt::Display for AuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotEnabled => write!(f, "console auth is not enabled"),
            Self::IncorrectPassword => write!(f, "incorrect password"),
            Self::TooManyAttempts => write!(f, "too many failed attempts; try again later"),
            Self::PasswordTooShort => {
                write!(f, "password must be at least {MIN_PASSWORD_LEN} characters")
            }
            Self::Corrupt(m) => write!(
                f,
                "auth.json is corrupt ({m}); refusing to start with auth disabled. Fix the file, or move it aside to reset the console password"
            ),
            Self::ExternalChange => {
                write!(
                    f,
                    "auth.json changed on disk since it was loaded; reload before changing the password"
                )
            }
            Self::Io(e) => write!(f, "auth io error: {e}"),
        }
    }
}
impl std::error::Error for AuthError {}

pub fn pbkdf2_hmac_sha256(password: &[u8], salt: &[u8], iterations: u32, dklen: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(dklen);
    let mut block_index = 1u32;
    while out.len() < dklen {
        let mut mac = Hmac::<Sha256>::new_from_slice(password).expect("hmac key");
        mac.update(salt);
        mac.update(&block_index.to_be_bytes());
        let mut u = mac.finalize().into_bytes().to_vec();
        let mut t = u.clone();
        for _ in 1..iterations {
            let mut mac = Hmac::<Sha256>::new_from_slice(password).expect("hmac key");
            mac.update(&u);
            u = mac.finalize().into_bytes().to_vec();
            for (a, b) in t.iter_mut().zip(u.iter()) {
                *a ^= b;
            }
        }
        out.extend_from_slice(&t);
        block_index += 1;
    }
    out.truncate(dklen);
    out
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[derive(Debug, Clone)]
pub struct AuthStore {
    root: Json,
    path: Option<PathBuf>,
    /// Hash of the file contents as loaded/last written.
    loaded_hash: Option<String>,
    sessions: HashMap<String, Instant>,
    attempts: HashMap<String, (u32, Option<Instant>)>,
}

impl Default for AuthStore {
    fn default() -> Self {
        Self::fresh()
    }
}

impl AuthStore {
    pub fn fresh() -> Self {
        Self {
            root: json!({"enabled": false, "salt": "", "hash": "", "iterations": 0}),
            path: None,
            loaded_hash: None,
            sessions: HashMap::new(),
            attempts: HashMap::new(),
        }
    }

    /// Parse auth.json contents. Any structural problem is Corrupt:
    /// a present-but-broken password file must fail closed, never
    /// read as "no password set".
    pub fn load_str(text: &str) -> Result<Self, AuthError> {
        if text.trim().is_empty() {
            return Err(AuthError::Corrupt("file is empty".into()));
        }
        let root: Json = serde_json::from_str(text)
            .map_err(|e| AuthError::Corrupt(format!("invalid JSON: {e}")))?;
        crate::reject_duplicate_keys(text).map_err(AuthError::Corrupt)?;
        let obj = root
            .as_object()
            .ok_or_else(|| AuthError::Corrupt("root is not an object".into()))?;
        let enabled = obj
            .get("enabled")
            .and_then(|v| v.as_bool())
            .ok_or_else(|| AuthError::Corrupt("enabled is missing or not a bool".into()))?;
        let salt = obj
            .get("salt")
            .and_then(|v| v.as_str())
            .ok_or_else(|| AuthError::Corrupt("salt is missing or not a string".into()))?;
        let hash = obj
            .get("hash")
            .and_then(|v| v.as_str())
            .ok_or_else(|| AuthError::Corrupt("hash is missing or not a string".into()))?;
        let iterations = obj
            .get("iterations")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| AuthError::Corrupt("iterations is missing or not an integer".into()))?;
        if enabled {
            let salt_len = STANDARD
                .decode(salt)
                .map(|b| b.len())
                .map_err(|_| AuthError::Corrupt("salt is not valid base64".into()))?;
            let hash_len = STANDARD
                .decode(hash)
                .map(|b| b.len())
                .map_err(|_| AuthError::Corrupt("hash is not valid base64".into()))?;
            if !(MIN_SALT_LEN..=MAX_SALT_LEN).contains(&salt_len) {
                return Err(AuthError::Corrupt(format!(
                    "salt length {salt_len} out of bounds"
                )));
            }
            if !(MIN_HASH_LEN..=MAX_HASH_LEN).contains(&hash_len) {
                return Err(AuthError::Corrupt(format!(
                    "hash length {hash_len} out of bounds"
                )));
            }
            if iterations == 0 || iterations > MAX_ITERATIONS {
                return Err(AuthError::Corrupt(format!(
                    "iterations {iterations} out of bounds"
                )));
            }
        } else if !salt.is_empty() || !hash.is_empty() || iterations != 0 {
            // Disabled but carrying credential material is ambiguous
            // (half-written disable? hand edit?) — fail closed.
            return Err(AuthError::Corrupt(
                "enabled=false but salt/hash/iterations are set".into(),
            ));
        }
        let mut store = Self::fresh();
        store.root = root;
        store.loaded_hash = Some(crate::content_hash(text));
        Ok(store)
    }

    pub fn load_file(path: &std::path::Path) -> Result<Self, AuthError> {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                let mut store = Self::load_str(&text)?;
                store.path = Some(path.to_path_buf());
                Ok(store)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let mut store = Self::fresh();
                store.path = Some(path.to_path_buf());
                Ok(store)
            }
            Err(e) => Err(AuthError::Io(e)),
        }
    }

    pub fn enabled(&self) -> bool {
        self.root
            .get("enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            && self
                .root
                .get("hash")
                .and_then(|v| v.as_str())
                .map(|h| !h.is_empty())
                .unwrap_or(false)
    }

    pub fn verify(&self, password: &str) -> bool {
        if !self.enabled() {
            return false;
        }
        let salt = self
            .root
            .get("salt")
            .and_then(|v| v.as_str())
            .and_then(|s| STANDARD.decode(s).ok());
        let want = self
            .root
            .get("hash")
            .and_then(|v| v.as_str())
            .and_then(|s| STANDARD.decode(s).ok());
        let iterations = self
            .root
            .get("iterations")
            .and_then(|v| v.as_u64())
            .unwrap_or(PBKDF2_ITERATIONS as u64) as u32;
        match (salt, want) {
            (Some(salt), Some(want)) if iterations > 0 && !want.is_empty() => {
                let got = pbkdf2_hmac_sha256(password.as_bytes(), &salt, iterations, want.len());
                constant_time_eq(&got, &want)
            }
            _ => false,
        }
    }

    fn save(&mut self) -> Result<(), AuthError> {
        if let Some(path) = self.path.clone() {
            match std::fs::read_to_string(&path) {
                Ok(on_disk) => {
                    if self.loaded_hash.as_deref() != Some(crate::content_hash(&on_disk).as_str()) {
                        return Err(AuthError::ExternalChange);
                    }
                    crate::write_backup(&path, &on_disk);
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    if self.loaded_hash.is_some() {
                        return Err(AuthError::ExternalChange);
                    }
                }
                Err(e) => return Err(AuthError::Io(e)),
            }
            let text = serde_json::to_string_pretty(&self.root).unwrap_or_default();
            let text = format!("{text}\n");
            crate::atomic_write_0600(&path, text.as_bytes()).map_err(AuthError::Io)?;
            self.loaded_hash = Some(crate::content_hash(&text));
        }
        Ok(())
    }

    fn new_session(&mut self) -> String {
        let now = Instant::now();
        self.sessions.retain(|_, expires| *expires > now);
        while self.sessions.len() >= MAX_SESSIONS {
            // Evict the session closest to expiry (oldest issued).
            let oldest = self
                .sessions
                .iter()
                .min_by_key(|(_, expires)| **expires)
                .map(|(token, _)| token.clone());
            match oldest {
                Some(token) => {
                    self.sessions.remove(&token);
                }
                None => break,
            }
        }
        let token = crate::hex(&crate::random_bytes(32));
        self.sessions.insert(token.clone(), now + SESSION_TTL);
        token
    }

    /// Shared failure accounting for login and current-password
    /// checks (change/disable): per-remote lockout, bounded table.
    /// Returns Err(TooManyAttempts) while the remote is locked.
    fn check_attempt_lock(&mut self, remote: &str) -> Result<(), AuthError> {
        let now = Instant::now();
        if let Some((_, Some(until))) = self.attempts.get(remote) {
            if now < *until {
                return Err(AuthError::TooManyAttempts);
            }
        }
        Ok(())
    }

    fn record_attempt_failure(&mut self, remote: &str) {
        let now = Instant::now();
        if self.attempts.len() >= MAX_ATTEMPT_KEYS && !self.attempts.contains_key(remote) {
            // Prune expired locks; if still full, drop the lock that
            // expires soonest rather than growing without bound.
            self.attempts
                .retain(|_, (_, until)| until.map(|u| u > now).unwrap_or(false));
            if self.attempts.len() >= MAX_ATTEMPT_KEYS {
                let soonest = self
                    .attempts
                    .iter()
                    .min_by_key(|(_, (_, until))| *until)
                    .map(|(k, _)| k.clone());
                if let Some(k) = soonest {
                    self.attempts.remove(&k);
                }
            }
        }
        let entry = self.attempts.entry(remote.to_string()).or_insert((0, None));
        entry.0 += 1;
        if entry.0 >= MAX_LOGIN_FAILS {
            entry.0 = 0;
            entry.1 = Some(now + LOGIN_LOCKOUT);
        }
    }

    /// Set/change password. When already enabled, `current` must match
    /// (rate-limited per remote, same lockout as login, so a stolen
    /// session cannot guess `current` without bound).
    /// All sessions are revoked except the returned new one (Go parity).
    pub fn set_password(&mut self, current: Option<&str>, next: &str) -> Result<String, AuthError> {
        self.set_password_from(current, next, "local")
    }

    pub fn set_password_from(
        &mut self,
        current: Option<&str>,
        next: &str,
        remote: &str,
    ) -> Result<String, AuthError> {
        if next.chars().count() < MIN_PASSWORD_LEN {
            return Err(AuthError::PasswordTooShort);
        }
        if self.enabled() {
            let key = format!("change:{remote}");
            self.check_attempt_lock(&key)?;
            if !current.map(|c| self.verify(c)).unwrap_or(false) {
                self.record_attempt_failure(&key);
                return Err(AuthError::IncorrectPassword);
            }
            self.attempts.remove(&key);
        }
        let salt = crate::random_bytes(16);
        let hash = pbkdf2_hmac_sha256(next.as_bytes(), &salt, PBKDF2_ITERATIONS, 32);
        let previous_root = self.root.clone();
        if let Some(obj) = self.root.as_object_mut() {
            obj.insert("enabled".into(), Json::Bool(true));
            obj.insert("salt".into(), Json::String(STANDARD.encode(&salt)));
            obj.insert("hash".into(), Json::String(STANDARD.encode(&hash)));
            obj.insert("iterations".into(), Json::from(PBKDF2_ITERATIONS));
        }
        if let Err(e) = self.save() {
            self.root = previous_root;
            return Err(e);
        }
        self.sessions.clear();
        Ok(self.new_session())
    }

    pub fn disable(&mut self, current: &str) -> Result<(), AuthError> {
        self.disable_from(current, "local")
    }

    pub fn disable_from(&mut self, current: &str, remote: &str) -> Result<(), AuthError> {
        if !self.enabled() {
            return Ok(());
        }
        let key = format!("change:{remote}");
        self.check_attempt_lock(&key)?;
        if !self.verify(current) {
            self.record_attempt_failure(&key);
            return Err(AuthError::IncorrectPassword);
        }
        self.attempts.remove(&key);
        let previous_root = self.root.clone();
        if let Some(obj) = self.root.as_object_mut() {
            obj.insert("enabled".into(), Json::Bool(false));
            obj.insert("salt".into(), Json::String(String::new()));
            obj.insert("hash".into(), Json::String(String::new()));
            obj.insert("iterations".into(), Json::from(0));
        }
        if let Err(e) = self.save() {
            self.root = previous_root;
            return Err(e);
        }
        self.sessions.clear();
        Ok(())
    }

    pub fn login(&mut self, password: &str, remote: &str) -> Result<String, AuthError> {
        if !self.enabled() {
            return Err(AuthError::NotEnabled);
        }
        self.check_attempt_lock(remote)?;
        if !self.verify(password) {
            self.record_attempt_failure(remote);
            return Err(AuthError::IncorrectPassword);
        }
        self.attempts.remove(remote);
        Ok(self.new_session())
    }

    pub fn logout(&mut self, token: &str) {
        self.sessions.remove(token);
    }

    pub fn valid_token(&mut self, token: &str) -> bool {
        if token.is_empty() {
            return false;
        }
        match self.sessions.get(token) {
            Some(expires) if Instant::now() < *expires => true,
            Some(_) => {
                self.sessions.remove(token);
                false
            }
            None => false,
        }
    }

    /// When auth is disabled every request counts as authenticated (Go).
    pub fn authenticated(&mut self, token: &str) -> bool {
        !self.enabled() || self.valid_token(token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pbkdf2_known_vector() {
        // RFC 7914 PBKDF2-HMAC-SHA256 vector, c=1, dkLen=32.
        let dk = pbkdf2_hmac_sha256(b"password", b"salt", 1, 32);
        assert_eq!(
            crate::hex(&dk),
            "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b"
        );
    }
}
