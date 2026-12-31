//! The gateway in front of a local server that stands in for a provider.

#[path = "../../lang-api/tests/common/server.rs"]
mod server;

use lang_api::Client;
use lang_api::protocol::{Anthropic, Gemini, OpenAi, OpenAiChat};
use lang_api_gateway::Setup;
use lang_api_gateway::access::{Access, Caller, Owner, Who};
use lang_api_gateway::cache::Cache;
use lang_api_gateway::guard::{Guardrail, RedactSecrets};
use lang_api_gateway::routing::{Limits, Routing, Target};
use lang_api_gateway::spend::{Budget, Period, Price, Spend};
use reqwest::Response;
use serde_json::{Value, json};
use server::serve_each;
use std::time::Duration;

/// Starts a gateway with the providers `chat` and `claude`, both at `provider`.
async fn gateway(provider: &str, key: Option<&str>) -> String {
    let client = Client::new()
        .provider_at("chat", OpenAiChat::default(), "secret", provider)
        .provider_at("claude", Anthropic, "secret", provider)
        .max_retries(0);
    let mut setup = Setup::new(client);
    setup.routing = Routing::new(
        [
            ("fast".to_owned(), vec![Target::new("chat:real")]),
            (
                "safe".to_owned(),
                vec![Target::new("claude:first"), Target::new("chat:second")],
            ),
        ]
        .into(),
        Duration::from_secs(60),
    );
    if let Some(key) = key {
        setup.access.allow("test", key);
    }
    let router = lang_api_gateway::router(setup);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    url
}

async fn post(url: String, body: &Value) -> Response {
    reqwest::Client::new().post(url).json(body).send().await.unwrap()
}

async fn json_of(response: Response) -> Value {
    response.json().await.unwrap()
}

fn ask(model: &str) -> Value {
    json!({ "model": model, "max_tokens": 9, "messages": [{ "role": "user", "content": "hi" }] })
}

const CHAT_REPLY: &str = r#"{"id":"c","model":"m","choices":[{"message":{"content":"hello"},"finish_reason":"stop"}],"usage":{"prompt_tokens":2,"completion_tokens":1}}"#;

const CHAT_STREAM: &str = concat!(
    "data: {\"id\":\"c\",\"model\":\"m\",\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\n",
    "data: {\"id\":\"c\",\"model\":\"m\",\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
    "data: [DONE]\n\n",
);

const CLAUDE_STREAM: &str = concat!(
    "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"model\":\"m\",\"content\":[]}}\n\n",
    "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello\"}}\n\n",
    "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
    "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":1}}\n\n",
    "data: {\"type\":\"message_stop\"}\n\n",
);

#[tokio::test]
async fn an_anthropic_client_reaches_a_chat_provider() {
    let (provider, requests) = serve_each(vec![("200 OK", "", CHAT_REPLY), ("200 OK", "", CHAT_STREAM)]);
    let url = gateway(&provider, None).await;

    let reply = json_of(post(format!("{url}/messages"), &ask("chat:m")).await).await;
    let mut body = ask("chat:m");
    body["stream"] = json!(true);
    let stream = post(format!("{url}/messages"), &body).await.text().await.unwrap();

    assert_eq!(reply["content"][0]["text"], "hello");
    assert_eq!(reply["stop_reason"], "end_turn");
    for event in ["message_start", "content_block_delta", "message_stop"] {
        assert!(stream.contains(&format!("event: {event}\n")), "{stream}");
    }
    assert!(!stream.contains("[DONE]"));
    assert!(requests.join().unwrap()[0].starts_with("POST /v1/chat/completions"));
}

#[tokio::test]
async fn a_chat_client_streams_from_anthropic() {
    let (provider, requests) = serve_each(vec![("200 OK", "", CLAUDE_STREAM)]);
    let url = gateway(&provider, None).await;
    let mut body = ask("claude:m");
    body["stream"] = json!(true);

    let stream = post(format!("{url}/chat/completions"), &body)
        .await
        .text()
        .await
        .unwrap();

    assert!(stream.contains("\"content\":\"hello\""), "{stream}");
    assert!(stream.ends_with("data: [DONE]\n\n"), "{stream}");
    assert!(!stream.contains("event:"));
    assert!(requests.join().unwrap()[0].starts_with("POST /v1/messages"));
}

#[tokio::test]
async fn a_stream_that_breaks_off_ends_with_an_error() {
    let (provider, requests) = serve_each(vec![("200 OK", "", "data: {\"type\":\"ping\"}\n\n")]);
    let url = gateway(&provider, None).await;
    let mut body = ask("claude:m");
    body["stream"] = json!(true);

    let stream = post(format!("{url}/messages"), &body).await.text().await.unwrap();

    assert!(stream.starts_with("event: error\n"), "{stream}");
    requests.join().unwrap();
}

#[tokio::test]
async fn fields_without_a_common_meaning_stay_in_their_own_format() {
    let (provider, requests) = serve_each(vec![("200 OK", "", CHAT_REPLY)]);
    let url = gateway(&provider, None).await;
    let mut body = ask("claude:m");
    body["top_p"] = json!(0.5);

    let refused = post(format!("{url}/chat/completions"), &body).await;
    body["model"] = json!("chat:m");
    let passed = post(format!("{url}/chat/completions"), &body).await;

    assert_eq!(refused.status(), 400);
    assert!(
        json_of(refused).await["error"]["message"]
            .as_str()
            .unwrap()
            .contains("top_p")
    );
    assert_eq!(passed.status(), 200);
    assert!(requests.join().unwrap()[0].contains("\"top_p\":0.5"));
}

