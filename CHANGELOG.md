# Changelog

## 0.3.6 - 2027-01-01

- An AWS login can take the place of a Bedrock key. With the new `aws` feature, `Auth::aws` finds the login, such as the
  role of a machine in AWS, and makes short-lived keys from it. The command line uses it when a region is set and a key is
  not, and the gateway's config takes `login = "aws"`.
- `Client::bedrock` adds the three providers of Amazon Bedrock for a region. In the gateway's config, `region` can take the
  place of `base_url` for them.

## 0.3.5 - 2027-01-01

- Models in Amazon Bedrock, with a Bedrock key: `bedrock` (Responses API), `bedrock-chat` (Chat Completions) and
  `bedrock-anthropic` (Claude) are providers of `Client::from_env` and the command line when `AWS_BEARER_TOKEN_BEDROCK` and
  `AWS_REGION` or `AWS_DEFAULT_REGION` are set, and can be chosen with `api` in the gateway's config.

## 0.3.4 - 2027-01-01

- OpenAI models in Azure: `azure` and `azure-chat` are providers of `Client::from_env` and the command line when
  `AZURE_OPENAI_ENDPOINT` and `AZURE_OPENAI_API_KEY` are set, and can be chosen with `api` in the gateway's config.
- `Client::provider_with` takes an `Auth`: a key in a header of your choice, or a login token that is asked for before
  each request, so that one that expires can be replaced. A login that fails returns `Error::Auth`.
- Gemini models in Vertex AI, and Claude models that Anthropic manages in Google Cloud. With the new `google-cloud`
  feature, `Auth::google_cloud` finds a Google Cloud login and renews it. `vertex` is a provider of `Client::from_env` and
  the command line when `GOOGLE_CLOUD_PROJECT` and `GOOGLE_CLOUD_LOCATION` are set, and the gateway's config takes
  `login = "google-cloud"`.

## 0.3.3 - 2027-01-01

- `Client::embed` turns texts into vectors, with OpenAI and with servers that speak its format, such as Ollama and
  vLLM. A `Protocol` of your own can offer it through `Protocol::embeddings`.
- The gateway serves embeddings at `POST /v1/embeddings`, in OpenAI's format, with keys, budgets, the cache, metrics and
  traces as for chat. A name with several targets is served if they are all the same model.
- When a provider says that a request is too long for its model, the gateway tries the next model of the name. A
  streamed request that was too long for OpenAI's Responses API no longer has the model passed over for other requests.
- The gateway's container image is also built for ARM64, such as Macs with Apple silicon.

## 0.3.2 - 2026-12-31

- The gateway serves Gemini's Interactions API at `POST /v1beta/interactions`, whole and streamed, over any provider.
- `Gemini` is a `ServerProtocol`, for servers that accept Interactions requests.
- The gateway writes the spend file in the background, so budgets no longer slow it down when many requests end
  together. If it is stopped or crashes, the costs of the last few hundredths of a second may be missing from the file.
- Tokens written to OpenAI's cache are read from its replies, over both of its APIs, into `Usage::cache_write_tokens`,
  and those kept for 12 hours into `Usage::cache_write_hour_tokens`. The gateway and the agent's `Price` now count
  them at the cache write prices, no longer as other input, so costs and budgets go up where OpenAI's cache is written.
- The gateway's `cache_write_hour` is 2.5 times the input price for OpenAI's Responses API if not set, as OpenAI
  charges for 12 hours.
- `long_prompt` on a gateway price: the input tokens above which a whole request costs more.
- Servers report cache writes to clients in OpenAI's formats too.
- The API reference on docs.rs covers every feature, such as `Client::extract` and `McpServer`.
- Examples use `gpt-6-luna`, since OpenAI shuts `gpt-4o-mini` down on 14 January 2027.

## 0.3.1 - 2026-12-31

- The gateway serves OpenAI's Responses API at `POST /v1/responses`, whole and streamed, over any provider.
- `OpenAi` is a `ServerProtocol`, for servers that accept Responses requests.
- `[limits]` in the gateway's file: long requests go first to a target with room for them.

## 0.3.0 - 2026-12-30

Changes that let the libraries grow without breaking users again, and a safer gateway.

### Breaking changes

- The public enums, apart from `Role`, are `#[non_exhaustive]`: a `match` on them needs a `_` arm.
- The public structs are `#[non_exhaustive]`, so struct literals no longer compile. Use the constructors and
  builders, such as `Tool::new` and `Price::new`, or set fields on a value.
