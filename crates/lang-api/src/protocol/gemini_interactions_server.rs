//! The Interactions codec in reverse: what a server that speaks it needs.

use base64::Engine as _;
use serde_json::{Value, json};

use super::gemini::NAME;
use super::reverse::{Turns, as_str, invalid, now, only, unsupported};
use super::{Gemini, Incoming, ServerProtocol, StreamEncoder, array, string};
use crate::{Cache, Effort, Error, Event, FinishReason, Part, Request, Response, Source, Tool};

impl ServerProtocol for Gemini {
    fn format(&self) -> &'static str {
        NAME
    }

    /// Thoughts are kept in [`Message::replay`](crate::Message::replay). Tools other than functions, their steps, and
    /// output other than text are refused.
    ///
    /// `generation_config` is in [`Incoming::untranslated`] too when it holds a setting that [`Request`] cannot, such
    /// as a seed.
    fn decode_request(&self, body: Value) -> Result<Incoming, Error> {
        let Value::Object(mut fields) = body else {
            return Err(Error::Decode("request is not an object".to_owned()));
        };
        // A null field is the same as an absent one.
        fields.retain(|_, value| !value.is_null());

        let mut incoming = Incoming::new(Request::default());
        incoming.include_usage = true;
        let request = &mut incoming.request;
        let (mut system, mut input) = (None, None);
        for (key, value) in fields {
            match key.as_str() {
                "model" => request.model = as_str(&value, &key)?.to_owned(),
                "system_instruction" => system = Some(as_str(&value, &key)?.to_owned()),
                "input" => input = Some(value),
                "stream" => incoming.stream = value.as_bool().ok_or_else(|| invalid(&key))?,
                "generation_config" => {
                    if decode_config(&value, request)? {
                        incoming.untranslated.insert(key, value);
                    }
                }
                "response_format" => {
                    if decode_format(&value, request)? {
                        incoming.untranslated.insert(key, value);
                    }
                }
                "tools" => {
                    let tools = value.as_array().ok_or_else(|| invalid(&key))?;
                    request.tools = tools.iter().map(decode_tool).collect::<Result<_, _>>()?;
                }
                "cache_control" if value == "off" || value == json!({ "mode": "off" }) => {
                    request.cache = Some(Cache::Off);
                }
                // Nothing a provider of another format has to be told.
                "store" if value == false => _ = incoming.verbatim.insert(key, value),
                "prompt_cache_key" => _ = incoming.verbatim.insert(key, value),
                // The defaults say nothing.
                "background" if value == false => {}
                "service_tier" if value == "standard" => {}
                _ => _ = incoming.untranslated.insert(key, value),
            }
        }
        if request.model.is_empty() {
            return Err(Error::Decode("missing string field \"model\"".to_owned()));
        }
        let input = input.ok_or_else(|| Error::Decode("missing field \"input\"".to_owned()))?;
        decode_input(&input, system, request)?;
        Ok(incoming)
    }

    fn encode_response(&self, response: &Response) -> Result<Value, Error> {
        let steps = match own_steps(response) {
            Some(steps) => steps.to_vec(),
            None => encode_steps(&response.message.content)?,
        };
        Ok(finished(&response.id, &time(now().as_secs()), response, steps))
    }

    /// A streamed reply carries text and tool calls as they arrive. The thoughts of a reply that came in this format are
    /// only in the steps of the last event.
    fn stream_encoder(&self, incoming: &Incoming) -> Box<dyn StreamEncoder> {
        Box::new(Encoder {
            id: format!("int_{:x}", now().as_nanos()),
            created: time(now().as_secs()),
            model: incoming.request.model.clone(),
            begun: false,
            steps: Vec::new(),
        })
    }
}

/// Steps in this format go back as they came, thoughts and all.
fn own_steps(response: &Response) -> Option<&[Value]> {
    let replay = response.message.replay.as_ref()?;
    (replay.protocol == NAME).then_some(&replay.items)
}

