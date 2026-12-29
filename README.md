# lang-api

One API for many LLM providers, with agents and a gateway to follow. Written in Rust.

**Status: 0.1, early.** Only OpenAI works today: model listing and non-streaming Responses API calls.
Everything else is in the [roadmap](https://github.com/jmishra01/lang-api/blob/main/ROADMAP.md).

## Library

```bash
cargo add lang-api serde_json
```

```bash
cargo add tokio --features full
```

```rust,no_run
use lang_api::openai::{Client, models::GPT_4O_MINI};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let request = serde_json::json!({ "model": GPT_4O_MINI, "input": "Write a short bedtime story" });
    let response = Client::from_env()?.create_response(&request).await?;
    println!("{response:#}");
    Ok(())
}
```

## CLI

```bash
cargo install lang-api-cli
```

```bash
export OPENAI_API_KEY=...
lang-api prompt "Write a short bedtime story"
```

## Crates

| Crate | Role |
|---|---|
| `lang-api` | Main entry point |
| `lang-api-openai` | OpenAI adapter |
| `lang-api-cli` | The `lang-api` command |

## License

MIT
