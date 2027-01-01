//! A provider that the gateway logs in to with a token.

#[path = "../../lang-api/tests/common/server.rs"]
mod server;

use std::time::Duration;

use lang_api::protocol::OpenAiChat;
use lang_api::{Auth, Client};
use lang_api_gateway::Setup;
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