- `Error::Http` holds `HttpError` instead of `reqwest::Error`, and `Error` no longer converts from `reqwest::Error`.
- `Client::list_models` is renamed to `list_models_raw`.
- `lang_api::debug::to_curl` is removed.
- The gateway refuses a provider's own fields, such as `web_search_options`, `service_tier` and
  `store`, unless they only shape the reply or the provider's new `pass` setting names them.
- The gateway's `[metrics]` needs `keys` when there is more than one gateway key.
- The gateway refuses Anthropic's `fallbacks` from a key with a budget or a list of models.
- The gateway's `tokens_total` metric counts cache writes as type `cache_write`, no longer as `input`.
- A gateway without keys refuses requests whose `Host` is not `localhost` or a loopback address.

### Security (gateway)

- A request's key is checked before its body is read, and the bodies held at once are limited.
- Bodies and headers have a time limit.
- A web page can no longer reach a gateway without keys through DNS rebinding.
- A model name with control characters is refused, so it cannot forge a log line.
- With `redact_secrets`, text that only begins like a data URL is redacted as other text is.
- What running requests may cost is set aside from a budget, so that requests sent together can no
  longer go far past it. One that comes when nothing is left to set aside gets status 429.
- A provider's error message reaches the client only when it is about the request.
- Tokens written to Anthropic's cache are priced as Anthropic does, not as other input.

### Added

- `models` on a gateway key or team, for the only models it may use.
- `cache_write` and `cache_write_hour` prices, in the gateway and on the agent's `Price`.
- `Usage::cache_write_tokens` and `Usage::cache_write_hour_tokens`, and `+=` for `Usage`.
- `Request::max_output_tokens`, `Request::temperature` and `Request::extra`.
- `Tool::new`, `Replay::new`, `Response::new`, `Incoming::new` and the agent's `Price::new`.

## 0.2.0 - 2026-12-30

One API for OpenAI, Anthropic and Gemini, with a gateway and an agent library.

### Breaking changes from 0.1.0

- `lang-api-openai` is folded into `lang-api`; `lang_api::openai::Client` is replaced by `lang_api::Client`.
- The CLI now takes `models <provider>` and `prompt <provider:model> <text>`.

### Library (`lang-api`)

- Shared request and response types for OpenAI (Responses API), Anthropic and Gemini (Interactions API),
  each behind its own feature.
- OpenAI Chat Completions codec, `OpenAiChat`, for OpenAI and compatible servers.
- Streaming through `Client::stream`.
- Images and files in user messages: `Part::Image`, `Part::File` and `Source`.
- `Request::effort` for reasoning, `Request::cache` for prompt caching and `Request::schema` for JSON
  that follows a schema.
- `Client::extract` reads a reply into your own type, behind the `schemars` feature.
- `Request::fallback` asks Anthropic for another model on a refusal. Thinking and tool calls of the
  model that declined are left out of the reply.
- Failed requests are retried twice with backoff, honoring `retry-after`; set with `Client::max_retries`.
  `Client::timeout`, and rate-limit counts on `Response` and `Error::Api`.
- `ServerProtocol` decodes requests and encodes replies in the OpenAI Chat Completions, Anthropic and
  Gemini formats.
- Providers with an empty API key send no `Authorization` header.
- A `serde` feature that saves messages and usage.

### Gateway (`lang-api-gateway`, new)

- A server for OpenAI Chat Completions, Anthropic Messages and Gemini `generateContent` clients.
- Providers and model aliases from the file `LANG_API_GATEWAY_CONFIG` names.
- A model name can have several targets, with fallback, weights and a cooldown.
- Keys for callers and teams, with limits on requests per minute.
- Model prices, costs counted per key and team, and daily or monthly budgets.
- An optional response cache, guardrail hooks and secret redaction.
- A Prometheus `/metrics` endpoint, and OpenTelemetry GenAI traces with the `otel` build feature.
- A `Dockerfile`, published as an image for each version tag.

### Agents (`lang-api-agent`, new)

- A tool loop with step, token and cost limits.
- A hook that can change or reject a call, and tools that run only with approval.
- Sessions that can be saved and resumed, and are summarized when they grow long.
- Subagents and handoffs, with limits over the whole tree.
- With the `mcp` feature, tools from Model Context Protocol servers, and serving your own to MCP clients.

## 0.1.0 - 2026-12-29

- OpenAI client: model listing and non-streaming Responses API calls.
- `lang-api` command with `models` and `prompt`.
- Credential headers are redacted in `debug::to_curl`.
