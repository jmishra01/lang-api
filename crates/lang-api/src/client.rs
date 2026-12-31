use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use reqwest::RequestBuilder;
use reqwest::header::{HeaderMap, HeaderValue};
use serde_json::Value;

use crate::protocol::Protocol;
use crate::retry;
use crate::{EmbedRequest, Embeddings, Error, EventStream, RateLimit, Request, Response};

/// Routes each request to the provider named in its model string.
#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    providers: HashMap<String, Provider>,
    timeout: Duration,
    max_retries: u32,
    #[cfg(feature = "schemars")]
    pub(crate) extract_retries: u32,
}

#[derive(Clone)]
struct Provider {
    protocol: Arc<dyn Protocol>,
    api_key: String,
    base_url: String,
}

const TIMEOUT: Duration = Duration::from_secs(600);
const MAX_RETRIES: u32 = 2;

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
        Self {
            http: http(TIMEOUT),
            providers: HashMap::new(),
            timeout: TIMEOUT,
            max_retries: MAX_RETRIES,
            #[cfg(feature = "schemars")]
            extract_retries: 2,
        }
    }

    /// Longest wait for each attempt at a whole reply, or for the next piece of a streamed one.
    /// The default is 10 minutes.
    ///
    /// # Panics
    ///
    /// As [`Client::new`] does.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.http = http(timeout);
        self.timeout = timeout;
        self
    }

    /// How many times to try again after a failure that is likely to pass: a failed connection,
    /// or status 408, 409, 429 or 5xx. The default is 2; 0 turns retries off.
    ///
    /// The wait is what the provider asks for, or an exponential backoff if it does not say.
    /// An error asking for more than a minute is returned at once, with the wait in its
    /// [`RateLimit`]. A timeout is not retried, since the provider may still be working on the
    /// request, and neither is a stream that has started.
    pub fn max_retries(mut self, max_retries: u32) -> Self {
        self.max_retries = max_retries;
        self
    }

    /// How many times [`Client::extract`] asks again for a reply that does not deserialize.
    /// The default is 2.
    #[cfg(feature = "schemars")]
    pub fn extract_retries(mut self, extract_retries: u32) -> Self {
        self.extract_retries = extract_retries;
        self
    }

    /// Adds `openai`, `anthropic` and `gemini` for whichever of `OPENAI_API_KEY`,
    /// `ANTHROPIC_API_KEY` and `GEMINI_API_KEY` is set.
    ///
    /// Also adds `openai-chat`, the Chat Completions API. It is OpenAI's, unless
    /// `OPENAI_CHAT_BASE_URL` names another server; that one only gets `OPENAI_CHAT_API_KEY`,
    /// which it may not need.
    pub fn from_env() -> Self {
        #[allow(unused_mut)]
        let mut client = Self::new();
        #[cfg(feature = "openai")]
        if let Some(key) = env_value("OPENAI_API_KEY") {
            client = client.provider("openai", crate::protocol::OpenAi, key);
        }
        #[cfg(feature = "openai")]
        if let Some(url) = env_value("OPENAI_CHAT_BASE_URL") {
            let key = env_value("OPENAI_CHAT_API_KEY").unwrap_or_default();
            let protocol = crate::protocol::OpenAiChat::compatible();
            client = client.provider_at("openai-chat", protocol, key, url);
        } else if let Some(key) = env_value("OPENAI_API_KEY") {
            client = client.provider("openai-chat", crate::protocol::OpenAiChat::default(), key);
        }
        #[cfg(feature = "anthropic")]
        if let Some(key) = env_value("ANTHROPIC_API_KEY") {
            client = client.provider("anthropic", crate::protocol::Anthropic, key);
        }
        #[cfg(feature = "gemini")]
        if let Some(key) = env_value("GEMINI_API_KEY") {
            client = client.provider("gemini", crate::protocol::Gemini, key);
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

    /// The [`Protocol::name`] spoken by the provider that a `provider:model` string names.
    pub fn protocol_of(&self, model: &str) -> Result<&'static str, Error> {
        Ok(self.split(model)?.0.protocol.name())
    }

    /// Sends a request and waits for the whole reply.
    pub async fn send(&self, request: &Request) -> Result<Response, Error> {
        let (provider, model) = self.route(request)?;
        let body = provider.protocol.encode(model, request)?;
        let request = self.post(provider, &body).timeout(self.timeout);
        let (reply, rate_limit) = self.call(provider, request).await?;
        let mut response = provider.protocol.decode(reply.json().await.map_err(Error::http)?)?;
        response.rate_limit = rate_limit;
        Ok(response)
    }

    /// Sends a request and returns the reply as it is generated.
    pub async fn stream(&self, request: &Request) -> Result<EventStream, Error> {
        let (provider, model) = self.route(request)?;
        let body = provider.protocol.encode_stream(model, request)?;
        // No overall timeout: a long reply is fine as long as it keeps arriving.
        let (reply, rate_limit) = self.call(provider, self.post(provider, &body)).await?;
        let decoder = provider.protocol.stream_decoder();
        Ok(EventStream::new(reply, decoder, rate_limit))
    }

    /// Turns texts into vectors, one for each.
    ///
    /// # Errors
    ///
    /// [`Error::Unsupported`] if the provider has no embeddings here, and otherwise as for
    /// [`Client::send`].
    pub async fn embed(&self, request: &EmbedRequest) -> Result<Embeddings, Error> {
        let (provider, model) = self.split(&request.model)?;
        let protocol = provider
            .protocol
            .embeddings()
            .ok_or_else(|| Error::Unsupported(format!("embeddings from {}", provider.protocol.name())))?;
        let body = protocol.encode(model, request)?;
        let url = format!("{}{}", provider.base_url, protocol.path(model));
        let post = self.http.post(url).json(&body).timeout(self.timeout);
        let (reply, rate_limit) = self.call(provider, post).await?;
        let mut embeddings = protocol.decode(reply.json().await.map_err(Error::http)?)?;
        let (sent, got) = (request.input.len(), embeddings.vectors.len());
        if sent != got {
            return Err(Error::Decode(format!("{got} embeddings for {sent} texts")));
        }
        embeddings.rate_limit = rate_limit;
        Ok(embeddings)
    }

    fn route<'a>(&'a self, request: &'a Request) -> Result<(&'a Provider, &'a str), Error> {
        self.split(&request.model)
    }

    fn split<'a>(&'a self, model: &'a str) -> Result<(&'a Provider, &'a str), Error> {
        let (name, model) = model
            .split_once(':')
            .filter(|(name, model)| !name.is_empty() && !model.is_empty())
            .ok_or_else(|| Error::InvalidModel(model.to_owned()))?;
        Ok((self.get(name)?, model))
    }

    fn post(&self, provider: &Provider, body: &Value) -> RequestBuilder {
        let url = format!("{}{}", provider.base_url, provider.protocol.path());
        let mut request = self.http.post(url).json(body);
        for (name, value) in provider.protocol.body_headers(body) {
            request = request.header(*name, *value);
        }
        request
    }

    /// `GET /models` on one provider, returned as received.
    pub async fn list_models_raw(&self, provider: &str) -> Result<Value, Error> {
        let provider = self.get(provider)?;
        let url = format!("{}/models", provider.base_url);
        let (reply, _) = self.call(provider, self.http.get(url).timeout(self.timeout)).await?;
        reply.json().await.map_err(Error::http)
    }

    fn get(&self, name: &str) -> Result<&Provider, Error> {
        self.providers
            .get(name)
            .ok_or_else(|| Error::UnknownProvider(name.to_owned()))
    }

    /// Sends a request, retrying as [`Client::max_retries`] describes.
    async fn call(
        &self,
        provider: &Provider,
        mut request: RequestBuilder,
    ) -> Result<(reqwest::Response, RateLimit), Error> {
        for (name, value) in provider.protocol.headers() {
            request = request.header(*name, *value);
        }
        // Local servers often need no key, and some reject an empty one.
        if !provider.api_key.is_empty() {
            request = match provider.protocol.api_key_header() {
                Some(name) => request.header(name, secret(&provider.api_key)?),
                None => request.bearer_auth(&provider.api_key),
            };
        }

        let mut attempt = 0;
        loop {
            // Buffered bodies, which these all are, can always be cloned.
            let next = request.try_clone().filter(|_| attempt < self.max_retries);
            let (error, wait) = match request.send().await {
                Ok(response) => {
                    let limit = rate_limit(provider, response.headers());
                    if response.status().is_success() {
                        return Ok((response, limit));
                    }
                    let wait = retry::is_retryable(response.status().as_u16(), response.headers())
                        .then(|| retry::delay(attempt, limit.retry_after))
                        .flatten();
                    (api_error(response, limit).await, wait)
                }
                Err(error) => {
                    let wait = error.is_connect().then(|| retry::delay(attempt, None)).flatten();
                    (Error::http(error), wait)
                }
            };
            let (Some(next), Some(wait)) = (next, wait) else {
                return Err(error);
            };
            tokio::time::sleep(wait).await;
            request = next;
            attempt += 1;
        }
    }
}

fn http(timeout: Duration) -> reqwest::Client {
    reqwest::Client::builder()
        .read_timeout(timeout)
        .build()
        .expect("HTTP client setup")
}

/// A header value that is left out of debug output.
fn secret(key: &str) -> Result<HeaderValue, Error> {
    let mut value =
        HeaderValue::from_str(key).map_err(|_| Error::Unsupported("an API key with control characters".to_owned()))?;
    value.set_sensitive(true);
    Ok(value)
}

fn rate_limit(provider: &Provider, headers: &HeaderMap) -> RateLimit {
    let number = |name: &str| headers.get(name)?.to_str().ok()?.parse().ok();
    let mut limit = provider.protocol.rate_limit(&number);
    limit.retry_after = retry::retry_after(headers);
    limit
}

/// The status is reported even if its body cannot be read.
async fn api_error(response: reqwest::Response, rate_limit: RateLimit) -> Error {
    Error::Api {
        status: response.status().as_u16(),
        body: response.text().await.unwrap_or_default(),
        rate_limit,
    }
}

#[cfg(any(feature = "openai", feature = "anthropic", feature = "gemini"))]
fn env_value(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}
