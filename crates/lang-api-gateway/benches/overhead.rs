//! What the gateway adds to a request, measured against a local server that stands in for a provider.
//!
//! `cargo bench -p lang-api-gateway --bench overhead` measures. `cargo test` runs it too, with a few requests, to see
//! that it still works. See `docs/benchmarks.md`.

use std::convert::Infallible;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::http::header::CONTENT_TYPE;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::serve::ListenerExt;
use axum::{Json, Router};
use serde_json::{Value, json};
use tokio::net::TcpListener;

const KEY: &str = "key-of-the-benchmark";
/// How long the provider takes to answer when many requests are under way. Without a wait, the HTTP client opens
/// connections faster than it gets them back, and the system runs out of them. No real provider is that quick.
const WAIT: Duration = Duration::from_millis(20);
/// Events in a stream, and the time between them.
const EVENTS: usize = 50;
const GAP: Duration = Duration::from_millis(5);

/// When the run started. The provider writes the time since then into each event it streams.
static START: LazyLock<Instant> = LazyLock::new(Instant::now);

/// Whether the provider waits before it answers.
static WAITS: AtomicBool = AtomicBool::new(false);

struct Counts {
    warm_up: usize,
    one_at_a_time: usize,
    together: usize,
    at_once: usize,
    streams: usize,
}

const MEASURE: Counts = Counts {
    warm_up: 500,
    one_at_a_time: 5_000,
    together: 50_000,
    at_once: 256,
    streams: 15,
};
const TRY: Counts = Counts {
    warm_up: 1,
    one_at_a_time: 3,
    together: 100,
    at_once: 8,
    streams: 1,
};

/// The gateway's own program, stopped when dropped.
struct Gateway {
    process: Child,
    url: String,
}

impl Gateway {
    fn start(folder: &Path, config: &str) -> Self {
        let file = folder.join("gateway.toml");
        std::fs::write(&file, config).unwrap();
        let mut process = Command::new(env!("CARGO_BIN_EXE_lang-api-gateway"))
            .current_dir(folder)
            .env("LANG_API_GATEWAY_CONFIG", &file)
            .env("LANG_API_GATEWAY_ADDRESS", "127.0.0.1:0")
            .env("BENCH_KEY", KEY)
            .env_remove("LANG_API_GATEWAY_KEY")
            .env_remove("OTEL_EXPORTER_OTLP_ENDPOINT")
            .env_remove("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT")
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut log = BufReader::new(process.stderr.take().unwrap()).lines();
        let first = log.next().and_then(Result::ok).unwrap_or_default();
        let url = first
            .strip_prefix("listening on ")
            .unwrap_or_else(|| panic!("the gateway did not start: {first}"))
            .to_owned();
        // The log is read to the end, so that the gateway never waits to write it.
        std::thread::spawn(move || log.for_each(drop));
        Self { process, url }
    }
}

impl Drop for Gateway {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// One way to send a request.
#[derive(Clone)]
struct Route {
    name: &'static str,
    url: String,
    body: Value,
}

impl Route {
    fn new(name: &'static str, server: &str, path: &str, body: &Value, model: &str) -> Self {
        let mut body = body.clone();
        body["model"] = json!(model);
        Self {
            name,
            url: format!("{server}{path}"),
            body,
        }
    }

    fn streamed(mut self) -> Self {
        self.body["stream"] = json!(true);
        self
    }

    async fn send(&self, client: &reqwest::Client) -> reqwest::Response {
        let reply = client
            .post(&self.url)
            .bearer_auth(KEY)
            .json(&self.body)
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), 200, "{}", self.name);
        reply
    }

    /// How long the whole reply took.
    async fn time(&self, client: &reqwest::Client) -> Duration {
        let start = Instant::now();
        let reply = self.send(client).await.bytes().await.unwrap();
        let took = start.elapsed();
        assert!(reply.windows(5).any(|part| part == b"lorem"), "{}", self.name);
        took
    }

    /// How long each event of a stream was on its way from the provider.
    async fn delays(&self, client: &reqwest::Client) -> Vec<Duration> {
        let mut reply = self.send(client).await;
        let mut delays = Vec::new();
        let mut text = String::new();
        while let Some(chunk) = reply.chunk().await.unwrap() {
            let now = START.elapsed();
            text.push_str(std::str::from_utf8(&chunk).unwrap());
            while let Some(end) = text.find('\n') {
                let line: String = text.drain(..=end).collect();
                if let Some((_, rest)) = line.split_once("at=") {
                    let (sent, _) = rest.split_once(';').unwrap();
                    delays.push(now - Duration::from_nanos(sent.parse().unwrap()));
                }
            }
        }
        assert_eq!(delays.len(), EVENTS, "{}", self.name);
        delays
    }
}

