use serde_json::{Map, Value};

use crate::{RateLimit, Usage};

/// Texts to turn into vectors, which are close to each other when the texts mean similar things.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct EmbedRequest {
    /// `provider:model`, for example `openai:text-embedding-3-small`.
    pub model: String,
    /// How many texts one request takes, and how long each may be, is up to the model.
    pub input: Vec<String>,
    /// The length of the vectors, for models that can shorten them. Unset leaves the model's own.
    pub dimensions: Option<u32>,
    /// Provider-specific fields, merged into the body last. They override generated fields.
    pub extra: Map<String, Value>,
}

impl EmbedRequest {
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            ..Self::default()
        }
    }

    /// Adds one text.
    pub fn text(mut self, text: impl Into<String>) -> Self {
        self.input.push(text.into());
        self
    }

    /// Adds several texts.
    pub fn texts(mut self, texts: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.input.extend(texts.into_iter().map(Into::into));
        self
    }

    pub fn dimensions(mut self, dimensions: u32) -> Self {
        self.dimensions = Some(dimensions);
        self
    }

    /// Sets one of the [`EmbedRequest::extra`] fields.
    pub fn extra(mut self, field: impl Into<String>, value: impl Into<Value>) -> Self {
        self.extra.insert(field.into(), value.into());
        self
    }
}

/// The reply to an [`EmbedRequest`].
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Embeddings {
    /// The model that answered, as the provider names it. Vectors of different models cannot be
    /// compared.
    pub model: String,
    /// One for each text, in the order of [`EmbedRequest::input`].
    pub vectors: Vec<Vec<f32>>,
    /// Only input tokens are used.
    pub usage: Usage,
    /// What the provider's headers said about your limits. [`Client`](crate::Client) fills it in.
    pub rate_limit: RateLimit,
}

impl Embeddings {
    /// A reply with no usage or rate limit, for a protocol to fill in.
    pub fn new(model: impl Into<String>, vectors: Vec<Vec<f32>>) -> Self {
        Self {
            model: model.into(),
            vectors,
            usage: Usage::default(),
            rate_limit: RateLimit::default(),
        }
    }
}
