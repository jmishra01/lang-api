use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use reqwest::RequestBuilder;
use serde_json::Value;

use crate::protocol::Protocol;
use crate::{Error, EventStream, Request, Response};

/// Routes each request to the provider named in its model string.
#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    providers: HashMap<String, Provider>,
}

#[derive(Clone)]
struct Provider {
    protocol: Arc<dyn Protocol>,
    api_key: String,
    base_url: String,
}

/// Longest wait for a whole reply, or for the next piece of a streamed one.
const TIMEOUT: Duration = Duration::from_secs(600);

impl Default for Client {
    fn default() -> Self {
        Self::new()
    }
}

impl Client {
    /// A client with no providers.
    ///
    /// # Panics
    ///
    /// If the HTTP client cannot be set up, as `reqwest::Client::new` does.
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .read_timeout(TIMEOUT)
            .build()
            .expect("HTTP client setup");
        Self {
            http,
            providers: HashMap::new(),
        }
    }

    /// Adds `openai` and `anthropic` for whichever of `OPENAI_API_KEY` and `ANTHROPIC_API_KEY` is set.
    pub fn from_env() -> Self {
        #[allow(unused_mut)]
        let mut client = Self::new();
        #[cfg(feature = "openai")]
        if let Some(key) = env_key("OPENAI_API_KEY") {
            client = client.provider("openai", crate::protocol::OpenAi, key);
        }
        #[cfg(feature = "anthropic")]
        if let Some(key) = env_key("ANTHROPIC_API_KEY") {
            client = client.provider("anthropic", crate::protocol::Anthropic, key);
        }
        client
    }

    /// Adds or replaces a provider, served from the protocol's default URL.
    pub fn provider(
        self,
        name: impl Into<String>,
        protocol: impl Protocol + 'static,
        api_key: impl Into<String>,
    ) -> Self {
        let base_url = protocol.default_base_url();
        self.provider_at(name, protocol, api_key, base_url)
    }

    /// Adds a provider served from another URL, such as a proxy or a compatible server.
    pub fn provider_at(
        mut self,
        name: impl Into<String>,
        protocol: impl Protocol + 'static,
        api_key: impl Into<String>,
        base_url: impl Into<String>,
    ) -> Self {
        let provider = Provider {
            protocol: Arc::new(protocol),
            api_key: api_key.into(),
            base_url: base_url.into().trim_end_matches('/').to_owned(),
        };
        self.providers.insert(name.into(), provider);
        self
    }

    /// Sends a request and waits for the whole reply.
    pub async fn send(&self, request: &Request) -> Result<Response, Error> {
        let (provider, model) = self.route(request)?;
        let body = provider.protocol.encode(model, request)?;
        let reply = self.call(provider, self.post(provider, &body).timeout(TIMEOUT)).await?;
        provider.protocol.decode(reply.json().await?)
    }

    /// Sends a request and returns the reply as it is generated.
    pub async fn stream(&self, request: &Request) -> Result<EventStream, Error> {
        let (provider, model) = self.route(request)?;
        let body = provider.protocol.encode_stream(model, request)?;
        // No overall timeout: a long reply is fine as long as it keeps arriving.
        let reply = self.call(provider, self.post(provider, &body)).await?;
        Ok(EventStream::new(reply, provider.protocol.stream_decoder()))
    }

    fn route<'a>(&'a self, request: &'a Request) -> Result<(&'a Provider, &'a str), Error> {
        let (name, model) = request
            .model
            .split_once(':')
            .filter(|(name, model)| !name.is_empty() && !model.is_empty())
            .ok_or_else(|| Error::InvalidModel(request.model.clone()))?;
        Ok((self.get(name)?, model))
    }

    fn post(&self, provider: &Provider, body: &Value) -> RequestBuilder {
        let url = format!("{}{}", provider.base_url, provider.protocol.path());
        self.http.post(url).json(body)
    }

    /// `GET /models` on one provider, returned as received.
    pub async fn list_models(&self, provider: &str) -> Result<Value, Error> {
        let provider = self.get(provider)?;
        let url = format!("{}/models", provider.base_url);
        let reply = self.call(provider, self.http.get(url).timeout(TIMEOUT)).await?;
        Ok(reply.json().await?)
    }

    fn get(&self, name: &str) -> Result<&Provider, Error> {
        self.providers
            .get(name)
            .ok_or_else(|| Error::UnknownProvider(name.to_owned()))
    }

    async fn call(&self, provider: &Provider, mut request: RequestBuilder) -> Result<reqwest::Response, Error> {
        for (name, value) in provider.protocol.headers() {
            request = request.header(*name, *value);
        }
        let response = request.bearer_auth(&provider.api_key).send().await?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await?;
            return Err(Error::Api {
                status: status.as_u16(),
                body,
            });
        }
        Ok(response)
    }
}

#[cfg(any(feature = "openai", feature = "anthropic"))]
fn env_key(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|key| !key.is_empty())
}
