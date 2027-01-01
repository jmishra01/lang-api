//! An HTTP server that accepts OpenAI Chat Completions and Responses, Anthropic Messages and Gemini
//! `generateContent` and Interactions requests and sends each to the provider named in its `provider:model` string.
//! It serves embeddings in OpenAI's format too.

pub mod access;
pub mod cache;
pub mod config;
mod embed;
pub mod guard;
pub mod metrics;
pub mod routing;
mod serve;
pub mod spend;
mod trace;

use std::collections::HashMap;
use std::convert::Infallible;
use std::future::Future;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use axum::Router;
use axum::body::{Bytes, HttpBody};
use axum::extract::rejection::BytesRejection;
use axum::extract::{DefaultBodyLimit, FromRequest, Path, RawQuery, Request as HttpRequest, State};
use axum::http::uri::Authority;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event as Frame, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use futures_util::stream;
use lang_api::protocol::{
    Anthropic, Gemini, GenerateContent, Incoming, OpenAi, OpenAiChat, ServerProtocol, StreamEncoder,
};
use lang_api::{Client, EmbedRequest, Embeddings, Error, Event, EventStream, Part, Request, Usage};
use serde_json::{Value, json};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::access::{Access, Refusal, Who};
use crate::cache::Cache;
use crate::guard::Guardrail;
use crate::metrics::{Metrics, Timer};
use crate::routing::Routing;
pub use crate::serve::serve;
use crate::spend::{Hold, Period, Refused, Spend};
use crate::trace::Call;

/// Room for the images and files a request can carry.
const BODY_LIMIT: usize = 32 * 1024 * 1024;
/// Room for the request bodies held at once, unless set otherwise.
const BODY_ROOM: usize = 256 * 1024 * 1024;
/// How long a request body may take to arrive, unless set otherwise.
const BODY_TIMEOUT: Duration = Duration::from_secs(120);

/// Fields of a provider's own that any client may set: they change the reply, not what a token
/// costs, what the provider keeps or what else it does.
const HARMLESS: [&str; 18] = [
    "frequency_penalty",
    "logit_bias",
    "logprobs",
    "metadata",
    "parallel_tool_calls",
    "presence_penalty",
    "prompt_cache_key",
    "response_format",
    "safety_identifier",
    "seed",
    "stop",
    "stop_sequences",
    "thinking",
    "tool_choice",
    "top_k",
    "top_logprobs",
    "top_p",
    "user",
];
/// The same for the Responses format, whose codec lets only harmless settings into the first three.
const HARMLESS_RESPONSES: [&str; 4] = ["reasoning", "text", "tools", "truncation"];
/// The same for the Interactions format, whose codec refuses the settings it does not know.
const HARMLESS_INTERACTIONS: [&str; 1] = ["generation_config"];
/// The output, in tokens, that a request is taken to need when it sets no limit.
const UNSTATED_OUTPUT: u64 = 4096;
/// The input, in tokens, that an image or a file is taken to be.
const ATTACHMENT: u64 = 2000;

/// The format a client speaks.
#[derive(Clone, Copy)]
enum Format {
    OpenAi,
    Responses,
    Anthropic,
    Gemini,
    Interactions,
}

impl Format {
    fn codec(self) -> Box<dyn ServerProtocol> {
        match self {
            Self::OpenAi => Box::new(OpenAiChat::default()),
            Self::Responses => Box::new(OpenAi),
            Self::Anthropic => Box::new(Anthropic),
            Self::Gemini => Box::new(GenerateContent),
            Self::Interactions => Box::new(Gemini),
        }
    }

    fn error_body(self, status: StatusCode, message: &str) -> Value {
        if let Self::Gemini | Self::Interactions = self {
            let kind = match status.as_u16() {
                401 => "UNAUTHENTICATED",
                403 => "PERMISSION_DENIED",
                404 => "NOT_FOUND",
                429 => "RESOURCE_EXHAUSTED",
                503 | 529 => "UNAVAILABLE",
                504 => "DEADLINE_EXCEEDED",
                500.. => "INTERNAL",
                _ => "INVALID_ARGUMENT",
            };
            return match self {
                // The newer format has the name alone, in small letters.
                Self::Interactions => json!({ "error": { "code": kind.to_ascii_lowercase(), "message": message } }),
                _ => json!({ "error": { "code": status.as_u16(), "message": message, "status": kind } }),
            };
        }
        let kind = match status.as_u16() {
            401 => "authentication_error",
            403 => "permission_error",
            404 => "not_found_error",
            413 => "request_too_large",
            429 => "rate_limit_error",
            529 => "overloaded_error",
            500.. => "api_error",
            _ => "invalid_request_error",
        };
        let error = json!({ "type": kind, "message": message });
        match self {
            Self::OpenAi | Self::Responses => json!({ "error": error }),
            _ => json!({ "type": "error", "error": error }),
        }
    }

    /// An error in a stream of which `sent` events have gone out.
    fn stream_error(self, failure: &Failure, sent: usize) -> Value {
        let body = self.error_body(failure.status, &failure.message);
        match self {
            Self::Responses => json!({
                "type": "error",
                "code": body["error"]["type"],
                "message": failure.message,
                "param": null,
                "sequence_number": sent,
            }),
            Self::Interactions => json!({ "event_type": "error", "error": body["error"] }),
            _ => body,
        }
    }

    fn frame(self, data: &Value) -> Frame {
        let name = match self {
            Self::Anthropic | Self::Responses => data["type"].as_str(),
            Self::Interactions => data["event_type"].as_str(),
            Self::OpenAi | Self::Gemini => None,
        };
        let frame = name.map_or_else(Frame::default, |name| Frame::default().event(name));
        frame.data(data.to_string())
    }
}

