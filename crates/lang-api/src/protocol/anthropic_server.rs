//! The Messages codec in reverse: what a server that speaks it needs.

use base64::Engine as _;
use serde_json::{Map, Value, json};

use super::reverse::{as_str, invalid, now, only, unsupported};
use super::{Anthropic, Incoming, Protocol, ServerProtocol, StreamEncoder, array, string};
use crate::{
    Cache, Effort, Error, Event, Fallback, FinishReason, Message, Part, Replay, Request, Response, Role, Source, Tool,
};

impl ServerProtocol for Anthropic {
    fn format(&self) -> &'static str {
        self.name()
    }

    /// Blocks only Anthropic understands, such as thinking, are kept in [`Message::replay`]. A
    /// field with a cache breakpoint on one of its blocks is kept in [`Incoming::verbatim`].
    fn decode_request(&self, body: Value) -> Result<Incoming, Error> {
        let Value::Object(mut fields) = body else {
            return Err(Error::Decode("request is not an object".to_owned()));
        };
        fields.retain(|_, value| !value.is_null());

        let mut request = Request::default();
        let mut stream = false;
        let mut untranslated = Map::new();
        let mut verbatim = Map::new();
        let (mut system, mut messages) = (None, None);
        for (key, value) in fields {
            match key.as_str() {
                "model" => request.model = as_str(&value, &key)?.to_owned(),
                "system" => system = Some(value),
                "messages" => messages = Some(value),
                "max_tokens" => {
                    let max = value.as_u64().and_then(|max| u32::try_from(max).ok());
                    request.max_output_tokens = Some(max.ok_or_else(|| invalid(&key))?);
                }
                "temperature" => {
                    #[allow(clippy::cast_possible_truncation)]
                    let temperature = value.as_f64().ok_or_else(|| invalid(&key))? as f32;
                    request.temperature = Some(temperature);
                }
                "stream" => stream = value.as_bool().ok_or_else(|| invalid(&key))?,
                "tools" => {
                    if breakpoints(&value)? {
                        verbatim.insert(key.clone(), value.clone());
                    }
                    let tools = value.as_array().ok_or_else(|| invalid(&key))?;
                    request.tools = tools.iter().map(decode_tool).collect::<Result<_, _>>()?;
                }
                "cache_control" => request.cache = Some(decode_cache(&value)?),
                "output_config" => {
                    only(&value, &["effort", "format"], &key)?;
                    if !value["effort"].is_null() {
                        set_effort(&mut request, decode_effort(&value["effort"])?)?;
                    }
                    let format = &value["format"];
                    if !format.is_null() {
                        only(format, &["type", "schema"], "output_config.format")?;
                        if format["type"] != "json_schema" || !format["schema"].is_object() {
                            return Err(invalid("output_config.format"));
                        }
                        request.schema = Some(format["schema"].clone());
                    }
                }
                // Other kinds of thinking have no place in a request.
                "thinking" if value == json!({ "type": "disabled" }) => set_effort(&mut request, Effort::Off)?,
                "fallbacks" => request.fallback = Some(decode_fallback(&value)?),
                // The default says nothing.
                "tool_choice" if value == json!({ "type": "auto" }) => {}
                _ => {
                    untranslated.insert(key, value);
                }
            }
        }
        if request.model.is_empty() {
            return Err(Error::Decode("missing string field \"model\"".to_owned()));
        }
        if request.max_output_tokens.is_none() {
            return Err(Error::Decode("missing number field \"max_tokens\"".to_owned()));
        }
        if let Some(system) = system {
            decode_system(&system, &mut request)?;
            if breakpoints(&system)? {
                verbatim.insert("system".to_owned(), system);
            }
        }
        let messages = messages.ok_or_else(|| Error::Decode("missing array field \"messages\"".to_owned()))?;
        request.messages = messages
            .as_array()
            .ok_or_else(|| invalid("messages"))?
            .iter()
            .map(decode_message)
            .collect::<Result<_, _>>()?;
        let mut marked = false;
        for message in array(&json!({ "messages": messages }), "messages")? {
            marked |= breakpoints(&message["content"])?;
        }
        if marked {
            verbatim.insert("messages".to_owned(), messages);
        }
        Ok(Incoming {
            request,
            stream,
            include_usage: true,
            untranslated,
            verbatim,
        })
    }

    fn encode_response(&self, response: &Response) -> Result<Value, Error> {
        // Our own blocks go back as they came, thinking and all.
        let content = match &response.message.replay {
            Some(replay) if replay.protocol == self.name() => replay.items.clone(),
            _ => response
                .message
                .content
                .iter()
                .map(encode_block)
                .collect::<Result<_, _>>()?,
        };
        Ok(json!({
            "id": response.id,
            "type": "message",
            "role": "assistant",
            "model": response.model,
            "content": content,
            "stop_reason": stop_reason(&response.finish),
            "stop_sequence": null,
            "usage": usage(response),
        }))
    }

    /// A streamed reply carries text and tool calls only, so thinking is not in it.
    fn stream_encoder(&self, incoming: &Incoming) -> Box<dyn StreamEncoder> {
        Box::new(Encoder {
            model: incoming.request.model.clone(),
            started: false,
            blocks: 0,
            open: None,
            calls: Vec::new(),
        })
    }
}

