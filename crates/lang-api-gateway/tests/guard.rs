//! Taking secrets out of requests.

use lang_api_gateway::access::Who;
use lang_api_gateway::guard::{Guardrail, RedactSecrets};
use serde_json::{Value, json};

fn redacted(mut body: Value) -> Value {
    RedactSecrets.before(&Who::default(), &mut body).unwrap();
    body
}

/// Made-up keys, put together here so that they are not mistaken for real ones in the source.
fn keys() -> Vec<String> {
    [
        ("sk-", "ant-api03-a1", 30),
        ("AIza", "B", 35),
        ("ghp_", "c", 36),
        ("xoxb-", "1", 20),
        ("AKIA", "Z", 16),
    ]
    .iter()
    .map(|(prefix, start, length)| format!("{prefix}{start:A<length$}"))
    .collect()
}

#[test]
fn keys_are_taken_out_wherever_they_are() {
    for key in keys() {
        let body = redacted(json!({ "messages": [{ "content": format!("use \"{key}\", é.") }] }));
        assert_eq!(body["messages"][0]["content"], "use \"[redacted]\", é.", "{key}");
    }
    let pem = "a\n-----BEGIN RSA PRIVATE KEY-----\nxyz\n-----END RSA PRIVATE KEY-----\nb";
    assert_eq!(redacted(json!([pem]))[0], "a\n[redacted]\nb");
    assert_eq!(
        redacted(json!(["-----BEGIN PRIVATE KEY-----\ncut off"]))[0],
        "[redacted]"
    );
}

#[test]
fn other_text_and_files_are_left_alone() {
    let key = &keys()[4];
    let body = json!({
        "content": "sk-learn-is-a-python-library, task-1234567890123456789, -----BEGIN CERTIFICATE-----",
        "source": { "media_type": "image/png", "data": format!("+{key}/") },
        "url": format!("data:image/png;base64,+{key}/"),
        "signature": format!("+{key}/"),
    });
    assert_eq!(redacted(body.clone()), body);
    // A field that is only called `data` is text like any other.
    assert_eq!(redacted(json!({ "data": key }))["data"], "[redacted]");
}

#[test]
fn only_a_whole_data_url_is_left_unread() {
    let key = format!("sk-{:1<30}", "");
    let mut body = json!({
        "file": "data:application/pdf;base64,JVBERi0xLjQK",
        "text": format!("data:;base64, {key}"),
        "more": format!("data:text/plain;base64,aGk= and {key}"),
    });

    RedactSecrets.before(&Who::default(), &mut body).unwrap();

    assert_eq!(body["file"], "data:application/pdf;base64,JVBERi0xLjQK");
    assert_eq!(body["text"], "data:;base64, [redacted]");
    assert_eq!(body["more"], "data:text/plain;base64,aGk= and [redacted]");
}
