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
//! [`Client::stream`] returns the same reply as [`Event`]s while it is generated.
//!
//! Failed requests are retried; see [`Client::max_retries`] and [`Client::timeout`].

pub mod debug;
pub mod protocol;

mod client;
mod error;
mod retry;
mod sse;
mod stream;
mod types;

pub use client::Client;
pub use error::Error;
pub use stream::{Event, EventStream};
pub use types::{FinishReason, Message, Part, RateLimit, Replay, Request, Response, Role, Tool, Usage};
