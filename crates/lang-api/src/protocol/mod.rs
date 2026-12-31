//! Wire formats. A protocol only translates; [`Client`](crate::Client) does the HTTP.

use serde_json::{Map, Value};

#[cfg(feature = "openai")]
use crate::{Effort, Source};
use crate::{EmbedRequest, Embeddings, Error, Event, RateLimit, Request, Response};

#[cfg(feature = "anthropic")]
mod anthropic;
#[cfg(feature = "anthropic")]
mod anthropic_server;
#[cfg(feature = "gemini")]
mod gemini;
#[cfg(feature = "gemini")]
mod gemini_interactions_server;
#[cfg(feature = "gemini")]
mod gemini_server;
#[cfg(feature = "openai")]
mod openai;
#[cfg(feature = "openai")]
mod openai_chat;
#[cfg(feature = "openai")]
mod openai_chat_server;
#[cfg(feature = "openai")]
mod openai_embed;
#[cfg(feature = "openai")]
mod openai_server;
#[cfg(any(feature = "openai", feature = "anthropic", feature = "gemini"))]
mod reverse;

#[cfg(feature = "anthropic")]
pub use anthropic::Anthropic;
#[cfg(feature = "gemini")]
pub use gemini::Gemini;
#[cfg(feature = "gemini")]
pub use gemini_server::GenerateContent;
#[cfg(feature = "openai")]
pub use openai::OpenAi;
#[cfg(feature = "openai")]
pub use openai_chat::OpenAiChat;

/// A wire format as a server that accepts its requests needs it. `OpenAi`, `OpenAiChat`,
/// `Anthropic` and `Gemini` are also [`Protocol`]s; `GenerateContent` is only this.
pub trait ServerProtocol: Send + Sync {
    /// The [`Protocol::name`] of the providers that speak this format, so that a server knows
    /// when it can pass on [`Incoming::untranslated`].
    fn format(&self) -> &'static str;

    /// Reads a request body. The model string is taken as it is.
    ///
    /// # Errors
    ///
    /// [`Error::Unsupported`] for content that [`Request`] cannot hold, and [`Error::Decode`] for
    /// a body of the wrong shape. Top-level fields it cannot hold are in
    /// [`Incoming::untranslated`] instead.
    fn decode_request(&self, body: Value) -> Result<Incoming, Error>;

    /// Builds the body of a whole reply. Items only the provider that answered understands, such
    /// as reasoning, have no place in it.
    fn encode_response(&self, response: &Response) -> Result<Value, Error>;

    /// State for encoding one streamed reply.
    fn stream_encoder(&self, incoming: &Incoming) -> Box<dyn StreamEncoder>;
}

/// Turns [`Event`]s into the data of server-sent events. The server frames them, and writes any
/// end marker the format has.
pub trait StreamEncoder: Send {
    fn push(&mut self, event: &Event) -> Result<Vec<Value>, Error>;
}

/// A decoded request.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Incoming {
    pub request: Request,
    /// Whether the reply should be streamed.
    pub stream: bool,
    /// Whether a streamed reply should end with the usage.
    pub include_usage: bool,
    /// Top-level fields that [`Request`] has no place for. A server must not ignore them: move
    /// them to [`Request::extra`] if the provider speaks this protocol, and refuse the request
    /// otherwise.
    pub untranslated: Map<String, Value>,
    /// Top-level fields as they arrived, holding settings that [`Request`] has no place for but
    /// that do not change the reply, such as Anthropic's cache breakpoints on blocks or OpenAI's
    /// `store: false`. A server
    /// should move them to [`Request::extra`] if the provider speaks this protocol, where they
    /// replace the translated fields, and can ignore them otherwise.
    pub verbatim: Map<String, Value>,
}

impl Incoming {
    /// A request for a whole reply, with every field translated.
    pub fn new(request: Request) -> Self {
        Self {
            request,
            stream: false,
            include_usage: false,
            untranslated: Map::new(),
            verbatim: Map::new(),
        }
    }
}

pub trait Protocol: Send + Sync {
    /// Identifies the wire format, so replayed items only go back where they came from.
    fn name(&self) -> &'static str;

    fn default_base_url(&self) -> &'static str;

    /// Path of the generation endpoint, relative to the base URL.
    fn path(&self) -> &'static str;

    /// Fixed headers. The client adds the API key, as [`Protocol::api_key_header`] says.
    fn headers(&self) -> &'static [(&'static str, &'static str)] {
        &[]
    }

    /// Headers that only some request bodies need.
    fn body_headers(&self, _body: &Value) -> &'static [(&'static str, &'static str)] {
        &[]
    }

    /// The header that takes the API key as it is, for providers that do not use a bearer token.
    fn api_key_header(&self) -> Option<&'static str> {
        None
    }

    /// Reads the provider's rate-limit headers. `header` returns one as a number.
    ///
    /// [`RateLimit::retry_after`] is a standard header, so the client fills that in.
    fn rate_limit(&self, _header: &dyn Fn(&str) -> Option<u64>) -> RateLimit {
        RateLimit::default()
    }

    /// Builds the request body. `model` is the model string without the provider prefix.
    fn encode(&self, model: &str, request: &Request) -> Result<Value, Error>;

    fn decode(&self, body: Value) -> Result<Response, Error>;

    /// Builds the body of a streamed request.
    fn encode_stream(&self, model: &str, request: &Request) -> Result<Value, Error> {
        let mut body = self.encode(model, request)?;
        body["stream"] = Value::Bool(true);
        Ok(body)
    }

    /// State for decoding one streamed reply.
    fn stream_decoder(&self) -> Box<dyn StreamDecoder>;

    /// How the provider makes embeddings, if it does.
    fn embeddings(&self) -> Option<&dyn EmbedProtocol> {
        None
    }
}

