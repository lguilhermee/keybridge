use std::collections::{HashMap, HashSet};

use axum::http::HeaderMap;
use base64::Engine;
use serde_json::{json, Value};

use crate::{
    model::{
        ContentPart, ModelLatency, ModelRequest, ModelSpec, ProjectedContent, ProjectedMessage,
        PromptSpec, ProtocolType, ReasoningSpec, Role, ToolCallContent, ToolDefinition,
        ToolResultContent,
    },
    Error, Result,
};

#[derive(Clone, Copy, Debug)]
pub(super) enum ApiProtocol {
    Chat,
    Responses,
    Messages,
}

impl ApiProtocol {
    pub(super) fn protocol_type(self) -> ProtocolType {
        match self {
            Self::Chat => ProtocolType::OpenAiChat,
            Self::Responses => ProtocolType::OpenAiResponses,
            Self::Messages => ProtocolType::Anthropic,
        }
    }
}

/// Maps flat function tool names exposed to upstream models back to Codex Responses items
/// (namespaced function calls, client-side `tool_search_call`, and freeform `custom_tool_call`).
#[derive(Clone, Debug, Default)]
pub(super) struct ResponsesToolMap {
    pub namespaced: HashMap<String, (String, String)>,
    pub tool_search_enabled: bool,
    pub custom_tools: HashSet<String>,
}

pub(super) struct ParsedRequest {
    pub public_model_id: String,
    pub request: ModelRequest,
    pub stream: bool,
    pub responses_tools: ResponsesToolMap,
}

/// True when a Responses request uses Codex tool extensions (`tool_search`, `namespace`,
/// `custom`, or `defer_loading`) that third-party `/v1/responses` relays cannot parse raw.
pub(super) fn uses_codex_tool_extensions(body: &Value) -> bool {
    let tools_have_ext = body
        .get("tools")
        .and_then(Value::as_array)
        .is_some_and(|tools| {
            tools.iter().any(|tool| {
                matches!(
                    tool.get("type").and_then(Value::as_str),
                    Some("tool_search" | "namespace" | "custom")
                ) || tool.get("defer_loading").and_then(Value::as_bool) == Some(true)
            })
        });
    if tools_have_ext {
        return true;
    }
    body.get("input")
        .and_then(Value::as_array)
        .is_some_and(|items| {
            items.iter().any(|item| {
                matches!(
                    item.get("type").and_then(Value::as_str),
                    Some(
                        "tool_search_call"
                            | "tool_search_output"
                            | "custom_tool_call"
                            | "custom_tool_call_output"
                    )
                ) || item
                    .get("namespace")
                    .and_then(Value::as_str)
                    .is_some_and(|ns| !ns.is_empty())
            })
        })
}

pub(super) fn parse(protocol: ApiProtocol, body: &Value) -> Result<ParsedRequest> {
    let public_model_id = required_string(body, "model")?.to_owned();
    let stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
    let mut prompt = PromptSpec {
        instructions: String::new(),
        tools: Vec::new(),
    };
    let mut history = Vec::new();
    let mut model = ModelSpec::new(&public_model_id);
    let mut responses_tools = ResponsesToolMap::default();
    match protocol {
        ApiProtocol::Chat => {
            parse_chat_messages(body.get("messages"), &mut prompt, &mut history)?;
            parse_tools(body.get("tools"), protocol, &mut prompt)?;
            model.max_output_tokens = body
                .get("max_completion_tokens")
                .or_else(|| body.get("max_tokens"))
                .and_then(Value::as_u64);
        }
        ApiProtocol::Responses => {
            prompt.instructions = body
                .get("instructions")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            // Register declared tools first so top-level tool order stays cache-stable,
            // then append dynamically discovered tools from `tool_search_output` items.
            parse_responses_tools(body.get("tools"), &mut prompt, &mut responses_tools)?;
            match body.get("input") {
                Some(Value::String(text)) => history.push(text_message(0, Role::User, text)),
                Some(input) => {
                    parse_responses_input(input, &mut prompt, &mut history, &mut responses_tools)?
                }
                None => return Err(Error::Protocol("input is required".into())),
            }
            model.max_output_tokens = body.get("max_output_tokens").and_then(Value::as_u64);
        }
        ApiProtocol::Messages => {
            prompt.instructions = text_content(body.get("system")).unwrap_or_default();
            parse_anthropic_messages(body.get("messages"), &mut prompt, &mut history)?;
            parse_tools(body.get("tools"), protocol, &mut prompt)?;
            model.max_output_tokens = body.get("max_tokens").and_then(Value::as_u64);
        }
    }
    apply_selected_settings(protocol, body, &mut model);

    if history.is_empty() {
        return Err(Error::Protocol(
            "at least one input message is required".into(),
        ));
    }
    Ok(ParsedRequest {
        public_model_id,
        request: ModelRequest {
            prompt,
            model,
            history,
        },
        stream,
        responses_tools,
    })
}

