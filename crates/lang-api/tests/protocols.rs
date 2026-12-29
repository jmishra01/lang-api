use lang_api::protocol::{Anthropic, OpenAi, Protocol};
use lang_api::{Error, Event, FinishReason, Message, Part, Request, Response, Tool, Usage};
use serde_json::{Value, json};

fn weather_request() -> Request {
    Request::new("unused:model")
        .system("Be brief.")
        .user("Weather in Pune?")
        .tool(Tool {
            name: "weather".into(),
            description: "Current weather".into(),
            parameters: json!({ "type": "object", "properties": { "city": { "type": "string" } } }),
        })
}

fn openai_reply() -> Value {
    json!({
        "id": "resp_1", "model": "m", "status": "completed",
        "output": [
            { "type": "reasoning", "id": "rs_1", "summary": [] },
            { "type": "function_call", "call_id": "call_1", "name": "weather", "arguments": "{\"city\":\"Pune\"}" }
        ],
        "usage": { "input_tokens": 30, "output_tokens": 5, "input_tokens_details": { "cached_tokens": 10 } }
    })
}

fn anthropic_reply() -> Value {
    json!({
        "id": "msg_1", "model": "m", "stop_reason": "tool_use",
        "content": [
            { "type": "thinking", "thinking": "", "signature": "sig" },
            { "type": "tool_use", "id": "toolu_1", "name": "weather", "input": { "city": "Pune" } }
        ],
        "usage": { "input_tokens": 15, "output_tokens": 5, "cache_read_input_tokens": 10, "cache_creation_input_tokens": 5 }
    })
}

#[test]
fn both_protocols_decode_to_the_same_meaning() {
    for response in [
        OpenAi.decode(openai_reply()).unwrap(),
        Anthropic.decode(anthropic_reply()).unwrap(),
    ] {
        assert_eq!(response.finish, FinishReason::ToolCalls);
        assert_eq!(
            response.usage,
            Usage {
                input_tokens: 30,
                output_tokens: 5,
                cached_input_tokens: 10
            }
        );
        assert!(matches!(
            &response.message.content[..],
            [Part::ToolCall { name, arguments, .. }] if name == "weather" && arguments == r#"{"city":"Pune"}"#
        ));
    }
}

#[test]
fn same_protocol_replays_provider_items_unchanged() {
    let turn = Anthropic.decode(anthropic_reply()).unwrap().message;
    let request = weather_request()
        .message(turn)
        .message(Message::tool_result("toolu_1", "31C"));

    let body = Anthropic.encode("m", &request).unwrap();

    assert_eq!(body["messages"][1]["content"], anthropic_reply()["content"]);
    assert_eq!(body["messages"][2]["content"][0]["tool_use_id"], "toolu_1");
}

#[test]
fn a_conversation_can_move_between_providers() {
    let turn = Anthropic.decode(anthropic_reply()).unwrap().message;
    let request = weather_request()
        .message(turn)
        .message(Message::tool_result("toolu_1", "31C"));

    let body = OpenAi.encode("m", &request).unwrap();

    assert_eq!(body["instructions"], "Be brief.");
    assert_eq!(body["input"][1]["type"], "function_call");
    assert_eq!(body["input"][2]["type"], "function_call_output");
    assert!(!body.to_string().contains("thinking"));
}

#[test]
fn extra_fields_pass_through() {
    let mut request = weather_request();
    request.extra.insert("reasoning".into(), json!({ "effort": "low" }));

    let body = OpenAi.encode("m", &request).unwrap();

    assert_eq!(body["reasoning"]["effort"], "low");
}

#[test]
fn unsupported_settings_are_errors() {
    let mut request = weather_request();
    request.temperature = Some(0.2);

    assert!(matches!(Anthropic.encode("m", &request), Err(Error::Unsupported(_))));
    assert!(OpenAi.encode("m", &request).is_ok());
}

/// Runs a streamed reply through a protocol's decoder.
fn decode_stream(protocol: &dyn Protocol, data: Vec<Value>) -> Result<Vec<Event>, Error> {
    let mut decoder = protocol.stream_decoder();
    let mut events = Vec::new();
    for item in data {
        events.extend(decoder.push(item)?);
    }
    Ok(events)
}

fn done(events: &[Event]) -> &Response {
    match events.last() {
        Some(Event::Done(response)) => response,
        other => panic!("expected Done, got {other:?}"),
    }
}

