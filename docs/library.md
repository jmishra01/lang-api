# Library guide

How to call models from a Rust program. For the details of a type, see the
[API reference](https://docs.rs/lang-api).

- [Set up](#set-up)
- [Hold a conversation](#hold-a-conversation)
- [Show a reply as it is written](#show-a-reply-as-it-is-written)
- [Let the model call your functions](#let-the-model-call-your-functions)
- [Read a reply into your own type](#read-a-reply-into-your-own-type)
- [Send images and files](#send-images-and-files)
- [Compare texts by meaning](#compare-texts-by-meaning)
- [Handle failures](#handle-failures)
- [Choose the providers yourself](#choose-the-providers-yourself)
- [Use what only one provider has](#use-what-only-one-provider-has)
- [Save a conversation](#save-a-conversation)

## Set up

```toml
[dependencies]
lang-api = "0.3"
tokio = { version = "1", features = ["full"] }
```

Set the key of at least one provider: `OPENAI_API_KEY`, `ANTHROPIC_API_KEY` or `GEMINI_API_KEY`. Then:

```rust,no_run
use lang_api::{Client, Request};

#[tokio::main]
async fn main() -> Result<(), lang_api::Error> {
    let client = Client::from_env();
    let request = Request::new("openai:gpt-6-luna")
        .system("You are a patient teacher.")
        .user("Why is the sky blue?")
        .max_output_tokens(2000);
    let response = client.send(&request).await?;
    println!("{}", response.text());
    println!("{} tokens in, {} out", response.usage.input_tokens, response.usage.output_tokens);
    Ok(())
}
```

A model is named `provider:model`, so changing provider means changing that string. Make one `Client`
and share it: it keeps its connections open.

Check `response.finish` when a partial answer would be a problem. `FinishReason::Length` means the reply
was cut off, and `FinishReason::Refusal` that the model declined. Many models reason before they answer, and that
counts towards `max_output_tokens`, so a low limit can leave no room for the answer.

## Hold a conversation

A provider remembers nothing between requests. Send the whole conversation each time, by adding the reply and
then the next question to the same request:

```rust,no_run
use lang_api::{Client, Error, Request};

async fn rivers(client: &Client) -> Result<(), Error> {
    let mut request = Request::new("openai:gpt-6-luna").user("Name a river in India.");
    let response = client.send(&request).await?;
    println!("{}", response.text());

    request = request.message(response.message).user("How long is it?");
    let response = client.send(&request).await?;
    println!("{}", response.text());
    Ok(())
}
```

Pass `response.message` on as it is, rather than building a message from its text. It also carries what the
provider needs back, such as its reasoning.

## Show a reply as it is written

`stream` gives the reply in pieces. The last event, `Event::Done`, has the same `Response` as `send` returns.

```rust,no_run
use lang_api::{Client, Error, Event, Request};

async fn show(client: &Client, request: &Request) -> Result<(), Error> {
    let mut stream = client.stream(request).await?;
    while let Some(event) = stream.next().await? {
        match event {
            Event::Text(text) => print!("{text}"),
            Event::Done(response) => println!("\n{:?}", response.usage),
            _ => {}
        }
    }
    Ok(())
}
```

Dropping the stream cancels the request.

Run it: [`chat.rs`](../crates/lang-api/examples/chat.rs) is a conversation in the terminal.

```bash
cargo run -p lang-api --example chat -- openai:gpt-6-luna
```

## Let the model call your functions

Describe a function as a `Tool`. When the model wants it called, the reply holds a `Part::ToolCall`; run the
function and send back what it returned.

```rust,no_run
use lang_api::{Client, Error, Message, Part, Request, Role, Tool};
use serde_json::json;

fn weather(arguments: &str) -> String {
    format!("Rain is on its way for {arguments}")
}

async fn umbrella(client: &Client) -> Result<String, Error> {
    let city = json!({
        "type": "object",
        "properties": { "city": { "type": "string" } },
        "required": ["city"]
    });
    let request = Request::new("openai:gpt-6-luna")
        .tool(Tool::new("weather", "Current weather in a city", city))
        .user("Do I need an umbrella in Pune?");
    let response = client.send(&request).await?;

    let mut results = Vec::new();
    for part in &response.message.content {
        if let Part::ToolCall { id, arguments, .. } = part {
            results.push(Part::ToolResult {
                call_id: id.clone(),
                content: weather(arguments),
                is_error: false,
            });
        }
    }
    if results.is_empty() {
        return Ok(response.text());
    }
    let request = request.message(response.message).message(Message::new(Role::User, results));
    Ok(client.send(&request).await?.text())
}
```

- The model writes the arguments. Check them as you would any input from outside.
- A reply can hold several calls. Each needs a result, all in one message.
- The model may call again after seeing a result, so real programs loop.
  [`tools.rs`](../crates/lang-api/examples/tools.rs) shows how.

[`lang-api-agent`](../crates/lang-api-agent/README.md) runs that loop for you, with limits on steps, tokens and cost, and
approval before a tool runs.

## Read a reply into your own type

With the `schemars` feature, `extract` asks for JSON in the shape of a type and gives you a value of it:

```toml
[dependencies]
lang-api = { version = "0.3", features = ["schemars"] }
schemars = "1"
serde = { version = "1", features = ["derive"] }
```

```rust,no_run
use lang_api::{Client, Error, Request};
use schemars::JsonSchema;
use serde::Deserialize;

#[derive(Deserialize, JsonSchema)]
struct Invoice {
    /// Who sent it.
    seller: String,
    total: f64,
    /// As YYYY-MM-DD, if the invoice says.
    due: Option<String>,
}

async fn read(client: &Client, text: &str) -> Result<Invoice, Error> {
    let request = Request::new("openai:gpt-6-luna").user(text);
    let (invoice, _response) = client.extract(&request).await?;
    Ok(invoice)
}
```

The model sees the comments on the fields, so use them to say what you want. A reply that does not fit is sent back
with the error, twice at most; `Client::extract_retries` changes that. The shape is checked, not the truth: a total can
still be wrong.

To write the JSON Schema yourself, use `Request::schema` and parse `response.text()`.
[`extract.rs`](../crates/lang-api/examples/extract.rs) is a whole program.

## Send images and files

A user message can hold several parts:

```rust,no_run
use lang_api::{Message, Part, Request, Role, Source};

fn compare() -> std::io::Result<Request> {
    let report = Part::File {
        source: Source::bytes("application/pdf", std::fs::read("report.pdf")?),
        name: Some("report.pdf".to_owned()),
    };
    let chart = Part::Image(Source::url("https://example.com/chart.png"));
    let question = Part::Text("Does the chart match the report?".to_owned());
    let message = Message::new(Role::User, vec![report, chart, question]);
    Ok(Request::new("openai:gpt-6-luna").message(message))
}
```

Bytes are sent again on every turn of a conversation. A URL has to be one that the provider can reach.

## Compare texts by meaning

`Client::embed` turns each text into a vector. Texts that mean similar things get vectors that point the same way,
which is how to search your own documents without matching words:

```rust,no_run
use lang_api::{Client, EmbedRequest};

#[tokio::main]
async fn main() -> Result<(), lang_api::Error> {
    let texts = ["How do I get my money back?", "Refunds take five days.", "We ship to Norway."];
    let request = EmbedRequest::new("openai:text-embedding-3-small").texts(texts);
    let vectors = Client::from_env().embed(&request).await?.vectors;

    for (text, vector) in texts.iter().zip(&vectors).skip(1) {
        println!("{:.2} {text}", closeness(&vectors[0], vector));
    }
    Ok(())
}

/// The cosine of the angle between them: 1 for the same direction.
fn closeness(a: &[f32], b: &[f32]) -> f32 {
    let dot = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f32>();
    dot(a, b) / (dot(a, a) * dot(b, b)).sqrt()
}
```

The vectors are in the order of the texts. Keep the model's name with those you store, since vectors of different models
cannot be compared. `EmbedRequest::dimensions` asks for shorter ones.

This works with OpenAI, and with Ollama, vLLM and others that speak its format. Anthropic has no embeddings, and
Gemini's are not supported yet: both return `Error::Unsupported`.

## Handle failures

Failures that are likely to pass are retried for you: a failed connection, a rate limit or a server error, twice. The
rest come back as an `Error`:

```rust,no_run
use lang_api::{Client, Error, Request};

async fn ask(client: &Client, request: &Request) {
    match client.send(request).await {
        Ok(response) => println!("{}", response.text()),
        // Another model may be able to do it.
        Err(Error::Unsupported(what)) => eprintln!("this provider cannot do that: {what}"),
        Err(Error::Api { status: 429, rate_limit, .. }) => eprintln!("wait {:?}", rate_limit.retry_after),
        Err(error) => eprintln!("{error}"),
    }
}
```

`Error::Unsupported` means that nothing was sent: `lang-api` never drops a setting silently. For example,
Anthropic takes no `temperature`.

A reply may take up to 10 minutes. To give up sooner, and to try more often:

```rust
use lang_api::Client;
use std::time::Duration;

let client = Client::from_env().timeout(Duration::from_secs(60)).max_retries(4);
```

## Choose the providers yourself

`Client::from_env` is a shortcut. To name the providers, or to take keys from somewhere else:

```rust
use lang_api::Client;
use lang_api::protocol::{Anthropic, OpenAiChat};

let key = "from your secret store";
let client = Client::new()
    .provider("anthropic", Anthropic, key)
    // Any server that speaks Chat Completions, such as Ollama or vLLM. This one needs no key.
    .provider_at("local", OpenAiChat::compatible(), "", "http://localhost:11434/v1");
```

Models are then `anthropic:<model>` and `local:<model>`.

### Models in Azure

An Azure resource serves OpenAI's format at an address of its own, and takes its key in a header of its own:

```rust
use lang_api::protocol::OpenAi;
use lang_api::{Auth, Client};

let url = "https://<resource>.openai.azure.com/openai/v1";
let client = Client::new().provider_with("azure", OpenAi, Auth::header("api-key", "<key>"), url);
```

Models are then `azure:<deployment>`, by the name you gave the deployment. `Client::from_env` does the same if
`AZURE_OPENAI_ENDPOINT` (`https://<resource>.openai.azure.com`) and `AZURE_OPENAI_API_KEY` are set. It also adds
`azure-chat`, for models that only have the Chat Completions API.

To log in with Microsoft Entra ID instead of a key, pass a function that returns a token. It is called before every
request, so have it keep the token until that is about to expire, as Microsoft's login libraries do:

```rust
use lang_api::protocol::OpenAi;
use lang_api::{Auth, Client};

async fn token() -> Result<String, std::io::Error> {
    Ok("from your login library, for https://ai.azure.com/.default".to_owned())
}

let url = "https://<resource>.openai.azure.com/openai/v1";
let client = Client::new().provider_with("azure", OpenAi, Auth::token(token), url);
```

### Models in Google Cloud

Vertex AI takes a Google Cloud login, which the `google-cloud` feature finds and renews:

```bash
cargo add lang-api --features google-cloud
```

```rust
use lang_api::protocol::Gemini;
use lang_api::{Auth, Client};

let url = "https://aiplatform.googleapis.com/v1/projects/<project>/locations/global";
let client = Client::new().provider_with("vertex", Gemini, Auth::google_cloud(), url);
```

Models are then `vertex:<model>`, for Gemini 3 and later. `Client::from_env` does the same if `GOOGLE_CLOUD_PROJECT` and
`GOOGLE_CLOUD_LOCATION` are set. The location is `global`, `us` or `eu`: Google does not offer this API in single regions.
The hosts of the last two are `aiplatform.us.rep.googleapis.com` and `aiplatform.eu.rep.googleapis.com`.

On your own machine, log in once with `gcloud auth application-default login`. In Google Cloud, the service account of the
machine is used. `GOOGLE_APPLICATION_CREDENTIALS` can name the file of a service account key. For a login from outside
Google Cloud without such a key (workload identity federation), pass a function of your own to `Auth::token`.

Claude models that Anthropic manages in Google Cloud work the same way, with the ID of your workspace there:

```rust
use lang_api::protocol::Anthropic;
use lang_api::{Auth, Client};

let url = "https://claude.googleapis.com/v1/projects/<project>/locations/global/workspaces/<workspace>/invoke/v1";
let client = Client::new().provider_with("claude", Anthropic, Auth::google_cloud(), url);
```

The Claude models that Google manages have an API of another form, which is not covered.

### Models in Amazon Bedrock

Bedrock serves each model through one or more APIs, and `Client::from_env` adds a provider for each that this library
speaks. It needs a [Bedrock key](https://docs.aws.amazon.com/bedrock/latest/userguide/api-keys.html) in
`AWS_BEARER_TOKEN_BEDROCK` and the region in `AWS_REGION` or `AWS_DEFAULT_REGION`:

| Provider | For | Address |
|---|---|---|
| `bedrock` | Models with the Responses API, such as OpenAI's | `https://bedrock-runtime.<region>.amazonaws.com/openai/v1` |
| `bedrock-chat` | Models with the Chat Completions API, such as GPT-OSS | the same |
| `bedrock-anthropic` | Claude 4.7 and later | `https://bedrock-runtime.<region>.amazonaws.com/anthropic/v1` |

Name a model as its [model card](https://docs.aws.amazon.com/bedrock/latest/userguide/model-cards.html) does, often with
the area that may serve it: `bedrock:us.openai.gpt-6-luna`, `bedrock-anthropic:global.anthropic.claude-haiku-5-5`. Models
that only have Bedrock's own Converse or Invoke API cannot be used. Claude there takes no images or files by URL, and no
fallback models.

To choose the key yourself:

```rust
use lang_api::{Auth, Client};

let client = Client::new().bedrock("us-east-1", Auth::key("<key>"));
```

An AWS login can take the place of a key, with the `aws` feature. It adds many dependencies, so it is off by default:

```bash
cargo add lang-api --features aws
```

```rust
use lang_api::{Auth, Client};

let client = Client::new().bedrock("us-east-1", Auth::aws("us-east-1"));
```

The login is found where AWS's own tools look: in `AWS_ACCESS_KEY_ID` and the variables that go with it, in the profiles
in `~/.aws`, and in the role of the machine or container in AWS. Short-lived keys are made from it and renewed. Beside the
permissions to use models, it needs `bedrock:CallWithBearerToken`. A login made with `aws login` is not found.

## Use what only one provider has

Fields of a provider's own go in `Request::extra`, which is added to the body as it is:

```rust
use lang_api::Request;

let request = Request::new("openai:gpt-6-luna").user("Hello").extra("store", false);
```

`response.raw` is the whole body of a reply, for what `Response` has no field for.

These work the same for every provider that can do them, and are `Error::Unsupported` for the others:
`Request::effort` (how hard to think), `Request::cache` (prompt caching) and `Request::fallback` (another model when
one declines).

## Save a conversation

With the `serde` feature, a `Message` can be written and read back, so `request.messages` can be kept as JSON. The model,
system prompt, tools and settings are not in it. Keep it as carefully as what was said in it: it holds everything,
attached files too.
