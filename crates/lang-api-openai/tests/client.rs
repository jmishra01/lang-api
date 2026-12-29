use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;

use lang_api_openai::{Client, Error};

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
async fn create_response_posts_to_responses() {
    let (url, server) = serve("200 OK", r#"{"id":"resp_1"}"#);

    let response = Client::new("test-key")
        .with_base_url(url)
        .create_response(&serde_json::json!({ "input": "hi" }))
        .await
        .unwrap();

    assert_eq!(response["id"], "resp_1");
    let request = server.join().unwrap();
    assert!(request.starts_with("POST /v1/responses HTTP/1.1"));
    assert!(request.contains("authorization: Bearer test-key"));
}

#[tokio::test]
async fn error_status_keeps_the_body() {
    let (url, server) = serve("401 Unauthorized", r#"{"error":"bad key"}"#);

    let error = Client::new("test-key")
        .with_base_url(url)
        .list_models()
        .await
        .unwrap_err();

    assert!(matches!(error, Error::Api { status: 401, ref body } if body.contains("bad key")));
    server.join().unwrap();
}
