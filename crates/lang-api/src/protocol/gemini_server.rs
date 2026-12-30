//! Google's `generateContent` format in reverse: what a server that speaks it needs.
//!
//! [`Gemini`](super::Gemini) speaks the newer Interactions API, so this is a format of its own.

use base64::Engine as _;
use serde_json::{Map, Value, json};

use super::reverse::{as_str, invalid, now, only, unsupported};
use super::{Incoming, ServerProtocol, StreamEncoder, array, string};
use crate::{Effort, Error, Event, FinishReason, Message, Part, Request, Response, Role, Source, Tool};

/// `models/{model}:generateContent`, which only a server uses: Google's SDKs send it from
/// `generate_content`.
///
/// The model and the choice to stream are in the URL there, not in the body.
/// [`decode_request`](ServerProtocol::decode_request) reads a `model` field that the server adds,
/// and the server sets [`Incoming::stream`] itself.
#[derive(Debug, Clone, Copy, Default)]
pub struct GenerateContent;

impl ServerProtocol for GenerateContent {
    fn format(&self) -> &'static str {
        "gemini-generate-content"
    }

    /// Thought parts and signatures in the history are left out: no provider here can use them.
    fn decode_request(&self, body: Value) -> Result<Incoming, Error> {
        let fields = camel(&body, "request")?;
        let mut request = Request::default();
        let mut untranslated = Map::new();
        let mut contents = None;
        for (key, value) in fields {
            match key.as_str() {
                "model" => request.model = as_str(&value, &key)?.to_owned(),
                "contents" => contents = Some(value),
                "systemInstruction" => request.system = decode_system(&value)?,
                "tools" => {
                    for tool in value.as_array().ok_or_else(|| invalid(&key))? {
                        decode_tools(tool, &mut request.tools)?;
                    }
                }
                "generationConfig" => decode_config(&value, &mut request, &mut untranslated)?,
                // These defaults say nothing.
                "toolConfig" if is_auto(&value)? => {}
                "safetySettings" if value.as_array().is_some_and(Vec::is_empty) => {}
                _ => {
                    untranslated.insert(key, value);
                }
            }
        }
        if request.model.is_empty() {
            return Err(Error::Decode("missing string field \"model\"".to_owned()));
        }
        let contents = contents.ok_or_else(|| Error::Decode("missing array field \"contents\"".to_owned()))?;
        let mut calls = Calls::default();
        request.messages = contents
            .as_array()
            .ok_or_else(|| invalid("contents"))?
            .iter()
            .map(|content| decode_content(content, &mut calls))
            .collect::<Result<_, _>>()?;
        Ok(Incoming {
            request,
            stream: false,
            include_usage: true,
            untranslated,
            verbatim: Map::new(),
        })
    }

    fn encode_response(&self, response: &Response) -> Result<Value, Error> {
        let parts = response
            .message
            .content
            .iter()
            .map(encode_part)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(reply(&response.id, &response.model, parts, Some(response)))
    }

    fn stream_encoder(&self, incoming: &Incoming) -> Box<dyn StreamEncoder> {
        Box::new(Encoder {
            id: format!("resp-{:x}", now().as_nanos()),
            model: incoming.request.model.clone(),
        })
    }
}

struct Encoder {
    id: String,
    model: String,
}

impl StreamEncoder for Encoder {
    /// Text goes on as it arrives. A call is one whole part here, so calls wait for the end.
    fn push(&mut self, event: &Event) -> Result<Vec<Value>, Error> {
        Ok(match event {
            Event::Text(text) => vec![reply(&self.id, &self.model, vec![json!({ "text": text })], None)],
            Event::ToolCallStart { .. } | Event::ToolCallArguments { .. } => Vec::new(),
            Event::Done(response) => {
                let calls = response
                    .message
                    .content
                    .iter()
                    .filter(|part| matches!(part, Part::ToolCall { .. }))
                    .map(encode_part)
                    .collect::<Result<_, _>>()?;
                vec![reply(&self.id, &response.model, calls, Some(response))]
            }
        })
    }
}

