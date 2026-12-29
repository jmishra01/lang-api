//! `Client::extract` against a local server.

#![cfg(all(feature = "schemars", feature = "openai"))]

#[path = "common/server.rs"]
mod server;

use lang_api::protocol::OpenAiChat;
use lang_api::{Client, Error, FinishReason, Request};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Debug, Deserialize, JsonSchema, PartialEq)]
struct City {
    name: String,
}

fn reply(content: &str, finish: &str) -> (String, String, String) {
    let body = json!({
        "id": "c", "model": "m",
        "choices": [{ "message": { "role": "assistant", "content": content }, "finish_reason": finish }],
        "usage": { "prompt_tokens": 10, "completion_tokens": 2 }
    });
    ("200 OK".to_owned(), String::new(), body.to_string())
}

fn client(url: String) -> Client {
    Client::new().provider_at("local", OpenAiChat::default(), "key", url)
}

fn request() -> Request {
    Request::new("local:m").user("Where?")
}

fn body(request: &str) -> Value {
    serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap()
}

#[tokio::test]
async fn a_reply_that_does_not_fit_is_asked_again() {
    let replies = vec![reply(r#"{"town":"Pune"}"#, "stop"), reply(r#"{"name":"Pune"}"#, "stop")];
    let (url, server) = server::serve_each(replies);

    let (city, response) = client(url).extract::<City>(&request()).await.unwrap();

    assert_eq!(city, City { name: "Pune".into() });
    assert_eq!((response.usage.input_tokens, response.usage.output_tokens), (20, 4));
    let sent = server.join().unwrap();
    let second = body(&sent[1]);
    assert_eq!(
        second["response_format"]["json_schema"]["schema"]["required"],
        json!(["name"])
    );
    assert_eq!(second["messages"][1]["content"], r#"{"town":"Pune"}"#);
    assert!(second["messages"][2]["content"].as_str().unwrap().contains("name"));
}

#[tokio::test]
async fn retries_stop_at_the_limit() {
    let (url, _) = server::serve_each(vec![reply("no", "stop"), reply("still no", "stop")]);

    let error = client(url)
        .extract_retries(1)
        .extract::<City>(&request())
        .await
        .unwrap_err();

    assert!(matches!(error, Error::Extract { response, .. } if response.text() == "still no"));
}

#[tokio::test]
async fn a_cut_off_reply_is_not_asked_again() {
    let (url, _) = server::serve_each(vec![reply(r#"{"name":"#, "length")]);

    let error = client(url).extract::<City>(&request()).await.unwrap_err();

    assert!(matches!(error, Error::Extract { response, .. } if response.finish == FinishReason::Length));
}

#[tokio::test]
async fn a_schema_of_your_own_is_refused() {
    let request = request().schema(json!({}));
    let result = Client::new().extract::<City>(&request).await;
    assert!(matches!(result, Err(Error::Unsupported(_))));
}
