//! Smoke tests against the real APIs. They cost a little money, so they are ignored by default:
//!
//! ```text
//! cargo test -p lang-api --test live openai -- --ignored
//! ```
//!
//! They need `OPENAI_API_KEY`, `ANTHROPIC_API_KEY` or `GEMINI_API_KEY`. `OPENAI_MODEL`,
//! `ANTHROPIC_MODEL` and `GEMINI_MODEL` pick another model.
//!
//! `azure` needs `AZURE_OPENAI_ENDPOINT`, `AZURE_OPENAI_API_KEY` and, in `AZURE_OPENAI_MODEL`, the
//! name of a deployment.
//!
//! `bedrock`, `bedrock_chat` and `bedrock_anthropic` need `AWS_BEARER_TOKEN_BEDROCK` and `AWS_REGION`.
//!
//! `vertex` needs the `google-cloud` feature, a Google Cloud login, `GOOGLE_CLOUD_PROJECT` and
//! `GOOGLE_CLOUD_LOCATION`.
//!
//! `openai_chat` runs against OpenAI, or against the server at `OPENAI_CHAT_BASE_URL`:
//!
//! ```text
//! OPENAI_CHAT_BASE_URL=http://localhost:11434/v1 OPENAI_CHAT_MODEL=<model> \
//!     cargo test -p lang-api --test live openai_chat -- --ignored
//! ```

#![cfg(all(feature = "openai", feature = "anthropic", feature = "gemini"))]

mod common;

use lang_api::{
    Cache, Client, Effort, EmbedRequest, Event, Fallback, FinishReason, Message, Part, Request, Response, Role, Source,
};

fn model(provider: &str, variable: &str, default: &str) -> String {
    let name = std::env::var(variable).unwrap_or_else(|_| default.to_owned());
    format!("{provider}:{name}")
}

async fn streamed(client: &Client, request: &Request) -> (String, Response) {
    let mut stream = client.stream(request).await.unwrap();
    let mut text = String::new();
    while let Some(event) = stream.next().await.unwrap() {
        match event {
            Event::Text(delta) => text.push_str(&delta),
            Event::Done(response) => return (text, *response),
            _ => {}
        }
    }
    panic!("stream ended without Done");
}

/// A text reply both ways, then a tool call answered in a second turn.
async fn smoke(model: &str) {
    let client = Client::from_env();

    let whole = client.send(&common::text(model)).await.unwrap();
    assert_eq!(whole.finish, FinishReason::Stop);
    assert!(whole.text().to_lowercase().contains("pong"), "{}", whole.text());
    assert!(whole.usage.input_tokens > 0 && whole.usage.output_tokens > 0);
    // Gemini sends no rate-limit headers, and other servers need not.
    let silent = ["gemini:", "vertex:", "bedrock"]
        .iter()
        .any(|name| model.starts_with(name));
    if !silent && std::env::var("OPENAI_CHAT_BASE_URL").is_err() {
        assert!(whole.rate_limit.requests_remaining.is_some(), "{:?}", whole.rate_limit);
    }

    let (text, done) = streamed(&client, &common::text(model)).await;
    assert_eq!(text, done.text());
    assert_eq!(done.finish, FinishReason::Stop);

    let mut request = common::tool(model);
    if model.starts_with("openai-chat:") && std::env::var("OPENAI_CHAT_BASE_URL").is_err() {
        // OpenAI's default model here takes tools in Chat Completions only without reasoning.
        request = request.effort(Effort::Off);
    }
    let (_, call) = streamed(&client, &request).await;
    assert_eq!(call.finish, FinishReason::ToolCalls);
    let id = call
        .message
        .content
        .iter()
        .find_map(|part| match part {
            Part::ToolCall { id, .. } => Some(id.clone()),
            _ => None,
        })
        .expect("a tool call");

    let request = request
        .message(call.message)
        .message(Message::tool_result(id, "31 degrees Celsius"));
    let answer = client.send(&request).await.unwrap();
    assert!(answer.text().contains("31"), "{}", answer.text());
}

/// An image and a PDF, each with a question only its content answers.
async fn media(model: &str) {
    let client = Client::from_env();
    let cases = [
        (
            Part::Image(Source::bytes("image/png", include_bytes!("media/red.png"))),
            "What colour is this image? Answer with one word.",
            "red",
        ),
        (
            Part::File {
                source: Source::bytes("application/pdf", include_bytes!("media/word.pdf")),
                name: None,
            },
            "Which word is in this document? Answer with that word.",
            "pineapple",
        ),
    ];
    for (part, question, expected) in cases {
        let message = Message::new(Role::User, vec![part, Part::Text(question.into())]);
        let reply = client.send(&Request::new(model).message(message)).await.unwrap();
        assert!(reply.text().to_lowercase().contains(expected), "{}", reply.text());
    }
}

#[tokio::test]
#[ignore = "calls the real API"]
async fn openai_media() {
    media(&model("openai", "OPENAI_MODEL", "gpt-6-luna")).await;
}

