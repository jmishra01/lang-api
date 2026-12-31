# Gateway guide

The gateway is a server between your programs and the providers. Programs keep the SDK they have, send any model's
name, and never see a provider's key. This guide starts one and then adds to its config file step by step. Every
setting is described in the [gateway's README](../crates/lang-api-gateway/README.md).

- [Start it](#start-it)
- [Send it a request](#send-it-a-request)
- [Point an SDK at it](#point-an-sdk-at-it)
- [Name your models](#name-your-models)
- [Give each caller a key](#give-each-caller-a-key)
- [Set a budget](#set-a-budget)
- [Handle long requests](#handle-long-requests)
- [Serve embeddings](#serve-embeddings)
- [Cache, protect and watch](#cache-protect-and-watch)
- [Run it in a container](#run-it-in-a-container)
- [If it does not work](#if-it-does-not-work)

## Start it

```bash
cargo install lang-api-gateway
```

```bash
export OPENAI_API_KEY=...
lang-api-gateway
```

It says `listening on http://127.0.0.1:4000`, and only this machine can reach it. Without a config file it serves the
providers whose keys are set.

## Send it a request

This is a request in Anthropic's format, answered by OpenAI:

```bash
curl http://127.0.0.1:4000/v1/messages -H 'content-type: application/json' \
  -d '{"model": "openai:gpt-6-luna", "max_tokens": 1000, "messages": [{"role": "user", "content": "Hi"}]}'
```

| Format | Address |
|---|---|
| OpenAI Chat Completions | `/v1/chat/completions` |
| OpenAI Responses | `/v1/responses` |
| Anthropic Messages | `/v1/messages` |
| Gemini Interactions | `/v1beta/interactions` |
| Gemini `generateContent` | `/v1beta/models/{model}:generateContent`, or `:streamGenerateContent?alt=sse` to stream |

Each format can reach every provider.

## Point an SDK at it

Change the base URL, and name the model as `provider:model`. With OpenAI's Python SDK:

```python
from openai import OpenAI

client = OpenAI(base_url="http://127.0.0.1:4000/v1", api_key="unused")
reply = client.chat.completions.create(
    model="openai:gpt-6-luna",
    messages=[{"role": "user", "content": "Hi"}],
)
print(reply.choices[0].message.content)
```

With Anthropic's, whose base URL has no `/v1`:

```python
from anthropic import Anthropic

client = Anthropic(base_url="http://127.0.0.1:4000", api_key="unused")
reply = client.messages.create(
    model="openai:gpt-6-luna",
    max_tokens=1000,
    messages=[{"role": "user", "content": "Hi"}],
)
print(reply.content[0].text)
```

The SDKs insist on a key. Until the gateway has keys of its own, it does not look at it.

## Name your models

Programs that name a model directly have to change when you change models. Give the models names of your own instead.
Put this in `gateway.toml`:

```toml
[providers.openai]
api = "openai"
key_env = "OPENAI_API_KEY"      # the name of the variable, never the key

[providers.anthropic]
api = "anthropic"
key_env = "ANTHROPIC_API_KEY"

[models]
fast = "openai:gpt-6-luna"
# The second is asked when the first is down or limits you.
safe = ["openai:gpt-6-luna", "anthropic:claude-haiku-5-5"]
```

Leave out a provider you have no key for, and its models. Then start the gateway with the file:

```bash
LANG_API_GATEWAY_CONFIG=gateway.toml lang-api-gateway
```

Programs now ask for `fast` or `safe`. The gateway reads the file when it starts, so restart it after a change.

## Give each caller a key

With keys, you can see who uses what, limit each caller, and shut one out without touching the others. Make a
key:

```bash
export WEB_KEY=$(openssl rand -hex 32)
```

and add it to the file:

```toml
[keys.web]
key_env = "WEB_KEY"
models = ["fast", "safe"]       # the only names it may ask for
requests_per_minute = 60
```

A caller sends its key where its SDK puts one, as `api_key` above. With `curl`:

```bash
curl http://127.0.0.1:4000/v1/chat/completions -H "authorization: Bearer $WEB_KEY" \
  -H 'content-type: application/json' \
  -d '{"model": "fast", "messages": [{"role": "user", "content": "Hi"}]}'
```

Requests without a key are now refused. Add a `[keys.…]` table for each further caller.

## Set a budget

The gateway counts money once it knows what a model costs. It has no prices of its own: look them up on the provider's
page, and update them when they change. A team lets several keys share one budget:

```toml
[prices."openai:gpt-6-luna"]   # the provider:model, not your name for it
input = 0.10                    # dollars per million tokens
output = 0.50
long_prompt = 272000            # requests with more input tokens than this cost more

[keys.nightly]
key_env = "BATCH_KEY"           # made as WEB_KEY was
team = "batch"

[teams.batch]
models = ["fast"]
budget = { usd = 5, per = "day" }

[spend]
file = "spend.json"             # remembers what was spent when the gateway restarts
```

The keys of the team `batch` can now spend 5 dollars a day between them. After that they get status 403 until midnight
UTC. Each request's cost is also in the log:

```text
spend key=nightly team=batch model=openai:gpt-6-luna input=8 output=10 usd=0.000006
```

A caller with a budget can only use models that have a price, which is why the team is held to `fast`. A budget can be
passed by a little; the README says [when](../crates/lang-api-gateway/README.md#prices-and-budgets). Set a limit
at the provider too.

## Handle long requests

When a name has several models, say how much each can take, and a long request goes first to one with room for it:

```toml
[limits."openai:gpt-6-luna"]
context = 1050000               # tokens of input and output together
output = 128000
```

Without this, the next model is tried once a provider says that the request is too long for the first.
Gemini is reported not to say so, so set limits for its models.

## Serve embeddings

Programs that search by meaning can get their vectors through the gateway too, with the same keys and budgets. Name
the model, and add the name to the `models` of the keys and teams that may use it:

```toml
# Add this line to the [models] you have, and the name to [keys.web].
[models]
search = "openai:text-embedding-3-small"

[keys.web]
models = ["fast", "safe", "search"]

[prices."openai:text-embedding-3-small"]   # for keys with a budget
input = 0.02
output = 0
```

Then point an OpenAI client at the gateway, or try it from a terminal:

```bash
curl http://127.0.0.1:4000/v1/embeddings -H "authorization: Bearer $WEB_KEY" -H 'content-type: application/json' \
  -d '{"model": "search", "input": ["How do I get my money back?"]}'
```

The README says [what differs from chat](../crates/lang-api-gateway/README.md#embeddings).

## Cache, protect and watch

```toml
[cache]
ttl_seconds = 300               # an identical request gets the same reply for 5 minutes

[guardrails]
redact_secrets = true           # hides API keys found in prompts from the providers

[keys.prometheus]
key_env = "METRICS_KEY"         # another key

[metrics]
keys = ["prometheus"]           # who may read GET /metrics
```

- Turn the cache on only where the same question should get the same answer.
- Redaction catches common kinds of key, not every secret.
- Metrics count requests, tokens, dollars and failures for each key and model.

To see the metrics:

```bash
curl http://127.0.0.1:4000/metrics -H "authorization: Bearer $METRICS_KEY"
```

## Run it in a container

Images after 0.3.2 are for x86-64 and ARM64, such as Macs with Apple silicon; earlier ones are for x86-64 only. This keeps the config file outside it, and passes on the keys that the file names:

```bash
docker run --rm -p 127.0.0.1:4000:4000 \
  -v "$PWD/gateway.toml:/gateway.toml:ro" -e LANG_API_GATEWAY_CONFIG=/gateway.toml \
  -v "$PWD/data:/data" \
  -e OPENAI_API_KEY -e ANTHROPIC_API_KEY -e WEB_KEY -e BATCH_KEY -e METRICS_KEY \
  ghcr.io/jmishra01/lang-api-gateway:0.3.2
```

For budgets, set `file = "/data/spend.json"`, so that what was spent outlives the container. The gateway runs as user
65532, who must be able to write to the `data` folder.

The gateway speaks plain HTTP. Before others reach it over a network, put a proxy with TLS in front of it.

## If it does not work

| What you see | Why |
|---|---|
| `needs OPENAI_API_KEY, which is not set` at the start | The file names a variable that has no value in this terminal |
| `set LANG_API_GATEWAY_KEY, or name keys` at the start | Others could reach the gateway, so it wants keys first |
| 400, `model must be provider:model` | The model's name is neither one of yours nor of the form `provider:model`; check it for a typing error |
| 400, `unsupported for this provider` | A field that only the client's own format has, sent to another provider |
| 400, `not allowed by the gateway's config` | A field that can cost extra or keep data at the provider; the provider's `pass` allows it |
| 401 | The gateway's key is missing or wrong |
| 403, `this key may not use the model` | The model is not on the list of the key or its team |
| 403, `the budget for today is spent` | It starts again at midnight UTC |
| 404, `provider "…" is not configured` | The part before the colon is not a provider in the file, or one whose key is set |
| 429 | The key's limit, the budget set aside for running requests, or the provider's own limit; the message says which |
| 502, `the provider refused the gateway's key` | The provider's key is wrong or has expired; the log has the details |
