use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use super::openai_embed::OpenAiEmbed;
use super::{
    EmbedProtocol, Protocol, StreamDecoder, array, data_url, file_name, index, openai_effort, openai_rate_limit, string,
};
use crate::{
    Cache, Error, Event, FinishReason, Message, Part, RateLimit, Replay, Request, Response, Role, Source, Usage,
};

const NAME: &str = "openai-chat";

/// The OpenAI Chat Completions API, which most other servers also speak.
///
/// Use [`OpenAiChat::default`] for OpenAI and [`OpenAiChat::compatible`] for anything else.
#[derive(Debug, Clone, Copy, Default)]
pub struct OpenAiChat {
    compatible: bool,
}

impl OpenAiChat {
    /// For other servers, such as Ollama, vLLM, Groq, DeepSeek or OpenRouter. Sends the output limit
    /// as `max_tokens`, the older name, which not all of them have replaced.
    pub fn compatible() -> Self {
        Self { compatible: true }
    }
}

impl Protocol for OpenAiChat {
    fn name(&self) -> &'static str {
        NAME
    }

    fn default_base_url(&self) -> &'static str {
        "https://api.openai.com/v1"
    }

    fn path(&self) -> &'static str {
        "/chat/completions"
    }

    fn rate_limit(&self, header: &dyn Fn(&str) -> Option<u64>) -> RateLimit {
        openai_rate_limit(header)
    }

    fn embeddings(&self) -> Option<&dyn EmbedProtocol> {
        Some(&OpenAiEmbed)
    }

    fn encode(&self, model: &str, request: &Request) -> Result<Value, Error> {
        // Caching is automatic, so only the other choices are a problem.
        if request.fallback.is_some() {
            return Err(Error::Unsupported("a fallback model for refusals".to_owned()));
        }
        match request.cache {
            None | Some(Cache::On) => {}
            Some(Cache::Off) => return Err(Error::Unsupported("turning prompt caching off".to_owned())),
            Some(Cache::Hour) => return Err(Error::Unsupported("a one hour prompt cache".to_owned())),
        }
        let mut messages = Vec::new();
        if let Some(system) = &request.system {
            messages.push(json!({ "role": "system", "content": system }));
        }
        for message in &request.messages {
            encode_message(message, &mut messages)?;
        }
        let mut body = json!({ "model": model, "messages": messages });
        if let Some(max) = request.max_output_tokens {
            let field = if self.compatible {
                "max_tokens"
            } else {
                "max_completion_tokens"
            };
            body[field] = json!(max);
        }
        if let Some(temperature) = request.temperature {
            body["temperature"] = json!(temperature);
        }
        if let Some(schema) = &request.schema {
            body["response_format"] = json!({
                "type": "json_schema",
                "json_schema": { "name": "response", "schema": schema, "strict": true },
            });
        }
        if let Some(effort) = request.effort {
            body["reasoning_effort"] = json!(openai_effort(effort));
        }
        if !request.tools.is_empty() {
            body["tools"] = request
                .tools
                .iter()
                .map(|tool| {
                    json!({
                        "type": "function",
                        "function": {
                            "name": tool.name,
                            "description": tool.description,
                            "parameters": tool.parameters,
                        },
                    })
                })
                .collect();
        }
        for (key, value) in &request.extra {
            body[key.as_str()] = value.clone();
        }
        Ok(body)
    }

    fn encode_stream(&self, model: &str, request: &Request) -> Result<Value, Error> {
        let mut body = self.encode(model, request)?;
        body["stream"] = Value::Bool(true);
        // Without this a streamed reply reports no usage.
        if !request.extra.contains_key("stream_options") {
            body["stream_options"] = json!({ "include_usage": true });
        }
        Ok(body)
    }

    fn decode(&self, body: Value) -> Result<Response, Error> {
        check_error(&body)?;
        let choice = array(&body, "choices")?
            .first()
            .ok_or_else(|| Error::Decode("reply has no choices".to_owned()))?;
        let message = &choice["message"];
        if !message.is_object() {
            return Err(Error::Decode("missing object field \"message\"".to_owned()));
        }

        let mut content = Vec::new();
        if let Some(text) = message["content"].as_str().filter(|text| !text.is_empty()) {
            content.push(Part::Text(text.to_owned()));
        }
        let refusal = message["refusal"].as_str().filter(|text| !text.is_empty());
        if let Some(text) = refusal {
            content.push(Part::Text(text.to_owned()));
        }
        let mut has_call = false;
        for call in message["tool_calls"].as_array().into_iter().flatten() {
            has_call = true;
            content.push(Part::ToolCall {
                id: string(call, "id")?,
                name: string(&call["function"], "name")?,
                arguments: string(&call["function"], "arguments")?,
            });
        }

        let finish = match choice["finish_reason"].as_str() {
            _ if refusal.is_some() => FinishReason::Refusal,
            // Some servers report "stop" for a tool call.
            Some("stop") if has_call => FinishReason::ToolCalls,
            Some("stop") => FinishReason::Stop,
            Some("tool_calls") => FinishReason::ToolCalls,
            Some("length") => FinishReason::Length,
            Some("content_filter") => FinishReason::Refusal,
            other => FinishReason::Other(other.unwrap_or("unknown").to_owned()),
        };

        let usage = &body["usage"];
        let details = &usage["prompt_tokens_details"];
        Ok(Response {
            id: string(&body, "id")?,
            model: string(&body, "model")?,
            message: Message {
                role: Role::Assistant,
                content,
                replay: Some(Replay {
                    protocol: NAME.into(),
                    items: vec![message.clone()],
                }),
            },
            finish,
            usage: Usage {
                input_tokens: usage["prompt_tokens"].as_u64().unwrap_or(0),
                output_tokens: usage["completion_tokens"].as_u64().unwrap_or(0),
                cached_input_tokens: details["cached_tokens"].as_u64().unwrap_or(0),
                cache_write_tokens: details["cache_write_tokens"].as_u64().unwrap_or(0),
                ..Usage::default()
            },
            rate_limit: RateLimit::default(),
            raw: body,
        })
    }

    fn stream_decoder(&self) -> Box<dyn StreamDecoder> {
        Box::new(Decoder::default())
    }
}

