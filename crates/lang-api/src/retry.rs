//! When to try a request again, and how long to wait first.

use std::hash::{BuildHasher, RandomState};
use std::time::{Duration, SystemTime};

use reqwest::header::{HeaderMap, RETRY_AFTER};

const FIRST_BACKOFF: Duration = Duration::from_millis(500);
const MAX_BACKOFF: Duration = Duration::from_secs(8);
/// A provider asking for longer than this gets no retry: the caller should decide what to do.
const MAX_WAIT: Duration = Duration::from_secs(60);

/// OpenAI and Anthropic say outright with `x-should-retry`; otherwise the status decides.
pub(crate) fn is_retryable(status: u16, headers: &HeaderMap) -> bool {
    match headers.get("x-should-retry").and_then(|value| value.to_str().ok()) {
        Some("true") => true,
        Some("false") => false,
        _ => matches!(status, 408 | 409 | 429 | 500..=599),
    }
}

/// `retry-after-ms`, or `retry-after` in either of its forms: seconds or a date.
pub(crate) fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let text = |name: &str| headers.get(name)?.to_str().ok();
    if let Some(millis) = text("retry-after-ms").and_then(|value| value.parse().ok()) {
        return Some(Duration::from_millis(millis));
    }
    let value = text(RETRY_AFTER.as_str())?;
    if let Ok(seconds) = value.parse::<f64>() {
        return Duration::try_from_secs_f64(seconds).ok();
    }
    let date = httpdate::parse_http_date(value).ok()?;
    Some(date.duration_since(SystemTime::now()).unwrap_or_default())
}

/// The wait before retry number `attempt`, counting from 0, or `None` to give up.
pub(crate) fn delay(attempt: u32, retry_after: Option<Duration>) -> Option<Duration> {
    match retry_after {
        Some(wait) => (wait <= MAX_WAIT).then_some(wait),
        None => {
            let full = FIRST_BACKOFF
                .saturating_mul(2u32.saturating_pow(attempt))
                .min(MAX_BACKOFF);
            // Up to a quarter less, so callers that failed together do not retry together.
            let random = RandomState::new().hash_one(attempt) % 1000;
            Some(full - full.mul_f64(random as f64 / 4000.0))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(name: &'static str, value: &str) -> HeaderMap {
        HeaderMap::from_iter([(name.parse().unwrap(), value.parse().unwrap())])
    }

    #[test]
    fn reads_every_form_of_retry_after() {
        let wait = |name, value| retry_after(&headers(name, value));

        assert_eq!(wait("retry-after-ms", "250"), Some(Duration::from_millis(250)));
        assert_eq!(wait("retry-after", "1.5"), Some(Duration::from_millis(1500)));
        assert_eq!(
            wait("retry-after", "Wed, 21 Oct 2015 07:28:00 GMT"),
            Some(Duration::ZERO)
        );
        assert_eq!(wait("retry-after", "-1"), None);
        assert_eq!(wait("retry-after", "soon"), None);
    }

    #[test]
    fn backoff_doubles_up_to_a_cap_and_long_waits_give_up() {
        for (attempt, full) in [(0, 500), (1, 1000), (10, 8000), (u32::MAX, 8000)] {
            let (wait, full) = (delay(attempt, None).unwrap(), Duration::from_millis(full));
            // Compared as durations: in whole milliseconds, the shortest waits round down to the limit.
            assert!(wait > full * 3 / 4 && wait <= full, "{attempt}: {wait:?}");
        }
        assert_eq!(delay(0, Some(MAX_WAIT)), Some(MAX_WAIT));
        assert_eq!(delay(0, Some(MAX_WAIT + Duration::from_secs(1))), None);
    }

    #[test]
    fn the_provider_can_overrule_the_status() {
        assert!(is_retryable(529, &HeaderMap::new()));
        assert!(!is_retryable(400, &HeaderMap::new()));
        assert!(is_retryable(400, &headers("x-should-retry", "true")));
        assert!(!is_retryable(429, &headers("x-should-retry", "false")));
    }
}