/// A whole reply, or one piece of a streamed one. Only the last piece has `done`.
fn reply(id: &str, model: &str, parts: Vec<Value>, done: Option<&Response>) -> Value {
    let mut candidate = json!({ "content": { "role": "model", "parts": parts }, "index": 0 });
    let mut body = json!({ "responseId": id, "modelVersion": model });
    if let Some(response) = done {
        candidate["finishReason"] = json!(match response.finish {
            FinishReason::Stop | FinishReason::ToolCalls => "STOP",
            FinishReason::Length => "MAX_TOKENS",
            FinishReason::Refusal => "SAFETY",
            FinishReason::Other(_) => "OTHER",
        });
        let usage = response.usage;
        body["usageMetadata"] = json!({
            "promptTokenCount": usage.input_tokens,
            "cachedContentTokenCount": usage.cached_input_tokens,
            "candidatesTokenCount": usage.output_tokens,
            "totalTokenCount": usage.input_tokens + usage.output_tokens,
        });
    }
    body["candidates"] = json!([candidate]);
    body
}

fn encode_part(part: &Part) -> Result<Value, Error> {
    Ok(match part {
        Part::Text(text) => json!({ "text": text }),
        Part::ToolCall { id, name, arguments } => {
            let args: Value =
                serde_json::from_str(arguments).map_err(|_| unsupported("tool arguments that are not JSON"))?;
            json!({ "functionCall": { "id": id, "name": name, "args": args } })
        }
        Part::Image(_) | Part::File { .. } | Part::ToolResult { .. } => {
            return Err(unsupported("that content in a reply"));
        }
    })
}

/// The fields of an object by their camelCase names; Google accepts `snake_case` ones too. Nulls
/// are left out. Only the object itself is renamed, since what is inside may be a caller's data.
fn camel(value: &Value, what: &str) -> Result<Map<String, Value>, Error> {
    let fields = value.as_object().ok_or_else(|| invalid(what))?;
    Ok(fields
        .iter()
        .filter(|(_, value)| !value.is_null())
        .map(|(key, value)| {
            let mut words = key.split('_');
            let mut name = words.next().unwrap_or_default().to_owned();
            for word in words {
                let mut letters = word.chars();
                name.extend(letters.next().map(|first| first.to_ascii_uppercase()));
                name.push_str(letters.as_str());
            }
            (name, value.clone())
        })
        .collect())
}

/// [`camel`], refusing any field but these.
fn object(value: &Value, known: &[&str], what: &str) -> Result<Value, Error> {
    let fields = Value::Object(camel(value, what)?);
    only(&fields, known, what)?;
    Ok(fields)
}

fn is_auto(config: &Value) -> Result<bool, Error> {
    let config = Value::Object(camel(config, "toolConfig")?);
    if config
        .as_object()
        .is_some_and(|fields| fields.keys().any(|key| key != "functionCallingConfig"))
    {
        return Ok(false);
    }
    let calling = &config["functionCallingConfig"];
    if calling.is_null() {
        return Ok(true);
    }
    let calling = Value::Object(camel(calling, "functionCallingConfig")?);
    Ok(calling
        .as_object()
        .is_some_and(|fields| fields.keys().all(|key| key == "mode"))
        && matches!(calling["mode"].as_str(), None | Some("AUTO" | "MODE_UNSPECIFIED")))
}

fn decode_system(system: &Value) -> Result<Option<String>, Error> {
    let system = object(system, &["role", "parts"], "systemInstruction")?;
    let texts = array(&system, "parts")?
        .iter()
        .map(|part| string(&object(part, &["text"], "a system part")?, "text"))
        .collect::<Result<Vec<_>, _>>()?;
    Ok((!texts.is_empty()).then(|| texts.join("\n\n")))
}

fn decode_tools(tool: &Value, tools: &mut Vec<Tool>) -> Result<(), Error> {
    let tool = object(tool, &["functionDeclarations"], "a tool")?;
    for declaration in array(&tool, "functionDeclarations")? {
        // What a function returns is described for the model's sake only, and has no place here.
        let declaration = object(
            declaration,
            &[
                "name",
                "description",
                "parameters",
                "parametersJsonSchema",
                "response",
                "responseJsonSchema",
                "behavior",
            ],
            "a function declaration",
        )?;
        if !matches!(
            declaration["behavior"].as_str(),
            None | Some("BLOCKING" | "UNSPECIFIED")
        ) {
            return Err(unsupported("a function that does not block"));
        }
        let parameters = match (&declaration["parametersJsonSchema"], &declaration["parameters"]) {
            (Value::Null, Value::Null) => json!({ "type": "object", "properties": {} }),
            (Value::Null, schema) => json_schema(schema, false),
            (schema, _) => schema.clone(),
        };
        tools.push(Tool {
            name: string(&declaration, "name")?,
            description: declaration["description"].as_str().unwrap_or_default().to_owned(),
            parameters,
        });
    }
    Ok(())
}

