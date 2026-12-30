//! Reading the gateway's config file.

use lang_api_gateway::access::Refusal;
use lang_api_gateway::config::load;
use lang_api_gateway::routing::Target;
use std::time::Instant;

fn env(name: &str) -> Option<String> {
    (name == "KEY").then(|| "secret".to_owned())
}

fn error(text: &str) -> String {
    load(text, env).err().unwrap()
}

#[test]
fn providers_and_aliases_are_read() {
    let (client, routing, access) = load(
        r#"
        [providers.work]
        api = "anthropic"
        key_env = "KEY"

        [providers.local]
        api = "openai-chat"
        base_url = "http://localhost:11434/v1"

        [models]
        fast = "local:llama3.2:1b"
        spread = [{ model = "work:a", weight = 2 }, "local:b"]

        [routing]
        cooldown_seconds = 5

        [keys.ci]
        key_env = "KEY"
        team = "research"
        requests_per_minute = 1

        [teams.research]
        "#,
        env,
    )
    .unwrap();

    assert_eq!(client.protocol_of("work:m").unwrap(), "anthropic-messages");
    assert_eq!(routing.targets("fast"), [Target::new("local:llama3.2:1b")]);
    let spread = routing.targets("spread");
    assert_eq!((spread[0].weight, spread[1].weight), (Some(2), None));
    let now = Instant::now();
    assert_eq!(access.admit(Some("secret"), now), Ok(()));
    assert!(matches!(access.admit(Some("secret"), now), Err(Refusal::Limited(_))));
    // Only what the file names is there.
    assert!(client.protocol_of("openai:m").is_err());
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

    // A key written into the file is refused without being repeated.
    let leaked = error(&format!("{provider}api_key = \"sk-very-secret\""));
    assert!(leaked.contains("line 3") && leaked.contains("api_key"), "{leaked}");
    assert!(!leaked.contains("very-secret"), "{leaked}");
}
