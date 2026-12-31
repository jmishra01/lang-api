//! The Responses codec in reverse: what a server that speaks it needs.

use serde_json::{Map, Value, json};

use super::reverse::{as_str, invalid, now, only, unsupported};
use super::{Incoming, OpenAi, Protocol, ServerProtocol, StreamEncoder, array, parse_data_url, parse_effort, string};
use crate::{Error, Event, FinishReason, Message, Part, Replay, Request, Response, Role, Source, Tool};

impl ServerProtocol for OpenAi {
    fn format(&self) -> &'static str {
        self.name()
    }

    /// Reasoning items are kept in [`Message::replay`]. Tools other than functions, and items or
    /// files that are named by an id the provider gave them, are refused.
    ///
    /// `tools`, `text` and `reasoning` are in [`Incoming::untranslated`] too when they hold a
    /// setting that [`Request`] cannot: strict arguments, verbosity, a summary.
    fn decode_request(&self, body: Value) -> Result<Incoming, Error> {
        let Value::Object(mut fields) = body else {
            return Err(Error::Decode("request is not an object".to_owned()));
        };
        // A null field is the same as an absent one.
        fields.retain(|_, value| !value.is_null());

        let mut request = Request::default();
        let mut stream = false;
        let mut untranslated = Map::new();
        let mut verbatim = Map::new();
        let (mut instructions, mut input) = (None, None);
        for (key, value) in fields {
            match key.as_str() {
                "model" => request.model = as_str(&value, &key)?.to_owned(),
                "instructions" => instructions = Some(as_str(&value, &key)?.to_owned()),
                "input" => input = Some(value),
                "max_output_tokens" => {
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
                    only(&value, &["include_obfuscation"], &key)?;
                    if value["include_obfuscation"] == true {
                        return Err(unsupported("obfuscation of a stream"));
                    }
                }
                "reasoning" => {
                    only(&value, &["effort", "summary"], &key)?;
                    if !value["effort"].is_null() {
                        request.effort = Some(parse_effort(as_str(&value["effort"], "reasoning.effort")?)?);
                    }
                    if !value["summary"].is_null() {
                        untranslated.insert(key, value);
                    }
                }
                "text" => {
                    if decode_text(&value, &mut request)? {
                        untranslated.insert(key, value);
                    }
                }
                "tools" => {
                    let tools = value.as_array().ok_or_else(|| invalid(&key))?;
                    request.tools = tools.iter().map(decode_tool).collect::<Result<_, _>>()?;
                    if tools.iter().any(|tool| tool["strict"] == true) {
                        untranslated.insert(key, value);
                    }
                }
                // Nothing a provider of another format has to be told.
                "store" if value == false => _ = verbatim.insert(key, value),
                "prompt_cache_key" => _ = verbatim.insert(key, value),
                "include" if is_reasoning_only(&value) => _ = verbatim.insert(key, value),
                // The defaults say nothing.
                "tool_choice" | "service_tier" if value == "auto" => {}
                "truncation" if value == "disabled" => {}
                "parallel_tool_calls" if value == true => {}
                "background" if value == false => {}
                _ => _ = untranslated.insert(key, value),
            }
        }
        if request.model.is_empty() {
            return Err(Error::Decode("missing string field \"model\"".to_owned()));
        }
        let input = input.ok_or_else(|| Error::Decode("missing field \"input\"".to_owned()))?;
        decode_input(&input, instructions, &mut request)?;
        Ok(Incoming {
            request,
            stream,
            include_usage: true,
            untranslated,
            verbatim,
        })
    }

    fn encode_response(&self, response: &Response) -> Result<Value, Error> {
        let output = match &response.message.replay {
            // Our own items go back as they came, reasoning and all.
            Some(replay) if replay.protocol == self.name() => replay.items.clone(),
            _ => encode_output(response)?,
        };
        Ok(finished(&response.id, now().as_secs(), response, &output))
    }

    /// A streamed reply carries text and tool calls only, so reasoning is not in it.
    fn stream_encoder(&self, incoming: &Incoming) -> Box<dyn StreamEncoder> {
        Box::new(Encoder {
            id: format!("resp_{:x}", now().as_nanos()),
            created: now().as_secs(),
            model: incoming.request.model.clone(),
            sent: 0,
            items: Vec::new(),
        })
    }
}

/// Whether all that is asked for is reasoning in a form that can be sent back.
fn is_reasoning_only(include: &Value) -> bool {
    include
        .as_array()
        .is_some_and(|include| include.iter().all(|what| what == "reasoning.encrypted_content"))
}

