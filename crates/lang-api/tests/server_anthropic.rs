//! The Messages codec run in reverse: what it encodes, it decodes back.

#![cfg(all(feature = "openai", feature = "anthropic"))]

use lang_api::protocol::{Anthropic, Incoming, OpenAiChat, Protocol, ServerProtocol};
use lang_api::{
    Cache, Effort, Error, Event, Fallback, FinishReason, Message, Part, Request, Response, Role, Source, Tool,
};
use serde_json::{Value, json};

fn decode(body: Value) -> Result<Incoming, Error> {
    Anthropic.decode_request(body)
}

fn with(field: &str, value: Value) -> Value {
    let mut body = json!({ "model": "m", "max_tokens": 9, "messages": [{ "role": "user", "content": "hi" }] });
    body[field] = value;
    body
}

#[test]
fn a_request_survives_a_round_trip() {
    let mut request = Request::new("m")
        .system("Be brief.")
        .message(Message::new(
            Role::User,
            vec![
                Part::Text("What are these?".into()),
                Part::Image(Source::bytes("image/png", *b"png")),
                Part::Image(Source::url("https://example.com/a.png")),
                Part::File {
                    source: Source::bytes("text/plain", *b"notes"),
                    name: Some("a.txt".into()),
                },
            ],
        ))
        .message(Message::new(
            Role::Assistant,
            vec![Part::ToolCall {
                id: "1".into(),
                name: "weather".into(),
                arguments: r#"{"city":"Pune"}"#.into(),
            }],
        ))
        .message(Message::tool_result("1", "31C"))
        .tool(Tool {
            name: "weather".into(),
            description: "Current weather".into(),
            parameters: json!({ "type": "object" }),
        })
        .effort(Effort::Low)
        .schema(json!({ "type": "object" }))
        .fallback(Fallback::Models(vec!["other".into()]))
        .cache(Cache::Hour);
    request.max_output_tokens = Some(50);
    let body = Anthropic.encode_stream("m", &request).unwrap();

    let incoming = decode(body.clone()).unwrap();

    assert!(incoming.stream && incoming.untranslated.is_empty());
    assert_eq!(incoming.request.messages, request.messages);
    assert_eq!(Anthropic.encode_stream("m", &incoming.request).unwrap(), body);
}

#[test]
fn thinking_blocks_go_back_to_anthropic_unchanged() {
    let blocks = json!([
        { "type": "thinking", "thinking": "", "signature": "sig" },
        { "type": "tool_use", "id": "1", "name": "weather", "input": {} }
    ]);
    let body = with("messages", json!([{ "role": "assistant", "content": blocks }]));

    let incoming = decode(body).unwrap();

    assert_eq!(
        Anthropic.encode("m", &incoming.request).unwrap()["messages"][0]["content"],
        blocks
    );
    // Another provider gets the call alone.
    let other = OpenAiChat::default().encode("m", &incoming.request).unwrap();
    assert_eq!(other["messages"][0]["tool_calls"][0]["id"], "1");
}

#[test]
fn what_cannot_be_translated_is_reported() {
    let incoming = decode(with("thinking", json!({ "type": "adaptive" }))).unwrap();
    assert_eq!(incoming.untranslated["thinking"]["type"], "adaptive");

    let unsupported = [
        with(
            "messages",
            json!([{ "role": "user", "content": [
                { "type": "text", "text": "a", "cache_control": { "type": "ephemeral" } }
            ] }]),
        ),
        with("messages", json!([{ "role": "system", "content": "a" }])),
        with(
            "tools",
            json!([{ "type": "web_search_20260318", "name": "web_search" }]),
        ),
    ];
    for body in unsupported {
        assert!(matches!(decode(body.clone()), Err(Error::Unsupported(_))), "{body}");
    }
    let missing = json!({ "model": "m", "messages": [] });
    assert!(matches!(decode(missing), Err(Error::Decode(_))));
}

fn reply(message: Value, finish: &str) -> Response {
    OpenAiChat::default()
        .decode(json!({
            "id": "c", "model": "answered",
            "choices": [{ "message": message, "finish_reason": finish }],
            "usage": { "prompt_tokens": 7, "completion_tokens": 3, "prompt_tokens_details": { "cached_tokens": 2 } }
        }))
        .unwrap()
}

fn call(id: &str, arguments: &str) -> Value {
    json!({ "id": id, "type": "function", "function": { "name": "weather", "arguments": arguments } })
}

#[test]
fn a_reply_from_another_provider_survives_a_round_trip() {
    let replies = [
        reply(json!({ "content": "Hello" }), "stop"),
        reply(json!({ "tool_calls": [call("a", r#"{"city":"Pune"}"#)] }), "tool_calls"),
        reply(json!({ "content": "Hel" }), "length"),
    ];
    for sent in replies {
        let received = Anthropic.decode(Anthropic.encode_response(&sent).unwrap()).unwrap();

        assert_eq!(received.message.content, sent.message.content);
        assert_eq!(received.finish, sent.finish);
        assert_eq!(received.usage, sent.usage);
        assert_eq!(received.model, "answered");
    }
}

#[test]
fn a_stream_survives_a_round_trip() {
    let done = reply(
        json!({ "content": "Checking.", "tool_calls": [call("a", r#"{"city":"Pune"}"#), call("b", "{}")] }),
        "tool_calls",
    );
    let start = |index, id: &str| Event::ToolCallStart {
        index,
        id: id.into(),
        name: "weather".into(),
    };
    let events = [
        Event::Text("Check".into()),
        Event::Text("ing.".into()),
        start(1, "a"),
        Event::ToolCallArguments {
            index: 1,
            delta: r#"{"city":"Pune"}"#.into(),
        },
        start(4, "b"),
        Event::Done(Box::new(done.clone())),
    ];
    let incoming = decode(with("stream", json!(true))).unwrap();
    let mut encoder = Anthropic.stream_encoder(&incoming);
    let mut decoder = Anthropic.stream_decoder();
    let mut received = Vec::new();

    for event in &events {
        for data in encoder.push(event).unwrap() {
            received.extend(decoder.push(data).unwrap());
        }
    }

    let Some(Event::Done(response)) = received.last() else {
        panic!("no Done in {received:?}");
    };
    assert_eq!(response.message.content, done.message.content);
    assert_eq!(response.finish, FinishReason::ToolCalls);
    assert_eq!(response.usage, done.usage);
}
