use reqwest::RequestBuilder;
use serde_json::Value;

use crate::Error;

/// Base URL of the OpenAI API.
pub const DEFAULT_BASE_URL: &str = "https://api.openai.com/v1";

/// Client for the OpenAI API.
#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    api_key: String,
    base_url: String,
}

impl Client {
    pub fn new(api_key: impl Into<String>) -> Self {
        Self {
            http: reqwest::Client::new(),
            api_key: api_key.into(),
            base_url: DEFAULT_BASE_URL.to_owned(),
        }
    }

    /// Reads the key from `OPENAI_API_KEY`.
    pub fn from_env() -> Result<Self, Error> {
        match std::env::var("OPENAI_API_KEY") {
            Ok(key) if !key.is_empty() => Ok(Self::new(key)),
            _ => Err(Error::MissingApiKey),
        }
    }

    /// Points the client at another server that speaks the same API.
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into().trim_end_matches('/').to_owned();
        self
    }

    /// `GET /models`
    pub async fn list_models(&self) -> Result<Value, Error> {
        self.send(self.http.get(format!("{}/models", self.base_url))).await
    }

    /// `POST /responses`. Streaming is not supported yet.
    pub async fn create_response(&self, request: &Value) -> Result<Value, Error> {
        self.send(self.http.post(format!("{}/responses", self.base_url)).json(request))
            .await
    }

    async fn send(&self, request: RequestBuilder) -> Result<Value, Error> {
        let response = request.bearer_auth(&self.api_key).send().await?;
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
