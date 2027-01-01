//! Delivery failure classification: six classes + retryable table,
//! carried over from Go (AUDIT-GO §3.1) with the three CONNECT-TEST
//! special cases (SPEC §4.3 pitfall 5): rustls certificate errors are
//! `config` (not network), malformed JSON / decode errors are
//! `config`, SMTP IO errors are `network` (lettre `is_transient`
//! is not trusted).
//!
//! The ledger only stores the sanitized `code` (`http_503`,
//! `network`, ...); raw errors that may embed credential URLs stay
//! in-process and never reach the ledger or logs.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FailureClass {
    Network,
    Timeout,
    Http,
    Config,
    Provider,
    Unknown,
}

impl FailureClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Network => "network",
            Self::Timeout => "timeout",
            Self::Http => "http",
            Self::Config => "config",
            Self::Provider => "provider",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    pub class: FailureClass,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    pub retryable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_secs: Option<u64>,
    /// Sanitized ledger code: `http_503`, `network`, `auth`, ...
    pub code: String,
    /// Human message, sanitized (no URLs with credentials, no tokens).
    pub message: String,
}

impl Failure {
    pub fn new(
        class: FailureClass,
        retryable: bool,
        code: &str,
        message: impl Into<String>,
    ) -> Self {
        Self {
            class,
            http_status: None,
            retryable,
            retry_after_secs: None,
            code: code.to_string(),
            message: message.into(),
        }
    }

    pub fn network(message: impl Into<String>) -> Self {
        Self::new(FailureClass::Network, true, "network", message)
    }
    pub fn timeout(message: impl Into<String>) -> Self {
        Self::new(FailureClass::Timeout, true, "timeout", message)
    }
    pub fn config(message: impl Into<String>) -> Self {
        Self::new(FailureClass::Config, false, "config", message)
    }
    pub fn provider(message: impl Into<String>) -> Self {
        Self::new(FailureClass::Provider, false, "provider", message)
    }
    /// Authentication failure: never auto-retried (SPEC §4.3 pitfall 6).
    pub fn auth(message: impl Into<String>) -> Self {
        Self::new(FailureClass::Provider, false, "auth", message)
    }
    pub fn unknown(message: impl Into<String>) -> Self {
        Self::new(FailureClass::Unknown, false, "unknown", message)
    }

    /// Whether an in-request retry (429/503/504, delivery-retry
    /// switch) may retry this failure. Auth/config/provider failures
    /// stop immediately; other retryable failures wait for the
    /// redelivery queue (M3), they do not spin in-request.
    pub fn in_request_retryable(&self) -> bool {
        matches!(self.http_status, Some(429) | Some(503) | Some(504))
    }
}

/// Go `RetryableHTTPStatus`: 408/425/429 and retryable 5xx.
/// 500/502 may already have been received by the provider; Go still
/// classifies them retryable (duplicate risk noted in AUDIT-GO §3.1).
pub fn retryable_http_status(status: u16) -> bool {
    matches!(status, 408 | 425 | 429) || (500..=599).contains(&status)
}

/// Classify an HTTP response status from a channel/Frigate endpoint.
/// 400/401/403/404 are provider-side permanent failures (bad token,
/// bad chat, missing snapshot); 429/5xx are http-class retryable.
pub fn classify_http_status(status: u16, retry_after_secs: Option<u64>) -> Failure {
    let mut f = if matches!(status, 401 | 403) {
        Failure::auth(format!("authentication failed (HTTP {status})"))
    } else if matches!(status, 400 | 404 | 405 | 409 | 410 | 422) {
        Failure::provider(format!("provider rejected the request (HTTP {status})"))
    } else if retryable_http_status(status) {
        Failure::new(
            FailureClass::Http,
            true,
            &format!("http_{status}"),
            format!("provider temporarily unavailable (HTTP {status})"),
        )
    } else if (400..500).contains(&status) {
        Failure::provider(format!("provider rejected the request (HTTP {status})"))
    } else {
        Failure::new(
            FailureClass::Http,
            false,
            &format!("http_{status}"),
            format!("unexpected HTTP status {status}"),
        )
    };
    f.http_status = Some(status);
    if f.code == "auth" || f.code == "provider" {
        // Keep the status visible in the sanitized code for the ledger.
        f.code = format!("http_{status}");
    }
    f.retry_after_secs = retry_after_secs;
    f
}

/// Bark reports failures in the JSON body `code` even on HTTP 200;
/// classify that code like an HTTP status (AUDIT-GO §3.1).
pub fn classify_body_code(code: u16) -> Failure {
    classify_http_status(code, None)
}

/// SMTP reply-code classification: 535 auth (stop retrying),
/// other 5xx permanent provider, 4xx transient http-class.
pub fn classify_smtp_code(code: u16) -> Failure {
    if code == 535 {
        let mut f = Failure::auth("SMTP authentication failed (535)");
        f.code = "smtp_535".into();
        f
    } else if (400..500).contains(&code) {
        Failure::new(
            FailureClass::Http,
            true,
            &format!("smtp_{code}"),
            format!("SMTP temporary failure ({code})"),
        )
    } else {
        Failure::new(
            FailureClass::Provider,
            false,
            &format!("smtp_{code}"),
            format!("SMTP permanent failure ({code})"),
        )
    }
}

/// MQTT CONNACK refusal: rc 4 (bad credentials) and rc 5 (not
/// authorized) stop auto-retry; rc 3 (service unavailable) backs off.
pub fn classify_connack(rc: u8) -> Failure {
    match rc {
        4 | 5 => {
            let mut f = Failure::auth(
                "消息服务器账号不对：MQTT authentication refused; check the message-server username/password",
            );
            f.code = format!("mqtt_connack_{rc}");
            f
        }
        3 => Failure::new(
            FailureClass::Network,
            true,
            "mqtt_connack_3",
            "MQTT broker service unavailable",
        ),
        _ => Failure::new(
            FailureClass::Config,
            false,
            &format!("mqtt_connack_{rc}"),
            format!("MQTT connection refused (return code {rc})"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classification_table() {
        // (status, class, retryable, in-request retry)
        let table: &[(u16, FailureClass, bool, bool)] = &[
            (400, FailureClass::Provider, false, false),
            (401, FailureClass::Provider, false, false),
            (403, FailureClass::Provider, false, false),
            (404, FailureClass::Provider, false, false),
            (408, FailureClass::Http, true, false),
            (425, FailureClass::Http, true, false),
            (429, FailureClass::Http, true, true),
            (500, FailureClass::Http, true, false),
            (502, FailureClass::Http, true, false),
            (503, FailureClass::Http, true, true),
            (504, FailureClass::Http, true, true),
        ];
        for (status, class, retryable, in_req) in table {
            let f = classify_http_status(*status, None);
            assert_eq!(f.class, *class, "{status}");
            assert_eq!(f.retryable, *retryable, "{status}");
            assert_eq!(f.in_request_retryable(), *in_req, "{status}");
            assert_eq!(f.code, format!("http_{status}"));
        }
        let f = classify_http_status(429, Some(2));
        assert_eq!(f.retry_after_secs, Some(2));
    }

    #[test]
    fn smtp_and_connack_auth_stop_retry() {
        assert!(!classify_smtp_code(535).retryable);
        assert_eq!(classify_smtp_code(535).code, "smtp_535");
        assert!(!classify_smtp_code(550).retryable);
        assert!(classify_smtp_code(421).retryable);
        assert!(!classify_connack(4).retryable);
        assert!(!classify_connack(5).retryable);
        assert!(classify_connack(3).retryable);
        assert_eq!(classify_connack(4).class, FailureClass::Provider);
    }
}
