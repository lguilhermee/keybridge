//! Local Cursor 3.33.34 ("Grok Build") unary compatibility services.
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    body::{to_bytes, Body},
    extract::{Extension, State},
    http::{header, HeaderValue, Request, Response, StatusCode},
};
use futures_util::StreamExt;
use prost::Message;
use tokio_util::sync::CancellationToken;

use crate::{
    api::cursor::proxy::{self, CursorProxy},
    cursor::{
        protocol::{
            connect,
            proto::{agent::v1 as agent, aiserver::v1 as ai},
        },
        transport::TransportRegistry,
    },
    local_app,
    model::{
        ContentPart, ModelInvocation, ModelRequest, ModelSpec, ProjectedContent, ProjectedMessage,
        PromptSpec, Role,
    },
    protocol::{ModelEvent, Protocol},
    provider::ADAPTER_ID_PREFIX,
    Error, Result,
};

pub const WARM_UP_PATH: &str = "/agent.v1.AgentService/WarmUp";
pub const LIST_LOCAL_SUBSCRIPTION_TOOLS_PATH: &str =
    "/agent.v1.AgentService/ListLocalSubscriptionTools";
pub const AGENT_NAME_AGENT_PATH: &str = "/agent.v1.AgentService/NameAgent";
pub const AI_NAME_AGENT_PATH: &str = "/aiserver.v1.AiService/NameAgent";
pub const GET_NOTICES_PATH: &str = "/aiserver.v1.InAppAdService/GetNotices";

const NAME_AGENT_TIMEOUT: Duration = Duration::from_secs(15);
const NAME_AGENT_MAX_OUTPUT_TOKENS: u64 = 64;
const NAME_AGENT_PROMPT: &str = "Generate a concise 3-6 word title for this coding task or conversation. Return only the title with no quotes, markdown, or trailing punctuation.";
const NAME_PROJECT_PROMPT: &str = "Generate a concise 2-4 word project name for this request. Return only the name with no quotes, markdown, or trailing punctuation.";

/// `agent.v1.AgentService/WarmUp` — always succeeds locally so synthetic local
/// accounts never receive 401s on composer prewarm.
pub async fn warm_up(request: Request<Body>) -> Result<Response<Body>> {
    consume_body(request).await?;
    Ok(proto_response(agent::WarmUpResponse {}))
}

/// `agent.v1.AgentService/ListLocalSubscriptionTools` — returns an empty list
/// for local tokens and forwards official accounts upstream.
pub async fn list_local_subscription_tools(
    Extension(upstream): Extension<CursorProxy>,
    request: Request<Body>,
) -> Result<Response<Body>> {
    if local_app::request_uses_local_cursor_token(request.headers()) {
        consume_body(request).await?;
        return Ok(proto_response(agent::ListLocalSubscriptionToolsResponse {
            tools: Vec::new(),
        }));
    }
    proxy::forward(Extension(upstream), request).await
}

/// `aiserver.v1.InAppAdService/GetNotices` — returns empty notices for local
/// accounts and forwards official accounts upstream.
pub async fn get_notices(
    Extension(upstream): Extension<CursorProxy>,
    request: Request<Body>,
) -> Result<Response<Body>> {
    if local_app::request_uses_local_cursor_token(request.headers()) {
        consume_body(request).await?;
        return Ok(proto_response(ai::GetNoticesResponse::default()));
    }
    proxy::forward(Extension(upstream), request).await
}