/// An error on its way to the client.
struct Failure {
    status: StatusCode,
    message: String,
    /// Seconds.
    retry_after: Option<u64>,
}

impl Failure {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            retry_after: None,
        }
    }

    /// For a request that cannot be read or sent on.
    fn request(error: &Error) -> Self {
        let status = match error {
            Error::UnknownProvider(_) => StatusCode::NOT_FOUND,
            _ => StatusCode::BAD_REQUEST,
        };
        Self::new(status, error.to_string())
    }

    /// For what went wrong with the provider. What concerns the gateway's own setup is logged
    /// and kept from the client.
    fn provider(error: &Error) -> Self {
        match error {
            Error::Api {
                status: 401 | 403,
                body,
                ..
            } => {
                // Escaped, here and below: it may repeat a client's text, line breaks and all.
                eprintln!("the provider refused the gateway's key: {body:?}");
                Self::new(StatusCode::BAD_GATEWAY, "the provider refused the gateway's key")
            }
            Error::Api {
                status,
                body,
                rate_limit,
            } => Self {
                message: match status {
                    // About the request, so of use to the client.
                    400 | 404 | 413 | 422 => body.clone(),
                    _ => {
                        eprintln!("the provider failed with status {status}: {body:?}");
                        match status {
                            429 => "the provider is limiting requests",
                            _ => "the provider failed",
                        }
                        .to_owned()
                    }
                },
                // An error can also arrive inside a reply that began with success.
                status: StatusCode::from_u16(*status)
                    .ok()
                    .filter(|status| status.is_client_error() || status.is_server_error())
                    .unwrap_or(StatusCode::BAD_GATEWAY),
                retry_after: rate_limit.retry_after.map(|wait| wait.as_secs()),
            },
            Error::Auth(_) => {
                eprintln!("{:?}", error.to_string());
                Self::new(StatusCode::BAD_GATEWAY, "the gateway could not log in to the provider")
            }
            Error::Http(_) | Error::Decode(_) => {
                eprintln!("{:?}", error.to_string());
                Self::new(StatusCode::BAD_GATEWAY, "no usable reply from the provider")
            }
            _ => Self::request(error),
        }
    }

    fn respond(self, format: Format) -> Response {
        let body = format.error_body(self.status, &self.message).to_string();
        let mut response = (self.status, [(header::CONTENT_TYPE, "application/json")], body).into_response();
        if let Some(seconds) = self.retry_after {
            response.headers_mut().insert(header::RETRY_AFTER, seconds.into());
        }
        response
    }
}

struct Gateway {
    client: Client,
    /// The same without retries, for a target that has another waiting behind it.
    once: Client,
    routing: Routing,
    access: Access,
    spend: Arc<Spend>,
    cache: Cache,
    guardrails: Vec<Box<dyn Guardrail>>,
    metrics: Arc<Metrics>,
    /// Set when `/metrics` is served: the keys that may read it. A lone key may if empty.
    readers: Option<Vec<String>>,
    passed: HashMap<String, Vec<String>>,
    /// What is left of the room for request bodies, in KiB.
    room: Arc<Semaphore>,
    body_timeout: Duration,
}

/// What a gateway is made of. [`Setup::new`] takes anyone, knows no shorter names, sets no
/// prices, keeps no replies,
/// checks nothing and does not serve its metrics.
#[non_exhaustive]
pub struct Setup {
    pub client: Client,
    pub routing: Routing,
    pub access: Access,
    pub spend: Spend,
    pub cache: Cache,
    /// Each sees a call in turn.
    pub guardrails: Vec<Box<dyn Guardrail>>,
    /// To serve `/metrics`, the names of the keys that may read it. Without names, a gateway with
    /// one key lets that one, and a gateway with several lets none: they would see each other's.
    pub metrics: Option<Vec<String>>,
    /// For each provider, the fields of its own that clients may set, beside those that only shape
    /// the reply. Others are refused: they can cost more than the tokens that are counted, or keep
    /// a conversation at the provider.
    pub passed: HashMap<String, Vec<String>>,
    /// Bytes of request bodies held at once, over all requests; one that does not fit gets
    /// status 503. It bounds the memory that requests can take up.
    pub body_room: usize,
    /// How long a request body may take to arrive.
    pub body_timeout: Duration,
}

impl Setup {
    pub fn new(client: Client) -> Self {
        Self {
            client,
            routing: Routing::default(),
            access: Access::default(),
            spend: Spend::default(),
            cache: Cache::default(),
            guardrails: Vec::new(),
            metrics: None,
            passed: HashMap::new(),
            body_room: BODY_ROOM,
            body_timeout: BODY_TIMEOUT,
        }
    }
}

/// The key a request carries, as any of the formats sends one.
fn given_key(headers: &HeaderMap) -> Option<&str> {
    let value = |name| headers.get(name).and_then(|value: &HeaderValue| value.to_str().ok());
    let bearer = value(header::AUTHORIZATION.as_str()).and_then(|value| value.strip_prefix("Bearer "));
    bearer
        .or_else(|| value("x-api-key"))
        .or_else(|| value("x-goog-api-key"))
}

/// `GET /metrics`. Reading it does not count toward a limit.
async fn read_metrics(State(gateway): State<Arc<Gateway>>, headers: HeaderMap) -> Response {
    let Some(readers) = &gateway.readers else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !gateway.access.is_open() {
        let Some(name) = gateway.access.name_of(given_key(&headers)) else {
            return StatusCode::UNAUTHORIZED.into_response();
        };
        let allowed = if readers.is_empty() {
            gateway.access.is_single()
        } else {
            readers.iter().any(|reader| reader == name)
        };
        if !allowed {
            let why = "the gateway's config does not name this key under [metrics]";
            return (StatusCode::FORBIDDEN, why).into_response();
        }
    }
    let kind = [(header::CONTENT_TYPE, "text/plain; version=0.0.4")];
    (kind, gateway.metrics.render()).into_response()
}

