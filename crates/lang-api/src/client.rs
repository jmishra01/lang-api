use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use reqwest::RequestBuilder;
use serde_json::Value;

use crate::protocol::Protocol;
use crate::{Error, Request, Response};

/// Routes each request to the provider named in its model string.
#[derive(Clone, Default)]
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

impl Client {
    /// A client with no providers.
    pub fn new() -> Self {
        Self::default()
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

    pub async fn send(&self, request: &Request) -> Result<Response, Error> {
        let (name, model) = request
            .model
            .split_once(':')
            .filter(|(name, model)| !name.is_empty() && !model.is_empty())
            .ok_or_else(|| Error::InvalidModel(request.model.clone()))?;
        let provider = self.get(name)?;
        let body = provider.protocol.encode(model, request)?;
        let url = format!("{}{}", provider.base_url, provider.protocol.path());
        let reply = self.call(provider, self.http.post(url).json(&body)).await?;
        provider.protocol.decode(reply)
    }

    /// `GET /models` on one provider, returned as received.
    pub async fn list_models(&self, provider: &str) -> Result<Value, Error> {
        let provider = self.get(provider)?;
        let url = format!("{}/models", provider.base_url);
        self.call(provider, self.http.get(url)).await
    }

    fn get(&self, name: &str) -> Result<&Provider, Error> {
        self.providers
            .get(name)
            .ok_or_else(|| Error::UnknownProvider(name.to_owned()))
    }

    async fn call(&self, provider: &Provider, mut request: RequestBuilder) -> Result<Value, Error> {
        for (name, value) in provider.protocol.headers() {
            request = request.header(*name, *value);
        }
        let response = request
            .bearer_auth(&provider.api_key)
            .timeout(Duration::from_secs(600))
            .send()
            .await?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await?;
            return Err(Error::Api {
                status: status.as_u16(),
                body,
            });
        }
        Ok(response.json().await?)
    }
}

#[cfg(any(feature = "openai", feature = "anthropic"))]
fn env_key(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|key| !key.is_empty())
}