/// Says whether there is something in it that the request has no place for.
fn decode_config(config: &Value, request: &mut Request) -> Result<bool, Error> {
    let fields = config.as_object().ok_or_else(|| invalid("generation_config"))?;
    let mut more = false;
    for (key, value) in fields.iter().filter(|(_, value)| !value.is_null()) {
        match key.as_str() {
            "max_output_tokens" => {
                let max = value.as_u64().and_then(|max| u32::try_from(max).ok());
                request.max_output_tokens = Some(max.ok_or_else(|| invalid(key))?);
            }
            "temperature" => {
                #[allow(clippy::cast_possible_truncation)]
                let temperature = value.as_f64().ok_or_else(|| invalid(key))? as f32;
                request.temperature = Some(temperature);
            }
            "thinking_level" => {
                request.effort = Some(match as_str(value, key)? {
                    "minimal" => Effort::Minimal,
                    "low" => Effort::Low,
                    "medium" => Effort::Medium,
                    "high" => Effort::High,
                    "xhigh" => Effort::XHigh,
                    _ => return Err(invalid(key)),
                });
            }
            "tool_choice" if value == "auto" => {}
            // Other formats have no such choice: arguments are streamed if the provider does.
            "stream_function_call_arguments" => {}
            "seed" | "stop_sequences" | "tool_choice" | "thinking_summaries" | "top_p" => more = true,
            // Not passed on, since what an unknown setting does or costs cannot be told.
            _ => return Err(unsupported(&format!("{key:?} in generation_config"))),
        }
    }
    Ok(more)
}

/// Says whether there is something in it that the request has no place for.
fn decode_format(format: &Value, request: &mut Request) -> Result<bool, Error> {
    let format = match format {
        Value::Array(formats) => match formats.as_slice() {
            [] => return Ok(false),
            [format] => format,
            _ => return Err(unsupported("more than one response format")),
        },
        format => format,
    };
    // Pictures and sound have prices of their own.
    if format["type"] != "text" {
        return Err(unsupported("output other than text"));
    }
    only(format, &["type", "mime_type", "schema"], "response_format")?;
    match (&format["schema"], format["mime_type"].as_str()) {
        (Value::Null, None | Some("text/plain")) => Ok(false),
        // JSON of any shape.
        (Value::Null, Some(_)) => Ok(true),
        (schema @ Value::Object(_), None | Some("application/json")) => {
            request.schema = Some(schema.clone());
            Ok(false)
        }
        _ => Err(invalid("response_format")),
    }
}

fn decode_tool(tool: &Value) -> Result<Tool, Error> {
    // The provider's own tools can cost money and act on their own.
    if tool["type"] != "function" {
        return Err(unsupported("a tool that is not a function"));
    }
    only(tool, &["type", "name", "description", "parameters"], "a function tool")?;
    Ok(Tool {
        name: string(tool, "name")?,
        description: tool["description"].as_str().unwrap_or_default().to_owned(),
        parameters: match &tool["parameters"] {
            Value::Null => json!({ "type": "object", "properties": {} }),
            parameters => parameters.clone(),
        },
    })
}

