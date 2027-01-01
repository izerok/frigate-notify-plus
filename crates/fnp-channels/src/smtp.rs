//! SMTP via lettre (AUDIT-GO §3.0). Authtype long tail
//! (cram-md5/scram/xoauth2) is an explicit config failure, never a
//! silent downgrade (SPEC §3.3 exception, support set locks in M3).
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
    let authtype = {
        let a = profile.get_str("authtype");
        if a.is_empty() { "plain".into() } else { a }
    };
    let mechanisms: Vec<Mechanism> = match authtype.as_str() {
        "plain" | "plain-noenc" => vec![Mechanism::Plain],
        "login" | "login-noenc" => vec![Mechanism::Login],
        "autodiscover" => vec![Mechanism::Plain, Mechanism::Login],
        "noauth" => vec![],
        other => {
            return Err(Failure::config(format!(
                "SMTP authtype {other} is not supported in this version (use plain/login or another channel)"
            )));
        }
    };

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

    let tls_enabled = profile.get_bool("tls", false);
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
    match transport.send(email).await {
        Ok(_) => Ok(None),
        Err(err) => Err(classify_smtp_error(&err)),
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
