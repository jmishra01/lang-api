//! Embeddings through a local server that stands in for a provider.
#![cfg(all(feature = "openai", feature = "anthropic"))]

#[path = "common/server.rs"]
mod server;

use lang_api::protocol::{Anthropic, OpenAi, OpenAiChat};
use lang_api::{Client, EmbedRequest, Error};
use serde_json::{Value, json};
use server::serve_each;

fn client(url: &str) -> Client {
    Client::new()
        .provider_at("openai", OpenAi, "test-key", url)
        .provider_at("local", OpenAiChat::compatible(), "", url)
}

fn sent(request: &str) -> Value {
    serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap()
}

// As OpenAI sent it, with the two the other way round.
const REPLY: &str = r#"{"object":"list","data":[{"object":"embedding","embedding":[-0.313720703125,0.5],"index":1},{"object":"embedding","embedding":[-0.093994140625,1],"index":0}],"model":"text-embedding-3-small","usage":{"prompt_tokens":2,"total_tokens":2}}"#;

#[tokio::test]
async fn each_text_gets_its_own_vector() {
    let limits = "x-ratelimit-remaining-requests: 7\r\n";
    let (url, requests) = serve_each(vec![("200 OK", limits, REPLY)]);
    let request = EmbedRequest::new("openai:text-embedding-3-small")
        .text("hi")
        .texts(["there"])
        .dimensions(2)
        .extra("user", "u");

    let reply = client(&url).embed(&request).await.unwrap();

    assert_eq!(reply.vectors, [[-0.093_994_14, 1.0], [-0.313_720_7, 0.5]]);
    assert_eq!(
        (reply.model.as_str(), reply.usage.input_tokens),
        ("text-embedding-3-small", 2)
    );
    assert_eq!(reply.rate_limit.requests_remaining, Some(7));
    let request = requests.join().unwrap().remove(0);
    assert!(request.starts_with("POST /v1/embeddings HTTP/1.1"));
    assert!(request.contains("authorization: Bearer test-key"));
    assert_eq!(
        sent(&request),
        json!({ "model": "text-embedding-3-small", "input": ["hi", "there"], "dimensions": 2, "user": "u" })
    );
}

#[tokio::test]
async fn a_compatible_server_is_asked_the_same_way_and_retried() {
    let (url, requests) = serve_each(vec![
        ("503 Service Unavailable", "retry-after: 0\r\n", "{}"),
        // Without usage, which not every server reports.
        ("200 OK", "", r#"{"data":[{"embedding":[1],"index":0}],"model":"m"}"#),
    ]);

    let reply = client(&url)
        .embed(&EmbedRequest::new("local:m").text("hi"))
        .await
        .unwrap();

    assert_eq!((reply.vectors, reply.usage.input_tokens), (vec![vec![1.0]], 0));
    let requests = requests.join().unwrap();
    assert_eq!(sent(&requests[1]), json!({ "model": "m", "input": ["hi"] }));
}

#[tokio::test]
async fn vectors_that_do_not_match_the_texts_are_an_error() {
    let bodies = [
        r#"{"model":"m","data":[{"embedding":[1],"index":0}]}"#,
        r#"{"model":"m","data":[{"embedding":[1],"index":0},{"embedding":[1],"index":0}]}"#,
        r#"{"model":"m","data":[{"embedding":[1],"index":0},{"embedding":[1],"index":2}]}"#,
        r#"{"model":"m","data":[{"embedding":[1],"index":0},{"embedding":["1"],"index":1}]}"#,
        r#"{"model":"m","data":[{"embedding":[1],"index":0},{"embedding":"AACAPw==","index":1}]}"#,
    ];
    let (url, requests) = serve_each(bodies.iter().map(|&body| ("200 OK", "", body)).collect());
    let request = EmbedRequest::new("openai:m").texts(["a", "b"]);

    for body in bodies {
        let error = client(&url).embed(&request).await.unwrap_err();
        assert!(matches!(error, Error::Decode(_)), "{body}: {error}");
    }
    requests.join().unwrap();
}

#[tokio::test]
async fn an_error_in_a_successful_reply_is_an_error() {
    let (url, requests) = serve_each(vec![("200 OK", "", r#"{"error":{"message":"no such model"}}"#)]);

    let error = client(&url)
        .embed(&EmbedRequest::new("local:m").text("a"))
        .await
        .unwrap_err();

    assert!(matches!(error, Error::Api { status: 200, ref body, .. } if body.contains("no such model")));
    requests.join().unwrap();
}

#[tokio::test]
async fn a_provider_without_embeddings_says_so_before_anything_is_sent() {
    let client = Client::new().provider_at("claude", Anthropic, "k", "http://127.0.0.1:9");

    let error = client
        .embed(&EmbedRequest::new("claude:m").text("a"))
        .await
        .unwrap_err();

    assert!(matches!(error, Error::Unsupported(_)), "{error}");
}
