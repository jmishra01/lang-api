//! What the gateway refuses before it asks any provider.

use std::time::Duration;

use lang_api::Client;
use lang_api::protocol::OpenAiChat;
use lang_api_gateway::Setup;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;

/// A gateway with a provider that nothing listens for.
fn setup(key: Option<&str>) -> Setup {
    let client = Client::new()
        .provider_at("chat", OpenAiChat::default(), "secret", "http://127.0.0.1:1/v1")
        .max_retries(0);
    let mut setup = Setup::new(client);
    if let Some(key) = key {
        setup.access.allow("test", key);
    }
    setup
}

async fn start(setup: Setup) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let router = lang_api_gateway::router(setup);
    tokio::spawn(lang_api_gateway::serve(listener, router, Duration::from_millis(200)));
    address
}

/// Sends `text` and reads until `end` shows up, or the connection closes.
async fn exchange(address: &str, text: &str, end: &str) -> (TcpStream, String) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream.write_all(text.as_bytes()).await.unwrap();
    let mut got = Vec::new();
    let mut piece = [0; 1024];
    while !String::from_utf8_lossy(&got).contains(end) {
        let read = timeout(Duration::from_secs(10), stream.read(&mut piece)).await;
        match read.expect("an answer in time").unwrap() {
            0 => break,
            length => got.extend_from_slice(&piece[..length]),
        }
    }
    (stream, String::from_utf8(got).unwrap())
}

/// The head of a request whose body of `length` bytes is still to come.
fn head(host: &str, key: &str, length: usize) -> String {
    format!(
        "POST /v1/chat/completions HTTP/1.1\r\nhost: {host}\r\nauthorization: Bearer {key}\r\n\
         content-type: application/json\r\ncontent-length: {length}\r\n\r\n"
    )
}

fn status(reply: &str) -> &str {
    reply.split(' ').nth(1).unwrap_or(reply)
}

#[tokio::test]
async fn a_body_is_not_waited_for_without_a_key() {
    let address = start(setup(Some("right"))).await;

    let (_, reply) = exchange(&address, &head("localhost", "wrong", 1_000_000), "}}").await;

    assert_eq!(status(&reply), "401");
}

#[tokio::test]
async fn bodies_are_limited_in_number_and_time() {
    let mut limited = setup(Some("right"));
    limited.body_room = 1024 * 1024;
    limited.body_timeout = Duration::from_secs(2);
    let address = start(limited).await;

    // Takes all the room, and sends nothing more.
    let mut held = TcpStream::connect(&address).await.unwrap();
    held.write_all(head("localhost", "right", 1024 * 1024).as_bytes())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (_, full) = exchange(&address, &head("localhost", "right", 10), "}}").await;

    let mut reply = String::new();
    let mut piece = [0; 1024];
    while !reply.contains("}}") {
        let read = timeout(Duration::from_secs(10), held.read(&mut piece))
            .await
            .unwrap()
            .unwrap();
        assert_ne!(read, 0, "closed without an answer");
        reply.push_str(&String::from_utf8_lossy(&piece[..read]));
    }
    let after = format!("{}{{}}        ", head("localhost", "right", 10));
    let (_, after) = exchange(&address, &after, "}}").await;

    assert_eq!(status(&full), "503");
    assert_eq!(status(&reply), "408");
    // The room is free again: this one gets as far as being read.
    assert_eq!(status(&after), "400");
}

#[tokio::test]
async fn a_connection_that_sends_no_request_is_closed() {
    let address = start(setup(None)).await;

    let (_, reply) = exchange(&address, "POST /v1/messages HTTP/1.1\r\nhost: x\r\n", "never").await;

    assert_eq!(reply, "");
}

#[tokio::test]
async fn without_keys_only_this_machine_is_served() {
    let open = start(setup(None)).await;
    let keyed = start(setup(Some("right"))).await;
    let ask = async |address: &str, host: &str| {
        let text = format!("{}{{}}", head(host, "right", 2));
        status(&exchange(address, &text, "}}").await.1).to_owned()
    };

    for host in [
        "localhost",
        "LOCALHOST:4000",
        "127.0.0.1:4000",
        "[::1]:4000",
        "a.localhost",
    ] {
        assert_eq!(ask(&open, host).await, "400", "{host}");
    }
    for host in [
        "attacker.example",
        "localhost.attacker.example",
        "10.0.0.1",
        "0.0.0.0:4000",
    ] {
        assert_eq!(ask(&open, host).await, "403", "{host}");
    }
    // With keys, the gateway may be known by any name.
    assert_eq!(ask(&keyed, "gateway.example").await, "400");
}

#[tokio::test]
async fn a_model_name_cannot_break_a_log_line() {
    let address = start(setup(None)).await;
    let body = r#"{"model":"chat:x\nspend","messages":[{"role":"user","content":"hi"}]}"#;

    let text = format!("{}{body}", head("localhost", "", body.len()));
    let (_, reply) = exchange(&address, &text, "}}").await;

    assert_eq!(status(&reply), "400");
    assert!(reply.contains("control characters"), "{reply}");
}
