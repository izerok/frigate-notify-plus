//! SMTP via lettre (AUDIT-GO §3.0).
//!
//! ## Authtype support set — locked in M3 (SPEC §3.3)
//!
//! Measured against lettre 0.11.27 (the Cargo.lock pin): its
//! `Mechanism` enum is exactly `Plain | Login | Xoauth2`. Mapped
//! onto the 12-value config enum (Go `models.SMTP.AuthType`):
//!
//! | authtype | supported | mechanism / rule |
//! |---|---|---|
//! | `plain` | yes | PLAIN, TLS required |
//! | `plain-noenc` | yes | PLAIN, cleartext allowed (explicit opt-in) |
//! | `login` | yes | LOGIN, TLS required |
//! | `login-noenc` | yes | LOGIN, cleartext allowed (explicit opt-in) |
//! | `noauth` | yes | no AUTH |
//! | `xoauth2` | yes | XOAUTH2, TLS required; `password` field holds the OAuth2 access token (lettre semantics). SPEC §3.3 expected this to be cut — the M3 lettre measurement overturned that, so it is supported, not an exception |
//! | `autodiscover` | yes | PLAIN then LOGIN, whichever the server advertises (lettre `DEFAULT_MECHANISMS`), TLS required. XOAUTH2 is not auto-discovered: the password field is a password here, not a token |
//! | `cram-md5` | **no** | explicit config error |
//! | `scram-sha-1` | **no** | explicit config error |
//! | `scram-sha-1-plus` | **no** | explicit config error |
//! | `scram-sha-256` | **no** | explicit config error |
//! | `scram-sha-256-plus` | **no** | explicit config error |
//!
//! Unsupported or unknown authtypes fail validation explicitly
//! (config class, not retryable, message names the supported set) —
//! never a silent downgrade to plain/no-auth. The TLS-required rule
//! mirrors Go go-mail (`SMTPAuthPlain` refuses unencrypted
//! connections; the `-noenc` variants are the opt-in): lettre itself
//! does not check encryption before AUTH, so the check lives in
//! [`smtp_authtype_mechanisms`]. Empty authtype defaults to `plain`
//! (Go normalize); matching is case-insensitive (Go `ToLower`).
//!
//! Classification special case: SMTP IO errors are `network` even
//! though lettre reports `is_transient=false` for refused
//! connections (CONNECT-TEST §4.5); 535 stops retrying.

