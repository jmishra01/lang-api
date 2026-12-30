//! Keeping replies.

use std::time::{Duration, Instant};

use lang_api_gateway::cache::Cache;

#[test]
fn a_reply_is_kept_until_it_runs_out_or_room_is_needed() {
    // Room for two entries of four bytes.
    let cache = Cache::new(Duration::from_secs(10), 8);
    let start = Instant::now();
    let after = |seconds| start + Duration::from_secs(seconds);
    let get = |request, seconds| cache.get(request, after(seconds)).map(|reply| reply.to_string());

    cache.put("a?", "A.", start);
    cache.put("b?", "B.", after(1));
    assert_eq!(get("a?", 9), Some("A.".into()));
    assert_eq!(get("a?", 10), None);

    cache.put("b?", "b!", after(2));
    cache.put("c?", "C.", after(3));
    assert_eq!(
        (get("a?", 3), get("b?", 3), get("c?", 3)),
        (None, Some("b!".into()), Some("C.".into()))
    );

    cache.put("d?", "too long to keep", after(4));
    assert_eq!((get("d?", 4), get("c?", 4)), (None, Some("C.".into())));
    assert!(!Cache::default().is_on());
}
