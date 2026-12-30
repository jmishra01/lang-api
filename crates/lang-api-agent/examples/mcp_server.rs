//! Serves one tool over MCP, on standard input and output:
//! `cargo run -p lang-api-agent --features mcp --example mcp_server`

use lang_api::{Client, Tool};
use lang_api_agent::Agent;
use serde_json::json;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let add = Tool {
        name: "add".into(),
        description: "Adds two whole numbers".into(),
        parameters: json!({
            "type": "object",
            "properties": { "a": { "type": "integer" }, "b": { "type": "integer" } },
            "required": ["a", "b"],
        }),
    };
    // No model is asked, so the client needs no provider.
    let agent = Agent::new(Client::new()).tool(add, async |arguments| {
        let number = |name: &str| arguments[name].as_i64().ok_or("two whole numbers are needed");
        let sum = number("a")?.checked_add(number("b")?).ok_or("the sum is too large")?;
        Ok(sum.to_string())
    });
    agent.serve_mcp().await?;
    Ok(())
}
