# lang-api-gateway

An HTTP server in front of the providers of [`lang-api`](https://github.com/jmishra01/lang-api).
An early release.

```console
OPENAI_API_KEY=... ANTHROPIC_API_KEY=... cargo run -p lang-api-gateway
```

It serves `POST /v1/chat/completions` (OpenAI), `POST /v1/messages` (Anthropic) and
`POST /v1beta/models/{model}:generateContent` (Gemini, also under `/v1`), and each can call any
provider, named as `provider:model`:

```console
curl http://127.0.0.1:4000/v1/messages -H 'content-type: application/json' \
  -d '{"model": "openai:gpt-4o-mini", "max_tokens": 100, "messages": [{"role": "user", "content": "Hi"}]}'
```

With an SDK, point its base URL at the gateway: `http://127.0.0.1:4000/v1` for OpenAI's and
`http://127.0.0.1:4000` for Anthropic's and Google's.

For Gemini clients the gateway offers `generateContent`, which `generate_content` in Google's SDKs
calls, not the newer Interactions API. Streaming needs `?alt=sse`, and the key goes in
`x-goog-api-key`, not in the URL.

| Variable | Meaning |
|---|---|
| `LANG_API_GATEWAY_ADDRESS` | Where to listen; `127.0.0.1:4000` by default |
| `LANG_API_GATEWAY_KEY` | Key that clients must send. Required to listen beyond this machine |

Providers are those of `Client::from_env`. The server speaks plain HTTP; put TLS in front of it
before it crosses a network.

## What is refused or left out

- A field with no common meaning, such as `top_p`, is passed on only to a provider that speaks the
  client's format (`openai-chat` or `anthropic`), and is refused otherwise. No provider speaks
  `generateContent`, so Gemini clients always get the refusal, for `safetySettings` and `topP`
  too.
- From Gemini requests, thoughts and thought signatures in the history, and the described return
  type of a function, are left out.
- A Gemini `responseSchema` is closed to other properties. OpenAI also wants every property
  required, and refuses the schema otherwise.
- Cache breakpoints on blocks reach an `anthropic` provider. Other providers are served without
  them, so the reply means the same but may cost more.
- Tokens written to Anthropic's cache are reported as ordinary input tokens.
- Thinking blocks a client sends back reach Anthropic only. Streamed replies do not include them.
- Request headers such as `anthropic-beta` are not passed on.
