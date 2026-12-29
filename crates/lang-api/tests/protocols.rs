use lang_api::protocol::{Anthropic, OpenAi, Protocol};
use lang_api::{Error, FinishReason, Message, Part, Request, Tool, Usage};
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