#[derive(PartialEq)]
enum Open {
    Text,
    /// The event index of the call.
    Call(usize),
}

struct Encoder {
    model: String,
    started: bool,
    /// How many blocks have been started.
    blocks: usize,
    open: Option<Open>,
    /// The event index of each tool call, in order, and whether it has had arguments.
    calls: Vec<(usize, bool)>,
}

impl Encoder {
    fn start_message(&mut self, events: &mut Vec<Value>) {
        if !self.started {
            self.started = true;
            events.push(json!({
                "type": "message_start",
                "message": {
                    "id": format!("msg_{:x}", now().as_nanos()),
                    "type": "message",
                    "role": "assistant",
                    "model": self.model,
                    "content": [],
                    "stop_reason": null,
                    "stop_sequence": null,
                    "usage": { "input_tokens": 0, "output_tokens": 0 },
                },
            }));
        }
    }

    fn close(&mut self, events: &mut Vec<Value>) {
        if self.open.take().is_some() {
            events.push(json!({ "type": "content_block_stop", "index": self.blocks - 1 }));
        }
    }

    fn start_block(&mut self, open: Open, block: &Value, events: &mut Vec<Value>) {
        self.close(events);
        events.push(json!({ "type": "content_block_start", "index": self.blocks, "content_block": block }));
        self.blocks += 1;
        self.open = Some(open);
    }

    fn delta(&self, delta: &Value) -> Value {
        json!({ "type": "content_block_delta", "index": self.blocks - 1, "delta": delta })
    }
}

impl StreamEncoder for Encoder {
    fn push(&mut self, event: &Event) -> Result<Vec<Value>, Error> {
        let mut events = Vec::new();
        self.start_message(&mut events);
        match event {
            Event::Text(text) => {
                if self.open != Some(Open::Text) {
                    self.start_block(Open::Text, &json!({ "type": "text", "text": "" }), &mut events);
                }
                events.push(self.delta(&json!({ "type": "text_delta", "text": text })));
            }
            Event::ToolCallStart { index, id, name } => {
                self.calls.push((*index, false));
                let block = json!({ "type": "tool_use", "id": id, "name": name, "input": {} });
                self.start_block(Open::Call(*index), &block, &mut events);
            }
            Event::ToolCallArguments { index, delta } => {
                // One block is written at a time, so calls cannot take turns.
                if self.open != Some(Open::Call(*index)) {
                    return Err(unsupported("tool arguments for a call that is not the current one"));
                }
                if let Some((_, sent)) = self.calls.last_mut() {
                    *sent = true;
                }
                events.push(self.delta(&json!({ "type": "input_json_delta", "partial_json": delta })));
            }
            Event::Done(response) => {
                let arguments = response.message.content.iter().filter_map(|part| match part {
                    Part::ToolCall { arguments, .. } => Some(arguments),
                    _ => None,
                });
                for (at, (arguments, &(index, sent))) in arguments.zip(&self.calls).enumerate() {
                    if sent || arguments == "{}" {
                        continue;
                    }
                    // Only a call still open can be given arguments that never came in pieces.
                    if at + 1 != self.calls.len() || self.open != Some(Open::Call(index)) {
                        return Err(unsupported("tool arguments that arrived after their block"));
                    }
                    events.push(self.delta(&json!({ "type": "input_json_delta", "partial_json": arguments })));
                }
                self.close(&mut events);
                events.push(json!({
                    "type": "message_delta",
                    "delta": { "stop_reason": stop_reason(&response.finish), "stop_sequence": null },
                    "usage": usage(response),
                }));
                events.push(json!({ "type": "message_stop" }));
            }
        }
        Ok(events)
    }
}