/// `agent.v1.AgentService/NameAgent` and `aiserver.v1.AiService/NameAgent`.
///
/// Uses the configured commit/fast model when available, falling back to a clean
/// deterministic title derived from `user_message` if no model is configured or
/// model generation fails. Official accounts without a configured local commit
/// model are forwarded upstream.
pub async fn name_agent(
    State(registry): State<TransportRegistry>,
    Extension(upstream): Extension<CursorProxy>,
    request: Request<Body>,
) -> Result<Response<Body>> {
    let uses_local_token = local_app::request_uses_local_cursor_token(request.headers());
    let commit_settings = registry.store().commit_settings().await?;
    let configured_model = (!commit_settings.is_direct())
        .then(|| commit_settings.model_id.trim().to_owned())
        .filter(|id| !id.is_empty());

    if !uses_local_token && configured_model.is_none() {
        return proxy::forward(Extension(upstream), request).await;
    }

    let (parts, body) = request.into_parts();
    let connect_timeout_ms = parts
        .headers
        .get("connect-timeout-ms")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok());
    let body = to_bytes(body, usize::MAX)
        .await
        .map_err(|error| Error::Protocol(format!("cannot read request body: {error}")))?;
    let parsed: agent::NameAgentRequest = connect::decode_unary(&body)?;

    let generated = if let Some(model_id) = configured_model {
        if model_is_configured(&registry, &model_id).await {
            let invocation = build_name_invocation(&model_id, &parsed);
            let protocol = registry.conversations().dependencies().protocol.clone();
            match generate_name(
                protocol,
                invocation,
                connect_timeout_ms.map(Duration::from_millis),
            )
            .await
            {
                Ok(raw) => {
                    let cleaned = clean_generated_name(&raw);
                    (!cleaned.is_empty()).then_some(cleaned)
                }
                Err(error) => {
                    tracing::warn!(%error, "NameAgent model call failed; using heuristic fallback");
                    None
                }
            }
        } else {
            None
        }
    } else {
        None
    };

    let name = generated.unwrap_or_else(|| heuristic_agent_name(&parsed.user_message));
    Ok(proto_response(agent::NameAgentResponse { name }))
}

async fn model_is_configured(registry: &TransportRegistry, model_id: &str) -> bool {
    if model_id.starts_with(ADAPTER_ID_PREFIX) {
        return match registry.providers() {
            Some(providers) => providers.model_descriptor(model_id).await.is_ok(),
            None => false,
        };
    }
    registry
        .store()
        .model(model_id)
        .await
        .ok()
        .flatten()
        .is_some()
}

fn build_name_invocation(model_id: &str, request: &agent::NameAgentRequest) -> ModelInvocation {
    let call_id = format!("name-agent-{}", uuid::Uuid::new_v4());
    let instructions = if request.kind == agent::NameAgentKind::Project as i32 {
        NAME_PROJECT_PROMPT
    } else {
        NAME_AGENT_PROMPT
    };
    let user_content: String = request.user_message.trim().chars().take(1_500).collect();
    ModelInvocation {
        call_id: call_id.clone(),
        run_id: call_id.clone(),
        conversation_id: call_id,
        provider_call_index: 0,
        request: ModelRequest {
            prompt: PromptSpec {
                instructions: instructions.to_owned(),
                tools: Vec::new(),
            },
            model: ModelSpec {
                max_output_tokens: Some(NAME_AGENT_MAX_OUTPUT_TOKENS),
                ..ModelSpec::new(model_id.to_owned())
            },
            history: vec![ProjectedMessage {
                message_id: "name-agent".into(),
                role: Role::User,
                content: ProjectedContent::Parts(vec![ContentPart::Text { text: user_content }]),
            }],
        },
    }
}

async fn generate_name(
    protocol: Arc<dyn Protocol>,
    invocation: ModelInvocation,
    client_timeout: Option<Duration>,
) -> Result<String> {
    let cancellation = CancellationToken::new();
    let stream = protocol.stream(invocation, cancellation.clone());
    let mut accumulated = String::new();
    let soft_deadline = client_timeout
        .map(|timeout| timeout.saturating_sub(Duration::from_millis(500)))
        .filter(|deadline| !deadline.is_zero());
    let timeout = soft_deadline
        .unwrap_or(NAME_AGENT_TIMEOUT)
        .min(NAME_AGENT_TIMEOUT);
    let deadline = Instant::now() + timeout;
    let completed = tokio::time::timeout(timeout, async {
        futures_util::pin_mut!(stream);
        loop {
            let wait = deadline.saturating_duration_since(Instant::now());
            if wait.is_zero() {
                break;
            }
            match tokio::time::timeout(wait, stream.next()).await {
                Err(_) | Ok(None) => break,
                Ok(Some(event)) => match event? {
                    ModelEvent::TextDelta(delta) => accumulated.push_str(&delta),
                    ModelEvent::Done(_) => break,
                    _ => {}
                },
            }
        }
        Ok::<(), Error>(())
    })
    .await;
    match completed {
        Ok(result) => {
            result?;
            Ok(accumulated)
        }
        Err(_) => {
            cancellation.cancel();
            Err(Error::Provider("name agent generation timed out".into()))
        }
    }
}

