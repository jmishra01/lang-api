//! Costs and budgets.

use std::num::NonZeroU64;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use lang_api::Usage;
use lang_api_gateway::access::{Owner, Who};
use lang_api_gateway::spend::{Budget, Period, Price, Spend};

/// 2026-01-31 at noon, UTC.
fn noon() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_769_860_800)
}

fn who() -> Who {
    Who {
        key: Some("ci".into()),
        team: Some("research".into()),
    }
}

fn spend(file: Option<std::path::PathBuf>, per: Period) -> Spend {
    let price = Price {
        input: 2.0,
        output: 10.0,
        cached_input: Some(0.5),
        ..Price::default()
    };
    Spend::new(
        [("a:m".to_owned(), price)].into(),
        [(Owner::Team("research".into()), Budget { usd: 0.01, per })].into(),
        file,
    )
}

/// 1000 input tokens, 400 of them cached, and 500 output tokens: $0.0064 at the price above.
fn usage() -> Usage {
    let mut usage = Usage::default();
    (usage.input_tokens, usage.cached_input_tokens, usage.output_tokens) = (1000, 400, 500);
    usage
}

#[test]
fn costs_add_up_until_the_budget_is_used() {
    let spend = spend(None, Period::Month);
    let team = Owner::Team("research".into());

    spend.record(&who(), "a:m", usage(), noon());
    assert!((spend.spent(&team, Period::Month, noon()) - 0.0064).abs() < 1e-9);
    assert!(spend.exhausted(&who(), noon()).is_none());

    spend.record(&who(), "a:m", usage(), noon());
    // The month ends twelve hours later, and then it starts again.
    let half_a_day = Duration::from_secs(12 * 3600);
    assert_eq!(spend.exhausted(&who(), noon()), Some((Period::Month, half_a_day)));
    assert!(spend.exhausted(&who(), noon() + half_a_day).is_none());
    let own = Owner::Key("ci".into());
    assert!((spend.spent(&own, Period::Day, noon()) - 0.0128).abs() < 1e-9);
    assert_eq!(spend.spent(&own, Period::Day, noon() + half_a_day), 0.0);
}

#[test]
fn cache_writes_cost_more() {
    let mut usage = Usage::default();
    usage.input_tokens = 1_000_000;
    usage.cache_write_tokens = 1_000_000;
    let price = Price {
        input: 10.0,
        ..Price::default()
    };
    let set = Price {
        cache_write_hour: Some(15.0),
        ..price
    };
    let spend = Spend::new(
        [("a:m".to_owned(), price), ("a:set".to_owned(), set)].into(),
        [].into(),
        None,
    );

    assert_eq!(spend.record(&who(), "a:m", usage, noon()), Some(12.5));
    usage.cache_write_hour_tokens = 1_000_000;
    assert_eq!(spend.record(&who(), "a:m", usage, noon()), Some(20.0));
    assert_eq!(spend.record(&who(), "a:set", usage, noon()), Some(15.0));
}

#[test]
fn a_long_prompt_costs_more_for_the_whole_request() {
    let price = Price {
        input: 2.0,
        output: 10.0,
        cached_input: Some(0.5),
        long_prompt: NonZeroU64::new(1000),
        ..Price::default()
    };
    let spend = Spend::new([("a:m".to_owned(), price)].into(), [].into(), None);
    let cost = |usage| spend.record(&who(), "a:m", usage, noon()).unwrap();

    assert!((cost(usage()) - 0.0064).abs() < 1e-9);
    let mut long = usage();
    long.input_tokens = 1001;
    long.cache_write_tokens = 101;
    // Per million: 500 at 2, 400 at 0.5 and 101 at 2.5, twice; and 500 at 10, one and a half times.
    assert!((cost(long) - (2.0 * 1452.5 + 1.5 * 5000.0) / 1e6).abs() < 1e-9);
}

