use serde_json::{Value, json};

use super::{Protocol, array, string};
use crate::{Error, FinishReason, Message, Part, Replay, Request, Response, Role, Usage};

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
        if let Some(system) = &request.system {
            body["system"] = json!(system);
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
        let blocks = array(&body, "content")?;
        let mut content = Vec::new();
        for block in blocks {
            match block["type"].as_str() {
                Some("text") => content.push(Part::Text(string(block, "text")?)),
                Some("tool_use") => content.push(Part::ToolCall {
                    id: string(block, "id")?,
                    name: string(block, "name")?,
                    arguments: block["input"].to_string(),
                }),
                // Thinking and server tool blocks stay in `replay` and `raw`.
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
        Ok(Response {
            id: string(&body, "id")?,
            model: string(&body, "model")?,
            message: Message {
                role: Role::Assistant,
                content,
                replay: Some(Replay {
                    protocol: NAME,
                    items: blocks.clone(),
                }),
            },
            finish,
            usage: Usage {
                input_tokens: tokens("input_tokens") + tokens("cache_creation_input_tokens") + cached,
                output_tokens: tokens("output_tokens"),
                cached_input_tokens: cached,
            },
            raw: body,
        })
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
