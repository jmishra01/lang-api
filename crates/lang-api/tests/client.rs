use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

use lang_api::protocol::{Anthropic, OpenAi};
use lang_api::{Client, Error, Event, Request};

/// Serves one canned HTTP response and returns the request head that arrived.
fn serve(status: &'static str, body: &'static str) -> (String, thread::JoinHandle<String>) {
    let (url, handle) = serve_each(vec![(status, "", body)]);
    (url, thread::spawn(move || handle.join().unwrap().remove(0)))
}

/// Serves one response per connection, given as status, extra header lines and body,
/// and returns the requests that arrived.
fn serve_each(replies: Vec<(&'static str, &'static str, &'static str)>) -> (String, thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let handle = thread::spawn(move || {
        replies
            .into_iter()
            .map(|(status, headers, body)| {
                let (mut stream, _) = listener.accept().unwrap();
                let request = read_request(&mut stream);
                let response = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n{headers}\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).unwrap();
                request
            })
            .collect()
    });
    (url, handle)
}

/// Reads the head and the whole body, so closing the socket does not reset the connection.
fn read_request(stream: &mut TcpStream) -> String {
    let mut request = Vec::new();
    let mut chunk = [0; 1024];
    loop {
        let text = String::from_utf8_lossy(&request);
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .map_or(0, |value| value.parse().unwrap());
            if body.len() >= length {
                return text.into_owned();
            }
        }
        let read = stream.read(&mut chunk).unwrap();
        assert!(read > 0, "connection closed early");
        request.extend_from_slice(&chunk[..read]);
    }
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

    assert!(matches!(error, Error::Api { status: 401, ref body, .. } if body.contains("bad key")));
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

const STREAM: &str = concat!(
    "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"model\":\"m\",\"content\":[]}}\n\n",
    "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hi\"}}\n\n",
    "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
    "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":1}}\n\n",
    "data: {\"type\":\"message_stop\"}\n\n",
);

#[tokio::test]
async fn stream_yields_text_then_done() {
    let (url, server) = serve("200 OK", STREAM);
    let client = Client::new().provider_at("claude", Anthropic, "test-key", url);

    let mut stream = client.stream(&Request::new("claude:m").user("hello")).await.unwrap();

    assert_eq!(stream.next().await.unwrap(), Some(Event::Text("hi".into())));
    assert!(matches!(stream.next().await.unwrap(), Some(Event::Done(response)) if response.text() == "hi"));
    assert_eq!(stream.next().await.unwrap(), None);
    server.join().unwrap();
}

#[tokio::test]
async fn a_stream_that_stops_early_is_an_error() {
    let (url, server) = serve("200 OK", "data: {\"type\":\"ping\"}\n\n");
    let client = Client::new().provider_at("claude", Anthropic, "test-key", url);

    let mut stream = client.stream(&Request::new("claude:m").user("hello")).await.unwrap();

    assert!(matches!(stream.next().await, Err(Error::Decode(_))));
    assert_eq!(stream.next().await.unwrap(), None);
    server.join().unwrap();
}

const REPLY: &str = r#"{"id":"msg_1","model":"m","stop_reason":"end_turn","content":[{"type":"text","text":"hi"}]}"#;
const BUSY: (&str, &str, &str) = ("529 Overloaded", "retry-after-ms: 1\r\n", "busy");

fn client_at(url: String) -> Client {
    Client::new().provider_at("claude", Anthropic, "test-key", url)
}

#[tokio::test]
async fn retries_until_success_and_reports_limits() {
    let limits = "anthropic-ratelimit-requests-remaining: 7\r\n";
    let (url, server) = serve_each(vec![BUSY, BUSY, ("200 OK", limits, REPLY)]);

    let response = client_at(url)
        .send(&Request::new("claude:m").user("hello"))
        .await
        .unwrap();

    assert_eq!(response.text(), "hi");
    assert_eq!(response.rate_limit.requests_remaining, Some(7));
    assert_eq!(response.rate_limit.tokens_remaining, None);
    let requests = server.join().unwrap();
    assert!(requests.iter().all(|request| request == &requests[0]));
}

#[tokio::test]
async fn retries_stop_at_the_limit() {
    let (url, server) = serve_each(vec![BUSY, BUSY]);

    let request = Request::new("claude:m").user("hello");
    let error = client_at(url).max_retries(1).send(&request).await.unwrap_err();

    assert!(matches!(error, Error::Api { status: 529, .. }));
    server.join().unwrap();
}

#[tokio::test]
async fn a_long_wait_or_a_client_error_is_returned_at_once() {
    let (url, server) = serve_each(vec![("429 Too Many Requests", "retry-after: 3600\r\n", "slow down")]);
    let error = client_at(url)
        .send(&Request::new("claude:m").user("hello"))
        .await
        .unwrap_err();
    let hour = Some(Duration::from_secs(3600));
    assert!(matches!(error, Error::Api { status: 429, rate_limit, .. } if rate_limit.retry_after == hour));
    server.join().unwrap();

    let (url, server) = serve("400 Bad Request", "no");
    let error = client_at(url)
        .send(&Request::new("claude:m").user("hello"))
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Api { status: 400, .. }));
    server.join().unwrap();
}

#[tokio::test]
async fn a_stream_is_retried_before_it_starts() {
    let (url, server) = serve_each(vec![
        BUSY,
        ("200 OK", "anthropic-ratelimit-tokens-limit: 9\r\n", STREAM),
    ]);

    let mut stream = client_at(url)
        .stream(&Request::new("claude:m").user("hello"))
        .await
        .unwrap();

    assert_eq!(stream.next().await.unwrap(), Some(Event::Text("hi".into())));
    assert!(matches!(stream.next().await.unwrap(), Some(Event::Done(done)) if done.rate_limit.tokens_limit == Some(9)));
    server.join().unwrap();
}

#[tokio::test]
async fn a_silent_server_times_out_without_a_retry() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let client = client_at(url).timeout(Duration::from_millis(100));
    let request = Request::new("claude:m").user("hello");

    let sent = client.send(&request).await;
    let streamed = client.stream(&request).await;

    assert!(matches!(sent, Err(Error::Http(error)) if error.is_timeout()));
    assert!(matches!(streamed, Err(Error::Http(error)) if error.is_timeout()));
    // One connection for each call.
    listener.set_nonblocking(true).unwrap();
    assert_eq!(std::iter::from_fn(|| listener.accept().ok()).count(), 2);
}