/// The part of a wire format that turns texts into vectors.
pub trait EmbedProtocol: Send + Sync {
    /// Path of the endpoint, relative to the base URL. Some providers put the model in it.
    fn path(&self, model: &str) -> String;

    /// Builds the request body. `model` is the model string without the provider prefix.
    fn encode(&self, model: &str, request: &EmbedRequest) -> Result<Value, Error>;

    /// Reads the reply, with the vectors in the order of the texts.
    fn decode(&self, body: Value) -> Result<Embeddings, Error>;
}

/// Turns the events of one streamed reply into [`Event`]s.
pub trait StreamDecoder: Send {
    /// Takes the data of one server-sent event. The reply is complete once this returns [`Event::Done`].
    fn push(&mut self, data: Value) -> Result<Vec<Event>, Error>;

    /// Called at the `[DONE]` marker, for formats that only end their reply there.
    fn end(&mut self) -> Result<Vec<Event>, Error> {
        Ok(Vec::new())
    }
}

/// Both OpenAI APIs, and many compatible servers, send these.
#[cfg(feature = "openai")]
fn openai_rate_limit(header: &dyn Fn(&str) -> Option<u64>) -> RateLimit {
    RateLimit {
        requests_limit: header("x-ratelimit-limit-requests"),
        requests_remaining: header("x-ratelimit-remaining-requests"),
        tokens_limit: header("x-ratelimit-limit-tokens"),
        tokens_remaining: header("x-ratelimit-remaining-tokens"),
        retry_after: None,
    }
}

#[cfg(any(feature = "openai", feature = "anthropic", feature = "gemini"))]
fn index(value: &Value, key: &str) -> Result<usize, Error> {
    value[key]
        .as_u64()
        .and_then(|index| usize::try_from(index).ok())
        .ok_or_else(|| Error::Decode(format!("missing number field {key:?}")))
}

#[cfg(any(feature = "openai", feature = "anthropic", feature = "gemini"))]
fn string(value: &Value, key: &str) -> Result<String, Error> {
    value[key]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| Error::Decode(format!("missing string field {key:?}")))
}

#[cfg(any(feature = "openai", feature = "anthropic", feature = "gemini"))]
fn array<'a>(value: &'a Value, key: &str) -> Result<&'a Vec<Value>, Error> {
    value[key]
        .as_array()
        .ok_or_else(|| Error::Decode(format!("missing array field {key:?}")))
}

#[cfg(any(feature = "openai", feature = "anthropic", feature = "gemini"))]
fn base64(data: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(data)
}

/// The form OpenAI takes content in.
#[cfg(feature = "openai")]
fn data_url(media_type: &str, data: &[u8]) -> String {
    format!("data:{media_type};base64,{}", base64(data))
}

/// OpenAI wants a name with a file's data.
#[cfg(feature = "openai")]
fn file_name(name: Option<&str>, media_type: &str) -> String {
    let extension = match media_type {
        "application/pdf" => "pdf",
        _ => "txt",
    };
    name.map_or_else(|| format!("file.{extension}"), str::to_owned)
}

/// OpenAI's name for a level, which is the widest set.
#[cfg(feature = "openai")]
fn openai_effort(effort: Effort) -> &'static str {
    match effort {
        Effort::Off => "none",
        Effort::Minimal => "minimal",
        Effort::Low => "low",
        Effort::Medium => "medium",
        Effort::High => "high",
        Effort::XHigh => "xhigh",
        Effort::Max => "max",
    }
}

/// The reverse of [`data_url`]. `None` is an ordinary URL.
#[cfg(feature = "openai")]
fn parse_data_url(url: &str) -> Result<Option<Source>, Error> {
    use base64::Engine as _;

    let Some(rest) = url.strip_prefix("data:") else {
        return Ok(None);
    };
    let (media_type, data) = rest
        .split_once(";base64,")
        .ok_or_else(|| Error::Unsupported("a data URL that is not base64".to_owned()))?;
    let data = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|error| Error::Decode(format!("data URL: {error}")))?;
    Ok(Some(Source::bytes(media_type, data)))
}

#[cfg(feature = "openai")]
fn parse_effort(level: &str) -> Result<Effort, Error> {
    [
        Effort::Off,
        Effort::Minimal,
        Effort::Low,
        Effort::Medium,
        Effort::High,
        Effort::XHigh,
        Effort::Max,
    ]
    .into_iter()
    .find(|&effort| openai_effort(effort) == level)
    .ok_or_else(|| Error::Decode(format!("unknown reasoning effort {level:?}")))
}