/// Says whether there is something in it that the request has no place for.
fn decode_text(text: &Value, request: &mut Request) -> Result<bool, Error> {
    only(text, &["format", "verbosity"], "text")?;
    let format = &text["format"];
    let more = match format["type"].as_str() {
        _ if format.is_null() => false,
        Some("text") => false,
        Some("json_schema") => {
            // The name and description are only labels.
            only(
                format,
                &["type", "name", "description", "schema", "strict"],
                "text.format",
            )?;
            if format["strict"] == false {
                return Err(unsupported("a schema that is not strict"));
            }
            if !format["schema"].is_object() {
                return Err(invalid("text.format.schema"));
            }
            request.schema = Some(format["schema"].clone());
            false
        }
        _ => true,
    };
    Ok(more || !text["verbosity"].is_null())
}

fn decode_tool(tool: &Value) -> Result<Tool, Error> {
    // The provider's own tools can cost money and act on their own.
    if tool["type"] != "function" {
        return Err(unsupported("a tool that is not a function"));
    }
    only(
        tool,
        &["type", "name", "description", "parameters", "strict"],
        "a function tool",
    )?;
    Ok(Tool {
        name: string(tool, "name")?,
        description: tool["description"].as_str().unwrap_or_default().to_owned(),
        parameters: match &tool["parameters"] {
            Value::Null => json!({ "type": "object", "properties": {} }),
            parameters => parameters.clone(),
        },
    })
}

/// Items follow one another without turns, so those of one side are gathered into one message:
/// what the model said, thought and called, and the results of its calls.
#[derive(Default)]
struct Turns {
    messages: Vec<Message>,
    /// The items of the assistant's turn that is being read, and whether some can only be sent
    /// back as they are.
    items: Vec<Value>,
    own: bool,
    /// Whether the last message holds tool results.
    results: bool,
}

impl Turns {
    fn assistant(&mut self, item: &Value, content: Vec<Part>, own: bool) {
        if self.items.is_empty() {
            self.messages.push(Message::new(Role::Assistant, Vec::new()));
        }
        if let Some(message) = self.messages.last_mut() {
            message.content.extend(content);
        }
        self.items.push(item.clone());
        self.own |= own;
        self.results = false;
    }

    fn end_assistant(&mut self) {
        let items = std::mem::take(&mut self.items);
        if std::mem::take(&mut self.own)
            && let Some(message) = self.messages.last_mut()
        {
            message.replay = Some(Replay::new(OpenAi.name(), items));
        }
    }

    fn user(&mut self, content: Vec<Part>) {
        self.end_assistant();
        self.messages.push(Message::new(Role::User, content));
        self.results = false;
    }

    fn result(&mut self, result: Part) {
        self.end_assistant();
        match self.messages.last_mut() {
            Some(last) if self.results => last.content.push(result),
            _ => self.messages.push(Message::new(Role::User, vec![result])),
        }
        self.results = true;
    }
}

fn decode_input(input: &Value, instructions: Option<String>, request: &mut Request) -> Result<(), Error> {
    let mut system: Vec<String> = instructions.into_iter().collect();
    let mut turns = Turns::default();
    let items = match input {
        Value::String(text) => {
            turns.user(vec![Part::Text(text.clone())]);
            &[][..]
        }
        Value::Array(items) => items,
        _ => return Err(invalid("input")),
    };
    for item in items {
        // Only a message may leave its type out.
        match item["type"].as_str().unwrap_or("message") {
            "message" => match string(item, "role")?.as_str() {
                // `developer` is the newer name.
                "system" | "developer" => {
                    only(item, &["type", "role", "content", "id", "status"], "a system message")?;
                    if !turns.messages.is_empty() {
                        return Err(unsupported("a system message after the conversation has begun"));
                    }
                    system.push(texts(&item["content"])?.concat());
                }
                "user" => {
                    only(item, &["type", "role", "content", "id", "status"], "a user message")?;
                    turns.user(match &item["content"] {
                        Value::String(text) => vec![Part::Text(text.clone())],
                        _ => array(item, "content")?
                            .iter()
                            .map(decode_part)
                            .collect::<Result<_, _>>()?,
                    });
                }
                "assistant" => {
                    only(
                        item,
                        &["type", "role", "content", "id", "status", "phase"],
                        "an assistant message",
                    )?;
                    let texts = texts(&item["content"])?.into_iter();
                    let content = texts.filter(|text| !text.is_empty()).map(Part::Text).collect();
                    turns.assistant(item, content, !item["phase"].is_null());
                }
                other => return Err(unsupported(&format!("a {other:?} message"))),
            },
            "function_call" => {
                only(
                    item,
                    &["type", "id", "call_id", "name", "arguments", "status"],
                    "a function call",
                )?;
                let call = Part::ToolCall {
                    id: string(item, "call_id")?,
                    name: string(item, "name")?,
                    arguments: string(item, "arguments")?,
                };
                turns.assistant(item, vec![call], false);
            }
            // Sent back from an earlier reply; only OpenAI can use it.
            "reasoning" => turns.assistant(item, Vec::new(), true),
            "function_call_output" => {
                only(
                    item,
                    &["type", "id", "call_id", "output", "status"],
                    "a function call's output",
                )?;
                turns.result(Part::ToolResult {
                    call_id: string(item, "call_id")?,
                    content: texts(&item["output"])?.concat(),
                    is_error: false,
                });
            }
            other => return Err(unsupported(&format!("a {other:?} item"))),
        }
    }
    turns.end_assistant();
    request.messages = turns.messages;
    if !system.is_empty() {
        request.system = Some(system.join("\n\n"));
    }
    Ok(())
}

