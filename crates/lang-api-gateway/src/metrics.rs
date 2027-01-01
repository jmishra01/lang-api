//! What the gateway has done, in the text format that Prometheus reads.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use lang_api::Usage;

use crate::access::Who;

/// Upper bounds of the duration histogram, in seconds.
const BUCKETS: [f64; 10] = [0.1, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0, 120.0, 300.0];

/// Each counter, with what it says.
const COUNTERS: [(&str, &str); 5] = [
    (REQUESTS, "Requests, by the status they got."),
    (TOKENS, "Tokens that providers reported."),
    (COST, "Dollars spent on models that have a price."),
    (CACHE_HITS, "Requests answered from the cache."),
    (
        FAILURES,
        "Calls to providers that failed, including those another target made up for.",
    ),
];
const REQUESTS: &str = "lang_api_gateway_requests_total";
const TOKENS: &str = "lang_api_gateway_tokens_total";
const COST: &str = "lang_api_gateway_cost_usd_total";
const CACHE_HITS: &str = "lang_api_gateway_cache_hits_total";
const FAILURES: &str = "lang_api_gateway_provider_failures_total";
const DURATION: &str = "lang_api_gateway_reply_duration_seconds";

/// Counts since the gateway started.
#[derive(Default)]
pub struct Metrics {
    held: Mutex<Held>,
}

#[derive(Default)]
struct Held {
    /// By name and labels.
    counters: BTreeMap<(&'static str, String), f64>,
    /// By labels.
    durations: BTreeMap<String, Histogram>,
}

#[derive(Default)]
struct Histogram {
    buckets: [u64; BUCKETS.len()],
    count: u64,
    sum: f64,
}

impl Metrics {
    fn add(&self, name: &'static str, labels: &[(&str, &str)], amount: f64) {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        *held.counters.entry((name, written(labels))).or_default() += amount;
    }

    pub fn request(&self, who: &Who, status: u16) {
        let status = status.to_string();
        let mut labels = owner(who).to_vec();
        labels.push(("status", &status));
        self.add(REQUESTS, &labels, 1.0);
    }

    /// What one reply used, and what it cost if the model has a price.
    pub fn usage(&self, who: &Who, model: &str, usage: Usage, cost: Option<f64>) {
        let cached = usage.cached_input_tokens.min(usage.input_tokens);
        let written = usage.cache_write_tokens.min(usage.input_tokens - cached);
        let kinds = [
            ("input", usage.input_tokens - cached - written),
            ("cached_input", cached),
            ("cache_write", written),
            ("output", usage.output_tokens),
        ];
        let [key, team] = owner(who);
        for (kind, tokens) in kinds {
            self.add(TOKENS, &[("model", model), key, team, ("type", kind)], tokens as f64);
        }
        if let Some(cost) = cost {
            self.add(COST, &[("model", model), key, team], cost);
        }
    }

    pub fn cache_hit(&self, who: &Who) {
        self.add(CACHE_HITS, &owner(who), 1.0);
    }

    /// `kind` is the provider's status, `login` when there was no token to send it, or `transport`
    /// when there was no usable reply.
    pub fn failure(&self, provider: &str, kind: &str) {
        self.add(FAILURES, &[("provider", provider), ("kind", kind)], 1.0);
    }

    fn duration(&self, model: &str, stream: bool, took: Duration) {
        let labels = written(&[("model", model), ("stream", if stream { "true" } else { "false" })]);
        let seconds = took.as_secs_f64();
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let histogram = held.durations.entry(labels).or_default();
        for (bucket, bound) in histogram.buckets.iter_mut().zip(BUCKETS) {
            *bucket += u64::from(seconds <= bound);
        }
        histogram.count += 1;
        histogram.sum += seconds;
    }

    /// Everything counted so far.
    pub fn render(&self) -> String {
        let held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let mut text = String::new();
        // Writing to a string cannot fail.
        for (name, help) in COUNTERS {
            let _ = writeln!(text, "# HELP {name} {help}\n# TYPE {name} counter");
            for ((_, labels), value) in held.counters.iter().filter(|((of, _), _)| *of == name) {
                let _ = writeln!(text, "{name}{{{labels}}} {value}");
            }
        }
        let _ = writeln!(
            text,
            "# HELP {DURATION} Time from a request to the end of its reply.\n# TYPE {DURATION} histogram"
        );
        for (labels, histogram) in &held.durations {
            for (bucket, bound) in histogram.buckets.iter().zip(BUCKETS) {
                let _ = writeln!(text, "{DURATION}_bucket{{{labels},le=\"{bound}\"}} {bucket}");
            }
            let count = histogram.count;
            let _ = writeln!(text, "{DURATION}_bucket{{{labels},le=\"+Inf\"}} {count}");
            let _ = writeln!(text, "{DURATION}_sum{{{labels}}} {}", histogram.sum);
            let _ = writeln!(text, "{DURATION}_count{{{labels}}} {count}");
        }
        text
    }
}

fn owner(who: &Who) -> [(&str, &str); 2] {
    [
        ("key", who.key.as_deref().unwrap_or("")),
        ("team", who.team.as_deref().unwrap_or("")),
    ]
}

fn written(labels: &[(&str, &str)]) -> String {
    let escaped = |value: &str| value.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n");
    let labels: Vec<String> = labels
        .iter()
        .map(|(name, value)| format!("{name}=\"{}\"", escaped(value)))
        .collect();
    labels.join(",")
}

/// Times one reply, and records it when dropped, which for a stream is when its last piece has
/// gone or the client has. One that no model answered is not recorded.
pub(crate) struct Timer {
    metrics: Arc<Metrics>,
    start: Instant,
    pub(crate) model: Option<String>,
    pub(crate) stream: bool,
}

impl Timer {
    pub(crate) fn start(metrics: Arc<Metrics>) -> Self {
        Self {
            metrics,
            start: Instant::now(),
            model: None,
            stream: false,
        }
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        if let Some(model) = &self.model {
            self.metrics.duration(model, self.stream, self.start.elapsed());
        }
    }
}