/// Turns Google's own schema form into JSON Schema. With `closed`, objects allow no other
/// properties, which structured output elsewhere requires and Google's form cannot say.
fn json_schema(schema: &Value, closed: bool) -> Value {
    let Value::Object(fields) = schema else {
        return schema.clone();
    };
    let mut result = Map::new();
    for (key, value) in fields {
        let value = match key.as_str() {
            "type" => value
                .as_str()
                .map_or_else(|| value.clone(), |name| json!(name.to_lowercase())),
            "properties" => match value {
                Value::Object(properties) => Value::Object(
                    properties
                        .iter()
                        .map(|(name, inner)| (name.clone(), json_schema(inner, closed)))
                        .collect(),
                ),
                other => other.clone(),
            },
            "items" => json_schema(value, closed),
            "anyOf" | "any_of" => value
                .as_array()
                .map(|all| all.iter().map(|inner| json_schema(inner, closed)).collect())
                .unwrap_or_else(|| value.clone()),
            // Only the order to write fields in.
            "propertyOrdering" | "property_ordering" | "nullable" => continue,
            // These counts arrive as strings.
            "minItems" | "maxItems" | "minLength" | "maxLength" | "minProperties" | "maxProperties" => value
                .as_str()
                .and_then(|count| count.parse::<u64>().ok())
                .map_or_else(|| value.clone(), |count| json!(count)),
            _ => value.clone(),
        };
        let key = if key == "any_of" { "anyOf" } else { key };
        result.insert(key.to_owned(), value);
    }
    if closed && result.contains_key("properties") {
        result.entry("additionalProperties").or_insert(json!(false));
    }
    if fields.get("nullable") == Some(&json!(true)) {
        return json!({ "anyOf": [result, { "type": "null" }] });
    }
    Value::Object(result)
}

fn decode_config(config: &Value, request: &mut Request, untranslated: &mut Map<String, Value>) -> Result<(), Error> {
    let mut json_reply = false;
    for (key, value) in camel(config, "generationConfig")? {
        match key.as_str() {
            "maxOutputTokens" => {
                let max = value.as_u64().and_then(|max| u32::try_from(max).ok());
                request.max_output_tokens = Some(max.ok_or_else(|| invalid(&key))?);
            }
            "temperature" => {
                #[allow(clippy::cast_possible_truncation)]
                let temperature = value.as_f64().ok_or_else(|| invalid(&key))? as f32;
                request.temperature = Some(temperature);
            }
            "responseMimeType" => match value.as_str() {
                Some("application/json") => json_reply = true,
                Some("text/plain") => {}
                _ => return Err(unsupported("that responseMimeType")),
            },
            "responseSchema" => request.schema = Some(json_schema(&value, true)),
            "responseJsonSchema" => request.schema = Some(value),
            "thinkingConfig" => request.effort = decode_thinking(&value)?,
            "candidateCount" if value == 1 => {}
            _ => {
                untranslated.insert(format!("generationConfig.{key}"), value);
            }
        }
    }
    if json_reply != request.schema.is_some() {
        return Err(unsupported(
            "a JSON reply without a schema, or a schema for another kind of reply",
        ));
    }
    Ok(())
}

fn decode_thinking(thinking: &Value) -> Result<Option<Effort>, Error> {
    let thinking = object(
        thinking,
        &["thinkingLevel", "thinkingBudget", "includeThoughts"],
        "thinkingConfig",
    )?;
    // Thoughts are never sent back, so asking for them cannot be met.
    if thinking["includeThoughts"] == true {
        return Err(unsupported("thoughts in the reply"));
    }
    Ok(
        match (thinking["thinkingLevel"].as_str(), thinking["thinkingBudget"].as_i64()) {
            (None | Some("THINKING_LEVEL_UNSPECIFIED"), None | Some(-1)) => None,
            (None, Some(0)) => Some(Effort::Off),
            (Some(level), None) => Some(match level.to_ascii_uppercase().as_str() {
                "MINIMAL" => Effort::Minimal,
                "LOW" => Effort::Low,
                "MEDIUM" => Effort::Medium,
                "HIGH" => Effort::High,
                "XHIGH" => Effort::XHigh,
                _ => return Err(invalid("thinkingLevel")),
            }),
            _ => return Err(unsupported("a thinking budget")),
        },
    )
}