use crate::{Message, Profile, Rendered, SendOptions};
use fnp_core::failure::{Failure, classify_smtp_code};
use lettre::message::header::ContentType;
use lettre::message::{Attachment, Mailbox, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::{Credentials, Mechanism};
use lettre::transport::smtp::client::{Tls, TlsParameters};
use lettre::{AsyncSmtpTransport, AsyncTransport, Message as Email, Tokio1Executor};

/// Authtype support sets live in fnp-core (single source shared
/// with fnp-config validate/report); re-exported here for the
/// sender-side API.
pub use fnp_core::{SMTP_SUPPORTED_AUTHTYPES, SMTP_UNSUPPORTED_AUTHTYPES};

/// Resolve a profile `authtype` to lettre mechanisms. Pure, so the
/// full 12-value enum is unit-testable. `tls` is the profile's
/// `tls` flag: credential-bearing mechanisms other than the
/// `-noenc` opt-ins require it.
pub fn smtp_authtype_mechanisms(authtype: &str, tls: bool) -> Result<Vec<Mechanism>, Failure> {
    let authtype = authtype.trim().to_lowercase();
    let authtype = if authtype.is_empty() {
        "plain"
    } else {
        authtype.as_str()
    };
    let require_tls = |mechanisms: Vec<Mechanism>| -> Result<Vec<Mechanism>, Failure> {
        if tls {
            Ok(mechanisms)
        } else {
            Err(Failure::config(format!(
                "SMTP authtype {authtype} requires tls=true (credentials must not travel \
                 unencrypted); enable TLS or use {}-noenc / noauth explicitly",
                authtype.trim_end_matches("-noenc")
            )))
        }
    };
    match authtype {
        "plain" => require_tls(vec![Mechanism::Plain]),
        "plain-noenc" => Ok(vec![Mechanism::Plain]),
        "login" => require_tls(vec![Mechanism::Login]),
        "login-noenc" => Ok(vec![Mechanism::Login]),
        "xoauth2" => require_tls(vec![Mechanism::Xoauth2]),
        "autodiscover" => require_tls(vec![Mechanism::Plain, Mechanism::Login]),
        "noauth" => Ok(vec![]),
        other if SMTP_UNSUPPORTED_AUTHTYPES.contains(&other) => Err(Failure::config(format!(
            "SMTP authtype {other} is not supported in this version \
             (supported: {}; use plain/login/xoauth2 or another channel)",
            SMTP_SUPPORTED_AUTHTYPES.join("/")
        ))),
        other => Err(Failure::config(format!(
            "SMTP authtype {other:?} is unknown (supported: {})",
            SMTP_SUPPORTED_AUTHTYPES.join("/")
        ))),
    }
}

pub(crate) async fn send_smtp(
    profile: &Profile,
    message: &Message,
    rendered: &Rendered,
    opts: &SendOptions,
) -> Result<Option<String>, Failure> {
    let server = profile.get_str("server");
    let port = profile.get_i64("port", 25);
    let from = profile.get_str("from");
    let recipient = profile.get_str("recipient");
    if server.is_empty() || from.is_empty() || recipient.is_empty() {
        return Err(Failure::config("SMTP server/from/recipient not configured"));
    }
    if !(1..=65535).contains(&port) {
        return Err(Failure::config(format!("SMTP port {port} out of range")));
    }
    let tls_enabled = profile.get_bool("tls", false);
    let authtype = {
        let a = profile.get_str("authtype").trim().to_lowercase();
        if a.is_empty() { "plain".into() } else { a }
    };
    // M3 authtype lock: unsupported/unknown values and credential
    // mechanisms without TLS fail here, before any connection.
    let mechanisms = smtp_authtype_mechanisms(&authtype, tls_enabled)?;

    let from_mailbox: Mailbox = from
        .parse()
        .map_err(|_| Failure::config(format!("SMTP from address invalid: {from}")))?;
    let recipients: Vec<Mailbox> = recipient
        .split([',', ';'])
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(|r| {
            r.parse::<Mailbox>()
                .map_err(|_| Failure::config("SMTP recipient address invalid"))
        })
        .collect::<Result<_, _>>()?;
    if recipients.is_empty() {
        return Err(Failure::config("SMTP recipient not configured"));
    }

    // Threading (day/camera) + optional UUID message id, Go shape.
    let thread_key = match profile.get_str("thread").as_str() {
        "camera" => format!("fnp-{}", message.camera),
        _ => {
            let days = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() / 86400)
                .unwrap_or(0);
            format!("fnp-day-{days}")
        }
    };
    let mut builder = Email::builder().from(from_mailbox);
    for to in recipients {
        builder = builder.to(to);
    }
    let mut builder = builder
        .subject(rendered.title.clone())
        .header(lettre::message::header::InReplyTo::from(format!(
            "<{thread_key}@frigate-notify-plus>"
        )))
        .header(lettre::message::header::References::from(format!(
            "<{thread_key}@frigate-notify-plus>"
        )));
    if profile.get_bool("msguuid", false) {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        builder = builder.message_id(Some(format!("<fnp-{nanos:x}@frigate-notify-plus>")));
    }

    // Escape user/GenAI text, then restore the built-in template's
    // own <br>/<b> markup so camera/label/GenAI cannot inject HTML.
    let html_body = {
        let escaped = rendered
            .body
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        let restored = escaped
            .replace("&lt;br /&gt;", "<br />")
            .replace("&lt;br&gt;", "<br>")
            .replace("&lt;b&gt;", "<b>")
            .replace("&lt;/b&gt;", "</b>");
        if restored.contains('<') {
            restored
        } else {
            format!("<p>{}</p>", restored.replace('\n', "<br>"))
        }
    };
    let email = if message.attach_snapshot {
        if let Some(snapshot) = &message.snapshot {
            let attachment = Attachment::new("snapshot.jpg".to_string())
                .body(snapshot.clone(), ContentType::parse("image/jpeg").unwrap());
            builder
                .multipart(
                    MultiPart::mixed()
                        .singlepart(SinglePart::html(html_body))
                        .singlepart(attachment),
                )
                .map_err(|e| Failure::config(format!("SMTP message build failed: {e}")))?
        } else {
            builder
                .singlepart(SinglePart::html(html_body))
                .map_err(|e| Failure::config(format!("SMTP message build failed: {e}")))?
        }
    } else {
        builder
            .singlepart(SinglePart::html(html_body))
            .map_err(|e| Failure::config(format!("SMTP message build failed: {e}")))?
    };

    let ignoressl = profile.get_bool("ignoressl", false);
    let mut transport_builder = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&server)
        .port(port as u16)
        .timeout(Some(opts.timeout));
    if tls_enabled {
        let mut params = TlsParameters::builder(server.clone());
        if ignoressl {
            params = params
                .dangerous_accept_invalid_certs(true)
                .dangerous_accept_invalid_hostnames(true);
        }
        let params = params
            .build()
            .map_err(|e| Failure::config(format!("SMTP TLS setup failed: {e}")))?;
        // Implicit TLS on 465, STARTTLS required elsewhere.
        transport_builder = transport_builder.tls(if port == 465 {
            Tls::Wrapper(params)
        } else {
            Tls::Required(params)
        });
    } else {
        transport_builder = transport_builder.tls(Tls::None);
    }
    let user = profile.get_str("user");
    let password = profile.get_str("password");
    if authtype != "noauth" && user.is_empty() != password.is_empty() {
        return Err(Failure::config(
            "SMTP user and password must both be set (or authtype=noauth); refusing silent no-auth downgrade",
        ));
    }
    if authtype != "noauth" && !user.is_empty() && !password.is_empty() {
        transport_builder = transport_builder
            .credentials(Credentials::new(user, password))
            .authentication(mechanisms);
    }
    let transport = transport_builder.build();
    // lettre's async timeout only bounds the TCP connect, not
    // command reads (measured M3: a 900ms greeting sailed past a
    // 200ms timeout). Bound the whole transaction ourselves
    // (SPEC §4.3: total timeout always set).
    match tokio::time::timeout(opts.timeout, transport.send(email)).await {
        Ok(Ok(_)) => Ok(None),
        Ok(Err(err)) => Err(classify_smtp_error(&err)),
        Err(_) => Err(Failure::timeout("SMTP transaction timed out")),
    }
}

