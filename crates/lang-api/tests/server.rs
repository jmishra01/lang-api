//! The codecs run in reverse: what they encode, they decode back.

#![cfg(all(feature = "openai", feature = "anthropic"))]

use lang_api::protocol::{Anthropic, Incoming, OpenAiChat, Protocol, ServerProtocol};
use lang_api::{Effort, Error, Event, FinishReason, Message, Part, Request, Response, Role, Source, Tool};
use serde_json::{Value, json};

const CODEC: fn() -> OpenAiChat = OpenAiChat::default;

fn decode(body: Value) -> Result<Incoming, Error> {
    CODEC().decode_request(body)
}

fn with(field: &str, value: Value) -> Value {
    let mut body = json!({ "model": "m", "messages": [{ "role": "user", "content": "hi" }] });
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
                    source: Source::bytes("application/pdf", *b"pdf"),
                    name: Some("a.pdf".into()),
                },
            ],
        ))
        .message(Message::new(
            Role::Assistant,
            vec![
                Part::Text("Let me check.".into()),
                Part::ToolCall {
                    id: "1".into(),
                    name: "weather".into(),
                    arguments: "{}".into(),
                },
                Part::ToolCall {
                    id: "2".into(),
                    name: "weather".into(),
                    arguments: "{}".into(),
                },
            ],
        ))
        .message(Message::new(
            Role::User,
            ["1", "2"]
                .map(|id| Part::ToolResult {
                    call_id: id.into(),
                    content: "31C".into(),
                    is_error: false,
                })
                .to_vec(),
        ))
        .tool(Tool::new("weather", "Current weather", json!({ "type": "object" })))
        .effort(Effort::Low)
        .schema(json!({ "type": "object" }));
    request.max_output_tokens = Some(50);
    request.temperature = Some(0.5);
    let body = CODEC().encode_stream("m", &request).unwrap();

    let incoming = decode(body.clone()).unwrap();

    assert!(incoming.stream && incoming.include_usage && incoming.untranslated.is_empty());
    assert_eq!(incoming.request.messages, request.messages);
    assert_eq!(CODEC().encode_stream("m", &incoming.request).unwrap(), body);
}

#[test]
fn what_cannot_be_translated_is_reported() {
    let incoming = decode(with("top_p", json!(0.5))).unwrap();
    assert_eq!(incoming.untranslated["top_p"], 0.5);
    assert!(incoming.request.extra.is_empty());

    let unsupported = [
        with("messages", json!([{ "role": "user", "content": "hi", "name": "a" }])),
        with("messages", json!([{ "role": "function", "content": "hi" }])),
        with(
            "messages",
            json!([{ "role": "user", "content": [{ "type": "input_audio" }] }]),
        ),
        with(
            "messages",
            json!([{ "role": "user", "content": "a" }, { "role": "system", "content": "b" }]),
        ),
        with(
            "tools",
            json!([{ "type": "function", "function": { "name": "f", "strict": true } }]),
        ),
    ];
    for body in unsupported {
        assert!(matches!(decode(body.clone()), Err(Error::Unsupported(_))), "{body}");
    }
    assert!(matches!(decode(json!({ "messages": [] })), Err(Error::Decode(_))));
}

fn reply(content: Value, stop_reason: &str) -> Response {
    Anthropic
        .decode(json!({
            "id": "msg_1", "model": "answered", "stop_reason": stop_reason, "content": content,
            "usage": { "input_tokens": 7, "output_tokens": 3, "cache_read_input_tokens": 2,
                "cache_creation_input_tokens": 4 }
        }))
        .unwrap()
}

#[test]
fn a_reply_from_another_provider_survives_a_round_trip() {
    let replies = [
        reply(json!([{ "type": "text", "text": "Hello" }]), "end_turn"),
        reply(
            json!([{ "type": "tool_use", "id": "t", "name": "weather", "input": { "city": "Pune" } }]),
            "tool_use",
        ),
        reply(json!([{ "type": "text", "text": "No." }]), "refusal"),
        reply(json!([]), "refusal"),
        reply(json!([{ "type": "text", "text": "Hel" }]), "max_tokens"),
    ];
    for sent in replies {
        let received = CODEC().decode(CODEC().encode_response(&sent).unwrap()).unwrap();

        assert_eq!(received.message.content, sent.message.content);
        assert_eq!(received.finish, sent.finish);
        assert_eq!(received.usage, sent.usage);
        assert_eq!(received.model, "answered");
    }
}

/// Encodes events as a server would and reads them as a client would.
fn relay(events: &[Event]) -> Vec<Event> {
    let incoming = decode(with("stream_options", json!({ "include_usage": true }))).unwrap();
    let mut encoder = CODEC().stream_encoder(&incoming);
    let mut decoder = CODEC().stream_decoder();
    let mut received = Vec::new();
    for event in events {
        for chunk in encoder.push(event).unwrap() {
            assert_eq!(chunk["object"], "chat.completion.chunk");
            received.extend(decoder.push(chunk).unwrap());
        }
    }
    received.extend(decoder.end().unwrap());
    received
}

#[test]
fn a_stream_survives_a_round_trip() {
    let done = reply(
        json!([
            { "type": "text", "text": "Checking." },
            { "type": "tool_use", "id": "a", "name": "weather", "input": { "city": "Pune" } },
            { "type": "tool_use", "id": "b", "name": "time", "input": {} },
        ]),
        "tool_use",
    );
    // Event indexes are the provider's, with gaps, and the second call never sends arguments.
    let events = [
        Event::Text("Checking.".into()),
        Event::ToolCallStart {
            index: 1,
            id: "a".into(),
            name: "weather".into(),
        },
        Event::ToolCallArguments {
            index: 1,
            delta: r#"{"city":"Pune"}"#.into(),
        },
        Event::ToolCallStart {
            index: 4,
            id: "b".into(),
            name: "time".into(),
        },
        Event::Done(Box::new(done.clone())),
    ];

    let received = relay(&events);

    let Some(Event::Done(response)) = received.last() else {
        panic!("no Done in {received:?}");
    };
    assert_eq!(response.message.content, done.message.content);
    assert_eq!(response.finish, FinishReason::ToolCalls);
    assert_eq!(response.usage, done.usage);
    assert_eq!(response.model, "answered");
}

#[test]
fn builders_set_the_fields_that_struct_literals_used_to() {
    let request = Request::new("m")
        .max_output_tokens(50)
        .temperature(0.5)
        .extra("user", "me");

    assert_eq!(request.max_output_tokens, Some(50));
    assert_eq!(request.temperature, Some(0.5));
    assert_eq!(request.extra["user"], "me");
}