/// Calls still waiting for their result. Google matches them by name when they have no id.
#[derive(Default)]
struct Calls {
    made: usize,
    open: Vec<(String, String)>,
}

impl Calls {
    fn open(&mut self, id: Option<&str>, name: &str) -> String {
        self.made += 1;
        let id = id.map_or_else(|| format!("call_{}", self.made), str::to_owned);
        self.open.push((id.clone(), name.to_owned()));
        id
    }

    fn close(&mut self, id: Option<&str>, name: &str) -> Result<String, Error> {
        let at = self
            .open
            .iter()
            .position(|(open, called)| id.map_or(called == name, |id| open == id));
        match (at, id) {
            (Some(at), _) => Ok(self.open.remove(at).0),
            (None, Some(id)) => Ok(id.to_owned()),
            (None, None) => Err(Error::Decode(format!("a result for {name:?}, which was not called"))),
        }
    }
}

fn decode_content(content: &Value, calls: &mut Calls) -> Result<Message, Error> {
    let content = object(content, &["role", "parts"], "a content")?;
    let role = match content["role"].as_str() {
        None | Some("user" | "function") => Role::User,
        Some("model") => Role::Assistant,
        Some(other) => return Err(unsupported(&format!("a {other:?} content"))),
    };
    let mut parts = Vec::new();
    for part in array(&content, "parts")? {
        let part = object(
            part,
            &[
                "text",
                "inlineData",
                "fileData",
                "functionCall",
                "functionResponse",
                "thought",
                "thoughtSignature",
            ],
            "a part",
        )?;
        if part["thought"] == true {
            continue;
        }
        if let Some(text) = part["text"].as_str() {
            parts.push(Part::Text(text.to_owned()));
        } else if !part["inlineData"].is_null() {
            let data = object(&part["inlineData"], &["mimeType", "data", "displayName"], "inlineData")?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(string(&data, "data")?)
                .map_err(|error| Error::Decode(format!("inlineData: {error}")))?;
            let media_type = string(&data, "mimeType")?;
            parts.push(media(Source::bytes(&media_type, bytes), &media_type, &data));
        } else if !part["fileData"].is_null() {
            let data = object(&part["fileData"], &["mimeType", "fileUri", "displayName"], "fileData")?;
            let media_type = data["mimeType"].as_str().map(str::to_owned);
            let source = Source::Url {
                url: string(&data, "fileUri")?,
                media_type: media_type.clone(),
            };
            parts.push(media(source, media_type.as_deref().unwrap_or_default(), &data));
        } else if !part["functionCall"].is_null() && role == Role::Assistant {
            let call = object(&part["functionCall"], &["id", "name", "args"], "a function call")?;
            let name = string(&call, "name")?;
            let arguments = match &call["args"] {
                Value::Null => "{}".to_owned(),
                args => args.to_string(),
            };
            parts.push(Part::ToolCall {
                id: calls.open(call["id"].as_str(), &name),
                name,
                arguments,
            });
        } else if !part["functionResponse"].is_null() && role == Role::User {
            let result = object(
                &part["functionResponse"],
                &["id", "name", "response"],
                "a function response",
            )?;
            let response = &result["response"];
            parts.push(Part::ToolResult {
                call_id: calls.close(result["id"].as_str(), &string(&result, "name")?)?,
                content: response.to_string(),
                // By Google's convention a failure is reported under "error".
                is_error: !response["error"].is_null() && response["output"].is_null(),
            });
        } else {
            return Err(unsupported(&format!("that part in a {role:?} content")));
        }
    }
    Ok(Message::new(role, parts))
}

fn media(source: Source, media_type: &str, data: &Value) -> Part {
    if media_type.starts_with("image/") {
        Part::Image(source)
    } else {
        Part::File {
            source,
            name: data["displayName"].as_str().map(str::to_owned),
        }
    }
}
