//! Channel HTTP client construction. Same pitfalls as Frigate
//! (SPEC §4.3): `no_proxy()` start, explicit per-profile proxy
//! injection, total timeout always set, certificate/decode errors
//! classify as `config`. Kept as a thin local copy so fnp-channels
//! depends only on fnp-core types (SPEC §4.1).

use fnp_core::failure::{Failure, FailureClass};
use std::time::Duration;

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

pub fn build_client(
    timeout: Duration,
    ignoressl: bool,
    proxy: Option<&str>,
    no_proxy: &[String],
) -> Result<reqwest::Client, Failure> {
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        // Never follow redirects on channel POSTs: a 302 to a
        // login page answering 200 must not count as delivered
        // (R2 P1-1). 3xx is classified as a provider failure.
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout)
        .connect_timeout(Duration::from_secs(5))
        .user_agent(concat!("frigate-notify-plus/", env!("CARGO_PKG_VERSION")));
    if ignoressl {
        builder = builder.danger_accept_invalid_certs(true);
    } else if let Some(tls) = webpki_tls_config() {
        builder = builder.use_preconfigured_tls(tls);
    }
    if let Some(proxy_url) = proxy
        .map(str::trim)
        .filter(|p| !p.is_empty() && *p != "direct")
    {
        let no_proxy = no_proxy.to_vec();
        let proxy_url = proxy_url.to_string();
        builder = builder.proxy(reqwest::Proxy::custom(move |url| {
            let host = url.host_str().unwrap_or_default();
            if host_bypasses_proxy(host, &no_proxy) {
                None
            } else {
                Some(proxy_url.clone())
            }
        }));
    }
    builder.build().map_err(|e| {
        Failure::config(format!(
            "HTTP client build failed: {}",
            sanitize(&e.to_string())
        ))
    })
}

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

pub fn classify_reqwest_error(err: &reqwest::Error) -> Failure {
    if err.is_timeout() {
        return Failure::timeout("request timed out");
    }
    if err.is_decode() {
        return Failure::config("response was not valid JSON");
    }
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
        return Failure::config("TLS certificate verification failed");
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
