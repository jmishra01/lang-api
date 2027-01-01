use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use reqwest::RequestBuilder;
use reqwest::header::HeaderMap;
use serde_json::Value;

use crate::protocol::Protocol;
use crate::retry;
use crate::{Auth, EmbedRequest, Embeddings, Error, EventStream, RateLimit, Request, Response};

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
    auth: Auth,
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
    ///
    /// With `AZURE_OPENAI_ENDPOINT` and `AZURE_OPENAI_API_KEY` it adds `azure` and `azure-chat`,
    /// the same two APIs for the models in that Azure resource.
    ///
    /// With `AWS_BEARER_TOKEN_BEDROCK`, and the region in `AWS_REGION` or `AWS_DEFAULT_REGION`, it
    /// adds three for the models in Amazon Bedrock, by the API that a model has there: `bedrock`
    /// for OpenAI's Responses API, `bedrock-chat` for Chat Completions and `bedrock-anthropic` for
    /// Claude. [`Client::bedrock`] adds the same with another login.
    ///
    /// With the `google-cloud` feature, and both `GOOGLE_CLOUD_PROJECT` and
    /// `GOOGLE_CLOUD_LOCATION` set, it adds `vertex`: Gemini models in Vertex AI, with the login
    /// that `Auth::google_cloud` finds. The location is `global`, `us` or `eu`.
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
        #[cfg(feature = "openai")]
        if let (Some(endpoint), Some(key)) = (env_value("AZURE_OPENAI_ENDPOINT"), env_value("AZURE_OPENAI_API_KEY")) {
            let url = azure_url(&endpoint);
            let auth = Auth::header("api-key", key);
            client = client
                .provider_with("azure", crate::protocol::OpenAi, auth.clone(), url.clone())
                .provider_with("azure-chat", crate::protocol::OpenAiChat::default(), auth, url);
        }
        #[cfg(feature = "anthropic")]
        if let Some(key) = env_value("ANTHROPIC_API_KEY") {
            client = client.provider("anthropic", crate::protocol::Anthropic, key);
        }
        #[cfg(feature = "gemini")]
        if let Some(key) = env_value("GEMINI_API_KEY") {
            client = client.provider("gemini", crate::protocol::Gemini, key);
        }
        #[cfg(any(feature = "openai", feature = "anthropic"))]
        if let (Some(key), Some(region)) = (
            env_value("AWS_BEARER_TOKEN_BEDROCK"),
            env_value("AWS_REGION").or_else(|| env_value("AWS_DEFAULT_REGION")),
        ) {
            client = client.bedrock(&region, Auth::key(key));
        }
        #[cfg(all(feature = "gemini", feature = "google-cloud"))]
        if let (Some(project), Some(location)) = (env_value("GOOGLE_CLOUD_PROJECT"), env_value("GOOGLE_CLOUD_LOCATION"))
        {
            let url = vertex_url(&project, &location);
            client = client.provider_with("vertex", crate::protocol::Gemini, Auth::google_cloud(), url);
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
        self,
        name: impl Into<String>,
        protocol: impl Protocol + 'static,
        api_key: impl Into<String>,
        base_url: impl Into<String>,
    ) -> Self {
        self.provider_with(name, protocol, Auth::key(api_key), base_url)
    }

    /// Adds a provider that takes its key in another way, or a login token that expires. For
    /// models in Azure:
    ///
    /// ```
    /// use lang_api::protocol::OpenAi;
    /// use lang_api::{Auth, Client};
    ///
    /// let url = "https://<resource>.openai.azure.com/openai/v1";
    /// let client = Client::new().provider_with("azure", OpenAi, Auth::header("api-key", "<key>"), url);
    /// ```
    pub fn provider_with(
        mut self,
        name: impl Into<String>,
        protocol: impl Protocol + 'static,
        auth: Auth,
        base_url: impl Into<String>,
    ) -> Self {
        let provider = Provider {
            protocol: Arc::new(protocol),
            auth,
            base_url: base_url.into().trim_end_matches('/').to_owned(),
        };
        self.providers.insert(name.into(), provider);
        self
    }

    /// Adds `bedrock`, `bedrock-chat` and `bedrock-anthropic`, for the models that Amazon Bedrock
    /// serves in a region through the Responses, Chat Completions and Messages APIs.
    ///
    /// `auth` is [`Auth::key`] with a Bedrock key, or an AWS login with `Auth::aws`.
    #[cfg(any(feature = "openai", feature = "anthropic"))]
    pub fn bedrock(self, region: &str, auth: Auth) -> Self {
        let client = self;
        let url = format!("https://bedrock-runtime.{region}.amazonaws.com");
        #[cfg(feature = "openai")]
        let client = {
            let url = format!("{url}/openai/v1");
            client
                .provider_with("bedrock", crate::protocol::OpenAi, auth.clone(), &*url)
                .provider_with(
                    "bedrock-chat",
                    crate::protocol::OpenAiChat::default(),
                    auth.clone(),
                    url,
                )
        };
        #[cfg(feature = "anthropic")]
        let client = {
            let url = format!("{url}/anthropic/v1");
            client.provider_with("bedrock-anthropic", crate::protocol::Anthropic, auth, url)
        };
        client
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
        request = provider.auth.add(request, provider.protocol.as_ref()).await?;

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

/// Azure shows the address of a resource both with and without the path of its API.
#[cfg(feature = "openai")]
fn azure_url(endpoint: &str) -> String {
    let endpoint = endpoint.trim_end_matches('/');
    let resource = endpoint.strip_suffix("/openai/v1").unwrap_or(endpoint);
    format!("{resource}/openai/v1")
}

/// The locations that cover several regions have hosts of another form.
#[cfg(all(feature = "gemini", feature = "google-cloud"))]
fn vertex_url(project: &str, location: &str) -> String {
    let host = match location {
        "global" => "aiplatform.googleapis.com".to_owned(),
        "us" | "eu" => format!("aiplatform.{location}.rep.googleapis.com"),
        region => format!("{region}-aiplatform.googleapis.com"),
    };
    format!("https://{host}/v1/projects/{project}/locations/{location}")
}

#[cfg(test)]
mod tests {
    #[cfg(all(feature = "gemini", feature = "google-cloud"))]
    #[test]
    fn each_location_of_vertex_has_its_host() {
        for (location, host) in [
            ("global", "aiplatform.googleapis.com"),
            ("eu", "aiplatform.eu.rep.googleapis.com"),
            ("us-east5", "us-east5-aiplatform.googleapis.com"),
        ] {
            let url = format!("https://{host}/v1/projects/p/locations/{location}");
            assert_eq!(super::vertex_url("p", location), url);
        }
    }

    #[cfg(feature = "openai")]
    #[test]
    fn an_azure_address_gets_the_path_once() {
        for given in ["https://a.openai.azure.com/", "https://a.openai.azure.com/openai/v1/"] {
            assert_eq!(super::azure_url(given), "https://a.openai.azure.com/openai/v1");
        }
    }
}
