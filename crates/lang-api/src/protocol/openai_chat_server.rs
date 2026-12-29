//! The Chat Completions codec in reverse: what a server that speaks it needs.

use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

use super::{Incoming, OpenAiChat, ServerProtocol, StreamEncoder, array, parse_data_url, parse_effort, string};
use crate::{Error, Event, FinishReason, Message, Part, Request, Response, Role, Source, Tool};

impl ServerProtocol for OpenAiChat {
    fn decode_request(&self, body: Value) -> Result<Incoming, Error> {
        let Value::Object(mut fields) = body else {
            return Err(Error::Decode("request is not an object".to_owned()));
        };
        // A null field is the same as an absent one.
        fields.retain(|_, value| !value.is_null());

        let mut request = Request::default();
        let mut stream = false;
        let mut include_usage = false;
        let mut untranslated = Map::new();
        let mut messages = None;
        for (key, value) in fields {
            match key.as_str() {
                "model" => request.model = as_str(&value, "model")?.to_owned(),
                "messages" => messages = Some(value),
                // `max_tokens` is the older name.
                "max_tokens" | "max_completion_tokens" => {
                    let max = value.as_u64().and_then(|max| u32::try_from(max).ok());
                    request.max_output_tokens = Some(max.ok_or_else(|| invalid(&key))?);
                }
                "temperature" => {
                    #[allow(clippy::cast_possible_truncation)]
                    let temperature = value.as_f64().ok_or_else(|| invalid(&key))? as f32;
                    request.temperature = Some(temperature);
                }
                "stream" => stream = value.as_bool().ok_or_else(|| invalid(&key))?,
                "stream_options" => {
                    only(&value, &["include_usage"], "stream_options")?;
                    include_usage = value["include_usage"] == true;
                }
                "reasoning_effort" => request.effort = Some(parse_effort(as_str(&value, &key)?)?),
                "tools" => {
                    let tools = value.as_array().ok_or_else(|| invalid(&key))?;
                    request.tools = tools.iter().map(decode_tool).collect::<Result<_, _>>()?;
                }
                // The defaults say nothing.
                "tool_choice" if value == "auto" => {}
                "response_format" if value["type"] == "text" => {}
                "response_format" if value["type"] == "json_schema" => {
                    only(&value, &["type", "json_schema"], &key)?;
                    let format = &value["json_schema"];
                    // The name is only a label.
                    only(format, &["name", "schema", "strict"], "response_format.json_schema")?;
                    if format["strict"] == false {
                        return Err(unsupported("a schema that is not strict"));
                    }
                    if !format["schema"].is_object() {
                        return Err(invalid("response_format.json_schema.schema"));
                    }
                    request.schema = Some(format["schema"].clone());
                }
                _ => {
                    untranslated.insert(key, value);
                }
            }
        }
        if request.model.is_empty() {
            return Err(Error::Decode("missing string field \"model\"".to_owned()));
        }
        decode_messages(&messages.unwrap_or_default(), &mut request)?;
        Ok(Incoming {
            request,
            stream,
            include_usage,
            untranslated,
        })
    }

    fn encode_response(&self, response: &Response) -> Result<Value, Error> {
        let mut text = String::new();
        let mut calls = Vec::new();
        for part in &response.message.content {
            match part {
                Part::Text(piece) => text.push_str(piece),
                Part::ToolCall { id, name, arguments } => calls.push(json!({
                    "id": id,
                    "type": "function",
                    "function": { "name": name, "arguments": arguments },
                })),
                Part::Image(_) | Part::File { .. } | Part::ToolResult { .. } => {
                    return Err(unsupported("that content in a reply"));
                }
            }
        }
        // A refusal with words has a field of its own; one without is a content filter.
        let refused = response.finish == FinishReason::Refusal && !text.is_empty();
        let finish = if refused {
            "stop"
        } else {
            finish_reason(&response.finish)
        };
        let mut message = json!({ "role": "assistant", "content": null });
        if !text.is_empty() {
            message[if refused { "refusal" } else { "content" }] = json!(text);
        }
        if !calls.is_empty() {
            message["tool_calls"] = calls.into();
        }
        Ok(json!({
            "id": response.id,
            "object": "chat.completion",
            "created": now().as_secs(),
            "model": response.model,
            "choices": [{ "index": 0, "message": message, "finish_reason": finish }],
            "usage": usage(response),
        }))
    }

    fn stream_encoder(&self, incoming: &Incoming) -> Box<dyn StreamEncoder> {
        Box::new(Encoder {
            id: format!("chatcmpl-{:x}", now().as_nanos()),
            created: now().as_secs(),
            model: incoming.request.model.clone(),
            include_usage: incoming.include_usage,
            started: false,
            calls: Vec::new(),
        })
    }
}