pub fn clean_generated_name(raw: &str) -> String {
    let first_line = raw
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("```"))
        .unwrap_or_default();
    let stripped = first_line
        .trim_matches(|ch: char| matches!(ch, '"' | '\'' | '`' | '*'))
        .trim();
    let stripped = stripped
        .strip_prefix("Title:")
        .or_else(|| stripped.strip_prefix("title:"))
        .or_else(|| stripped.strip_prefix("Name:"))
        .or_else(|| stripped.strip_prefix("name:"))
        .unwrap_or(stripped)
        .trim()
        .trim_matches(|ch: char| matches!(ch, '"' | '\'' | '`' | '*'))
        .trim_end_matches(['.', ':', ';', '!'])
        .trim();
    truncate_chars(stripped, 60)
}

pub fn heuristic_agent_name(user_message: &str) -> String {
    let first_line = user_message
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    let cleaned = first_line
        .trim_start_matches(['#', '-', '*', '>', '`', '"', '\''])
        .trim();
    if cleaned.is_empty() {
        return "New Chat".into();
    }
    let words: Vec<&str> = cleaned.split_whitespace().take(6).collect();
    let candidate = words.join(" ");
    let candidate = candidate.trim_end_matches(['.', ',', ':', ';', '!', '?']);
    let truncated = truncate_chars(candidate, 52);
    if truncated.is_empty() {
        "New Chat".into()
    } else {
        truncated
    }
}

fn truncate_chars(value: &str, max_chars: usize) -> String {
    let count = value.chars().count();
    if count <= max_chars {
        return value.to_owned();
    }
    value
        .chars()
        .take(max_chars)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

async fn consume_body(request: Request<Body>) -> Result<()> {
    to_bytes(request.into_body(), usize::MAX)
        .await
        .map_err(|error| Error::Protocol(format!("cannot read request body: {error}")))?;
    Ok(())
}

fn proto_response(message: impl Message) -> Response<Body> {
    let body = message.encode_to_vec();
    let length = body.len();
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = StatusCode::OK;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/proto"),
    );
    response.headers_mut().insert(
        header::CONTENT_LENGTH,
        length
            .to_string()
            .parse()
            .expect("body length is a valid header value"),
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn warm_up_returns_empty_proto_response() {
        let response = warm_up(Request::new(Body::empty())).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE),
            Some(&HeaderValue::from_static("application/proto"))
        );
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert!(body.is_empty());
        assert!(agent::WarmUpResponse::decode(body.as_ref()).is_ok());
    }

    #[test]
    fn clean_generated_name_strips_quotes_prefixes_and_punctuation() {
        assert_eq!(
            clean_generated_name("```text\nTitle: \"Fix WebSocket transport trap.\"\n```"),
            "Fix WebSocket transport trap"
        );
        assert_eq!(clean_generated_name("   \n  "), "");
    }

    #[test]
    fn heuristic_agent_name_summarizes_user_message() {
        assert_eq!(
            heuristic_agent_name("  \n# Fix Cursor 3.33.34 Grok Build Statsig flags and tests!"),
            "Fix Cursor 3.33.34 Grok Build Statsig"
        );
        assert_eq!(heuristic_agent_name("   \n  "), "New Chat");
    }
}
