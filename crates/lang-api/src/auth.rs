use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use reqwest::RequestBuilder;
use reqwest::header::HeaderValue;

use crate::Error;
use crate::protocol::Protocol;

type Failure = Box<dyn std::error::Error + Send + Sync>;
type Login = dyn Fn() -> Pin<Box<dyn Future<Output = Result<String, Failure>> + Send>> + Send + Sync;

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