fn spent(period: Period) -> Failure {
    // Not 429, which clients retry: waiting a few seconds will not help.
    Failure::new(
        StatusCode::FORBIDDEN,
        match period {
            Period::Day => "the budget for today is spent",
            Period::Month => "the budget for this month is spent",
        },
    )
}

impl Gateway {
    /// Checks the request's key, as any of the formats sends one, counts the request and looks
    /// at the caller's budgets.
    fn admit(&self, headers: &HeaderMap) -> Result<Who, Failure> {
        let who = self
            .access
            .admit(given_key(headers), Instant::now())
            .map_err(|refusal| match refusal {
                Refusal::Unknown => Failure::new(StatusCode::UNAUTHORIZED, "missing or wrong API key"),
                Refusal::Limited(wait) => Failure {
                    // Rounded up, so that a client that waits as told is let in.
                    retry_after: Some(wait.as_secs() + u64::from(wait.subsec_nanos() > 0)),
                    ..Failure::new(StatusCode::TOO_MANY_REQUESTS, "too many requests for this key")
                },
            })?;
        match self.spend.exhausted(&who, SystemTime::now()) {
            Some((period, _)) => Err(spent(period)),
            None => Ok(who),
        }
    }
}

/// `POST /v1/chat/completions`, `POST /v1/responses`, `POST /v1/messages` and, under `/v1` and `/v1beta`,
/// `POST models/{model}:generateContent` and `:streamGenerateContent?alt=sse`, served by the
/// providers of the client. `POST /v1/embeddings` is served by those that have embeddings. A name that the routing knows goes to its targets: the next is tried
/// when one is rate limited, fails or cannot be reached.
///
/// Unless the access is open, a request must carry one of its keys as a bearer token, in `x-api-key`
/// or in `x-goog-api-key`, and is held to that key's limits. When it is open, anyone who can reach
/// the server can spend on the providers. What each request costs is counted, and a caller whose
/// budget is used up is turned away.
///
/// A request's key is checked before its body is read, and the bodies held at once are limited.
/// Open access is only for this machine: a request whose `Host` names another is refused, so
/// that a web page cannot reach the server through a name of its own.
///
/// With a cache, a request that is not streamed and is the same as an earlier one of the same team,
/// or of the same key without a team, gets the earlier reply. `cache-control: no-cache` asks the
/// provider again.
pub fn router(setup: Setup) -> Router {
    let Setup {
        client,
        routing,
        access,
        spend,
        cache,
        guardrails,
        metrics,
        passed,
        body_room,
        body_timeout,
    } = setup;
    let open = access.is_open();
    let router = Router::new()
        .route(
            "/v1/chat/completions",
            post(|state, headers, request| handle(Format::OpenAi, None, state, headers, request)),
        )
        .route(
            "/v1/responses",
            post(|state, headers, request| handle(Format::Responses, None, state, headers, request)),
        )
        .route(
            "/v1/messages",
            post(|state, headers, request| handle(Format::Anthropic, None, state, headers, request)),
        )
        .route("/v1/embeddings", post(embeddings))
        .route("/v1/interactions", post(interactions))
        .route("/v1beta/interactions", post(interactions))
        // A wildcard, since model names may hold slashes.
        .route("/v1/models/{*target}", post(gemini))
        .route("/v1beta/models/{*target}", post(gemini))
        .route("/metrics", get(read_metrics))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .with_state(Arc::new(Gateway {
            room: Arc::new(Semaphore::new((body_room / 1024).min(Semaphore::MAX_PERMITS))),
            body_timeout,
            once: client.clone().max_retries(0),
            client,
            routing,
            access,
            spend: Arc::new(spend),
            cache,
            guardrails,
            metrics: Arc::default(),
            readers: metrics,
            passed,
        }));
    if open {
        router.layer(middleware::from_fn(local_only))
    } else {
        router
    }
}

/// Without keys, the only protection is that others cannot reach the server. A web page can, by
/// pointing a name of its own at this machine, and the browser then names that in `Host`.
async fn local_only(request: HttpRequest, next: Next) -> Response {
    let host = request.headers().get(header::HOST);
    // Browsers always send it, so a request without one is not from a web page.
    if host.is_none_or(|host| host.to_str().is_ok_and(is_local)) {
        return next.run(request).await;
    }
    let message = "without gateway keys, only requests to localhost or a loopback address are served";
    let body = json!({ "error": { "type": "permission_error", "message": message } }).to_string();
    let json_type = [(header::CONTENT_TYPE, "application/json")];
    (StatusCode::FORBIDDEN, json_type, body).into_response()
}

/// Whether a `Host` value, with or without a port, names this machine.
fn is_local(host: &str) -> bool {
    let Ok(authority) = host.parse::<Authority>() else {
        return false;
    };
    let name = authority.host().trim_start_matches('[').trim_end_matches(']');
    let name = name.strip_suffix('.').unwrap_or(name).to_ascii_lowercase();
    name == "localhost"
        || name.ends_with(".localhost")
        || name.parse::<IpAddr>().is_ok_and(|address| address.is_loopback())
}

/// What the URL says, in the format that keeps the model and the choice to stream there.
struct Target {
    model: String,
    stream: bool,
}

