//! Saving messages and reading them back.
#![cfg(feature = "serde")]

use lang_api::{Message, Part, Replay, Role, Source};
use serde_json::json;

#[test]
fn a_conversation_comes_back_as_it_was() {
    let mut reply = Message::new(
        Role::Assistant,
        vec![Part::ToolCall {
            id: "1".into(),
            name: "add".into(),
            arguments: "{}".into(),
        }],
    );
    reply.replay = Some(Replay {
        protocol: "anthropic-messages".into(),
        items: vec![json!({ "type": "thinking", "signature": "sig" })],
    });
    let picture = Part::Image(Source::bytes("image/png", [0, 1, 255]));
    let messages = vec![
        Message::new(Role::User, vec![picture, Part::Text("add".into())]),
        reply,
        Message::tool_result("1", "2"),
    ];

    let saved = serde_json::to_value(&messages).unwrap();

    assert_eq!(saved[0]["content"][0]["image"]["bytes"]["data"], "AAH/");
    assert_eq!(serde_json::from_value::<Vec<Message>>(saved).unwrap(), messages);
}