#[tokio::test]
#[ignore = "calls the real API"]
async fn openai_chat_media() {
    media(&model("openai-chat", "OPENAI_CHAT_MODEL", "gpt-6-luna")).await;
}

#[tokio::test]
#[ignore = "calls the real API"]
async fn anthropic_media() {
    media(&model("anthropic", "ANTHROPIC_MODEL", "claude-haiku-5-5")).await;
}

#[tokio::test]
#[ignore = "calls the real API"]
async fn gemini_media() {
    media(&model("gemini", "GEMINI_MODEL", "gemini-3.6-flash")).await;
}

#[cfg(feature = "google-cloud")]
#[tokio::test]
#[ignore = "calls the real API"]
async fn vertex() {
    smoke(&model("vertex", "GEMINI_MODEL", "gemini-3.6-flash")).await;
}

#[tokio::test]
#[ignore = "calls the real API"]
async fn bedrock() {
    smoke(&model("bedrock", "BEDROCK_MODEL", "us.openai.gpt-6-luna")).await;
}

#[tokio::test]
#[ignore = "calls the real API"]
async fn bedrock_chat() {
    smoke(&model("bedrock-chat", "BEDROCK_CHAT_MODEL", "us.openai.gpt-6-luna")).await;
}

#[tokio::test]
#[ignore = "calls the real API"]
async fn bedrock_anthropic() {
    let default = "global.anthropic.claude-haiku-5-5";
    smoke(&model("bedrock-anthropic", "BEDROCK_ANTHROPIC_MODEL", default)).await;
}

#[tokio::test]
#[ignore = "calls the real API"]
async fn azure() {
    smoke(&model("azure", "AZURE_OPENAI_MODEL", "gpt-6-luna")).await;
}

#[tokio::test]
#[ignore = "calls the real API"]
async fn azure_chat() {
    smoke(&model("azure-chat", "AZURE_OPENAI_MODEL", "gpt-6-luna")).await;
}

#[tokio::test]
#[ignore = "calls the real API"]
async fn openai() {
    smoke(&model("openai", "OPENAI_MODEL", "gpt-6-luna")).await;
}

#[tokio::test]
#[ignore = "calls the real API"]
async fn openai_chat() {
    smoke(&model("openai-chat", "OPENAI_CHAT_MODEL", "gpt-6-luna")).await;
}

#[tokio::test]
#[ignore = "calls the real API"]
async fn anthropic() {
    smoke(&model("anthropic", "ANTHROPIC_MODEL", "claude-haiku-5-5")).await;
}

#[tokio::test]
#[ignore = "calls the real API"]
async fn gemini() {
    smoke(&model("gemini", "GEMINI_MODEL", "gemini-3.6-flash")).await;
}

/// The setting is accepted by a model that reasons.
async fn reasoning(model: &str) {
    let mut request = common::text(model).effort(Effort::Low);
    request.max_output_tokens = Some(2000);
    let reply = Client::from_env().send(&request).await.unwrap();
    assert!(reply.text().to_lowercase().contains("pong"), "{}", reply.text());
}

#[tokio::test]
#[ignore = "calls the real API"]
async fn openai_reasoning() {
    reasoning(&model("openai", "OPENAI_REASONING_MODEL", "gpt-6-luna")).await;
}

#[tokio::test]
#[ignore = "calls the real API"]
async fn openai_chat_reasoning() {
    reasoning(&model("openai-chat", "OPENAI_CHAT_REASONING_MODEL", "gpt-6-luna")).await;
}

#[tokio::test]
#[ignore = "calls the real API"]
async fn anthropic_reasoning() {
    reasoning(&model("anthropic", "ANTHROPIC_MODEL", "claude-haiku-5-5")).await;
}

#[tokio::test]
#[ignore = "calls the real API"]
async fn gemini_reasoning() {
    reasoning(&model("gemini", "GEMINI_MODEL", "gemini-3.6-flash")).await;
}

/// A long system prompt written by one request is read by another that asks something else.
#[tokio::test]
#[ignore = "calls the real API"]
async fn anthropic_caching() {
    let client = Client::from_env();
    let model = model("anthropic", "ANTHROPIC_MODEL", "claude-haiku-5-5");
    // Longer than the minimum of any current model.
    let system = "You answer in one word. ".repeat(1000);
    let ask = |question: &str| Request::new(&model).system(&system).user(question).cache(Cache::On);

    client.send(&ask("Say yes.")).await.unwrap();
    let second = client.send(&ask("Say no.")).await.unwrap();

    assert!(second.usage.cached_input_tokens > 0, "{:?}", second.usage);
}

#[tokio::test]
#[ignore = "calls the real API"]
async fn gemini_caching_off() {
    let request = common::text(&model("gemini", "GEMINI_MODEL", "gemini-3.6-flash")).cache(Cache::Off);
    Client::from_env().send(&request).await.unwrap();
}

