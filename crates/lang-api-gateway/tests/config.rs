//! Reading the gateway's config file.

use lang_api_gateway::config::load;

fn env(name: &str) -> Option<String> {
    (name == "KEY").then(|| "secret".to_owned())
}

fn error(text: &str) -> String {
    load(text, env).err().unwrap()
}

#[test]
fn providers_and_aliases_are_read() {
    let (client, models) = load(
        r#"
        [providers.work]
        api = "anthropic"
        key_env = "KEY"

        [providers.local]
        api = "openai-chat"
        base_url = "http://localhost:11434/v1"

        [models]
        fast = "local:llama3.2:1b"
        "#,
        env,
    )
    .unwrap();

    assert_eq!(client.protocol_of("work:m").unwrap(), "anthropic-messages");
    assert_eq!(client.protocol_of(&models["fast"]).unwrap(), "openai-chat");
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

    // A key written into the file is refused without being repeated.
    let leaked = error(&format!("{provider}api_key = \"sk-very-secret\""));
    assert!(leaked.contains("line 3") && leaked.contains("api_key"), "{leaked}");
    assert!(!leaked.contains("very-secret"), "{leaked}");
}
