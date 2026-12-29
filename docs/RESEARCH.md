# LLM library landscape

Snapshot taken 2026-12-29. Star counts and versions come from the GitHub and crates.io APIs on that date.
Feature notes come from each project's README or from web search summaries; they are not hands-on tests.
Check a project's own docs before relying on a detail.

## Rust

| Project | Stars / crate version | What it covers | Gap for our goal |
|---|---|---|---|
| [rig](https://github.com/0xPlaygrounds/rig) | 9.6k / rig-core 0.48.0-rc.3 | Providers, agents with typed tools and hooks, vector stores, embeddings, audio, image, live voice, WASM, OTel | Library first; no gateway with keys and budgets listed |
| [genai](https://github.com/jeremychone/rust-genai) | 986 / 0.8.0-alpha.2 | One API over 25+ providers using native protocols; chat, streaming, tools, images, embeddings | Client only; agents and gateway are out of scope |
| [async-openai](https://github.com/64bit/async-openai) | 2.1k / 0.43.0 | Deep, typed OpenAI client | One API family |
| [llm](https://github.com/graniet/llm) | 371 / 1.3.8 | Many backends, chains, agents, memory, evals, voice, REST server, CLI | Server offers the OpenAI format only |
| [swiftide](https://github.com/bosun-ai/swiftide) | 825 / 0.35.1 | Indexing and RAG pipelines, agents | Pipeline tool, not a provider layer |
| [rmcp](https://crates.io/crates/rmcp) | 3.17.1 | Official Rust MCP SDK | Use it, do not rewrite it |

## Python

| Project | Stars | Takeaway |
|---|---|---|
| [LiteLLM](https://github.com/BerriAI/litellm) | 66k | The reference for breadth: 100+ providers, proxy with virtual keys, spend tracking, budgets, routing, fallbacks, caching, guardrails, MCP and A2A gateway. Some features are enterprise licensed |
| [any-llm](https://github.com/mozilla-ai/any-llm) | 2.3k | Wraps official provider SDKs; completion, responses, model listing |
| [aisuite](https://github.com/andrewyng/aisuite) | 17k | Unified chat, tool loop, MCP, approval policies, resumable state |
| [Pydantic AI](https://github.com/pydantic/pydantic-ai) | 22k | Typed agents, validated output, evals |
| [Instructor](https://github.com/567-labs/instructor) | 14k | Structured output with validation and automatic retry |
| [LangChain](https://github.com/langchain-ai/langchain) / [LangGraph](https://github.com/langchain-ai/langgraph) | 151k / 47k | Integration breadth; stateful graph workflows |
| [LlamaIndex](https://github.com/run-llama/llama_index) | 53k | Ingestion and retrieval |
| [OpenAI Agents SDK](https://github.com/openai/openai-agents-python) | 32k | Handoffs, guardrails, voice agents |
| [CrewAI](https://github.com/crewAIInc/crewAI) | 62k | Role-based multi-agent |
| [Google ADK](https://github.com/google/adk-python) | 23k | Agent development kit |

## TypeScript, Go, Java, .NET

| Project | Takeaway |
|---|---|
| [Vercel AI SDK](https://github.com/vercel/ai) | Versioned provider spec, agent loop, tool approval, durable agents, MCP, telemetry |
| [Mastra](https://github.com/mastra-ai/mastra) | Agents and workflows with a local studio UI |
| [Genkit](https://github.com/genkit-ai/genkit) | Dev UI and trace explorer |
| [Eino](https://github.com/cloudwego/eino), [LangChainGo](https://github.com/tmc/langchaingo) | Go components and graph orchestration |
| [LangChain4j](https://github.com/langchain4j/langchain4j), [Spring AI](https://github.com/spring-projects/spring-ai) | Java; declarative typed services |
| [Microsoft Agent Framework](https://github.com/microsoft/agent-framework) | .NET and Python agents |

## Gateways

| Project | Takeaway |
|---|---|
| [Portkey](https://github.com/Portkey-AI/gateway) | Retries, fallbacks, load balancing, guardrails, caching, MCP gateway |
| [Bifrost](https://github.com/maximhq/bifrost) | Go gateway that competes on low overhead |
| [TensorZero](https://github.com/tensorzero/tensorzero) | Rust gateway with observability, evals and experiments. Repository is archived |

## Standards to build on

- [Open Responses](https://www.openresponses.org): open spec based on OpenAI's Responses API, supported by several routers and local servers.
- Anthropic Messages and Gemini Interactions: native formats that need their own adapters.
- [MCP](https://modelcontextprotocol.io) for tools and [A2A](https://a2a-protocol.org) for agent-to-agent calls.
- [OpenTelemetry GenAI conventions](https://opentelemetry.io/docs/specs/semconv/gen-ai/): still marked as in development.

## Where lang-api can differ

The roadmap turns this into protocol codecs that serve both a client and a gateway.

1. One Rust codebase usable as a library, a CLI and a self-hosted gateway, with the same types in all three.
2. Native protocol adapters, with a lossless escape hatch for provider-specific fields.
3. The gateway accepts OpenAI, Anthropic and Gemini request formats, not only OpenAI's.
4. Small core, everything else behind crates and feature flags.
5. Secrets are never printed or logged.

LiteLLM already offers much of 1 and 3 in Python, so the case for lang-api is Rust: a single binary, low overhead and typed APIs.