/// Extracts a stable per-session identifier from caller headers or body so multi-turn
/// external API requests (Claude Code, Codex, Antigravity, OpenAI clients) preserve upstream prefix caching.
pub(super) fn session_id(headers: &HeaderMap, body: &Value) -> Option<String> {
    let from_body = body
        .get("prompt_cache_key")
        .or_else(|| body.pointer("/metadata/user_id"))
        .or_else(|| body.get("user"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if let Some(value) = from_body {
        return Some(value.to_owned());
    }
    for name in [
        "x-claude-code-session-id",
        "session-id",
        "thread-id",
        "x-goog-ext-525006001-bin",
    ] {
        if let Some(value) = headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            return Some(value.to_owned());
        }
    }
    None
}

pub(super) fn explicit_latency(protocol: ApiProtocol, body: &Value) -> Option<ModelLatency> {
    if let Some(tier) = body
        .get("service_tier")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|tier| !tier.is_empty())
    {
        match tier.to_ascii_lowercase().as_str() {
            "priority" | "fast" => return Some(ModelLatency::Fast),
            "standard" | "default" | "flex" | "auto" => return Some(ModelLatency::Standard),
            _ => {}
        }
    }
    if matches!(protocol, ApiProtocol::Messages) {
        if let Some(speed) = body
            .get("speed")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|speed| !speed.is_empty())
        {
            match speed.to_ascii_lowercase().as_str() {
                "fast" => return Some(ModelLatency::Fast),
                "standard" | "normal" => return Some(ModelLatency::Standard),
                _ => {}
            }
        }
    }
    None
}

/// Reasoning effort and Fast tier a caller picks per request: Chat `reasoning_effort` (or
/// `extra_body.google.thinking_config`), Responses `reasoning.effort`, Messages
/// `output_config.effort` / `thinking`, OpenAI `service_tier: "priority"`, and Anthropic
/// `speed: "fast"` / `service_tier: "priority"`.
fn apply_selected_settings(protocol: ApiProtocol, body: &Value, model: &mut ModelSpec) {
    let effort = match protocol {
        ApiProtocol::Chat => body
            .pointer("/extra_body/google/thinking_config/thinking_level")
            .or_else(|| body.get("reasoning_effort")),
        ApiProtocol::Responses => body
            .get("reasoning")
            .and_then(|reasoning| reasoning.get("effort")),
        ApiProtocol::Messages => body
            .get("output_config")
            .and_then(|config| config.get("effort")),
    }
    .and_then(Value::as_str)
    .map(str::trim)
    .filter(|effort| !effort.is_empty() && !effort.eq_ignore_ascii_case("none"));
    if let Some(effort) = effort {
        let normalized = match effort.to_ascii_lowercase().as_str() {
            "extra_high" | "extra" => "xhigh".to_owned(),
            other => other.to_owned(),
        };
        model.reasoning = ReasoningSpec {
            enabled: true,
            effort: Some(normalized),
        };
    }
    if matches!(protocol, ApiProtocol::Chat) && !model.reasoning.enabled {
        let include_thoughts = body
            .pointer("/extra_body/google/thinking_config/include_thoughts")
            .and_then(Value::as_bool);
        let budget = body
            .pointer("/extra_body/google/thinking_config/thinking_budget")
            .and_then(Value::as_i64);
        if include_thoughts == Some(true) || budget.is_some_and(|tokens| tokens > 0) {
            model.reasoning.enabled = true;
        }
    }
    if matches!(protocol, ApiProtocol::Messages) {
        match body
            .pointer("/thinking/type")
            .and_then(Value::as_str)
            .map(str::trim)
        {
            Some("adaptive" | "enabled") => {
                model.reasoning.enabled = true;
            }
            Some("disabled") => {
                model.reasoning = ReasoningSpec::default();
            }
            _ => {}
        }
    }
    if let Some(latency) = explicit_latency(protocol, body) {
        model.latency = latency;
    }
}

fn required_string<'a>(value: &'a Value, field: &str) -> Result<&'a str> {
    value
        .get(field)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| Error::Protocol(format!("{field} is required")))
}

fn text_message(index: usize, role: Role, text: &str) -> ProjectedMessage {
    ProjectedMessage {
        message_id: format!("external:{index}"),
        role,
        content: ProjectedContent::Parts(vec![ContentPart::Text { text: text.into() }]),
    }
}

