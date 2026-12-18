//! Translates Devin's `GetChatMessageRequest` protobuf into Keybridge's canonical `ModelRequest`.
use std::collections::{HashMap, HashSet};

use base64::Engine;
use serde_json::{json, Value};

use crate::{
    api::byok::PublicModel,
    model::{
        ContentPart, ModelLatency, ModelRequest, ModelSpec, ProjectedContent, ProjectedMessage,
        PromptSpec, ProtocolReplayState, ReasoningSpec, Role, ToolCallContent, ToolDefinition,
        ToolResultContent,
    },
};

use super::proto::{
    ChatMessagePrompt, ChatToolDefinition, GetChatMessageRequest, ImageData,
    CHAT_MESSAGE_SOURCE_ASSISTANT, CHAT_MESSAGE_SOURCE_SYSTEM_PROMPT, CHAT_MESSAGE_SOURCE_TOOL,
    CHAT_MESSAGE_SOURCE_USER,
};

pub(super) const REPLAY_SIGNATURE_PREFIX: &str = "kb-replay:";

pub(super) fn to_model_request(
    request: &GetChatMessageRequest,
    model: &PublicModel,
    effort_override: Option<&str>,
) -> ModelRequest {
    let mut system_parts = Vec::new();
    if !request.prompt.trim().is_empty() {
        system_parts.push(request.prompt.clone());
    }

    let mut tools = Vec::new();
    let mut seen_tools = HashSet::new();
    for tool in &request.tools {
        push_tool(&mut tools, &mut seen_tools, tool);
    }

    let mut history = Vec::new();
    let mut tool_names_by_id: HashMap<String, String> = HashMap::new();

    for (index, message) in request.chat_message_prompts.iter().enumerate() {
        for tool in &message.tools {
            push_tool(&mut tools, &mut seen_tools, tool);
        }
        let message_id = if message.message_id.is_empty() {
            format!("devin-msg-{index}")
        } else {
            message.message_id.clone()
        };

        match message.source {
            CHAT_MESSAGE_SOURCE_SYSTEM_PROMPT => {
                if !message.prompt.trim().is_empty() {
                    system_parts.push(message.prompt.clone());
                }
            }
            CHAT_MESSAGE_SOURCE_USER => {
                let parts = build_content_parts(&message.prompt, &message.images);
                if !parts.is_empty() {
                    history.push(ProjectedMessage {
                        message_id,
                        role: Role::User,
                        content: ProjectedContent::Parts(parts),
                    });
                }
            }
            CHAT_MESSAGE_SOURCE_ASSISTANT => {
                let mut calls = Vec::with_capacity(message.tool_calls.len());
                for (call_index, call) in message.tool_calls.iter().enumerate() {
                    let call_id = if call.id.is_empty() {
                        format!("devin-call-{index}-{call_index}")
                    } else {
                        call.id.clone()
                    };
                    tool_names_by_id.insert(call_id.clone(), call.name.clone());
                    let arguments = parse_tool_arguments(&call.arguments_json);
                    calls.push(ToolCallContent {
                        index: call_index,
                        call_id,
                        name: call.name.clone(),
                        arguments,
                    });
                }
                let replay_state = decode_replay_state(message);
                if !message.prompt.is_empty()
                    || !message.thinking.is_empty()
                    || !calls.is_empty()
                    || replay_state.is_some()
                {
                    history.push(ProjectedMessage {
                        message_id,
                        role: Role::Assistant,
                        content: ProjectedContent::Assistant {
                            text: message.prompt.clone(),
                            thinking: message.thinking.clone(),
                            replay_state,
                            calls,
                        },
                    });
                }
            }
            CHAT_MESSAGE_SOURCE_TOOL => {
                let name = tool_names_by_id
                    .get(&message.tool_call_id)
                    .cloned()
                    .unwrap_or_else(|| "tool".into());
                let provider_parts = decode_images(&message.images);
                history.push(ProjectedMessage {
                    message_id,
                    role: Role::Tool,
                    content: ProjectedContent::ToolResult(ToolResultContent {
                        call_id: message.tool_call_id.clone(),
                        name,
                        content: message.prompt.clone(),
                        is_error: message.tool_result_is_error,
                        image: None,
                        provider_parts,
                    }),
                });
            }
            _ => {
                let parts = build_content_parts(&message.prompt, &message.images);
                if !parts.is_empty() {
                    history.push(ProjectedMessage {
                        message_id,
                        role: Role::User,
                        content: ProjectedContent::Parts(parts),
                    });
                }
            }
        }
    }

    let mut model_spec = ModelSpec::new(&model.internal_id);
    model_spec.display_name = Some(model.display_name.clone());
    model_spec.context_window_tokens = model.context_window;
    model_spec.max_output_tokens = request
        .configuration
        .as_ref()
        .map(|config| config.max_tokens)
        .filter(|tokens| *tokens > 0)
        .or(model.max_output_tokens);
    if let Some(effort) = effort_override {
        model_spec.reasoning = ReasoningSpec::for_effort(effort);
    }
    let explicit_tier = request
        .configuration
        .as_ref()
        .map(|config| config.service_tier.trim().to_ascii_lowercase())
        .filter(|tier| !tier.is_empty());
    model_spec.latency = match explicit_tier.as_deref() {
        Some("fast" | "priority") => ModelLatency::Fast,
        Some("standard" | "default" | "flex" | "auto") => ModelLatency::Standard,
        _ if model.supports_default_fast() => ModelLatency::Fast,
        _ => ModelLatency::Standard,
    };

    ModelRequest {
        prompt: PromptSpec {
            instructions: system_parts.join("\n\n"),
            tools,
        },
        model: model_spec,
        history,
    }
}