/// The reply is JSON of the asked-for shape.
async fn structured(model: &str) {
    let schema = serde_json::json!({
        "type": "object",
        "properties": { "city": { "type": "string" }, "celsius": { "type": "integer" } },
        "required": ["city", "celsius"],
        "additionalProperties": false
    });
    let mut request = Request::new(model)
        .user("It is 31 degrees Celsius in Pune.")
        .schema(schema);
    request.max_output_tokens = Some(1000);

    let reply = Client::from_env().send(&request).await.unwrap();

    assert_eq!(reply.finish, FinishReason::Stop);
    let value: serde_json::Value = serde_json::from_str(&reply.text()).unwrap();
    assert_eq!(value, serde_json::json!({ "city": "Pune", "celsius": 31 }));
}

#[tokio::test]
#[ignore = "calls the real API"]
async fn openai_structured() {
    structured(&model("openai", "OPENAI_MODEL", "gpt-6-luna")).await;
}

#[tokio::test]
#[ignore = "calls the real API"]
async fn openai_chat_structured() {
    structured(&model("openai-chat", "OPENAI_CHAT_MODEL", "gpt-6-luna")).await;
}

#[tokio::test]
#[ignore = "calls the real API"]
async fn anthropic_structured() {
    structured(&model("anthropic", "ANTHROPIC_MODEL", "claude-haiku-5-5")).await;
}

#[tokio::test]
#[ignore = "calls the real API"]
async fn gemini_structured() {
    structured(&model("gemini", "GEMINI_MODEL", "gemini-3.6-flash")).await;
}

#[cfg(feature = "schemars")]
#[derive(Debug, serde::Deserialize, schemars::JsonSchema, PartialEq)]
struct Weather {
    city: String,
    celsius: i32,
    note: Option<String>,
}

/// The derived schema is one the provider takes.
#[cfg(feature = "schemars")]
async fn extract(model: &str) {
    let request = Request::new(model).user("It is 31 degrees Celsius in Pune. Leave the note null.");
    let (weather, _) = Client::from_env().extract::<Weather>(&request).await.unwrap();
    assert_eq!((weather.city.as_str(), weather.celsius), ("Pune", 31));
}

#[cfg(feature = "schemars")]
#[tokio::test]
#[ignore = "calls the real API"]
async fn openai_extract() {
    extract(&model("openai", "OPENAI_MODEL", "gpt-6-luna")).await;
}

#[cfg(feature = "schemars")]
#[tokio::test]
#[ignore = "calls the real API"]
async fn openai_chat_extract() {
    extract(&model("openai-chat", "OPENAI_CHAT_MODEL", "gpt-6-luna")).await;
}

#[cfg(feature = "schemars")]
#[tokio::test]
#[ignore = "calls the real API"]
async fn anthropic_extract() {
    extract(&model("anthropic", "ANTHROPIC_MODEL", "claude-haiku-5-5")).await;
}

#[cfg(feature = "schemars")]
#[tokio::test]
#[ignore = "calls the real API"]
async fn gemini_extract() {
    extract(&model("gemini", "GEMINI_MODEL", "gemini-3.6-flash")).await;
}

/// The beta header and the setting are accepted. A refusal cannot be provoked on purpose.
#[tokio::test]
#[ignore = "calls the real API"]
async fn anthropic_fallback() {
    let model = model("anthropic", "ANTHROPIC_FALLBACK_MODEL", "claude-sonnet-5-6");
    let request = common::text(&model).fallback(Fallback::Default);
    Client::from_env().send(&request).await.unwrap();
}

/// Texts that mean the same are closer to each other than to one that does not.
async fn embed(model: &str) {
    let texts = [
        "A cat sat on the mat.",
        "A kitten was sitting on a rug.",
        "Interest rates rose again.",
    ];
    let reply = Client::from_env()
        .embed(&EmbedRequest::new(model).texts(texts))
        .await
        .unwrap();

    let closeness = |a: usize, b: usize| {
        let dot = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f32>();
        let (a, b) = (&reply.vectors[a], &reply.vectors[b]);
        dot(a, b) / (dot(a, a) * dot(b, b)).sqrt()
    };
    assert!(closeness(0, 1) > closeness(0, 2) && closeness(0, 1) > closeness(1, 2));
}

#[tokio::test]
#[ignore = "calls the real API"]
async fn openai_embed() {
    embed(&model("openai", "OPENAI_EMBED_MODEL", "text-embedding-3-small")).await;
    let short = EmbedRequest::new("openai:text-embedding-3-small")
        .text("hi")
        .dimensions(8);
    let reply = Client::from_env().embed(&short).await.unwrap();
    assert_eq!(reply.vectors[0].len(), 8);
    assert!(reply.usage.input_tokens > 0 && reply.rate_limit.requests_remaining.is_some());
}

#[tokio::test]
#[ignore = "calls the real API"]
async fn openai_chat_embed() {
    embed(&model(
        "openai-chat",
        "OPENAI_CHAT_EMBED_MODEL",
        "text-embedding-3-small",
    ))
    .await;
}
