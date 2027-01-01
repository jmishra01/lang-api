# Providers

A model is named `provider:model`. `Client::from_env` adds a provider for each key it finds.

| Name | API | Key |
|---|---|---|
| `openai` | OpenAI Responses | `OPENAI_API_KEY` |
| `openai-chat` | OpenAI Chat Completions | `OPENAI_API_KEY`, or `OPENAI_CHAT_API_KEY` with `OPENAI_CHAT_BASE_URL` |
| `anthropic` | Anthropic Messages | `ANTHROPIC_API_KEY` |
| `gemini` | Gemini Interactions | `GEMINI_API_KEY` |
| `azure` | OpenAI Responses, in Azure | `AZURE_OPENAI_API_KEY`, with `AZURE_OPENAI_ENDPOINT` |
| `azure-chat` | OpenAI Chat Completions, in Azure | `AZURE_OPENAI_API_KEY`, with `AZURE_OPENAI_ENDPOINT` |
| `bedrock` | OpenAI Responses, in Amazon Bedrock | `AWS_BEARER_TOKEN_BEDROCK` or an AWS login, with `AWS_REGION` |
| `bedrock-chat` | OpenAI Chat Completions, in Amazon Bedrock | `AWS_BEARER_TOKEN_BEDROCK` or an AWS login, with `AWS_REGION` |
| `bedrock-anthropic` | Anthropic Messages, in Amazon Bedrock | `AWS_BEARER_TOKEN_BEDROCK` or an AWS login, with `AWS_REGION` |
| `vertex` | Gemini Interactions, in Google Cloud | A login, with `GOOGLE_CLOUD_PROJECT` and `GOOGLE_CLOUD_LOCATION` |

In the library, `vertex` needs the `google-cloud` feature, and an AWS login needs `Auth::aws` with the `aws` feature. The
command line and the gateway have both.

## What each can express

All of them work for text and tool calls, streamed or not, and for JSON that follows a schema.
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

The cloud platforms accept what the provider of the same API does: `azure` and `bedrock` are as `openai`, `azure-chat`
and `bedrock-chat` as `openai-chat`, `bedrock-anthropic` as `anthropic`, and `vertex` as `gemini`. Claude in Bedrock
refuses fallback models, and images and files from a URL.

This is what `lang-api` accepts. A model or server may still refuse a setting. The offline tests replay
recorded replies for the OpenAI APIs and hand-written ones for the others.

OpenAI limits some models further. `gpt-6-luna`, for one, takes tools through `openai-chat` only with
`Effort::Off`; through `openai` it takes them at any level it has.

## Azure, Amazon Bedrock and Google Cloud

These have not been tried against the real services yet; please
[report](https://github.com/jmishra01/lang-api/issues) what does not work. The guide shows how to set up
[models in Azure](../../docs/library.md#models-in-azure),
[models in Amazon Bedrock](../../docs/library.md#models-in-amazon-bedrock) and
[models in Google Cloud](../../docs/library.md#models-in-google-cloud), which also covers Claude there.

## Compatible servers

`openai-chat` also reaches Ollama, vLLM, Groq, DeepSeek, OpenRouter and other servers that speak
Chat Completions. See [using a model on your own machine](../../docs/cli.md#use-a-model-on-your-own-machine),
or [choosing the providers yourself](../../docs/library.md#choose-the-providers-yourself) in Rust.