/// lettre error -> six classes. Permanent/transient carry SMTP
/// reply codes; IO-shaped errors are network regardless of
/// lettre's transient flag.
pub fn classify_smtp_error(err: &lettre::transport::smtp::Error) -> Failure {
    let text = err.to_string();
    // Extract a leading SMTP reply code when present (535/550/421).
    let code = extract_smtp_code(&text);
    if err.is_permanent() || err.is_transient() {
        if let Some(code) = code {
            return classify_smtp_code(code);
        }
        if err.is_permanent() {
            return Failure::provider(format!(
                "SMTP permanent failure: {}",
                crate::http::sanitize(&text)
            ));
        }
        return Failure::new(
            fnp_core::failure::FailureClass::Http,
            true,
            "smtp_transient",
            format!("SMTP temporary failure: {}", crate::http::sanitize(&text)),
        );
    }
    if err.is_timeout() {
        return Failure::timeout("SMTP connection timed out");
    }
    if err.is_tls() {
        return Failure::config(format!(
            "SMTP TLS failure: {}",
            crate::http::sanitize(&text)
        ));
    }
    if let Some(code) = code {
        return classify_smtp_code(code);
    }
    // IO / connection refused: network, retryable (pitfall 5).
    Failure::network(format!(
        "SMTP connection failed: {}",
        crate::http::sanitize(&text)
    ))
}

fn extract_smtp_code(text: &str) -> Option<u16> {
    for token in text.split(|c: char| !c.is_ascii_digit()) {
        if token.len() == 3 {
            if let Ok(code) = token.parse::<u16>() {
                if (400..600).contains(&code) {
                    return Some(code);
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authtype_lock_covers_full_config_enum() {
        // The 12-value Go enum partitions into supported/unsupported.
        assert_eq!(
            SMTP_SUPPORTED_AUTHTYPES.len() + SMTP_UNSUPPORTED_AUTHTYPES.len(),
            12
        );
        for authtype in SMTP_SUPPORTED_AUTHTYPES {
            assert!(
                smtp_authtype_mechanisms(authtype, true).is_ok(),
                "{authtype} with TLS must be supported"
            );
        }
        for authtype in SMTP_UNSUPPORTED_AUTHTYPES {
            let err = smtp_authtype_mechanisms(authtype, true).unwrap_err();
            assert_eq!(err.code, "config", "{authtype}");
            assert!(!err.retryable, "{authtype}");
            assert!(err.message.contains("not supported"), "{authtype}: {err:?}");
            assert!(err.message.contains("xoauth2"), "names the supported set");
        }
        // lettre really does XOAUTH2 (M3 measurement overturning the
        // SPEC §3.3 expectation that it would be cut).
        assert_eq!(
            smtp_authtype_mechanisms("xoauth2", true).unwrap(),
            vec![Mechanism::Xoauth2]
        );
        assert_eq!(
            smtp_authtype_mechanisms("autodiscover", true).unwrap(),
            vec![Mechanism::Plain, Mechanism::Login]
        );
        assert_eq!(
            smtp_authtype_mechanisms("noauth", false).unwrap(),
            Vec::<Mechanism>::new()
        );
    }

    #[test]
    fn authtype_tls_rules_and_normalization() {
        // Credential mechanisms refuse cleartext; -noenc opts in.
        for authtype in ["plain", "login", "xoauth2", "autodiscover", ""] {
            let err = smtp_authtype_mechanisms(authtype, false).unwrap_err();
            assert!(
                err.message.contains("requires tls=true"),
                "{authtype}: {err:?}"
            );
        }
        assert!(smtp_authtype_mechanisms("plain-noenc", false).is_ok());
        assert!(smtp_authtype_mechanisms("login-noenc", false).is_ok());
        // Empty defaults to plain; case-insensitive (Go ToLower).
        assert_eq!(
            smtp_authtype_mechanisms("", true).unwrap(),
            vec![Mechanism::Plain]
        );
        assert_eq!(
            smtp_authtype_mechanisms("PLAIN", true).unwrap(),
            vec![Mechanism::Plain]
        );
        // Unknown values are explicit errors, never silent plain.
        let err = smtp_authtype_mechanisms("digest-md5", true).unwrap_err();
        assert!(err.message.contains("unknown"));
    }
}
