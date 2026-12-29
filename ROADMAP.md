# Roadmap

Goal: one project that gives a single API over every LLM provider, with the features an LLM API
is expected to have, plus agents. Background is in [docs/RESEARCH.md](docs/RESEARCH.md).

Versions are ordered by dependency and carry no dates. APIs may break between 0.x releases.

## Principles

- The core has no provider-specific code.
- Use each provider's native protocol; fall back to OpenAI compatibility only when that is all there is.
- Unsupported features return an error. They are never silently dropped.
- Unknown request and response fields pass through.
- Use official protocol crates where they exist (for example `rmcp` for MCP).
- Every adapter passes the same conformance tests against recorded responses.

## Crate layout

| Crate | Role | Status |
|---|---|---|
| `lang-api` | Facade that re-exports the rest behind features | 0.1 |
| `lang-api-openai` | OpenAI adapter | 0.1 |
| `lang-api-cli` | `lang-api` command | 0.1 |
| `lang-api-core` | Shared types and traits | 0.2 |
| `lang-api-anthropic`, `lang-api-gemini` | Native adapters | 0.3 |
| `lang-api-openai-compat` | Ollama, vLLM, Groq, DeepSeek, OpenRouter and others | 0.3 |
| `lang-api-bedrock`, `lang-api-vertex`, `lang-api-azure` | Cloud platforms | 0.4 |
| `lang-api-agent` | Agent runtime | 0.6 |
| `lang-api-mcp`, `lang-api-rag` | MCP and retrieval | 0.7 |
| `lang-api-gateway` | HTTP server | 0.8 |

## 0.1 Foundation

- [x] Workspace with three crates
- [x] OpenAI client: Responses API (non-streaming) and model listing
- [x] Typed errors, API key redacted in debug output
- [x] CLI with `models` and `prompt`

## 0.2 Core types

- [ ] `lang-api-core`: messages, content parts, roles, usage, finish reason, errors
- [ ] `Provider` trait with capability discovery
- [ ] Typed request builder for the OpenAI Responses and Chat Completions APIs
- [ ] Streaming (SSE) with a common event type
- [ ] Timeouts, retries with backoff, rate-limit headers, cancellation
- [ ] Mock server test suite and CI (fmt, clippy, test, minimum Rust version)

## 0.3 Multi-provider

- [ ] Anthropic Messages and Gemini adapters
- [ ] OpenAI-compatible adapter with per-provider presets
- [ ] `provider:model` string resolution and custom base URL and auth
- [ ] Conformance tests shared by all adapters

Done when the same program runs on three providers by changing one string.

## 0.4 Tools, structured output, multimodal

- [ ] Tool calling, parallel calls, `#[tool]` derive macro
- [ ] JSON Schema output, typed `extract::<T>()` with validation retry
- [ ] Image, file and audio input
- [ ] Reasoning controls and prompt caching
- [ ] Bedrock, Vertex and Azure

## 0.5 Full API surface

- [ ] Embeddings and rerank
- [ ] Image generation, speech to text, text to speech
- [ ] Files, batch jobs, moderation, token counting
- [ ] Realtime voice sessions
- [ ] Model registry with context limits and prices, cost per request

## 0.6 Agents

- [ ] Tool loop with step, token and cost limits
- [ ] Hooks and human approval before a tool runs
- [ ] Sessions, memory and context compaction
- [ ] Saved state so a run can resume
- [ ] Subagents, handoffs and graph workflows

## 0.7 Protocols and retrieval

- [ ] MCP client and server through `rmcp`
- [ ] A2A client and server
- [ ] Vector store trait, chunking, RAG pipeline

## 0.8 Gateway

- [ ] Server exposing OpenAI, Open Responses, Anthropic and Gemini formats
- [ ] Routing, fallbacks, load balancing, circuit breaking
- [ ] Virtual keys, teams, budgets, rate limits, spend tracking
- [ ] Exact and semantic caching
- [ ] Container image and single-file configuration

## 0.9 Operations and quality

- [ ] OpenTelemetry GenAI traces, Prometheus metrics, audit log
- [ ] Guardrails: redaction, content filters, custom hooks
- [ ] Evals, datasets, prompt templates and versioning, A/B tests
- [ ] Admin UI
- [ ] Published benchmarks

## 1.0 Stable

- [ ] API review and semver guarantee
- [ ] Complete docs and examples
- [ ] Security review

## Later

- Python and TypeScript bindings
- WASM build of the client crates