async fn gemini(
    Path(target): Path<String>,
    RawQuery(query): RawQuery,
    state: State<Arc<Gateway>>,
    headers: HeaderMap,
    request: HttpRequest,
) -> Response {
    let sse = query.is_some_and(|query| query.split('&').any(|pair| pair == "alt=sse"));
    let stream = match target.rsplit_once(':') {
        Some((model, "generateContent")) => Ok((model, false)),
        Some((model, "streamGenerateContent")) if sse => Ok((model, true)),
        Some((_, "streamGenerateContent")) => Err(Failure::new(
            StatusCode::BAD_REQUEST,
            "streaming is only served with alt=sse",
        )),
        _ => Err(Failure::new(StatusCode::NOT_FOUND, "no such method")),
    };
    match stream {
        Ok((model, stream)) => {
            let target = Target {
                model: model.to_owned(),
                stream,
            };
            handle(Format::Gemini, Some(target), state, headers, request).await
        }
        Err(failure) => failure.respond(Format::Gemini),
    }
}

async fn interactions(state: State<Arc<Gateway>>, headers: HeaderMap, request: HttpRequest) -> Response {
    handle(Format::Interactions, None, state, headers, request).await
}

async fn handle(
    format: Format,
    target: Option<Target>,
    state: State<Arc<Gateway>>,
    headers: HeaderMap,
    request: HttpRequest,
) -> Response {
    admitted(format, state, headers, request, |admitted| {
        answer(format, target, admitted)
    })
    .await
}

async fn embeddings(state: State<Arc<Gateway>>, headers: HeaderMap, request: HttpRequest) -> Response {
    admitted(Format::OpenAi, state, headers, request, answer_embeddings).await
}

/// A request whose key is good, with its body.
struct Admitted {
    gateway: Arc<Gateway>,
    who: Who,
    headers: HeaderMap,
    body: Bytes,
    /// Given back once the request has been answered.
    _room: OwnedSemaphorePermit,
    timer: Timer,
}

/// Checks the key, reads the body and has `work` answer. `format` is for errors.
async fn admitted<F>(
    format: Format,
    State(gateway): State<Arc<Gateway>>,
    headers: HeaderMap,
    request: HttpRequest,
    work: impl FnOnce(Admitted) -> F,
) -> Response
where
    F: Future<Output = Result<Response, Failure>> + Send + 'static,
{
    let timer = Timer::start(gateway.metrics.clone());
    let metrics = gateway.metrics.clone();
    let who = match gateway.admit(&headers) {
        Ok(who) => who,
        Err(failure) => {
            metrics.request(&Who::default(), failure.status.as_u16());
            return failure.respond(format);
        }
    };
    // Only now that the key has been checked: nobody else gets to fill memory.
    let (body, room) = match read_body(&gateway, request).await {
        Ok(read) => read,
        Err(failure) => {
            metrics.request(&who, failure.status.as_u16());
            return failure.respond(format);
        }
    };
    let budgeted = gateway.spend.budgeted(&who);
    let caller = who.clone();
    let work = work(Admitted {
        gateway,
        who,
        headers,
        body,
        _room: room,
        timer,
    });
    let result = if budgeted {
        // Carried through even if the client goes away, so that what is billed is counted.
        tokio::spawn(work).await.unwrap_or_else(|_| {
            Err(Failure::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "the request was not finished",
            ))
        })
    } else {
        work.await
    };
    let response = result.unwrap_or_else(|failure| failure.respond(format));
    metrics.request(&caller, response.status().as_u16());
    response
}

async fn read_body(gateway: &Gateway, request: HttpRequest) -> Result<(Bytes, OwnedSemaphorePermit), Failure> {
    // A body that does not say its length may be as long as any.
    let length = request.body().size_hint().exact();
    let length = length
        .and_then(|length| usize::try_from(length).ok())
        .unwrap_or(BODY_LIMIT);
    let kib = u32::try_from(length.min(BODY_LIMIT).div_ceil(1024).max(1)).unwrap_or(u32::MAX);
    let room = gateway.room.clone().try_acquire_many_owned(kib).map_err(|_| Failure {
        retry_after: Some(1),
        ..Failure::new(StatusCode::SERVICE_UNAVAILABLE, "too many requests at once")
    })?;
    let body = tokio::time::timeout(gateway.body_timeout, Bytes::from_request(request, &()))
        .await
        .map_err(|_| Failure::new(StatusCode::REQUEST_TIMEOUT, "the body did not arrive in time"))?
        .map_err(|rejection: BytesRejection| Failure::new(rejection.status(), rejection.body_text()))?;
    Ok((body, room))
}

/// Reads the body as JSON and shows it to the guardrails.
fn read_json(admitted: &Admitted, target: Option<&Target>) -> Result<Value, Failure> {
    let Admitted {
        gateway,
        who,
        headers,
        body,
        ..
    } = admitted;
    // A web page cannot send this type to another origin without permission.
    let json_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("application/json"));
    if !json_type {
        return Err(Failure::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "content-type must be application/json",
        ));
    }
    let mut body: Value = serde_json::from_slice(body)
        .map_err(|error| Failure::new(StatusCode::BAD_REQUEST, format!("the body is not JSON: {error}")))?;

    if let (Some(target), Value::Object(fields)) = (target, &mut body) {
        fields.insert("model".to_owned(), json!(target.model));
    }

    for guardrail in &gateway.guardrails {
        guardrail
            .before(who, &mut body)
            .map_err(|why| Failure::new(StatusCode::BAD_REQUEST, why))?;
    }
    Ok(body)
}

/// What a reply is kept under: the whole request and whose it is, so that only an identical one
/// gets the same reply. `kind` sets formats apart.
fn cache_key(gateway: &Gateway, who: &Who, kind: u8, body: &Value) -> Option<String> {
    gateway.cache.is_on().then(|| {
        let scope = who.team.as_ref().map_or(("key", &who.key), |_| ("team", &who.team));
        json!([scope.0, scope.1, kind, body]).to_string()
    })
}

