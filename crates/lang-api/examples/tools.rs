//! Lets a model call a function of this program. `lang-api-agent` does this for you, with limits.
//!
//! ```console
//! cargo run -p lang-api --example tools -- openai:gpt-4o-mini
//! ```

use lang_api::{Client, Message, Part, Request, Role, Tool};
use serde_json::{Value, json};

/// What the model is told when it calls the tool.
fn weather(arguments: &str) -> Result<String, String> {
    let arguments: Value = serde_json::from_str(arguments).map_err(|error| error.to_string())?;
    let city = arguments["city"].as_str().ok_or("city is missing")?;
    Ok(format!("31 degrees Celsius and sunny in {city}"))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let model = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "openai:gpt-4o-mini".to_owned());
    let client = Client::from_env();
    let tool = Tool::new(
        "weather",
        "Current weather in a city",
        json!({
            "type": "object",
            "properties": { "city": { "type": "string" } },
            "required": ["city"]
        }),
    );
    let mut request = Request::new(model)
        .tool(tool)
        .user("What should I wear today in Pune, and what in Oslo?");

    // A model may go on calling tools, so there is an end to it.
    for _ in 0..5 {
        let response = client.send(&request).await?;
        let mut results = Vec::new();
        for part in &response.message.content {
            if let Part::ToolCall { id, name, arguments } = part {
                println!("{name}({arguments})");
                let result = weather(arguments);
                results.push(Part::ToolResult {
                    call_id: id.clone(),
                    is_error: result.is_err(),
                    content: result.unwrap_or_else(|error| format!("failed: {error}")),
                });
            }
        }
        if results.is_empty() {
            println!("{}", response.text());
            return Ok(());
        }
        // Every call needs its result, all in one message.
        request = request
            .message(response.message)
            .message(Message::new(Role::User, results));
    }
    Err("the model kept calling tools".into())
}