/// The input is a text, a piece of content, or a list of either content or steps.
fn decode_input(input: &Value, instruction: Option<String>, request: &mut Request) -> Result<(), Error> {
    let mut system: Vec<String> = instruction.into_iter().collect();
    let mut turns = Turns::new(NAME);
    let one = std::slice::from_ref(input);
    let items = match input {
        Value::String(_) | Value::Object(_) => one,
        Value::Array(items) => items,
        _ => return Err(invalid("input")),
    };
    // Content without a step around it is all one message.
    let mut loose = Vec::new();
    for item in items {
        let kind = match item {
            Value::String(_) => "text",
            _ => item["type"]
                .as_str()
                .ok_or_else(|| Error::Decode("missing string field \"type\" in the input".to_owned()))?,
        };
        if matches!(kind, "text" | "image" | "document" | "audio" | "video") {
            loose.push(decode_part(item)?);
            continue;
        }
        if !loose.is_empty() {
            turns.user(std::mem::take(&mut loose));
        }
        match kind {
            "system_input" => {
                only(item, &["type", "content"], "a system step")?;
                if turns.have_begun() {
                    return Err(unsupported("a system step after the conversation has begun"));
                }
                system.push(texts(&item["content"])?.concat());
            }
            "user_input" => {
                only(item, &["type", "content"], "a user step")?;
                turns.user(match &item["content"] {
                    text @ Value::String(_) => vec![decode_part(text)?],
                    _ => array(item, "content")?
                        .iter()
                        .map(decode_part)
                        .collect::<Result<_, _>>()?,
                });
            }
            "model_output" => {
                only(item, &["type", "content"], "a model step")?;
                let texts = texts(&item["content"])?.into_iter();
                let content = texts.filter(|text| !text.is_empty()).map(Part::Text).collect();
                turns.assistant(item, content, false);
            }
            // Sent back from an earlier reply; only Google can use it.
            "thought" => turns.assistant(item, Vec::new(), true),
            "function_call" => {
                only(
                    item,
                    &["type", "id", "name", "arguments", "signature"],
                    "a function call",
                )?;
                let call = Part::ToolCall {
                    id: string(item, "id")?,
                    name: string(item, "name")?,
                    arguments: match &item["arguments"] {
                        Value::Null => "{}".to_owned(),
                        arguments @ Value::Object(_) => arguments.to_string(),
                        _ => return Err(invalid("arguments")),
                    },
                };
                turns.assistant(item, vec![call], !item["signature"].is_null());
            }
            "function_result" => {
                // The call says the name too.
                only(
                    item,
                    &["type", "call_id", "name", "result", "is_error"],
                    "a function result",
                )?;
                turns.result(Part::ToolResult {
                    call_id: string(item, "call_id")?,
                    content: match &item["result"] {
                        // Results are text elsewhere, so other JSON is written out.
                        result @ Value::Object(_) => result.to_string(),
                        result => texts(result)?.concat(),
                    },
                    is_error: match &item["is_error"] {
                        Value::Null => false,
                        is_error => is_error.as_bool().ok_or_else(|| invalid("is_error"))?,
                    },
                });
            }
            other => return Err(unsupported(&format!("a {other:?} step"))),
        }
    }
    if !loose.is_empty() {
        turns.user(loose);
    }
    request.messages = turns.finish();
    if !system.is_empty() {
        request.system = Some(system.join("\n\n"));
    }
    Ok(())
}

/// Content that may only be text: a string, or a list of text blocks.
fn texts(content: &Value) -> Result<Vec<String>, Error> {
    match content {
        Value::String(text) => Ok(vec![text.clone()]),
        Value::Array(blocks) => blocks
            .iter()
            .map(|block| {
                if block["type"] != "text" {
                    return Err(unsupported("content other than text there"));
                }
                // Annotations say where the text came from.
                only(block, &["type", "text", "annotations"], "a text block")?;
                string(block, "text")
            })
            .collect(),
        _ => Err(invalid("content")),
    }
}

fn decode_part(part: &Value) -> Result<Part, Error> {
    if let Value::String(text) = part {
        return Ok(Part::Text(text.clone()));
    }
    match string(part, "type")?.as_str() {
        "text" => {
            only(part, &["type", "text"], "a text block")?;
            Ok(Part::Text(string(part, "text")?))
        }
        "image" => Ok(Part::Image(decode_source(part, "an image block")?)),
        "document" => Ok(Part::File {
            source: decode_source(part, "a document block")?,
            name: None,
        }),
        other => Err(unsupported(&format!("a {other:?} block"))),
    }
}

fn decode_source(part: &Value, what: &str) -> Result<Source, Error> {
    only(part, &["type", "data", "uri", "mime_type"], what)?;
    match (&part["data"], &part["uri"]) {
        (Value::String(data), Value::Null) => {
            let data = base64::engine::general_purpose::STANDARD
                .decode(data)
                .map_err(|error| Error::Decode(format!("data of {what}: {error}")))?;
            Ok(Source::bytes(string(part, "mime_type")?, data))
        }
        (Value::Null, Value::String(uri)) => Ok(Source::Url {
            url: uri.clone(),
            media_type: part["mime_type"].as_str().map(str::to_owned),
        }),
        _ => Err(Error::Decode(format!("{what} needs one of data and uri"))),
    }
}

