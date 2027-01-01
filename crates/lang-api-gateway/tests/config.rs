//! Reading the gateway's config file.

use lang_api::Usage;
use lang_api_gateway::access::{Refusal, Who};
use lang_api_gateway::config::load;
use lang_api_gateway::routing::Target;
use std::time::{Instant, SystemTime};

fn env(name: &str) -> Option<String> {
    (name == "KEY").then(|| "secret".to_owned())
}

fn error(text: &str) -> String {
    load(text, env).err().unwrap()
}

#[test]
fn providers_and_aliases_are_read() {
    let setup = load(
        r#"
        [providers.work]
        api = "anthropic"
        key_env = "KEY"
        pass = ["service_tier"]

        [providers.local]
        api = "openai-chat"
        base_url = "http://localhost:11434/v1"

        [models]
        fast = "local:llama3.2:1b"
        spread = [{ model = "work:a", weight = 2 }, "local:b"]

        [limits."work:a"]
        context = 100

        [routing]
        cooldown_seconds = 5

        [keys.ci]
        key_env = "KEY"
        team = "research"
        models = ["fast", "work:a"]
        requests_per_minute = 1

        [teams.research]
        budget = { usd = 5, per = "month" }

        [prices."work:a"]
        input = 3.0
        output = 15.0

        [cache]
        ttl_seconds = 60

        [metrics]
        keys = ["ci"]

        [guardrails]
        redact_secrets = true

        [spend]
        file = "spend.json"
        "#,
        env,
    )
    .unwrap();
    assert!(setup.cache.is_on());
    assert_eq!(setup.guardrails.len(), 1);
    assert_eq!(setup.passed["work"], ["service_tier"]);
    assert_eq!(setup.metrics, Some(vec!["ci".to_owned()]));
    let (client, routing, access, spend) = (setup.client, setup.routing, setup.access, setup.spend);

    assert_eq!(client.protocol_of("work:m").unwrap(), "anthropic-messages");
    assert_eq!(routing.targets("fast"), [Target::new("local:llama3.2:1b")]);
    assert!(routing.has_room("work:a", 90, 10) && !routing.has_room("work:a", 90, 11));
    let spread = routing.targets("spread");
    assert_eq!((spread[0].weight, spread[1].weight), (Some(2), None));
    let now = Instant::now();
    let who = access.admit(Some("secret"), now).unwrap();
    assert!(access.may_use(&who, "fast") && !access.may_use(&who, "work:b"));
    assert!(spend.budgeted(&who) && spend.priced("work:a") && !spend.priced("local:b"));
    assert!(matches!(access.admit(Some("secret"), now), Err(Refusal::Limited(_))));
    // Only what the file names is there.
    assert!(client.protocol_of("openai:m").is_err());
}

/// The guide adds to one file step by step, so each step has to load with those before it.
#[test]
fn the_file_in_the_guide_loads() {
    let guide = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/gateway.md");
    let guide = std::fs::read_to_string(guide).unwrap();
    let steps: Vec<&str> = guide
        .split("```toml\n")
        .skip(1)
        .map(|rest| rest.split("```").next().unwrap())
        .collect();
    // Each variable holds a key of its own.
    let env = |name: &str| Some(name.to_owned());

    assert!(steps.len() > 1);
    for end in 1..=steps.len() {
        let loaded = load(&steps[..end].concat(), env);
        assert!(loaded.is_ok(), "{end}: {:?}", loaded.err());
    }
}

#[test]
fn unset_cache_write_prices_are_those_of_the_provider() {
    let provider = |name: &str, api: &str| {
        format!(
            "[providers.{name}]\napi = \"{api}\"\nkey_env = \"KEY\"\n\
             [prices.\"{name}:m\"]\ninput = 1\noutput = 0\nlong_prompt = 2000000\n"
        )
    };
    let text = provider("a", "anthropic") + &provider("o", "openai");
    let set = text.clone() + "cache_write = 3\ncache_write_hour = 4\n";
    // A million tokens written for the usual time, and a million for longer.
    let mut usage = Usage::default();
    (usage.input_tokens, usage.cache_write_tokens) = (2_000_000, 2_000_000);
    usage.cache_write_hour_tokens = 1_000_000;
    let who = Who { key: None, team: None };
    let cost = |text: &str, model: &str, usage| {
        let spend = load(text, env).unwrap().spend;
        spend.record(&who, model, usage, SystemTime::now())
    };

    assert_eq!(cost(&text, "a:m", usage), Some(3.25));
    assert_eq!(cost(&text, "o:m", usage), Some(3.75));
    assert_eq!(cost(&set, "o:m", usage), Some(7.0));
    // One token more makes it a long prompt.
    usage.input_tokens += 1;
    assert_eq!(cost(&text, "o:m", usage), Some(7.500002));
}

#[test]
fn azure_needs_an_address_and_a_key() {
    let azure = |rest: &str| format!("[providers.a]\napi = \"azure\"\n{rest}");
    let (url, key) = ("base_url = \"http://localhost\"\n", "key_env = \"KEY\"\n");

    assert!(error(&azure(key)).contains("needs base_url"));
    assert!(error(&azure(url)).contains("needs key_env"));
    let client = load(&azure(&format!("{url}{key}")), env).unwrap().client;
    assert_eq!(client.protocol_of("a:m").unwrap(), "openai-responses");
    let chat = azure(&format!("{url}{key}")).replace("azure", "azure-chat");
    let client = load(&chat, env).unwrap().client;
    assert_eq!(client.protocol_of("a:m").unwrap(), "openai-chat");
}

