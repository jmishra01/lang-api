export const libraryToml = `[dependencies]
lang-api = "0.2"
tokio = { version = "1", features = ["full"] }`;

export const libraryRust = `use lang_api::{Client, Request};

#[tokio::main]
async fn main() -> Result<(), lang_api::Error> {
    // Uses whichever of OPENAI_API_KEY, ANTHROPIC_API_KEY and GEMINI_API_KEY is set.
    let client = Client::from_env();
    let response = client
        .send(&Request::new("anthropic:claude-opus-5-6").user("Write a short bedtime story"))
        .await?;
    println!("{}", response.text());
    Ok(())
}`;

export const cli = `cargo install lang-api-cli

export OPENAI_API_KEY=...      # or ANTHROPIC_API_KEY, GEMINI_API_KEY
lang-api models openai
lang-api prompt openai:gpt-4o-mini "Write a short bedtime story"`;

export const gatewayRun = `cargo install lang-api-gateway
OPENAI_API_KEY=... lang-api-gateway`;

export const gatewayDocker = `export LANG_API_GATEWAY_KEY=...   # clients must send this key
docker run --rm -p 127.0.0.1:4000:4000 -e LANG_API_GATEWAY_KEY -e OPENAI_API_KEY \\
  ghcr.io/jmishra01/lang-api-gateway:0.2.0`;

export const gatewayCurl = `curl http://127.0.0.1:4000/v1/messages -H 'content-type: application/json' \\
  -d '{"model": "openai:gpt-4o-mini", "max_tokens": 100,
       "messages": [{"role": "user", "content": "Hi"}]}'`;

export const agentToml = `[dependencies]
lang-api = "0.2"
lang-api-agent = "0.2"
serde_json = "1"
tokio = { version = "1", features = ["full"] }`;

export const agentRust = `use lang_api::{Client, Request, Tool};
use lang_api_agent::Agent;
use serde_json::json;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let weather = Tool {
        name: "weather".into(),
        description: "Current weather in a city".into(),
        parameters: json!({
            "type": "object",
            "properties": { "city": { "type": "string" } },
            "required": ["city"]
        }),
    };
    let agent = Agent::new(Client::from_env())
        .tool(weather, async |arguments| Ok(format!("Sunny in {}", arguments["city"])))
        .max_steps(5)
        .max_tokens(20_000);

    let run = agent
        .run(Request::new("anthropic:claude-opus-5-6").user("Umbrella in Pune?"))
        .await?;
    println!("{:?}: {}", run.stop, run.text());
    Ok(())
}`;

export const ollama = `OPENAI_CHAT_BASE_URL=http://localhost:11434/v1 lang-api prompt openai-chat:<model> "Say hello"`;
