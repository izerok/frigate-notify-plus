//! Update banner backend (SPEC §5.2 M3, Go parity:
//! `api/v1/version_check.go`). The console banner asks the API;
//! the server checks the public GitHub releases feed at most every
//! 6 hours and caches the answer. It never downloads or installs
//! anything — the banner links to the release page and the
//! operator upgrades the way they always have. Failures are
//! silent: a dead network or a rate-limited feed just means no
//! banner, with a shorter retry throttle so a broken route is not
//! hammered. `alerts.general.update_check_enabled=false` stops
//! all outbound calls (enforced by the API layer).
//!
//! `FN_RELEASES_URL` overrides the feed URL (test harness /
//! self-hosted mirror), as in Go. The request is never proxied
//! and never inherits env proxies (SPEC §4.3 pitfall 3); on a
//! network that needs a proxy to reach GitHub the check simply
//! stays silent.

use std::time::Duration;

pub const DEFAULT_RELEASES_URL: &str =
    "https://api.github.com/repos/izerok/frigate-notify-plus/releases/latest";
pub const UPDATE_CHECK_TTL_SECS: i64 = 6 * 3600;
pub const UPDATE_CHECK_RETRY_TTL_SECS: i64 = 30 * 60;
/// Rate limit for the console's "check now" button.
pub const FORCE_MIN_INTERVAL_SECS: i64 = 30;

pub fn releases_url() -> String {
    std::env::var("FN_RELEASES_URL")
        .ok()
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| DEFAULT_RELEASES_URL.to_string())
}

