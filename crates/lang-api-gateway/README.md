# lang-api-gateway

An HTTP server in front of the providers of [`lang-api`](https://github.com/jmishra01/lang-api).
An early release. New to it? Start with the [guide](https://github.com/jmishra01/lang-api/blob/main/docs/gateway.md);
this page is the reference. What it adds to a request is in the
[benchmarks](https://github.com/jmishra01/lang-api/blob/main/docs/benchmarks.md).

```console
cargo install lang-api-gateway
OPENAI_API_KEY=... ANTHROPIC_API_KEY=... lang-api-gateway
```

In a clone of the repository, `cargo run -p lang-api-gateway` does the same.

It serves `POST /v1/chat/completions` and `POST /v1/responses` (OpenAI), `POST /v1/messages` (Anthropic) and
`POST /v1beta/interactions` and `POST /v1beta/models/{model}:generateContent` (Gemini, also under `/v1`), and each can call any
provider, named as `provider:model`:

```console
curl http://127.0.0.1:4000/v1/messages -H 'content-type: application/json' \
  -d '{"model": "openai:gpt-6-luna", "max_tokens": 1000, "messages": [{"role": "user", "content": "Hi"}]}'
```

With an SDK, point its base URL at the gateway: `http://127.0.0.1:4000/v1` for OpenAI's and
`http://127.0.0.1:4000` for Anthropic's and Google's.

Gemini clients can use either of Google's formats: Interactions, or the older `generateContent`, where streaming needs
`?alt=sse`. The key goes in `x-goog-api-key`, not in the URL.

`POST /v1/embeddings`, in OpenAI's format, turns text into vectors; see [embeddings](#embeddings).

The gateway keeps no conversations, so an Interactions client sends the whole history each time:
`previous_interaction_id` is refused, and a reply cannot be fetched again by its id.

| Variable | Meaning |
|---|---|
| `LANG_API_GATEWAY_ADDRESS` | Where to listen; `127.0.0.1:4000` by default |
| `LANG_API_GATEWAY_KEY` | A key that clients must send, with no limit. A key, here or in the config file, is required to listen beyond this machine |

## Container

Each version is published as `ghcr.io/jmishra01/lang-api-gateway`, for example with the tag `0.3.6`.
To build it yourself:

```console
docker build -t lang-api-gateway .
docker run --rm -p 127.0.0.1:4000:4000 -e LANG_API_GATEWAY_KEY -e OPENAI_API_KEY lang-api-gateway
```

The `-e` options pass variables on from your shell. Inside a container the gateway listens to
others, so it needs `LANG_API_GATEWAY_KEY`. For a config file, mount it and name it:
`-v "$PWD/gateway.toml:/gateway.toml:ro" -e LANG_API_GATEWAY_CONFIG=/gateway.toml`. Images
from 0.3.3 on are for x86-64 and ARM64, and earlier ones for x86-64 only.

## Config file

Without one, the providers are those of `Client::from_env`. To choose them, and to give models
shorter names, point `LANG_API_GATEWAY_CONFIG` at a TOML file:

```toml
[providers.openai]
api = "openai"              # openai, openai-chat, anthropic or gemini; for cloud platforms see below
key_env = "OPENAI_API_KEY"  # the variable that holds the key

[providers.local]
api = "openai-chat"
base_url = "http://localhost:11434/v1"  # key_env is optional with a base_url
pass = ["service_tier"]     # optional: more of the provider's own fields that clients may set

[models]
fast = "openai:gpt-6-luna"
# Tried in order.
safe = ["openai:gpt-6-luna", "local:llama3.2"]
# The weighted ones share the requests; the others are only used when those fail.
spread = [{ model = "openai:gpt-6-luna", weight = 3 }, { model = "openai:gpt-6.1-terra", weight = 1 }, "local:llama3.2"]

[routing]
cooldown_seconds = 30       # the default; 0 turns it off
```

Only the providers in the file are used. A client can ask for `fast` or for any
`provider:model`. A key written into the file is refused.

For OpenAI models in Azure, give the address of the resource. Models are named as their deployments are:

```toml
[providers.azure]
api = "azure"               # or azure-chat, for models that only have the Chat Completions API
base_url = "https://<resource>.openai.azure.com/openai/v1"
key_env = "AZURE_OPENAI_API_KEY"
```

The gateway takes a key for Azure, not yet a Microsoft Entra ID login.

For models in Amazon Bedrock, give the region, and a Bedrock key or `login = "aws"`:

```toml
[providers.bedrock]
api = "bedrock"             # or bedrock-chat, for models that only have the Chat Completions API
region = "us-east-1"
key_env = "AWS_BEARER_TOKEN_BEDROCK"

[providers.bedrock-claude]
api = "bedrock-anthropic"
region = "us-east-1"
login = "aws"               # the role of the machine, for one; takes the place of key_env
```

The [guide](https://github.com/jmishra01/lang-api/blob/main/docs/library.md#models-in-amazon-bedrock) says where an AWS
login is looked for and which permission it needs. Without a config file, only a key is used. A `base_url` replaces the
address that the region gives.

For models in Google Cloud, `login` takes the place of a key. The gateway finds the login as the
[guide](https://github.com/jmishra01/lang-api/blob/main/docs/library.md#models-in-google-cloud) says, and renews it:

```toml
[providers.vertex]
api = "gemini"
login = "google-cloud"
base_url = "https://aiplatform.googleapis.com/v1/projects/<project>/locations/global"

[providers.claude]          # Claude models that Anthropic manages in Google Cloud
api = "anthropic"
login = "google-cloud"
base_url = "https://claude.googleapis.com/v1/projects/<project>/locations/global/workspaces/<workspace>/invoke/v1"
```

### Context limits

Set how much models take to have long requests go to one with room for them. No limits are built in.

```toml
[limits."local:llama3.2"]   # the provider:model a request goes to, not a shorter name
context = 8192              # tokens of input and output together
output = 2048               # optional: the most output
```

With `safe = ["local:llama3.2", "openai:gpt-6-luna"]`, a request that may be too long for the first
goes to the second. The size is a guess from the length of the text, on the high side, plus the
`max_tokens` asked for. So a model that looks too small is not ruled out: it is tried last, and
alone it is tried as before. Whether the request fits is then for its provider to say.

With or without limits, when a provider says that a request is too long for its model, the next one is
tried. Limits save that first call. They are needed for `gemini`, whose API is reported to say only
that the input is invalid.

### Embeddings

`POST /v1/embeddings` takes OpenAI's format, and OpenAI and servers that speak its format can answer:

```console
curl http://127.0.0.1:4000/v1/embeddings -H 'content-type: application/json' \
  -d '{"model": "openai:text-embedding-3-small", "input": ["first text", "second text"]}'
```

Keys, budgets, the cache, metrics and traces work as for chat. What differs:

- Vectors of different models cannot be compared. So a name with several targets is only served if they
  are the same model, such as `openai:text-embedding-3-small` and `other:text-embedding-3-small`.
- The input must be text. Some clients send tokens instead, which mean other words to another model, and
  those are refused. In LangChain, set `check_embedding_ctx_length=False`.
- A price needs an `output`, which is 0 here.
- [Context limits](#context-limits) are not looked at, since a provider's limit is on each text.
- A `Guardrail` sees the request, but not the vectors.

### Keys and rate limits

To give each caller their own gateway key, name the keys, and the teams that share a limit:

```toml
[keys.ci]
key_env = "CI_GATEWAY_KEY"  # the variable that holds the key
team = "research"           # optional
models = ["fast"]           # optional: the only names it may ask for
requests_per_minute = 60    # optional

[teams.research]
requests_per_minute = 200   # shared by the team's keys
models = ["fast", "safe"]   # optional
```

Without `models`, a key can use every model of every provider. The names are compared with what a
client asks for, so a key with `fast` cannot ask for the model behind it by its own name. Where a
key and its team both have a list, a name must be on both. Anything else gets status 403.

Callers send a gateway key and never see a provider's. With any key set, a request without one is
refused. A request over a limit gets status 429 with `retry-after`. A limit allows that many at
once and then refills evenly over a minute. Every request with a valid key counts, including one
that then fails. The counts are kept in memory, so they start again when the gateway does, and
each instance keeps its own.

### Prices and budgets

Set what models cost to have each request's cost counted and logged, and to give keys and teams
budgets. No prices are built in.

```toml
[prices."openai:gpt-6-luna"]   # the provider:model a request goes to, not a shorter name
input = 0.10                    # dollars per million tokens
output = 0.50
cached_input = 0.01             # optional; the input price otherwise
long_prompt = 272000            # optional: a request with more input tokens than this costs 2 times as
                                # much for all its input, cached or not, and 1.5 times for its output
# cache_write, for input written to the provider's cache, is 1.25 times the input price if not set.
# cache_write_hour, for input kept there for longer, is 2 times (Anthropic, an hour) or 2.5 times
# (OpenAI's Responses API, 12 hours).

[spend]
file = "spend.json"             # required for budgets

[keys.ci]
key_env = "CI_GATEWAY_KEY"
budget = { usd = 5, per = "day" }      # or "month"

[teams.research]
budget = { usd = 100, per = "month" }  # shared by the team's keys
```

Days and months are those of UTC. A caller whose budget is used up gets status 403. A caller with
a budget can only use models that have a price.

A budget is not an exact ceiling:

- A cost is known when a reply ends. Until then an estimate is set aside: the text sent, and
  `max_tokens` or 4096 tokens of output. A request may start while anything is left, so the last
  one can go over, by more if it had no `max_tokens`. One that comes when the rest is set aside gets
  status 429, and can be sent again once others have ended.
- A request that fails partway, or whose provider reports no usage, is not counted.
- The file is written just after requests end. When the gateway is stopped or crashes, the costs of the last few
  hundredths of a second may be missing from it.
- Prices do not change with the length of the prompt unless `long_prompt` is set. OpenAI charges more above 272,000
  input tokens for `gpt-6-luna`, as in the example; for other models, see the provider's page.
- The cache write prices are those of OpenAI's models from GPT-5.6 on. Its earlier models charge nothing extra: give
  them a `cache_write` equal to `input`, so that any writes they report are not over-counted.
- Fields allowed with `pass` can cost more than the tokens that are counted.

A caller with a budget or a list of models cannot use Anthropic's `fallbacks`, which would move
the request to another model.

For a caller with a budget, a reply is read to its end even if the client goes away, so that it is
counted. The file is for one gateway: instances do not share it. In a container, keep it on a
volume that the container's user can write to.

### Response cache

To answer a repeated request without asking the provider again:

```toml
[cache]
ttl_seconds = 300     # how long a reply is kept
max_megabytes = 64    # the default; the oldest replies make room
```

Only a request identical to an earlier one gets its reply: the same format, model and every other
field. Replies are kept apart for each team, or each key without a team. Streamed requests are not
cached. The header `x-lang-api-cache` of a reply says `hit` or `miss`, and a request sent with
`cache-control: no-cache` asks the provider again. A reply from the cache costs nothing, but counts
toward rate limits, and a caller over budget is still refused. The cache is in memory, so it
starts empty, and each instance has its own.

Leave it off where the same question should get a new answer each time.

### Guardrails

To keep secrets that turn up in prompts, files read by tools and the like from reaching a
provider:

```toml
[guardrails]
redact_secrets = true
```

Text in a request that looks like a secret is replaced with `[redacted]`: OpenAI, Anthropic,
Google, GitHub, Slack and AWS keys, and PEM private keys. The log says how many, not what. This is
a safety net, not a guarantee: a secret in another form passes, gateway keys included, and so does
one inside an image or an attached file, or split between two pieces of text. Replies are not
changed.

A program that builds its own gateway can add checks of its own, before and after each call, with
the `Guardrail` trait. One that reads replies turns streaming off, since it needs them whole.

### Metrics

To serve counts in Prometheus's format at `GET /metrics`:

```toml
[metrics]
keys = ["prometheus"]  # the only keys that may read them
```

With gateway keys set, reading needs one, sent as any request sends it. The metrics name each key
and team with what it used and spent, so with more than one gateway key, `keys` must say which may
read them. Reading does not count toward rate limits.

| Metric (`lang_api_gateway_…`) | Labels |
|---|---|
| `requests_total` | `key`, `team`, `status` |
| `reply_duration_seconds` (histogram, for requests a provider answered) | `model`, `stream` |
| `tokens_total` | `model`, `key`, `team`, `type` (`input`, `cached_input`, `cache_write` or `output`) |
| `cost_usd_total` (models with a price) | `model`, `key`, `team` |
| `cache_hits_total` | `key`, `team` |
| `provider_failures_total` | `provider`, `kind` |

A request with a wrong key, or over a rate limit or budget, is counted without `key` and `team`.
A stream that fails partway counts as status 200 and as a provider failure. Counts start again
with the gateway.

### Traces

Built with the `otel` feature, the gateway sends a span for each model call over OTLP/HTTP:

```console
cargo install lang-api-gateway --features otel
OTEL_EXPORTER_OTLP_ENDPOINT=http://localhost:4318 lang-api-gateway
```

The standard `OTEL_*` variables apply, and tracing is off unless an endpoint is set. Spans follow
OpenTelemetry's GenAI conventions, which are still changing: the provider, the model asked for and
the one that answered, token counts, the finish reason and the status of a failure. Prompts,
replies and error messages are left out. A `traceparent` header puts the span in the caller's
trace. A reply from the cache is not a model call and has no span. Spans are sent in batches, so
the last few seconds' are lost when the gateway is stopped. The published image is built without
this feature.

### Limits on requests

- A request's key is checked before its body is read.
- A body may be 32 MB, and 256 MB of bodies are held at once. A request that does not fit gets
  status 503.
- A body has 2 minutes to arrive, and the headers of a request 30 seconds.
- Without gateway keys, a request whose `Host` is not `localhost` or a loopback address gets status
  403, so that a web page cannot reach the gateway through DNS rebinding. Behind a proxy on the
  same machine, set a key, or have the proxy send `Host: localhost`.

### When a target fails

The next target of a name is tried when one is rate limited, returns a server error or no usable
reply, refuses the gateway's key or cannot be reached, and when it cannot express something in the
request or says that the request is too long. Any other refusal goes back to the client at once.

A failed target is then passed over for the cooldown, or longer if its provider asks, and only tried
when nothing else is left. One that could not express a request, or had no room for it, is not.

A provider's message reaches the client when it is about the request (status 400, 404, 413 or 422).
Others can name your account, so they are logged and replaced.

A target is tried once while another waits behind it; the last one gets the usual retries. A
stream can move on only before its first piece has arrived. A request that timed out is not sent
elsewhere, since the provider may still be working on it.

The server speaks plain HTTP; put TLS in front of it
before it crosses a network.

## What is refused or left out

- Fields that can cost more than their tokens, keep a conversation at the provider or do something
  else there, such as `web_search_options`, `service_tier` and `store`, are refused unless the
  provider's `pass` names them. So is any field the gateway does not know.
- A field with no common meaning, such as `top_p`, is passed on only to a provider that speaks the
  client's format (`openai-chat`, `openai` for the Responses API, `anthropic`, or `gemini` for Interactions), and is refused
  otherwise. No provider speaks `generateContent`, so its clients always get the refusal, for `safetySettings` and `topP`
  too.
- Thoughts in an Interactions reply that is streamed are only in the steps of its last event.
- From `generateContent` requests, thoughts and thought signatures in the history, and the described return
  type of a function, are left out.
- A Gemini `responseSchema` is closed to other properties. OpenAI also wants every property
  required, and refuses the schema otherwise.
- Cache breakpoints on blocks reach an `anthropic` provider. Other providers are served without
  them, so the reply means the same but may cost more.
- Tokens written to Anthropic's cache are reported as ordinary input tokens to clients of other
  formats.
- The Responses API is served without what the provider would have to remember: `previous_response_id`
  and `conversation` are refused unless `pass` names them, and items or files given by id always.
  Send the whole conversation in `input`. Do not pass `previous_response_id` where callers must be
  kept apart: the provider lets any of them continue any other's conversation.
- From Responses requests, only function tools are taken. Strict ones reach an `openai` provider only.
- Reasoning items reach an `openai` provider only, and streamed replies do not include them.
- OpenAI keeps the replies of its Responses API unless a request says `store: false`. Other providers
  are not told.
- Thinking blocks a client sends back reach Anthropic only. Streamed replies do not include them.
- Request headers such as `anthropic-beta` are not passed on.