/// The reply kept from before, unless the client wants a fresh one.
fn kept(gateway: &Gateway, who: &Who, headers: &HeaderMap, asked: Option<&str>) -> Option<Response> {
    let fresh = headers
        .get(header::CACHE_CONTROL)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.split(',').any(|part| part.trim() == "no-cache"));
    let reply = gateway.cache.get(asked.filter(|_| !fresh)?, Instant::now())?;
    eprintln!("cache hit key={}", who.key.as_deref().unwrap_or("-"));
    gateway.metrics.cache_hit(who);
    Some(whole(reply.to_string(), "hit"))
}

/// Whether the caller may ask for a model.
fn check_model(gateway: &Gateway, who: &Who, model: &str) -> Result<(), Failure> {
    // The name goes into logs, where a line break would start a line of the client's own.
    if model.chars().any(char::is_control) {
        return Err(Failure::new(
            StatusCode::BAD_REQUEST,
            "a model name cannot hold control characters",
        ));
    }
    if !gateway.access.may_use(who, model) {
        return Err(Failure::new(
            StatusCode::FORBIDDEN,
            format!("this key may not use the model {model}"),
        ));
    }
    Ok(())
}

/// Counts in the cache as a format of its own.
const EMBEDDINGS: u8 = u8::MAX;

async fn answer_embeddings(admitted: Admitted) -> Result<Response, Failure> {
    let body = read_json(&admitted, None)?;
    let Admitted {
        gateway,
        who,
        headers,
        mut timer,
        _room,
        ..
    } = admitted;
    let asked = cache_key(&gateway, &who, EMBEDDINGS, &body);
    let incoming = embed::decode(body).map_err(|error| Failure::request(&error))?;
    let model = &incoming.request.model;
    check_model(&gateway, &who, model)?;
    // Vectors of different models cannot be compared, and nothing would show that they were mixed.
    let own = |target: &routing::Target| target.model.split_once(':').map(|(_, model)| model.to_owned());
    let mut models = gateway.routing.targets(model).iter().map(own);
    if let Some(first) = models.next()
        && models.any(|other| other != first)
    {
        return Err(Failure::new(
            StatusCode::BAD_REQUEST,
            format!("{model} stands for different models, whose embeddings cannot be compared"),
        ));
    }
    if let Some(reply) = kept(&gateway, &who, &headers, asked.as_deref()) {
        return Ok(reply);
    }

    let mut call = Call::embed(&headers);
    let (reply, model, hold) = attempt(&gateway, &who, &incoming, &mut call)
        .await
        .inspect_err(|failure| call.failed(failure.status.as_str()))?;
    timer.model = Some(model.clone());
    call.embedded(&reply);
    let meter = Meter {
        metrics: gateway.metrics.clone(),
        spend: gateway.spend.clone(),
        who,
        model,
        call,
        _hold: hold,
    };
    meter.charge(reply.usage);
    let body = embed::encode(&reply, incoming.base64).map_err(|error| Failure::provider(&error))?;
    if let Some(asked) = &asked {
        gateway.cache.put(asked, &body, Instant::now());
    }
    Ok(whole(body, "miss"))
}

async fn answer(format: Format, target: Option<Target>, admitted: Admitted) -> Result<Response, Failure> {
    let body = read_json(&admitted, target.as_ref())?;
    let Admitted {
        gateway,
        who,
        headers,
        mut timer,
        _room,
        ..
    } = admitted;
    let asked = cache_key(&gateway, &who, format as u8, &body);

    let codec = format.codec();
    let mut incoming = codec.decode_request(body).map_err(|error| Failure::request(&error))?;
    if let Some(target) = target {
        incoming.stream = target.stream;
    }
    // Before the cache, which a team shares.
    check_model(&gateway, &who, &incoming.request.model)?;
    // The provider would move to a model that is on no list, at a price nobody set.
    if incoming.request.fallback.is_some() && (gateway.access.has_models(&who) || gateway.spend.budgeted(&who)) {
        return Err(Failure::new(
            StatusCode::BAD_REQUEST,
            "fallbacks are not open to a key with a budget or a list of models",
        ));
    }
    if incoming.stream && gateway.guardrails.iter().any(|guardrail| guardrail.checks_replies()) {
        return Err(Failure::new(
            StatusCode::BAD_REQUEST,
            "streaming is not served here: replies are checked whole",
        ));
    }
    // Streams are neither kept nor answered from what is kept.
    let asked = asked.filter(|_| !incoming.stream);
    if let Some(reply) = kept(&gateway, &who, &headers, asked.as_deref()) {
        return Ok(reply);
    }

    // Built first: until the provider names its model, a stream repeats the one asked for.
    let encoder = incoming.stream.then(|| codec.stream_encoder(&incoming));
    let mut call = Call::start(&headers, &incoming.request, incoming.stream);
    let chat = Chat {
        codec: codec.as_ref(),
        incoming: &incoming,
    };
    let (answer, model, hold) = attempt(&gateway, &who, &chat, &mut call)
        .await
        .inspect_err(|failure| call.failed(failure.status.as_str()))?;
    timer.stream = incoming.stream;
    timer.model = Some(model.clone());
    let meter = Meter {
        metrics: gateway.metrics.clone(),
        spend: gateway.spend.clone(),
        who: who.clone(),
        model,
        call,
        _hold: hold,
    };
    match (answer, encoder) {
        (Answer::Stream(first, events), Some(encoder)) => {
            let mut events = Metered {
                events: Some(events),
                meter: Some(meter),
                timer: Some(timer),
            };
            if let Some(first) = &first {
                events.observe(first);
            }
            Ok(reply_stream(format, first, events, encoder))
        }
        (Answer::Whole(mut reply), None) => {
            meter.record(&reply);
            for guardrail in &gateway.guardrails {
                guardrail
                    .after(&who, &mut reply)
                    .map_err(|why| Failure::new(StatusCode::BAD_REQUEST, why))?;
            }
            let body = codec
                .encode_response(&reply)
                .map_err(|error| Failure::provider(&error))?
                .to_string();
            if let Some(asked) = &asked {
                gateway.cache.put(asked, &body, Instant::now());
            }
            Ok(whole(body, "miss"))
        }
        _ => unreachable!("a stream is answered with a stream"),
    }
}

