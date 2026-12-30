use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::{Protocol, StreamDecoder, array, base64, index, string};
use crate::{
    Cache, Effort, Error, Event, Fallback, FinishReason, Message, Part, RateLimit, Replay, Request, Response, Role,
    Source, Usage,
};

const NAME: &str = "anthropic-messages";

/// The API requires `max_tokens`; this is sent when the request sets no limit.
const DEFAULT_MAX_TOKENS: u32 = 16_000;

/// The Anthropic Messages API, version `2026-10-21`.
#[derive(Debug, Clone, Copy, Default)]
pub struct Anthropic;

impl Protocol for Anthropic {
    fn name(&self) -> &'static str {
        NAME
    }

    fn default_base_url(&self) -> &'static str {
        "https://api.anthropic.com/v1"
    }

    fn path(&self) -> &'static str {
        "/messages"
    }

    fn headers(&self) -> &'static [(&'static str, &'static str)] {
        &[("anthropic-version", "2026-10-21")]
    }

    /// Fallbacks are in beta, and so is sending back a turn that one answered.
    fn body_headers(&self, body: &Value) -> &'static [(&'static str, &'static str)] {
        let replayed = body["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|message| message["content"].as_array().into_iter().flatten())
            .any(|block| block["type"] == "fallback");
        if replayed || !body["fallbacks"].is_null() {
            &[("anthropic-beta", "server-side-fallback-2026-07-01")]
        } else {
            &[]
        }
    }

    fn stream_decoder(&self) -> Box<dyn StreamDecoder> {
        Box::new(Decoder::default())
    }

    fn rate_limit(&self, header: &dyn Fn(&str) -> Option<u64>) -> RateLimit {
        RateLimit {
            requests_limit: header("anthropic-ratelimit-requests-limit"),
            requests_remaining: header("anthropic-ratelimit-requests-remaining"),
            tokens_limit: header("anthropic-ratelimit-tokens-limit"),
            tokens_remaining: header("anthropic-ratelimit-tokens-remaining"),
            retry_after: None,
        }
    }

    fn encode(&self, model: &str, request: &Request) -> Result<Value, Error> {
        if request.temperature.is_some() {
            return Err(Error::Unsupported(
                "temperature (removed from the Messages API)".to_owned(),
            ));
        }
        let messages = request
            .messages
            .iter()
            .map(encode_message)
            .collect::<Result<Vec<_>, _>>()?;
        let mut body = json!({
            "model": model,
            "max_tokens": request.max_output_tokens.unwrap_or(DEFAULT_MAX_TOKENS),
            "messages": messages,
        });
        let breakpoint = match request.cache {
            None | Some(Cache::Off) => None,
            Some(Cache::On) => Some(json!({ "type": "ephemeral" })),
            Some(Cache::Hour) => Some(json!({ "type": "ephemeral", "ttl": "1h" })),
        };
        if let Some(system) = &request.system {
            body["system"] = match &breakpoint {
                // The top-level breakpoint is at the end of the messages. One here too lets
                // requests with other messages reuse the system prompt and tools.
                Some(breakpoint) => json!([{ "type": "text", "text": system, "cache_control": breakpoint }]),
                None => json!(system),
            };
        }
        if let Some(breakpoint) = breakpoint {
            body["cache_control"] = breakpoint;
        }
        if let Some(schema) = &request.schema {
            body["output_config"]["format"] = json!({ "type": "json_schema", "schema": schema });
        }
        match request.effort {
            None => {}
            // Turning thinking off is a setting of its own here.
            Some(Effort::Off) => body["thinking"] = json!({ "type": "disabled" }),
            Some(Effort::Minimal) => return Err(Error::Unsupported("minimal effort".to_owned())),
            Some(effort) => {
                let level = match effort {
                    Effort::Low => "low",
                    Effort::Medium => "medium",
                    Effort::High => "high",
                    Effort::XHigh => "xhigh",
                    _ => "max",
                };
                body["output_config"]["effort"] = json!(level);
            }
        }
        match &request.fallback {
            None => {}
            Some(Fallback::Default) => body["fallbacks"] = json!("default"),
            Some(Fallback::Models(models)) => {
                body["fallbacks"] = models.iter().map(|model| json!({ "model": model })).collect();
            }
        }
        if !request.tools.is_empty() {
            body["tools"] = request
                .tools
                .iter()
                .map(|tool| {
                    json!({
                        "name": tool.name,
                        "description": tool.description,
                        "input_schema": tool.parameters,
                    })
                })
                .collect();
        }
        for (key, value) in &request.extra {
            body[key.as_str()] = value.clone();
        }
        Ok(body)
    }

    fn decode(&self, body: Value) -> Result<Response, Error> {
        let blocks = answered(array(&body, "content")?);
        let mut content = Vec::new();
        for block in &blocks {
            match block["type"].as_str() {
                Some("text") => content.push(Part::Text(string(block, "text")?)),
                Some("tool_use") => content.push(Part::ToolCall {
                    id: string(block, "id")?,
                    name: string(block, "name")?,
                    arguments: block["input"].to_string(),
                }),
                // Thinking, fallback and server tool blocks stay in `replay` and `raw`.
                _ => {}
            }
        }

        let finish = match string(&body, "stop_reason")?.as_str() {
            "end_turn" | "stop_sequence" => FinishReason::Stop,
            "tool_use" => FinishReason::ToolCalls,
            "max_tokens" | "model_context_window_exceeded" => FinishReason::Length,
            "refusal" => FinishReason::Refusal,
            other => FinishReason::Other(other.to_owned()),
        };

        let usage = &body["usage"];
        let tokens = |key: &str| usage[key].as_u64().unwrap_or(0);
        let cached = tokens("cache_read_input_tokens");
        let written = tokens("cache_creation_input_tokens");
        Ok(Response {
            id: string(&body, "id")?,
            model: string(&body, "model")?,
            message: Message {
                role: Role::Assistant,
                content,
                replay: Some(Replay {
                    protocol: NAME.into(),
                    items: blocks,
                }),
            },
            finish,
            usage: Usage {
                input_tokens: tokens("input_tokens") + written + cached,
                output_tokens: tokens("output_tokens"),
                cached_input_tokens: cached,
                cache_write_tokens: written,
                cache_write_hour_tokens: usage["cache_creation"]["ephemeral_1h_input_tokens"]
                    .as_u64()
                    .unwrap_or(0),
            },
            rate_limit: RateLimit::default(),
            raw: body,
        })
    }
}