fn text_content(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => Some(text.clone()),
        Value::Array(parts) => Some(
            parts
                .iter()
                .filter_map(|part| {
                    part.as_str()
                        .or_else(|| part.get("text").and_then(Value::as_str))
                })
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        _ => None,
    }
}

fn parse_parts(value: Option<&Value>) -> Result<Vec<ContentPart>> {
    let value = value.ok_or_else(|| Error::Protocol("message content is required".into()))?;
    if let Some(text) = value.as_str() {
        return Ok(vec![ContentPart::Text { text: text.into() }]);
    }
    let array = value
        .as_array()
        .ok_or_else(|| Error::Protocol("message content must be text or an array".into()))?;
    array
        .iter()
        .map(|part| {
            let kind = part.get("type").and_then(Value::as_str).unwrap_or("text");
            match kind {
                "text" | "input_text" | "output_text" => Ok(ContentPart::Text {
                    text: part
                        .get("text")
                        .and_then(Value::as_str)
                        .ok_or_else(|| Error::Protocol("text is required".into()))?
                        .into(),
                }),
                "image_url" | "input_image" | "image" => {
                    let url = part
                        .pointer("/image_url/url")
                        .or_else(|| part.get("image_url"))
                        .or_else(|| part.pointer("/source/data"))
                        .and_then(Value::as_str)
                        .ok_or_else(|| Error::Protocol("image data URL is required".into()))?;
                    let data_url = if url.starts_with("data:") {
                        url.to_owned()
                    } else if let Some(mime) =
                        part.pointer("/source/media_type").and_then(Value::as_str)
                    {
                        format!("data:{mime};base64,{url}")
                    } else {
                        return Err(Error::Protocol(
                            "only base64 image data URLs are supported".into(),
                        ));
                    };
                    let (prefix, encoded) = data_url
                        .split_once(',')
                        .ok_or_else(|| Error::Protocol("invalid image data URL".into()))?;
                    let mime_type = prefix
                        .strip_prefix("data:")
                        .and_then(|prefix| prefix.strip_suffix(";base64"))
                        .ok_or_else(|| Error::Protocol("invalid image data URL".into()))?;
                    let data = base64::engine::general_purpose::STANDARD
                        .decode(encoded)
                        .map_err(|_| Error::Protocol("invalid base64 image".into()))?;
                    Ok(ContentPart::Image {
                        mime_type: mime_type.into(),
                        data,
                    })
                }
                _ => Err(Error::Protocol(format!("unsupported content type: {kind}"))),
            }
        })
        .collect()
}

