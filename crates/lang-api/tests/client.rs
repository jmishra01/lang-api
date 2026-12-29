use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;

use lang_api::protocol::{Anthropic, OpenAi};
use lang_api::{Client, Error, Request};

/// Serves one canned HTTP response and returns the request head that arrived.
fn serve(status: &'static str, body: &'static str) -> (String, thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = Vec::new();
        let mut chunk = [0; 1024];
        while !request.windows(4).any(|w| w == b"\r\n\r\n") {
            let read = stream.read(&mut chunk).unwrap();
            assert!(read > 0, "connection closed early");
            request.extend_from_slice(&chunk[..read]);
        }
        let response = format!(
            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes()).unwrap();
        String::from_utf8_lossy(&request).into_owned()
    });
    (url, handle)
}

#[tokio::test]
async fn model_prefix_selects_the_provider() {
    let (url, server) = serve(
        "200 OK",
        r#"{"id":"msg_1","model":"m","stop_reason":"end_turn","content":[{"type":"text","text":"hi"}]}"#,
    );
    let client = Client::new().provider_at("claude", Anthropic, "test-key", url);

    let response = client.send(&Request::new("claude:m").user("hello")).await.unwrap();

    assert_eq!(response.text(), "hi");
    let request = server.join().unwrap();
    assert!(request.starts_with("POST /v1/messages HTTP/1.1"));
    assert!(request.contains("authorization: Bearer test-key"));
    assert!(request.contains("anthropic-version: 2026-10-21"));
}

#[tokio::test]
async fn error_status_keeps_the_body() {
    let (url, server) = serve("401 Unauthorized", r#"{"error":"bad key"}"#);
    let client = Client::new().provider_at("openai", OpenAi, "test-key", url);

    let error = client.list_models("openai").await.unwrap_err();

    assert!(matches!(error, Error::Api { status: 401, ref body } if body.contains("bad key")));
    server.join().unwrap();
}

#[tokio::test]
async fn bad_model_strings_are_rejected() {
    let client = Client::new();

    let no_prefix = client.send(&Request::new("gpt-4o-mini")).await;
    let unknown = client.send(&Request::new("nope:model")).await;

    assert!(matches!(no_prefix, Err(Error::InvalidModel(_))));
    assert!(matches!(unknown, Err(Error::UnknownProvider(_))));
}
