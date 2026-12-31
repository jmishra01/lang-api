//! What the codecs that run in reverse share.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::Error;
#[cfg(any(feature = "openai", feature = "gemini"))]
use crate::{Message, Part, Replay, Role};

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

/// Items follow one another without turns, so those of one side are gathered into one message:
/// what the model said, thought and called, and the results of its calls.
#[cfg(any(feature = "openai", feature = "gemini"))]
pub(super) struct Turns {
    /// The name of the protocol whose items these are.
    protocol: &'static str,
    messages: Vec<Message>,
    /// The items of the assistant's turn that is being read, and whether some can only be sent
    /// back as they are.
    items: Vec<Value>,
    own: bool,
    /// Whether the last message holds tool results.
    results: bool,
}

#[cfg(any(feature = "openai", feature = "gemini"))]
impl Turns {
    pub(super) fn new(protocol: &'static str) -> Self {
        Self {
            protocol,
            messages: Vec::new(),
            items: Vec::new(),
            own: false,
            results: false,
        }
    }

    pub(super) fn have_begun(&self) -> bool {
        !self.messages.is_empty()
    }

    pub(super) fn finish(mut self) -> Vec<Message> {
        self.end_assistant();
        self.messages
    }

    /// Takes an item of the model's; `own` if another provider could not use all of it.
    pub(super) fn assistant(&mut self, item: &Value, content: Vec<Part>, own: bool) {
        if self.items.is_empty() {
            self.messages.push(Message::new(Role::Assistant, Vec::new()));
        }
        if let Some(message) = self.messages.last_mut() {
            message.content.extend(content);
        }
        self.items.push(item.clone());
        self.own |= own;
        self.results = false;
    }

    fn end_assistant(&mut self) {
        let items = std::mem::take(&mut self.items);
        if std::mem::take(&mut self.own)
            && let Some(message) = self.messages.last_mut()
        {
            message.replay = Some(Replay::new(self.protocol, items));
        }
    }

    pub(super) fn user(&mut self, content: Vec<Part>) {
        self.end_assistant();
        self.messages.push(Message::new(Role::User, content));
        self.results = false;
    }

    pub(super) fn result(&mut self, result: Part) {
        self.end_assistant();
        match self.messages.last_mut() {
            Some(last) if self.results => last.content.push(result),
            _ => self.messages.push(Message::new(Role::User, vec![result])),
        }
        self.results = true;
    }
}