/// The Anthropic reply above as events, with a text block added.
fn anthropic_events(arguments: [&str; 2], stop_reason: &str) -> Vec<Value> {
    let delta = |index: u32, delta: Value| json!({ "type": "content_block_delta", "index": index, "delta": delta });
    let start =
        |index: u32, block: Value| json!({ "type": "content_block_start", "index": index, "content_block": block });
    let stop = |index: u32| json!({ "type": "content_block_stop", "index": index });
    vec![
        json!({ "type": "message_start", "message": { "id": "msg_1", "model": "m", "content": [], "stop_reason": null,
            "usage": { "input_tokens": 15, "output_tokens": 1, "cache_read_input_tokens": 10, "cache_creation_input_tokens": 5 } } }),
        start(0, json!({ "type": "thinking", "thinking": "", "signature": "" })),
        delta(0, json!({ "type": "thinking_delta", "thinking": "hm" })),
        delta(0, json!({ "type": "signature_delta", "signature": "sig" })),
        stop(0),
        json!({ "type": "ping" }),
        start(1, json!({ "type": "text", "text": "" })),
        delta(1, json!({ "type": "text_delta", "text": "Check" })),
        delta(1, json!({ "type": "text_delta", "text": "ing." })),
        stop(1),
        start(
            2,
            json!({ "type": "tool_use", "id": "toolu_1", "name": "weather", "input": {} }),
        ),
        delta(2, json!({ "type": "input_json_delta", "partial_json": arguments[0] })),
        delta(2, json!({ "type": "input_json_delta", "partial_json": arguments[1] })),
        stop(2),
        json!({ "type": "message_delta", "delta": { "stop_reason": stop_reason }, "usage": { "output_tokens": 5 } }),
        json!({ "type": "message_stop" }),
    ]
}

#[test]
fn anthropic_stream_matches_the_whole_reply() {
    let events = decode_stream(&Anthropic, anthropic_events(["{\"city\":", "\"Pune\"}"], "tool_use")).unwrap();

    let whole = Anthropic
        .decode(json!({
            "id": "msg_1", "model": "m", "stop_reason": "tool_use",
            "content": [
                { "type": "thinking", "thinking": "hm", "signature": "sig" },
                { "type": "text", "text": "Checking." },
                { "type": "tool_use", "id": "toolu_1", "name": "weather", "input": { "city": "Pune" } }
            ],
            "usage": { "input_tokens": 15, "output_tokens": 5, "cache_read_input_tokens": 10, "cache_creation_input_tokens": 5 }
        }))
        .unwrap();
    let response = done(&events);
    assert_eq!(response.message, whole.message);
    assert_eq!(response.finish, whole.finish);
    assert_eq!(response.usage, whole.usage);
    assert_eq!(events[0], Event::Text("Check".into()));
    assert!(matches!(&events[2], Event::ToolCallStart { index: 2, name, .. } if name == "weather"));
}

#[test]
fn cut_off_tool_arguments_are_kept_and_not_replayed() {
    let events = decode_stream(&Anthropic, anthropic_events(["{\"city\":", "\"Pu"], "max_tokens")).unwrap();

    let response = done(&events);
    assert_eq!(response.finish, FinishReason::Length);
    assert!(response.message.replay.is_none());
    assert!(matches!(
        response.message.content.last(),
        Some(Part::ToolCall { arguments, .. }) if arguments == "{\"city\":\"Pu"
    ));
}

#[test]
fn openai_stream_ends_with_the_whole_reply() {
    let events = decode_stream(
        &OpenAi,
        vec![
            json!({ "type": "response.created" }),
            json!({ "type": "response.output_item.added", "output_index": 1,
                "item": { "type": "function_call", "call_id": "call_1", "name": "weather", "arguments": "" } }),
            json!({ "type": "response.function_call_arguments.delta", "output_index": 1, "delta": "{\"city\":\"Pune\"}" }),
            json!({ "type": "response.completed", "response": openai_reply() }),
        ],
    )
    .unwrap();

    assert_eq!(events.len(), 3);
    assert_eq!(done(&events), &OpenAi.decode(openai_reply()).unwrap());
}

#[test]
fn errors_inside_a_stream_are_reported() {
    let anthropic = json!({ "type": "error", "error": { "type": "overloaded_error", "message": "Overloaded" } });
    let openai = json!({ "type": "error", "message": "Overloaded" });

    for result in [
        decode_stream(&Anthropic, vec![anthropic]),
        decode_stream(&OpenAi, vec![openai]),
    ] {
        assert!(matches!(result, Err(Error::Api { ref body, .. }) if body.contains("Overloaded")));
    }
}