pub(super) fn conversation_id(request: &GetChatMessageRequest) -> String {
    for candidate in [
        request.prompt_cache_key.as_str(),
        request.session_id.as_str(),
        request.cascade_id.as_str(),
    ] {
        let trimmed = candidate.trim();
        if !trimmed.is_empty() {
            return format!("devin:{trimmed}");
        }
    }
    format!("devin:{}", uuid::Uuid::new_v4())
}

fn push_tool(
    tools: &mut Vec<ToolDefinition>,
    seen: &mut HashSet<String>,
    tool: &ChatToolDefinition,
) {
    if tool.name.is_empty() || !seen.insert(tool.name.clone()) {
        return;
    }
    let parameters = serde_json::from_str::<Value>(&tool.json_schema_string)
        .ok()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
    tools.push(ToolDefinition {
        name: tool.name.clone(),
        description: tool.description.clone(),
        parameters,
    });
}

fn parse_tool_arguments(arguments_json: &str) -> Value {
    let trimmed = arguments_json.trim();
    if trimmed.is_empty() {
        return json!({});
    }
    serde_json::from_str::<Value>(trimmed).unwrap_or_else(|_| json!({"raw": trimmed}))
}

fn build_content_parts(prompt: &str, images: &[ImageData]) -> Vec<ContentPart> {
    let mut parts = Vec::new();
    if !prompt.is_empty() {
        parts.push(ContentPart::Text {
            text: prompt.to_owned(),
        });
    }
    parts.extend(decode_images(images));
    parts
}

fn decode_images(images: &[ImageData]) -> Vec<ContentPart> {
    let mut parts = Vec::new();
    for image in images {
        let raw = image
            .base64_data
            .split_once(',')
            .map(|(_, data)| data)
            .unwrap_or(image.base64_data.as_str())
            .trim();
        let Ok(data) = base64::engine::general_purpose::STANDARD.decode(raw) else {
            if !image.caption.is_empty() {
                parts.push(ContentPart::Text {
                    text: image.caption.clone(),
                });
            }
            continue;
        };
        let mime_type = if image.mime_type.trim().is_empty() {
            "image/png".to_owned()
        } else {
            image.mime_type.clone()
        };
        parts.push(ContentPart::Image { mime_type, data });
    }
    parts
}