fn stop_reason(finish: &FinishReason) -> &str {
    match finish {
        FinishReason::Stop => "end_turn",
        FinishReason::Length => "max_tokens",
        FinishReason::ToolCalls => "tool_use",
        FinishReason::Refusal => "refusal",
        FinishReason::Other(other) => other,
    }
}

/// Here the input count leaves out what was read from the cache or written to it.
fn usage(response: &Response) -> Value {
    let usage = response.usage;
    json!({
        "input_tokens": usage
            .input_tokens
            .saturating_sub(usage.cached_input_tokens)
            .saturating_sub(usage.cache_write_tokens),
        "output_tokens": usage.output_tokens,
        "cache_read_input_tokens": usage.cached_input_tokens,
        "cache_creation_input_tokens": usage.cache_write_tokens,
        "cache_creation": {
            "ephemeral_5m_input_tokens": usage.cache_write_tokens.saturating_sub(usage.cache_write_hour_tokens),
            "ephemeral_1h_input_tokens": usage.cache_write_hour_tokens,
        },
    })
}

fn encode_block(part: &Part) -> Result<Value, Error> {
    Ok(match part {
        Part::Text(text) => json!({ "type": "text", "text": text }),
        Part::ToolCall { id, name, arguments } => {
            let input: Value =
                serde_json::from_str(arguments).map_err(|_| unsupported("tool arguments that are not JSON"))?;
            json!({ "type": "tool_use", "id": id, "name": name, "input": input })
        }
        Part::Image(_) | Part::File { .. } | Part::ToolResult { .. } => {
            return Err(unsupported("that content in a reply"));
        }
    })
}

/// Whether any of these blocks, or the blocks of a tool result among them, marks where to cache.
/// Only there is `cache_control` a setting: elsewhere it may be a tool's own data.
fn breakpoints(blocks: &Value) -> Result<bool, Error> {
    let mut found = false;
    for block in blocks.as_array().into_iter().flatten() {
        if !block["cache_control"].is_null() {
            decode_cache(&block["cache_control"])?;
            found = true;
        }
        if block["type"] == "tool_result" {
            found |= breakpoints(&block["content"])?;
        }
    }
    Ok(found)
}

fn set_effort(request: &mut Request, effort: Effort) -> Result<(), Error> {
    match request.effort.replace(effort) {
        None => Ok(()),
        Some(_) => Err(unsupported("an effort level with thinking turned off")),
    }
}

fn decode_effort(level: &Value) -> Result<Effort, Error> {
    Ok(match level.as_str() {
        Some("low") => Effort::Low,
        Some("medium") => Effort::Medium,
        Some("high") => Effort::High,
        Some("xhigh") => Effort::XHigh,
        Some("max") => Effort::Max,
        _ => return Err(invalid("output_config.effort")),
    })
}

fn decode_cache(control: &Value) -> Result<Cache, Error> {
    only(control, &["type", "ttl"], "cache_control")?;
    match (control["type"].as_str(), control["ttl"].as_str()) {
        (Some("ephemeral"), None | Some("5m")) => Ok(Cache::On),
        (Some("ephemeral"), Some("1h")) => Ok(Cache::Hour),
        _ => Err(invalid("cache_control")),
    }
}

fn decode_fallback(fallbacks: &Value) -> Result<Fallback, Error> {
    if fallbacks == "default" {
        return Ok(Fallback::Default);
    }
    let models = fallbacks.as_array().ok_or_else(|| invalid("fallbacks"))?;
    models
        .iter()
        .map(|entry| {
            only(entry, &["model"], "a fallback")?;
            string(entry, "model")
        })
        .collect::<Result<_, _>>()
        .map(Fallback::Models)
}

/// A string, or text blocks.
fn decode_system(system: &Value, request: &mut Request) -> Result<(), Error> {
    if let Value::String(text) = system {
        request.system = Some(text.clone());
        return Ok(());
    }
    let mut texts = Vec::new();
    for block in system.as_array().ok_or_else(|| invalid("system"))? {
        only(block, &["type", "text", "cache_control"], "a system block")?;
        if block["type"] != "text" {
            return Err(unsupported("a system block that is not text"));
        }
        texts.push(string(block, "text")?);
    }
    if !texts.is_empty() {
        request.system = Some(texts.join("\n\n"));
    }
    Ok(())
}