/// Answers in OpenAI's Chat Completions format at once, or with a stream of events.
async fn provider() -> String {
    async fn answer(body: Bytes) -> Response {
        let body: Value = serde_json::from_slice(&body).unwrap();
        if body["stream"] == true {
            return ([(CONTENT_TYPE, "text/event-stream")], Body::from_stream(events())).into_response();
        }
        if WAITS.load(Ordering::Relaxed) {
            tokio::time::sleep(WAIT).await;
        }
        Json(json!({
            "id": "c", "object": "chat.completion", "created": 1, "model": "m",
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": "lorem ipsum ".repeat(40) },
                "finish_reason": "stop",
            }],
            "usage": { "prompt_tokens": 20, "completion_tokens": 100, "total_tokens": 120 },
        }))
        .into_response()
    }

    fn events() -> impl futures_util::Stream<Item = Result<String, Infallible>> {
        futures_util::stream::unfold(0, |sent| async move {
            if sent > EVENTS {
                return None;
            }
            tokio::time::sleep(GAP).await;
            let event = if sent < EVENTS {
                let text = format!("at={};", START.elapsed().as_nanos());
                let choice = json!({ "index": 0, "delta": { "content": text }, "finish_reason": null });
                format!("data: {}\n\n", json!({ "id": "c", "model": "m", "choices": [choice] }))
            } else {
                let choice = json!({ "index": 0, "delta": {}, "finish_reason": "stop" });
                format!(
                    "data: {}\n\ndata: [DONE]\n\n",
                    json!({ "id": "c", "model": "m", "choices": [choice] })
                )
            };
            Some((Ok(event), sent + 1))
        })
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    // Without this the system may hold back small events, and the stand-in would be what is measured.
    let listener = listener.tap_io(|stream| stream.set_nodelay(true).unwrap());
    let router = Router::new()
        .route("/v1/chat/completions", post(answer))
        .layer(axum::extract::DefaultBodyLimit::disable());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    url
}

/// The value that `part` of the others do not exceed.
fn quantile(sorted: &[Duration], part: f64) -> Duration {
    sorted[((sorted.len() - 1) as f64 * part).round() as usize]
}

fn ms(time: Duration) -> String {
    format!("{:.2} ms", time.as_secs_f64() * 1000.0)
}

/// The median and the 99th percentile.
fn summary(mut times: Vec<Duration>) -> (Duration, Duration) {
    times.sort_unstable();
    (quantile(&times, 0.5), quantile(&times, 0.99))
}

/// A table of times, each compared with the first route's.
fn compare(routes: &[Route], times: Vec<Vec<Duration>>) {
    println!("| Route | Median | 99th percentile | Added to the median |\n|---|---:|---:|---:|");
    let mut direct = None;
    for (route, times) in routes.iter().zip(times) {
        let (median, high) = summary(times);
        let added = direct.map_or("-".to_owned(), |direct| ms(median.saturating_sub(direct)));
        direct.get_or_insert(median);
        println!("| {} | {} | {} | {added} |", route.name, ms(median), ms(high));
    }
    println!();
}

/// Asks each route in turn, so that a change in the machine's speed touches all of them.
async fn one_at_a_time(client: &reqwest::Client, routes: &[Route], counts: &Counts) {
    let mut times = vec![Vec::new(); routes.len()];
    for round in 0..counts.warm_up + counts.one_at_a_time {
        for (route, times) in routes.iter().zip(&mut times) {
            let took = route.time(client).await;
            if round >= counts.warm_up {
                times.push(took);
            }
        }
    }
    compare(routes, times);
}

