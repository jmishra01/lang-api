//! What requests cost, and how much a key or a team may spend.

use std::collections::{BTreeMap, HashMap};
use std::io::ErrorKind;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use lang_api::Usage;
use serde::{Deserialize, Serialize};

use crate::access::{Owner, Who};

/// Money is counted in billionths of a dollar.
const DOLLAR: f64 = 1e9;
/// Time between two writes of the file. The requests that end in it share the second one.
const BETWEEN_WRITES: Duration = Duration::from_millis(10);

/// Dollars per million tokens of one `provider:model`.
#[derive(Debug, Clone, Copy, Default)]
pub struct Price {
    pub input: f64,
    pub output: f64,
    /// For input read from the provider's cache; the same as `input` if not set.
    pub cached_input: Option<f64>,
    /// For input written to the provider's cache; 1.25 times `input`, as Anthropic and
    /// OpenAI charge, if not set.
    pub cache_write: Option<f64>,
    /// The same for input kept there for longer; twice `input`, as Anthropic charges for an hour,
    /// if not set.
    pub cache_write_hour: Option<f64>,
    /// A request with more input tokens than this costs twice as much for all its input, cached or
    /// not, and 1.5 times as much for its output.
    pub long_prompt: Option<NonZeroU64>,
}

impl Price {
    /// What `usage` costs, in the counting unit.
    fn of(&self, usage: Usage) -> u64 {
        let cached = usage.cached_input_tokens.min(usage.input_tokens);
        let written = usage.cache_write_tokens.min(usage.input_tokens - cached);
        let hour = usage.cache_write_hour_tokens.min(written);
        let long = self.long_prompt.is_some_and(|limit| usage.input_tokens > limit.get());
        let (input_times, output_times) = if long { (2.0, 1.5) } else { (1.0, 1.0) };
        // Dollars per million tokens are also thousandths of the counting unit per token.
        let input = (usage.input_tokens - cached - written) as f64 * self.input
            + cached as f64 * self.cached_input.unwrap_or(self.input)
            + (written - hour) as f64 * self.cache_write.unwrap_or(1.25 * self.input)
            + hour as f64 * self.cache_write_hour.unwrap_or(2.0 * self.input);
        let thousands = input * input_times + usage.output_tokens as f64 * self.output * output_times;
        (thousands * 1000.0).round() as u64
    }
}

/// How often a budget starts again, by the calendar in UTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Period {
    Day,
    Month,
}

#[derive(Debug, Clone, Copy)]
pub struct Budget {
    pub usd: f64,
    pub per: Period,
}

/// The prices and budgets of a gateway, and what has been spent.
#[derive(Default)]
pub struct Spend {
    prices: HashMap<String, Price>,
    budgets: HashMap<Owner, Budget>,
    book: Arc<Book>,
    /// Keeps the file up to date, if there is one.
    writer: Option<Writer>,
    /// What the running requests of each budget may still cost. Locked before the book where
    /// both are.
    held: Mutex<HashMap<Owner, u64>>,
}

/// Why a request may not start.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// The budget is spent.
    Spent(Period),
    /// It is not, but the requests that are running may use what is left.
    Held,
}

/// What a running request may cost, set aside from the budgets it counts against until this is
/// dropped.
pub struct Hold {
    spend: Arc<Spend>,
    owners: Vec<Owner>,
    amount: u64,
}

impl Drop for Hold {
    fn drop(&mut self) {
        let mut held = self.spend.held.lock().unwrap_or_else(PoisonError::into_inner);
        for owner in &self.owners {
            if let Some(amount) = held.get_mut(owner) {
                *amount = amount.saturating_sub(self.amount);
            }
        }
    }
}

/// What one key or team has spent in the latest day and month it spent anything.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
struct Totals {
    /// Days since 1970.
    day: u64,
    in_day: u64,
    /// Months since the year 0.
    month: u64,
    in_month: u64,
}

/// What has been spent, and whether the file has it yet.
#[derive(Default)]
struct Book {
    page: Mutex<Page>,
    /// Told when a page changes.
    changed: Condvar,
}