#[tokio::test]
async fn errors_come_in_the_clients_format() {
    let (provider, requests) = serve_each(vec![
        (
            "429 Too Many Requests",
            "retry-after: 7\r\n",
            r#"{"error":"slow down, org-abc"}"#,
        ),
        ("401 Unauthorized", "", r#"{"error":"bad key sk-abc"}"#),
    ]);
    let url = gateway(&provider, None).await;

    let unknown = post(format!("{url}/messages"), &ask("nope:m")).await;
    assert_eq!(unknown.status(), 404);
    let unknown = json_of(unknown).await;
    assert_eq!(unknown["type"], "error");
    assert_eq!(unknown["error"]["type"], "not_found_error");

    let limited = post(format!("{url}/chat/completions"), &ask("chat:m")).await;
    assert_eq!(limited.status(), 429);
    assert_eq!(limited.headers()["retry-after"], "7");
    assert!(!limited.text().await.unwrap().contains("org-abc"));

    let denied = post(format!("{url}/chat/completions"), &ask("chat:m")).await;
    assert_eq!(denied.status(), 502);
    assert!(!denied.text().await.unwrap().contains("sk-abc"));
    requests.join().unwrap();
}

#[tokio::test]
async fn a_configured_key_is_required() {
    let url = gateway("http://127.0.0.1:1/v1", Some("open-sesame")).await;
    let request = || {
        reqwest::Client::new()
            .post(format!("{url}/messages"))
            .json(&ask("nope:m"))
    };

    let without = request().send().await.unwrap();
    let wrong = request().header("x-api-key", "open-sesamE").send().await.unwrap();
    let bearer = request().bearer_auth("open-sesame").send().await.unwrap();
    let header = request().header("x-api-key", "open-sesame").send().await.unwrap();
    let form = reqwest::Client::new()
        .post(format!("{url}/messages"))
        .bearer_auth("open-sesame")
        .body(ask("nope:m").to_string())
        .send()
        .await
        .unwrap();

    assert_eq!(
        (without.status(), wrong.status()),
        (401.try_into().unwrap(), 401.try_into().unwrap())
    );
    // Past the check, the model is what fails.
    assert_eq!(
        (bearer.status(), header.status()),
        (404.try_into().unwrap(), 404.try_into().unwrap())
    );
    assert_eq!(form.status(), 415);
}

const CLAUDE_REPLY: &str =
    r#"{"id":"msg_1","model":"m","stop_reason":"end_turn","content":[{"type":"text","text":"hi"}],"usage":{}}"#;

#[tokio::test]
async fn cache_breakpoints_go_only_to_anthropic() {
    let (provider, requests) = serve_each(vec![("200 OK", "", CLAUDE_REPLY), ("200 OK", "", CHAT_REPLY)]);
    let url = gateway(&provider, None).await;
    let mut body = ask("claude:m");
    body["messages"][0]["content"] =
        json!([{ "type": "text", "text": "hi", "cache_control": { "type": "ephemeral" } }]);

    let claude = post(format!("{url}/messages"), &body).await.status();
    body["model"] = json!("chat:m");
    let chat = post(format!("{url}/messages"), &body).await.status();

    assert_eq!((claude.as_u16(), chat.as_u16()), (200, 200));
    let requests = requests.join().unwrap();
    assert!(requests[0].contains("cache_control"));
    assert!(!requests[1].contains("cache_control"));
}

#[tokio::test]
async fn a_gemini_client_reaches_another_provider() {
    let (provider, requests) = serve_each(vec![("200 OK", "", CHAT_REPLY), ("200 OK", "", CHAT_STREAM)]);
    let url = gateway(&provider, Some("k")).await;
    let models = url.replace("/v1", "/v1beta/models");
    let body = json!({ "contents": [{ "role": "user", "parts": [{ "text": "hi" }] }] });
    let ask = |url: String| {
        reqwest::Client::new()
            .post(url)
            .header("x-goog-api-key", "k")
            .json(&body)
    };

    // A model name may hold slashes and colons of its own.
    let reply = json_of(
        ask(format!("{models}/chat:org/m:v2:generateContent"))
            .send()
            .await
            .unwrap(),
    )
    .await;
    let stream = ask(format!("{models}/chat:m:streamGenerateContent?alt=sse"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let as_array = ask(format!("{models}/chat:m:streamGenerateContent"))
        .send()
        .await
        .unwrap();
    let unknown = ask(format!("{models}/nope:m:generateContent")).send().await.unwrap();

    assert_eq!(reply["candidates"][0]["content"]["parts"][0]["text"], "hello");
    assert!(stream.starts_with("data: {"), "{stream}");
    assert!(stream.contains("\"finishReason\":\"STOP\""), "{stream}");
    assert!(!stream.contains("[DONE]"));
    assert_eq!(as_array.status(), 400);
    assert_eq!(json_of(unknown).await["error"]["status"], "NOT_FOUND");
    assert!(requests.join().unwrap()[0].contains("\"model\":\"org/m:v2\""));
}

#[tokio::test]
async fn an_alias_stands_for_its_model() {
    let (provider, requests) = serve_each(vec![("200 OK", "", CHAT_REPLY), ("200 OK", "", CHAT_STREAM)]);
    let url = gateway(&provider, None).await;
    let mut body = ask("fast");

    let status = post(format!("{url}/chat/completions"), &body).await.status();
    body["stream"] = json!(true);
    let stream = post(format!("{url}/chat/completions"), &body)
        .await
        .text()
        .await
        .unwrap();

    assert_eq!(status, 200);
    assert!(stream.contains("\"model\":\"fast\""), "{stream}");
    for request in requests.join().unwrap() {
        assert!(request.contains("\"model\":\"real\""), "{request}");
    }
}

#[tokio::test]
async fn the_next_target_answers_when_one_fails() {
    let (provider, requests) = serve_each(vec![
        ("529 Overloaded", "", r#"{"error":"busy"}"#),
        ("200 OK", "", CHAT_REPLY),
        ("200 OK", "", CHAT_REPLY),
    ]);
    let url = gateway(&provider, None).await;

    let first = post(format!("{url}/chat/completions"), &ask("safe")).await.status();
    let second = post(format!("{url}/chat/completions"), &ask("safe")).await.status();

    assert_eq!((first.as_u16(), second.as_u16()), (200, 200));
    let requests = requests.join().unwrap();
    assert!(requests[0].starts_with("POST /v1/messages"));
    // Then the one that failed is passed over.
    assert!(requests[1].contains("\"second\"") && requests[2].contains("\"second\""));
}

#[tokio::test]
async fn a_stream_moves_on_before_its_first_piece() {
    const OVERLOADED: &str = "data: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\"}}\n\n";
    let (provider, requests) = serve_each(vec![("200 OK", "", OVERLOADED), ("200 OK", "", CHAT_STREAM)]);
    let url = gateway(&provider, None).await;
    let mut body = ask("safe");
    body["stream"] = json!(true);

    let stream = post(format!("{url}/chat/completions"), &body)
        .await
        .text()
        .await
        .unwrap();

    assert!(stream.contains("\"content\":\"hello\""), "{stream}");
    assert!(!stream.contains("overloaded"), "{stream}");
    requests.join().unwrap();
}

#[tokio::test]
async fn a_bad_request_is_not_tried_elsewhere() {
    let (provider, requests) = serve_each(vec![("400 Bad Request", "", r#"{"error":"no"}"#)]);
    let url = gateway(&provider, None).await;

    let status = post(format!("{url}/chat/completions"), &ask("safe")).await.status();

    assert_eq!(status, 400);
    assert_eq!(requests.join().unwrap().len(), 1);
}

#[tokio::test]
async fn a_target_that_cannot_express_the_request_is_skipped() {
    let (provider, requests) = serve_each(vec![("200 OK", "", CHAT_REPLY)]);
    let url = gateway(&provider, None).await;
    // The Messages API has no temperature.
    let mut body = ask("safe");
    body["temperature"] = json!(0.5);

    let status = post(format!("{url}/chat/completions"), &body).await.status();

    assert_eq!(status, 200);
    assert!(requests.join().unwrap()[0].starts_with("POST /v1/chat/completions"));
}

#[tokio::test]
async fn a_key_over_its_limit_is_told_to_wait() {
    let (provider, requests) = serve_each(vec![("200 OK", "", CHAT_REPLY)]);
    let client = Client::new().provider_at("chat", OpenAiChat::default(), "secret", &provider);
    let caller = Caller {
        name: "ci".into(),
        secret: "k".into(),
        team: None,
        requests_per_minute: Some(1),
    };
    let access = Access::new(vec![caller], [].into());
    let mut setup = Setup::new(client);
    setup.access = access;
    let router = lang_api_gateway::router(setup);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1/messages", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let request = || {
        reqwest::Client::new()
            .post(&url)
            .header("x-api-key", "k")
            .json(&ask("chat:m"))
    };

    let first = request().send().await.unwrap();
    let second = request().send().await.unwrap();

    assert_eq!(
        (first.status(), second.status().as_u16()),
        (reqwest::StatusCode::OK, 429)
    );
    // A minute, less the time since the first.
    let wait: u64 = second.headers()["retry-after"].to_str().unwrap().parse().unwrap();
    assert!((1..=60).contains(&wait), "{wait}");
    assert_eq!(json_of(second).await["error"]["type"], "rate_limit_error");
    // The one turned away never reached the provider.
    assert_eq!(requests.join().unwrap().len(), 1);
}

/// A gateway whose key `k` may spend `usd` a day, at a dollar a token out.
async fn budgeted(provider: &str, usd: f64) -> String {
    let client = Client::new().provider_at("chat", OpenAiChat::default(), "secret", provider);
    let mut access = Access::default();
    access.allow("ci", "k");
    let price = Price {
        input: 0.0,
        output: 1e6,
        ..Price::default()
    };
    let budget = Budget { usd, per: Period::Day };
    let spend = Spend::new(
        [("chat:m".to_owned(), price)].into(),
        [(Owner::Key("ci".into()), budget)].into(),
        None,
    );
    let mut setup = Setup::new(client);
    (setup.access, setup.spend) = (access, spend);
    let router = lang_api_gateway::router(setup);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1/chat/completions", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    url
}

async fn keyed(url: &str, body: &Value) -> Response {
    reqwest::Client::new()
        .post(url)
        .bearer_auth("k")
        .json(body)
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn a_key_that_has_spent_its_budget_is_refused() {
    // Each reply costs a dollar, the streamed one none, as it reports no usage.
    let (provider, requests) = serve_each(vec![
        ("200 OK", "", CHAT_STREAM),
        ("200 OK", "", CHAT_REPLY),
        ("200 OK", "", CHAT_REPLY),
    ]);
    let url = budgeted(&provider, 2.0).await;
    let mut body = ask("chat:m");
    body["stream"] = json!(true);

    keyed(&url, &body).await.text().await.unwrap();
    assert_eq!(keyed(&url, &ask("chat:m")).await.status(), 200);
    assert_eq!(keyed(&url, &ask("chat:m")).await.status(), 200);
    let over = keyed(&url, &ask("chat:m")).await;

    assert_eq!(over.status(), 403);
    assert_eq!(json_of(over).await["error"]["message"], "the budget for today is spent");
    assert_eq!(requests.join().unwrap().len(), 3);
}

#[tokio::test]
async fn streamed_usage_counts_against_the_budget() {
    const STREAM: &str = concat!(
        "data: {\"id\":\"c\",\"model\":\"m\",\"choices\":[{\"delta\":{\"content\":\"hello\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: {\"id\":\"c\",\"model\":\"m\",\"choices\":[],\"usage\":{\"prompt_tokens\":2,\"completion_tokens\":1}}\n\n",
        "data: [DONE]\n\n",
    );
    let (provider, requests) = serve_each(vec![("200 OK", "", STREAM)]);
    let url = budgeted(&provider, 1.0).await;
    let mut body = ask("chat:m");
    body["stream"] = json!(true);

    keyed(&url, &body).await.text().await.unwrap();

    assert_eq!(keyed(&url, &ask("chat:m")).await.status(), 403);
    requests.join().unwrap();
}

#[tokio::test]
async fn a_budgeted_key_needs_a_price() {
    let url = budgeted("http://127.0.0.1:9", 1.0).await;

    let reply = keyed(&url, &ask("chat:other")).await;

    assert_eq!(reply.status(), 400);
    assert!(
        json_of(reply).await["error"]["message"]
            .as_str()
            .unwrap()
            .contains("no price")
    );
}

#[tokio::test]
async fn a_client_that_goes_away_still_pays_for_its_stream() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let provider = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}/v1", provider.local_addr().unwrap());
    let (gone, wait) = tokio::sync::oneshot::channel::<()>();
    let provider = tokio::spawn(async move {
        let (mut socket, _) = provider.accept().await.unwrap();
        let _ = socket.read(&mut [0; 4096]).await.unwrap();
        let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
        let text = "data: {\"id\":\"c\",\"model\":\"m\",\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\n";
        socket.write_all(format!("{head}{text}").as_bytes()).await.unwrap();
        // The usage is sent only once the client has gone.
        wait.await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        let rest = concat!(
            "data: {\"id\":\"c\",\"model\":\"m\",\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: {\"id\":\"c\",\"model\":\"m\",\"choices\":[],\"usage\":{\"prompt_tokens\":2,\"completion_tokens\":1}}\n\n",
            "data: [DONE]\n\n",
        );
        socket.write_all(rest.as_bytes()).await.unwrap();
    });
    let url = budgeted(&address, 1.0).await;
    let mut body = ask("chat:m");
    body["stream"] = json!(true);

    let mut reply = keyed(&url, &body).await;
    assert!(reply.chunk().await.unwrap().is_some());
    drop(reply);
    gone.send(()).unwrap();
    provider.await.unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;

    assert_eq!(keyed(&url, &ask("chat:m")).await.status(), 403);
}

#[tokio::test]
async fn the_same_request_is_answered_from_the_cache_for_the_same_team_only() {
    let (provider, requests) = serve_each(vec![("200 OK", "", CHAT_REPLY); 4]);
    let client = Client::new().provider_at("chat", OpenAiChat::default(), "secret", &provider);
    let caller = |name: &str, team: &str| Caller {
        name: name.into(),
        secret: name.into(),
        team: Some(team.into()),
        requests_per_minute: None,
    };
    let mut setup = Setup::new(client);
    let callers = vec![caller("a", "one"), caller("b", "one"), caller("c", "two")];
    setup.access = Access::new(callers, [].into());
    setup.cache = Cache::new(Duration::from_secs(60), 1 << 20);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1/chat/completions", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, lang_api_gateway::router(setup)).await.unwrap() });
    let send = async |key: &str, body: &Value, control: &str| {
        let request = reqwest::Client::new().post(&url).bearer_auth(key).json(body);
        let reply = request.header("cache-control", control).send().await.unwrap();
        let cache = reply.headers()["x-lang-api-cache"].to_str().unwrap().to_owned();
        (cache, json_of(reply).await["choices"][0]["message"]["content"].clone())
    };
    let body = ask("chat:m");
    let mut other = ask("chat:m");
    other["max_tokens"] = json!(10);

    let sent = [
        send("a", &body, "").await,
        send("b", &body, "").await,
        send("c", &body, "").await,
        send("a", &other, "").await,
        send("a", &body, "no-cache").await,
    ];

    let expected = ["miss", "hit", "miss", "miss", "miss"];
    assert_eq!(
        sent.map(|(cache, text)| (cache, text == "hello")),
        expected.map(|cache| (cache.to_owned(), true))
    );
    assert_eq!(requests.join().unwrap().len(), 4);
}

/// Refuses one word, and changes the reply.
struct House;

impl Guardrail for House {
    fn before(&self, _: &Who, body: &mut Value) -> Result<(), String> {
        let refused = body.to_string().contains("forbidden");
        (!refused).then_some(()).ok_or_else(|| "not that".to_owned())
    }

    fn checks_replies(&self) -> bool {
        true
    }

    fn after(&self, _: &Who, reply: &mut lang_api::Response) -> Result<(), String> {
        reply.message.content = vec![lang_api::Part::Text("checked".into())];
        reply.message.replay = None;
        Ok(())
    }
}

#[tokio::test]
async fn guardrails_see_a_call_before_and_after() {
    let (provider, requests) = serve_each(vec![("200 OK", "", CHAT_REPLY)]);
    let mut setup = Setup::new(Client::new().provider_at("chat", OpenAiChat::default(), "secret", &provider));
    setup.guardrails = vec![Box::new(RedactSecrets), Box::new(House)];
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1/chat/completions", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, lang_api_gateway::router(setup)).await.unwrap() });
    let say = |text: &str| json!({ "model": "chat:m", "messages": [{ "role": "user", "content": text }] });
    let key = format!("sk-{:1<30}", "");

    let reply = json_of(post(url.clone(), &say(&format!("my key is {key}"))).await).await;
    let refused = post(url.clone(), &say("forbidden")).await;
    let mut streamed = say("hi");
    streamed["stream"] = json!(true);
    let streamed = post(url, &streamed).await;

    assert_eq!(reply["choices"][0]["message"]["content"], "checked");
    assert_eq!((refused.status().as_u16(), streamed.status().as_u16()), (400, 400));
    assert_eq!(json_of(refused).await["error"]["message"], "not that");
    let requests = requests.join().unwrap();
    assert!(requests[0].contains("my key is [redacted]") && !requests[0].contains(&key));
}

#[tokio::test]
async fn metrics_say_what_happened_to_those_allowed_to_ask() {
    let (provider, requests) = serve_each(vec![
        ("529 Overloaded", "", r#"{"error":"busy"}"#),
        ("200 OK", "", CHAT_REPLY),
        ("200 OK", "", CHAT_STREAM),
    ]);
    let client = Client::new()
        .provider_at("chat", OpenAiChat::default(), "secret", &provider)
        .max_retries(0);
    let mut setup = Setup::new(client);
    setup.access.allow("ops", "o");
    setup.access.allow("ci", "c");
    let price = Price {
        input: 0.0,
        output: 1e6,
        ..Price::default()
    };
    setup.spend = Spend::new([("chat:m".to_owned(), price)].into(), [].into(), None);
    setup.metrics = Some(vec!["ops".to_owned()]);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, lang_api_gateway::router(setup)).await.unwrap() });
    let send = async |body: &Value| {
        let request = reqwest::Client::new().post(format!("{url}/v1/chat/completions"));
        let reply = request.bearer_auth("c").json(body).send().await.unwrap();
        let status = reply.status().as_u16();
        reply.text().await.unwrap();
        status
    };
    let read = async |key: &str| {
        let request = reqwest::Client::new().get(format!("{url}/metrics")).bearer_auth(key);
        request.send().await.unwrap()
    };
    let mut streamed = ask("chat:m");
    streamed["stream"] = json!(true);

    let sent = (
        send(&ask("chat:m")).await,
        send(&ask("chat:m")).await,
        send(&streamed).await,
    );
    let refused = (read("wrong").await.status().as_u16(), read("c").await.status().as_u16());
    let text = read("o").await.text().await.unwrap();

    assert_eq!((sent, refused), ((529, 200, 200), (401, 403)));
    for line in [
        r#"lang_api_gateway_requests_total{key="ci",team="",status="200"} 2"#,
        r#"lang_api_gateway_requests_total{key="ci",team="",status="529"} 1"#,
        r#"lang_api_gateway_provider_failures_total{provider="chat",kind="529"} 1"#,
        r#"lang_api_gateway_tokens_total{model="chat:m",key="ci",team="",type="input"} 2"#,
        r#"lang_api_gateway_cost_usd_total{model="chat:m",key="ci",team=""} 1"#,
        r#"lang_api_gateway_reply_duration_seconds_count{model="chat:m",stream="false"} 1"#,
        r#"lang_api_gateway_reply_duration_seconds_count{model="chat:m",stream="true"} 1"#,
    ] {
        assert!(text.contains(line), "{line} is not in:\n{text}");
    }
    requests.join().unwrap();
}

#[tokio::test]
async fn metrics_are_not_served_unless_set() {
    let url = gateway("http://127.0.0.1:9", None).await;
    let url = url.trim_end_matches("/v1");

    let reply = reqwest::get(format!("{url}/metrics")).await.unwrap();

    assert_eq!(reply.status(), 404);
}

async fn start(setup: Setup) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, lang_api_gateway::router(setup)).await.unwrap() });
    url
}

