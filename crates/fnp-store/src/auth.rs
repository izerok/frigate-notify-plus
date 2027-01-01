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

#[derive(Debug)]
pub enum AuthError {
    NotEnabled,
    IncorrectPassword,
    TooManyAttempts,
    PasswordTooShort,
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

#[derive(Debug)]
pub struct AuthStore {
    root: Json,
    path: Option<PathBuf>,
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
            sessions: HashMap::new(),
            attempts: HashMap::new(),
        }
    }

    pub fn load_str(text: &str) -> Self {
        let mut store = Self::fresh();
        if let Ok(v) = serde_json::from_str::<Json>(text) {
            if v.is_object() {
                store.root = v;
            }
        }
        store
    }

    pub fn load_file(path: &std::path::Path) -> Self {
        let mut store = match std::fs::read_to_string(path) {
            Ok(text) => Self::load_str(&text),
            Err(_) => Self::fresh(),
        };
        store.path = Some(path.to_path_buf());
        store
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

    fn save(&self) -> Result<(), AuthError> {
        if let Some(path) = &self.path {
            let text = serde_json::to_string_pretty(&self.root).unwrap_or_default();
            crate::atomic_write_0600(path, format!("{text}\n").as_bytes())
                .map_err(AuthError::Io)?;
        }
        Ok(())
    }

    fn new_session(&mut self) -> String {
        let token = crate::hex(&crate::random_bytes(32));
        self.sessions
            .insert(token.clone(), Instant::now() + SESSION_TTL);
        token
    }

    /// Set/change password. When already enabled, `current` must match.
    /// All sessions are revoked except the returned new one (Go parity).
    pub fn set_password(&mut self, current: Option<&str>, next: &str) -> Result<String, AuthError> {
        if next.chars().count() < MIN_PASSWORD_LEN {
            return Err(AuthError::PasswordTooShort);
        }
        if self.enabled() && !current.map(|c| self.verify(c)).unwrap_or(false) {
            return Err(AuthError::IncorrectPassword);
        }
        let salt = crate::random_bytes(16);
        let hash = pbkdf2_hmac_sha256(next.as_bytes(), &salt, PBKDF2_ITERATIONS, 32);
        let obj = self.root.as_object_mut().expect("auth root object");
        obj.insert("enabled".into(), Json::Bool(true));
        obj.insert("salt".into(), Json::String(STANDARD.encode(&salt)));
        obj.insert("hash".into(), Json::String(STANDARD.encode(&hash)));
        obj.insert("iterations".into(), Json::from(PBKDF2_ITERATIONS));
        self.save()?;
        self.sessions.clear();
        Ok(self.new_session())
    }

    pub fn disable(&mut self, current: &str) -> Result<(), AuthError> {
        if !self.enabled() {
            return Ok(());
        }
        if !self.verify(current) {
            return Err(AuthError::IncorrectPassword);
        }
        let obj = self.root.as_object_mut().expect("auth root object");
        obj.insert("enabled".into(), Json::Bool(false));
        obj.insert("salt".into(), Json::String(String::new()));
        obj.insert("hash".into(), Json::String(String::new()));
        obj.insert("iterations".into(), Json::from(0));
        self.save()?;
        self.sessions.clear();
        Ok(())
    }

    pub fn login(&mut self, password: &str, remote: &str) -> Result<String, AuthError> {
        if !self.enabled() {
            return Err(AuthError::NotEnabled);
        }
        let now = Instant::now();
        if let Some((_, Some(until))) = self.attempts.get(remote) {
            if now < *until {
                return Err(AuthError::TooManyAttempts);
            }
        }
        if !self.verify(password) {
            let entry = self.attempts.entry(remote.to_string()).or_insert((0, None));
            entry.0 += 1;
            if entry.0 >= MAX_LOGIN_FAILS {
                entry.0 = 0;
                entry.1 = Some(now + LOGIN_LOCKOUT);
            }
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