#[test]
fn what_was_spent_is_kept_in_the_file() {
    let file = std::env::temp_dir().join(format!("lang-api-spend-{}.json", std::process::id()));
    let _ = std::fs::remove_file(&file);

    let first = spend(Some(file.clone()), Period::Day);
    first.restore().unwrap();
    first.record(&who(), "a:m", usage(), noon());
    drop(first);
    let second = spend(Some(file.clone()), Period::Day);
    second.restore().unwrap();
    let team = Owner::Team("research".into());
    assert!((second.spent(&team, Period::Day, noon()) - 0.0064).abs() < 1e-9);

    std::fs::write(&file, "not what was written").unwrap();
    assert!(spend(Some(file.clone()), Period::Day).restore().is_err());
    std::fs::remove_file(file).unwrap();
}

#[test]
fn the_file_is_written_while_the_gateway_runs() {
    let file = std::env::temp_dir().join(format!("lang-api-spend-runs-{}.json", std::process::id()));
    let _ = std::fs::remove_file(&file);
    let spend = spend(Some(file.clone()), Period::Day);
    spend.restore().unwrap();

    // The second change comes after a write, not before the first.
    for total in ["6400000", "12800000"] {
        spend.record(&who(), "a:m", usage(), noon());
        let start = std::time::Instant::now();
        while !std::fs::read_to_string(&file).unwrap().contains(total) {
            assert!(start.elapsed() < Duration::from_secs(10), "{total} was not saved");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    drop(spend);
    std::fs::remove_file(file).unwrap();
}

#[test]
fn nothing_is_lost_when_many_requests_end_together() {
    let file = std::env::temp_dir().join(format!("lang-api-spend-many-{}.json", std::process::id()));
    let _ = std::fs::remove_file(&file);
    let first = spend(Some(file.clone()), Period::Day);
    first.restore().unwrap();

    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                for _ in 0..500 {
                    first.record(&who(), "a:m", usage(), noon());
                }
            });
        }
    });
    drop(first);

    let second = spend(Some(file.clone()), Period::Day);
    second.restore().unwrap();
    let team = Owner::Team("research".into());
    assert!((second.spent(&team, Period::Day, noon()) - 4000.0 * 0.0064).abs() < 1e-6);
    drop(second);
    std::fs::remove_file(file).unwrap();
}

/// Two keys send the same request, then the output price doubles and one of them sends it again.
#[test]
fn a_new_price_does_not_change_what_was_spent() {
    let file = std::env::temp_dir().join(format!("lang-api-spend-price-{}.json", std::process::id()));
    let _ = std::fs::remove_file(&file);
    let at = |output| {
        let price = Price {
            input: 2.0,
            output,
            ..Price::default()
        };
        let spend = Spend::new([("a:m".to_owned(), price)].into(), [].into(), Some(file.clone()));
        spend.restore().unwrap();
        spend
    };
    let key = |name: &str| Who {
        key: Some(name.into()),
        team: Some("research".into()),
    };
    let mut usage = Usage::default();
    (usage.input_tokens, usage.output_tokens) = (1000, 100);
    let yesterday = noon() - Duration::from_secs(24 * 3600);

    let before = at(8.0);
    assert_eq!(before.record(&key("one"), "a:m", usage, yesterday), Some(0.0028));
    assert_eq!(before.record(&key("two"), "a:m", usage, yesterday), Some(0.0028));

    // Prices are read when the gateway starts, so a new one comes with a restart.
    drop(before);
    let after = at(16.0);
    let month = |owner| after.spent(&owner, Period::Month, noon());
    assert!((month(Owner::Team("research".into())) - 0.0056).abs() < 1e-9);
    assert_eq!(after.record(&key("one"), "a:m", usage, noon()), Some(0.0036));
    assert!((month(Owner::Key("one".into())) - 0.0064).abs() < 1e-9);
    assert!((month(Owner::Key("two".into())) - 0.0028).abs() < 1e-9);
    assert!((month(Owner::Team("research".into())) - 0.0092).abs() < 1e-9);
    drop(after);
    std::fs::remove_file(file).unwrap();
}
