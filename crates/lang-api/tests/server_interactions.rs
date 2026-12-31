//! The Interactions codec run in reverse: what it encodes, it decodes back.

#![cfg(all(feature = "gemini", feature = "anthropic"))]

use lang_api::protocol::{Anthropic, Gemini, Incoming, Protocol, ServerProtocol};
use lang_api::{Cache, Effort, Error, Event, FinishReason, Message, Part, Request, Response, Role, Source, Tool};
use serde_json::{Value, json};

fn decode(body: Value) -> Result<Incoming, Error> {
    Gemini.decode_request(body)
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
        arguments: r#"{"city":"Pune"}"#.into(),
    }
}

fn result(id: &str, is_error: bool) -> Part {
    Part::ToolResult {
        call_id: id.into(),
        content: "31C".into(),
        is_error,
    }
}

/// A reply as another provider gave it.
fn reply(content: &Value, stop: &str) -> Response {
    let body = json!({
        "id": "msg_1", "model": "claude", "content": content, "stop_reason": stop,
        "usage": { "input_tokens": 5, "output_tokens": 3 },
    });
    Anthropic.decode(body).unwrap()
}

/// All the events of a stream, and the reply that Gemini's own decoder makes of them.
fn stream(events: &[Event]) -> (Vec<Value>, Vec<Event>) {
    let mut encoder = Gemini.stream_encoder(&Incoming::new(Request::new("m")));
    let sent: Vec<Value> = events.iter().flat_map(|event| encoder.push(event).unwrap()).collect();
    let mut decoder = Gemini.stream_decoder();
    let read = sent
        .iter()
        .flat_map(|data| decoder.push(data.clone()).unwrap())
        .collect();
    (sent, read)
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
                    name: None,
                },
            ],
        ))
        // The steps of one turn come back as one message, and so do results.
        .message(Message::new(
            Role::Assistant,
            vec![Part::Text("Let me check.".into()), call("1"), call("2")],
        ))
        .message(Message::new(Role::User, vec![result("1", false), result("2", true)]))
        .tool(Tool::new("weather", "Current weather", json!({ "type": "object" })))
        .effort(Effort::Low)
        .schema(json!({ "type": "object" }))
        .cache(Cache::Off)
        .max_output_tokens(50)
        .temperature(0.5);
    let body = Gemini.encode_stream("m", &request).unwrap();

    let incoming = decode(body.clone()).unwrap();

    assert!(incoming.stream && incoming.untranslated.is_empty());
    assert_eq!(incoming.verbatim["store"], false);
    assert_eq!(incoming.request.messages, request.messages);
    assert_eq!(Gemini.encode_stream("m", &incoming.request).unwrap(), body);
}

#[test]
fn every_form_of_input_is_read() {
    let text = json!({ "type": "text", "text": "hi" });
    let image = json!({ "type": "image", "uri": "https://example.com/a.png" });
    let user = |content: Vec<Part>| vec![Message::new(Role::User, content)];
    let (hi, picture) = (
        Part::Text("hi".into()),
        Part::Image(Source::url("https://example.com/a.png")),
    );
    for (input, messages) in [
        (json!("hi"), user(vec![hi.clone()])),
        (text.clone(), user(vec![hi.clone()])),
        (json!([text, image]), user(vec![hi.clone(), picture])),
        (
            json!([{ "type": "user_input", "content": "hi" }]),
            user(vec![hi.clone()]),
        ),
        (
            json!([{ "type": "user_input", "content": [text] }]),
            user(vec![hi.clone()]),
        ),
    ] {
        assert_eq!(
            decode(with("input", input.clone())).unwrap().request.messages,
            messages,
            "{input}"
        );
    }
    for result in [
        json!({ "degrees": 31 }),
        json!([{ "type": "text", "text": "{\"degrees\":31}" }]),
    ] {
        let input = json!([{ "type": "function_result", "call_id": "1", "name": "weather", "result": result }]);
        let request = decode(with("input", input)).unwrap().request;
        let Part::ToolResult { content, .. } = &request.messages[0].content[0] else {
            panic!("no result");
        };
        assert_eq!(content, "{\"degrees\":31}");
    }
}