/// Collects the chunks into the body a whole reply would have had.
#[derive(Default)]
struct Decoder {
    id: Value,
    model: Value,
    /// Every field of the message but the role and tool calls.
    message: Map<String, Value>,
    tool_calls: BTreeMap<usize, ToolCall>,
    finish_reason: Value,
    usage: Value,
}

struct ToolCall {
    id: String,
    name: String,
    arguments: String,
}

impl StreamDecoder for Decoder {
    fn push(&mut self, mut data: Value) -> Result<Vec<Event>, Error> {
        check_error(&data)?;
        if data["id"].is_string() {
            self.id = data["id"].take();
        }
        if data["model"].is_string() {
            self.model = data["model"].take();
        }
        // Usage comes in a last chunk that has no choices.
        if data["usage"].is_object() {
            self.usage = data["usage"].take();
        }
        let choice = &data["choices"][0];
        if choice["finish_reason"].is_string() {
            self.finish_reason = choice["finish_reason"].clone();
        }

        let mut events = Vec::new();
        for (key, value) in choice["delta"].as_object().into_iter().flatten() {
            match (key.as_str(), value) {
                ("role" | "tool_calls", _) | (_, Value::Null) => {}
                (_, Value::String(piece)) => {
                    if matches!(key.as_str(), "content" | "refusal") && !piece.is_empty() {
                        events.push(Event::Text(piece.clone()));
                    }
                    match self.message.get_mut(key) {
                        Some(Value::String(whole)) => whole.push_str(piece),
                        _ => {
                            self.message.insert(key.clone(), value.clone());
                        }
                    }
                }
                _ => {
                    self.message.insert(key.clone(), value.clone());
                }
            }
        }
        for delta in choice["delta"]["tool_calls"].as_array().into_iter().flatten() {
            let index = index(delta, "index")?;
            let function = &delta["function"];
            let call = match self.tool_calls.entry(index) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    let call = ToolCall {
                        id: string(delta, "id")?,
                        name: string(function, "name")?,
                        arguments: String::new(),
                    };
                    events.push(Event::ToolCallStart {
                        index,
                        id: call.id.clone(),
                        name: call.name.clone(),
                    });
                    entry.insert(call)
                }
            };
            if let Some(piece) = function["arguments"].as_str().filter(|piece| !piece.is_empty()) {
                call.arguments.push_str(piece);
                events.push(Event::ToolCallArguments {
                    index,
                    delta: piece.to_owned(),
                });
            }
        }
        Ok(events)
    }

    fn end(&mut self) -> Result<Vec<Event>, Error> {
        if self.finish_reason.is_null() {
            return Ok(Vec::new());
        }
        let mut message = std::mem::take(&mut self.message);
        message.insert("role".to_owned(), json!("assistant"));
        message.entry("content").or_insert(Value::Null);
        if !self.tool_calls.is_empty() {
            let calls = std::mem::take(&mut self.tool_calls)
                .into_values()
                .map(|call| {
                    json!({
                        "id": call.id,
                        "type": "function",
                        "function": { "name": call.name, "arguments": call.arguments },
                    })
                })
                .collect();
            message.insert("tool_calls".to_owned(), calls);
        }
        // The reply's shape does not depend on the server, so either variant decodes it.
        let response = OpenAiChat::default().decode(json!({
            "id": self.id.take(),
            "model": self.model.take(),
            "choices": [{ "index": 0, "message": message, "finish_reason": self.finish_reason.take() }],
            "usage": self.usage.take(),
        }))?;
        Ok(vec![Event::Done(Box::new(response))])
    }
}