/// The chunks of one reply. Events do not say the reply's id or model until the end, so the id
/// is made up here, and the model is the one asked for until then.
struct Encoder {
    id: String,
    created: u64,
    model: String,
    include_usage: bool,
    started: bool,
    /// The event index of each tool call, in order, and whether it has had arguments.
    calls: Vec<(usize, bool)>,
}

impl Encoder {
    fn chunk(&self, choices: Value) -> Value {
        json!({
            "id": self.id,
            "object": "chat.completion.chunk",
            "created": self.created,
            "model": self.model,
            "choices": choices,
        })
    }

    /// A chunk that adds to the message. The first one also says whose it is.
    fn delta(&mut self, mut delta: Value) -> Value {
        if !self.started {
            delta["role"] = json!("assistant");
            self.started = true;
        }
        self.chunk(json!([{ "index": 0, "delta": delta, "finish_reason": null }]))
    }
}

impl StreamEncoder for Encoder {
    fn push(&mut self, event: &Event) -> Result<Vec<Value>, Error> {
        Ok(match event {
            Event::Text(text) => vec![self.delta(json!({ "content": text }))],
            Event::ToolCallStart { index, id, name } => {
                let at = self.calls.len();
                self.calls.push((*index, false));
                let call =
                    json!({ "index": at, "id": id, "type": "function", "function": { "name": name, "arguments": "" } });
                vec![self.delta(json!({ "tool_calls": [call] }))]
            }
            Event::ToolCallArguments { index, delta } => {
                let at = self
                    .calls
                    .iter()
                    .position(|(event, _)| event == index)
                    .ok_or_else(|| Error::Decode(format!("arguments of unknown tool call {index}")))?;
                self.calls[at].1 = true;
                let call = json!({ "index": at, "function": { "arguments": delta } });
                vec![self.delta(json!({ "tool_calls": [call] }))]
            }
            Event::Done(response) => {
                let mut chunks = Vec::new();
                // Arguments that never arrived in pieces still have to be sent.
                let arguments = response.message.content.iter().filter_map(|part| match part {
                    Part::ToolCall { arguments, .. } => Some(arguments),
                    _ => None,
                });
                for (at, arguments) in arguments.enumerate() {
                    if self.calls.get(at).is_some_and(|(_, sent)| !sent) {
                        let call = json!({ "index": at, "function": { "arguments": arguments } });
                        chunks.push(self.delta(json!({ "tool_calls": [call] })));
                    }
                }
                self.model.clone_from(&response.model);
                if !self.started {
                    chunks.push(self.delta(json!({})));
                }
                // The text has already gone as content, so a refusal can only be flagged here.
                let finish = finish_reason(&response.finish);
                chunks.push(self.chunk(json!([{ "index": 0, "delta": {}, "finish_reason": finish }])));
                if self.include_usage {
                    let mut last = self.chunk(json!([]));
                    last["usage"] = usage(response);
                    chunks.push(last);
                }
                chunks
            }
        })
    }
}

fn finish_reason(finish: &FinishReason) -> &str {
    match finish {
        FinishReason::Stop => "stop",
        FinishReason::Length => "length",
        FinishReason::ToolCalls => "tool_calls",
        FinishReason::Refusal => "content_filter",
        FinishReason::Other(other) => other,
    }
}

fn usage(response: &Response) -> Value {
    let usage = response.usage;
    json!({
        "prompt_tokens": usage.input_tokens,
        "completion_tokens": usage.output_tokens,
        "total_tokens": usage.input_tokens + usage.output_tokens,
        "prompt_tokens_details": { "cached_tokens": usage.cached_input_tokens },
    })
}

fn now() -> std::time::Duration {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default()
}

fn decode_tool(tool: &Value) -> Result<Tool, Error> {
    only(tool, &["type", "function"], "tools")?;
    if tool["type"] != "function" {
        return Err(unsupported("a tool that is not a function"));
    }
    let function = &tool["function"];
    only(
        function,
        &["name", "description", "parameters", "strict"],
        "tools.function",
    )?;
    if function["strict"] == true {
        return Err(unsupported("strict tool arguments"));
    }
    Ok(Tool {
        name: string(function, "name")?,
        description: function["description"].as_str().unwrap_or_default().to_owned(),
        parameters: match &function["parameters"] {
            Value::Null => json!({ "type": "object", "properties": {} }),
            parameters => parameters.clone(),
        },
    })
}

