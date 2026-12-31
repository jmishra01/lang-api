//! Checks on what goes to a provider and what comes back.

use lang_api::Response;
use serde_json::{Map, Value};

use crate::access::Who;

/// Looks at each call before it is made and after it has been answered, and may change or refuse
/// it.
pub trait Guardrail: Send + Sync {
    /// Sees the request as the client sent it, in the client's format, before it is read.
    ///
    /// # Errors
    ///
    /// Why the request is refused, which the client is told.
    fn before(&self, who: &Who, body: &mut Value) -> Result<(), String> {
        let _ = (who, body);
        Ok(())
    }

    /// Whether [`Guardrail::after`] has to see replies. It can only see whole ones, so streamed
    /// requests are then refused.
    fn checks_replies(&self) -> bool {
        false
    }

    /// Sees a whole reply before it goes to the client. After changing its content, set
    /// `reply.message.replay` to `None`, or the unchanged content may be sent instead. A reply
    /// kept in the cache is seen once, not each time it is used. Embeddings say nothing, so they
    /// are not shown.
    ///
    /// # Errors
    ///
    /// Why the reply is withheld, which the client is told. The call has been paid for.
    fn after(&self, who: &Who, reply: &mut Response) -> Result<(), String> {
        let _ = (who, reply);
        Ok(())
    }
}

/// Takes well-known kinds of secret out of requests, so that they do not reach a provider.
pub struct RedactSecrets;

const REDACTED: &str = "[redacted]";

impl Guardrail for RedactSecrets {
    fn before(&self, who: &Who, body: &mut Value) -> Result<(), String> {
        let found = redact_value(body);
        if found > 0 {
            // How many, never what.
            eprintln!("redacted {found} secret(s) key={}", who.key.as_deref().unwrap_or("-"));
        }
        Ok(())
    }
}

fn redact_value(value: &mut Value) -> usize {
    match value {
        Value::String(text) => match redact(text) {
            Some((clean, found)) => {
                *text = clean;
                found
            }
            None => 0,
        },
        Value::Array(items) => items.iter_mut().map(redact_value).sum(),
        Value::Object(fields) => {
            let file = is_file(fields);
            fields
                .iter_mut()
                .filter(|(name, _)| !is_opaque(name, file))
                .map(|(_, value)| redact_value(value))
                .sum()
        }
        _ => 0,
    }
}

/// Whether an object describes a file it carries.
fn is_file(fields: &Map<String, Value>) -> bool {
    ["media_type", "mime_type", "mimeType", "format"]
        .iter()
        .any(|name| fields.contains_key(*name))
}

/// Encoded bytes and signatures, which changing would break.
fn is_opaque(name: &str, file: bool) -> bool {
    matches!(
        name,
        "signature" | "thoughtSignature" | "thought_signature" | "encrypted_content"
    ) || (file && name == "data")
}

/// The text with its secrets replaced, and how many there were, if there were any.
fn redact(text: &str) -> Option<(String, usize)> {
    if is_data_url(text) {
        return None;
    }
    let (text_without_keys, mut found) = redact_private_keys(text);
    let mut clean = String::with_capacity(text_without_keys.len());
    let mut rest = text_without_keys.as_str();
    let part_of_word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    while !rest.is_empty() {
        let end = rest.find(|c| !part_of_word(c)).unwrap_or(rest.len());
        if end == 0 {
            let next = rest.chars().next().map_or(0, char::len_utf8);
            clean.push_str(&rest[..next]);
            rest = &rest[next..];
            continue;
        }
        let word = &rest[..end];
        if is_secret(word) {
            clean.push_str(REDACTED);
            found += 1;
        } else {
            clean.push_str(word);
        }
        rest = &rest[end..];
    }
    (found > 0).then_some((clean, found))
}

/// Whether the whole text is encoded bytes, as a data URL. Text that only begins like one is
/// read like any other.
fn is_data_url(text: &str) -> bool {
    let Some((kind, data)) = text.strip_prefix("data:").and_then(|rest| rest.split_once(";base64,")) else {
        return false;
    };
    let in_kind = |c: char| c.is_ascii_alphanumeric() || "/+.-_=;".contains(c);
    kind.contains('/')
        && kind.chars().all(in_kind)
        && data
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"+/=".contains(&byte))
}

/// The forms of API key that can be told by how they begin.
fn is_secret(word: &str) -> bool {
    let long = |prefix: &str, length: usize| word.starts_with(prefix) && word.len() >= length;
    // OpenAI and Anthropic. A digit sets a key apart from hyphenated words.
    let secret_key = long("sk-", 20) && word.bytes().any(|byte| byte.is_ascii_digit());
    let google = long("AIza", 39);
    let github = ["ghp_", "gho_", "ghu_", "ghs_", "ghr_"]
        .iter()
        .any(|prefix| long(prefix, 36))
        || long("github_pat_", 40);
    let slack = ["xoxa-", "xoxb-", "xoxp-", "xoxr-", "xoxs-"]
        .iter()
        .any(|prefix| long(prefix, 20));
    let aws = word.len() == 20
        && (word.starts_with("AKIA") || word.starts_with("ASIA"))
        && word
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit());
    secret_key || google || github || slack || aws
}

/// PEM private keys, from their first line to their last, or to the end of the text if the last
/// is missing.
fn redact_private_keys(text: &str) -> (String, usize) {
    let (mut clean, mut rest, mut found) = (String::new(), text, 0);
    while let Some(start) = rest.find("-----BEGIN ") {
        let header = &rest[start + "-----BEGIN ".len()..];
        let label = header.find("-----").map(|end| &header[..end]);
        let Some(label) = label.filter(|label| label.ends_with("PRIVATE KEY")) else {
            clean.push_str(&rest[..start + 1]);
            rest = &rest[start + 1..];
            continue;
        };
        let last = format!("-----END {label}-----");
        let end = rest[start..]
            .find(&last)
            .map_or(rest.len(), |at| start + at + last.len());
        clean.push_str(&rest[..start]);
        clean.push_str(REDACTED);
        found += 1;
        rest = &rest[end..];
    }
    clean.push_str(rest);
    (clean, found)
}
