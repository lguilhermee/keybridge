//! External OpenAI and Anthropic compatible API.
mod direct;
mod images;
mod models;
mod output;
mod protocol;
mod refusal;

use std::{sync::Arc, time::Duration};

use axum::{
    extract::{DefaultBodyLimit, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use futures_util::StreamExt;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::{
    model::ModelInvocation,
    protocol::{ModelEvent, Protocol},
    provider::ProviderRegistry,
    store::Store,
    Error, Result,
};

use self::protocol::ApiProtocol;
pub use direct::NativeForwarder;
pub(crate) use models::{
    configured_provider_name, list as public_models, list_store_only as store_public_models,
    provider_tag, ListedModel as PublicModel,
};
pub(crate) use refusal::stream as refusal_stream;

#[derive(Clone)]
struct ApiState {
    store: Store,
    providers: ProviderRegistry,
    protocol: Arc<dyn Protocol>,
    native: Option<NativeForwarder>,
}

pub fn router(
    store: Store,
    providers: ProviderRegistry,
    protocol: Arc<dyn Protocol>,
    native: Option<NativeForwarder>,
) -> Router {
    build_router(store, providers, protocol, native, false)
}

/// Mounts both `/byok/v1/*` and `/v1/*` for standalone web/VPS deployments.
/// All endpoints still require `external_api.enabled` and a matching API key.
pub fn router_with_v1(
    store: Store,
    providers: ProviderRegistry,
    protocol: Arc<dyn Protocol>,
    native: Option<NativeForwarder>,
) -> Router {
    build_router(store, providers, protocol, native, true)
}

fn build_router(
    store: Store,
    providers: ProviderRegistry,
    protocol: Arc<dyn Protocol>,
    native: Option<NativeForwarder>,
    include_v1_aliases: bool,
) -> Router {
    let router = Router::new()
        .route("/byok/v1/models", get(list_models))
        .route("/byok/v1/chat/completions", post(chat))
        .route("/byok/v1/responses", post(responses))
        .route("/byok/v1/messages", post(messages))
        .route("/byok/v1/images/generations", post(images::generations))
        .route("/byok/v1/images/edits", post(images::edits));
    let router = if include_v1_aliases {
        router
            .route("/v1/models", get(list_models))
            .route("/v1/chat/completions", post(chat))
            .route("/v1/responses", post(responses))
            .route("/v1/messages", post(messages))
            .route("/v1/images/generations", post(images::generations))
            .route("/v1/images/edits", post(images::edits))
    } else {
        router
    };
    router
        // Million-token inputs can exceed Axum's default 2 MiB JSON limit.
        .layer(DefaultBodyLimit::max(64 * 1024 * 1024))
        .with_state(ApiState {
            store,
            providers,
            protocol,
            native,
        })
}

/// Isolated router exposed behind the opt-in Cloudflare Quick Tunnel.
/// Mounts ONLY the API-key-authenticated `/v1/*` and `/byok/v1/*` endpoints
/// plus a static `/health` probe; management routes (`/__byok-api__/*`) are
/// never mounted on this listener.
pub fn tunnel_router(
    store: Store,
    providers: ProviderRegistry,
    protocol: Arc<dyn Protocol>,
    native: Option<NativeForwarder>,
) -> Router {
    let state = ApiState {
        store,
        providers,
        protocol,
        native,
    };
    Router::new()
        .route("/health", get(tunnel_health))
        .route("/v1/models", get(list_models))
        .route("/v1/chat/completions", post(chat))
        .route("/v1/responses", post(responses))
        .route("/v1/messages", post(messages))
        .route("/v1/images/generations", post(images::generations))
        .route("/v1/images/edits", post(images::edits))
        .route("/byok/v1/models", get(list_models))
        .route("/byok/v1/chat/completions", post(chat))
        .route("/byok/v1/responses", post(responses))
        .route("/byok/v1/messages", post(messages))
        .route("/byok/v1/images/generations", post(images::generations))
        .route("/byok/v1/images/edits", post(images::edits))
        .layer(DefaultBodyLimit::max(64 * 1024 * 1024))
        .layer(tower_http::cors::CorsLayer::permissive())
        .with_state(state)
}

async fn tunnel_health() -> impl IntoResponse {
    Json(json!({ "status": "ok", "service": "keybridge-api" }))
}

fn api_error(status: StatusCode, message: impl std::fmt::Display) -> Response {
    (status, Json(json!({"error":{"message":message.to_string(),"type":if status.is_client_error() { "invalid_request_error" } else { "server_error" }}}))).into_response()
}

async fn authorized(
    state: &ApiState,
    headers: &HeaderMap,
) -> std::result::Result<(), Box<Response>> {
    let settings = state
        .store
        .external_api_settings()
        .await
        .map_err(|error| Box::new(api_error(StatusCode::INTERNAL_SERVER_ERROR, error)))?;
    if !settings.enabled {
        return Err(Box::new(api_error(
            StatusCode::FORBIDDEN,
            "external API is disabled",
        )));
    }
    let supplied = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .or_else(|| {
            headers
                .get("x-api-key")
                .and_then(|value| value.to_str().ok())
        })
        .unwrap_or_default();
    if supplied.is_empty() || !constant_time_eq(supplied.as_bytes(), settings.api_key.as_bytes()) {
        return Err(Box::new(api_error(
            StatusCode::UNAUTHORIZED,
            "invalid API key",
        )));
    }
    Ok(())
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let difference = left
        .iter()
        .zip(right)
        .fold(0_u8, |difference, (left, right)| {
            difference | (left ^ right)
        });
    difference == 0
}

/// Splits an effort-tagged external model ID (`<base>@none|low|medium|high|xhigh|max`),
/// used by harnesses like Antigravity whose model picker encodes thinking effort
/// via variant model IDs.
pub(crate) fn split_effort_variant(model_id: &str) -> Option<(&str, &'static str)> {
    let (base, suffix) = model_id.rsplit_once('@')?;
    if base.is_empty() {
        return None;
    }
    let effort = match suffix.to_ascii_lowercase().as_str() {
        "none" => "none",
        "low" => "low",
        "medium" => "medium",
        "high" => "high",
        "xhigh" => "xhigh",
        "max" => "max",
        _ => return None,
    };
    Some((base, effort))
}

async fn list_models(State(state): State<ApiState>, headers: HeaderMap) -> Response {
    if let Err(error) = authorized(&state, &headers).await {
        return *error;
    }
    match models::list(&state.store, &state.providers).await {
        Ok(models) => Json(models::response(&models)).into_response(),
        Err(error) => api_error(StatusCode::CONFLICT, error),
    }
}

async fn chat(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    generate(state, headers, body, ApiProtocol::Chat).await
}

async fn responses(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    generate(state, headers, body, ApiProtocol::Responses).await
}

async fn messages(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    generate(state, headers, body, ApiProtocol::Messages).await
}

async fn generate(
    state: ApiState,
    headers: HeaderMap,
    body: Value,
    protocol: ApiProtocol,
) -> Response {
    if let Err(error) = authorized(&state, &headers).await {
        return *error;
    }
    let Some(public_model_id) = body
        .get("model")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    else {
        return api_error(StatusCode::BAD_REQUEST, "model is required");
    };
    let models = match models::list(&state.store, &state.providers).await {
        Ok(models) => models,
        Err(error) => return api_error(StatusCode::CONFLICT, error),
    };
    let (model, effort_override) = match models
        .iter()
        .find(|model| model.public_id == public_model_id)
    {
        Some(model) => (model, None),
        None => match split_effort_variant(public_model_id).and_then(|(base, effort)| {
            models
                .iter()
                .find(|model| model.public_id == base)
                .map(|model| (model, Some(effort)))
        }) {
            Some(found) => found,
            None => {
                match crate::local_app::resolve_antigravity_builtin_model(&models, public_model_id)
                {
                    Some(found) => found,
                    None => {
                        tracing::warn!(model = %public_model_id, "external API model not found");
                        return api_error(StatusCode::NOT_FOUND, "model not found");
                    }
                }
            }
        },
    };
    let fallback = match state.store.refusal_fallback_map().await {
        Ok(fallbacks) => fallbacks.get(&model.internal_id).cloned(),
        Err(error) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    };
    if let Some(native) = &state.native {
        let bypass_native = effort_override.is_some()
            || (matches!(protocol, ApiProtocol::Responses)
                && protocol::uses_codex_tool_extensions(&body));
        if !bypass_native {
            match state.store.model(&model.internal_id).await {
                Ok(Some(config)) if protocol.protocol_type() == config.protocol_type() => {
                    return match native
                        .forward(protocol, &headers, body.clone(), &config)
                        .await
                    {
                        Ok(response) => match fallback {
                            Some(model_id) if response.status().is_success() => {
                                let retry = refusal::Fallback::new(state, protocol, body, model_id);
                                match retry.inspect_native(response).await {
                                    Ok(response) => response,
                                    Err(error) => api_error(StatusCode::BAD_GATEWAY, error),
                                }
                            }
                            _ => response,
                        },
                        Err(error) => api_error(StatusCode::BAD_GATEWAY, error),
                    };
                }
                Ok(_) => {}
                Err(error) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
            }
        }
    }
    let mut parsed = match protocol::parse(protocol, &body) {
        Ok(parsed) => parsed,
        Err(error) => return api_error(StatusCode::BAD_REQUEST, error),
    };
    parsed.request.model.model_id = model.internal_id.clone();
    parsed.request.model.latency = effective_latency(
        protocol,
        &body,
        model.supports_default_fast(),
        parsed.request.model.latency,
    );
    if let Some(effort) = effort_override {
        parsed.request.model.reasoning = crate::model::ReasoningSpec::for_effort(effort);
    }
    let session_id = protocol::session_id(&headers, &body);
    match respond(&state, parsed, protocol, fallback, session_id).await {
        Ok(response) => response,
        Err(Error::Protocol(message)) => api_error(StatusCode::BAD_REQUEST, message),
        Err(error) => {
            let (status, kind, code) = output::response_error_classification(&error);
            (
                status,
                Json(json!({"error":{"message":error.to_string(),"type":kind,"code":code}})),
            )
                .into_response()
        }
    }
}

async fn respond(
    state: &ApiState,
    parsed: protocol::ParsedRequest,
    protocol: ApiProtocol,
    fallback: Option<String>,
    session_id: Option<String>,
) -> Result<Response> {
    let id = format!("external-api:{}", uuid::Uuid::new_v4());
    let invocation = ModelInvocation {
        call_id: id.clone(),
        run_id: id.clone(),
        conversation_id: session_id.unwrap_or_else(|| id.clone()),
        provider_call_index: 0,
        request: parsed.request,
    };
    let cancellation = CancellationToken::new();
    let mut stream = refusal::stream(
        state.protocol.clone(),
        invocation,
        cancellation.clone(),
        fallback,
    );
    if parsed.stream {
        // Peek before opening SSE so non-retryable rejections (429/cooldown, 400, 401)
        // return an HTTP 4xx status instead of `HTTP 200` + `response.failed`, which
        // makes Codex loop through 5 reconnects (`Reconectando 5/5`).
        let mut initial_items = Vec::new();
        let peek_deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        while let Ok(Some(item)) = tokio::time::timeout_at(peek_deadline, stream.next()).await {
            match item {
                Ok(event @ ModelEvent::Start { .. }) => {
                    initial_items.push(Ok(event));
                }
                Ok(event) => {
                    initial_items.push(Ok(event));
                    break;
                }
                Err(error) => {
                    let (status, kind, code) = output::response_error_classification(&error);
                    if status.is_client_error() {
                        return Ok((
                            status,
                            Json(json!({
                                "error": {
                                    "message": error.to_string(),
                                    "type": kind,
                                    "code": code,
                                }
                            })),
                        )
                            .into_response());
                    }
                    initial_items.push(Err(error));
                    break;
                }
            }
        }
        Ok(output::streamed(
            protocol,
            initial_items,
            stream,
            cancellation,
            id,
            parsed.public_model_id,
            parsed.responses_tools,
        ))
    } else {
        output::complete(
            protocol,
            stream,
            &id,
            &parsed.public_model_id,
            parsed.responses_tools,
        )
        .await
        .map(IntoResponse::into_response)
    }
}

fn effective_latency(
    protocol: ApiProtocol,
    body: &Value,
    model_supports_fast: bool,
    parsed_latency: crate::model::ModelLatency,
) -> crate::model::ModelLatency {
    if model_supports_fast && protocol::explicit_latency(protocol, body).is_none() {
        crate::model::ModelLatency::Fast
    } else {
        parsed_latency
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ModelLatency;

    #[test]
    fn defaults_to_fast_when_model_supports_fast_across_chat_messages_and_responses() {
        for protocol in [
            ApiProtocol::Chat,
            ApiProtocol::Messages,
            ApiProtocol::Responses,
        ] {
            let empty = json!({"model": "m"});
            assert_eq!(
                effective_latency(protocol, &empty, true, ModelLatency::Standard),
                ModelLatency::Fast,
                "{protocol:?} should default to Fast when model offers fast mode"
            );
            assert_eq!(
                effective_latency(protocol, &empty, false, ModelLatency::Standard),
                ModelLatency::Standard,
                "{protocol:?} should stay Standard when model does not offer fast mode"
            );
            let opt_out = json!({"model": "m", "service_tier": "flex"});
            assert_eq!(
                effective_latency(protocol, &opt_out, true, ModelLatency::Standard),
                ModelLatency::Standard,
                "{protocol:?} must honor explicit standard/flex opt-out"
            );
        }
        let messages_opt_out = json!({"model": "m", "speed": "standard"});
        assert_eq!(
            effective_latency(
                ApiProtocol::Messages,
                &messages_opt_out,
                true,
                ModelLatency::Standard
            ),
            ModelLatency::Standard
        );
    }
}
