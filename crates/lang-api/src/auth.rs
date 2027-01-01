use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use reqwest::RequestBuilder;
use reqwest::header::HeaderValue;

use crate::Error;
use crate::protocol::Protocol;

pub(crate) type Failure = Box<dyn std::error::Error + Send + Sync>;
type Login = dyn Fn() -> Pin<Box<dyn Future<Output = Result<String, Failure>> + Send>> + Send + Sync;

#[cfg(any(feature = "aws", feature = "google-cloud"))]
const LOGIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// How a provider is told who is asking, for [`Client::provider_with`](crate::Client::provider_with).
#[derive(Clone)]
pub struct Auth(Kind);

#[derive(Clone)]
enum Kind {
    Key(String),
    Header(String, String),
    Token(Arc<Login>),
}

impl Auth {
    /// A key, sent the way the protocol's own provider takes it. An empty one is not sent.
    pub fn key(key: impl Into<String>) -> Self {
        Self(Kind::Key(key.into()))
    }

    /// A key in a header of this name, such as Azure's `api-key`.
    pub fn header(name: impl Into<String>, key: impl Into<String>) -> Self {
        Self(Kind::Header(name.into(), key.into()))
    }

    /// A login token that expires, sent as a bearer token.
    ///
    /// `login` is called before every request, so it should keep a token for as long as that is
    /// valid, as the login libraries of cloud platforms do. If it fails, the request is not sent
    /// and returns [`Error::Auth`].
    ///
    /// ```
    /// use lang_api::Auth;
    ///
    /// async fn token() -> Result<String, std::io::Error> {
    ///     Ok("from your login library".to_owned())
    /// }
    ///
    /// let auth = Auth::token(token);
    /// ```
    pub fn token<F, T, E>(login: F) -> Self
    where
        F: Fn() -> T + Send + Sync + 'static,
        T: Future<Output = Result<String, E>> + Send + 'static,
        E: Into<Box<dyn std::error::Error + Send + Sync>>,
    {
        Self(Kind::Token(Arc::new(move || {
            let token = login();
            Box::pin(async move { token.await.map_err(Into::into) })
        })))
    }

    /// An AWS login, for models in Amazon Bedrock in this region.
    ///
    /// It is looked for at the first request, where AWS's own tools look: the variables
    /// `AWS_ACCESS_KEY_ID` and so on, the profiles in `~/.aws`, and the role of the machine or
    /// container in AWS. Short-lived keys are made from it, kept, and renewed as needed. The login
    /// needs the permission `bedrock:CallWithBearerToken` beside those to use models.
    ///
    /// ```
    /// use lang_api::{Auth, Client};
    ///
    /// let client = Client::new().bedrock("us-east-1", Auth::aws("us-east-1"));
    /// ```
    #[cfg(feature = "aws")]
    pub fn aws(region: impl Into<String>) -> Self {
        let login = Arc::new(crate::aws::Login::new(region.into()));
        Self::token(move || {
            let login = login.clone();
            async move { tokio::time::timeout(LOGIN_TIMEOUT, login.key()).await? }
        })
    }

    /// A Google Cloud login, for Gemini models in Vertex AI and Claude models in Google Cloud.
    ///
    /// It is looked for at the first request, in this order: the service account key that
    /// `GOOGLE_APPLICATION_CREDENTIALS` names, the login made by
    /// `gcloud auth application-default login`, the service account of the machine in Google
    /// Cloud, and the `gcloud` command. Tokens are kept and renewed as needed. For any other kind
    /// of login, such as one from another cloud, use [`Auth::token`].
    ///
    /// ```
    /// use lang_api::{Auth, Client, protocol::Gemini};
    ///
    /// let url = "https://aiplatform.googleapis.com/v1/projects/<project>/locations/global";
    /// let client = Client::new().provider_with("vertex", Gemini, Auth::google_cloud(), url);
    /// ```
    #[cfg(feature = "google-cloud")]
    pub fn google_cloud() -> Self {
        let found = Arc::new(tokio::sync::OnceCell::new());
        Self::token(move || {
            let found = found.clone();
            async move {
                // A failed search is not kept, so the next request looks again.
                let token = async {
                    let login: &Arc<dyn gcp_auth::TokenProvider> = found.get_or_try_init(gcp_auth::provider).await?;
                    login.token(&["https://www.googleapis.com/auth/cloud-platform"]).await
                };
                // The login library would wait forever for a server that does not answer.
                let token = tokio::time::timeout(LOGIN_TIMEOUT, token).await??;
                Ok::<_, Failure>(token.as_str().to_owned())
            }
        })
    }

    pub(crate) async fn add(&self, request: RequestBuilder, protocol: &dyn Protocol) -> Result<RequestBuilder, Error> {
        Ok(match &self.0 {
            // Local servers often need no key, and some reject an empty one.
            Kind::Key(key) if key.is_empty() => request,
            Kind::Key(key) => match protocol.api_key_header() {
                Some(name) => request.header(name, secret(key)?),
                None => request.bearer_auth(key),
            },
            Kind::Header(name, key) => request.header(name, secret(key)?),
            Kind::Token(login) => request.bearer_auth(login().await.map_err(Error::Auth)?),
        })
    }
}

/// A header value that is left out of debug output.
fn secret(key: &str) -> Result<HeaderValue, Error> {
    let mut value =
        HeaderValue::from_str(key).map_err(|_| Error::Unsupported("an API key with control characters".to_owned()))?;
    value.set_sensitive(true);
    Ok(value)
}
