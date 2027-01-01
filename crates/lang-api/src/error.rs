use std::fmt;

use crate::RateLimit;

#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The model string is not `provider:model`.
    InvalidModel(String),
    /// No provider with this name is configured. For built-in ones, set its API key variable.
    UnknownProvider(String),
    /// The provider cannot express something in the request.
    Unsupported(String),
    /// The login given to [`Auth::token`](crate::Auth::token) failed, so nothing was sent.
    Auth(Box<dyn std::error::Error + Send + Sync>),
    /// The request could not be sent or the body was not JSON.
    Http(HttpError),
    /// The provider reported a failure.
    Api {
        status: u16,
        body: String,
        rate_limit: RateLimit,
    },
    /// The response did not have the expected shape.
    Decode(String),
    /// `Client::extract` got no value of the asked-for type.
    Extract {
        reason: String,
        /// The last reply. Its usage is the total over all attempts.
        response: Box<crate::Response>,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidModel(model) => write!(f, "model must be provider:model, got {model:?}"),
            Self::UnknownProvider(name) => {
                write!(f, "provider {name:?} is not configured; is its API key set?")
            }
            Self::Unsupported(what) => write!(f, "unsupported: {what}"),
            Self::Auth(error) => write!(f, "could not log in to the provider: {error}"),
            Self::Http(error) => write!(f, "request failed: {error}"),
            Self::Api { status, body, .. } => write!(f, "API returned status {status}: {body}"),
            Self::Decode(what) => write!(f, "unexpected response: {what}"),
            Self::Extract { reason, .. } => write!(f, "could not extract a value: {reason}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Auth(error) => Some(error.as_ref()),
            Self::Http(error) => Some(error),
            _ => None,
        }
    }
}

impl Error {
    pub(crate) fn http(error: reqwest::Error) -> Self {
        Self::Http(HttpError(error))
    }
}

/// A failure of the connection to a provider. It hides which HTTP library is in use, so that
/// upgrading it breaks nothing.
#[derive(Debug)]
pub struct HttpError(reqwest::Error);

impl HttpError {
    /// The provider took too long to answer.
    pub fn is_timeout(&self) -> bool {
        self.0.is_timeout()
    }

    /// No connection could be made.
    pub fn is_connect(&self) -> bool {
        self.0.is_connect()
    }
}

impl fmt::Display for HttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for HttpError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.0.source()
    }
}