fn parse_chat_messages(
    value: Option<&Value>,
    prompt: &mut PromptSpec,
    history: &mut Vec<ProjectedMessage>,
) -> Result<()> {
    let messages = value
        .and_then(Value::as_array)
        .ok_or_else(|| Error::Protocol("messages must be an array".into()))?;
    for (index, message) in messages.iter().enumerate() {
        let role = required_string(message, "role")?;
        match role {
            "system" | "developer" => {
                let text = text_content(message.get("content"))
                    .ok_or_else(|| Error::Protocol("system content must be text".into()))?;
                if history.is_empty() {
                    if !prompt.instructions.is_empty() {
                        prompt.instructions.push('\n');
                    }
                    prompt.instructions.push_str(&text);
                } else if !text.is_empty() {
                    history.push(text_message(index, Role::User, &text));
                }
            }
            "user" => history.push(ProjectedMessage {
                message_id: format!("external:{index}"),
                role: Role::User,
                content: ProjectedContent::Parts(parse_parts(message.get("content"))?),
            }),
            "assistant" => {
                let text = text_content(message.get("content")).unwrap_or_default();
                let thinking = message
                    .get("reasoning_content")
                    .or_else(|| message.get("reasoning"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let calls = message
                    .get("tool_calls")
                    .and_then(Value::as_array)
                    .map(|calls| {
                        calls
                            .iter()
                            .enumerate()
                            .map(|(index, call)| {
                                let function = call.get("function").ok_or_else(|| {
                                    Error::Protocol("tool function is required".into())
                                })?;
                                let arguments = function
                                    .get("arguments")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default();
                                let arguments = if arguments.trim().is_empty() {
                                    Value::Object(Default::default())
                                } else {
                                    serde_json::from_str(arguments)?
                                };
                                Ok(ToolCallContent {
                                    index,
                                    call_id: required_string(call, "id")?.into(),
                                    name: required_string(function, "name")?.into(),
                                    arguments,
                                })
                            })
                            .collect::<Result<Vec<_>>>()
                    })
                    .transpose()?
                    .unwrap_or_default();
                history.push(ProjectedMessage {
                    message_id: format!("external:{index}"),
                    role: Role::Assistant,
                    content: ProjectedContent::Assistant {
                        text,
                        thinking,
                        replay_state: None,
                        calls,
                    },
                });
            }
            "tool" => {
                let content_value = message.get("content");
                let provider_parts = parse_parts(content_value)
                    .ok()
                    .filter(|parts| {
                        parts
                            .iter()
                            .any(|part| matches!(part, ContentPart::Image { .. }))
                    })
                    .unwrap_or_default();
                history.push(ProjectedMessage {
                    message_id: format!("external:{index}"),
                    role: Role::Tool,
                    content: ProjectedContent::ToolResult(ToolResultContent {
                        call_id: required_string(message, "tool_call_id")?.into(),
                        name: message
                            .get("name")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                            .or_else(|| {
                                tool_name(
                                    history,
                                    message
                                        .get("tool_call_id")
                                        .and_then(Value::as_str)
                                        .unwrap_or_default(),
                                )
                            })
                            .unwrap_or_else(|| "tool".into()),
                        content: text_content(content_value).unwrap_or_default(),
                        is_error: false,
                        image: None,
                        provider_parts,
                    }),
                });
            }
            _ => return Err(Error::Protocol(format!("unsupported role: {role}"))),
        }
    }
    Ok(())
}

fn append_assistant_tool_call(
    history: &mut Vec<ProjectedMessage>,
    index: usize,
    call_id: String,
    name: String,
    arguments: Value,
) {
    if let Some(ProjectedMessage {
        content: ProjectedContent::Assistant { calls, .. },
        ..
    }) = history.last_mut()
    {
        calls.push(ToolCallContent {
            index: calls.len(),
            call_id,
            name,
            arguments,
        });
    } else {
        history.push(ProjectedMessage {
            message_id: format!("external:{index}"),
            role: Role::Assistant,
            content: ProjectedContent::Assistant {
                text: String::new(),
                thinking: String::new(),
                replay_state: None,
                calls: vec![ToolCallContent {
                    index: 0,
                    call_id,
                    name,
                    arguments,
                }],
            },
        });
    }
}

fn parse_responses_input(
    value: &Value,
    prompt: &mut PromptSpec,
    history: &mut Vec<ProjectedMessage>,
    responses_tools: &mut ResponsesToolMap,
) -> Result<()> {
    let items = value
        .as_array()
        .ok_or_else(|| Error::Protocol("input must be text or an array".into()))?;
    for (index, item) in items.iter().enumerate() {
        match item
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("message")
        {
            "function_call_output" | "custom_tool_call_output" => {
                let call_id = required_string(item, "call_id")?;
                let output = item.get("output");
                // An array output can carry images, such as a screenshot the tool returned.
                let provider_parts = parse_parts(output)
                    .ok()
                    .filter(|parts| {
                        parts
                            .iter()
                            .any(|part| matches!(part, ContentPart::Image { .. }))
                    })
                    .unwrap_or_default();
                history.push(ProjectedMessage {
                    message_id: format!("external:{index}"),
                    role: Role::Tool,
                    content: ProjectedContent::ToolResult(ToolResultContent {
                        call_id: call_id.into(),
                        name: tool_name(history, call_id).unwrap_or_else(|| "tool".into()),
                        content: text_content(output).unwrap_or_default(),
                        is_error: false,
                        image: None,
                        provider_parts,
                    }),
                });
            }
            "function_call" => {
                let name = required_string(item, "name")?;
                let name = match item.get("namespace").and_then(Value::as_str) {
                    Some(namespace) if !namespace.is_empty() => flat_tool_name(namespace, name),
                    _ => name.to_owned(),
                };
                let arguments = item
                    .get("arguments")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let arguments = if arguments.trim().is_empty() {
                    Value::Object(Default::default())
                } else {
                    serde_json::from_str(arguments)?
                };
                let call_id = required_string(item, "call_id")?.to_owned();
                append_assistant_tool_call(history, index, call_id, name, arguments);
            }
            "tool_search_call" => {
                let call_id = required_string(item, "call_id")?.to_owned();
                let arguments = match item.get("arguments") {
                    Some(Value::String(text)) if !text.trim().is_empty() => {
                        serde_json::from_str(text)
                            .unwrap_or_else(|_| Value::Object(Default::default()))
                    }
                    Some(Value::Object(_)) => item["arguments"].clone(),
                    _ => Value::Object(Default::default()),
                };
                append_assistant_tool_call(
                    history,
                    index,
                    call_id,
                    "tool_search".into(),
                    arguments,
                );
            }
            "tool_search_output" => {
                let call_id = required_string(item, "call_id")?;
                let loaded = match item.get("tools").and_then(Value::as_array) {
                    Some(tools) => register_responses_tools(tools, false, prompt, responses_tools)?,
                    None => Vec::new(),
                };
                let content = if loaded.is_empty() {
                    "No matching tools found.".to_owned()
                } else {
                    json!({ "loaded_tools": loaded }).to_string()
                };
                history.push(ProjectedMessage {
                    message_id: format!("external:{index}"),
                    role: Role::Tool,
                    content: ProjectedContent::ToolResult(ToolResultContent {
                        call_id: call_id.into(),
                        name: "tool_search".into(),
                        content,
                        is_error: false,
                        image: None,
                        provider_parts: Vec::new(),
                    }),
                });
            }
            "custom_tool_call" => {
                let name = required_string(item, "name")?.to_owned();
                let call_id = required_string(item, "call_id")?.to_owned();
                let input = item
                    .get("input")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                append_assistant_tool_call(
                    history,
                    index,
                    call_id,
                    name,
                    json!({ "input": input }),
                );
            }
            "message" => {
                let role = item.get("role").and_then(Value::as_str).unwrap_or("user");
                match role {
                    // Leading system and developer messages are the caller's instructions.
                    "system" | "developer" if history.is_empty() => {
                        let text = text_content(item.get("content"))
                            .ok_or_else(|| Error::Protocol("system content must be text".into()))?;
                        if !prompt.instructions.is_empty() {
                            prompt.instructions.push_str("\n\n");
                        }
                        prompt.instructions.push_str(&text);
                    }
                    "user" | "system" | "developer" => history.push(ProjectedMessage {
                        message_id: format!("external:{index}"),
                        role: Role::User,
                        content: ProjectedContent::Parts(parse_parts(item.get("content"))?),
                    }),
                    "assistant" => history.push(ProjectedMessage {
                        message_id: format!("external:{index}"),
                        role: Role::Assistant,
                        content: ProjectedContent::Assistant {
                            text: text_content(item.get("content")).unwrap_or_default(),
                            thinking: String::new(),
                            replay_state: None,
                            calls: Vec::new(),
                        },
                    }),
                    _ => return Err(Error::Protocol(format!("unsupported role: {role}"))),
                }
            }
            // Reasoning, hosted tool calls, and compaction items are private to the model
            // that produced them; another model cannot replay them.
            _ => {}
        }
    }
    Ok(())
}

fn parse_anthropic_messages(
    value: Option<&Value>,
    prompt: &mut PromptSpec,
    history: &mut Vec<ProjectedMessage>,
) -> Result<()> {
    let messages = value
        .and_then(Value::as_array)
        .ok_or_else(|| Error::Protocol("messages must be an array".into()))?;
    for (index, message) in messages.iter().enumerate() {
        let role = required_string(message, "role")?;
        let content = message
            .get("content")
            .ok_or_else(|| Error::Protocol("content is required".into()))?;
        if role == "system" {
            let text = text_content(Some(content))
                .ok_or_else(|| Error::Protocol("system content must be text".into()))?;
            if !prompt.instructions.is_empty() {
                prompt.instructions.push_str("\n\n");
            }
            prompt.instructions.push_str(&text);
            continue;
        }
        if let Some(blocks) = content.as_array() {
            let mut text_parts = Vec::new();
            let mut thinking = String::new();
            let mut calls = Vec::new();
            for (block_index, block) in blocks.iter().enumerate() {
                match block.get("type").and_then(Value::as_str) {
                    Some("thinking") => {
                        if let Some(text) = block.get("thinking").and_then(Value::as_str) {
                            if !thinking.is_empty() && !text.is_empty() {
                                thinking.push('\n');
                            }
                            thinking.push_str(text);
                        }
                    }
                    Some("redacted_thinking") => {}
                    Some("tool_use") => calls.push(ToolCallContent {
                        index: calls.len(),
                        call_id: required_string(block, "id")?.into(),
                        name: required_string(block, "name")?.into(),
                        arguments: block
                            .get("input")
                            .cloned()
                            .unwrap_or(Value::Object(Default::default())),
                    }),
                    Some("tool_result") => {
                        if role != "user" {
                            return Err(Error::Protocol(
                                "tool_result must be in a user message".into(),
                            ));
                        }
                        if !text_parts.is_empty() {
                            history.push(ProjectedMessage {
                                message_id: format!("external:{index}:{block_index}:text"),
                                role: Role::User,
                                content: ProjectedContent::Parts(std::mem::take(&mut text_parts)),
                            });
                        }
                        let call_id = required_string(block, "tool_use_id")?;
                        let content = block.get("content");
                        let provider_parts = parse_parts(content)
                            .ok()
                            .filter(|parts| {
                                parts
                                    .iter()
                                    .any(|part| matches!(part, ContentPart::Image { .. }))
                            })
                            .unwrap_or_default();
                        history.push(ProjectedMessage {
                            message_id: format!("external:{index}:{block_index}:tool"),
                            role: Role::Tool,
                            content: ProjectedContent::ToolResult(ToolResultContent {
                                call_id: call_id.into(),
                                name: tool_name(history, call_id).unwrap_or_else(|| "tool".into()),
                                content: text_content(content).unwrap_or_default(),
                                is_error: block
                                    .get("is_error")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false),
                                image: None,
                                provider_parts,
                            }),
                        });
                    }
                    _ => text_parts.extend(parse_parts(Some(&Value::Array(vec![block.clone()])))?),
                }
            }
            if role == "assistant" {
                let text = text_parts
                    .iter()
                    .filter_map(|part| {
                        if let ContentPart::Text { text } = part {
                            Some(text.as_str())
                        } else {
                            None
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("");
                history.push(ProjectedMessage {
                    message_id: format!("external:{index}"),
                    role: Role::Assistant,
                    content: ProjectedContent::Assistant {
                        text,
                        thinking,
                        replay_state: None,
                        calls,
                    },
                });
            } else if !text_parts.is_empty() {
                history.push(ProjectedMessage {
                    message_id: format!("external:{index}"),
                    role: Role::User,
                    content: ProjectedContent::Parts(text_parts),
                });
            }
        } else {
            let role = match role {
                "user" => Role::User,
                "assistant" => Role::Assistant,
                _ => return Err(Error::Protocol(format!("unsupported role: {role}"))),
            };
            history.push(ProjectedMessage {
                message_id: format!("external:{index}"),
                role,
                content: ProjectedContent::Parts(parse_parts(Some(content))?),
            });
        }
    }
    Ok(())
}

fn parse_tools(
    value: Option<&Value>,
    protocol: ApiProtocol,
    prompt: &mut PromptSpec,
) -> Result<()> {
    let Some(value) = value else {
        return Ok(());
    };
    let tools = value
        .as_array()
        .ok_or_else(|| Error::Protocol("tools must be an array".into()))?;
    for tool in tools {
        let function = if matches!(protocol, ApiProtocol::Chat) {
            tool.get("function").unwrap_or(tool)
        } else {
            tool
        };
        let name = required_string(function, "name")?.to_owned();
        prompt.tools.push(tool_definition(function, name));
    }
    Ok(())
}

fn push_unique_tool(prompt: &mut PromptSpec, tool: ToolDefinition) {
    if !prompt
        .tools
        .iter()
        .any(|existing| existing.name == tool.name)
    {
        prompt.tools.push(tool);
    }
}

fn parse_responses_tools(
    value: Option<&Value>,
    prompt: &mut PromptSpec,
    responses_tools: &mut ResponsesToolMap,
) -> Result<()> {
    let Some(value) = value else {
        return Ok(());
    };
    let tools = value
        .as_array()
        .ok_or_else(|| Error::Protocol("tools must be an array".into()))?;
    register_responses_tools(tools, true, prompt, responses_tools)?;
    Ok(())
}

fn register_responses_tools(
    tools: &[Value],
    respect_defer_loading: bool,
    prompt: &mut PromptSpec,
    responses_tools: &mut ResponsesToolMap,
) -> Result<Vec<String>> {
    let mut registered = Vec::new();
    for tool in tools {
        let deferred = respect_defer_loading
            && tool.get("defer_loading").and_then(Value::as_bool) == Some(true);
        match tool
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("function")
        {
            "function" => {
                if deferred {
                    continue;
                }
                let name = required_string(tool, "name")?.to_owned();
                push_unique_tool(prompt, tool_definition(tool, name.clone()));
                registered.push(name);
            }
            "namespace" => {
                let namespace = required_string(tool, "name")?;
                let nested = tool.get("tools").and_then(Value::as_array);
                for function in nested.into_iter().flatten() {
                    if respect_defer_loading
                        && function.get("defer_loading").and_then(Value::as_bool) == Some(true)
                    {
                        continue;
                    }
                    if function.get("type").and_then(Value::as_str) != Some("function") {
                        continue;
                    }
                    let name = required_string(function, "name")?;
                    let flat = flat_tool_name(namespace, name);
                    responses_tools
                        .namespaced
                        .insert(flat.clone(), (namespace.to_owned(), name.to_owned()));
                    push_unique_tool(prompt, tool_definition(function, flat.clone()));
                    registered.push(flat);
                }
            }
            "tool_search" => {
                responses_tools.tool_search_enabled = true;
                let description = tool
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("Search deferred tools by keyword query.")
                    .to_owned();
                let parameters = tool.get("parameters").cloned().unwrap_or_else(|| {
                    json!({
                        "type": "object",
                        "properties": {
                            "query": {"type": "string", "description": "Search query"},
                            "limit": {"type": "number", "description": "Maximum tools to return"}
                        },
                        "required": ["query"]
                    })
                });
                push_unique_tool(
                    prompt,
                    ToolDefinition {
                        name: "tool_search".into(),
                        description,
                        parameters,
                    },
                );
                registered.push("tool_search".into());
            }
            "custom" => {
                if deferred {
                    continue;
                }
                let name = required_string(tool, "name")?.to_owned();
                responses_tools.custom_tools.insert(name.clone());
                let description = tool
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                push_unique_tool(
                    prompt,
                    ToolDefinition {
                        name: name.clone(),
                        description,
                        parameters: json!({
                            "type": "object",
                            "properties": {
                                "input": {"type": "string", "description": "Raw input for this tool"}
                            },
                            "required": ["input"]
                        }),
                    },
                );
                registered.push(name);
            }
            // Hosted tools (web_search, ...) have no local function schema.
            _ => {}
        }
    }
    Ok(registered)
}

fn tool_definition(function: &Value, name: String) -> ToolDefinition {
    ToolDefinition {
        name,
        description: function
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .into(),
        parameters: function
            .get("parameters")
            .or_else(|| function.get("input_schema"))
            .cloned()
            .unwrap_or(serde_json::json!({"type":"object","properties":{}})),
    }
}

/// Models only see flat function names, so a Responses namespace is folded into the name.
fn flat_tool_name(namespace: &str, name: &str) -> String {
    if namespace.ends_with('_') {
        format!("{namespace}{name}")
    } else {
        format!("{namespace}__{name}")
    }
}

fn tool_name(history: &[ProjectedMessage], call_id: &str) -> Option<String> {
    history
        .iter()
        .rev()
        .find_map(|message| match &message.content {
            ProjectedContent::Assistant { calls, .. } => calls
                .iter()
                .find(|call| call.call_id == call_id)
                .map(|call| call.name.clone()),
            _ => None,
        })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn responses_requests_carry_selected_effort_and_fast_tier() {
        let body = json!({
            "model": "m",
            "input": "hi",
            "reasoning": {"effort": "xhigh"},
            "service_tier": "priority",
        });
        let model = parse(ApiProtocol::Responses, &body).unwrap().request.model;
        assert!(model.reasoning.enabled);
        assert_eq!(model.reasoning.effort.as_deref(), Some("xhigh"));
        assert_eq!(model.latency, ModelLatency::Fast);
    }

    #[test]
    fn messages_requests_carry_selected_effort_thinking_and_fast_speed() {
        let body = json!({
            "model": "m",
            "max_tokens": 16,
            "messages": [{"role": "user", "content": "hi"}],
            "thinking": {"type": "adaptive"},
            "output_config": {"effort": "xhigh"},
            "speed": "fast",
        });
        let model = parse(ApiProtocol::Messages, &body).unwrap().request.model;
        assert!(model.reasoning.enabled);
        assert_eq!(model.reasoning.effort.as_deref(), Some("xhigh"));
        assert_eq!(model.latency, ModelLatency::Fast);

        let adaptive_only = json!({
            "model": "m",
            "max_tokens": 16,
            "messages": [{"role": "user", "content": "hi"}],
            "thinking": {"type": "adaptive"},
            "service_tier": "priority",
        });
        let model = parse(ApiProtocol::Messages, &adaptive_only)
            .unwrap()
            .request
            .model;
        assert!(model.reasoning.enabled);
        assert_eq!(model.reasoning.effort, None);
        assert_eq!(model.latency, ModelLatency::Fast);
    }

    #[test]
    fn messages_history_preserves_thinking_blocks_and_tool_result_images() {
        let body = json!({
            "model": "m",
            "max_tokens": 16,
            "messages": [
                {"role": "user", "content": "inspect"},
                {
                    "role": "assistant",
                    "content": [
                        {"type": "thinking", "thinking": "step 1", "signature": "sig"},
                        {"type": "redacted_thinking", "data": "abc"},
                        {"type": "tool_use", "id": "tu_1", "name": "screenshot", "input": {}}
                    ]
                },
                {
                    "role": "user",
                    "content": [
                        {
                            "type": "tool_result",
                            "tool_use_id": "tu_1",
                            "content": [
                                {"type": "text", "text": "captured"},
                                {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AA=="}}
                            ]
                        }
                    ]
                }
            ]
        });
        let parsed = parse(ApiProtocol::Messages, &body).unwrap();
        let ProjectedContent::Assistant {
            thinking, calls, ..
        } = &parsed.request.history[1].content
        else {
            panic!("expected assistant");
        };
        assert_eq!(thinking, "step 1");
        assert_eq!(calls.len(), 1);
        let ProjectedContent::ToolResult(result) = &parsed.request.history[2].content else {
            panic!("expected tool result");
        };
        assert_eq!(result.provider_parts.len(), 2);
    }

    #[test]
    fn session_id_reads_cache_keys_and_client_session_headers() {
        let headers = HeaderMap::new();
        assert_eq!(
            session_id(&headers, &json!({"prompt_cache_key": "conv-1"})).as_deref(),
            Some("conv-1")
        );
        assert_eq!(
            session_id(
                &headers,
                &json!({"metadata": {"user_id": "user_x_session_y"}})
            )
            .as_deref(),
            Some("user_x_session_y")
        );
        let mut with_header = HeaderMap::new();
        with_header.insert("x-claude-code-session-id", "sess-42".parse().unwrap());
        assert_eq!(
            session_id(&with_header, &json!({})).as_deref(),
            Some("sess-42")
        );
    }

    #[test]
    fn chat_requests_without_settings_stay_default_and_none_turns_reasoning_off() {
        let plain = json!({"model": "m", "messages": [{"role": "user", "content": "hi"}]});
        let model = parse(ApiProtocol::Chat, &plain).unwrap().request.model;
        assert_eq!(model.reasoning, ReasoningSpec::default());
        assert_eq!(model.latency, ModelLatency::Standard);

        let off = json!({
            "model": "m",
            "messages": [{"role": "user", "content": "hi"}],
            "reasoning_effort": "none",
        });
        let model = parse(ApiProtocol::Chat, &off).unwrap().request.model;
        assert_eq!(model.reasoning, ReasoningSpec::default());
    }

    #[test]
    fn responses_tool_search_defers_tools_and_loads_discovered_mcp_tools_from_history() {
        let body = json!({
            "model": "m",
            "tools": [
                {"type": "function", "name": "exec_command", "parameters": {"type": "object"}},
                {"type": "function", "name": "hidden_tool", "defer_loading": true, "parameters": {"type": "object"}},
                {
                    "type": "tool_search",
                    "execution": "client",
                    "description": "Search deferred tools",
                    "parameters": {
                        "type": "object",
                        "properties": {"query": {"type": "string"}},
                        "required": ["query"]
                    }
                }
            ],
            "input": [
                {"type": "message", "role": "user", "content": "read 0x1000"},
                {
                    "type": "tool_search_call",
                    "call_id": "call_ts_1",
                    "execution": "client",
                    "arguments": {"query": "read memory", "limit": 5}
                },
                {
                    "type": "tool_search_output",
                    "call_id": "call_ts_1",
                    "status": "completed",
                    "tools": [{
                        "type": "namespace",
                        "name": "mcp__demo",
                        "tools": [{
                            "type": "function",
                            "name": "read_memory",
                            "description": "Read memory",
                            "defer_loading": true,
                            "parameters": {"type": "object"}
                        }]
                    }]
                }
            ]
        });
        assert!(uses_codex_tool_extensions(&body));
        let parsed = parse(ApiProtocol::Responses, &body).unwrap();
        assert!(parsed.responses_tools.tool_search_enabled);
        let tool_names: Vec<&str> = parsed
            .request
            .prompt
            .tools
            .iter()
            .map(|t| t.name.as_str())
            .collect();
        assert_eq!(
            tool_names,
            vec!["exec_command", "tool_search", "mcp__demo__read_memory"]
        );
        assert_eq!(
            parsed
                .responses_tools
                .namespaced
                .get("mcp__demo__read_memory"),
            Some(&("mcp__demo".into(), "read_memory".into()))
        );
        let ProjectedContent::Assistant { calls, .. } = &parsed.request.history[1].content else {
            panic!("expected assistant tool_search call");
        };
        assert_eq!(calls[0].name, "tool_search");
        assert_eq!(calls[0].arguments["query"], "read memory");
        let ProjectedContent::ToolResult(result) = &parsed.request.history[2].content else {
            panic!("expected tool_search_output tool result");
        };
        assert_eq!(result.name, "tool_search");
        assert!(result.content.contains("mcp__demo__read_memory"));
    }
}
