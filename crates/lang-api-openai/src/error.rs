use std::fmt;

/// Errors returned by [`Client`](crate::Client).
#[derive(Debug)]
pub enum Error {
    /// `OPENAI_API_KEY` is unset, empty or not valid unicode.
    MissingApiKey,
    /// The request could not be sent or the response could not be decoded.
    Http(reqwest::Error),
    /// The API answered with a non-success status.
    Api { status: u16, body: String },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingApiKey => write!(f, "OPENAI_API_KEY is not set"),
            Self::Http(error) => write!(f, "request failed: {error}"),
            Self::Api { status, body } => write!(f, "API returned status {status}: {body}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Http(error) => Some(error),
            _ => None,
        }
    }
}

impl From<reqwest::Error> for Error {
    fn from(error: reqwest::Error) -> Self {
        Self::Http(error)
    }
}