#[test]
fn what_only_google_can_use_goes_back_to_it_unchanged() {
    let turn = json!([
        { "type": "thought", "signature": "x", "summary": [] },
        { "type": "function_call", "id": "1", "name": "weather", "arguments": { "city": "Pune" } },
    ]);
    let input = json!([
        { "type": "system_input", "content": [{ "type": "text", "text": "Be kind." }] },
        { "type": "user_input", "content": [{ "type": "text", "text": "Weather?" }] },
        turn[0], turn[1],
        { "type": "function_result", "call_id": "1", "result": "31C" },
    ]);
    let mut body = with("input", input);
    body["system_instruction"] = json!("Be brief.");

    let request = decode(body).unwrap().request;

    assert_eq!(request.system.as_deref(), Some("Be brief.\n\nBe kind."));
    assert_eq!(request.messages[1].content, [call("1")]);
    let sent = Gemini.encode("m", &request).unwrap();
    assert_eq!((&sent["input"][1], &sent["input"][2]), (&turn[0], &turn[1]));
    // Another provider gets the call without the thought.
    let sent = Anthropic.encode("m", &request).unwrap();
    assert_eq!(sent["messages"][1]["content"].as_array().unwrap().len(), 1);
}

#[test]
fn what_cannot_be_translated_is_reported() {
    for (field, value) in [
        ("generation_config", json!({ "seed": 1, "max_output_tokens": 5 })),
        ("generation_config", json!({ "tool_choice": "any" })),
        (
            "response_format",
            json!({ "type": "text", "mime_type": "application/json" }),
        ),
        ("store", json!(true)),
        ("background", json!(true)),
        ("previous_interaction_id", json!("int_1")),
        ("service_tier", json!("priority")),
        ("safety_settings", json!([])),
    ] {
        assert_eq!(decode(with(field, value.clone())).unwrap().untranslated[field], value);
    }
    for (field, value) in [
        ("generation_config", json!({ "tool_choice": "auto" })),
        ("response_format", json!([])),
        ("response_format", json!({ "type": "text", "mime_type": "text/plain" })),
        ("background", json!(false)),
        ("service_tier", json!("standard")),
        ("stream", Value::Null),
    ] {
        let incoming = decode(with(field, value)).unwrap();
        assert!(
            incoming.untranslated.is_empty() && incoming.verbatim.is_empty(),
            "{field}"
        );
    }
}

#[test]
fn what_has_no_place_at_all_is_refused() {
    let user = |block: Value| json!([{ "type": "user_input", "content": [block] }]);
    for (field, value) in [
        ("tools", json!([{ "type": "google_search" }])),
        (
            "tools",
            json!([{ "type": "function", "name": "f", "defer_loading": true }]),
        ),
        ("response_format", json!({ "type": "image" })),
        ("generation_config", json!({ "added_later": 1 })),
        ("input", user(json!({ "type": "audio", "uri": "u" }))),
        (
            "input",
            user(json!({ "type": "image", "uri": "u", "resolution": "high" })),
        ),
        ("input", json!([{ "type": "google_search_call", "id": "1" }])),
        ("input", json!(["hi", { "type": "system_input", "content": "late" }])),
    ] {
        let error = decode(with(field, value.clone())).unwrap_err();
        assert!(matches!(error, Error::Unsupported(_)), "{value}: {error}");
    }
    for (field, value) in [
        ("model", json!("")),
        ("input", Value::Null),
        ("input", json!([{ "role": "user", "content": "hi" }])),
        ("input", user(json!({ "type": "image", "data": "aGk=" }))),
        ("generation_config", json!({ "thinking_level": "most" })),
    ] {
        let error = decode(with(field, value.clone())).unwrap_err();
        assert!(matches!(error, Error::Decode(_)), "{value}: {error}");
    }
}

