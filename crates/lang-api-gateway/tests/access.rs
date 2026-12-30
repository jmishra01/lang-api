//! Gateway keys and the limits on them.

use std::time::{Duration, Instant};

use lang_api_gateway::access::{Access, Caller, Refusal};

fn caller(name: &str, team: Option<&str>, limit: Option<u32>) -> Caller {
    Caller {
        name: name.into(),
        secret: format!("{name}-secret"),
        team: team.map(str::to_owned),
        requests_per_minute: limit,
    }
}

#[test]
fn only_the_gateways_keys_are_let_in() {
    let now = Instant::now();
    assert_eq!(Access::default().admit(None, now).map(drop), Ok(()));

    let access = Access::new(vec![caller("a", None, None), caller("b", None, None)], [].into());

    assert_eq!(access.admit(Some("a-secret"), now).map(drop), Ok(()));
    assert_eq!(access.admit(Some("b-secret"), now).map(drop), Ok(()));
    assert_eq!(access.admit(Some("a-secreT"), now).map(drop), Err(Refusal::Unknown));
    assert_eq!(access.admit(None, now).map(drop), Err(Refusal::Unknown));
}

#[test]
fn a_key_has_its_requests_a_minute() {
    let access = Access::new(vec![caller("a", None, Some(2))], [].into());
    let start = Instant::now();
    let after = |seconds| {
        access
            .admit(Some("a-secret"), start + Duration::from_secs(seconds))
            .map(drop)
    };

    assert_eq!((after(0), after(0)), (Ok(()), Ok(())));
    assert_eq!(after(0), Err(Refusal::Limited(Duration::from_secs(30))));
    assert_eq!(after(30), Ok(()));
    assert!(after(31).is_err());
}

#[test]
fn a_team_shares_its_limit() {
    let access = Access::new(
        vec![caller("a", Some("t"), Some(1)), caller("b", Some("t"), None)],
        [("t".to_owned(), 2)].into(),
    );
    let now = Instant::now();

    assert_eq!(access.admit(Some("a-secret"), now).map(drop), Ok(()));
    // Refused for its own limit, which leaves the team's alone.
    assert!(access.admit(Some("a-secret"), now).is_err());
    assert_eq!(access.admit(Some("b-secret"), now).map(drop), Ok(()));
    assert!(access.admit(Some("b-secret"), now).is_err());
}
