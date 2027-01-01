//! How the gateway tells cloud platforms who is asking.

#[path = "../../lang-api/tests/common/server.rs"]
mod server;

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::rsa::{KeyPair, KeySize};
use base64::Engine;

use lang_api::protocol::OpenAiChat;
use lang_api::{Auth, Client, Request};
use lang_api_gateway::Setup;
use lang_api_gateway::config::load;
use lang_api_gateway::routing::{Routing, Target};
use serde_json::json;
use server::serve_each;

#[tokio::test]
async fn a_failed_login_is_kept_from_the_client_and_the_next_model_is_tried() {
    let reply = r#"{"id":"c","model":"m","choices":[{"message":{"role":"assistant","content":"hi"},"finish_reason":"stop"}],"usage":{}}"#;
    let (provider, requests) = serve_each(vec![("200 OK", "", reply)]);
    let auth = Auth::token(|| async { Err::<String, _>("signed out of tenant 7") });
    let client = Client::new()
        .provider_with("azure", OpenAiChat::default(), auth, &*provider)
        .provider_at("local", OpenAiChat::compatible(), "", provider);
    let mut setup = Setup::new(client);
    let targets = ["azure:m", "local:m"].map(Target::new).into();
    setup.routing = Routing::new([("safe".to_owned(), targets)].into(), Duration::from_secs(60));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1/chat/completions", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, lang_api_gateway::router(setup)).await.unwrap() });
    let ask = async |model: &str| {
        let body = json!({ "model": model, "messages": [{ "role": "user", "content": "hi" }] });
        reqwest::Client::new().post(&url).json(&body).send().await.unwrap()
    };

    let alone = ask("azure:m").await;
    let routed = ask("safe").await;

    assert_eq!(alone.status(), 502);
    let said = alone.text().await.unwrap();
    assert!(said.contains("could not log in") && !said.contains("tenant"));
    assert_eq!(routed.status(), 200);
    assert_eq!(requests.join().unwrap().len(), 1);
}

/// Stopped when dropped, also if the test fails.
struct Gateway(Child);

impl Drop for Gateway {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

// The provider's replies are made from Google's documentation, not recorded.
#[tokio::test]
async fn a_google_cloud_login_is_found_and_kept() {
    let token = r#"{"access_token":"from-google","expires_in":3600,"token_type":"Bearer"}"#;
    let reply = r#"{"id":"i","model":"m","status":"completed","steps":[{"type":"model_output","content":[{"type":"text","text":"hi"}]}],"usage":{}}"#;
    let (google, requests) = serve_each([token, reply, reply].map(|body| ("200 OK", "", body)).into());

    let key = KeyPair::generate(KeySize::Rsa2048).unwrap();
    let key: Pkcs8V1Der = key.as_der().unwrap();
    let key = base64::engine::general_purpose::STANDARD.encode(key.as_ref());
    let account = json!({
        "type": "service_account",
        "project_id": "p",
        "private_key_id": "1",
        "private_key": format!("-----BEGIN PRIVATE KEY-----\n{key}\n-----END PRIVATE KEY-----\n"),
        "client_email": "gateway@p.iam.gserviceaccount.com",
        "token_uri": format!("{google}/token"),
    });
    let folder = std::env::temp_dir().join(format!("lang-api-login-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("account.json"), account.to_string()).unwrap();
    let config = format!(
        "[providers.vertex]\napi = \"gemini\"\nlogin = \"google-cloud\"\nbase_url = \"{google}/projects/p/locations/global\"\n"
    );
    std::fs::write(folder.join("gateway.toml"), config).unwrap();

    let process = Command::new(env!("CARGO_BIN_EXE_lang-api-gateway"))
        .current_dir(&folder)
        .env("LANG_API_GATEWAY_CONFIG", "gateway.toml")
        .env("LANG_API_GATEWAY_ADDRESS", "127.0.0.1:0")
        .env("GOOGLE_APPLICATION_CREDENTIALS", "account.json")
        .env_remove("LANG_API_GATEWAY_KEY")
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut gateway = Gateway(process);
    let mut log = BufReader::new(gateway.0.stderr.take().unwrap()).lines();
    let first = log.next().unwrap().unwrap();
    let url = first.strip_prefix("listening on ").expect(&first);

    for _ in 0..2 {
        let body = json!({ "model": "vertex:m", "messages": [{ "role": "user", "content": "hi" }] });
        let url = format!("{url}/v1/chat/completions");
        let answer = reqwest::Client::new().post(url).json(&body).send().await.unwrap();
        assert_eq!(answer.status(), 200, "{}", answer.text().await.unwrap());
    }

    std::fs::remove_dir_all(&folder).unwrap();
    let requests = requests.join().unwrap();
    assert!(requests[0].starts_with("POST /v1/token "));
    for request in &requests[1..] {
        assert!(request.starts_with("POST /v1/projects/p/locations/global/interactions "));
        assert!(request.contains("authorization: Bearer from-google"));
        assert!(!request.contains("x-goog-api-key"));
    }
}

#[tokio::test]
async fn each_api_of_bedrock_gets_the_key_and_the_model_as_named() {
    let response = r#"{"id":"r","model":"m","status":"completed","output":[],"usage":{}}"#;
    let chat = r#"{"id":"c","model":"m","choices":[{"message":{"role":"assistant","content":"hi"},"finish_reason":"stop"}],"usage":{}}"#;
    let message = r#"{"id":"a","model":"m","content":[{"type":"text","text":"hi"}],"stop_reason":"end_turn","usage":{"input_tokens":1,"output_tokens":1}}"#;
    let (url, requests) = serve_each([response, chat, message].map(|body| ("200 OK", "", body)).into());
    let config = ["bedrock", "bedrock-chat", "bedrock-anthropic"]
        .map(|api| format!("[providers.{api}]\napi = \"{api}\"\nbase_url = \"{url}\"\nkey_env = \"KEY\"\n"))
        .concat();
    let client = load(&config, |_| Some("aws-key".to_owned())).unwrap().client;

    for model in [
        "bedrock:us.openai.gpt-6-luna",
        // The names of some models there hold a colon.
        "bedrock-chat:openai.gpt-oss-120b-1:0",
        "bedrock-anthropic:global.anthropic.claude-haiku-5-5",
    ] {
        let mut request = Request::new(model).user("hi");
        request.max_output_tokens = Some(10);
        client.send(&request).await.unwrap();
    }

    let requests = requests.join().unwrap();
    for (request, path, model) in [
        (&requests[0], "responses", "us.openai.gpt-6-luna"),
        (&requests[1], "chat/completions", "openai.gpt-oss-120b-1:0"),
        (&requests[2], "messages", "global.anthropic.claude-haiku-5-5"),
    ] {
        assert!(request.starts_with(&format!("POST /v1/{path} ")));
        assert!(request.contains("authorization: Bearer aws-key"));
        assert!(request.contains(&format!("\"model\":\"{model}\"")));
    }
    assert!(requests[1].contains("max_completion_tokens"));
}