#[test]
fn a_reply_reads_the_same_in_this_format() {
    let content = json!([
        { "type": "text", "text": "Let me check." },
        { "type": "tool_use", "id": "1", "name": "weather", "input": { "city": "Pune" } },
    ]);
    for (stop, status) in [
        ("tool_use", "requires_action"),
        ("end_turn", "completed"),
        ("max_tokens", "incomplete"),
        ("refusal", "incomplete"),
    ] {
        let content = if stop == "tool_use" {
            &content
        } else {
            &json!([content[0]])
        };
        let reply = reply(content, stop);

        let body = Gemini.encode_response(&reply).unwrap();
        let read = Gemini.decode(body.clone()).unwrap();

        assert_eq!(body["status"], status);
        assert_eq!(read.message.content, reply.message.content);
        assert_eq!((read.finish, read.usage), (reply.finish, reply.usage), "{stop}");
        assert_eq!((read.id, read.model), (reply.id, reply.model));
    }
}

#[test]
fn a_reply_in_this_format_keeps_its_thoughts() {
    let steps = json!([
        { "type": "thought", "signature": "x" },
        { "type": "model_output", "content": [{ "type": "text", "text": "Hello" }] },
    ]);
    let body = json!({
        "id": "int_1", "model": "m", "status": "completed", "steps": steps,
        "usage": { "total_input_tokens": 4, "total_output_tokens": 2, "total_thought_tokens": 7 },
    });
    let reply = Gemini.decode(body.clone()).unwrap();

    let sent = Gemini.encode_response(&reply).unwrap();
    let (events, _) = stream(&[Event::Text("Hello".into()), Event::Done(Box::new(reply))]);

    let last = &events.last().unwrap()["interaction"];
    for sent in [&sent, last] {
        assert_eq!(sent["steps"], steps);
        assert_eq!(sent["usage"]["total_output_tokens"], 2);
        assert_eq!(sent["usage"]["total_thought_tokens"], 7);
        assert_eq!(sent["usage"]["total_tokens"], 13);
    }
}

#[test]
fn a_streamed_reply_reads_the_same_in_this_format() {
    let content = json!([
        { "type": "text", "text": "Let me check." },
        { "type": "tool_use", "id": "1", "name": "weather", "input": { "city": "Pune" } },
        { "type": "tool_use", "id": "2", "name": "weather", "input": { "city": "Pune" } },
    ]);
    let reply = reply(&content, "tool_use");
    let start = |index, id: &str| Event::ToolCallStart {
        index,
        id: id.into(),
        name: "weather".into(),
    };
    let more = |index, delta: &str| Event::ToolCallArguments {
        index,
        delta: delta.into(),
    };
    let sent = [
        Event::Text("Let me ".into()),
        Event::Text("check.".into()),
        // Two calls whose arguments take turns; the second's come only with the whole reply.
        start(3, "1"),
        more(3, "{\"city\""),
        start(4, "2"),
        more(3, ":\"Pune\"}"),
        Event::Done(Box::new(reply.clone())),
    ];

    let (events, read) = stream(&sent);

    let kinds: Vec<&str> = events
        .iter()
        .map(|event| event["event_type"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds[..4],
        ["interaction.created", "step.start", "step.delta", "step.delta"]
    );
    assert_eq!(kinds.iter().filter(|kind| **kind == "step.start").count(), 3);
    assert_eq!(kinds.iter().filter(|kind| **kind == "step.stop").count(), 3);
    let Some(Event::Done(done)) = read.last() else {
        panic!("not done");
    };
    assert_eq!(done.message.content, reply.message.content);
    assert_eq!((&done.finish, done.usage), (&FinishReason::ToolCalls, reply.usage));
    assert_eq!(done.model, "claude");
}

#[test]
fn a_call_that_was_cut_off_is_sent_as_far_as_it_got() {
    let mut reply = reply(&json!([]), "max_tokens");
    reply.message.content = vec![Part::ToolCall {
        id: "1".into(),
        name: "weather".into(),
        arguments: "{\"ci".into(),
    }];

    let body = Gemini.encode_response(&reply).unwrap();

    assert_eq!(body["status"], "incomplete");
    assert_eq!(body["steps"][0]["arguments"], "{\"ci");
}
