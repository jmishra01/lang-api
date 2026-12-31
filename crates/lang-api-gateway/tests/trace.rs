//! The spans of model calls.
#![cfg(feature = "otel")]

#[path = "../../lang-api/tests/common/server.rs"]
mod server;

use std::sync::{Arc, Mutex};

use lang_api::Client;
use lang_api::protocol::OpenAiChat;
use lang_api_gateway::Setup;
use opentelemetry::global;
use opentelemetry::trace::Status;
use opentelemetry_sdk::error::OTelSdkResult;
use opentelemetry_sdk::trace::{SdkTracerProvider, SpanData, SpanExporter};
use serde_json::json;
use server::serve_each;

/// Keeps the spans it is given.
#[derive(Debug, Clone, Default)]
struct Kept(Arc<Mutex<Vec<SpanData>>>);

impl SpanExporter for Kept {
    async fn export(&self, batch: Vec<SpanData>) -> OTelSdkResult {
        self.0.lock().unwrap().extend(batch);
        Ok(())
    }
}

fn attribute(span: &SpanData, name: &str) -> String {
    let found = span.attributes.iter().find(|kept| kept.key.as_str() == name);
    found.map_or_else(String::new, |kept| kept.value.to_string())
}

#[tokio::test]
async fn a_call_leaves_a_span_without_what_was_said() {
    let kept = Kept::default();
    let exporter = SdkTracerProvider::builder().with_simple_exporter(kept.clone()).build();
    global::set_tracer_provider(exporter);
    const REPLY: &str = r#"{"id":"c1","model":"m-2","choices":[{"message":{"content":"private-answer"},"finish_reason":"stop"}],"usage":{"prompt_tokens":2,"completion_tokens":1}}"#;
    let (provider, requests) = serve_each(vec![
        ("200 OK", "", REPLY),
        ("400 Bad Request", "", r#"{"error":"private-question was bad"}"#),
        (
            "200 OK",
            "",
            r#"{"data":[{"embedding":[1],"index":0}],"model":"e-2","usage":{"prompt_tokens":3}}"#,
        ),
    ]);
    let client = Client::new()
        .provider_at("work", OpenAiChat::default(), "secret", &provider)
        .max_retries(0);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1/chat/completions", listener.local_addr().unwrap());
    let router = lang_api_gateway::router(Setup::new(client));
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let trace = "0af7651916cd43dd8448eb211c80319c";
    let body =
        json!({ "model": "work:m", "max_tokens": 9, "messages": [{ "role": "user", "content": "private-question" }] });

    for _ in 0..2 {
        let request = reqwest::Client::new().post(&url).json(&body);
        let request = request.header("traceparent", format!("00-{trace}-b7ad6b7169203331-01"));
        request.send().await.unwrap().bytes().await.unwrap();
    }
    let embeddings = url.replace("chat/completions", "embeddings");
    let request = reqwest::Client::new().post(embeddings);
    let request = request.json(&json!({ "model": "work:e", "input": "private-question" }));
    request.send().await.unwrap().bytes().await.unwrap();

    requests.join().unwrap();
    let spans = kept.0.lock().unwrap();
    let [answered, failed, embedded] = &spans[..] else {
        panic!("{} spans", spans.len());
    };
    assert_eq!(answered.name, "chat m");
    for (name, value) in [
        ("gen_ai.operation.name", "chat"),
        ("gen_ai.provider.name", "openai"),
        ("gen_ai.request.model", "m"),
        ("gen_ai.request.max_tokens", "9"),
        ("gen_ai.response.model", "m-2"),
        ("gen_ai.response.id", "c1"),
        ("gen_ai.usage.input_tokens", "2"),
        ("gen_ai.usage.output_tokens", "1"),
        ("gen_ai.response.finish_reasons", "[\"stop\"]"),
    ] {
        assert_eq!(attribute(answered, name), value, "{name}");
    }
    assert_eq!(answered.span_context.trace_id().to_string(), trace);
    assert_eq!(attribute(failed, "error.type"), "400");
    assert!(matches!(failed.status, Status::Error { .. }));
    assert_eq!(embedded.name, "embeddings e");
    for (name, value) in [
        ("gen_ai.operation.name", "embeddings"),
        ("gen_ai.request.model", "e"),
        ("gen_ai.response.model", "e-2"),
        ("gen_ai.usage.input_tokens", "3"),
    ] {
        assert_eq!(attribute(embedded, name), value, "{name}");
    }
    assert!(!format!("{spans:?}").contains("private-"));
}
