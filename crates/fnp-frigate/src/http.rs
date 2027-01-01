//! Shared HTTP client construction + error classification.
//!
//! Connection pitfalls (SPEC §4.3): every client starts from
//! `no_proxy()` so env proxies are never inherited (pitfall 3);
//! Frigate traffic is never proxied; a total timeout is always set
//! because `connect_timeout` alone does not fire on fake-DNS hangs;
//! rustls certificate errors classify as `config`, decode errors as
//! `config` (pitfall 5) — the library's own flags misclassify both.

use fnp_core::failure::{Failure, FailureClass};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct HttpOptions {
    /// Total request timeout (always set).
    pub timeout: Duration,
    pub connect_timeout: Duration,
    pub ignoressl: bool,
    pub cookie_store: bool,
    /// Explicit proxy URL (`http://`, `https://`, `socks5://`,
    /// `socks5h://`); `None`/`direct` = no proxy. Frigate callers
    /// always pass `None`.
    pub proxy: Option<String>,
    /// Hosts/CIDRs that bypass the proxy (Go `no_proxy` semantics).
    pub no_proxy: Vec<String>,
}

impl Default for HttpOptions {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(10),
            connect_timeout: Duration::from_secs(5),
            ignoressl: false,
            cookie_store: false,
            proxy: None,
            no_proxy: Vec::new(),
        }
    }
}

/// Embedded Mozilla roots (webpki-roots) + ring provider, so HTTPS
/// works in the scratch image with no system CA store (SPEC §4.5).
/// `None` only if rustls rejects the default protocol versions;
/// callers then fall back to reqwest defaults rather than failing.
// ring is chosen deliberately (single provider, size gate);
// its lack of post-quantum groups is accepted for M1.
#[allow(deprecated)]
fn webpki_tls_config() -> Option<rustls::ClientConfig> {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let mut config = rustls::ClientConfig::builder_with_provider(std::sync::Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .ok()?
    .with_root_certificates(roots)
    .with_no_client_auth();
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Some(config)
}

pub fn build_client(opts: &HttpOptions) -> Result<reqwest::Client, Failure> {
    let mut builder = reqwest::Client::builder()
        // Pitfall 3: never inherit env proxies.
        .no_proxy()
        .timeout(opts.timeout)
        .connect_timeout(opts.connect_timeout)
        .cookie_store(opts.cookie_store)
        .user_agent(concat!("frigate-notify-plus/", env!("CARGO_PKG_VERSION")));
    if opts.ignoressl {
        builder = builder.danger_accept_invalid_certs(true);
    } else if let Some(tls) = webpki_tls_config() {
        builder = builder.use_preconfigured_tls(tls);
    }
    if let Some(proxy_url) = opts
        .proxy
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty() && *p != "direct")
    {
        let no_proxy = opts.no_proxy.clone();
        let proxy_url = proxy_url.to_string();
        let proxy = reqwest::Proxy::custom(move |url| {
            let host = url.host_str().unwrap_or_default();
            if host_bypasses_proxy(host, &no_proxy) {
                None
            } else {
                Some(proxy_url.clone())
            }
        });
        builder = builder.proxy(proxy);
    }
    builder.build().map_err(|e| {
        Failure::config(format!(
            "HTTP client build failed: {}",
            sanitize(&e.to_string())
        ))
    })
}

/// Go `no_proxy` matching: exact host, domain suffix (`.example.com`
/// or `example.com` matches subdomains), `*`, and IPv4 CIDR ranges.
pub fn host_bypasses_proxy(host: &str, no_proxy: &[String]) -> bool {
    let host = host.trim().trim_matches(['[', ']']).to_lowercase();
    for entry in no_proxy {
        let entry = entry.trim().to_lowercase();
        if entry.is_empty() {
            continue;
        }
        if entry == "*" || entry == host {
            return true;
        }
        if let Some((network, prefix)) = entry.split_once('/') {
            if let (Some(host_ip), Some(net_ip), Ok(prefix)) = (
                parse_ipv4(&host),
                parse_ipv4(network),
                prefix.parse::<u32>(),
            ) {
                if prefix <= 32 {
                    let mask = if prefix == 0 {
                        0
                    } else {
                        u32::MAX << (32 - prefix)
                    };
                    if host_ip & mask == net_ip & mask {
                        return true;
                    }
                }
            }
            continue;
        }
        let domain = entry.trim_start_matches('.');
        if host == domain || host.ends_with(&format!(".{domain}")) {
            return true;
        }
    }
    false
}

fn parse_ipv4(s: &str) -> Option<u32> {
    let mut parts = s.split('.');
    let mut value: u32 = 0;
    for _ in 0..4 {
        let octet: u32 = parts.next()?.parse().ok()?;
        if octet > 255 {
            return None;
        }
        value = (value << 8) | octet;
    }
    if parts.next().is_some() {
        return None;
    }
    Some(value)
}

/// Strip URLs (which may embed tokens) from error text before it
/// reaches logs or the ledger.
pub fn sanitize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for token in text.split_whitespace() {
        if token.contains("://") {
            out.push_str("<url> ");
        } else {
            out.push_str(token);
            out.push(' ');
        }
    }
    out.trim().to_string()
}

/// Classify a reqwest error into the six classes with the
/// CONNECT-TEST special cases. Certificate errors hide in the
/// source chain behind `is_connect()`; decode errors are config
/// (the peer is not Frigate / a proxy returned an HTML login page).
pub fn classify_reqwest_error(err: &reqwest::Error) -> Failure {
    if err.is_timeout() {
        return Failure::timeout("request timed out");
    }
    if err.is_decode() {
        return Failure::config(
            "response was not valid JSON (地址对但返回不对：peer may not be Frigate)",
        );
    }
    // Walk the source chain for rustls certificate failures.
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(err);
    let mut chain = String::new();
    while let Some(e) = source {
        chain.push_str(&e.to_string().to_lowercase());
        chain.push('\n');
        source = e.source();
    }
    if chain.contains("certificate")
        || chain.contains("invalid peer")
        || chain.contains("unknown issuer")
        || chain.contains("self-signed")
        || chain.contains("self signed")
    {
        return Failure::config(
            "TLS certificate verification failed (self-signed? enable ignoressl in advanced connection settings)",
        );
    }
    if err.is_connect() || err.is_request() {
        return Failure::network(format!("connection failed: {}", sanitize(&err.to_string())));
    }
    if let Some(status) = err.status() {
        return fnp_core::failure::classify_http_status(status.as_u16(), None);
    }
    Failure::new(
        FailureClass::Unknown,
        false,
        "unknown",
        sanitize(&err.to_string()),
    )
}

pub fn retry_after_secs(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|s| s.min(1800))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_proxy_cidr_and_domain() {
        let list = vec![
            "192.168.0.0/16".to_string(),
            ".example.com".to_string(),
            "localhost".to_string(),
        ];
        assert!(host_bypasses_proxy("192.168.1.50", &list));
        assert!(!host_bypasses_proxy("10.0.0.5", &list));
        assert!(host_bypasses_proxy("api.example.com", &list));
        assert!(host_bypasses_proxy("example.com", &list));
        assert!(!host_bypasses_proxy("notexample.com", &list));
        assert!(host_bypasses_proxy("localhost", &list));
    }

    #[test]
    fn sanitize_strips_urls() {
        let s = sanitize(
            "error sending request for url (https://api.telegram.org/botSECRET/sendPhoto)",
        );
        assert!(!s.contains("SECRET"), "{s}");
    }
}
