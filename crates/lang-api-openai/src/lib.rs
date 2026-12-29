//! OpenAI adapter for [`lang-api`](https://crates.io/crates/lang-api).
//!
//! This is an early release: it covers model listing and non-streaming calls to the Responses API.
//!
//! ```no_run
//! # async fn run() -> Result<(), lang_api_openai::Error> {
//! let client = lang_api_openai::Client::from_env()?;
//! let response = client
//!     .create_response(&serde_json::json!({ "model": lang_api_openai::models::GPT_4O_MINI, "input": "Hi" }))
//!     .await?;
//! println!("{response}");
//! # Ok(())
//! # }
//! ```

pub mod debug;
pub mod models;

mod client;
mod error;

pub use client::{Client, DEFAULT_BASE_URL};
pub use error::Error;
