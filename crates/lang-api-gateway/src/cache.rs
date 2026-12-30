//! Replies kept to answer the same request again.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Replies by the whole of what was asked, up to a size, each for the same length of time. The
/// default keeps nothing.
#[derive(Default)]
pub struct Cache {
    ttl: Duration,
    max_bytes: usize,
    held: Mutex<Held>,
}

#[derive(Default)]
struct Held {
    replies: HashMap<Arc<str>, (Arc<str>, Instant)>,
    /// Oldest first, which is also the order in which they run out.
    order: VecDeque<Arc<str>>,
    bytes: usize,
}

impl Held {
    fn drop_oldest(&mut self) {
        if let Some(request) = self.order.pop_front()
            && let Some((reply, _)) = self.replies.remove(&request)
        {
            self.bytes -= request.len() + reply.len();
        }
    }
}

impl Cache {
    pub fn new(ttl: Duration, max_bytes: usize) -> Self {
        Self {
            ttl,
            max_bytes,
            held: Mutex::default(),
        }
    }

    pub fn is_on(&self) -> bool {
        !self.ttl.is_zero() && self.max_bytes > 0
    }

    /// The reply kept for a request, if it has not run out.
    pub fn get(&self, request: &str, now: Instant) -> Option<Arc<str>> {
        let held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let (reply, until) = held.replies.get(request)?;
        (now < *until).then(|| reply.clone())
    }

    /// Keeps a reply, dropping the oldest ones to make room. One too large to fit is not kept.
    pub fn put(&self, request: &str, reply: &str, now: Instant) {
        let size = request.len() + reply.len();
        let Some(until) = now.checked_add(self.ttl) else {
            return;
        };
        if !self.is_on() || size > self.max_bytes {
            return;
        }
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((old, _)) = held.replies.remove(request) {
            held.bytes -= request.len() + old.len();
            held.order.retain(|kept| &**kept != request);
        }
        while held
            .order
            .front()
            .and_then(|oldest| held.replies.get(oldest))
            .is_some_and(|&(_, until)| until <= now || held.bytes + size > self.max_bytes)
        {
            held.drop_oldest();
        }
        let request: Arc<str> = request.into();
        held.order.push_back(request.clone());
        held.replies.insert(request, (reply.into(), until));
        held.bytes += size;
    }
}