fn decode_messages(messages: &Value, request: &mut Request) -> Result<(), Error> {
    let messages = messages
        .as_array()
        .ok_or_else(|| Error::Decode("missing array field \"messages\"".to_owned()))?;
    let mut system = Vec::new();
    // Whether the last message holds tool results, which answer one turn together.
    let mut results = false;
    for message in messages {
        let role = string(message, "role")?;
        match role.as_str() {
            // `developer` is the newer name.
            "system" | "developer" => {
                only(message, &["role", "content"], "a system message")?;
                if !request.messages.is_empty() {
                    return Err(unsupported("a system message after the conversation has begun"));
                }
                system.push(texts(&message["content"])?.concat());
            }
            "user" => {
                only(message, &["role", "content"], "a user message")?;
                let content = match &message["content"] {
                    Value::String(text) => vec![Part::Text(text.clone())],
                    _ => array(message, "content")?
                        .iter()
                        .map(decode_part)
                        .collect::<Result<_, _>>()?,
                };
                request.messages.push(Message::new(Role::User, content));
            }
            "assistant" => request.messages.push(decode_assistant(message)?),
            "tool" => {
                only(message, &["role", "content", "tool_call_id"], "a tool message")?;
                let result = Part::ToolResult {
                    call_id: string(message, "tool_call_id")?,
                    content: texts(&message["content"])?.concat(),
                    is_error: false,
                };
                match request.messages.last_mut() {
                    Some(last) if results => last.content.push(result),
                    _ => request.messages.push(Message::new(Role::User, vec![result])),
                }
            }
            other => return Err(unsupported(&format!("a {other:?} message"))),
        }
        results = role == "tool";
    }
    if !system.is_empty() {
        request.system = Some(system.join("\n\n"));
    }
    Ok(())
}

fn decode_assistant(message: &Value) -> Result<Message, Error> {
    only(
        message,
        &["role", "content", "refusal", "tool_calls"],
        "an assistant message",
    )?;
    let mut content = Vec::new();
    if !message["content"].is_null() {
        let text = texts(&message["content"])?;
        content.extend(text.into_iter().filter(|text| !text.is_empty()).map(Part::Text));
    }
    if let Some(refusal) = message["refusal"].as_str() {
        content.push(Part::Text(refusal.to_owned()));
    }
    for call in message["tool_calls"].as_array().into_iter().flatten() {
        only(call, &["id", "type", "function"], "a tool call")?;
        content.push(Part::ToolCall {
            id: string(call, "id")?,
            name: string(&call["function"], "name")?,
            arguments: string(&call["function"], "arguments")?,
        });
    }
    Ok(Message::new(Role::Assistant, content))
}

/// Content that may only be text: a string, or a list of text parts.
fn texts(content: &Value) -> Result<Vec<String>, Error> {
    match content {
        Value::String(text) => Ok(vec![text.clone()]),
        Value::Array(parts) => parts
            .iter()
            .map(|part| match decode_part(part)? {
                Part::Text(text) => Ok(text),
                _ => Err(unsupported("content other than text there")),
            })
            .collect(),
        _ => Err(invalid("content")),
    }
}

fn decode_part(part: &Value) -> Result<Part, Error> {
    match string(part, "type")?.as_str() {
        "text" => {
            only(part, &["type", "text"], "a text part")?;
            Ok(Part::Text(string(part, "text")?))
        }
        "image_url" => {
            only(part, &["type", "image_url"], "an image part")?;
            let image = &part["image_url"];
            only(image, &["url", "detail"], "image_url")?;
            if !image["detail"].is_null() && image["detail"] != "auto" {
                return Err(unsupported("image detail"));
            }
            let url = string(image, "url")?;
            Ok(Part::Image(match parse_data_url(&url)? {
                Some(source) => source,
                None => Source::url(url),
            }))
        }
        "file" => {
            only(part, &["type", "file"], "a file part")?;
            let file = &part["file"];
            only(file, &["file_data", "filename"], "file")?;
            let data = string(file, "file_data")?;
            Ok(Part::File {
                source: parse_data_url(&data)?.ok_or_else(|| invalid("file.file_data"))?,
                name: file["filename"].as_str().map(str::to_owned),
            })
        }
        other => Err(unsupported(&format!("a {other:?} part"))),
    }
}

/// Refuses any field but these, so that none is dropped unnoticed. Null ones say nothing.
fn only(value: &Value, known: &[&str], what: &str) -> Result<(), Error> {
    let fields = value.as_object().ok_or_else(|| invalid(what))?;
    match fields
        .iter()
        .find(|(key, value)| !value.is_null() && !known.contains(&key.as_str()))
    {
        Some((key, _)) => Err(unsupported(&format!("{key:?} in {what}"))),
        None => Ok(()),
    }
}

fn as_str<'a>(value: &'a Value, field: &str) -> Result<&'a str, Error> {
    value.as_str().ok_or_else(|| invalid(field))
}

fn invalid(field: &str) -> Error {
    Error::Decode(format!("invalid field {field:?}"))
}

fn unsupported(what: &str) -> Error {
    Error::Unsupported(what.to_owned())
}