async fn message_of(response: Response) -> String {
    json_of(response).await["error"]["message"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn only_harmless_or_named_fields_are_passed_on() {
    let (provider, requests) = serve_each(vec![("200 OK", "", CHAT_REPLY)]);
    let client = Client::new().provider_at("chat", OpenAiChat::default(), "secret", &provider);
    let mut setup = Setup::new(client);
    setup.passed = [("chat".to_owned(), vec!["service_tier".to_owned()])].into();
    let url = format!("{}/v1/chat/completions", start(setup).await);
    let with = |field: &str, value: Value| {
        let mut body = ask("chat:m");
        body[field] = value;
        body
    };

    for (field, value) in [("web_search_options", json!({})), ("store", json!(true))] {
        let refused = post(url.clone(), &with(field, value)).await;
        assert_eq!(refused.status(), 400);
        assert!(message_of(refused).await.contains(field));
    }
    let mut body = with("service_tier", json!("priority"));
    body["store"] = json!(false);
    assert_eq!(post(url, &body).await.status(), 200);

    let requests = requests.join().unwrap();
    assert!(requests[0].contains("\"service_tier\":\"priority\"") && requests[0].contains("\"store\":false"));
}

#[tokio::test]
async fn a_key_is_held_to_its_models_and_its_teams() {
    let (provider, requests) = serve_each(vec![("200 OK", "", CHAT_REPLY); 2]);
    let client = Client::new().provider_at("chat", OpenAiChat::default(), "secret", &provider);
    let caller = |name: &str| Caller {
        name: name.into(),
        secret: name.into(),
        team: Some("t".into()),
        requests_per_minute: None,
    };
    let mut setup = Setup::new(client);
    setup.routing = Routing::new(
        [("fast".to_owned(), vec![Target::new("chat:real")])].into(),
        Duration::from_secs(60),
    );
    setup.access = Access::new(vec![caller("k"), caller("other")], [].into());
    let (own, team) = (Owner::Key("k".into()), Owner::Team("t".into()));
    setup.access.only_models(own, vec!["fast".into(), "chat:x".into()]);
    setup.access.only_models(team, vec!["fast".into(), "chat:m".into()]);
    setup.cache = Cache::new(Duration::from_secs(60), 1 << 20);
    let url = format!("{}/v1/messages", start(setup).await);

    assert_eq!(keyed(&url, &ask("fast")).await.status(), 200);
    // The other key's reply is kept for the team, but `k` may not have it.
    let other = reqwest::Client::new().post(&url).bearer_auth("other");
    assert_eq!(other.json(&ask("chat:m")).send().await.unwrap().status(), 200);
    // The target of a name is not open under its own, and both lists count.
    for model in ["chat:real", "chat:m", "chat:x"] {
        assert_eq!(keyed(&url, &ask(model)).await.status(), 403, "{model}");
    }
    let mut body = ask("fast");
    body["fallbacks"] = json!([{ "model": "chat:real" }]);
    assert_eq!(keyed(&url, &body).await.status(), 400);
    assert_eq!(requests.join().unwrap().len(), 2);
}

#[tokio::test]
async fn requests_sent_together_do_not_all_pass_a_budget() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let provider = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}/v1", provider.local_addr().unwrap());
    let (arrived, mut arrivals) = tokio::sync::mpsc::unbounded_channel();
    let answer = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
    let gate = answer.clone();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = provider.accept().await.unwrap();
            let (arrived, gate) = (arrived.clone(), gate.clone());
            tokio::spawn(async move {
                let _ = socket.read(&mut [0; 4096]).await.unwrap();
                arrived.send(()).unwrap();
                gate.acquire().await.unwrap().forget();
                let head = "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nconnection: close\r\n";
                let reply = format!("{head}content-length: {}\r\n\r\n{CHAT_REPLY}", CHAT_REPLY.len());
                socket.write_all(reply.as_bytes()).await.unwrap();
            });
        }
    });
    // A request may use 9 tokens, so 9 dollars, and uses one.
    let url = budgeted(&address, 2.0).await;
    let first = tokio::spawn({
        let url = url.clone();
        async move { keyed(&url, &ask("chat:m")).await.status() }
    });
    arrivals.recv().await.unwrap();

    let second = keyed(&url, &ask("chat:m")).await;
    assert_eq!(second.status(), 429);
    assert_eq!(second.headers()["retry-after"], "1");

    // What was set aside comes back, and only the real cost counts.
    answer.add_permits(2);
    assert_eq!(first.await.unwrap(), 200);
    assert_eq!(keyed(&url, &ask("chat:m")).await.status(), 200);
    assert_eq!(keyed(&url, &ask("chat:m")).await.status(), 403);
}

