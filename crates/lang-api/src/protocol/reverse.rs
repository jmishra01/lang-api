//! What the codecs that run in reverse share.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::Error;

pub(super) fn now() -> Duration {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default()
}

/// Refuses any field but these, so that none is dropped unnoticed. Null ones say nothing.
pub(super) fn only(value: &Value, known: &[&str], what: &str) -> Result<(), Error> {
    let fields = value.as_object().ok_or_else(|| invalid(what))?;
    match fields
        .iter()
        .find(|(key, value)| !value.is_null() && !known.contains(&key.as_str()))
    {
        Some((key, _)) => Err(unsupported(&format!("{key:?} in {what}"))),
        None => Ok(()),
    }
}

pub(super) fn as_str<'a>(value: &'a Value, field: &str) -> Result<&'a str, Error> {
    value.as_str().ok_or_else(|| invalid(field))
}

pub(super) fn invalid(field: &str) -> Error {
    Error::Decode(format!("invalid field {field:?}"))
}

pub(super) fn unsupported(what: &str) -> Error {
    Error::Unsupported(what.to_owned())
}