/// A reply sent in one piece, saying whether it was kept from before.
fn whole(body: String, cache: &'static str) -> Response {
    let headers = [
        (header::CONTENT_TYPE, "application/json"),
        (HeaderName::from_static("x-lang-api-cache"), cache),
    ];
    (headers, body).into_response()
}

/// Where the cost of one request goes.
struct Meter {
    metrics: Arc<Metrics>,
    spend: Arc<Spend>,
    who: Who,
    model: String,
    /// Its span, which ends with the meter.
    call: Call,
    /// Given back once the cost has been counted.
    _hold: Option<Hold>,
}

impl Meter {
    fn record(mut self, reply: &lang_api::Response) {
        self.call.replied(reply);
        self.charge(reply.usage);
    }

    fn charge(self, usage: Usage) {
        let cost = self.spend.record(&self.who, &self.model, usage, SystemTime::now());
        self.metrics.usage(&self.who, &self.model, usage, cost);
    }
}

/// A provider's stream, whose usage is counted when its last event says what it was.
struct Metered {
    events: Option<Box<EventStream>>,
    meter: Option<Meter>,
    /// Stops when the client's reply does, not when the provider's has been read.
    timer: Option<Timer>,
}

impl Metered {
    fn observe(&mut self, event: &Event) {
        if let Event::Done(reply) = event
            && let Some(meter) = self.meter.take()
        {
            meter.record(reply);
        }
    }

    async fn next(&mut self) -> Result<Option<Event>, Error> {
        let Some(events) = &mut self.events else {
            return Ok(None);
        };
        let next = events.next().await;
        match &next {
            Ok(Some(event)) => self.observe(event),
            Err(error) => {
                if let Some(meter) = &mut self.meter {
                    count_failure(&meter.metrics, &meter.model, error);
                    meter.call.failed(&kind(error));
                }
            }
            Ok(None) => {}
        }
        next
    }
}

/// A client that stops reading must not get the reply free of its budget: the rest is read
/// from the provider for the sake of the count. Without a budget the request is dropped.
impl Drop for Metered {
    fn drop(&mut self) {
        drop(self.timer.take());
        let Some(meter) = self.meter.take() else {
            return;
        };
        if !meter.spend.budgeted(&meter.who) {
            return;
        }
        if let Some(mut events) = self.events.take() {
            tokio::spawn(async move {
                while let Ok(Some(event)) = events.next().await {
                    if let Event::Done(reply) = event {
                        meter.record(&reply);
                        break;
                    }
                }
            });
        }
    }
}

/// What a provider gave back.
enum Answer {
    Whole(Box<lang_api::Response>),
    /// The first event, if it was waited for, and the rest.
    Stream(Option<Event>, Box<EventStream>),
}

/// A request that any of several targets can answer.
trait Ask: Sync {
    /// The request as it goes to one target.
    type Ready: Send + Sync;
    type Reply: Send;

    /// As the client named it.
    fn model(&self) -> &str;

    /// A guess at what it will use.
    fn expected(&self) -> Usage;

    /// The tokens a model must have room for, in and out.
    fn size(&self) -> (u64, u64);

    /// Why a target cannot be asked, if it cannot, is the error.
    fn address(&self, gateway: &Gateway, model: &str) -> Result<Self::Ready, Failure>;

    /// `last` is whether no other target is left.
    fn send(
        &self,
        client: &Client,
        ready: &Self::Ready,
        last: bool,
    ) -> impl Future<Output = Result<Self::Reply, Error>> + Send;
}

struct Chat<'a> {
    codec: &'a dyn ServerProtocol,
    incoming: &'a Incoming,
}

impl Ask for Chat<'_> {
    type Ready = Request;
    type Reply = Answer;

    fn model(&self) -> &str {
        &self.incoming.request.model
    }

    fn expected(&self) -> Usage {
        expected(&self.incoming.request)
    }

    fn size(&self) -> (u64, u64) {
        let output = self.incoming.request.max_output_tokens.map_or(0, u64::from);
        (self.expected().input_tokens, output)
    }

    fn address(&self, gateway: &Gateway, model: &str) -> Result<Request, Failure> {
        addressed(gateway, self.codec, self.incoming, model)
    }

    async fn send(&self, client: &Client, request: &Request, last: bool) -> Result<Answer, Error> {
        if self.incoming.stream {
            open(client, request, !last).await
        } else {
            client.send(request).await.map(|reply| Answer::Whole(Box::new(reply)))
        }
    }
}

impl Ask for embed::Incoming {
    type Ready = EmbedRequest;
    type Reply = Embeddings;

    fn model(&self) -> &str {
        &self.request.model
    }

    fn expected(&self) -> Usage {
        let mut usage = Usage::default();
        usage.input_tokens = self.request.input.iter().map(|text| tokens(text.len())).sum();
        usage
    }

    /// Nothing: its targets are all the same model, and a limit is on each text, not on all.
    fn size(&self) -> (u64, u64) {
        (0, 0)
    }