#[tokio::test]
async fn without_named_readers_only_a_lone_key_reads_metrics() {
    let read = async |keys: &[&str]| {
        let mut setup = Setup::new(Client::new());
        for key in keys {
            setup.access.allow(*key, *key);
        }
        setup.metrics = Some(Vec::new());
        let request = reqwest::Client::new().get(format!("{}/metrics", start(setup).await));
        request.bearer_auth("a").send().await.unwrap().status().as_u16()
    };

    assert_eq!((read(&["a"]).await, read(&["a", "b"]).await), (200, 403));
}

#[tokio::test]
async fn a_responses_client_reaches_another_provider() {
    let (provider, requests) = serve_each(vec![
        ("200 OK", "", CHAT_REPLY),
        ("200 OK", "", CLAUDE_STREAM),
        ("200 OK", "", "data: {\"type\":\"ping\"}\n\n"),
    ]);
    let url = format!("{}/responses", gateway(&provider, None).await);
    // What OpenAI's own clients like to send, none of which changes the reply.
    let mut body = json!({
        "model": "chat:m", "input": "hi", "store": false, "prompt_cache_key": "k",
        "include": ["reasoning.encrypted_content"], "parallel_tool_calls": true
    });

    let reply = json_of(post(url.clone(), &body).await).await;
    body["model"] = json!("claude:m");
    body["stream"] = json!(true);
    let stream = post(url.clone(), &body).await.text().await.unwrap();
    let broken = post(url.clone(), &body).await.text().await.unwrap();
    body["previous_response_id"] = json!("resp_1");
    let stateful = post(url, &body).await;

    assert_eq!(reply["object"], "response");
    assert_eq!(reply["output"][0]["content"][0]["text"], "hello");
    assert_eq!(reply["usage"]["total_tokens"], 3);
    assert!(stream.starts_with("event: response.created\n"), "{stream}");
    assert!(
        stream.contains("event: response.completed\n") && !stream.contains("[DONE]"),
        "{stream}"
    );
    assert!(broken.starts_with("event: error\n"), "{broken}");
    assert!(
        broken.contains("\"type\":\"error\"") && broken.contains("\"sequence_number\":0"),
        "{broken}"
    );
    assert_eq!(stateful.status(), 400);
    assert!(message_of(stateful).await.contains("previous_response_id"));
    assert!(!requests.join().unwrap()[0].contains("prompt_cache_key"));
}

