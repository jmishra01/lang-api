//! Costs and budgets.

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
fn what_was_spent_is_kept_in_the_file() {
    let file = std::env::temp_dir().join(format!("lang-api-spend-{}.json", std::process::id()));
    let _ = std::fs::remove_file(&file);

    let first = spend(Some(file.clone()), Period::Day);
    first.restore().unwrap();
    first.record(&who(), "a:m", usage(), noon());
    let second = spend(Some(file.clone()), Period::Day);
    second.restore().unwrap();
    let team = Owner::Team("research".into());
    assert!((second.spent(&team, Period::Day, noon()) - 0.0064).abs() < 1e-9);

    std::fs::write(&file, "not what was written").unwrap();
    assert!(spend(Some(file.clone()), Period::Day).restore().is_err());
    std::fs::remove_file(file).unwrap();
}
