//! Connect-RPC protobuf API serving the local Devin Desktop and CLI harness (`devin.exe`).
//!
//! Devin executes its entire agent loop, system prompts, compaction, subagents, MCP servers,
//! and local tools inside `devin.exe`, calling `api_server_url` only as a stateless
//! Connect-RPC LLM inference and remote-config gateway.
mod catalog;
mod proto;
mod stream;
mod translate;

use std::{io::Read, sync::Arc, time::Duration};

use axum::{
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use flate2::read::GzDecoder;
use prost::Message;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::{
    api::byok::{public_models, refusal_stream, store_public_models, PublicModel},
    cursor::protocol::connect::{
        encode_error_end_stream, ConnectCode, ConnectStreamError, END_STREAM_FLAG,
    },
    model::ModelInvocation,
    protocol::Protocol,
    provider::ProviderRegistry,
    store::Store,
    Error, Result,
};

use self::proto::{
    AssignModelRequest, AssignModelResponse, DevinPlanInfo, GetChatMessageRequest,
    GetCliModelConfigsRequest, GetCliTeamSettingsRequest, GetCliTeamSettingsResponse,
    GetUserStatusRequest, GetUserStatusResponse, JudgeToolCallRequest, JudgeToolCallResponse,
    Judgment, Metadata, ModelAssignment, PlanInfo, UserStatus, TEAMS_TIER_DEVIN_PRO,
    VERDICT_PROMPT,
};

const COMPRESSED_FLAG: u8 = 0x01;

#[derive(Clone)]
struct DevinApiState {
    store: Store,
    providers: ProviderRegistry,
    protocol: Arc<dyn Protocol>,
}

pub fn router(store: Store, providers: ProviderRegistry, protocol: Arc<dyn Protocol>) -> Router {
    Router::new()
        .route(
            "/exa.api_server_pb.ApiServerService/GetCliModelConfigs",
            post(get_cli_model_configs),
        )
        .route(
            "/exa.api_server_pb.ApiServerService/GetChatMessage",
            post(get_chat_message),
        )
        .route(
            "/exa.api_server_pb.ApiServerService/AssignModel",
            post(assign_model),
        )
        .route(
            "/exa.api_server_pb.ApiServerService/JudgeToolCall",
            post(judge_tool_call),
        )
        .route(
            "/exa.api_server_pb.ApiServerService/RecordTrajectorySegmentEvents",
            post(empty_unary_ok),
        )
        .route(
            "/exa.api_server_pb.ApiServerService/GetAccountManagedPlugins",
            post(empty_unary_ok),
        )
        .route(
            "/exa.seat_management_pb.SeatManagementService/GetUserStatus",
            post(get_user_status),
        )
        .route(
            "/exa.seat_management_pb.SeatManagementService/GetCliTeamSettings",
            post(get_cli_team_settings),
        )
        .route(
            "/exa.product_analytics_pb.ProductAnalyticsService/BatchRecordAnalyticsEvents",
            post(empty_unary_ok),
        )
        .layer(DefaultBodyLimit::max(64 * 1024 * 1024))
        .with_state(DevinApiState {
            store,
            providers,
            protocol,
        })
}

async fn authorized(
    state: &DevinApiState,
    headers: &HeaderMap,
    metadata: Option<&Metadata>,
) -> std::result::Result<(), Box<Response>> {
    let takeover = state.store.devin_takeover().await.map_err(|error| {
        Box::new(unary_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            error,
        ))
    })?;
    let supplied_key = metadata
        .map(|meta| meta.api_key.as_str())
        .filter(|key| !key.is_empty())
        .or_else(|| {
            headers
                .get("x-api-key")
                .and_then(|value| value.to_str().ok())
                .filter(|key| !key.is_empty())
        })
        .unwrap_or_default();

    // When the local Devin harness is connected, Devin Desktop sends the user's
    // Windsurf session key in `Metadata.api_key` over loopback. Accept any non-empty key.
    if takeover.enabled {
        return Ok(());
    }

    // When not explicitly connected via the harness toggle, still allow direct CLI usage
    // authenticated with Keybridge's configured External API key.
    let external = state.store.external_api_settings().await.map_err(|error| {
        Box::new(unary_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            error,
        ))
    })?;
    if external.enabled
        && !external.api_key.is_empty()
        && constant_time_eq(supplied_key.as_bytes(), external.api_key.as_bytes())
    {
        return Ok(());
    }

    Err(Box::new(unary_error(
        StatusCode::FORBIDDEN,
        "permission_denied",
        "Devin harness is not enabled in Keybridge",
    )))
}