fn decode_replay_state(message: &ChatMessagePrompt) -> Option<ProtocolReplayState> {
    if let Some(encoded) = message.signature.strip_prefix(REPLAY_SIGNATURE_PREFIX) {
        if let Ok(state) = serde_json::from_str::<ProtocolReplayState>(encoded) {
            return Some(state);
        }
    }
    if !message.signature.is_empty() && !message.thinking.is_empty() {
        return Some(ProtocolReplayState {
            protocol_kind: "anthropic".into(),
            value: json!({
                "blocks": [{
                    "type": "thinking",
                    "thinking": message.thinking,
                    "signature": message.signature,
                }]
            }),
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{api::devin::proto::ChatToolCall, provider::ModelOptions};

    fn sample_model() -> PublicModel {
        PublicModel {
            public_id: "openai/gpt-5".into(),
            internal_id: "hash-gpt5".into(),
            provider_name: "OpenAI".into(),
            display_name: "GPT-5".into(),
            context_window: Some(256_000),
            max_output_tokens: Some(32_000),
            images: true,
            options: ModelOptions::manual(),
        }
    }

    #[test]
    fn translates_system_assistant_tool_round_and_replay_state() {
        let replay = ProtocolReplayState {
            protocol_kind: "openai_responses".into(),
            value: json!({"items": [{"type": "reasoning", "id": "rs_1"}]}),
        };
        let request = GetChatMessageRequest {
            prompt: "You are Devin.".into(),
            tools: vec![ChatToolDefinition {
                name: "find_file_by_name".into(),
                description: "Find files".into(),
                json_schema_string:
                    r#"{"type":"object","properties":{"pattern":{"type":"string"}}}"#.into(),
                ..Default::default()
            }],
            chat_message_prompts: vec![
                ChatMessagePrompt {
                    source: CHAT_MESSAGE_SOURCE_USER,
                    prompt: "Find Cargo.toml".into(),
                    ..Default::default()
                },
                ChatMessagePrompt {
                    source: CHAT_MESSAGE_SOURCE_ASSISTANT,
                    thinking: "Checking files".into(),
                    signature: format!(
                        "{REPLAY_SIGNATURE_PREFIX}{}",
                        serde_json::to_string(&replay).unwrap()
                    ),
                    tool_calls: vec![ChatToolCall {
                        id: "call_1".into(),
                        name: "find_file_by_name".into(),
                        arguments_json: r#"{"pattern":"Cargo.toml"}"#.into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                ChatMessagePrompt {
                    source: CHAT_MESSAGE_SOURCE_TOOL,
                    tool_call_id: "call_1".into(),
                    prompt: "Cargo.toml".into(),
                    ..Default::default()
                },
            ],
            session_id: "sess-1".into(),
            ..Default::default()
        };

        let converted = to_model_request(&request, &sample_model(), Some("high"));
        assert_eq!(converted.prompt.instructions, "You are Devin.");
        assert_eq!(converted.prompt.tools.len(), 1);
        assert_eq!(converted.model.model_id, "hash-gpt5");
        assert_eq!(converted.model.reasoning.effort.as_deref(), Some("high"));
        assert_eq!(converted.history.len(), 3);
        let ProjectedContent::Assistant {
            calls,
            replay_state,
            ..
        } = &converted.history[1].content
        else {
            panic!("expected assistant turn");
        };
        assert_eq!(calls[0].call_id, "call_1");
        assert_eq!(replay_state.as_ref(), Some(&replay));
        let ProjectedContent::ToolResult(result) = &converted.history[2].content else {
            panic!("expected tool result");
        };
        assert_eq!(result.name, "find_file_by_name");
        assert_eq!(result.content, "Cargo.toml");
    }

    #[test]
    fn defaults_to_fast_when_model_supports_fast_and_honors_explicit_standard() {
        let mut fast_provider_model = sample_model();
        fast_provider_model.public_id =
            "provider:dev.cursorbyok.providers.codex-auth:codex/gpt-6".into();
        fast_provider_model.internal_id =
            "provider:dev.cursorbyok.providers.codex-auth/codex/gpt-6".into();
        fast_provider_model.options.fast = true;

        let mut standard_provider_model = fast_provider_model.clone();
        standard_provider_model.options.fast = false;

        let default_req = GetChatMessageRequest::default();
        assert_eq!(
            to_model_request(&default_req, &fast_provider_model, None)
                .model
                .latency,
            ModelLatency::Fast
        );
        assert_eq!(
            to_model_request(&default_req, &standard_provider_model, None)
                .model
                .latency,
            ModelLatency::Standard
        );
        // Manual models stay Standard unless the caller explicitly requests fast/priority.
        assert_eq!(
            to_model_request(&default_req, &sample_model(), None)
                .model
                .latency,
            ModelLatency::Standard
        );

        let opt_out_req = GetChatMessageRequest {
            configuration: Some(crate::api::devin::proto::CompletionConfiguration {
                service_tier: "standard".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            to_model_request(&opt_out_req, &fast_provider_model, None)
                .model
                .latency,
            ModelLatency::Standard
        );
    }
}
