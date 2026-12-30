//! An HTTP server that accepts OpenAI Chat Completions, Anthropic Messages and Gemini
//! `generateContent` requests and sends each to the provider named in its `provider:model` string.

pub mod config;

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{DefaultBodyLimit, Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::sse::{Event as Frame, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use futures_util::stream;
use lang_api::protocol::{Anthropic, GenerateContent, OpenAiChat, ServerProtocol, StreamEncoder};
use lang_api::{Client, Error, Event, EventStream};
use serde_json::{Value, json};

/// Room for the images and files a request can carry.
const BODY_LIMIT: usize = 32 * 1024 * 1024;

/// The format a client speaks.
#[derive(Clone, Copy)]
enum Format {
    OpenAi,
    Anthropic,
    Gemini,
}

impl Format {
    fn codec(self) -> Box<dyn ServerProtocol> {
        match self {
            Self::OpenAi => Box::new(OpenAiChat::default()),
            Self::Anthropic => Box::new(Anthropic),
            Self::Gemini => Box::new(GenerateContent),
        }
    }

    fn error_body(self, status: StatusCode, message: &str) -> Value {
        if let Self::Gemini = self {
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
            return json!({ "error": { "code": status.as_u16(), "message": message, "status": kind } });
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
            Self::OpenAi => json!({ "error": error }),
            _ => json!({ "type": "error", "error": error }),
        }
    }

    fn frame(self, data: &Value) -> Frame {
        let frame = match (self, data["type"].as_str()) {
            (Self::Anthropic, Some(name)) => Frame::default().event(name),
            _ => Frame::default(),
        };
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
                eprintln!("the provider refused the gateway's key: {body}");
                Self::new(StatusCode::BAD_GATEWAY, "the provider refused the gateway's key")
            }
            Error::Api {
                status,
                body,
                rate_limit,
            } => Self {
                status: StatusCode::from_u16(*status).unwrap_or(StatusCode::BAD_GATEWAY),
                message: body.clone(),
                retry_after: rate_limit.retry_after.map(|wait| wait.as_secs()),
            },
            Error::Http(_) | Error::Decode(_) => {
                eprintln!("{error}");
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
    /// Aliases for `provider:model` strings.
    models: HashMap<String, String>,
    key: Option<String>,
}

impl Gateway {
    /// Whether the request carries the gateway's key, as either format sends one.
    fn allows(&self, headers: &HeaderMap) -> bool {
        let Some(key) = &self.key else {
            return true;
        };
        let value = |name| headers.get(name).and_then(|value| value.to_str().ok());
        let bearer = value(header::AUTHORIZATION).and_then(|value| value.strip_prefix("Bearer "));
        let own = |name| headers.get(name).and_then(|value| value.to_str().ok());
        let given = bearer.or_else(|| own("x-api-key")).or_else(|| own("x-goog-api-key"));
        // Every byte is compared, so the time taken does not tell how much of a guess was right.
        given.is_some_and(|given| {
            given.len() == key.len() && given.bytes().zip(key.bytes()).fold(0, |diff, (a, b)| diff | (a ^ b)) == 0
        })
    }
}

/// `POST /v1/chat/completions`, `POST /v1/messages` and, under `/v1` and `/v1beta`,
/// `POST models/{model}:generateContent` and `:streamGenerateContent?alt=sse`, served by the
/// providers of `client`. A model named in `models` stands for its `provider:model` there.
///
/// With a `key`, a request must carry it as a bearer token, in `x-api-key` or in `x-goog-api-key`. Without one, anyone
/// who can reach the server can spend on the providers.
pub fn router(client: Client, models: HashMap<String, String>, key: Option<String>) -> Router {
    Router::new()
        .route(
            "/v1/chat/completions",
            post(|state, headers, body| handle(Format::OpenAi, None, state, headers, body)),
        )
        .route(
            "/v1/messages",
            post(|state, headers, body| handle(Format::Anthropic, None, state, headers, body)),
        )
        // A wildcard, since model names may hold slashes.
        .route("/v1/models/{*target}", post(gemini))
        .route("/v1beta/models/{*target}", post(gemini))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .with_state(Arc::new(Gateway { client, models, key }))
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
    body: Result<Bytes, BytesRejection>,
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
            handle(Format::Gemini, Some(target), state, headers, body).await
        }
        Err(failure) => failure.respond(Format::Gemini),
    }
}

async fn handle(
    format: Format,
    target: Option<Target>,
    State(gateway): State<Arc<Gateway>>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    serve(format, target, &gateway, &headers, body)
        .await
        .unwrap_or_else(|failure| failure.respond(format))
}

async fn serve(
    format: Format,
    target: Option<Target>,
    gateway: &Gateway,
    headers: &HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Failure> {
    if !gateway.allows(headers) {
        return Err(Failure::new(StatusCode::UNAUTHORIZED, "missing or wrong API key"));
    }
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
    let body = body.map_err(|rejection| Failure::new(rejection.status(), rejection.body_text()))?;
    let mut body: Value = serde_json::from_slice(&body)
        .map_err(|error| Failure::new(StatusCode::BAD_REQUEST, format!("the body is not JSON: {error}")))?;

    if let (Some(target), Value::Object(fields)) = (&target, &mut body) {
        fields.insert("model".to_owned(), json!(target.model));
    }

    let codec = format.codec();
    let mut incoming = codec.decode_request(body).map_err(|error| Failure::request(&error))?;
    if let Some(target) = target {
        incoming.stream = target.stream;
    }
    let model = gateway.models.get(&incoming.request.model);
    let model = model.unwrap_or(&incoming.request.model).clone();
    let spoken = gateway
        .client
        .protocol_of(&model)
        .map_err(|error| Failure::request(&error))?;
    if spoken == codec.format() {
        incoming.request.extra = std::mem::take(&mut incoming.untranslated);
        incoming.request.extra.append(&mut incoming.verbatim);
    } else if !incoming.untranslated.is_empty() {
        let fields: Vec<&str> = incoming.untranslated.keys().map(String::as_str).collect();
        return Err(Failure::new(
            StatusCode::BAD_REQUEST,
            format!("unsupported for this provider: {}", fields.join(", ")),
        ));
    }

    // Built first: until the provider names its model, a stream repeats the one asked for.
    let encoder = incoming.stream.then(|| codec.stream_encoder(&incoming));
    incoming.request.model = model;
    if let Some(encoder) = encoder {
        let events = gateway
            .client
            .stream(&incoming.request)
            .await
            .map_err(|error| Failure::provider(&error))?;
        return Ok(reply_stream(format, events, encoder));
    }
    let reply = gateway
        .client
        .send(&incoming.request)
        .await
        .map_err(|error| Failure::provider(&error))?;
    let body = codec
        .encode_response(&reply)
        .map_err(|error| Failure::provider(&error))?;
    Ok(([(header::CONTENT_TYPE, "application/json")], body.to_string()).into_response())
}

/// Sends each event on as it arrives. Dropping the response drops the request to the provider.
fn reply_stream(format: Format, events: EventStream, encoder: Box<dyn StreamEncoder>) -> Response {
    let frames = stream::unfold(Some((events, encoder)), move |state| async move {
        let (mut events, mut encoder) = state?;
        let pushed = match events.next().await {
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
                if done && matches!(format, Format::OpenAi) {
                    frames.push(Frame::default().data("[DONE]"));
                }
                (frames, (!done).then_some((events, encoder)))
            }
            // The status is already sent, so the error goes in the stream, which then ends.
            Err(error) => {
                let failure = Failure::provider(&error);
                let data = format.error_body(failure.status, &failure.message);
                (vec![format.frame(&data)], None)
            }
        };
        Some((stream::iter(frames.into_iter().map(Ok::<_, Infallible>)), state))
    });
    Sse::new(futures_util::StreamExt::flatten(frames))
        .keep_alive(KeepAlive::default())
        .into_response()
}
