# lang-api

One API for many LLM providers, with a gateway and agents to follow. Written in Rust.

**Status: early.** OpenAI (Responses API) and Anthropic (Messages API) work for non-streaming text and tool calls.
Streaming and everything else are in the [roadmap](https://github.com/jmishra01/lang-api/blob/main/ROADMAP.md).
This page describes the main branch (0.2, unreleased); 0.1.0 on crates.io has a different, OpenAI-only API.

## Library

```toml
[dependencies]
lang-api = { git = "https://github.com/jmishra01/lang-api" }
tokio = { version = "1", features = ["full"] }
```

```rust,no_run
use lang_api::{Client, Request};

#[tokio::main]
async fn main() -> Result<(), lang_api::Error> {
    // Uses whichever of OPENAI_API_KEY and ANTHROPIC_API_KEY is set.
    let client = Client::from_env();
    let response = client
        .send(&Request::new("anthropic:claude-opus-5-6").user("Write a short bedtime story"))
        .await?;
    println!("{}", response.text());
    Ok(())
}
```

Change the model string to `openai:gpt-4o-mini` and the same program uses OpenAI.

- Tools: add them with `Request::tool`, answer a call with `Message::tool_result`.
- Provider-only settings: put them in `Request::extra`.
- A setting a provider cannot express returns `Error::Unsupported`.

## CLI

```bash
cargo run -p lang-api-cli -- prompt anthropic:claude-opus-5-6 "Say hello"
```

```bash
cargo run -p lang-api-cli -- models openai
```

## Design

Each provider is a `Protocol`: a pure translation between shared types and one wire format, with no HTTP in it.
The client uses it in one direction today. The planned gateway will use the same code to accept requests in those formats.

| Crate | Role |
|---|---|
| `lang-api` | Types, protocols and client. Providers are cargo features |
| `lang-api-cli` | The `lang-api` command |

## License

MIT
