# lang-api

[![CI](https://github.com/jmishra01/lang-api/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/jmishra01/lang-api/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/lang-api.svg)](https://crates.io/crates/lang-api)
[![docs.rs](https://img.shields.io/docsrs/lang-api)](https://docs.rs/lang-api)
[![License: MIT](https://img.shields.io/crates/l/lang-api.svg)](https://github.com/jmishra01/lang-api/blob/main/LICENSE)

One API for many LLM providers, with a gateway and an agent library. Written in Rust.
Documentation: <https://jmishra01.github.io/lang-api/>

**Status: early.** OpenAI (Responses and Chat Completions APIs), Anthropic (Messages API) and Gemini (Interactions API) work for text and tool calls, streamed or not.
Everything else is in the [roadmap](https://github.com/jmishra01/lang-api/blob/main/ROADMAP.md).
APIs may change between 0.x releases; see the [changelog](https://github.com/jmishra01/lang-api/blob/main/CHANGELOG.md).

## Guides

- [Library](https://github.com/jmishra01/lang-api/blob/main/docs/library.md): conversations, streaming, tools, typed replies
- [Command line](https://github.com/jmishra01/lang-api/blob/main/docs/cli.md): ask a model from a terminal or a script
- [Gateway](https://github.com/jmishra01/lang-api/blob/main/docs/gateway.md): from the first request to keys, budgets and a container
- [Agents](https://github.com/jmishra01/lang-api/blob/main/crates/lang-api-agent/README.md): the tool loop, sessions, approval and MCP

## Library

```toml
[dependencies]
lang-api = "0.3"
tokio = { version = "1", features = ["full"] }
```

```rust,no_run
use lang_api::{Client, Request};

#[tokio::main]
async fn main() -> Result<(), lang_api::Error> {
    // Uses whichever of OPENAI_API_KEY, ANTHROPIC_API_KEY and GEMINI_API_KEY is set.
    let client = Client::from_env();
    let response = client
        .send(&Request::new("anthropic:claude-opus-5-6").user("Write a short bedtime story"))
        .await?;
    println!("{}", response.text());
    Ok(())
}
```

Change the model string to `openai:gpt-6-luna` and the same program uses OpenAI, or to `gemini:<model>` for Gemini.

- Streaming: `Client::stream` returns `Event`s; the last one, `Event::Done`, carries the same `Response` as `send`.
- Images and files: add `Part::Image` or `Part::File` to a user message, from bytes or a URL.
- Reasoning: `Request::effort` sets how hard the model thinks, from `Effort::Off` to `Effort::Max`.
- Caching: `Request::cache(Cache::On)` asks Anthropic to cache the prompt. OpenAI and Gemini cache unasked.
- Structured output: `Request::schema` makes the reply JSON that follows a JSON Schema.
- Typed replies: with the `schemars` feature, `Client::extract::<T>` returns your type and retries a reply that does not fit.
- Refusals: `Request::fallback` has Anthropic ask another model when one declines; `Response::model` says which answered.
- Tools: add them with `Request::tool`, answer a call with `Message::tool_result`.
- Embeddings: `Client::embed` turns texts into vectors, with OpenAI and compatible servers.
- Failures: connection errors, 429 and 5xx are retried twice (`Client::max_retries`), each attempt limited to 10 minutes
  (`Client::timeout`). `Response` and `Error::Api` carry the provider's `RateLimit`.
- Provider-only settings: put them in `Request::extra`.
- A setting a provider cannot express returns `Error::Unsupported`.

## Other servers

`OpenAiChat` speaks Chat Completions, so it reaches Ollama, vLLM, Groq, DeepSeek, OpenRouter and other compatible servers:

```rust,ignore
use lang_api::protocol::OpenAiChat;

let ollama = OpenAiChat::compatible();
let client = Client::new().provider_at("ollama", ollama, "", "http://localhost:11434/v1");
let request = Request::new("ollama:<model>").user("Hello");
```

`Client::from_env` (and so the CLI) adds an `openai-chat` provider. It points at OpenAI, or at `OPENAI_CHAT_BASE_URL`
if that is set, sending only `OPENAI_CHAT_API_KEY` there.

```bash
OPENAI_CHAT_BASE_URL=http://localhost:11434/v1 lang-api prompt openai-chat:<model> "Say hello"
```

## Azure

With `AZURE_OPENAI_ENDPOINT` and `AZURE_OPENAI_API_KEY` set, `azure:<deployment>` reaches OpenAI models in your Azure
resource. The [guide](https://github.com/jmishra01/lang-api/blob/main/docs/library.md#models-in-azure) shows how to log in with Microsoft Entra ID instead.

## Amazon Bedrock

With `AWS_BEARER_TOKEN_BEDROCK` and `AWS_REGION` set, `bedrock:<model>`, `bedrock-chat:<model>` and
`bedrock-anthropic:<model>` reach models in Bedrock. An AWS login can take the place of the key. The [guide](https://github.com/jmishra01/lang-api/blob/main/docs/library.md#models-in-amazon-bedrock) says which to use for a model.

## Google Cloud

With a Google Cloud login, `GOOGLE_CLOUD_PROJECT` and `GOOGLE_CLOUD_LOCATION`, `vertex:<model>` reaches Gemini models in
Vertex AI. The library needs the `google-cloud` feature for it. The [guide](https://github.com/jmishra01/lang-api/blob/main/docs/library.md#models-in-google-cloud) also covers Claude models in Google Cloud.

## CLI

```bash
cargo install lang-api-cli
```

```bash
lang-api prompt anthropic:claude-opus-5-6 "Say hello"
```

```bash
lang-api models openai
```

In a clone of the repository, `cargo run -p lang-api-cli --` stands in for `lang-api`.

## Gateway

```bash
cargo install lang-api-gateway
```

```bash
OPENAI_API_KEY=... lang-api-gateway
```

It listens on `http://127.0.0.1:4000`. There is also a
[container image](https://github.com/jmishra01/lang-api/blob/main/crates/lang-api-gateway/README.md#container).

## Testing

`cargo test` runs offline, against replies recorded from the real OpenAI APIs and hand-written ones for the rest. To check the APIs themselves
(this costs a little and needs the provider's key):

```bash
cargo test -p lang-api --test live openai -- --ignored
```

## Design

Each provider is a `Protocol`: a pure translation between shared types and one wire format, with no HTTP in it.
A `ServerProtocol` goes the other way: it reads requests and writes replies, which is how the
[gateway](https://github.com/jmishra01/lang-api/blob/main/crates/lang-api-gateway/README.md) accepts each format. `OpenAi`, `OpenAiChat`, `Anthropic`
and `Gemini`, which is the Interactions API, are both. `GenerateContent` only serves clients of Google's older format.

| Crate | Role |
|---|---|
| `lang-api` | Types, protocols and client. Providers are cargo features |
| `lang-api-cli` | The `lang-api` command |
| `lang-api-gateway` | An HTTP server for clients of the OpenAI, Anthropic and Gemini formats |
| `lang-api-agent` | Tool loop, sessions, subagents and MCP |

## Agents

[`lang-api-agent`](https://github.com/jmishra01/lang-api/blob/main/crates/lang-api-agent/README.md) runs the tools a model calls until it answers,
within limits on steps, tokens and cost.

## Contributing

See [CONTRIBUTING.md](https://github.com/jmishra01/lang-api/blob/main/CONTRIBUTING.md), and
[SECURITY.md](https://github.com/jmishra01/lang-api/blob/main/SECURITY.md) to report a vulnerability.

## Versions

Patch releases break nothing; a minor release may, before 1.0. See the
[versioning policy](https://github.com/jmishra01/lang-api/blob/main/VERSIONING.md).

## License

MIT
