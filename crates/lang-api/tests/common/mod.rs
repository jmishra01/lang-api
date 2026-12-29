//! The requests that the live tests send and the recordings answer.

use lang_api::{Request, Tool};
use serde_json::json;

pub fn text(model: &str) -> Request {
    let mut request = Request::new(model).user("Reply with the single word: pong");
    request.max_output_tokens = Some(1000);
    request
}

pub fn tool(model: &str) -> Request {
    let mut request = Request::new(model)
        .user("What is the weather in Pune? Use the tool.")
        .tool(Tool {
            name: "weather".into(),
            description: "Current weather in a city".into(),
            parameters: json!({
                "type": "object",
                "properties": { "city": { "type": "string" } },
                "required": ["city"]
            }),
        });
    request.max_output_tokens = Some(1000);
    request
}