/// Some servers report a failure in the body of a successful reply.
pub(super) fn check_error(body: &Value) -> Result<(), Error> {
    if body["error"].is_null() {
        return Ok(());
    }
    Err(Error::Api {
        status: 200,
        rate_limit: RateLimit::default(),
        body: body["error"].to_string(),
    })
}

fn encode_message(message: &Message, messages: &mut Vec<Value>) -> Result<(), Error> {
    if let Some(replay) = message.replay.as_ref().filter(|replay| replay.protocol == NAME) {
        messages.extend(replay.items.iter().cloned());
        return Ok(());
    }
    match message.role {
        Role::User => {
            // What the user shows and says together is one message.
            let mut content = Vec::new();
            for part in &message.content {
                match part {
                    Part::Text(text) => content.push(json!({ "type": "text", "text": text })),
                    Part::Image(source) => {
                        let url = match source {
                            Source::Bytes { media_type, data } => data_url(media_type, data),
                            Source::Url { url, .. } => url.clone(),
                        };
                        content.push(json!({ "type": "image_url", "image_url": { "url": url } }));
                    }
                    Part::File {
                        source: Source::Bytes { media_type, data },
                        name,
                    } => content.push(json!({
                        "type": "file",
                        "file": {
                            "filename": file_name(name.as_deref(), media_type),
                            "file_data": data_url(media_type, data),
                        },
                    })),
                    Part::File { .. } => {
                        return Err(Error::Unsupported("a file URL in Chat Completions".to_owned()));
                    }
                    Part::ToolResult {
                        call_id,
                        content: result,
                        ..
                    } => {
                        push_user(&mut content, messages);
                        messages.push(json!({ "role": "tool", "tool_call_id": call_id, "content": result }));
                    }
                    Part::ToolCall { .. } => return Err(unsupported(message.role)),
                }
            }
            push_user(&mut content, messages);
        }
        // One turn is one message here, so the text and the calls are gathered.
        Role::Assistant => {
            let mut text: Option<String> = None;
            let mut calls = Vec::new();
            for part in &message.content {
                match part {
                    Part::Text(piece) => text.get_or_insert_default().push_str(piece),
                    Part::ToolCall { id, name, arguments } => calls.push(json!({
                        "id": id,
                        "type": "function",
                        "function": { "name": name, "arguments": arguments },
                    })),
                    Part::Image(_) | Part::File { .. } | Part::ToolResult { .. } => {
                        return Err(unsupported(message.role));
                    }
                }
            }
            if text.is_none() && calls.is_empty() {
                return Ok(());
            }
            let mut turn = json!({ "role": "assistant", "content": text });
            if !calls.is_empty() {
                turn["tool_calls"] = calls.into();
            }
            messages.push(turn);
        }
    }
    Ok(())
}

/// Sends the gathered content, as plain text when that is all it is, which every server takes.
fn push_user(content: &mut Vec<Value>, messages: &mut Vec<Value>) {
    let content = match content.as_mut_slice() {
        [] => return,
        [only] if only["type"] == "text" => {
            let text = only["text"].take();
            content.clear();
            text
        }
        _ => Value::Array(std::mem::take(content)),
    };
    messages.push(json!({ "role": "user", "content": content }));
}

fn unsupported(role: Role) -> Error {
    Error::Unsupported(format!("that content in a {role:?} message"))
}
