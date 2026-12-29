//! Wire formats. A protocol only translates; [`Client`](crate::Client) does the HTTP.

use serde_json::Value;

#[cfg(feature = "openai")]
use crate::Effort;
use crate::{Error, Event, RateLimit, Request, Response};

#[cfg(feature = "anthropic")]
mod anthropic;
#[cfg(feature = "gemini")]
mod gemini;
#[cfg(feature = "openai")]
mod openai;
#[cfg(feature = "openai")]
mod openai_chat;

#[cfg(feature = "anthropic")]
pub use anthropic::Anthropic;
#[cfg(feature = "gemini")]
pub use gemini::Gemini;
#[cfg(feature = "openai")]
pub use openai::OpenAi;
#[cfg(feature = "openai")]
pub use openai_chat::OpenAiChat;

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
