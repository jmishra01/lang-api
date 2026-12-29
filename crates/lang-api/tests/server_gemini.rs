//! Google's `generateContent` format, decoded and encoded for a server.

#![cfg(all(feature = "openai", feature = "gemini"))]

use lang_api::protocol::{GenerateContent, Incoming, OpenAiChat, Protocol, ServerProtocol};
use lang_api::{Effort, Error, Event, Message, Part, Response, Role, Source, Tool};
use serde_json::{Value, json};

fn decode(body: Value) -> Result<Incoming, Error> {
    GenerateContent.decode_request(body)
}

fn with(field: &str, value: Value) -> Value {
    let mut body = json!({ "model": "m", "contents": [{ "role": "user", "parts": [{ "text": "hi" }] }] });
    body[field] = value;
    body
}

#[test]
fn a_request_is_read() {
    let body = json!({
        "model": "m",
        "system_instruction": { "parts": [{ "text": "Be brief." }] },
        "contents": [
            { "role": "user", "parts": [{ "text": "Look" }, { "inline_data": { "mime_type": "image/png", "data": "cG5n" } }] },
            { "role": "model", "parts": [
                { "text": "hmm", "thought": true },
                { "functionCall": { "name": "weather", "args": { "city_name": "Pune" } }, "thoughtSignature": "c2ln" },
                { "functionCall": { "name": "weather", "args": {} } }
            ] },
            { "parts": [
                { "functionResponse": { "name": "weather", "response": { "output": "31C" } } },
                { "functionResponse": { "name": "weather", "response": { "error": "down" } } }
            ] }
        ],
        "tools": [{ "functionDeclarations": [{ "name": "weather", "parameters": {
            "type": "OBJECT",
            "properties": { "city_name": { "type": "STRING", "nullable": true } },
            "property_ordering": ["city_name"]
        } }] }],
        "toolConfig": { "functionCallingConfig": { "mode": "AUTO" } },
        "generationConfig": {
            "maxOutputTokens": 9,
            "thinkingConfig": { "thinkingLevel": "LOW" },
            "responseMimeType": "application/json",
            "responseSchema": { "type": "OBJECT", "properties": { "a": { "type": "INTEGER" } } }
        }
    });

    let incoming = decode(body).unwrap();
    let request = incoming.request;

    assert!(incoming.untranslated.is_empty());
    assert_eq!(request.system.as_deref(), Some("Be brief."));
    assert_eq!(
        (request.max_output_tokens, request.effort),
        (Some(9), Some(Effort::Low))
    );
    let call = |id: &str, arguments: &str| Part::ToolCall {
        id: id.into(),
        name: "weather".into(),
        arguments: arguments.into(),
    };
    let result = |id: &str, content: &str, is_error| Part::ToolResult {
        call_id: id.into(),
        content: content.into(),
        is_error,
    };
    assert_eq!(
        request.messages,
        [
            Message::new(
                Role::User,
                vec![
                    Part::Text("Look".into()),
                    Part::Image(Source::bytes("image/png", *b"png"))
                ]
            ),
            Message::new(
                Role::Assistant,
                vec![call("call_1", r#"{"city_name":"Pune"}"#), call("call_2", "{}")]
            ),
            Message::new(
                Role::User,
                vec![
                    result("call_1", r#"{"output":"31C"}"#, false),
                    result("call_2", r#"{"error":"down"}"#, true)
                ]
            ),
        ]
    );
    assert_eq!(
        request.tools,
        [Tool {
            name: "weather".into(),
            description: String::new(),
            parameters: json!({
                "type": "object",
                "properties": { "city_name": { "anyOf": [{ "type": "string" }, { "type": "null" }] } }
            }),
        }]
    );
    assert_eq!(
        request.schema,
        Some(json!({ "type": "object", "properties": { "a": { "type": "integer" } }, "additionalProperties": false }))
    );
}

#[test]
fn what_cannot_be_translated_is_reported() {
    let incoming = decode(with("generationConfig", json!({ "topP": 0.5 }))).unwrap();
    assert!(incoming.untranslated.contains_key("generationConfig.topP"));
    let incoming = decode(with("safetySettings", json!([{ "category": "c", "threshold": "t" }]))).unwrap();
    assert!(incoming.untranslated.contains_key("safetySettings"));

    for body in [
        with("tools", json!([{ "googleSearch": {} }])),
        with("generationConfig", json!({ "responseMimeType": "application/json" })),
        with(
            "generationConfig",
            json!({ "thinkingConfig": { "thinkingBudget": 100 } }),
        ),
    ] {
        assert!(matches!(decode(body.clone()), Err(Error::Unsupported(_))), "{body}");
    }
    assert!(matches!(decode(json!({ "model": "m" })), Err(Error::Decode(_))));
}

fn answered() -> Response {
    OpenAiChat::default()
        .decode(json!({
            "id": "c", "model": "answered",
            "choices": [{ "message": { "content": "Checking.", "tool_calls": [
                { "id": "a", "type": "function", "function": { "name": "weather", "arguments": "{\"city\":\"Pune\"}" } }
            ] }, "finish_reason": "tool_calls" }],
            "usage": { "prompt_tokens": 7, "completion_tokens": 3 }
        }))
        .unwrap()
}

#[test]
fn a_reply_is_written_whole_and_in_pieces() {
    let response = answered();
    let call = json!({ "functionCall": { "id": "a", "name": "weather", "args": { "city": "Pune" } } });

    let whole = GenerateContent.encode_response(&response).unwrap();

    assert_eq!(
        whole["candidates"][0]["content"]["parts"],
        json!([{ "text": "Checking." }, call])
    );
    assert_eq!(whole["candidates"][0]["finishReason"], "STOP");
    assert_eq!(whole["usageMetadata"]["totalTokenCount"], 10);

    let mut encoder = GenerateContent.stream_encoder(&decode(with("tools", json!([]))).unwrap());
    let events = [
        Event::Text("Checking.".into()),
        Event::ToolCallStart {
            index: 0,
            id: "a".into(),
            name: "weather".into(),
        },
        Event::Done(Box::new(response)),
    ];
    let pieces: Vec<Value> = events.iter().flat_map(|event| encoder.push(event).unwrap()).collect();

    assert_eq!(pieces.len(), 2);
    assert_eq!(
        pieces[0]["candidates"][0]["content"]["parts"],
        json!([{ "text": "Checking." }])
    );
    assert!(pieces[0]["candidates"][0]["finishReason"].is_null());
    assert_eq!(pieces[1]["candidates"][0]["content"]["parts"], json!([call]));
    assert_eq!(pieces[1]["responseId"], pieces[0]["responseId"]);
}