#[tokio::test]
async fn a_responses_client_keeps_its_settings_at_openai() {
    const REPLY: &str = r#"{"id":"r","model":"m","status":"completed","output":[{"type":"reasoning","id":"rs"},{"type":"message","content":[{"type":"output_text","text":"hello"}]}],"usage":{}}"#;
    let (provider, requests) = serve_each(vec![("200 OK", "", REPLY)]);
    let client = Client::new().provider_at("openai", OpenAi, "secret", &provider);
    let url = format!("{}/v1/responses", start(Setup::new(client)).await);
    let mut body = json!({
        "model": "openai:m", "input": "hi", "store": false, "reasoning": { "effort": "low", "summary": "auto" },
        "text": { "verbosity": "low" },
        "tools": [{ "type": "function", "name": "f", "parameters": { "type": "object" }, "strict": true }]
    });

    let reply = json_of(post(url.clone(), &body).await).await;
    body["previous_response_id"] = json!("resp_1");
    let stateful = post(url, &body).await;

    assert_eq!(reply["output"][0]["type"], "reasoning");
    assert_eq!(stateful.status(), 400);
    let request = requests.join().unwrap().remove(0);
    assert!(request.starts_with("POST /v1/responses"));
    let sent: Value = serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
    for field in ["store", "reasoning", "text", "tools"] {
        assert_eq!(sent[field], body[field], "{field}");
    }
}

