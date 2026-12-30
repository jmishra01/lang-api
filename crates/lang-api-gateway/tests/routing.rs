//! The order in which a name's targets are tried.

use std::time::Duration;

use lang_api_gateway::routing::{Routing, Target};

fn weighted(model: &str, weight: u32) -> Target {
    Target {
        model: model.into(),
        weight: Some(weight),
    }
}

fn routing(targets: Vec<Target>, cooldown: u64) -> Routing {
    Routing::new([("m".to_owned(), targets)].into(), Duration::from_secs(cooldown))
}

#[test]
fn weights_share_the_requests_and_the_rest_wait() {
    let routing = routing(vec![Target::new("spare"), weighted("a", 3), weighted("b", 1)], 30);

    let plans: Vec<Vec<String>> = (0..8).map(|_| routing.plan("m")).collect();

    let firsts = |model| plans.iter().filter(|plan| plan[0] == model).count();
    assert_eq!((firsts("a"), firsts("b")), (6, 2));
    assert!(plans.iter().all(|plan| plan.len() == 3 && plan[2] == "spare"));
    assert_eq!(routing.plan("openai:x"), ["openai:x"]);
}

#[test]
fn a_target_that_failed_goes_last_until_it_has_rested() {
    let ordered = routing(vec![Target::new("a"), Target::new("b")], 30);
    ordered.failed("a", None);
    assert_eq!(ordered.plan("m"), ["b", "a"]);

    let never = routing(vec![Target::new("a"), Target::new("b")], 0);
    never.failed("a", None);
    assert_eq!(never.plan("m"), ["a", "b"]);
}