fn decode_tool(tool: &Value) -> Result<Tool, Error> {
    only(
        tool,
        &["type", "name", "description", "input_schema", "strict", "cache_control"],
        "a tool",
    )?;
    if !tool["type"].is_null() && tool["type"] != "custom" {
        return Err(unsupported("a server tool"));
    }
    if tool["strict"] == true {
        return Err(unsupported("strict tool arguments"));
    }
    if !tool["input_schema"].is_object() {
        return Err(invalid("tools.input_schema"));
    }
    Ok(Tool {
        name: string(tool, "name")?,
        description: tool["description"].as_str().unwrap_or_default().to_owned(),
        parameters: tool["input_schema"].clone(),
    })
}

fn decode_message(message: &Value) -> Result<Message, Error> {
    only(message, &["role", "content"], "a message")?;
    let role = match string(message, "role")?.as_str() {
        "user" => Role::User,
        "assistant" => Role::Assistant,
        other => return Err(unsupported(&format!("a {other:?} message"))),
    };
    if let Value::String(text) = &message["content"] {
        return Ok(Message::new(role, vec![Part::Text(text.clone())]));
    }
    let blocks = array(message, "content")?;
    let mut content = Vec::new();
    let mut own = false;
    for block in blocks {
        match (role, block["type"].as_str()) {
            // Sent back from an earlier reply; only Anthropic can use them.
            (Role::Assistant, Some("thinking" | "redacted_thinking" | "fallback")) => own = true,
            _ => content.push(decode_part(role, block)?),
        }
    }
    let mut message = Message::new(role, content);
    if own {
        message.replay = Some(Replay {
            protocol: Anthropic.name().into(),
            items: blocks.clone(),
        });
    }
    Ok(message)
}

fn decode_part(role: Role, block: &Value) -> Result<Part, Error> {
    Ok(match (role, string(block, "type")?.as_str()) {
        (_, "text") => {
            only(block, &["type", "text", "cache_control"], "a text block")?;
            Part::Text(string(block, "text")?)
        }
        (Role::User, "image") => {
            only(block, &["type", "source", "cache_control"], "an image block")?;
            Part::Image(decode_source(&block["source"])?)
        }
        (Role::User, "document") => {
            only(block, &["type", "source", "title", "cache_control"], "a document block")?;
            Part::File {
                source: decode_source(&block["source"])?,
                name: block["title"].as_str().map(str::to_owned),
            }
        }
        (Role::Assistant, "tool_use") => {
            only(block, &["type", "id", "name", "input", "cache_control"], "a tool call")?;
            Part::ToolCall {
                id: string(block, "id")?,
                name: string(block, "name")?,
                arguments: block["input"].to_string(),
            }
        }
        (Role::User, "tool_result") => {
            only(
                block,
                &["type", "tool_use_id", "content", "is_error", "cache_control"],
                "a tool result",
            )?;
            let content = match &block["content"] {
                Value::Null => String::new(),
                Value::String(text) => text.clone(),
                _ => array(block, "content")?
                    .iter()
                    .map(|inner| match decode_part(Role::User, inner)? {
                        Part::Text(text) => Ok(text),
                        _ => Err(unsupported("content other than text in a tool result")),
                    })
                    .collect::<Result<Vec<_>, Error>>()?
                    .concat(),
            };
            Part::ToolResult {
                call_id: string(block, "tool_use_id")?,
                content,
                is_error: block["is_error"] == true,
            }
        }
        (role, other) => return Err(unsupported(&format!("a {other:?} block in a {role:?} message"))),
    })
}

fn decode_source(source: &Value) -> Result<Source, Error> {
    Ok(match string(source, "type")?.as_str() {
        "url" => {
            only(source, &["type", "url"], "a source")?;
            Source::url(string(source, "url")?)
        }
        kind @ ("base64" | "text") => {
            only(source, &["type", "media_type", "data"], "a source")?;
            let data = string(source, "data")?;
            let data = if kind == "text" {
                data.into_bytes()
            } else {
                base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .map_err(|error| Error::Decode(format!("source data: {error}")))?
            };
            Source::bytes(string(source, "media_type")?, data)
        }
        other => return Err(unsupported(&format!("a {other:?} source"))),
    })
}