/// Compare two version tags (`v0.27.0`, `v1.0.0-rs.2`): numeric
/// core first, a release outranks its prereleases, prerelease
/// identifiers compare dot-wise (numeric < alphanumeric, numeric
/// numerically). Unparseable cores compare as 0.
pub fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    fn parse(v: &str) -> (Vec<u64>, Vec<String>) {
        let v = v.trim().trim_start_matches('v');
        let (core, pre) = match v.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (v, None),
        };
        let core: Vec<u64> = core.split('.').map(|p| p.parse().unwrap_or(0)).collect();
        let pre: Vec<String> = pre
            .map(|p| p.split('.').map(str::to_string).collect())
            .unwrap_or_default();
        (core, pre)
    }
    let (core_a, pre_a) = parse(a);
    let (core_b, pre_b) = parse(b);
    for i in 0..core_a.len().max(core_b.len()) {
        let ord = core_a.get(i).unwrap_or(&0).cmp(core_b.get(i).unwrap_or(&0));
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
    }
    match (pre_a.is_empty(), pre_b.is_empty()) {
        (true, true) => std::cmp::Ordering::Equal,
        (true, false) => std::cmp::Ordering::Greater,
        (false, true) => std::cmp::Ordering::Less,
        (false, false) => {
            for i in 0..pre_a.len().max(pre_b.len()) {
                let (x, y) = (pre_a.get(i), pre_b.get(i));
                let ord = match (x, y) {
                    (None, None) => std::cmp::Ordering::Equal,
                    (None, Some(_)) => std::cmp::Ordering::Less,
                    (Some(_), None) => std::cmp::Ordering::Greater,
                    (Some(x), Some(y)) => match (x.parse::<u64>(), y.parse::<u64>()) {
                        (Ok(xn), Ok(yn)) => xn.cmp(&yn),
                        (Ok(_), Err(_)) => std::cmp::Ordering::Less,
                        (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
                        (Err(_), Err(_)) => x.cmp(y),
                    },
                };
                if ord != std::cmp::Ordering::Equal {
                    return ord;
                }
            }
            std::cmp::Ordering::Equal
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct UpdateCheckState {
    pub latest: String,
    pub release_url: String,
    pub checked_at_unix: Option<i64>,
    pub next_check_unix: i64,
    pub last_error: String,
}

impl UpdateCheckState {
    /// Whether a refresh is due (or forced past the 6h cache but
    /// inside the 30s force rate limit).
    pub fn due(&self, now_unix: i64, force: bool) -> bool {
        if force {
            match self.checked_at_unix {
                Some(at) => now_unix - at >= FORCE_MIN_INTERVAL_SECS,
                None => true,
            }
        } else {
            now_unix >= self.next_check_unix
        }
    }

    pub fn record_success(&mut self, now_unix: i64, tag: String, release_url: String) {
        self.latest = tag;
        self.release_url = release_url;
        self.checked_at_unix = Some(now_unix);
        self.last_error.clear();
        self.next_check_unix = now_unix + UPDATE_CHECK_TTL_SECS;
    }

    /// Silent failure: keep the last known answer, retry sooner.
    pub fn record_failure(&mut self, now_unix: i64, error: String) {
        self.checked_at_unix = Some(now_unix);
        self.last_error = error;
        self.next_check_unix = now_unix + UPDATE_CHECK_RETRY_TTL_SECS;
    }

    pub fn update_available(&self, current: &str) -> bool {
        !self.latest.is_empty()
            && compare_versions(&self.latest, current) == std::cmp::Ordering::Greater
    }
}

/// Fetch `tag_name`/`html_url` from the releases feed. Total
/// timeout 10s (Go parity), body capped at 1MiB.
pub async fn fetch_latest_release(
    url: &str,
    current_version: &str,
) -> Result<(String, String), String> {
    let client = crate::http::build_client(&crate::http::HttpOptions {
        timeout: Duration::from_secs(10),
        proxy: None,
        ..Default::default()
    })
    .map_err(|e| e.message)?;
    let resp = client
        .get(url)
        .header("accept", "application/vnd.github+json")
        .header(
            "user-agent",
            format!("Frigate-Notify-Plus/{current_version}"),
        )
        .send()
        .await
        .map_err(|e| crate::http::classify_reqwest_error(&e).message)?;
    if !resp.status().is_success() {
        return Err(format!("releases feed: HTTP {}", resp.status().as_u16()));
    }
    let mut resp = resp;
    let mut buf: Vec<u8> = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| crate::http::classify_reqwest_error(&e).message)?
    {
        buf.extend_from_slice(&chunk);
        if buf.len() > (1 << 20) {
            return Err("releases feed: response too large".to_string());
        }
    }
    parse_release_feed(&buf)
}

pub fn parse_release_feed(body: &[u8]) -> Result<(String, String), String> {
    let payload: serde_json::Value =
        serde_json::from_slice(body).map_err(|e| format!("releases feed: {e}"))?;
    let tag = payload
        .get("tag_name")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    if tag.is_empty() {
        return Err("releases feed: no tag_name".to_string());
    }
    let html_url = payload
        .get("html_url")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    Ok((tag.to_string(), html_url))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering;

    #[test]
    fn version_comparison() {
        assert_eq!(compare_versions("v0.27.0", "v0.27.0"), Ordering::Equal);
        assert_eq!(compare_versions("v0.28.0", "v0.27.0"), Ordering::Greater);
        assert_eq!(compare_versions("v1.0.0", "v1.0.0-rs.2"), Ordering::Greater);
        assert_eq!(
            compare_versions("v1.0.0-rs.2", "v0.27.0"),
            Ordering::Greater
        );
        // Semver prerelease identifiers compare lexically:
        // "rc" < "rs". Irrelevant for the banner (the feed is
        // /releases/latest, prereleases excluded; GA outranks both).
        assert_eq!(
            compare_versions("v1.0.0-rc.1", "v1.0.0-rs.2"),
            Ordering::Less
        );
        assert_eq!(
            compare_versions("v1.0.0-rs.10", "v1.0.0-rs.2"),
            Ordering::Greater
        );
        assert_eq!(compare_versions("garbage", "v0.1.0"), Ordering::Less);
    }

    #[test]
    fn cache_ttl_and_silent_failure() {
        let mut state = UpdateCheckState::default();
        assert!(state.due(1000, false));
        state.record_success(1000, "v0.28.0".into(), "https://example.invalid".into());
        assert!(!state.due(1000 + 3600, false));
        assert!(state.due(1000 + UPDATE_CHECK_TTL_SECS, false));
        assert!(!state.due(1010, true), "force rate-limited to 30s");
        assert!(state.due(1031, true));
        assert!(state.update_available("v0.27.0"));
        state.record_failure(2000, "network down".into());
        assert_eq!(state.latest, "v0.28.0", "last known answer kept");
        assert_eq!(state.next_check_unix, 2000 + UPDATE_CHECK_RETRY_TTL_SECS);
    }

    #[test]
    fn feed_parsing() {
        let (tag, url) =
            parse_release_feed(br#"{"tag_name":"v0.28.0","html_url":"https://x"}"#).unwrap();
        assert_eq!(tag, "v0.28.0");
        assert_eq!(url, "https://x");
        assert!(parse_release_feed(br#"{"html_url":"https://x"}"#).is_err());
        assert!(parse_release_feed(b"not json").is_err());
    }
}
