//! Saves real replies under `tests/recordings`, for `replay.rs` to serve. To record again:
//!
//! ```text
//! cargo test -p lang-api --test record openai -- --ignored
//! ```
//!
//! Only the body and the rate-limit headers are kept. Read them before committing.

#![cfg(all(feature = "openai", feature = "anthropic", feature = "gemini"))]

mod common;

use std::fs;
use std::path::Path;

use lang_api::protocol::{Anthropic, Gemini, OpenAi, OpenAiChat, Protocol};
use lang_api::{Effort, Request};

async fn record(provider: &str, protocol: &dyn Protocol, key: &str, model: &str) {
    let key = std::env::var(key).unwrap_or_else(|_| panic!("{key} is not set"));
    let folder = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/recordings")
        .join(provider);
    fs::create_dir_all(&folder).unwrap();

    let mut tool = common::tool(model);
    if provider == "openai-chat" {
        // The model takes tools in Chat Completions only without reasoning.
        tool = tool.effort(Effort::Off);
    }
    let scenarios: [(&str, Request); 2] = [("text", common::text(model)), ("tool", tool)];
    for (name, request) in scenarios {
        for (file, body) in [
            (format!("{name}.json"), protocol.encode(model, &request).unwrap()),
            (format!("{name}.sse"), protocol.encode_stream(model, &request).unwrap()),
        ] {
            let url = format!("{}{}", protocol.default_base_url(), protocol.path());
            let call = reqwest::Client::new().post(url).json(&body);
            let mut call = match protocol.api_key_header() {
                Some(header) => call.header(header, &key),
                None => call.bearer_auth(&key),
            };
            for (header, value) in protocol.headers() {
                call = call.header(*header, *value);
            }
            let reply = call.send().await.unwrap();
            let status = reply.status();
            let mut limits: Vec<String> = reply
                .headers()
                .iter()
                .filter(|(header, _)| header.as_str().contains("ratelimit"))
                .map(|(header, value)| format!("{header}: {}\n", value.to_str().unwrap()))
                .collect();
            limits.sort();
            let text = reply.text().await.unwrap();
            assert!(status.is_success(), "{status}: {text}");
            fs::write(folder.join(&file), text).unwrap();
            fs::write(folder.join(format!("{file}.headers")), limits.concat()).unwrap();
        }
    }
}

#[tokio::test]
#[ignore = "calls the real API and overwrites the recordings"]
async fn openai() {
    record("openai", &OpenAi, "OPENAI_API_KEY", "gpt-6-luna").await;
}

#[tokio::test]
#[ignore = "calls the real API and overwrites the recordings"]
async fn openai_chat() {
    record("openai-chat", &OpenAiChat::default(), "OPENAI_API_KEY", "gpt-6-luna").await;
}

#[tokio::test]
#[ignore = "calls the real API and overwrites the recordings"]
async fn anthropic() {
    record("anthropic", &Anthropic, "ANTHROPIC_API_KEY", "claude-haiku-5-5").await;
}

#[tokio::test]
#[ignore = "calls the real API and overwrites the recordings"]
async fn gemini() {
    record("gemini", &Gemini, "GEMINI_API_KEY", "gemini-3.6-flash").await;
}