#[derive(Default)]
struct Page {
    totals: BTreeMap<String, Totals>,
    unsaved: bool,
    closing: bool,
}

impl Book {
    fn open(&self) -> MutexGuard<'_, Page> {
        self.page.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Writes the file after each change until the book is closed, and once more then if anything is unsaved.
    fn keep(&self, file: &Path) {
        let mut page = self.open();
        loop {
            page = self
                .changed
                .wait_while(page, |page| !page.unsaved && !page.closing)
                .unwrap_or_else(PoisonError::into_inner);
            if !page.unsaved {
                return;
            }
            page.unsaved = false;
            let totals = page.totals.clone();
            // Requests go on while the file is written.
            drop(page);
            if let Err(error) = save(file, &totals) {
                eprintln!("could not save what was spent: {error}");
            }
            page = self
                .changed
                .wait_timeout_while(self.open(), BETWEEN_WRITES, |page| !page.closing)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

/// The thread that writes the file. Dropping it waits until all is saved.
struct Writer {
    file: PathBuf,
    book: Arc<Book>,
    thread: Option<JoinHandle<()>>,
}

impl Writer {
    fn start(file: PathBuf, book: Arc<Book>) -> Self {
        let thread = std::thread::spawn({
            let (file, book) = (file.clone(), book.clone());
            move || book.keep(&file)
        });
        Self {
            file,
            book,
            thread: Some(thread),
        }
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.book.open().closing = true;
        self.book.changed.notify_one();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Spend {
    /// With a `file`, what is spent is kept there. It is written just after a request ends, and once more when this is
    /// dropped.
    pub fn new(prices: HashMap<String, Price>, budgets: HashMap<Owner, Budget>, file: Option<PathBuf>) -> Self {
        let book = Arc::<Book>::default();
        Self {
            prices,
            budgets,
            writer: file.map(|file| Writer::start(file, book.clone())),
            book,
            held: Mutex::default(),
        }
    }

    /// Reads what was spent before from the file, and makes sure the file can be written.
    ///
    /// # Errors
    ///
    /// The file cannot be read or written, or does not hold what was written to it. Starting
    /// from nothing then would give every budget away again.
    pub fn restore(&self) -> Result<(), String> {
        let Some(Writer { file, .. }) = &self.writer else {
            return Ok(());
        };
        let failed = |error: &dyn std::fmt::Display| format!("{}: {error}", file.display());
        let mut page = self.book.open();
        match std::fs::read(file) {
            Ok(bytes) => page.totals = serde_json::from_slice(&bytes).map_err(|error| failed(&error))?,
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(failed(&error)),
        }
        save(file, &page.totals).map_err(|error| failed(&error))
    }

    /// Whether a budget holds for the caller, so that each of its requests needs a price.
    pub fn budgeted(&self, who: &Who) -> bool {
        who.owners().any(|owner| self.budgets.contains_key(&owner))
    }

    /// Whether the cost of a model's requests can be worked out.
    pub fn priced(&self, model: &str) -> bool {
        self.prices.contains_key(model)
    }

    /// The budget of the caller that is used up, if one is: its period, and how long until that
    /// starts again.
    pub fn exhausted(&self, who: &Who, now: SystemTime) -> Option<(Period, Duration)> {
        who.owners().find_map(|owner| {
            let budget = self.budgets.get(&owner)?;
            (self.spent(&owner, budget.per, now) >= budget.usd).then(|| (budget.per, until_next(budget.per, now)))
        })
    }

    /// Sets aside what a request to `model` may cost, if `usage` is what it may use, from the
    /// caller's budgets. A request may start while anything is left, so the last one can go over by
    /// its own cost, but no others can join it.
    ///
    /// # Errors
    ///
    /// Nothing is left of a budget.
    pub fn hold(self: &Arc<Self>, who: &Who, model: &str, usage: Usage, now: SystemTime) -> Result<Hold, Refused> {
        let amount = self.prices.get(model).map_or(0, |price| price.of(usage));
        let owners: Vec<Owner> = who.owners().filter(|owner| self.budgets.contains_key(owner)).collect();
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((period, _)) = self.exhausted(who, now) {
            return Err(Refused::Spent(period));
        }
        for owner in &owners {
            let budget = self.budgets[owner];
            let running = held.get(owner).copied().unwrap_or(0) as f64 / DOLLAR;
            if self.spent(owner, budget.per, now) + running >= budget.usd {
                return Err(Refused::Held);
            }
        }
        for owner in &owners {
            let running = held.entry(owner.clone()).or_default();
            *running = running.saturating_add(amount);
        }
        drop(held);
        Ok(Hold {
            spend: self.clone(),
            owners,
            amount,
        })
    }

    /// Dollars spent by a key or team in the current period.
    pub fn spent(&self, owner: &Owner, per: Period, now: SystemTime) -> f64 {
        let page = self.book.open();
        let totals = page.totals.get(&name(owner)).copied().unwrap_or_default();
        let (day, month) = calendar(now);
        let spent = match per {
            Period::Day if totals.day == day => totals.in_day,
            Period::Month if totals.month == month => totals.in_month,
            _ => 0,
        };
        spent as f64 / DOLLAR
    }

    /// Counts what a request used against the caller, logs it and says what it cost in dollars.
    /// Nothing is logged when no prices are set, and nothing is counted for a model without one.
    pub fn record(&self, who: &Who, model: &str, usage: Usage, now: SystemTime) -> Option<f64> {
        if self.prices.is_empty() {
            return None;
        }
        let cost = self.prices.get(model).map(|price| price.of(usage));
        // Printed whole, since each piece of a message to standard error is a write of its own.
        let line = format!(
            "spend key={} team={} model={model} input={} output={} usd={}\n",
            who.key.as_deref().unwrap_or("-"),
            who.team.as_deref().unwrap_or("-"),
            usage.input_tokens,
            usage.output_tokens,
            cost.map_or_else(|| "unknown".to_owned(), |cost| format!("{:.6}", cost as f64 / DOLLAR)),
        );
        eprint!("{line}");
        let cost = cost?;
        let (day, month) = calendar(now);
        let mut page = self.book.open();
        for owner in who.owners() {
            let totals = page.totals.entry(name(&owner)).or_default();
            if totals.day != day {
                (totals.day, totals.in_day) = (day, 0);
            }
            if totals.month != month {
                (totals.month, totals.in_month) = (month, 0);
            }
            totals.in_day = totals.in_day.saturating_add(cost);
            totals.in_month = totals.in_month.saturating_add(cost);
        }
        page.unsaved = true;
        drop(page);
        self.book.changed.notify_one();
        Some(cost as f64 / DOLLAR)
    }
}

/// Written aside and moved into place, so that the file is never left half written.
fn save(file: &Path, totals: &BTreeMap<String, Totals>) -> std::io::Result<()> {
    let aside = file.with_extension("tmp");
    std::fs::write(&aside, serde_json::to_vec_pretty(totals)?)?;
    std::fs::rename(aside, file)
}

fn name(owner: &Owner) -> String {
    match owner {
        Owner::Key(name) => format!("key:{name}"),
        Owner::Team(name) => format!("team:{name}"),
    }
}

fn days(now: SystemTime) -> u64 {
    now.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() / 86_400)
}

/// The day and the month a time falls in.
fn calendar(now: SystemTime) -> (u64, u64) {
    (days(now), month(days(now)))
}

/// The month that a day since 1970 falls in, counted from the year 0. The arithmetic is Howard
/// Hinnant's `civil_from_days`, whose years begin in March.
fn month(day: u64) -> u64 {
    let z = day + 719_468;
    let of_era = z % 146_097;
    let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let from_march = (5 * of_year + 2) / 153;
    (z / 146_097 * 400 + year_of_era) * 12 + from_march + 2
}

fn until_next(per: Period, now: SystemTime) -> Duration {
    let today = days(now);
    let next = match per {
        Period::Day => today + 1,
        Period::Month => (today + 1..today + 32)
            .find(|&day| month(day) != month(today))
            .unwrap_or(today + 31),
    };
    let since = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    Duration::from_secs(next * 86_400).saturating_sub(since)
}