#[test]
fn bedrock_needs_a_place_and_a_key_or_login() {
    for (api, protocol) in [
        ("bedrock", "openai-responses"),
        ("bedrock-chat", "openai-chat"),
        ("bedrock-anthropic", "anthropic-messages"),
    ] {
        let bedrock = |rest: &str| format!("[providers.a]\napi = \"{api}\"\n{rest}");
        let (url, key) = ("base_url = \"http://localhost\"\n", "key_env = \"KEY\"\n");

        let (region, login) = ("region = \"us-east-1\"\n", "login = \"aws\"\n");

        assert!(error(&bedrock(key)).contains("needs region"));
        assert!(error(&bedrock(url)).contains("needs key_env"));
        assert!(error(&bedrock(&format!("{url}{login}"))).contains("needs region"));
        assert!(error(&bedrock(&format!("{region}{login}{key}"))).contains("both key_env and login"));
        assert!(error(&bedrock(&format!("{region}login = \"google-cloud\""))).contains("cannot use this login"));
        for rest in [
            format!("{url}{key}"),
            format!("{region}{key}"),
            format!("{region}{login}"),
            format!("{region}{url}{login}"),
        ] {
            let client = load(&bedrock(&rest), env).unwrap().client;
            assert_eq!(client.protocol_of("a:m").unwrap(), protocol);
        }
    }
}

#[test]
fn a_google_cloud_login_needs_an_address_and_no_key() {
    let google = |api: &str, rest: &str| format!("[providers.a]\napi = \"{api}\"\nlogin = \"google-cloud\"\n{rest}");
    let (url, key) = ("base_url = \"http://localhost\"\n", "key_env = \"KEY\"\n");

    assert!(error(&google("gemini", "")).contains("needs base_url"));
    assert!(error(&google("gemini", &format!("{url}{key}"))).contains("both key_env and login"));
    assert!(error(&google("azure", url)).contains("cannot use this login"));
    let aws = google("gemini", url).replace("google-cloud", "aws");
    assert!(error(&aws).contains("cannot use this login"));
    assert!(error(&google("gemini", &format!("{url}region = \"us\""))).contains("only Bedrock takes"));
    for (api, protocol) in [("gemini", "gemini-interactions"), ("anthropic", "anthropic-messages")] {
        let client = load(&google(api, url), env).unwrap().client;
        assert_eq!(client.protocol_of("a:m").unwrap(), protocol);
    }
}

#[test]
fn mistakes_are_reported() {
    let provider = "[providers.a]\napi = \"openai\"\n";

    assert!(error("providers = {}").contains("no providers"));
    assert!(error(provider).contains("needs key_env"));
    assert!(error(&format!("{provider}key_env = \"MISSING\"")).contains("MISSING"));
    assert!(error(&format!("{provider}key_env = \"KEY\"\n[models]\nfast = \"b:m\"")).contains("fast"));

    let keyed = format!("{provider}key_env = \"KEY\"\n[models]\n");
    assert!(error(&format!("{keyed}m = []")).contains("no target"));
    assert!(error(&format!("{keyed}m = [{{ model = \"a:x\", weight = 0 }}]")).contains("above 0"));
    assert!(error(&format!("{keyed}m = [\"a:x\", \"b:y\"]")).contains("\"b\""));

    let gated = format!("{provider}key_env = \"KEY\"\n[keys.a]\nkey_env = \"KEY\"\n");
    assert!(error(&format!("{gated}team = \"none\"")).contains("no team"));
    assert!(error(&format!("{gated}requests_per_minute = 0")).contains("above 0"));
    assert!(error(&format!("{gated}[teams.t]\nrequests_per_minute = 0")).contains("above 0"));
    assert!(error(&format!("{gated}[keys.b]\nkey_env = \"KEY\"")).contains("the same"));
    assert!(error(&format!("{gated}[keys.b]\nkey_env = \"MISSING\"")).contains("MISSING"));

    assert!(error(&format!("{gated}models = []")).contains("no model"));
    assert!(error(&format!("{gated}models = [\"nope\"]")).contains("nope"));

    let two = format!("{gated}[keys.b]\nkey_env = \"OTHER\"\n[metrics]");
    assert!(error(&two).contains("name the keys"));

    let budget = format!("{gated}budget = {{ usd = 1, per = \"day\" }}");
    assert!(error(&budget).contains("[spend] file"));
    assert!(error(&format!("{gated}budget = {{ usd = 0, per = \"day\" }}")).contains("above 0"));
    let price = format!("{provider}key_env = \"KEY\"\n[prices.\"a:m\"]\noutput = 1\n");
    assert!(error(&format!("{price}input = -1")).contains("below 0"));
    assert!(error(&format!("{price}input = 1\nlong_prompt = 0")).contains("long_prompt must be above 0"));

    let limits = format!("{provider}key_env = \"KEY\"\n[limits.");
    assert!(error(&format!("{limits}\"a:m\"]\ncontext = 0")).contains("above 0"));
    assert!(error(&format!("{limits}\"a:m\"]\ncontext = 1\noutput = 0")).contains("above 0"));
    assert!(error(&format!("{limits}fast]\ncontext = 1")).contains("fast"));

    let cache = format!("{provider}key_env = \"KEY\"\n[cache]\n");
    assert!(error(&format!("{cache}ttl_seconds = 0")).contains("above 0"));

    let scrape = format!("{provider}key_env = \"KEY\"\n[metrics]\nkeys = [\"nobody\"]");
    assert!(error(&scrape).contains("no key"));

    // A key written into the file is refused without being repeated.
    let leaked = error(&format!("{provider}api_key = \"sk-very-secret\""));
    assert!(leaked.contains("line 3") && leaked.contains("api_key"), "{leaked}");
    assert!(!leaked.contains("very-secret"), "{leaked}");
}