/// Leaves out what a model that declined was in the middle of, ahead of the block where another
/// took over: its thinking and calls must not be acted on or sent back. Its text stays, as do
/// server tool calls that got their result.
fn answered(blocks: &[Value]) -> Vec<Value> {
    let Some(taken_over) = blocks.iter().rposition(|block| block["type"] == "fallback") else {
        return blocks.to_vec();
    };
    let before = &blocks[..taken_over];
    let finished = |id: &Value| {
        !id.is_null()
            && before
                .iter()
                .any(|block| block["type"] == "server_tool_use" && block["id"] == *id)
            && before.iter().any(|block| block["tool_use_id"] == *id)
    };
    before
        .iter()
        .filter(|block| match block["type"].as_str() {
            Some("text" | "fallback") => true,
            Some("server_tool_use") => finished(&block["id"]),
            _ => finished(&block["tool_use_id"]),
        })
        .chain(&blocks[taken_over..])
        .cloned()
        .collect()
}

/// Rebuilds the message from its events, then decodes it like a non-streamed one.
#[derive(Default)]
struct Decoder {
    message: Value,
    blocks: Vec<Value>,
    /// Tool input JSON received so far, by block index.
    inputs: BTreeMap<usize, String>,
    /// Inputs that never became valid JSON, by block index.
    cut_off: BTreeMap<usize, String>,
}

