//! Embeddings through the gateway, in front of a local server that stands in for a provider.

#[path = "../../lang-api/tests/common/server.rs"]
mod server;

use std::time::Duration;

use lang_api::Client;
use lang_api::protocol::{Anthropic, OpenAi, OpenAiChat};
use lang_api_gateway::Setup;
use lang_api_gateway::access::{Access, Caller, Owner};
use lang_api_gateway::cache::Cache;
use lang_api_gateway::guard::RedactSecrets;
use lang_api_gateway::routing::{Routing, Target};
use lang_api_gateway::spend::{Budget, Period, Price, Spend};
use reqwest::Response;
use serde_json::{Value, json};
use server::serve_each;

const REPLY: &str = r#"{"object":"list","data":[{"object":"embedding","embedding":[0.1,-1],"index":0}],"model":"m","usage":{"prompt_tokens":2,"total_tokens":2}}"#;

/// `same` stands for one model at two providers, `mixed` for two models.
fn setup(provider: &str) -> Setup {
    let client = Client::new()
        .provider_at("openai", OpenAi, "secret", provider)
        .provider_at("local", OpenAiChat::compatible(), "", provider)
        .provider_at("claude", Anthropic, "secret", provider)
        .max_retries(0);
    let mut setup = Setup::new(client);
    let names = [
        ("same", ["openai:m", "local:m"]),
        ("mixed", ["openai:m", "local:other"]),
    ];
    let names = names.map(|(name, targets)| (name.to_owned(), targets.map(Target::new).into()));
    setup.routing = Routing::new(names.into(), Duration::from_secs(60));
    setup
}

async fn start(setup: Setup) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, lang_api_gateway::router(setup)).await.unwrap() });
    url
}

async fn embed(url: &str, body: &Value) -> Response {
    let request = reqwest::Client::new().post(format!("{url}/v1/embeddings"));
    request.bearer_auth("k").json(body).send().await.unwrap()
}

async fn message_of(response: Response) -> String {
    let body: Value = response.json().await.unwrap();
    body["error"]["message"].as_str().unwrap().to_owned()
}

fn sent(request: &str) -> Value {
    serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap()
}

#[tokio::test]
async fn vectors_come_as_numbers_or_as_bytes() {
    let (provider, requests) = serve_each(vec![("200 OK", "", REPLY); 2]);
    let url = start(setup(&provider)).await;

    let numbers = embed(
        &url,
        &json!({ "model": "openai:m", "input": "hi", "dimensions": 2, "user": "u" }),
    )
    .await;
    let numbers = numbers.text().await.unwrap();
    // What OpenAI's own clients ask for.
    let bytes = embed(
        &url,
        &json!({ "model": "openai:m", "input": ["hi"], "encoding_format": "base64" }),
    )
    .await;
    let bytes: Value = bytes.json().await.unwrap();

    // Numbers are not made longer than they came.
    assert_eq!(
        numbers,
        REPLY
            .replace("[0.1,-1],\"index\":0", "[0.1,-1.0]")
            .replace("\"embedding\",", "\"embedding\",\"index\":0,")
    );
    assert_eq!(bytes["data"][0]["embedding"], "zczMPQAAgL8=");
    let requests = requests.join().unwrap();
    assert!(requests[0].starts_with("POST /v1/embeddings"));
    assert_eq!(
        sent(&requests[0]),
        json!({ "model": "m", "input": ["hi"], "dimensions": 2, "user": "u" })
    );
    assert_eq!(sent(&requests[1]), json!({ "model": "m", "input": ["hi"] }));
}

#[tokio::test]
async fn the_same_model_elsewhere_answers_when_one_fails() {
    let (provider, requests) = serve_each(vec![("503 Service Unavailable", "", "{}"), ("200 OK", "", REPLY)]);
    let url = start(setup(&provider)).await;

    assert_eq!(
        embed(&url, &json!({ "model": "same", "input": "hi" })).await.status(),
        200
    );
    // Asking another model would give vectors that do not compare with those kept from before.
    let mixed = embed(&url, &json!({ "model": "mixed", "input": "hi" })).await;
    assert_eq!(mixed.status(), 400);
    assert!(message_of(mixed).await.contains("cannot be compared"));
    let requests = requests.join().unwrap();
    assert!(requests[0].contains("Bearer secret") && !requests[1].contains("Bearer"));
}