    fn address(&self, gateway: &Gateway, model: &str) -> Result<EmbedRequest, Failure> {
        let passed = passed(gateway, model);
        refuse_fields(
            self.others
                .keys()
                .filter(|field| *field != "user" && !passed.contains(field)),
        )?;
        let mut request = self.request.clone();
        model.clone_into(&mut request.model);
        request.extra = self.others.clone();
        Ok(request)
    }

    async fn send(&self, client: &Client, request: &EmbedRequest, _last: bool) -> Result<Embeddings, Error> {
        client.embed(request).await
    }
}

/// Tries the targets of the model asked for until one answers, and says which did.
async fn attempt<A: Ask>(
    gateway: &Gateway,
    who: &Who,
    ask: &A,
    call: &mut Call,
) -> Result<(A::Reply, String, Option<Hold>), Failure> {
    let usage = ask.expected();
    let (input, output) = ask.size();
    // Those that may be too small come last. They are not left out, since the size is a guess.
    let (mut plan, small): (Vec<String>, Vec<String>) = gateway
        .routing
        .plan(ask.model())
        .into_iter()
        .partition(|model| gateway.routing.has_room(model, input, output));
    let roomy = plan.len();
    plan.extend(small);
    let (mut failed, mut refused) = (None, None);
    for (at, model) in plan.iter().enumerate() {
        let last = at + 1 == plan.len();
        if gateway.spend.budgeted(who) && !gateway.spend.priced(model) {
            refused.get_or_insert(Failure::new(
                StatusCode::BAD_REQUEST,
                format!("no price is set for {model}, which a budget needs"),
            ));
            continue;
        }
        let request = match ask.address(gateway, model) {
            Ok(request) => request,
            Err(failure) => {
                refused.get_or_insert(failure);
                continue;
            }
        };
        let hold = if gateway.spend.budgeted(who) {
            let hold = gateway.spend.hold(who, model, usage, SystemTime::now());
            Some(hold.map_err(|refused| match refused {
                Refused::Spent(period) => spent(period),
                Refused::Held => Failure {
                    retry_after: Some(1),
                    ..Failure::new(
                        StatusCode::TOO_MANY_REQUESTS,
                        "requests in progress may use up the budget",
                    )
                },
            })?)
        } else {
            None
        };
        if let Ok(format) = gateway.client.protocol_of(model) {
            call.sent_to(model, format);
        }
        let client = if last { &gateway.client } else { &gateway.once };
        let error = match ask.send(client, &request, last).await {
            Ok(answer) => return Ok((answer, model.clone(), hold)),
            Err(error) => error,
        };
        // Another target may be able to express what this one cannot.
        if matches!(error, Error::Unsupported(_)) {
            refused.get_or_insert(Failure::provider(&error));
            continue;
        }
        count_failure(&gateway.metrics, model, &error);
        // Another may have room. This one is well, so it is not passed over for other requests.
        if let Some(body) = too_long(&error) {
            if !last {
                eprintln!("the request is too long for {model}, trying the next target");
            }
            // That it did not fit here says less than why another failed.
            failed.get_or_insert_with(|| match &error {
                Error::Api { status: 200, .. } => Failure::new(StatusCode::BAD_REQUEST, body),
                _ => Failure::provider(&error),
            });
            continue;
        }
        let Some(asked) = passing(&error) else {
            // That it did not fit a small one says less than why those with room failed.
            let earlier = failed.filter(|_| at >= roomy);
            return Err(earlier.unwrap_or_else(|| Failure::provider(&error)));
        };
        gateway.routing.failed(model, asked);
        // A provider that timed out may still be working on the request.
        if matches!(&error, Error::Http(error) if error.is_timeout() && !error.is_connect()) {
            return Err(Failure::provider(&error));
        }
        if !last {
            eprintln!("{model} failed, trying the next target");
        }
        failed = Some(Failure::provider(&error));
    }
    Err(failed
        .or(refused)
        .unwrap_or_else(|| Failure::new(StatusCode::NOT_FOUND, "no target for this model")))
}

/// A guess at the tokens in a text, on the high side: one is seldom under three bytes.
fn tokens(bytes: usize) -> u64 {
    bytes.div_ceil(3) as u64
}

/// A guess at what a request will use.
fn expected(request: &Request) -> Usage {
    let (mut bytes, mut attachments) = (request.system.as_ref().map_or(0, String::len), 0);
    for tool in &request.tools {
        bytes += tool.name.len() + tool.description.len() + tool.parameters.to_string().len();
    }
    for part in request.messages.iter().flat_map(|message| &message.content) {
        match part {
            Part::Text(text) => bytes += text.len(),
            Part::ToolCall { name, arguments, .. } => bytes += name.len() + arguments.len(),
            Part::ToolResult { content, .. } => bytes += content.len(),
            _ => attachments += 1,
        }
    }
    let mut usage = Usage::default();
    usage.input_tokens = tokens(bytes) + attachments * ATTACHMENT;
    usage.output_tokens = request.max_output_tokens.map_or(UNSTATED_OUTPUT, u64::from);
    usage
}

/// Starts a stream. With `wait`, also reads its first event: once a piece has gone out to the
/// client there is no other target to move to.
async fn open(client: &Client, request: &Request, wait: bool) -> Result<Answer, Error> {
    let mut events = client.stream(request).await?;
    let first = if wait { events.next().await? } else { None };
    Ok(Answer::Stream(first, Box::new(events)))
}

/// Counts a call that a provider did not answer well.
fn count_failure(metrics: &Metrics, model: &str, error: &Error) {
    // The provider's name, which the config sets: the model's could be anything a client sends.
    let provider = model.split_once(':').map_or(model, |(provider, _)| provider);
    if matches!(
        error,
        Error::Api { .. } | Error::Auth(_) | Error::Http(_) | Error::Decode(_)
    ) {
        metrics.failure(provider, &kind(error));
    }
}

