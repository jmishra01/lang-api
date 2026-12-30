//! Who may use the gateway, and how often.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

const MINUTE: f64 = 60.0;

/// One gateway key.
#[derive(Clone)]
pub struct Caller {
    /// What the key is called, which is not the key itself.
    pub name: String,
    pub secret: String,
    pub team: Option<String>,
    pub requests_per_minute: Option<u32>,
}

/// Why a request was turned away.
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// No key, or not one of the gateway's.
    Unknown,
    /// Over a limit, with how long until a request will be taken again.
    Limited(Duration),
}

/// The keys of a gateway and the limits on them. With no key at all, anyone is let in.
#[derive(Default)]
pub struct Access {
    callers: Vec<Caller>,
    /// Requests a minute that the keys of a team share.
    teams: HashMap<String, u32>,
    /// The model names that a key or team may ask for; any if it is not here.
    models: HashMap<Owner, Vec<String>>,
    used: Mutex<HashMap<Owner, Allowance>>,
}

/// What a limit or a budget is on.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Owner {
    Key(String),
    Team(String),
}

/// Whose a request is. Both are `None` when the gateway takes anyone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Who {
    pub key: Option<String>,
    pub team: Option<String>,
}

impl Who {
    pub fn owners(&self) -> impl Iterator<Item = Owner> {
        let key = self.key.clone().map(Owner::Key);
        key.into_iter().chain(self.team.clone().map(Owner::Team))
    }
}

/// What is left of a limit, which refills evenly over a minute.
#[derive(Clone, Copy)]
struct Allowance {
    left: f64,
    at: Instant,
}

impl Access {
    pub fn new(callers: Vec<Caller>, teams: HashMap<String, u32>) -> Self {
        Self {
            callers,
            teams,
            models: HashMap::new(),
            used: Mutex::default(),
        }
    }

    /// Adds a key with no team and no limit.
    pub fn allow(&mut self, name: impl Into<String>, secret: impl Into<String>) {
        self.callers.push(Caller {
            name: name.into(),
            secret: secret.into(),
            team: None,
            requests_per_minute: None,
        });
    }

    /// Lets a key or team ask for these model names only.
    pub fn only_models(&mut self, owner: Owner, models: Vec<String>) {
        self.models.insert(owner, models);
    }

    /// Whether the caller may ask for `model`, by the lists of both its key and its team.
    pub fn may_use(&self, who: &Who, model: &str) -> bool {
        self.lists(who).all(|models| models.iter().any(|name| name == model))
    }

    /// Whether only some models are open to the caller.
    pub fn has_models(&self, who: &Who) -> bool {
        self.lists(who).next().is_some()
    }

    fn lists(&self, who: &Who) -> impl Iterator<Item = &Vec<String>> {
        who.owners().filter_map(|owner| self.models.get(&owner))
    }

    /// Whether there is one key and no other, so that all that is counted is its own.
    pub fn is_single(&self) -> bool {
        self.callers.len() == 1
    }

    /// Whether there is no key, so that anyone is let in.
    pub fn is_open(&self) -> bool {
        self.callers.is_empty()
    }

    /// The name of the key that `given` is, without counting a request.
    pub fn name_of(&self, given: Option<&str>) -> Option<&str> {
        self.caller(given).map(|caller| caller.name.as_str())
    }

    fn caller(&self, given: Option<&str>) -> Option<&Caller> {
        let given = given?;
        // Every key and every byte is compared, so the time taken does not tell how much of a
        // guess was right.
        self.callers.iter().fold(None, |found, caller| {
            if same(&caller.secret, given) {
                Some(caller)
            } else {
                found
            }
        })
    }

    /// Takes a request that carries `given` as its key, and counts it against the limits of that
    /// key and of its team. A request that one of them turns away counts against neither.
    ///
    /// # Errors
    ///
    /// Why the request is turned away.
    pub fn admit(&self, given: Option<&str>, now: Instant) -> Result<Who, Refusal> {
        if self.is_open() {
            return Ok(Who::default());
        }
        let caller = self.caller(given).ok_or(Refusal::Unknown)?;

        let own = caller
            .requests_per_minute
            .map(|limit| (Owner::Key(caller.name.clone()), limit));
        let shared = caller.team.as_ref().and_then(|team| {
            let limit = *self.teams.get(team)?;
            Some((Owner::Team(team.clone()), limit))
        });

        let mut used = self.used.lock().unwrap_or_else(PoisonError::into_inner);
        let mut wait = Duration::ZERO;
        let mut taken = Vec::new();
        for (owner, limit) in own.into_iter().chain(shared) {
            let limit = f64::from(limit);
            let left = used.get(&owner).map_or(limit, |allowance| {
                let refilled = now.saturating_duration_since(allowance.at).as_secs_f64() * limit / MINUTE;
                (allowance.left + refilled).min(limit)
            });
            if left < 1.0 {
                wait = wait.max(Duration::from_secs_f64((1.0 - left) * MINUTE / limit));
            }
            taken.push((
                owner,
                Allowance {
                    left: left - 1.0,
                    at: now,
                },
            ));
        }
        if !wait.is_zero() {
            return Err(Refusal::Limited(wait));
        }
        used.extend(taken);
        Ok(Who {
            key: Some(caller.name.clone()),
            team: caller.team.clone(),
        })
    }
}

fn same(secret: &str, given: &str) -> bool {
    given.len() == secret.len() && given.bytes().zip(secret.bytes()).fold(0, |diff, (a, b)| diff | (a ^ b)) == 0
}