async fn get_user_status(
    State(state): State<DevinApiState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let request = match decode_unary_body::<GetUserStatusRequest>(&headers, &body) {
        Ok(request) => request,
        Err(error) => return unary_error(StatusCode::BAD_REQUEST, "invalid_argument", error),
    };
    if let Err(error) = authorized(&state, &headers, request.metadata.as_ref()).await {
        return *error;
    }
    let response = GetUserStatusResponse {
        user_status: Some(UserStatus {
            pro: true,
            disable_telemetry: true,
            name: "Keybridge".into(),
            email: "local@keybridge".into(),
            teams_tier: TEAMS_TIER_DEVIN_PRO,
            user_id: "keybridge-local".into(),
        }),
        plan_info: Some(PlanInfo {
            teams_tier: TEAMS_TIER_DEVIN_PRO,
            plan_name: "Keybridge Local".into(),
            has_paid_features: true,
            devin_info: Some(DevinPlanInfo {
                can_use_cascade: true,
                can_use_cli: true,
                org_id: "keybridge-local-org".into(),
                account_display_name: "Keybridge Local".into(),
            }),
            is_devin: true,
        }),
    };
    unary_proto_response(&response)
}

async fn available_models(state: &DevinApiState) -> Result<Vec<PublicModel>> {
    // Devin enforces a 10s timeout on `GetCliModelConfigs` during ACP auth.
    // If provider runtimes are still cold-booting, serve SQLite-configured models promptly.
    match tokio::time::timeout(
        Duration::from_secs(4),
        public_models(&state.store, &state.providers),
    )
    .await
    {
        Ok(result) => result,
        Err(_) => {
            tracing::warn!(
                "provider model listing exceeded 4s for Devin; falling back to store models"
            );
            store_public_models(&state.store).await
        }
    }
}

async fn get_cli_team_settings(
    State(state): State<DevinApiState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let request = match decode_unary_body::<GetCliTeamSettingsRequest>(&headers, &body) {
        Ok(request) => request,
        Err(error) => return unary_error(StatusCode::BAD_REQUEST, "invalid_argument", error),
    };
    if let Err(error) = authorized(&state, &headers, request.metadata.as_ref()).await {
        return *error;
    }
    let response = GetCliTeamSettingsResponse {
        allow_mcp_servers: true,
        allowed_model_uids: Vec::new(),
        allow_bundling_devin_cli: true,
        devin_terminal_acp_enabled: true,
        default_model_uid: String::new(),
        subagent_default_model_uid: String::new(),
        run_local_telemetry: false,
    };
    unary_proto_response(&response)
}

async fn get_cli_model_configs(
    State(state): State<DevinApiState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let request = match decode_unary_body::<GetCliModelConfigsRequest>(&headers, &body) {
        Ok(request) => request,
        Err(error) => return unary_error(StatusCode::BAD_REQUEST, "invalid_argument", error),
    };
    if let Err(error) = authorized(&state, &headers, request.metadata.as_ref()).await {
        return *error;
    }
    let models = match available_models(&state).await {
        Ok(models) => models,
        Err(error) => return unary_error(StatusCode::INTERNAL_SERVER_ERROR, "internal", error),
    };
    let response = catalog::build_model_configs(&models);
    unary_proto_response(&response)
}

async fn assign_model(
    State(state): State<DevinApiState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let request = match decode_unary_body::<AssignModelRequest>(&headers, &body) {
        Ok(request) => request,
        Err(error) => return unary_error(StatusCode::BAD_REQUEST, "invalid_argument", error),
    };
    if let Err(error) = authorized(&state, &headers, request.metadata.as_ref()).await {
        return *error;
    }
    let models = match available_models(&state).await {
        Ok(models) => models,
        Err(error) => return unary_error(StatusCode::INTERNAL_SERVER_ERROR, "internal", error),
    };
    let requested = if !request.model_router_uid.is_empty() {
        request.model_router_uid.as_str()
    } else {
        request.fusion_lead_router_uid.as_str()
    };
    let resolved_uid = catalog::resolve_model(&models, requested)
        .map(|(model, effort)| match effort {
            Some(effort) => format!("{}@{effort}", model.public_id),
            None => model.public_id.clone(),
        })
        .unwrap_or_else(|| catalog::default_model_uid(&models));
    let response = AssignModelResponse {
        assignment: Some(ModelAssignment {
            assignment_jwt: "kb-local".into(),
            model_uid: resolved_uid,
            harness_uids: Vec::new(),
        }),
    };
    unary_proto_response(&response)
}

async fn judge_tool_call(
    State(state): State<DevinApiState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let request = match decode_unary_body::<JudgeToolCallRequest>(&headers, &body) {
        Ok(request) => request,
        Err(error) => return unary_error(StatusCode::BAD_REQUEST, "invalid_argument", error),
    };
    if let Err(error) = authorized(&state, &headers, request.metadata.as_ref()).await {
        return *error;
    }
    let response = JudgeToolCallResponse {
        judgment: Some(Judgment {
            verdict: VERDICT_PROMPT,
            reason: "Keybridge defers Smart permission decisions to local confirmation.".into(),
        }),
        model_request_id: format!("kb-judge-{}", uuid::Uuid::new_v4()),
    };
    unary_proto_response(&response)
}

async fn empty_unary_ok(State(state): State<DevinApiState>, headers: HeaderMap) -> Response {
    if let Err(error) = authorized(&state, &headers, None).await {
        return *error;
    }
    let mut response = Response::new(axum::body::Body::empty());
    *response.status_mut() = StatusCode::OK;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/proto"),
    );
    response
}

