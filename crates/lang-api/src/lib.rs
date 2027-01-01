//! One API for many LLM providers.
//!
//! A [`Request`] and a [`Response`] mean the same thing for every provider. Each provider is a
//! [`Protocol`](protocol::Protocol): a pure translation between those types and a wire format.
//!
//! ```no_run
//! # async fn run() -> Result<(), lang_api::Error> {
//! use lang_api::{Client, Request};
//!
//! let client = Client::from_env();
//! let response = client.send(&Request::new("anthropic:claude-opus-5-6").user("Hello")).await?;
//! println!("{}", response.text());
//! # Ok(())
//! # }
//! ```
//!
//! A user message can also carry images and files:
//!
//! ```
//! use lang_api::{Message, Part, Request, Role, Source};
//!
//! let picture = Part::Image(Source::url("https://example.com/cat.png"));
//! let question = Part::Text("What is this?".into());
//! let request = Request::new("openai:gpt-6-luna").message(Message::new(Role::User, vec![picture, question]));
//! ```
//!
//! With the `schemars` feature, `Client::extract` reads a reply into your own type.
//!
//! [`Client::stream`] returns the same reply as [`Event`]s while it is generated.
//!
//! [`Client::embed`] turns texts into vectors, for search by meaning.
//!
//! Failed requests are retried; see [`Client::max_retries`] and [`Client::timeout`].

pub mod protocol;

mod auth;
#[cfg(feature = "aws")]
mod aws;
mod client;
mod embed;
mod error;
#[cfg(feature = "schemars")]
mod extract;
mod retry;
mod sse;
mod stream;
mod types;

pub use auth::Auth;
pub use client::Client;
pub use embed::{EmbedRequest, Embeddings};
pub use error::{Error, HttpError};
pub use stream::{Event, EventStream};
pub use types::{
    Cache, Effort, Fallback, FinishReason, Message, Part, RateLimit, Replay, Request, Response, Role, Source, Tool,
    Usage,
};

/// Compiles the code in the guide and the README. One sample needs the `schemars` feature.
#[cfg(all(doctest, feature = "schemars"))]
#[doc = include_str!("../../../docs/library.md")]
#[doc = include_str!("../../../README.md")]
struct Guide;