async fn together(client: &reqwest::Client, routes: &[Route], counts: &Counts) {
    println!("| Route | Requests per second | Median | 99th percentile |\n|---|---:|---:|---:|");
    WAITS.store(true, Ordering::Relaxed);
    for route in routes {
        let run = async |each: usize| {
            let start = Instant::now();
            let tasks: Vec<_> = (0..counts.at_once)
                .map(|_| {
                    let (client, route) = (client.clone(), route.clone());
                    tokio::spawn(async move {
                        let mut times = Vec::with_capacity(each);
                        for _ in 0..each {
                            times.push(route.time(&client).await);
                        }
                        times
                    })
                })
                .collect();
            let mut times = Vec::new();
            for task in tasks {
                times.extend(task.await.unwrap());
            }
            (times, start.elapsed())
        };
        run((counts.warm_up * 10).div_ceil(counts.at_once)).await;
        let (times, took) = run(counts.together.div_ceil(counts.at_once)).await;
        let rate = times.len() as f64 / took.as_secs_f64();
        let (median, high) = summary(times);
        println!("| {} | {rate:.0} | {} | {} |", route.name, ms(median), ms(high));
    }
    WAITS.store(false, Ordering::Relaxed);
    println!();
}

async fn streams(client: &reqwest::Client, routes: &[Route], counts: &Counts) {
    let mut times = vec![Vec::new(); routes.len()];
    for _ in 0..counts.streams {
        for (route, times) in routes.iter().zip(&mut times) {
            times.extend(route.delays(client).await);
        }
    }
    compare(routes, times);
}

#[tokio::main]
async fn main() {
    LazyLock::force(&START);
    // Cargo says so when it is `cargo bench` that runs this.
    let counts = if std::env::args().any(|arg| arg == "--bench") {
        MEASURE
    } else {
        TRY
    };

    let folder = std::env::temp_dir().join(format!("lang-api-bench-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let provider = provider().await;
    let basic =
        format!("[providers.chat]\napi = \"openai-chat\"\nbase_url = \"{provider}/v1\"\nkey_env = \"BENCH_KEY\"\n");
    let checked = format!(
        r#"{basic}
        [models]
        fast = "chat:m"
        [keys.bench]
        key_env = "BENCH_KEY"
        team = "all"
        models = ["fast"]
        requests_per_minute = 1000000000
        [limits."chat:m"]
        context = 128000
        [guardrails]
        redact_secrets = true
        [teams.all]
        "#
    );
    let budgeted = format!(
        r#"{checked}
        budget = {{ usd = 1000000, per = "day" }}
        [prices."chat:m"]
        input = 0.15
        output = 0.60
        [spend]
        file = "spend.json"
        "#
    );
    let [basic, checked, budgeted] = [basic, checked, budgeted].map(|config| Gateway::start(&folder, &config));
    let client = reqwest::Client::builder().no_proxy().tcp_nodelay(true).build().unwrap();

    let short = json!({ "max_tokens": 100, "messages": [{ "role": "user", "content": "What is a gateway?" }] });
    let turns: Vec<_> = (0..100)
        .map(|turn| {
            let role = if turn % 2 == 0 { "user" } else { "assistant" };
            json!({ "role": role, "content": "The quick brown fox jumps over it. ".repeat(29) })
        })
        .chain([json!({ "role": "user", "content": "Go on." })])
        .collect();
    let long = json!({ "max_tokens": 100, "messages": turns });

    const CHAT: &str = "/v1/chat/completions";
    let routes = |body: &Value| {
        [
            Route::new("Straight to the provider", &provider, CHAT, body, "m"),
            Route::new("Gateway, same format", &basic.url, CHAT, body, "chat:m"),
            Route::new(
                "Gateway, from Anthropic's format",
                &basic.url,
                "/v1/messages",
                body,
                "chat:m",
            ),
            Route::new("Gateway, with a key and redaction", &checked.url, CHAT, body, "fast"),
            Route::new("Gateway, with a budget too", &budgeted.url, CHAT, body, "fast"),
        ]
    };

    println!(
        "lang-api-gateway {} on {} {}, {} threads\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::thread::available_parallelism().map_or(0, usize::from),
    );
    println!("### A short request, one at a time\n");
    one_at_a_time(&client, &routes(&short), &counts).await;
    println!(
        "### A conversation of {} kB, one at a time\n",
        long.to_string().len() / 1000
    );
    one_at_a_time(&client, &routes(&long), &counts).await;
    println!(
        "### Short requests, {} at once, to a provider that takes {} ms\n",
        counts.at_once,
        WAIT.as_millis()
    );
    together(&client, &routes(&short), &counts).await;
    println!("### The delay of each streamed event\n");
    streams(&client, &routes(&short).map(Route::streamed), &counts).await;

    drop((basic, checked, budgeted));
    let _ = std::fs::remove_dir_all(folder);
}
