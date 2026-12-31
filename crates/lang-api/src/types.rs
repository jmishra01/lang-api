use std::borrow::Cow;
use std::fmt;
use std::time::Duration;

use serde_json::{Map, Value};

/// A request that any provider can be asked to serve.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct Request {
    /// `provider:model`, for example `openai:gpt-4o-mini`.
    pub model: String,
    pub system: Option<String>,
    pub messages: Vec<Message>,
    pub max_output_tokens: Option<u32>,
    /// Providers that no longer accept it return [`Error::Unsupported`](crate::Error::Unsupported).
    pub temperature: Option<f32>,
    pub tools: Vec<Tool>,
    /// How hard the model should think before answering. Unset leaves the model's default.
    pub effort: Option<Effort>,
    /// JSON Schema that the reply's text must follow. Check [`Response::finish`] before parsing it:
    /// a refusal or a reply cut off at the output limit need not match.
    ///
    /// What a schema may contain differs between providers. For all of them to take it, make the
    /// root an object, and give every object `additionalProperties: false` and all of its
    /// properties in `required`.
    pub schema: Option<Value>,
    /// Which model the provider should ask when the requested one declines. Only Anthropic can
    /// express this. [`Response::model`] says which model answered.
    pub fallback: Option<Fallback>,
    /// Whether to cache the prompt for later requests that start the same way. Unset leaves the
    /// provider's default, which for Anthropic is not to.
    pub cache: Option<Cache>,
    /// Provider-specific fields, merged into the body last. They override generated fields.
    pub extra: Map<String, Value>,
}

impl Request {
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            ..Self::default()
        }
    }

    pub fn system(mut self, system: impl Into<String>) -> Self {
        self.system = Some(system.into());
        self
    }

    pub fn user(self, text: impl Into<String>) -> Self {
        self.message(Message::user(text))
    }

    /// Appends a turn. Pass `response.message` to continue a conversation.
    pub fn message(mut self, message: Message) -> Self {
        self.messages.push(message);
        self
    }

    pub fn max_output_tokens(mut self, tokens: u32) -> Self {
        self.max_output_tokens = Some(tokens);
        self
    }

    pub fn temperature(mut self, temperature: f32) -> Self {
        self.temperature = Some(temperature);
        self
    }

    /// Sets one of the [`Request::extra`] fields.
    pub fn extra(mut self, field: impl Into<String>, value: impl Into<Value>) -> Self {
        self.extra.insert(field.into(), value.into());
        self
    }

    pub fn effort(mut self, effort: Effort) -> Self {
        self.effort = Some(effort);
        self
    }

    pub fn schema(mut self, schema: Value) -> Self {
        self.schema = Some(schema);
        self
    }

    pub fn fallback(mut self, fallback: Fallback) -> Self {
        self.fallback = Some(fallback);
        self
    }

    pub fn cache(mut self, cache: Cache) -> Self {
        self.cache = Some(cache);
        self
    }

    pub fn tool(mut self, tool: Tool) -> Self {
        self.tools.push(tool);
        self
    }
}

/// How much reasoning to spend. More is slower and costs more output tokens.
///
/// Models take only some of these. A level the protocol cannot express is
/// [`Error::Unsupported`](crate::Error::Unsupported); one that the model does not take is an
/// error from the API.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Effort {
    /// No reasoning. Gemini cannot express this.
    Off,
    /// Anthropic has no such level.
    Minimal,
    Low,
    Medium,
    High,
    XHigh,
    /// Gemini has no such level.
    Max,
}

/// Other models to try, on the provider's side, when a model declines to answer. It is not for
/// errors such as rate limits. Which models take it, and which may stand in for which, is up to
/// the provider.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Fallback {
    /// The provider picks, by why the request was declined.
    Default,
    /// These models in order, named without the provider prefix.
    Models(Vec<String>),
}

