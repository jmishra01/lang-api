//! What requests cost, and how much a key or a team may spend.

use std::collections::{BTreeMap, HashMap};
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use lang_api::Usage;
use serde::{Deserialize, Serialize};

use crate::access::{Owner, Who};

/// Money is counted in billionths of a dollar.
const DOLLAR: f64 = 1e9;

/// Dollars per million tokens of one `provider:model`.
#[derive(Debug, Clone, Copy)]
pub struct Price {
    pub input: f64,
    pub output: f64,
    /// For input read from the provider's cache; the same as `input` if not set.
    pub cached_input: Option<f64>,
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
    file: Option<PathBuf>,
    totals: Mutex<BTreeMap<String, Totals>>,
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

impl Spend {
    /// With a `file`, what is spent is kept there.
    pub fn new(prices: HashMap<String, Price>, budgets: HashMap<Owner, Budget>, file: Option<PathBuf>) -> Self {
        Self {
            prices,
            budgets,
            file,
            totals: Mutex::default(),
        }
    }

    /// Reads what was spent before from the file, and makes sure the file can be written.
    ///
    /// # Errors
    ///
    /// The file cannot be read or written, or does not hold what was written to it. Starting
    /// from nothing then would give every budget away again.
    pub fn restore(&self) -> Result<(), String> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        let failed = |error: &dyn std::fmt::Display| format!("{}: {error}", file.display());
        let mut totals = self.totals.lock().unwrap_or_else(PoisonError::into_inner);
        match std::fs::read(file) {
            Ok(bytes) => *totals = serde_json::from_slice(&bytes).map_err(|error| failed(&error))?,
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(failed(&error)),
        }
        self.save(&totals).map_err(|error| failed(&error))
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

    /// Dollars spent by a key or team in the current period.
    pub fn spent(&self, owner: &Owner, per: Period, now: SystemTime) -> f64 {
        let totals = self.totals.lock().unwrap_or_else(PoisonError::into_inner);
        let totals = totals.get(&name(owner)).copied().unwrap_or_default();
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
        let cost = self.prices.get(model).map(|price| {
            let cached = usage.cached_input_tokens.min(usage.input_tokens);
            // Dollars per million tokens are also thousandths of the counting unit per token.
            let thousands = (usage.input_tokens - cached) as f64 * price.input
                + cached as f64 * price.cached_input.unwrap_or(price.input)
                + usage.output_tokens as f64 * price.output;
            (thousands * 1000.0).round() as u64
        });
        eprintln!(
            "spend key={} team={} model={model} input={} output={} usd={}",
            who.key.as_deref().unwrap_or("-"),
            who.team.as_deref().unwrap_or("-"),
            usage.input_tokens,
            usage.output_tokens,
            cost.map_or_else(|| "unknown".to_owned(), |cost| format!("{:.6}", cost as f64 / DOLLAR)),
        );
        let cost = cost?;
        let (day, month) = calendar(now);
        let mut totals = self.totals.lock().unwrap_or_else(PoisonError::into_inner);
        for owner in who.owners() {
            let totals = totals.entry(name(&owner)).or_default();
            if totals.day != day {
                (totals.day, totals.in_day) = (day, 0);
            }
            if totals.month != month {
                (totals.month, totals.in_month) = (month, 0);
            }
            totals.in_day = totals.in_day.saturating_add(cost);
            totals.in_month = totals.in_month.saturating_add(cost);
        }
        if let Err(error) = self.save(&totals) {
            eprintln!("could not save what was spent: {error}");
        }
        Some(cost as f64 / DOLLAR)
    }

    /// Written aside and moved into place, so that the file is never left half written.
    fn save(&self, totals: &BTreeMap<String, Totals>) -> std::io::Result<()> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        let aside = file.with_extension("tmp");
        std::fs::write(&aside, serde_json::to_vec_pretty(totals)?)?;
        std::fs::rename(aside, file)
    }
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
