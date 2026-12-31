use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::{Protocol, StreamDecoder, array, base64, index, string};
use crate::{
    Cache, Effort, Error, Event, FinishReason, Message, Part, RateLimit, Replay, Request, Response, Role, Source, Usage,
};

pub(super) const NAME: &str = "gemini-interactions";

/// Error codes that mean a reply was withheld by a content policy.
const BLOCKED: [&str; 11] = [
    "safety",
    "recitation",
    "language",
    "prohibited_content",
    "spii",
    "blocklist",
    "image_safety",
    "image_prohibited_content",
    "image_recitation",
    "image_other",
    "content_blocked",
];

/// Google's Gemini Interactions API.
///
/// The whole conversation is sent each time, with `store` off so Google does not keep it. To use
/// `previous_interaction_id` instead, set it and `store` in [`Request::extra`].
#[derive(Debug, Clone, Copy, Default)]
pub struct Gemini;

impl Protocol for Gemini {
    fn name(&self) -> &'static str {
        NAME
    }

    fn default_base_url(&self) -> &'static str {
        "https://generativelanguage.googleapis.com/v1beta"
    }

    fn path(&self) -> &'static str {
        "/interactions"
    }

    fn api_key_header(&self) -> Option<&'static str> {
        Some("x-goog-api-key")
    }

    fn stream_decoder(&self) -> Box<dyn StreamDecoder> {
        Box::new(Decoder::default())
    }

    fn encode(&self, model: &str, request: &Request) -> Result<Value, Error> {
        let mut steps = Vec::new();
        // A result also names its function, which only the earlier call says.
        let mut calls = BTreeMap::new();
        for message in &request.messages {
            for part in &message.content {
                if let Part::ToolCall { id, name, .. } = part {
                    calls.insert(id.as_str(), name.as_str());
                }
            }
            encode_message(message, &calls, &mut steps)?;
        }
        let mut body = json!({ "model": model, "input": steps, "store": false });
        if let Some(system) = &request.system {
            body["system_instruction"] = json!(system);
        }
        if let Some(max) = request.max_output_tokens {
            body["generation_config"]["max_output_tokens"] = json!(max);
        }
        if let Some(temperature) = request.temperature {
            body["generation_config"]["temperature"] = json!(temperature);
        }
        if let Some(effort) = request.effort {
            let level = match effort {
                Effort::Minimal => "minimal",
                Effort::Low => "low",
                Effort::Medium => "medium",
                Effort::High => "high",
                Effort::XHigh => "xhigh",
                Effort::Off => return Err(Error::Unsupported("turning reasoning off".to_owned())),
                Effort::Max => return Err(Error::Unsupported("max effort".to_owned())),
            };
            body["generation_config"]["thinking_level"] = json!(level);
        }
        if let Some(schema) = &request.schema {
            body["response_format"] = json!({ "type": "text", "mime_type": "application/json", "schema": schema });
        }
        if request.fallback.is_some() {
            return Err(Error::Unsupported("a fallback model for refusals".to_owned()));
        }
        match request.cache {
            // Caching is automatic.
            None | Some(Cache::On) => {}
            Some(Cache::Off) => body["cache_control"] = json!({ "mode": "off" }),
            Some(Cache::Hour) => return Err(Error::Unsupported("a one hour prompt cache".to_owned())),
        }
        if !request.tools.is_empty() {
            body["tools"] = request
                .tools
                .iter()
                .map(|tool| {
                    json!({
                        "type": "function",
                        "name": tool.name,
                        "description": tool.description,
                        "parameters": tool.parameters,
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
        if !body["error"].is_null() {
            return Err(api_error(&body["error"]));
        }
        let status = string(&body, "status")?;
        // A request fetched back also lists what was sent.
        let steps: Vec<Value> = array(&body, "steps")?
            .iter()
            .filter(|step| !matches!(step["type"].as_str(), Some("user_input" | "system_input")))
            .cloned()
            .collect();

        let mut content = Vec::new();
        let mut has_call = false;
        for step in &steps {
            match step["type"].as_str() {
                Some("model_output") => {
                    for block in step["content"].as_array().into_iter().flatten() {
                        if block["type"] == "text" {
                            content.push(Part::Text(string(block, "text")?));
                        }
                    }
                }
                Some("function_call") => {
                    has_call = true;
                    content.push(Part::ToolCall {
                        id: string(step, "id")?,
                        name: string(step, "name")?,
                        arguments: match &step["arguments"] {
                            // Only a cut off stream leaves the text unparsed.
                            Value::String(text) => text.clone(),
                            arguments => arguments.to_string(),
                        },
                    });
                }
                // Thoughts and server tool steps stay in `replay` and `raw`.
                _ => {}
            }
        }

        let blocked = body["errors"].as_array().into_iter().flatten().any(|error| {
            let code = error["code"].as_str().unwrap_or_default();
            // The code may be a URI that ends in the name.
            BLOCKED.contains(&code.rsplit(['/', '#']).next().unwrap_or_default())
        });
        let finish = match status.as_str() {
            _ if blocked => FinishReason::Refusal,
            "completed" if has_call => FinishReason::ToolCalls,
            "completed" => FinishReason::Stop,
            "requires_action" => FinishReason::ToolCalls,
            "incomplete" => FinishReason::Length,
            "failed" => return Err(api_error(&body["errors"])),
            other => FinishReason::Other(other.to_owned()),
        };

        // Cut off arguments must not be sent back as if they were whole.
        let whole = steps.iter().all(|step| !step["arguments"].is_string());
        let usage = &body["usage"];
        let tokens = |key: &str| usage[key].as_u64().unwrap_or(0);
        Ok(Response {
            id: body["id"].as_str().unwrap_or_default().to_owned(),
            model: body["model"].as_str().unwrap_or_default().to_owned(),
            message: Message {
                role: Role::Assistant,
                content,
                replay: whole.then_some(Replay {
                    protocol: NAME.into(),
                    items: steps,
                }),
            },
            finish,
            usage: Usage {
                input_tokens: tokens("total_input_tokens"),
                // Thoughts are output too, counted apart here.
                output_tokens: tokens("total_output_tokens") + tokens("total_thought_tokens"),
                cached_input_tokens: tokens("total_cached_tokens"),
                ..Usage::default()
            },
            rate_limit: RateLimit::default(),
            raw: body,
        })
    }
}

/// Rebuilds the interaction from its events, then decodes it like a non-streamed one.
#[derive(Default)]
struct Decoder {
    interaction: Value,
    steps: Vec<Value>,
    /// Argument JSON received so far, by step index.
    arguments: BTreeMap<usize, String>,
}

impl StreamDecoder for Decoder {
    fn push(&mut self, mut data: Value) -> Result<Vec<Event>, Error> {
        let mut events = Vec::new();
        match string(&data, "event_type")?.as_str() {
            "interaction.created" => self.interaction = data["interaction"].take(),
            "step.start" => {
                let at = index(&data, "index")?;
                if at != self.steps.len() {
                    return Err(Error::Decode(format!("step {at} out of order")));
                }
                let step = data["step"].take();
                match step["type"].as_str() {
                    Some("function_call") => events.push(Event::ToolCallStart {
                        index: at,
                        id: string(&step, "id")?,
                        name: string(&step, "name")?,
                    }),
                    Some("model_output") => {
                        for block in step["content"].as_array().into_iter().flatten() {
                            if let Some(text) = block["text"].as_str().filter(|text| !text.is_empty()) {
                                events.push(Event::Text(text.to_owned()));
                            }
                        }
                    }
                    _ => {}
                }
                self.steps.push(step);
            }
            "step.delta" => {
                let at = index(&data, "index")?;
                let step = self
                    .steps
                    .get_mut(at)
                    .ok_or_else(|| Error::Decode(format!("no step {at}")))?;
                let delta = &mut data["delta"];
                match delta["type"].as_str() {
                    Some("text") => {
                        let text = string(delta, "text")?;
                        append_text(&mut step["content"], &text);
                        events.push(Event::Text(text));
                    }
                    Some("thought_signature") => step["signature"] = delta["signature"].take(),
                    Some("thought_summary") => push(&mut step["summary"], delta["content"].take()),
                    Some("arguments_delta") => {
                        let part = string(delta, "arguments")?;
                        self.arguments.entry(at).or_default().push_str(&part);
                        if !part.is_empty() {
                            events.push(Event::ToolCallArguments { index: at, delta: part });
                        }
                    }
                    // Skipping it would leave a hole in the replayed message.
                    other => return Err(Error::Decode(format!("unknown delta type {other:?}"))),
                }
            }
            "step.stop" => {
                let at = index(&data, "index")?;
                if let Some(json) = self.arguments.remove(&at).filter(|json| !json.is_empty()) {
                    let arguments = serde_json::from_str(&json).unwrap_or(Value::String(json));
                    if let Some(step) = self.steps.get_mut(at) {
                        step["arguments"] = arguments;
                    }
                }
            }
            "interaction.completed" => events.push(Event::Done(Box::new(self.finish(data["interaction"].take())?))),
            "error" => return Err(api_error(&data["error"])),
            // `interaction.status_update`, and event types added later.
            _ => {}
        }
        Ok(events)
    }
}

impl Decoder {
    fn finish(&mut self, completed: Value) -> Result<Response, Error> {
        let mut interaction = self.interaction.take();
        if !interaction.is_object() {
            return Err(Error::Decode("stream had no interaction.created".to_owned()));
        }
        if let Value::Object(completed) = completed {
            for (key, value) in completed {
                interaction[key.as_str()] = value;
            }
        }
        // A step that never stopped has unfinished arguments.
        for (at, json) in std::mem::take(&mut self.arguments) {
            self.steps[at]["arguments"] = Value::String(json);
        }
        interaction["steps"] = Value::Array(std::mem::take(&mut self.steps));
        Gemini.decode(interaction)
    }
}

/// Adds text to the last block if that is text, or as a new block.
fn append_text(content: &mut Value, more: &str) {
    if let Some(last) = content.as_array_mut().and_then(|blocks| blocks.last_mut())
        && last["type"] == "text"
        && let Value::String(text) = &mut last["text"]
    {
        text.push_str(more);
        return;
    }
    push(content, json!({ "type": "text", "text": more }));
}

fn push(list: &mut Value, item: Value) {
    match list.as_array_mut() {
        Some(items) => items.push(item),
        None => *list = Value::Array(vec![item]),
    }
}

fn api_error(error: &Value) -> Error {
    Error::Api {
        status: 200,
        rate_limit: RateLimit::default(),
        body: error.to_string(),
    }
}

fn encode_message(message: &Message, calls: &BTreeMap<&str, &str>, steps: &mut Vec<Value>) -> Result<(), Error> {
    if let Some(replay) = message.replay.as_ref().filter(|replay| replay.protocol == NAME) {
        steps.extend(replay.items.iter().cloned());
        return Ok(());
    }
    let kind = match message.role {
        Role::User => "user_input",
        Role::Assistant => "model_output",
    };
    // Content next to each other shares a step; calls and results are steps of their own.
    let mut text = Vec::new();
    let flush = |text: &mut Vec<Value>, steps: &mut Vec<Value>| {
        if !text.is_empty() {
            steps.push(json!({ "type": kind, "content": std::mem::take(text) }));
        }
    };
    for part in &message.content {
        let step = match (message.role, part) {
            (_, Part::Text(piece)) => {
                text.push(json!({ "type": "text", "text": piece }));
                continue;
            }
            (Role::User, Part::Image(source)) => {
                text.push(encode_media("image", source));
                continue;
            }
            (Role::User, Part::File { source, name: None }) => {
                text.push(encode_media("document", source));
                continue;
            }
            (Role::User, Part::File { .. }) => return Err(Error::Unsupported("a file name".to_owned())),
            (Role::Assistant, Part::ToolCall { id, name, arguments }) => {
                let arguments: Value = serde_json::from_str(arguments)
                    .map_err(|error| Error::Unsupported(format!("tool arguments that are not JSON: {error}")))?;
                json!({ "type": "function_call", "id": id, "name": name, "arguments": arguments })
            }
            (
                Role::User,
                Part::ToolResult {
                    call_id,
                    content,
                    is_error,
                },
            ) => {
                let mut step = json!({
                    "type": "function_result",
                    "call_id": call_id,
                    "result": content,
                    "is_error": is_error,
                });
                if let Some(name) = calls.get(call_id.as_str()) {
                    step["name"] = json!(name);
                }
                step
            }
            (role, _) => return Err(Error::Unsupported(format!("that content in a {role:?} message"))),
        };
        flush(&mut text, steps);
        steps.push(step);
    }
    flush(&mut text, steps);
    Ok(())
}

fn encode_media(kind: &str, source: &Source) -> Value {
    match source {
        Source::Bytes { media_type, data } => {
            json!({ "type": kind, "data": base64(data), "mime_type": media_type })
        }
        Source::Url { url, media_type } => {
            let mut block = json!({ "type": kind, "uri": url });
            if let Some(media_type) = media_type {
                block["mime_type"] = json!(media_type);
            }
            block
        }
    }
}
