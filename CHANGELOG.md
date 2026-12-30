# Changelog

## Unreleased (0.2.0)

- **Breaking:** `lang-api-openai` is folded into `lang-api`; `lang_api::openai::Client` is replaced by `lang_api::Client`.
- Shared request and response types, with OpenAI and Anthropic support.
- OpenAI Chat Completions codec, `OpenAiChat`, for OpenAI and compatible servers; `openai-chat` in the CLI.
- Gemini support through the Interactions API, `Gemini` and the `gemini` feature.
- Images and files in user messages: `Part::Image`, `Part::File` and `Source`.
- `Request::effort` sets the reasoning effort.
- `Request::cache` controls prompt caching.
- `Request::schema` asks for JSON that follows a schema.
- `Client::extract` reads a reply into your own type, behind the `schemars` feature.
- **Breaking:** `Error` has a new variant, `Extract`.
- `Request::fallback` asks Anthropic for another model on a refusal. Thinking and tool calls of the
  model that declined are left out of the reply.
- `ServerProtocol`: `OpenAiChat` and `Anthropic` can decode requests and encode replies and streams.
- `lang-api-gateway`, a server for OpenAI Chat Completions and Anthropic Messages clients, and
  `Client::protocol_of`.
- The gateway accepts Anthropic cache breakpoints on blocks; only an Anthropic provider uses them.
- The gateway also serves Gemini `generateContent` clients. `ServerProtocol` no longer requires
  `Protocol`.
- The gateway reads providers and model aliases from the file `LANG_API_GATEWAY_CONFIG` names.
- A `Dockerfile` for the gateway, published as an image for each version tag.
- A model name in the gateway's file can have several targets, with fallback, weights and a cooldown.
- Gateway keys for callers and teams, with limits on requests per minute.
- Model prices in the gateway's file, with costs counted per key and team, and daily or monthly budgets.
- An optional response cache in the gateway for repeated requests.
- Guardrail hooks before and after a call in the gateway, with optional redaction of secrets.
- A Prometheus `/metrics` endpoint in the gateway, off unless the config file sets it.
- OpenTelemetry GenAI traces from the gateway, with the `otel` build feature.
- New crate `lang-api-agent`: a tool loop with step, token and cost limits, and a hook
  that can change or reject a call before it runs.
- A `serde` feature that saves messages and usage, and agent sessions that can be resumed and are summarized when
  they grow long.
- An `mcp` feature of `lang-api-agent`: tools from Model Context Protocol servers, and serving
  your own to MCP clients.
  `Replay::protocol` is now a `Cow<'static, str>`.
- Subagents and handoffs in `lang-api-agent`, with limits over the whole tree.
- Providers with an empty API key send no `Authorization` header.
- Streaming through `Client::stream`; `lang-api prompt` prints text as it arrives.
- Failed requests are retried twice with backoff, honoring `retry-after`; set with `Client::max_retries`.
- `Client::timeout`, and rate-limit counts on `Response` and `Error::Api`.
- **Breaking:** the CLI now takes `models <provider>` and `prompt <provider:model> <text>`.

## 0.1.0 - 2026-12-29

- OpenAI client: model listing and non-streaming Responses API calls.
- `lang-api` command with `models` and `prompt`.
- Credential headers are redacted in `debug::to_curl`.
