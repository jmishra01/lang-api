//! The Responses codec run in reverse: what it encodes, it decodes back.

#![cfg(all(feature = "openai", feature = "anthropic"))]

use lang_api::protocol::{Anthropic, Incoming, OpenAi, Protocol, ServerProtocol};
use lang_api::{Effort, Error, Event, FinishReason, Message, Part, Request, Response, Role, Source, Tool};
use serde_json::{Value, json};

fn decode(body: Value) -> Result<Incoming, Error> {
    OpenAi.decode_request(body)
}

fn with(field: &str, value: Value) -> Value {
    let mut body = json!({ "model": "m", "input": "hi" });
    body[field] = value;
    body
}

fn call(id: &str) -> Part {
    Part::ToolCall {
        id: id.into(),
        name: "weather".into(),
        arguments: "{}".into(),
    }
}

fn result(id: &str) -> Part {
    Part::ToolResult {
        call_id: id.into(),
        content: "31C".into(),
        is_error: false,
    }
}

#[test]
fn a_request_survives_a_round_trip() {
    let request = Request::new("m")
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
                Part::File {
                    source: Source::url("https://example.com/b.pdf"),
                    name: None,
                },
            ],
        ))
        // The items of one turn come back as one message, and so do results.
        .message(Message::new(
            Role::Assistant,
            vec![Part::Text("Let me check.".into()), call("1"), call("2")],
        ))
        .message(Message::new(Role::User, vec![result("1"), result("2")]))
        .tool(Tool::new("weather", "Current weather", json!({ "type": "object" })))
        .effort(Effort::Low)
        .schema(json!({ "type": "object" }))
        .max_output_tokens(50)
        .temperature(0.5);
    let body = OpenAi.encode_stream("m", &request).unwrap();

    let incoming = decode(body.clone()).unwrap();

    assert!(incoming.stream && incoming.untranslated.is_empty() && incoming.verbatim.is_empty());
    assert_eq!(incoming.request.messages, request.messages);
    assert_eq!(OpenAi.encode_stream("m", &incoming.request).unwrap(), body);
}