/// `any` tries `chat:small`, which takes 100 tokens, before `chat:large`.
async fn sized(provider: &str) -> String {
    let mut setup = Setup::new(Client::new().provider_at("chat", OpenAiChat::default(), "secret", provider));
    let targets = vec![Target::new("chat:small"), Target::new("chat:large")];
    let limits = Limits {
        context: 100,
        output: None,
    };
    setup.routing = Routing::new([("any".to_owned(), targets)].into(), Duration::ZERO)
        .limits([("chat:small".to_owned(), limits)].into());
    format!("{}/v1/chat/completions", start(setup).await)
}

#[tokio::test]
async fn a_long_request_goes_to_a_model_with_room() {
    let (provider, requests) = serve_each(vec![("200 OK", "", CHAT_REPLY); 4]);
    let url = sized(&provider).await;
    let mut long = ask("any");
    long["messages"][0]["content"] = json!("word ".repeat(100));
    let mut wordy = ask("any");
    wordy["max_tokens"] = json!(100);
    // Alone, it is tried all the same: the size is only a guess.
    let mut alone = long.clone();
    alone["model"] = json!("chat:small");

    for body in [ask("any"), long, wordy, alone] {
        assert_eq!(post(url.clone(), &body).await.status(), 200);
    }

    let asked: Vec<bool> = requests
        .join()
        .unwrap()
        .iter()
        .map(|request| request.contains("\"small\""))
        .collect();
    assert_eq!(asked, [true, false, false, true]);
}