/// A provider's status, `login` when there was no token to send it, or `transport` when there was no
/// usable reply.
fn kind(error: &Error) -> String {
    match error {
        Error::Api { status, .. } => status.to_string(),
        Error::Auth(_) => "login".to_owned(),
        _ => "transport".to_owned(),
    }
}

/// What a provider said, if it was that the request is too long for the model. Each says it in its
/// own way, and some inside a reply that began with success.
fn too_long(error: &Error) -> Option<&str> {
    const SIGNS: [&str; 8] = [
        "context_length_exceeded",              // OpenAI, Groq
        "maximum context length",               // vLLM, DeepSeek, OpenRouter, Mistral
        "max_model_len",                        // vLLM, for the output asked for
        "exceeds the available context size",   // llama.cpp
        "longer than the context length",       // Ollama
        "prompt is too long",                   // Anthropic
        "exceed context limit",                 // Anthropic, with the output asked for
        "exceeds the maximum number of tokens", // Gemini, though not its Interactions API
    ];
    match error {
        Error::Api { status: 413, body, .. } => Some(body),
        Error::Api {
            status: 200 | 400 | 422,
            body,
            ..
        } => {
            let said = body.to_lowercase();
            SIGNS.iter().any(|sign| said.contains(sign)).then_some(body)
        }
        _ => None,
    }
}

/// Whether a failure is the target's and may pass, or is one another target would not share; the
/// wait its provider asked for, if it did. A request that is wrong in itself is neither.
fn passing(error: &Error) -> Option<Option<Duration>> {
    match error {
        // Status 200 is an error that arrived inside a stream or a reply.
        Error::Api {
            status: 200 | 401 | 403 | 408 | 429 | 500..,
            rate_limit,
            ..
        } => Some(rate_limit.retry_after),
        Error::Auth(_) | Error::Http(_) | Error::Decode(_) => Some(None),
        _ => None,
    }
}

/// The fields of its own that a model's provider may be sent, by the config.
fn passed<'a>(gateway: &'a Gateway, model: &str) -> &'a [String] {
    let provider = model.split_once(':').map_or(model, |(provider, _)| provider);
    gateway.passed.get(provider).map_or(&[], Vec::as_slice)
}

/// Fails if there are any.
fn refuse_fields<'a>(fields: impl Iterator<Item = &'a String>) -> Result<(), Failure> {
    let fields: Vec<&str> = fields.map(String::as_str).collect();
    if fields.is_empty() {
        return Ok(());
    }
    Err(Failure::new(
        StatusCode::BAD_REQUEST,
        format!("not allowed by the gateway's config: {}", fields.join(", ")),
    ))
}

/// The request as it goes to one target.
fn addressed(
    gateway: &Gateway,
    codec: &dyn ServerProtocol,
    incoming: &Incoming,
    model: &str,
) -> Result<Request, Failure> {
    let spoken = gateway
        .client
        .protocol_of(model)
        .map_err(|error| Failure::request(&error))?;
    let mut request = incoming.request.clone();
    model.clone_into(&mut request.model);
    if spoken == codec.format() {
        let passed = passed(gateway, model);
        let refused = incoming
            .untranslated
            .iter()
            .filter(|(field, value)| {
                // Asking for nothing to be kept is harmless too.
                let harmless = HARMLESS.contains(&field.as_str())
                    || (spoken == OpenAi.format() && HARMLESS_RESPONSES.contains(&field.as_str()))
                    || (spoken == Gemini.format() && HARMLESS_INTERACTIONS.contains(&field.as_str()))
                    || (*field == "store" && **value == false);
                !harmless && !passed.contains(field)
            })
            .map(|(field, _)| field);
        refuse_fields(refused)?;
        request.extra = incoming.untranslated.clone();
        request.extra.extend(incoming.verbatim.clone());
    } else if !incoming.untranslated.is_empty() {
        let fields: Vec<&str> = incoming.untranslated.keys().map(String::as_str).collect();
        return Err(Failure::new(
            StatusCode::BAD_REQUEST,
            format!("unsupported for this provider: {}", fields.join(", ")),
        ));
    }
    Ok(request)
}

/// Sends each event on as it arrives. Dropping the response drops the request to the provider.
fn reply_stream(format: Format, first: Option<Event>, events: Metered, encoder: Box<dyn StreamEncoder>) -> Response {
    let frames = stream::unfold(Some((first, events, encoder, 0)), move |state| async move {
        let (first, mut events, mut encoder, sent) = state?;
        let next = match first {
            Some(event) => Ok(Some(event)),
            None => events.next().await,
        };
        let pushed = match next {
            Ok(Some(event)) => {
                let done = matches!(event, Event::Done(_));
                encoder.push(&event).map(|data| (data, done))
            }
            Ok(None) => return None,
            Err(error) => Err(error),
        };
        let (frames, state) = match pushed {
            Ok((data, done)) => {
                let mut frames: Vec<Frame> = data.iter().map(|data| format.frame(data)).collect();
                match format {
                    Format::OpenAi if done => frames.push(Frame::default().data("[DONE]")),
                    Format::Interactions if done => frames.push(Frame::default().event("done").data("[DONE]")),
                    _ => {}
                }
                (frames, (!done).then_some((None, events, encoder, sent + data.len())))
            }
            // The status is already sent, so the error goes in the stream, which then ends.
            Err(error) => {
                let data = format.stream_error(&Failure::provider(&error), sent);
                (vec![format.frame(&data)], None)
            }
        };
        Some((stream::iter(frames.into_iter().map(Ok::<_, Infallible>)), state))
    });
    Sse::new(futures_util::StreamExt::flatten(frames))
        .keep_alive(KeepAlive::default())
        .into_response()
}