fn text_step(texts: &[&str]) -> Value {
    let content: Vec<Value> = texts
        .iter()
        .map(|text| json!({ "type": "text", "text": text }))
        .collect();
    json!({ "type": "model_output", "content": content })
}

fn call_step(id: &str, name: &str, arguments: &str) -> Value {
    let arguments = match arguments {
        "" => json!({}),
        // A reply that was cut off leaves them unfinished.
        text => serde_json::from_str(text).unwrap_or_else(|_| json!(text)),
    };
    json!({ "type": "function_call", "id": id, "name": name, "arguments": arguments })
}

fn encode_steps(content: &[Part]) -> Result<Vec<Value>, Error> {
    let mut steps = Vec::new();
    let mut said: Vec<&str> = Vec::new();
    for part in content {
        match part {
            Part::Text(text) => said.push(text),
            Part::ToolCall { id, name, arguments } => {
                if !said.is_empty() {
                    steps.push(text_step(&std::mem::take(&mut said)));
                }
                steps.push(call_step(id, name, arguments));
            }
            Part::Image(_) | Part::File { .. } | Part::ToolResult { .. } => {
                return Err(unsupported("that content in a reply"));
            }
        }
    }
    if !said.is_empty() {
        steps.push(text_step(&said));
    }
    Ok(steps)
}

/// What is known of a reply from its start.
fn body(id: &str, created: &str, model: &str, status: &str) -> Value {
    json!({
        "id": id,
        "object": "interaction",
        "model": model,
        "status": status,
        "created": created,
        "updated": time(now().as_secs()),
    })
}

fn finished(id: &str, created: &str, response: &Response, steps: Vec<Value>) -> Value {
    let error = |code: &str, message: &str| Some(json!([{ "code": code, "message": message }]));
    let (status, errors) = match &response.finish {
        FinishReason::Stop => ("completed", None),
        FinishReason::ToolCalls => ("requires_action", None),
        FinishReason::Length => ("incomplete", None),
        FinishReason::Refusal => ("incomplete", error("content_blocked", "the reply was withheld")),
        FinishReason::Other(other) => match other.as_str() {
            "cancelled" => ("cancelled", None),
            "requires_continuation" => ("requires_continuation", None),
            other => ("incomplete", error(other, "the reply ended early")),
        },
    };
    let mut body = body(id, created, &response.model, status);
    body["steps"] = Value::Array(steps);
    if let Some(errors) = errors {
        body["errors"] = errors;
    }
    let usage = response.usage;
    // Known only for a reply that came in this format.
    let thought = response.raw["usage"]["total_thought_tokens"].as_u64().unwrap_or(0);
    body["usage"] = json!({
        "total_input_tokens": usage.input_tokens,
        "total_cached_tokens": usage.cached_input_tokens,
        "total_output_tokens": usage.output_tokens.saturating_sub(thought),
        "total_thought_tokens": thought,
        "total_tokens": usage.input_tokens + usage.output_tokens,
    });
    body
}

