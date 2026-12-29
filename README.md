# lang-api

One API for many LLM providers, with a gateway and agents to follow. Written in Rust.

**Status: early.** OpenAI (Responses API) and Anthropic (Messages API) work for text and tool calls, streamed or not.
Everything else is in the [roadmap](https://github.com/jmishra01/lang-api/blob/main/ROADMAP.md).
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

- Streaming: `Client::stream` returns `Event`s; the last one, `Event::Done`, carries the same `Response` as `send`.
- Tools: add them with `Request::tool`, answer a call with `Message::tool_result`.
- Failures: connection errors, 429 and 5xx are retried twice (`Client::max_retries`), each attempt limited to 10 minutes
  (`Client::timeout`). `Response` and `Error::Api` carry the provider's `RateLimit`.
- Provider-only settings: put them in `Request::extra`.
- A setting a provider cannot express returns `Error::Unsupported`.

## CLI

```bash
cargo run -p lang-api-cli -- prompt anthropic:claude-opus-5-6 "Say hello"
```

```bash
cargo run -p lang-api-cli -- models openai
```

## Testing

`cargo test` runs offline, against replies recorded from the real APIs. To check the APIs themselves
(this costs a little and needs the provider's key):

```bash
cargo test -p lang-api --test live openai -- --ignored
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