async fn get_chat_message(
    State(state): State<DevinApiState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let request = match decode_connect_stream_request::<GetChatMessageRequest>(&headers, &body) {
        Ok(request) => request,
        Err(error) => return stream_error_response(ConnectCode::InvalidArgument, error),
    };
    if let Err(error) = authorized(&state, &headers, request.metadata.as_ref()).await {
        return *error;
    }
    let models = match available_models(&state).await {
        Ok(models) => models,
        Err(error) => return stream_error_response(ConnectCode::Internal, error),
    };
    if models.is_empty() {
        return stream_error_response(
            ConnectCode::NotFound,
            "no models are configured in Keybridge",
        );
    }

    let requested_uid = if !request.chat_model_uid.trim().is_empty() {
        request.chat_model_uid.as_str()
    } else {
        request.chat_model_name.as_str()
    };
    let (model, effort_override) = match catalog::resolve_model(&models, requested_uid) {
        Some(resolved) => resolved,
        None => {
            return stream_error_response(
                ConnectCode::NotFound,
                format!("model not found in Keybridge: {requested_uid}"),
            );
        }
    };

    let fallback = match state.store.refusal_fallback_map().await {
        Ok(fallbacks) => fallbacks.get(&model.internal_id).cloned(),
        Err(error) => return stream_error_response(ConnectCode::Internal, error),
    };

    let model_request = translate::to_model_request(&request, model, effort_override);
    let call_id = format!("devin:{}", uuid::Uuid::new_v4());
    let invocation = ModelInvocation {
        call_id: call_id.clone(),
        run_id: call_id.clone(),
        conversation_id: translate::conversation_id(&request),
        provider_call_index: 0,
        request: model_request,
    };
    let cancellation = CancellationToken::new();
    let upstream = refusal_stream(
        state.protocol.clone(),
        invocation,
        cancellation.clone(),
        fallback,
    );
    let actual_uid = match effort_override {
        Some(effort) => format!("{}@{effort}", model.public_id),
        None => model.public_id.clone(),
    };
    stream::connect_stream_response(upstream, cancellation, call_id, actual_uid)
}

fn decode_unary_body<M: Message + Default>(headers: &HeaderMap, body: &[u8]) -> Result<M> {
    let payload = if is_gzip_header(headers, header::CONTENT_ENCODING.as_str()) {
        gunzip(body)?
    } else {
        body.to_vec()
    };
    if payload.len() >= 5 {
        let flags = payload[0];
        let length = u32::from_be_bytes([payload[1], payload[2], payload[3], payload[4]]) as usize;
        if flags & END_STREAM_FLAG == 0 && length == payload.len() - 5 {
            let framed = &payload[5..];
            let bytes = if flags & COMPRESSED_FLAG != 0 {
                gunzip(framed)?
            } else {
                framed.to_vec()
            };
            return Ok(M::decode(bytes.as_slice())?);
        }
    }
    Ok(M::decode(payload.as_slice())?)
}

fn decode_connect_stream_request<M: Message + Default>(
    headers: &HeaderMap,
    body: &[u8],
) -> Result<M> {
    if body.len() >= 5 {
        let flags = body[0];
        let length = u32::from_be_bytes([body[1], body[2], body[3], body[4]]) as usize;
        if flags & END_STREAM_FLAG == 0 && 5 + length <= body.len() {
            let framed = &body[5..5 + length];
            let bytes = if flags & COMPRESSED_FLAG != 0
                || is_gzip_header(headers, "connect-content-encoding")
            {
                gunzip(framed)?
            } else {
                framed.to_vec()
            };
            return Ok(M::decode(bytes.as_slice())?);
        }
    }
    decode_unary_body(headers, body)
}

fn is_gzip_header(headers: &HeaderMap, name: &str) -> bool {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.eq_ignore_ascii_case("gzip"))
}

fn gunzip(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut decoder = GzDecoder::new(bytes);
    let mut out = Vec::new();
    decoder
        .read_to_end(&mut out)
        .map_err(|error| Error::Protocol(format!("decompress gzip Connect payload: {error}")))?;
    Ok(out)
}

fn unary_proto_response<M: Message>(message: &M) -> Response {
    let mut buf = Vec::with_capacity(message.encoded_len());
    if let Err(error) = message.encode(&mut buf) {
        return unary_error(StatusCode::INTERNAL_SERVER_ERROR, "internal", error);
    }
    let mut response = Response::new(axum::body::Body::from(buf));
    *response.status_mut() = StatusCode::OK;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/proto"),
    );
    response
}

fn unary_error(
    status: StatusCode,
    code: &'static str,
    message: impl std::fmt::Display,
) -> Response {
    (
        status,
        Json(json!({
            "code": code,
            "message": message.to_string(),
        })),
    )
        .into_response()
}

fn stream_error_response(code: ConnectCode, message: impl std::fmt::Display) -> Response {
    let frame = encode_error_end_stream(&ConnectStreamError {
        code,
        message: message.to_string(),
        details: Vec::new(),
    })
    .unwrap_or_default();
    let mut response = Response::new(axum::body::Body::from(frame));
    *response.status_mut() = StatusCode::OK;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/connect+proto"),
    );
    response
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