impl StreamDecoder for Decoder {
    fn push(&mut self, mut data: Value) -> Result<Vec<Event>, Error> {
        let mut events = Vec::new();
        match string(&data, "type")?.as_str() {
            "message_start" => self.message = data["message"].take(),
            "content_block_start" => {
                let at = index(&data, "index")?;
                if at != self.blocks.len() {
                    return Err(Error::Decode(format!("content block {at} out of order")));
                }
                let block = data["content_block"].take();
                match block["type"].as_str() {
                    Some("tool_use") => events.push(Event::ToolCallStart {
                        index: at,
                        id: string(&block, "id")?,
                        name: string(&block, "name")?,
                    }),
                    Some("text") => {
                        if let Some(text) = block["text"].as_str().filter(|text| !text.is_empty()) {
                            events.push(Event::Text(text.to_owned()));
                        }
                    }
                    // Another model takes over from here.
                    Some("fallback") => self.message["model"] = block["to"]["model"].clone(),
                    _ => {}
                }
                self.blocks.push(block);
            }
            "content_block_delta" => {
                let at = index(&data, "index")?;
                let block = self.block(at)?;
                let delta = &data["delta"];
                match delta["type"].as_str() {
                    Some("text_delta") => {
                        let text = string(delta, "text")?;
                        append(&mut block["text"], &text);
                        events.push(Event::Text(text));
                    }
                    Some("thinking_delta") => append(&mut block["thinking"], &string(delta, "thinking")?),
                    Some("signature_delta") => append(&mut block["signature"], &string(delta, "signature")?),
                    Some("citations_delta") => match block["citations"].as_array_mut() {
                        Some(citations) => citations.push(delta["citation"].clone()),
                        None => block["citations"] = json!([delta["citation"]]),
                    },
                    Some("input_json_delta") => {
                        let part = string(delta, "partial_json")?;
                        let is_tool_call = block["type"] == "tool_use";
                        self.inputs.entry(at).or_default().push_str(&part);
                        if is_tool_call && !part.is_empty() {
                            events.push(Event::ToolCallArguments { index: at, delta: part });
                        }
                    }
                    // Skipping it would leave a hole in the replayed message.
                    other => return Err(Error::Decode(format!("unknown delta type {other:?}"))),
                }
            }
            "content_block_stop" => {
                let at = index(&data, "index")?;
                let json = self.inputs.remove(&at).unwrap_or_default();
                let block = self.block(at)?;
                if !json.is_empty() {
                    match serde_json::from_str(&json) {
                        Ok(input) => block["input"] = input,
                        Err(_) => {
                            self.cut_off.insert(at, json);
                        }
                    }
                }
            }
            "message_delta" => {
                merge(&mut self.message["usage"], data["usage"].take());
                merge(&mut self.message, data["delta"].take());
            }
            "message_stop" => events.push(Event::Done(Box::new(self.finish()?))),
            "error" => {
                return Err(Error::Api {
                    status: 200,
                    rate_limit: RateLimit::default(),
                    body: data["error"].to_string(),
                });
            }
            // `ping`, and event types added later.
            _ => {}
        }
        Ok(events)
    }
}

impl Decoder {
    fn block(&mut self, at: usize) -> Result<&mut Value, Error> {
        self.blocks
            .get_mut(at)
            .ok_or_else(|| Error::Decode(format!("no content block {at}")))
    }

