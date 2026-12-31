# Providers

A model is named `provider:model`. `Client::from_env` adds a provider for each key it finds.

| Name | API | Key |
|---|---|---|
| `openai` | OpenAI Responses | `OPENAI_API_KEY` |
| `openai-chat` | OpenAI Chat Completions | `OPENAI_API_KEY`, or `OPENAI_CHAT_API_KEY` with `OPENAI_CHAT_BASE_URL` |
| `anthropic` | Anthropic Messages | `ANTHROPIC_API_KEY` |
| `gemini` | Gemini Interactions | `GEMINI_API_KEY` |

## What each can express

All four work for text and tool calls, streamed or not, and for JSON that follows a schema.
A setting that a provider cannot express returns `Error::Unsupported` before anything is sent.

| Setting | `openai` | `openai-chat` | `anthropic` | `gemini` |
|---|---|---|---|---|
| Temperature | Yes | Yes | No | Yes |
| Images from bytes or a URL | Yes | Yes | Yes | Yes |
| Files from bytes | Yes | Yes | PDF and text | Yes, without a name |
| Files from a URL | Yes, without a name | No | PDF | Yes, without a name |
| Reasoning effort | All levels | All levels | All but `Minimal` | All but `Off` and `Max` |
| `Cache::On` | Yes (automatic) | Yes (automatic) | Yes | Yes (automatic) |
| `Cache::Off` | No | No | Yes | Yes |
| `Cache::Hour` | No | No | Yes | No |
| Fallback model on a refusal | No | No | Yes | No |
| Embeddings (`Client::embed`) | Yes | Yes | No | Not yet |

This is what `lang-api` accepts. A model or server may still refuse a setting. The offline tests replay
recorded replies for the OpenAI APIs and hand-written ones for the others.

OpenAI limits some models further. `gpt-6-luna`, for one, takes tools through `openai-chat` only with
`Effort::Off`; through `openai` it takes them at any level it has.

## Compatible servers

`openai-chat` also reaches Ollama, vLLM, Groq, DeepSeek, OpenRouter and other servers that speak
Chat Completions. See [using a model on your own machine](../../docs/cli.md#use-a-model-on-your-own-machine),
or [choosing the providers yourself](../../docs/library.md#choose-the-providers-yourself) in Rust.
