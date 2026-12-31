//! Which provider a model name goes to, and what to try when one fails.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde::Deserialize;

/// How long a target that failed is passed over, unless set otherwise.
pub const COOLDOWN: Duration = Duration::from_secs(30);

/// One `provider:model` behind a name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub model: String,
    /// Its share of the requests. Targets without one are only used when the others fail.
    pub weight: Option<u32>,
}

impl Target {
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            weight: None,
        }
    }
}

/// How many tokens one `provider:model` takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    /// Input and output together.
    pub context: u64,
    /// Output alone, if there is less room for it.
    pub output: Option<u64>,
}

/// The names a gateway knows, and what it remembers about their targets.
#[derive(Debug)]
pub struct Routing {
    models: HashMap<String, Vec<Target>>,
    cooldown: Duration,
    limits: HashMap<String, Limits>,
    memory: Mutex<Memory>,
}

#[derive(Debug, Default)]
struct Memory {
    /// How many requests each name has had, to share them out by weight.
    turns: HashMap<String, u64>,
    /// Targets that failed, and until when to pass them over.
    resting: HashMap<String, Instant>,
}

impl Default for Routing {
    fn default() -> Self {
        Self::new(HashMap::new(), COOLDOWN)
    }
}

impl Routing {
    pub fn new(models: HashMap<String, Vec<Target>>, cooldown: Duration) -> Self {
        Self {
            models,
            cooldown,
            limits: HashMap::new(),
            memory: Mutex::default(),
        }
    }

    /// Sets the limits of each `provider:model` that has any.
    #[must_use]
    pub fn limits(mut self, limits: HashMap<String, Limits>) -> Self {
        self.limits = limits;
        self
    }

    /// Whether a `provider:model` has room for that many tokens, as far as is known.
    pub fn has_room(&self, model: &str, input: u64, output: u64) -> bool {
        self.limits.get(model).is_none_or(|limits| {
            input.saturating_add(output) <= limits.context && limits.output.is_none_or(|most| output <= most)
        })
    }

    /// The targets behind a name, empty for a name that is not one.
    pub fn targets(&self, name: &str) -> &[Target] {
        self.models.get(name).map_or(&[], Vec::as_slice)
    }

    /// The `provider:model` strings to try for a name, in order. A name that is not known stands
    /// for itself.
    ///
    /// The weighted targets take turns at being first. Then come the other weighted ones and the
    /// rest, as listed. Targets that failed lately are last, so that they are still tried when
    /// nothing else is left.
    pub fn plan(&self, name: &str) -> Vec<String> {
        let targets = self.targets(name);
        if targets.is_empty() {
            return vec![name.to_owned()];
        }
        let mut memory = self.memory.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        let (resting, mut ready): (Vec<&Target>, Vec<&Target>) = targets
            .iter()
            .partition(|target| memory.resting.get(&target.model).is_some_and(|&until| until > now));
        // A stable sort: weighted ones first, each group as listed.
        ready.sort_by_key(|target| target.weight.is_none());

        let total: u64 = ready.iter().filter_map(|target| target.weight).map(u64::from).sum();
        if total > 0 {
            let turn = memory.turns.entry(name.to_owned()).or_default();
            let mut left = *turn % total;
            *turn += 1;
            let first = ready.iter().position(|target| {
                let weight = u64::from(target.weight.unwrap_or_default());
                let found = left < weight;
                left = left.saturating_sub(weight);
                found
            });
            if let Some(first) = first {
                let chosen = ready.remove(first);
                ready.insert(0, chosen);
            }
        }
        ready
            .into_iter()
            .chain(resting)
            .map(|target| target.model.clone())
            .collect()
    }

    /// Passes a target over for the cooldown, or for as long as its provider asked if longer.
    pub fn failed(&self, model: &str, asked: Option<Duration>) {
        if self.cooldown.is_zero() {
            return;
        }
        let wait = asked.map_or(self.cooldown, |asked| asked.max(self.cooldown));
        if let Some(until) = Instant::now().checked_add(wait) {
            let mut memory = self.memory.lock().unwrap_or_else(PoisonError::into_inner);
            memory.resting.insert(model.to_owned(), until);
        }
    }
}