#[tokio::test]
async fn what_cannot_be_served_is_refused_before_anything_is_sent() {
    let url = start(setup("http://127.0.0.1:9")).await;

    for (body, why) in [
        (json!({ "model": "openai:m", "input": [1, 2] }), "send text"),
        (json!({ "model": "openai:m", "input": [[1, 2]] }), "send text"),
        (json!({ "model": "openai:m", "input": [] }), "empty"),
        (json!({ "model": "openai:m" }), "input"),
        (json!({ "input": "hi" }), "model"),
        (
            json!({ "model": "openai:m", "input": "hi", "dimensions": -1 }),
            "dimensions",
        ),
        (
            json!({ "model": "openai:m", "input": "hi", "encoding_format": "int8" }),
            "encoding_format",
        ),
        (json!({ "model": "openai:m", "input": "hi", "priority": 1 }), "priority"),
        (json!({ "model": "claude:m", "input": "hi" }), "embeddings"),
        (json!({ "model": "openai:m\n", "input": "hi" }), "control"),
    ] {
        let refused = embed(&url, &body).await;
        assert_eq!(refused.status(), 400, "{body}");
        let said = message_of(refused).await;
        assert!(said.contains(why), "{body}: {said}");
    }
    assert_eq!(
        embed(&url, &json!({ "model": "nope:m", "input": "hi" })).await.status(),
        404
    );
}

#[tokio::test]
async fn a_field_named_in_the_config_is_passed_on() {
    let (provider, requests) = serve_each(vec![("200 OK", "", REPLY)]);
    let mut setup = setup(&provider);
    setup.passed = [("local".to_owned(), vec!["priority".to_owned()])].into();
    let url = start(setup).await;

    assert_eq!(
        embed(&url, &json!({ "model": "local:m", "input": "hi", "priority": 1 }))
            .await
            .status(),
        200
    );

    assert_eq!(sent(&requests.join().unwrap()[0])["priority"], 1);
}

#[tokio::test]
async fn keys_budgets_metrics_and_guardrails_hold_here_too() {
    let (provider, requests) = serve_each(vec![("200 OK", "", REPLY)]);
    let mut setup = setup(&provider);
    let caller = Caller {
        name: "k".into(),
        secret: "k".into(),
        team: None,
        requests_per_minute: None,
    };
    let own = Owner::Key("k".into());
    setup.access = Access::new(vec![caller], [].into());
    setup.access.only_models(own.clone(), vec!["openai:m".into()]);
    // A dollar for each token of input.
    let price = Price {
        input: 1e6,
        ..Price::default()
    };
    let budget = Budget {
        usd: 2.0,
        per: Period::Day,
    };
    setup.spend = Spend::new([("openai:m".to_owned(), price)].into(), [(own, budget)].into(), None);
    setup.metrics = Some(Vec::new());
    setup.guardrails = vec![Box::new(RedactSecrets)];
    let url = start(setup).await;
    let secret = format!("sk-{}", "a1".repeat(12));
    let body = json!({ "model": "openai:m", "input": [secret] });

    let stranger = reqwest::Client::new().post(format!("{url}/v1/embeddings")).json(&body);
    assert_eq!(stranger.send().await.unwrap().status(), 401);
    assert_eq!(
        embed(&url, &json!({ "model": "local:m", "input": "hi" }))
            .await
            .status(),
        403
    );
    assert_eq!(embed(&url, &body).await.status(), 200);
    // The two tokens used up the two dollars.
    assert!(message_of(embed(&url, &body).await).await.contains("budget"));

    let metrics = reqwest::Client::new().get(format!("{url}/metrics")).bearer_auth("k");
    let metrics = metrics.send().await.unwrap().text().await.unwrap();
    for line in [
        r#"lang_api_gateway_tokens_total{model="openai:m",key="k",team="",type="input"} 2"#,
        r#"lang_api_gateway_cost_usd_total{model="openai:m",key="k",team=""} 2"#,
        r#"lang_api_gateway_reply_duration_seconds_count{model="openai:m",stream="false"} 1"#,
    ] {
        assert!(metrics.contains(line), "{line} is not in:\n{metrics}");
    }
    assert_eq!(sent(&requests.join().unwrap()[0])["input"], json!(["[redacted]"]));
}

#[tokio::test]
async fn the_same_texts_are_answered_from_the_cache() {
    let (provider, requests) = serve_each(vec![("200 OK", "", REPLY); 2]);
    let mut setup = setup(&provider);
    setup.cache = Cache::new(Duration::from_secs(60), 1 << 20);
    let url = start(setup).await;

    let mut seen = Vec::new();
    for format in ["float", "float", "base64"] {
        let reply = embed(
            &url,
            &json!({ "model": "openai:m", "input": "hi", "encoding_format": format }),
        )
        .await;
        seen.push(reply.headers()["x-lang-api-cache"].to_str().unwrap().to_owned());
    }

    assert_eq!(seen, ["miss", "hit", "miss"]);
    assert_eq!(requests.join().unwrap().len(), 2);
}
