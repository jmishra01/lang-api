# Command line guide

`lang-api` asks a model something from the terminal.

## Install

Building needs Rust 1.95 or newer.

```bash
cargo install lang-api-cli
```

Set the key of each provider you want to use:

| Provider | Variable |
|---|---|
| `openai` | `OPENAI_API_KEY` |
| `anthropic` | `ANTHROPIC_API_KEY` |
| `gemini` | `GEMINI_API_KEY` |
| `azure` | `AZURE_OPENAI_API_KEY` and `AZURE_OPENAI_ENDPOINT` |
| `bedrock`, `bedrock-chat`, `bedrock-anthropic` | `AWS_REGION`, with `AWS_BEARER_TOKEN_BEDROCK` or an AWS login |
| `vertex` | `GOOGLE_CLOUD_PROJECT` and `GOOGLE_CLOUD_LOCATION`, with a login instead of a key |

```bash
export OPENAI_API_KEY=...
```

## Ask a model

```bash
lang-api prompt openai:gpt-6-luna "Name three rivers in India"
```

The reply is shown as it is written. Everything after the model is the question, so quotes are only needed around
characters that your shell would act on, such as `?` and `*`.

To ask about a file, put its text in the question:

```bash
lang-api prompt openai:gpt-6-luna "Summarize this: $(cat notes.txt)"
```

Each command stands alone: it does not remember the one before. For a conversation, see the
[library guide](library.md#hold-a-conversation).

## See which models there are

```bash
lang-api models openai
```

This prints the provider's own answer as JSON, which differs between providers. With [`jq`](https://jqlang.org), for OpenAI:

```bash
lang-api models openai | jq -r '.data[].id'
```

## Use a model on your own machine

`openai-chat` reaches any server that speaks the Chat Completions API, such as Ollama:

```bash
export OPENAI_CHAT_BASE_URL=http://localhost:11434/v1
lang-api prompt openai-chat:llama3.2 "Say hello"
```

If the server needs a key, put it in `OPENAI_CHAT_API_KEY`. Your OpenAI key is not sent there. Without
`OPENAI_CHAT_BASE_URL`, `openai-chat` is OpenAI's own Chat Completions API.

## Use a model in Azure

Set the address of your Azure resource and its key, and name the model as you named its deployment:

```bash
export AZURE_OPENAI_ENDPOINT=https://<resource>.openai.azure.com
export AZURE_OPENAI_API_KEY=...
lang-api prompt azure:<deployment> "Say hello"
```

For a model that only has the Chat Completions API, use `azure-chat:<deployment>`.

## Use a model in Amazon Bedrock

Set a Bedrock key and the region, and name the model as its card in the AWS documentation does:

```bash
export AWS_BEARER_TOKEN_BEDROCK=...
export AWS_REGION=us-east-1
lang-api prompt bedrock:us.openai.gpt-6-luna "Say hello"
lang-api prompt bedrock-anthropic:global.anthropic.claude-haiku-5-5 "Say hello"
```

Without a key, your AWS login is used, such as a profile in `~/.aws`. It needs the permission
`bedrock:CallWithBearerToken`.

Which of the three names to use depends on the model: see
[models in Amazon Bedrock](library.md#models-in-amazon-bedrock). `lang-api models` does not work for them, as Bedrock has
no such list at this address.

## Use a Gemini model in Google Cloud

Log in, and name your project and a location, which is `global`, `us` or `eu`:

```bash
gcloud auth application-default login
export GOOGLE_CLOUD_PROJECT=<project>
export GOOGLE_CLOUD_LOCATION=global
lang-api prompt vertex:gemini-3.6-flash "Say hello"
```

`lang-api models vertex` shows the models of your own project, not Google's.

## Use it in a script

- The reply goes to standard output. Errors go to standard error.
- The exit status is 0 if a reply came and 1 if not.
- A reply that was cut off or declined still exits with 0, and standard error says `stopped early`.

```bash
lang-api prompt openai:gpt-6-luna "Write a haiku about rain" > haiku.txt || echo "no reply"
```

## If it does not work

| Message | What to do |
|---|---|
| `provider "…" is not configured; is its API key set?` | Set the variable in the table above, in the same terminal |
| `model must be provider:model` | Add the provider, as in `openai:gpt-6-luna` |
| `API returned status 401` | The provider does not accept the key |
| `API returned status 404` | The provider has no such model, or your account cannot use it; see `lang-api models` |
| `API returned status 429` | You are over a limit, or out of credit. It has already been tried three times |
