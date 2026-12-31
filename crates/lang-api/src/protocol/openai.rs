use serde_json::{Value, json};

use super::openai_embed::OpenAiEmbed;
use super::{
    EmbedProtocol, Protocol, StreamDecoder, array, data_url, file_name, index, openai_effort, openai_rate_limit, string,
};
use crate::{
    Cache, Error, Event, FinishReason, Message, Part, RateLimit, Replay, Request, Response, Role, Source, Usage,
};

const NAME: &str = "openai-responses";

/// The OpenAI Responses API.
#[derive(Debug, Clone, Copy, Default)]
pub struct OpenAi;

impl Protocol for OpenAi {
    fn name(&self) -> &'static str {
        NAME
    }

    fn default_base_url(&self) -> &'static str {
        "https://api.openai.com/v1"
    }

    fn path(&self) -> &'static str {
        "/responses"
    }

    fn stream_decoder(&self) -> Box<dyn StreamDecoder> {
        Box::new(Decoder)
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
        let mut input = Vec::new();
        for message in &request.messages {
            encode_message(message, &mut input)?;
        }
        let mut body = json!({ "model": model, "input": input });
        if let Some(system) = &request.system {
            body["instructions"] = json!(system);
        }
        if let Some(max) = request.max_output_tokens {
            body["max_output_tokens"] = json!(max);
        }
        if let Some(temperature) = request.temperature {
            body["temperature"] = json!(temperature);
        }
        if let Some(schema) = &request.schema {
            body["text"] = json!({
                "format": { "type": "json_schema", "name": "response", "schema": schema, "strict": true },
            });
        }
        if let Some(effort) = request.effort {
            body["reasoning"] = json!({ "effort": openai_effort(effort) });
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
                        "strict": false,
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
        let status = string(&body, "status")?;
        if status == "failed" {
            return Err(Error::Api {
                status: 200,
                rate_limit: RateLimit::default(),
                body: body["error"].to_string(),
            });
        }

        let output = array(&body, "output")?;
        let mut content = Vec::new();
        let mut refused = false;
        for item in output {
            match item["type"].as_str() {
                Some("message") => {
                    for part in array(item, "content")? {
                        match part["type"].as_str() {
                            Some("output_text") => content.push(Part::Text(string(part, "text")?)),
                            Some("refusal") => {
                                refused = true;
                                content.push(Part::Text(string(part, "refusal")?));
                            }
                            _ => {}
                        }
                    }
                }
                Some("function_call") => content.push(Part::ToolCall {
                    id: string(item, "call_id")?,
                    name: string(item, "name")?,
                    arguments: string(item, "arguments")?,
                }),
                // Reasoning and built-in tool items stay in `replay` and `raw`.
                _ => {}
            }
        }

        let has_call = content.iter().any(|part| matches!(part, Part::ToolCall { .. }));
        let finish = match status.as_str() {
            "completed" if refused => FinishReason::Refusal,
            "completed" if has_call => FinishReason::ToolCalls,
            "completed" => FinishReason::Stop,
            "incomplete" => match body["incomplete_details"]["reason"].as_str() {
                Some("max_output_tokens") => FinishReason::Length,
                Some("content_filter") => FinishReason::Refusal,
                other => FinishReason::Other(other.unwrap_or("incomplete").to_owned()),
            },
            other => FinishReason::Other(other.to_owned()),
        };

        let usage = &body["usage"];
        let details = &usage["input_tokens_details"];
        Ok(Response {
            id: string(&body, "id")?,
            model: string(&body, "model")?,
            message: Message {
                role: Role::Assistant,
                content,
                replay: Some(Replay {
                    protocol: NAME.into(),
                    items: output.clone(),
                }),
            },
            finish,
            usage: Usage {
                input_tokens: usage["input_tokens"].as_u64().unwrap_or(0),
                output_tokens: usage["output_tokens"].as_u64().unwrap_or(0),
                cached_input_tokens: details["cached_tokens"].as_u64().unwrap_or(0),
                cache_write_tokens: details["cache_write_tokens"].as_u64().unwrap_or(0),
                cache_write_hour_tokens: details["cache_write_tokens_details"]["ttl_12h_tokens"]
                    .as_u64()
                    .unwrap_or(0),
            },
            rate_limit: RateLimit::default(),
            raw: body,
        })
    }
}

/// Needs no state: the final event carries the whole response.
struct Decoder;

impl StreamDecoder for Decoder {
    fn push(&mut self, mut data: Value) -> Result<Vec<Event>, Error> {
        Ok(match string(&data, "type")?.as_str() {
            "response.output_text.delta" | "response.refusal.delta" => {
                vec![Event::Text(string(&data, "delta")?)]
            }
            "response.output_item.added" if data["item"]["type"] == "function_call" => {
                vec![Event::ToolCallStart {
                    index: index(&data, "output_index")?,
                    id: string(&data["item"], "call_id")?,
                    name: string(&data["item"], "name")?,
                }]
            }
            "response.function_call_arguments.delta" => vec![Event::ToolCallArguments {
                index: index(&data, "output_index")?,
                delta: string(&data, "delta")?,
            }],
            "response.completed" | "response.incomplete" | "response.failed" => {
                let response = OpenAi.decode(data["response"].take())?;
                vec![Event::Done(Box::new(response))]
            }
            "error" => {
                return Err(Error::Api {
                    status: 200,
                    rate_limit: RateLimit::default(),
                    body: data.to_string(),
                });
            }
            _ => Vec::new(),
        })
    }
}

fn encode_message(message: &Message, input: &mut Vec<Value>) -> Result<(), Error> {
    if let Some(replay) = message.replay.as_ref().filter(|replay| replay.protocol == NAME) {
        input.extend(replay.items.iter().cloned());
        return Ok(());
    }
    // What the user shows and says together is one item.
    let mut content = Vec::new();
    let flush = |content: &mut Vec<Value>, input: &mut Vec<Value>| {
        if !content.is_empty() {
            input.push(json!({ "role": "user", "content": std::mem::take(content) }));
        }
    };
    for part in &message.content {
        let item = match (message.role, part) {
            (Role::User, Part::Text(text)) => {
                content.push(json!({ "type": "input_text", "text": text }));
                continue;
            }
            (Role::User, Part::Image(source)) => {
                let url = match source {
                    Source::Bytes { media_type, data } => data_url(media_type, data),
                    Source::Url { url, .. } => url.clone(),
                };
                content.push(json!({ "type": "input_image", "image_url": url }));
                continue;
            }
            (Role::User, Part::File { source, name }) => {
                content.push(match source {
                    Source::Bytes { media_type, data } => json!({
                        "type": "input_file",
                        "filename": file_name(name.as_deref(), media_type),
                        "file_data": data_url(media_type, data),
                    }),
                    Source::Url { url, .. } if name.is_none() => json!({ "type": "input_file", "file_url": url }),
                    Source::Url { .. } => return Err(Error::Unsupported("a name for a file URL".to_owned())),
                });
                continue;
            }
            (Role::Assistant, Part::Text(text)) => json!({ "role": "assistant", "content": text }),
            (Role::Assistant, Part::ToolCall { id, name, arguments }) => {
                json!({ "type": "function_call", "call_id": id, "name": name, "arguments": arguments })
            }
            (Role::User, Part::ToolResult { call_id, content, .. }) => {
                json!({ "type": "function_call_output", "call_id": call_id, "output": content })
            }
            (role, _) => return Err(Error::Unsupported(format!("that content in a {role:?} message"))),
        };
        flush(&mut content, input);
        input.push(item);
    }
    flush(&mut content, input);
    Ok(())
}
