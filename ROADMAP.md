# Roadmap

Goal: one project that gives a single API over every LLM provider, with the features an LLM API
is expected to have, plus agents. Background is in [docs/RESEARCH.md](docs/RESEARCH.md).

The numbered sections below are milestones, planned before the first release and ordered by dependency. They are not
release versions: 0.2.0 already held most of the milestones up to 0.6. The [changelog](CHANGELOG.md) says what each release
has. APIs may break between 0.x releases.

## Approach

The core is protocol translation, not another provider SDK. Each wire format gets one codec between it and
shared types. The client uses a codec forwards (encode request, decode response); the gateway uses codecs backwards.
So N client formats and M providers need N + M codecs, not N x M converters.

This moves the gateway ahead of agents: `rig` and `genai` already serve Rust developers who want a client
or agent library, while a small Rust gateway that speaks several formats is the more distinct thing to build.

## Principles

- The client has no provider-specific code; it all lives in the codecs.
- Use each provider's native protocol.
- Unsupported features return an error. They are never silently dropped.
- Unknown request fields can be passed through, and the raw response is kept.
- Use official protocol crates where they exist (for example `rmcp` for MCP).
- Every codec passes the same tests against recorded responses.
- A new crate is added only for a separate dependency set or binary. Providers are features, not crates.

## Crate layout

| Crate | Role | First release |
|---|---|---|
| `lang-api` | Types, codecs, client | 0.1.0 |
| `lang-api-cli` | `lang-api` command | 0.1.0 |
| `lang-api-gateway` | HTTP server | 0.2.0 |
| `lang-api-agent` | Agent runtime, MCP | 0.2.0 |

`lang-api-openai` 0.1.0 is on crates.io but is no longer developed; it was folded into `lang-api`.

## 0.1 Foundation

- [x] OpenAI client, CLI, redacted `curl` debugging

## 0.2 One API, two providers

- [x] Shared types for messages, tools, usage and finish reason
- [x] OpenAI Responses and Anthropic Messages codecs
- [x] `provider:model` routing, custom base URLs, pass-through fields
- [x] Streaming with a common event type
- [x] Retries with backoff, rate-limit headers, configurable timeout
- [ ] Recorded-response tests, then a live smoke test per provider
- [x] CI: fmt, clippy, test, each feature alone, minimum Rust version

## 0.3 Coverage

- [x] OpenAI Chat Completions codec (covers Ollama, vLLM, Groq, DeepSeek, OpenRouter and others)
- [x] Gemini codec
- [x] Image and file input, reasoning controls, prompt caching
- [x] Structured output with typed extraction and validation retry
- [x] Refusal fallback options
- [x] OpenAI models in Azure
- [x] Gemini models in Vertex AI, and Claude models that Anthropic manages in Google Cloud
- [x] Models in Amazon Bedrock, with a key or an AWS login

## 0.4 Gateway

- [x] Decode requests and encode responses for every codec
- [x] Server with OpenAI, Anthropic and Gemini compatible endpoints
- [x] Single-file configuration and container image
- [x] Routing, fallbacks, load balancing

## 0.5 Gateway controls

- [x] Virtual keys, teams, budgets, rate limits
- [x] Model registry with prices, context limits and cost tracking
- [x] Caching, guardrails
- [x] OpenTelemetry GenAI traces and Prometheus metrics

## 0.6 Agents

- [x] Tool loop with step, token and cost limits
- [x] Hooks and human approval before a tool runs
- [x] Sessions, saved state, context compaction
- [x] MCP client and server through `rmcp`
- [x] Subagents and handoffs

## Later, as demand shows

- Embeddings beyond OpenAI and compatible servers, rerank, images, audio, realtime, batch, files
- RAG, A2A, evals, prompt management, admin UI
- Python and TypeScript bindings, WASM

## 1.0

- [x] API review and semver guarantee
- [x] Docs, security review, published benchmarks