/// Content that may only be text: a string, or a list of text parts.
fn texts(content: &Value) -> Result<Vec<String>, Error> {
    match content {
        Value::String(text) => Ok(vec![text.clone()]),
        Value::Array(parts) => parts
            .iter()
            .map(|part| match string(part, "type")?.as_str() {
                "input_text" => {
                    only(part, &["type", "text"], "a text part")?;
                    string(part, "text")
                }
                // The rest says where the text came from, and how likely it was.
                "output_text" => {
                    only(part, &["type", "text", "annotations", "logprobs"], "a text part")?;
                    string(part, "text")
                }
                "refusal" => {
                    only(part, &["type", "refusal"], "a refusal")?;
                    string(part, "refusal")
                }
                _ => Err(unsupported("content other than text there")),
            })
            .collect(),
        _ => Err(invalid("content")),
    }
}

fn decode_part(part: &Value) -> Result<Part, Error> {
    match string(part, "type")?.as_str() {
        "input_text" => {
            only(part, &["type", "text"], "a text part")?;
            Ok(Part::Text(string(part, "text")?))
        }
        "input_image" => {
            only(part, &["type", "image_url", "detail"], "an image part")?;
            if !part["detail"].is_null() && part["detail"] != "auto" {
                return Err(unsupported("image detail"));
            }
            let url = string(part, "image_url")?;
            Ok(Part::Image(match parse_data_url(&url)? {
                Some(source) => source,
                None => Source::url(url),
            }))
        }
        "input_file" => {
            only(part, &["type", "file_data", "file_url", "filename"], "a file part")?;
            let source = match (&part["file_data"], &part["file_url"]) {
                (Value::String(data), Value::Null) => parse_data_url(data)?.ok_or_else(|| invalid("file_data"))?,
                (Value::Null, Value::String(url)) => Source::url(url.clone()),
                _ => return Err(Error::Decode("a file needs one of file_data and file_url".to_owned())),
            };
            Ok(Part::File {
                source,
                name: part["filename"].as_str().map(str::to_owned),
            })
        }
        other => Err(unsupported(&format!("a {other:?} part"))),
    }
}

fn text_part(text: &str) -> Value {
    json!({ "type": "output_text", "text": text, "annotations": [], "logprobs": [] })
}

fn message_item(id: &str, status: &str, content: &[Value]) -> Value {
    json!({ "type": "message", "id": id, "role": "assistant", "status": status, "content": content })
}

fn call_item(id: &str, status: &str, call_id: &str, name: &str, arguments: &str) -> Value {
    json!({
        "type": "function_call",
        "id": id,
        "call_id": call_id,
        "name": name,
        "arguments": arguments,
        "status": status,
    })
}

fn encode_output(response: &Response) -> Result<Vec<Value>, Error> {
    let status = item_status(&response.finish);
    let mut output = Vec::new();
    let mut said = Vec::new();
    // Text that is not broken up by a call is one message.
    let flush = |said: &mut Vec<Value>, output: &mut Vec<Value>| {
        if !said.is_empty() {
            let id = format!("msg_{}_{}", response.id, output.len());
            output.push(message_item(&id, status, &std::mem::take(said)));
        }
    };
    for part in &response.message.content {
        match part {
            // A refusal in words has a part of its own.
            Part::Text(text) if response.finish == FinishReason::Refusal => {
                said.push(json!({ "type": "refusal", "refusal": text }));
            }
            Part::Text(text) => said.push(text_part(text)),
            Part::ToolCall { id, name, arguments } => {
                flush(&mut said, &mut output);
                let item = format!("fc_{}_{}", response.id, output.len());
                output.push(call_item(&item, status, id, name, arguments));
            }
            Part::Image(_) | Part::File { .. } | Part::ToolResult { .. } => {
                return Err(unsupported("that content in a reply"));
            }
        }
    }
    flush(&mut said, &mut output);
    Ok(output)
}