#[tokio::test]
async fn a_failure_is_not_hidden_by_a_model_that_was_too_small() {
    let (provider, requests) = serve_each(vec![
        ("503 Service Unavailable", "", r#"{"error":"busy"}"#),
        ("400 Bad Request", "", r#"{"error":"too long"}"#),
    ]);
    let url = sized(&provider).await;
    let mut long = ask("any");
    long["messages"][0]["content"] = json!("word ".repeat(100));

    // The client can try again later, which a 400 would tell it not to.
    assert_eq!(post(url, &long).await.status(), 503);
    let requests = requests.join().unwrap();
    assert!(requests[0].contains("\"large\"") && requests[1].contains("\"small\""));
}

/// `any` tries `openai:small`, then `chat:large`. Nothing says how much either takes.
async fn unmeasured(provider: &str) -> String {
    let client = Client::new()
        .provider_at("openai", OpenAi, "secret", provider)
        .provider_at("chat", OpenAiChat::default(), "secret", provider)
        .max_retries(0);
    let mut setup = Setup::new(client);
    let targets = vec![Target::new("openai:small"), Target::new("chat:large")];
    setup.routing = Routing::new([("any".to_owned(), targets)].into(), Duration::from_secs(60));
    format!("{}/v1/chat/completions", start(setup).await)
}

const TOO_LONG: &str = r#"{"error":{"message":"Your input exceeds the context window of this model.","type":"invalid_request_error","param":"input","code":"context_length_exceeded"}}"#;

#[tokio::test]
async fn a_request_too_long_for_one_model_goes_to_the_next() {
    // OpenAI's Responses API says so inside a stream that began with success.
    let streamed = format!(
        "data: {{\"type\":\"response.created\",\"response\":{{}}}}\n\ndata: {}\n\n",
        TOO_LONG.replacen('{', "{\"type\":\"error\",", 1)
    );
    let (provider, requests) = serve_each(
        vec![
            ("400 Bad Request", "", TOO_LONG),
            ("200 OK", "", CHAT_REPLY),
            ("200 OK", "", streamed.as_str()),
            ("200 OK", "", CHAT_STREAM),
            ("400 Bad Request", "", TOO_LONG),
            ("200 OK", "", CHAT_REPLY),
        ]
        .into_iter()
        .map(|(a, b, c)| (a.to_owned(), b.to_owned(), c.to_owned()))
        .collect(),
    );
    let url = unmeasured(&provider).await;
    let mut stream = ask("any");
    stream["stream"] = json!(true);

    assert_eq!(post(url.clone(), &ask("any")).await.status(), 200);
    let text = post(url.clone(), &stream).await.text().await.unwrap();
    assert!(text.contains("\"content\":\"hello\""), "{text}");
    assert_eq!(post(url, &ask("any")).await.status(), 200);

    // The first is well, so it stays first for the requests that follow.
    let small: Vec<bool> = requests
        .join()
        .unwrap()
        .iter()
        .map(|request| request.contains("\"small\""))
        .collect();
    assert_eq!(small, [true, false, true, false, true, false]);
}

#[tokio::test]
async fn each_providers_way_of_saying_too_long_is_known() {
    let sayings = [
        "This model's maximum context length is 8192 tokens. However, your prompt contains 9000 input tokens",
        "max_tokens=9000 cannot be greater than max_model_len=8192",
        "request (9000 tokens) exceeds the available context size (8192 tokens), try increasing it",
        "the prompt is longer than the context length currently available to the model; shorten the prompt",
        "prompt is too long: 208310 tokens > 200000 maximum",
        "input length and `max_tokens` exceed context limit: 188240 + 21333 > 200000",
        "The input token count (1200000) exceeds the maximum number of tokens allowed (1048576).",
    ];
    let refusal = |status: &str, message: &str| {
        let body = json!({ "error": { "message": message } }).to_string();
        (status.to_owned(), String::new(), body)
    };
    let reply = || ("200 OK".to_owned(), String::new(), CHAT_REPLY.to_owned());
    let mut replies: Vec<_> = sayings
        .iter()
        .flat_map(|saying| [refusal("400 Bad Request", saying), reply()])
        .collect();
    replies.extend([refusal("413 Payload Too Large", "too large"), reply()]);
    let (provider, requests) = serve_each(replies);
    let url = unmeasured(&provider).await;

    for saying in sayings.into_iter().chain(["413"]) {
        assert_eq!(post(url.clone(), &ask("any")).await.status(), 200, "{saying}");
    }
    requests.join().unwrap();
}

#[tokio::test]
async fn a_request_too_long_for_every_model_is_the_clients_to_mend() {
    let (provider, requests) = serve_each(vec![
        ("400 Bad Request", "", TOO_LONG),
        ("400 Bad Request", "", TOO_LONG),
        ("400 Bad Request", "", TOO_LONG),
        ("503 Service Unavailable", "", r#"{"error":"busy"}"#),
    ]);
    let url = unmeasured(&provider).await;

    let reply = post(url.clone(), &ask("any")).await;
    assert_eq!(reply.status(), 400);
    assert!(message_of(reply).await.contains("context_length_exceeded"));
    // The larger one may be back later, which a 400 would hide.
    assert_eq!(post(url, &ask("any")).await.status(), 503);
    requests.join().unwrap();
}

#[tokio::test]
async fn an_interactions_client_reaches_another_provider() {
    let (provider, requests) = serve_each(vec![
        ("200 OK", "", CHAT_REPLY),
        ("200 OK", "", CLAUDE_STREAM),
        ("200 OK", "", "data: {\"type\":\"ping\"}\n\n"),
    ]);
    let url = gateway(&provider, None).await.replace("/v1", "/v1beta/interactions");
    let mut body = json!({
        "model": "chat:m", "input": "hi", "store": false, "prompt_cache_key": "k",
        "generation_config": { "max_output_tokens": 9, "tool_choice": "auto" }
    });

    let reply = json_of(post(url.clone(), &body).await).await;
    body["model"] = json!("claude:m");
    body["stream"] = json!(true);
    let stream = post(url.clone(), &body).await.text().await.unwrap();
    let broken = post(url.clone(), &body).await.text().await.unwrap();
    body["previous_interaction_id"] = json!("int_1");
    let stateful = post(url, &body).await;

    assert_eq!(
        (&reply["object"], &reply["status"]),
        (&json!("interaction"), &json!("completed"))
    );
    assert_eq!(reply["steps"][0]["content"][0]["text"], "hello");
    assert_eq!(reply["usage"]["total_tokens"], 3);
    assert!(stream.starts_with("event: interaction.created\n"), "{stream}");
    assert!(stream.contains("event: interaction.completed\n"), "{stream}");
    assert!(stream.ends_with("event: done\ndata: [DONE]\n\n"), "{stream}");
    assert!(broken.starts_with("event: error\n"), "{broken}");
    assert!(
        broken.contains("\"event_type\":\"error\"") && broken.contains("\"code\":\"internal\""),
        "{broken}"
    );
    assert!(!broken.contains("[DONE]"), "{broken}");
    assert_eq!(stateful.status(), 400);
    let refusal = json_of(stateful).await;
    assert_eq!(refusal["error"]["code"], "invalid_argument");
    assert!(
        refusal["error"]["message"]
            .as_str()
            .unwrap()
            .contains("previous_interaction_id")
    );
    assert!(!requests.join().unwrap()[0].contains("prompt_cache_key"));
}

#[tokio::test]
async fn an_interactions_client_keeps_its_settings_at_google() {
    const REPLY: &str = r#"{"id":"i","model":"m","status":"completed","steps":[{"type":"thought","signature":"x"},{"type":"model_output","content":[{"type":"text","text":"hello"}]}],"usage":{}}"#;
    let (provider, requests) = serve_each(vec![("200 OK", "", REPLY)]);
    let client = Client::new().provider_at("gemini", Gemini, "secret", &provider);
    let url = format!("{}/v1beta/interactions", start(Setup::new(client)).await);
    let mut body = json!({
        "model": "gemini:m", "input": "hi", "store": false,
        "generation_config": { "seed": 7, "max_output_tokens": 9, "tool_choice": "any" },
        "response_format": { "type": "text", "mime_type": "application/json" }
    });

    let reply = json_of(post(url.clone(), &body).await).await;
    // Kept by Google, or charged at another price.
    let mut refused = Vec::new();
    for (field, value) in [("store", json!(true)), ("service_tier", json!("priority"))] {
        let was = std::mem::replace(&mut body[field], value);
        refused.push(post(url.clone(), &body).await.status().as_u16());
        body[field] = was;
    }

    assert_eq!(reply["steps"][0], json!({ "type": "thought", "signature": "x" }));
    assert_eq!(refused, [400, 400]);
    let request = requests.join().unwrap().remove(0);
    assert!(request.contains("/interactions HTTP"), "{request}");
    let sent: Value = serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
    for field in ["store", "generation_config", "response_format"] {
        assert_eq!(sent[field], body[field], "{field}");
    }
}
