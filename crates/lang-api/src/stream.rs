use std::collections::VecDeque;

use serde_json::Value;

use crate::protocol::StreamDecoder;
use crate::sse::Sse;
use crate::{Error, RateLimit, Response};

/// A piece of a streamed reply.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Event {
    /// More reply text.
    Text(String),
    /// The model began a tool call. `index` ties it to its arguments. Run only the calls that
    /// [`Event::Done`] lists: with a [`Fallback`](crate::Fallback), a model that declines partway
    /// may have begun one that the reply then leaves out.
    ToolCallStart { index: usize, id: String, name: String },
    /// More of a tool call's JSON arguments.
    ToolCallArguments { index: usize, delta: String },
    /// The last event: the whole reply, with finish reason and usage.
    Done(Box<Response>),
}

/// A reply arriving in pieces. Dropping it cancels the request.
pub struct EventStream {
    response: reqwest::Response,
    sse: Sse,
    decoder: Box<dyn StreamDecoder>,
    queue: VecDeque<Event>,
    finished: bool,
    rate_limit: RateLimit,
}

impl EventStream {
    pub(crate) fn new(response: reqwest::Response, decoder: Box<dyn StreamDecoder>, rate_limit: RateLimit) -> Self {
        Self {
            response,
            sse: Sse::default(),
            decoder,
            queue: VecDeque::new(),
            finished: false,
            rate_limit,
        }
    }

    /// The next event, or `None` after [`Event::Done`] or an error.
    ///
    /// A connection that closes before the reply is complete is an error.
    pub async fn next(&mut self) -> Result<Option<Event>, Error> {
        if self.finished {
            return Ok(None);
        }
        let mut event = self.read().await;
        if let Ok(Event::Done(response)) = &mut event {
            response.rate_limit = self.rate_limit;
        }
        self.finished = matches!(event, Err(_) | Ok(Event::Done(_)));
        event.map(Some)
    }

    async fn read(&mut self) -> Result<Event, Error> {
        loop {
            if let Some(event) = self.queue.pop_front() {
                return Ok(event);
            }
            if let Some(data) = self.sse.next_data() {
                if data == "[DONE]" {
                    self.queue.extend(self.decoder.end()?);
                } else {
                    let data: Value = serde_json::from_str(&data)
                        .map_err(|error| Error::Decode(format!("event that is not JSON: {error}")))?;
                    self.queue.extend(self.decoder.push(data)?);
                }
                continue;
            }
            match self.response.chunk().await.map_err(Error::http)? {
                Some(bytes) => self.sse.feed(&bytes),
                None => return Err(Error::Decode("stream ended before the reply was complete".to_owned())),
            }
        }
    }
}