    fn finish(&mut self) -> Result<Response, Error> {
        // A block that never stopped has unfinished input too.
        self.cut_off.append(&mut self.inputs);
        let mut message = self.message.take();
        if !message.is_object() {
            return Err(Error::Decode("stream had no message_start".to_owned()));
        }
        message["content"] = Value::Array(std::mem::take(&mut self.blocks));

        // Unfinished tool input: hand over the text as it is, and do not replay a made-up input.
        let calls: Vec<(String, String)> = self
            .cut_off
            .iter()
            .filter_map(|(&at, json)| {
                let id = message["content"][at]["id"].as_str()?;
                Some((id.to_owned(), json.clone()))
            })
            .collect();
        let mut response = Anthropic.decode(message)?;
        for (cut_id, json) in &calls {
            for part in &mut response.message.content {
                if let Part::ToolCall { id, arguments, .. } = part
                    && id == cut_id
                {
                    json.clone_into(arguments);
                    response.message.replay = None;
                }
            }
        }
        Ok(response)
    }
}

fn append(field: &mut Value, more: &str) {
    match field {
        Value::String(text) => text.push_str(more),
        _ => *field = Value::String(more.to_owned()),
    }
}

/// Copies the fields of `update` over `target`.
fn merge(target: &mut Value, update: Value) {
    if let Value::Object(update) = update {
        if !target.is_object() {
            *target = json!({});
        }
        for (key, value) in update {
            target[key.as_str()] = value;
        }
    }
}

fn encode_message(message: &Message) -> Result<Value, Error> {
    let role = match message.role {
        Role::User => "user",
        Role::Assistant => "assistant",
    };
    if let Some(replay) = message.replay.as_ref().filter(|replay| replay.protocol == NAME) {
        return Ok(json!({ "role": role, "content": replay.items }));
    }
    let content = message
        .content
        .iter()
        .map(|part| {
            Ok(match (message.role, part) {
                (_, Part::Text(text)) => json!({ "type": "text", "text": text }),
                (Role::Assistant, Part::ToolCall { id, name, arguments }) => {
                    let input: Value = serde_json::from_str(arguments)
                        .map_err(|error| Error::Unsupported(format!("tool arguments that are not JSON: {error}")))?;
                    json!({ "type": "tool_use", "id": id, "name": name, "input": input })
                }
                (Role::User, Part::Image(source)) => json!({ "type": "image", "source": encode_source(source) }),
                (Role::User, Part::File { source, name }) => {
                    let mut block = json!({ "type": "document", "source": encode_document(source)? });
                    if let Some(name) = name {
                        block["title"] = json!(name);
                    }
                    block
                }
                (
                    Role::User,
                    Part::ToolResult {
                        call_id,
                        content,
                        is_error,
                    },
                ) => json!({
                    "type": "tool_result",
                    "tool_use_id": call_id,
                    "content": content,
                    "is_error": is_error,
                }),
                (role, _) => return Err(Error::Unsupported(format!("that content in a {role:?} message"))),
            })
        })
        .collect::<Result<Vec<_>, Error>>()?;
    Ok(json!({ "role": role, "content": content }))
}

fn encode_source(source: &Source) -> Value {
    match source {
        Source::Bytes { media_type, data } => {
            json!({ "type": "base64", "media_type": media_type, "data": base64(data) })
        }
        Source::Url { url, .. } => json!({ "type": "url", "url": url }),
    }
}

/// Documents are PDFs, or text, which is sent as it is.
fn encode_document(source: &Source) -> Result<Value, Error> {
    let media_type = match source {
        Source::Bytes { media_type, .. } => Some(media_type.as_str()),
        Source::Url { media_type, .. } => media_type.as_deref(),
    };
    match (source, media_type) {
        (_, None | Some("application/pdf")) => Ok(encode_source(source)),
        (Source::Bytes { data, .. }, Some(text)) if text.starts_with("text/") => {
            let data = std::str::from_utf8(data)
                .map_err(|_| Error::Unsupported("a text file that is not UTF-8".to_owned()))?;
            Ok(json!({ "type": "text", "media_type": "text/plain", "data": data }))
        }
        (_, Some(other)) => Err(Error::Unsupported(format!("a {other} document"))),
    }
}