/// Seconds since 1970 as `2026-01-31T12:00:00Z`. The arithmetic is Howard Hinnant's `civil_from_days`, whose years
/// begin in March.
fn time(seconds: u64) -> String {
    let z = seconds / 86_400 + 719_468;
    let of_era = z % 146_097;
    let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let from_march = (5 * of_year + 2) / 153;
    let day = of_year - (153 * from_march + 2) / 5 + 1;
    let month = if from_march < 10 {
        from_march + 3
    } else {
        from_march - 9
    };
    let year = z / 146_097 * 400 + year_of_era + u64::from(month <= 2);
    let (hour, minute, second) = (seconds / 3600 % 24, seconds / 60 % 60, seconds % 60);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

enum Step {
    Text(String),
    Call {
        /// The event index of the call.
        index: usize,
        id: String,
        name: String,
        arguments: String,
    },
}

impl Step {
    fn whole(&self) -> Value {
        match self {
            Self::Text(text) => text_step(&[text]),
            Self::Call {
                id, name, arguments, ..
            } => call_step(id, name, arguments),
        }
    }
}

/// The events of one reply. The reply's own id and model come only at the end, so the id is made up here, and the model
/// is the one asked for until then.
struct Encoder {
    id: String,
    created: String,
    model: String,
    begun: bool,
    /// The steps so far. Text ends when something else begins, and calls when the reply does, since their arguments can
    /// take turns.
    steps: Vec<Step>,
}

impl Encoder {
    fn begin(&mut self, events: &mut Vec<Value>, step: Step) {
        self.end_text(events);
        let start = match &step {
            Step::Text(_) => json!({ "type": "model_output" }),
            Step::Call { .. } => step.whole(),
        };
        events.push(json!({ "event_type": "step.start", "index": self.steps.len(), "step": start }));
        self.steps.push(step);
    }

    fn end_text(&self, events: &mut Vec<Value>) {
        if let Some(Step::Text(_)) = self.steps.last() {
            events.push(json!({ "event_type": "step.stop", "index": self.steps.len() - 1 }));
        }
    }

    fn add_arguments(&mut self, events: &mut Vec<Value>, at: usize, more: &str) {
        if let Step::Call { arguments, .. } = &mut self.steps[at] {
            arguments.push_str(more);
        }
        let delta = json!({ "type": "arguments_delta", "arguments": more });
        events.push(json!({ "event_type": "step.delta", "index": at, "delta": delta }));
    }

    fn finish(&mut self, events: &mut Vec<Value>, response: &Response) {
        self.end_text(events);
        let mut whole = response.message.content.iter().filter_map(|part| match part {
            Part::ToolCall { arguments, .. } => Some(arguments),
            _ => None,
        });
        for at in 0..self.steps.len() {
            let Step::Call { arguments, .. } = &self.steps[at] else {
                continue;
            };
            // Arguments that never arrived in pieces still have to be sent.
            let missing = whole.next().filter(|_| arguments.is_empty());
            if let Some(missing) = missing.filter(|missing| !missing.is_empty()) {
                self.add_arguments(events, at, missing);
            }
            events.push(json!({ "event_type": "step.stop", "index": at }));
        }
        let steps = match own_steps(response) {
            Some(steps) => steps.to_vec(),
            None => self.steps.iter().map(Step::whole).collect(),
        };
        let interaction = finished(&self.id, &self.created, response, steps);
        events.push(json!({ "event_type": "interaction.completed", "interaction": interaction }));
    }
}

impl StreamEncoder for Encoder {
    fn push(&mut self, event: &Event) -> Result<Vec<Value>, Error> {
        let mut events = Vec::new();
        if !std::mem::replace(&mut self.begun, true) {
            let begun = body(&self.id, &self.created, &self.model, "in_progress");
            events.push(json!({ "event_type": "interaction.created", "interaction": begun }));
        }
        match event {
            Event::Text(text) => {
                if !matches!(self.steps.last(), Some(Step::Text(_))) {
                    self.begin(&mut events, Step::Text(String::new()));
                }
                if let Some(Step::Text(whole)) = self.steps.last_mut() {
                    whole.push_str(text);
                }
                let delta = json!({ "type": "text", "text": text });
                events.push(json!({ "event_type": "step.delta", "index": self.steps.len() - 1, "delta": delta }));
            }
            Event::ToolCallStart { index, id, name } => {
                let call = Step::Call {
                    index: *index,
                    id: id.clone(),
                    name: name.clone(),
                    arguments: String::new(),
                };
                self.begin(&mut events, call);
            }
            Event::ToolCallArguments { index: of, delta } => {
                let at = self
                    .steps
                    .iter()
                    .position(|step| matches!(step, Step::Call { index, .. } if index == of))
                    .ok_or_else(|| Error::Decode(format!("arguments of unknown tool call {of}")))?;
                self.add_arguments(&mut events, at, delta);
            }
            Event::Done(response) => self.finish(&mut events, response),
        }
        Ok(events)
    }
}

#[cfg(test)]
mod tests {
    use super::time;

    #[test]
    fn times_follow_the_calendar() {
        assert_eq!(time(0), "1970-01-01T00:00:00Z");
        assert_eq!(time(951_782_399), "2000-02-28T23:59:59Z");
        assert_eq!(time(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(time(1_798_761_599), "2026-12-31T23:59:59Z");
    }
}