fn item_status(finish: &FinishReason) -> &'static str {
    match finish {
        FinishReason::Length => "incomplete",
        _ => "completed",
    }
}

/// The body of a reply. Clients expect the settings to be there; those of the request are not
/// repeated.
fn body(id: &str, created: u64, model: &str, status: &str, output: &[Value]) -> Value {
    json!({
        "id": id,
        "object": "response",
        "created_at": created,
        "status": status,
        "error": null,
        "incomplete_details": null,
        "instructions": null,
        "metadata": {},
        "model": model,
        "output": output,
        "parallel_tool_calls": true,
        "temperature": null,
        "tool_choice": "auto",
        "tools": [],
        "top_p": null,
        "usage": null,
    })
}

fn finished(id: &str, created: u64, response: &Response, output: &[Value]) -> Value {
    let says_no = |item: &Value| {
        let parts = item["content"].as_array();
        parts.is_some_and(|parts| parts.iter().any(|part| part["type"] == "refusal"))
    };
    let reason = match &response.finish {
        FinishReason::Stop | FinishReason::ToolCalls => None,
        FinishReason::Length => Some("max_output_tokens"),
        // The refusal itself says so, if it is there.
        FinishReason::Refusal if output.iter().any(says_no) => None,
        FinishReason::Refusal => Some("content_filter"),
        FinishReason::Other(other) => Some(other.as_str()),
    };
    let status = if reason.is_some() { "incomplete" } else { "completed" };
    let mut body = body(id, created, &response.model, status, output);
    if let Some(reason) = reason {
        body["incomplete_details"] = json!({ "reason": reason });
    }
    let usage = response.usage;
    // Known only for a reply that came in this format.
    let reasoning = &response.raw["usage"]["output_tokens_details"]["reasoning_tokens"];
    body["usage"] = json!({
        "input_tokens": usage.input_tokens,
        "input_tokens_details": {
            "cached_tokens": usage.cached_input_tokens,
            "cache_write_tokens": usage.cache_write_tokens,
            "cache_write_tokens_details": {
                "ttl_30m_tokens": usage.cache_write_tokens.saturating_sub(usage.cache_write_hour_tokens),
                "ttl_12h_tokens": usage.cache_write_hour_tokens,
            },
        },
        "output_tokens": usage.output_tokens,
        "output_tokens_details": { "reasoning_tokens": reasoning.as_u64().unwrap_or(0) },
        "total_tokens": usage.input_tokens + usage.output_tokens,
    });
    body
}

enum Item {
    Text(String),
    Call {
        /// The event index of the call.
        index: usize,
        call_id: String,
        name: String,
        arguments: String,
    },
}

/// The events of one reply. The reply's own id and model come only at the end, so the id is made
/// up here, and the model is the one asked for until then.
struct Encoder {
    id: String,
    created: u64,
    model: String,
    /// How many events have gone out.
    sent: u64,
    /// The output so far. Text ends when something else begins, and calls when the reply does,
    /// since their arguments can take turns.
    items: Vec<Item>,
}

impl Encoder {
    fn event(&mut self, events: &mut Vec<Value>, kind: &str, mut data: Value) {
        data["type"] = json!(kind);
        data["sequence_number"] = json!(self.sent);
        self.sent += 1;
        events.push(data);
    }

    fn item_id(&self, at: usize) -> String {
        let kind = match self.items[at] {
            Item::Text(_) => "msg",
            Item::Call { .. } => "fc",
        };
        format!("{kind}_{}_{at}", self.id)
    }

    fn item(&self, at: usize, status: &str) -> Value {
        let id = self.item_id(at);
        match &self.items[at] {
            Item::Text(text) => message_item(&id, status, &[text_part(text)]),
            Item::Call {
                call_id,
                name,
                arguments,
                ..
            } => call_item(&id, status, call_id, name, arguments),
        }
    }

