//! One API for many LLM providers.
//!
//! This is an early release. Only OpenAI is available, re-exported as [`openai`].
//! See the [roadmap](https://github.com/jmishra01/lang-api/blob/main/ROADMAP.md) for what comes next.

#[cfg(feature = "openai")]
pub use lang_api_openai as openai;