#[test]
fn what_only_openai_can_use_goes_back_to_it_unchanged() {
    let turn = json!([
        { "type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "x" },
        { "type": "function_call", "id": "fc_1", "call_id": "1", "name": "weather", "arguments": "{}", "status": "completed" },
    ]);
    let input = json!([
        { "role": "developer", "content": "Be kind." },
        { "role": "user", "content": "Weather?" },
        turn[0], turn[1],
        { "type": "function_call_output", "call_id": "1", "output": [{ "type": "input_text", "text": "31C" }] },
    ]);
    let mut body = with("input", input);
    body["instructions"] = json!("Be brief.");

    let request = decode(body).unwrap().request;

    assert_eq!(request.system.as_deref(), Some("Be brief.\n\nBe kind."));
    assert_eq!(request.messages[1].content, [call("1")]);
    let sent = OpenAi.encode("m", &request).unwrap();
    assert_eq!((&sent["input"][1], &sent["input"][2]), (&turn[0], &turn[1]));
    // Another provider gets the call without the reasoning.
    let sent = Anthropic.encode("m", &request).unwrap();
    assert_eq!(sent["messages"][1]["content"].as_array().unwrap().len(), 1);
}

#[test]
fn what_cannot_be_translated_is_reported() {
    let strict = json!([{ "type": "function", "name": "f", "strict": true }]);
    for (field, value) in [
        ("top_p", json!(0.5)),
        ("store", json!(true)),
        ("previous_response_id", json!("resp_1")),
        ("text", json!({ "verbosity": "low" })),
        ("reasoning", json!({ "effort": "low", "summary": "auto" })),
        ("tools", strict),
        ("include", json!(["file_search_call.results"])),
    ] {
        assert_eq!(decode(with(field, value.clone())).unwrap().untranslated[field], value);
    }
    for (field, value) in [
        ("store", json!(false)),
        ("include", json!(["reasoning.encrypted_content"])),
    ] {
        let incoming = decode(with(field, value.clone())).unwrap();
        assert!(incoming.untranslated.is_empty());
        assert_eq!(incoming.verbatim[field], value);
    }

    let unsupported = [
        with("tools", json!([{ "type": "web_search" }])),
        with("input", json!([{ "type": "item_reference", "id": "msg_1" }])),
        with(
            "input",
            json!([{ "role": "user", "content": [{ "type": "input_file", "file_id": "f" }] }]),
        ),
        with(
            "input",
            json!([{ "role": "user", "content": "a" }, { "role": "system", "content": "b" }]),
        ),
        with("reasoning", json!({ "mode": "new" })),
    ];
    for body in unsupported {
        assert!(matches!(decode(body.clone()), Err(Error::Unsupported(_))), "{body}");
    }
    assert!(matches!(decode(json!({ "model": "m" })), Err(Error::Decode(_))));
}

fn reply(content: Value, stop_reason: &str) -> Response {
    Anthropic
        .decode(json!({
            "id": "msg_1", "model": "answered", "stop_reason": stop_reason, "content": content,
            "usage": { "input_tokens": 7, "output_tokens": 3, "cache_read_input_tokens": 2,
                "cache_creation_input_tokens": 4, "cache_creation": { "ephemeral_1h_input_tokens": 1 } }
        }))
        .unwrap()
}

#[test]
fn a_reply_from_another_provider_survives_a_round_trip() {
    let replies = [
        reply(json!([{ "type": "text", "text": "Hello" }]), "end_turn"),
        reply(
            json!([
                { "type": "text", "text": "Checking." },
                { "type": "tool_use", "id": "t", "name": "weather", "input": { "city": "Pune" } }
            ]),
            "tool_use",
        ),
        reply(json!([{ "type": "text", "text": "No." }]), "refusal"),
        reply(json!([]), "refusal"),
        reply(json!([{ "type": "text", "text": "Hel" }]), "max_tokens"),
    ];
    for sent in replies {
        let received = OpenAi.decode(OpenAi.encode_response(&sent).unwrap()).unwrap();

        assert_eq!(received.message.content, sent.message.content);
        assert_eq!(received.finish, sent.finish);
        assert_eq!(received.usage, sent.usage);
        assert_eq!(received.model, "answered");
    }
}

/// Encodes events as a server would. Every event is numbered.
fn encode(events: &[Event]) -> Vec<Value> {
    let mut encoder = OpenAi.stream_encoder(&decode(with("stream", json!(true))).unwrap());
    let sent: Vec<Value> = events.iter().flat_map(|event| encoder.push(event).unwrap()).collect();
    for (at, event) in sent.iter().enumerate() {
        assert_eq!(event["sequence_number"], at);
    }
    sent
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
    let start = |index, id: &str, name: &str| Event::ToolCallStart {
        index,
        id: id.into(),
        name: name.into(),
    };
    let arguments = |delta: &str| Event::ToolCallArguments {
        index: 1,
        delta: delta.into(),
    };
    // Event indexes are the provider's, with gaps, the calls take turns, and the second never
    // sends arguments.
    let events = [
        Event::Text("Check".into()),
        Event::Text("ing.".into()),
        start(1, "a", "weather"),
        arguments(r#"{"city":"#),
        start(4, "b", "time"),
        arguments(r#""Pune"}"#),
        Event::Done(Box::new(done.clone())),
    ];

    let sent = encode(&events);

    let mut decoder = OpenAi.stream_decoder();
    let received: Vec<Event> = sent
        .iter()
        .flat_map(|event| decoder.push(event.clone()).unwrap())
        .collect();
    let Some(Event::Done(response)) = received.last() else {
        panic!("no Done in {received:?}");
    };
    assert_eq!(response.message.content, done.message.content);
    assert_eq!(response.finish, FinishReason::ToolCalls);
    assert_eq!(response.usage, done.usage);
    assert_eq!(response.model, "answered");
    // The items that end one by one are those of the whole reply.
    let ended: Vec<&Value> = sent
        .iter()
        .filter(|event| event["type"] == "response.output_item.done")
        .map(|event| &event["item"])
        .collect();
    let whole = sent.last().unwrap()["response"]["output"].as_array().unwrap();
    assert_eq!(ended, whole.iter().collect::<Vec<_>>());
}

#[test]
fn a_streamed_refusal_or_cut_is_an_incomplete_reply() {
    for (reason, detail) in [("refusal", "content_filter"), ("max_tokens", "max_output_tokens")] {
        let done = reply(json!([{ "type": "text", "text": "No" }]), reason);
        let sent = encode(&[Event::Text("No".into()), Event::Done(Box::new(done))]);
        let last = sent.last().unwrap();

        assert_eq!(last["type"], "response.incomplete");
        assert_eq!(last["response"]["incomplete_details"]["reason"], detail);
    }
}

/// The names and fields of our events are those of a real stream, read and written again.
#[test]
fn a_stream_looks_like_a_recorded_one() {
    // Fields OpenAI adds that its clients do not need: padding, and the settings of the request.
    let extra = |field: &str| field == "obfuscation";
    for recording in [
        include_str!("recordings/openai/text.sse"),
        include_str!("recordings/openai/tool.sse"),
    ] {
        let recorded: Vec<Value> = recording
            .lines()
            .filter_map(|line| line.strip_prefix("data: "))
            .map(|data| serde_json::from_str(data).unwrap())
            .collect();
        let mut decoder = OpenAi.stream_decoder();
        let events: Vec<Event> = recorded
            .iter()
            .flat_map(|event| decoder.push(event.clone()).unwrap())
            .collect();

        let sent = encode(&events);

        assert_eq!(sent.len(), recorded.len());
        for (ours, theirs) in sent.iter().zip(&recorded) {
            assert_eq!(ours["type"], theirs["type"]);
            for (field, value) in theirs.as_object().unwrap() {
                assert!(extra(field) || ours.get(field).is_some(), "{field} of {}", ours["type"]);
                if let (Some(theirs), Some(ours)) = (value.as_object(), ours[field].as_object())
                    && field != "response"
                {
                    let names = |fields: &serde_json::Map<String, Value>| {
                        let mut names: Vec<String> = fields.keys().cloned().collect();
                        names.sort();
                        names
                    };
                    assert_eq!(names(ours), names(theirs));
                }
            }
        }
    }
}