/// Prompt caching. A provider reuses a cached start of a prompt for less than it charges to read
/// it again; [`Usage::cached_input_tokens`] says how much was reused.
///
/// Providers only cache prompts above a minimum length, some thousands of tokens or fewer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Cache {
    /// Do not write to the cache. OpenAI cannot express this. Gemini may still read from it.
    Off,
    /// Cache for as long as the provider does by default. OpenAI and Gemini do this unasked.
    /// Anthropic charges more for the request that writes the cache.
    On,
    /// Cache for an hour, which only Anthropic can express. It charges still more to write.
    Hour,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum Role {
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct Message {
    pub role: Role,
    pub content: Vec<Part>,
    /// The provider's own form of an assistant turn. When present and the next request uses the
    /// same protocol, it is sent back unchanged instead of `content`, so reasoning blocks and other
    /// provider-only items survive. Set it to `None` if you edit `content`.
    #[cfg_attr(feature = "serde", serde(default, skip_serializing_if = "Option::is_none"))]
    pub replay: Option<Replay>,
}

impl Message {
    pub fn user(text: impl Into<String>) -> Self {
        Self::new(Role::User, vec![Part::Text(text.into())])
    }

    pub fn assistant(text: impl Into<String>) -> Self {
        Self::new(Role::Assistant, vec![Part::Text(text.into())])
    }

    /// The answer to a [`Part::ToolCall`].
    pub fn tool_result(call_id: impl Into<String>, content: impl Into<String>) -> Self {
        let result = Part::ToolResult {
            call_id: call_id.into(),
            content: content.into(),
            is_error: false,
        };
        Self::new(Role::User, vec![result])
    }

    pub fn new(role: Role, content: Vec<Part>) -> Self {
        Self {
            role,
            content,
            replay: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct Replay {
    /// [`Protocol::name`](crate::protocol::Protocol::name) of the protocol that produced the items.
    pub protocol: Cow<'static, str>,
    pub items: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[non_exhaustive]
pub enum Part {
    Text(String),
    ToolCall {
        id: String,
        name: String,
        /// JSON text. It can be incomplete if the reply was cut off.
        arguments: String,
    },
    /// An image for the model to see. Only user messages can carry one.
    Image(Source),
    /// A document, such as a PDF. Only user messages can carry one. Which types are read, and
    /// whether a URL works, depends on the provider.
    File {
        source: Source,
        /// What to call it. Gemini has no field for this, nor OpenAI Responses for a URL.
        name: Option<String>,
    },
    ToolResult {
        call_id: String,
        content: String,
        /// OpenAI has no field for this, so there the content has to say that the call failed.
        is_error: bool,
    },
}

/// Where the content of a [`Part::Image`] or [`Part::File`] comes from.
#[derive(Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[non_exhaustive]
pub enum Source {
    /// The content itself. It is sent with the request, again on every turn.
    Bytes {
        /// For example `image/png` or `application/pdf`.
        media_type: String,
        /// Serialized as base64.
        #[cfg_attr(feature = "serde", serde(with = "base64_bytes"))]
        data: Vec<u8>,
    },
    /// An address the provider fetches.
    Url {
        url: String,
        /// Only Gemini takes this; the others work it out from the reply to the fetch.
        media_type: Option<String>,
    },
}

impl Replay {
    pub fn new(protocol: impl Into<Cow<'static, str>>, items: Vec<Value>) -> Self {
        Self {
            protocol: protocol.into(),
            items,
        }
    }
}

impl Source {
    pub fn bytes(media_type: impl Into<String>, data: impl Into<Vec<u8>>) -> Self {
        Self::Bytes {
            media_type: media_type.into(),
            data: data.into(),
        }
    }

    pub fn url(url: impl Into<String>) -> Self {
        Self::Url {
            url: url.into(),
            media_type: None,
        }
    }
}

/// Shows the size of the data, not the data, which can run to megabytes.
impl fmt::Debug for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bytes { media_type, data } => f
                .debug_struct("Bytes")
                .field("media_type", media_type)
                .field("len", &data.len())
                .finish(),
            Self::Url { url, media_type } => f
                .debug_struct("Url")
                .field("url", url)
                .field("media_type", media_type)
                .finish(),
        }
    }
}

/// A function the model may call.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Tool {
    pub name: String,
    pub description: String,
    /// JSON Schema of the arguments.
    pub parameters: Value,
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Response {
    pub id: String,
    /// The model that answered, as the provider names it.
    pub model: String,
    pub message: Message,
    pub finish: FinishReason,
    pub usage: Usage,
    /// What the provider's headers said about your limits. [`Client`](crate::Client) fills it in.
    pub rate_limit: RateLimit,
    /// The full body as received.
    pub raw: Value,
}

impl Tool {
    /// `parameters` is the JSON Schema of the arguments.
    pub fn new(name: impl Into<String>, description: impl Into<String>, parameters: Value) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            parameters,
        }
    }
}

impl Response {
    /// A reply with no usage, rate limit or raw body, for a protocol to fill in.
    pub fn new(id: impl Into<String>, model: impl Into<String>, message: Message, finish: FinishReason) -> Self {
        Self {
            id: id.into(),
            model: model.into(),
            message,
            finish,
            usage: Usage::default(),
            rate_limit: RateLimit::default(),
            raw: Value::Null,
        }
    }

    /// All text parts joined.
    pub fn text(&self) -> String {
        self.message
            .content
            .iter()
            .filter_map(|part| match part {
                Part::Text(text) => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum FinishReason {
    Stop,
    /// Output or context limit reached.
    Length,
    ToolCalls,
    Refusal,
    Other(String),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
// Usage saved before a field was added can still be read.
#[cfg_attr(feature = "serde", serde(default))]
#[non_exhaustive]
pub struct Usage {
    /// All input tokens, those read from or written to a cache included.
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_input_tokens: u64,
    /// Input tokens written to the provider's cache, which Anthropic and OpenAI charge more for.
    /// Gemini does not report them.
    pub cache_write_tokens: u64,
    /// Those of [`Usage::cache_write_tokens`] that are kept for longer, which cost more still:
    /// an hour at Anthropic, 12 hours at OpenAI.
    pub cache_write_hour_tokens: u64,
}

impl std::ops::AddAssign for Usage {
    fn add_assign(&mut self, other: Self) {
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        self.cached_input_tokens += other.cached_input_tokens;
        self.cache_write_tokens += other.cache_write_tokens;
        self.cache_write_hour_tokens += other.cache_write_hour_tokens;
    }
}

/// Limits reported in a reply's headers. A field is `None` if the provider did not send it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct RateLimit {
    pub requests_limit: Option<u64>,
    pub requests_remaining: Option<u64>,
    pub tokens_limit: Option<u64>,
    pub tokens_remaining: Option<u64>,
    /// How long the provider asked callers to wait before trying again.
    pub retry_after: Option<Duration>,
}

#[cfg(feature = "serde")]
mod base64_bytes {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub(super) fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(bytes))
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(deserializer)?;
        STANDARD.decode(text).map_err(D::Error::custom)
    }
}