    fn begin(&mut self, events: &mut Vec<Value>, item: Item) {
        self.end_text(events, "completed");
        self.items.push(item);
        let at = self.items.len() - 1;
        let mut item = self.item(at, "in_progress");
        let is_text = item["type"] == "message";
        if is_text {
            item["content"] = json!([]);
        }
        self.event(
            events,
            "response.output_item.added",
            json!({ "output_index": at, "item": item }),
        );
        if is_text {
            let data = json!({
                "item_id": self.item_id(at), "output_index": at, "content_index": 0, "part": text_part(""),
            });
            self.event(events, "response.content_part.added", data);
        }
    }

    /// Ends the text that is being written, if the last item is one.
    fn end_text(&mut self, events: &mut Vec<Value>, status: &str) {
        let Some(Item::Text(text)) = self.items.last() else {
            return;
        };
        let text = text.clone();
        let at = self.items.len() - 1;
        let place = json!({ "item_id": self.item_id(at), "output_index": at, "content_index": 0 });
        let mut done = place.clone();
        (done["text"], done["logprobs"]) = (json!(text), json!([]));
        self.event(events, "response.output_text.done", done);
        let mut done = place;
        done["part"] = text_part(&text);
        self.event(events, "response.content_part.done", done);
        self.end_item(events, at, status);
    }

    fn end_item(&mut self, events: &mut Vec<Value>, at: usize, status: &str) {
        let item = self.item(at, status);
        self.event(
            events,
            "response.output_item.done",
            json!({ "output_index": at, "item": item }),
        );
    }

    fn add_arguments(&mut self, events: &mut Vec<Value>, at: usize, delta: &str) {
        if let Item::Call { arguments, .. } = &mut self.items[at] {
            arguments.push_str(delta);
        }
        let data = json!({ "item_id": self.item_id(at), "output_index": at, "delta": delta });
        self.event(events, "response.function_call_arguments.delta", data);
    }

    fn finish(&mut self, events: &mut Vec<Value>, response: &Response) {
        let status = item_status(&response.finish);
        self.end_text(events, status);
        let mut whole = response.message.content.iter().filter_map(|part| match part {
            Part::ToolCall { arguments, .. } => Some(arguments),
            _ => None,
        });
        for at in 0..self.items.len() {
            let Item::Call { arguments, .. } = &self.items[at] else {
                continue;
            };
            // Arguments that never arrived in pieces still have to be sent.
            let missing = whole.next().filter(|_| arguments.is_empty());
            if let Some(missing) = missing.filter(|missing| !missing.is_empty()) {
                self.add_arguments(events, at, missing);
            }
            let item = self.item(at, status);
            let data = json!({
                "item_id": item["id"], "output_index": at, "name": item["name"], "arguments": item["arguments"],
            });
            self.event(events, "response.function_call_arguments.done", data);
            self.end_item(events, at, status);
        }
        let output: Vec<Value> = (0..self.items.len()).map(|at| self.item(at, status)).collect();
        // Text has already gone as such, so a refusal shows only in how the reply ended.
        let body = finished(&self.id, self.created, response, &output);
        let kind = format!("response.{}", body["status"].as_str().unwrap_or("completed"));
        self.event(events, &kind, json!({ "response": body }));
    }
}

impl StreamEncoder for Encoder {
    fn push(&mut self, event: &Event) -> Result<Vec<Value>, Error> {
        let mut events = Vec::new();
        if self.sent == 0 {
            let begun = body(&self.id, self.created, &self.model, "in_progress", &[]);
            for kind in ["response.created", "response.in_progress"] {
                self.event(&mut events, kind, json!({ "response": begun }));
            }
        }
        match event {
            Event::Text(text) => {
                if !matches!(self.items.last(), Some(Item::Text(_))) {
                    self.begin(&mut events, Item::Text(String::new()));
                }
                let at = self.items.len() - 1;
                if let Item::Text(whole) = &mut self.items[at] {
                    whole.push_str(text);
                }
                let data = json!({
                    "item_id": self.item_id(at),
                    "output_index": at,
                    "content_index": 0,
                    "delta": text,
                    "logprobs": [],
                });
                self.event(&mut events, "response.output_text.delta", data);
            }
            Event::ToolCallStart { index, id, name } => {
                let call = Item::Call {
                    index: *index,
                    call_id: id.clone(),
                    name: name.clone(),
                    arguments: String::new(),
                };
                self.begin(&mut events, call);
            }
            Event::ToolCallArguments { index: of, delta } => {
                let at = self
                    .items
                    .iter()
                    .position(|item| matches!(item, Item::Call { index, .. } if index == of))
                    .ok_or_else(|| Error::Decode(format!("arguments of unknown tool call {of}")))?;
                self.add_arguments(&mut events, at, delta);
            }
            Event::Done(response) => self.finish(&mut events, response),
        }
        Ok(events)
    }
}
