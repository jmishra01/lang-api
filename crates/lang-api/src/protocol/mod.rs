//! Wire formats. A protocol only translates; [`Client`](crate::Client) does the HTTP.

use serde_json::Value;

use crate::{Error, Request, Response};

#[cfg(feature = "anthropic")]
mod anthropic;
#[cfg(feature = "openai")]
mod openai;

#[cfg(feature = "anthropic")]
pub use anthropic::Anthropic;
#[cfg(feature = "openai")]
pub use openai::OpenAi;

pub trait Protocol: Send + Sync {
    /// Identifies the wire format, so replayed items only go back where they came from.
    fn name(&self) -> &'static str;

    fn default_base_url(&self) -> &'static str;

    /// Path of the generation endpoint, relative to the base URL.
    fn path(&self) -> &'static str;

    /// Fixed headers. The client adds the API key as a bearer token.
    fn headers(&self) -> &'static [(&'static str, &'static str)] {
        &[]
    }

    /// Builds the request body. `model` is the model string without the provider prefix.
    fn encode(&self, model: &str, request: &Request) -> Result<Value, Error>;

    fn decode(&self, body: Value) -> Result<Response, Error>;
}

#[cfg(any(feature = "openai", feature = "anthropic"))]
fn string(value: &Value, key: &str) -> Result<String, Error> {
    value[key]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| Error::Decode(format!("missing string field {key:?}")))
}

#[cfg(any(feature = "openai", feature = "anthropic"))]
fn array<'a>(value: &'a Value, key: &str) -> Result<&'a Vec<Value>, Error> {
    value[key]
        .as_array()
        .ok_or_else(|| Error::Decode(format!("missing array field {key:?}")))
}
