//! Runs the client against replies recorded from the real APIs by `record.rs`.

#![cfg(all(feature = "openai", feature = "anthropic", feature = "gemini"))]

mod common;
#[path = "common/server.rs"]
mod server;

use std::fs;
use std::path::Path;

use lang_api::protocol::{Anthropic, Gemini, OpenAi, OpenAiChat, Protocol};
use lang_api::{Client, Event, FinishReason, Part, Response};

fn recording(provider: &str, file: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/recordings")
        .join(provider)
        .join(file);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// A client whose one request is answered by a recording.
fn client(provider: &str, protocol: impl Protocol + 'static, file: &str) -> Client {
    let headers = recording(provider, &format!("{file}.headers")).replace('\n', "\r\n");
    let reply = ("200 OK".to_owned(), headers, recording(provider, file));
    let (url, _) = server::serve_each(vec![reply]);
    Client::new().provider_at(provider, protocol, "test-key", url)
}

fn check_common(response: &Response) {
    assert!(response.usage.input_tokens > 0 && response.usage.output_tokens > 0);
    // Gemini sends no rate-limit headers.
    if response.raw["object"] == "interaction" {
        return;
    }
    let limit = response.rate_limit;
    assert!(
        limit.requests_limit.is_some() && limit.requests_remaining.is_some(),
        "{limit:?}"
    );
    assert!(
        limit.tokens_limit.is_some() && limit.tokens_remaining.is_some(),
        "{limit:?}"
    );
}

fn check_text(response: &Response) {
    check_common(response);
    assert_eq!(response.finish, FinishReason::Stop);
    assert!(response.text().to_lowercase().contains("pong"), "{}", response.text());
}

/// Returns the arguments of the one tool call.
fn check_tool(response: &Response) -> &str {
    check_common(response);
    assert_eq!(response.finish, FinishReason::ToolCalls);
    let calls: Vec<_> = response
        .message
        .content
        .iter()
        .filter_map(|part| match part {
            Part::ToolCall { name, arguments, .. } => Some((name, arguments)),
            _ => None,
        })
        .collect();
    let [(name, arguments)] = calls[..] else {
        panic!("expected one tool call, got {calls:?}");
    };
    assert_eq!(name, "weather");
    assert!(arguments.contains("Pune"), "{arguments}");
    arguments
}

async fn replay(provider: &str, protocol: impl Protocol + Copy + 'static) {
    let model = format!("{provider}:m");

    let whole = client(provider, protocol, "text.json");
    check_text(&whole.send(&common::text(&model)).await.unwrap());
    let whole = client(provider, protocol, "tool.json");
    check_tool(&whole.send(&common::tool(&model)).await.unwrap());

    for (file, request) in [("text.sse", common::text(&model)), ("tool.sse", common::tool(&model))] {
        let mut stream = client(provider, protocol, file).stream(&request).await.unwrap();
        let (mut text, mut arguments) = (String::new(), String::new());
        let done = loop {
            match stream.next().await.unwrap().expect("Done comes before the end") {
                Event::Text(delta) => text.push_str(&delta),
                Event::ToolCallArguments { delta, .. } => arguments.push_str(&delta),
                Event::Done(response) => break response,
                _ => {}
            }
        };
        assert_eq!(text, done.text());
        if file == "text.sse" {
            check_text(&done);
        } else {
            assert_eq!(arguments, check_tool(&done));
        }
    }
}

#[tokio::test]
async fn openai() {
    replay("openai", OpenAi).await;
}

#[tokio::test]
async fn openai_chat() {
    replay("openai-chat", OpenAiChat::default()).await;
}

#[tokio::test]
#[ignore = "not recorded yet; see record.rs"]
async fn anthropic() {
    replay("anthropic", Anthropic).await;
}

#[tokio::test]
#[ignore = "not recorded yet; see record.rs"]
async fn gemini() {
    replay("gemini", Gemini).await;
}
