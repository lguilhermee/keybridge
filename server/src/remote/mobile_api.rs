//! Phone-facing HTTP JSON + SSE API (`/remote/*`) served on the opt-in LAN listener.
//! Translates authenticated phone requests into `agent.v1.AgentHostService` protobuf calls
//! over the active `ConnectTarget` HTTP/2 BiDi tunnel in `RemoteHub`.
use std::{convert::Infallible, time::Duration};

use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, HeaderValue, Response, StatusCode},
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Redirect,
    },
    routing::{get, post},
    Json, Router,
};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use futures_util::Stream;
use prost::Message;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    cursor::protocol::proto::agent::v1 as pb,
    remote::hub::{PairPollOutcome, PairStartOutcome, RemoteHub},
    Error, Result,
};

const SESSION_COOKIE_NAME: &str = "kb_remote_session";
const MOBILE_INDEX_HTML: &str = include_str!("../../assets/remote/index.html");

pub fn router(hub: RemoteHub) -> Router {
    Router::new()
        .route("/", get(|| async { Redirect::temporary("/remote/") }))
        .route("/remote", get(|| async { Redirect::temporary("/remote/") }))
        .route("/remote/", get(serve_index))
        .route("/remote/pair", get(serve_index))
        .route("/remote/api/pair/start", post(pair_start))
        .route("/remote/api/pair/status", get(pair_status))
        .route("/remote/api/logout", post(logout))
        .route("/remote/api/targets", get(list_targets))
        .route("/remote/api/models", get(list_models))
        .route("/remote/api/workspaces", get(list_workspaces))
        .route(
            "/remote/api/sessions",
            get(list_sessions).post(create_session),
        )
        .route("/remote/api/sessions/stream", get(watch_sessions_sse))
        .route(
            "/remote/api/sessions/{session_id}/stream",
            get(attach_session_sse),
        )
        .route(
            "/remote/api/sessions/{session_id}/blobs",
            post(get_session_blobs),
        )
        .route(
            "/remote/api/sessions/{session_id}/message",
            post(send_message),
        )
        .route(
            "/remote/api/sessions/{session_id}/interrupt",
            post(interrupt_turn),
        )
        .route(
            "/remote/api/sessions/{session_id}/queued/{turn_id}/cancel",
            post(cancel_queued_turn),
        )
        .route(
            "/remote/api/sessions/{session_id}/interactions/{interaction_id}/respond",
            post(respond_to_interaction),
        )
        .route("/remote/api/file", post(read_file))
        .with_state(hub)
}

async fn serve_index() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        MOBILE_INDEX_HTML,
    )
}

#[derive(Debug, Deserialize)]
struct PairStartInput {
    code: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    target_id: Option<String>,
}

async fn pair_start(
    State(hub): State<RemoteHub>,
    Json(input): Json<PairStartInput>,
) -> Result<Response<axum::body::Body>> {
    let outcome = hub
        .start_phone_pairing(&input.code, &input.label, input.target_id.as_deref())
        .await?;
    let mut response = Json::<PairStartOutcome>(outcome.clone()).into_response();
    if let Some(ref token) = outcome.token {
        attach_session_cookie(&mut response, token);
    }
    Ok(response)
}

#[derive(Debug, Deserialize)]
struct PairStatusQuery {
    challenge_id: String,
    poll_token: String,
}

async fn pair_status(
    State(hub): State<RemoteHub>,
    Query(query): Query<PairStatusQuery>,
) -> Result<Response<axum::body::Body>> {
    let outcome = hub
        .poll_phone_pairing(&query.challenge_id, &query.poll_token)
        .await?;
    let mut response = Json::<PairPollOutcome>(outcome.clone()).into_response();
    if let Some(ref token) = outcome.token {
        attach_session_cookie(&mut response, token);
    }
    Ok(response)
}

async fn logout(
    State(hub): State<RemoteHub>,
    headers: HeaderMap,
) -> Result<Response<axum::body::Body>> {
    if let Some(token) = extract_token(&headers, None) {
        if let Some(record) = hub.authenticate_token(&token).await? {
            let _ = hub.revoke_device(&record.controller_id).await;
        }
    }
    let mut response = Json(json!({ "ok": true })).into_response();
    clear_session_cookie(&mut response);
    Ok(response)
}

fn attach_session_cookie(response: &mut Response<axum::body::Body>, token: &str) {
    let value = format!("{SESSION_COOKIE_NAME}={token}; Path=/remote; HttpOnly; SameSite=Strict");
    if let Ok(header_val) = HeaderValue::from_str(&value) {
        response
            .headers_mut()
            .append(header::SET_COOKIE, header_val);
    }
}

fn clear_session_cookie(response: &mut Response<axum::body::Body>) {
    let value =
        format!("{SESSION_COOKIE_NAME}=; Path=/remote; Max-Age=0; HttpOnly; SameSite=Strict");
    if let Ok(header_val) = HeaderValue::from_str(&value) {
        response
            .headers_mut()
            .append(header::SET_COOKIE, header_val);
    }
}

fn extract_token(headers: &HeaderMap, query_token: Option<&str>) -> Option<String> {
    if let Some(auth) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        if let Some(token) = auth
            .strip_prefix("Bearer ")
            .or_else(|| auth.strip_prefix("bearer "))
        {
            let trimmed = token.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    if let Some(cookie_header) = headers.get(header::COOKIE).and_then(|v| v.to_str().ok()) {
        for part in cookie_header.split(';') {
            let trimmed = part.trim();
            if let Some(value) = trimmed.strip_prefix(&format!("{SESSION_COOKIE_NAME}=")) {
                let value = value.trim();
                if !value.is_empty() {
                    return Some(value.to_owned());
                }
            }
        }
    }
    query_token
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

async fn require_auth(
    hub: &RemoteHub,
    headers: &HeaderMap,
    query_token: Option<&str>,
) -> std::result::Result<crate::store::RemoteControllerRecord, Box<Response<axum::body::Body>>> {
    let Some(token) = extract_token(headers, query_token) else {
        return Err(Box::new(unauthorized_response(
            "missing remote device authentication",
        )));
    };
    match hub.authenticate_token(&token).await {
        Ok(Some(record)) => Ok(record),
        Ok(None) => Err(Box::new(unauthorized_response(
            "invalid or revoked device token",
        ))),
        Err(error) => Err(Box::new(error.into_response())),
    }
}

fn unauthorized_response(message: &str) -> Response<axum::body::Body> {
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({ "code": "unauthenticated", "message": message })),
    )
        .into_response()
}

#[derive(Debug, Deserialize, Default)]
struct TargetQuery {
    #[serde(default)]
    target_id: Option<String>,
    #[serde(default)]
    token: Option<String>,
}

async fn list_targets(
    State(hub): State<RemoteHub>,
    headers: HeaderMap,
    Query(query): Query<TargetQuery>,
) -> Response<axum::body::Body> {
    if let Err(resp) = require_auth(&hub, &headers, query.token.as_deref()).await {
        return *resp;
    }
    match hub.list_targets().await {
        Ok(targets) => {
            let list: Vec<Value> = targets
                .into_iter()
                .map(|t| {
                    json!({
                        "target_id": t.target_id,
                        "display_name": t.display_name,
                        "online": t.online,
                        "agent_host_version": t.agent_host_version,
                    })
                })
                .collect();
            Json(json!({ "targets": list })).into_response()
        }
        Err(err) => err.into_response(),
    }
}

async fn list_models(
    State(hub): State<RemoteHub>,
    headers: HeaderMap,
    Query(query): Query<TargetQuery>,
) -> Response<axum::body::Body> {
    if let Err(resp) = require_auth(&hub, &headers, query.token.as_deref()).await {
        return *resp;
    }
    let mut models = Vec::new();
    if let Ok(configured) = hub.store().models().await {
        for m in configured {
            models.push(json!({
                "id": m.model_hash,
                "name": m.display_name,
                "provider": m.group_name.unwrap_or_else(|| "BYOK".into()),
            }));
        }
    }
    if let Ok(combos) = hub.store().combos().await {
        for combo in combos {
            models.push(json!({
                "id": combo.combo_id,
                "name": combo.display_name,
                "provider": "Combo",
            }));
        }
    }
    if let Some(providers) = hub.providers() {
        for m in providers.configured_models().await {
            models.push(json!({
                "id": m.id,
                "name": m.display_name,
                "provider": m.provider_name,
            }));
        }
    }
    Json(json!({ "models": models })).into_response()
}

async fn list_workspaces(
    State(hub): State<RemoteHub>,
    headers: HeaderMap,
    Query(query): Query<TargetQuery>,
) -> Response<axum::body::Body> {
    if let Err(resp) = require_auth(&hub, &headers, query.token.as_deref()).await {
        return *resp;
    }
    let target_id = match hub.resolve_target_id(query.target_id.as_deref()).await {
        Ok(id) => id,
        Err(err) => return err.into_response(),
    };
    let req = pb::ListAgentHostWorkspacesRequest {};
    match hub
        .call_agent_host_proto::<_, pb::ListAgentHostWorkspacesResponse>(
            &target_id,
            "/agent.v1.AgentHostService/ListWorkspaces",
            &req,
        )
        .await
    {
        Ok(resp) => {
            let mut workspaces = Vec::new();
            for ws in resp.workspaces {
                let primary = ws
                    .display_path
                    .clone()
                    .or_else(|| ws.workspace_paths.first().cloned())
                    .unwrap_or_default();
                let name = primary
                    .rsplit(['/', '\\'])
                    .find(|s| !s.is_empty())
                    .unwrap_or(&primary)
                    .to_owned();
                workspaces.push(json!({
                    "path": primary,
                    "name": name,
                    "workspace_paths": ws.workspace_paths,
                }));
            }
            Json(json!({ "workspaces": workspaces })).into_response()
        }
        Err(err) => err.into_response(),
    }
}

#[derive(Debug, Deserialize, Default)]
struct ListSessionsQuery {
    #[serde(default)]
    target_id: Option<String>,
    #[serde(default)]
    limit: Option<u32>,
    #[serde(default)]
    token: Option<String>,
}

async fn list_sessions(
    State(hub): State<RemoteHub>,
    headers: HeaderMap,
    Query(query): Query<ListSessionsQuery>,
) -> Response<axum::body::Body> {
    if let Err(resp) = require_auth(&hub, &headers, query.token.as_deref()).await {
        return *resp;
    }
    let target_id = match hub.resolve_target_id(query.target_id.as_deref()).await {
        Ok(id) => id,
        Err(err) => return err.into_response(),
    };
    let req = pb::ListAgentHostSessionsRequest {
        limit: Some(query.limit.unwrap_or(50).clamp(1, 200)),
        all_workspaces: Some(true),
        include_archived: Some(false),
        ..Default::default()
    };
    match hub
        .call_agent_host_proto::<_, pb::ListAgentHostSessionsResponse>(
            &target_id,
            "/agent.v1.AgentHostService/ListSessions",
            &req,
        )
        .await
    {
        Ok(resp) => {
            let sessions: Vec<Value> = resp.sessions.iter().map(serialize_session).collect();
            Json(json!({ "sessions": sessions })).into_response()
        }
        Err(err) => err.into_response(),
    }
}

async fn watch_sessions_sse(
    State(hub): State<RemoteHub>,
    headers: HeaderMap,
    Query(query): Query<TargetQuery>,
) -> Response<axum::body::Body> {
    if let Err(resp) = require_auth(&hub, &headers, query.token.as_deref()).await {
        return *resp;
    }
    let target_id = match hub.resolve_target_id(query.target_id.as_deref()).await {
        Ok(id) => id,
        Err(err) => return err.into_response(),
    };
    let req = pb::WatchAgentHostSessionsRequest {
        all_workspaces: Some(true),
        include_archived: Some(false),
        ..Default::default()
    };
    let guard = match hub
        .call_stream(
            &target_id,
            "/agent.v1.AgentHostService/WatchSessions",
            req.encode_to_vec(),
        )
        .await
    {
        Ok(guard) => guard,
        Err(err) => return err.into_response(),
    };

    let stream = async_stream::stream! {
        let mut guard = guard;
        while let Some(item) = guard.rx.recv().await {
            match item {
                Ok(bytes) => {
                    if let Ok(ev) = pb::WatchAgentHostSessionsEvent::decode(bytes.as_slice()) {
                        if ev.keepalive.unwrap_or(false) && ev.event.is_none() {
                            yield Ok::<Event, Infallible>(Event::default().event("keepalive").data("{}"));
                            continue;
                        }
                        if let Some(kind) = ev.event {
                            match kind {
                                pb::watch_agent_host_sessions_event::Event::Snapshot(snap) => {
                                    let sessions: Vec<Value> = snap.sessions.iter().map(serialize_session).collect();
                                    let data = json!({ "sessions": sessions }).to_string();
                                    yield Ok(Event::default().event("snapshot").data(data));
                                }
                                pb::watch_agent_host_sessions_event::Event::Added(added) => {
                                    if let Some(session) = added.session.as_ref() {
                                        let data = json!({ "session": serialize_session(session) }).to_string();
                                        yield Ok(Event::default().event("added").data(data));
                                    }
                                }
                                pb::watch_agent_host_sessions_event::Event::Updated(updated) => {
                                    if let Some(session) = updated.session.as_ref() {
                                        let data = json!({ "session": serialize_session(session) }).to_string();
                                        yield Ok(Event::default().event("updated").data(data));
                                    }
                                }
                                pb::watch_agent_host_sessions_event::Event::Deleted(deleted) => {
                                    let data = json!({ "session_id": deleted.session_id }).to_string();
                                    yield Ok(Event::default().event("deleted").data(data));
                                }
                            }
                        }
                    }
                }
                Err(err_msg) => {
                    let data = json!({ "message": err_msg }).to_string();
                    yield Ok(Event::default().event("error").data(data));
                    guard.mark_finished();
                    break;
                }
            }
        }
        guard.mark_finished();
    };

    sse_response(stream)
}

#[derive(Debug, Deserialize)]
struct CreateSessionInput {
    #[serde(default)]
    target_id: Option<String>,
    #[serde(default)]
    workspace_paths: Vec<String>,
    #[serde(default)]
    session_id: Option<String>,
}

async fn create_session(
    State(hub): State<RemoteHub>,
    headers: HeaderMap,
    Json(input): Json<CreateSessionInput>,
) -> Response<axum::body::Body> {
    if let Err(resp) = require_auth(&hub, &headers, None).await {
        return *resp;
    }
    let target_id = match hub.resolve_target_id(input.target_id.as_deref()).await {
        Ok(id) => id,
        Err(err) => return err.into_response(),
    };
    let session_id = input
        .session_id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let req = pb::CreateAgentHostSessionRequest {
        session_id: session_id.clone(),
        session_options: Some(pb::AgentHostSessionOptions {
            workspace_paths: input.workspace_paths,
            ..Default::default()
        }),
        client_instance_id: "keybridge-remote".into(),
        location: Some(pb::create_agent_host_session_request::Location::Local(
            pb::AgentHostLocalSession {},
        )),
        ..Default::default()
    };
    match hub
        .call_agent_host_proto::<_, pb::CreateAgentHostSessionResponse>(
            &target_id,
            "/agent.v1.AgentHostService/CreateSession",
            &req,
        )
        .await
    {
        Ok(_) => Json(json!({ "session_id": session_id })).into_response(),
        Err(err) => err.into_response(),
    }
}

#[derive(Debug, Deserialize, Default)]
struct AttachSessionQuery {
    #[serde(default)]
    target_id: Option<String>,
    #[serde(default)]
    last_event_id: Option<u64>,
    #[serde(default)]
    token: Option<String>,
}

async fn attach_session_sse(
    State(hub): State<RemoteHub>,
    headers: HeaderMap,
    Path(session_id): Path<String>,
    Query(query): Query<AttachSessionQuery>,
) -> Response<axum::body::Body> {
    if let Err(resp) = require_auth(&hub, &headers, query.token.as_deref()).await {
        return *resp;
    }
    let target_id = match hub.resolve_target_id(query.target_id.as_deref()).await {
        Ok(id) => id,
        Err(err) => return err.into_response(),
    };
    let req = pb::AttachAgentHostSessionRequest {
        session_id,
        last_event_id: query.last_event_id,
        client_instance_id: "keybridge-remote".into(),
        ..Default::default()
    };
    let guard = match hub
        .call_stream(
            &target_id,
            "/agent.v1.AgentHostService/AttachSession",
            req.encode_to_vec(),
        )
        .await
    {
        Ok(guard) => guard,
        Err(err) => return err.into_response(),
    };

    let stream = async_stream::stream! {
        let mut guard = guard;
        while let Some(item) = guard.rx.recv().await {
            match item {
                Ok(bytes) => {
                    if let Ok(ev) = pb::AgentHostSessionEvent::decode(bytes.as_slice()) {
                        if ev.keepalive.unwrap_or(false) && ev.event.is_none() {
                            yield Ok::<Event, Infallible>(Event::default().event("keepalive").data("{}"));
                            continue;
                        }
                        let normalized = normalize_session_event(&ev);
                        yield Ok(
                            Event::default()
                                .id(ev.event_id.to_string())
                                .event("event")
                                .data(normalized.to_string()),
                        );
                    }
                }
                Err(err_msg) => {
                    let data = json!({ "message": err_msg }).to_string();
                    yield Ok(Event::default().event("error").data(data));
                    guard.mark_finished();
                    break;
                }
            }
        }
        guard.mark_finished();
    };

    sse_response(stream)
}

#[derive(Debug, Deserialize)]
struct GetBlobsInput {
    #[serde(default)]
    target_id: Option<String>,
    blob_ids: Vec<String>,
}

async fn get_session_blobs(
    State(hub): State<RemoteHub>,
    headers: HeaderMap,
    Path(session_id): Path<String>,
    Json(input): Json<GetBlobsInput>,
) -> Response<axum::body::Body> {
    if let Err(resp) = require_auth(&hub, &headers, None).await {
        return *resp;
    }
    let target_id = match hub.resolve_target_id(input.target_id.as_deref()).await {
        Ok(id) => id,
        Err(err) => return err.into_response(),
    };
    let mut decoded_ids = Vec::with_capacity(input.blob_ids.len());
    for raw in &input.blob_ids {
        match BASE64.decode(raw.trim()) {
            Ok(bytes) => decoded_ids.push(bytes),
            Err(error) => {
                return Error::Config(format!("invalid base64 blob_id: {error}")).into_response();
            }
        }
    }
    let req = pb::GetAgentHostSessionBlobsRequest {
        session_id: session_id.clone(),
        blob_ids: decoded_ids,
        max_response_bytes: Some(8 * 1024 * 1024),
    };
    let resp = match hub
        .call_agent_host_proto::<_, pb::GetAgentHostSessionBlobsResponse>(
            &target_id,
            "/agent.v1.AgentHostService/GetSessionBlobs",
            &req,
        )
        .await
    {
        Ok(resp) => resp,
        Err(err) => return err.into_response(),
    };

    // Build map of returned blobs and resolve child blobs for turns if needed.
    let mut blob_map: std::collections::HashMap<Vec<u8>, Vec<u8>> = resp
        .blobs
        .iter()
        .map(|b| (b.blob_id.clone(), b.data.clone()))
        .collect();

    // Collect referenced child blob IDs (user_message + steps) from decoded turns.
    let mut child_ids = Vec::new();
    for blob in &resp.blobs {
        if let Ok(turn) = pb::ConversationTurnStructure::decode(blob.data.as_slice()) {
            if let Some(pb::conversation_turn_structure::Turn::AgentConversationTurn(agent_turn)) =
                turn.turn
            {
                if !agent_turn.user_message.is_empty()
                    && !blob_map.contains_key(&agent_turn.user_message)
                {
                    child_ids.push(agent_turn.user_message);
                }
                for step_id in agent_turn.steps {
                    if !step_id.is_empty() && !blob_map.contains_key(&step_id) {
                        child_ids.push(step_id);
                    }
                }
            }
        }
    }
    if !child_ids.is_empty() {
        let child_req = pb::GetAgentHostSessionBlobsRequest {
            session_id,
            blob_ids: child_ids,
            max_response_bytes: Some(8 * 1024 * 1024),
        };
        if let Ok(child_resp) = hub
            .call_agent_host_proto::<_, pb::GetAgentHostSessionBlobsResponse>(
                &target_id,
                "/agent.v1.AgentHostService/GetSessionBlobs",
                &child_req,
            )
            .await
        {
            for b in child_resp.blobs {
                blob_map.insert(b.blob_id, b.data);
            }
        }
    }

    let blobs: Vec<Value> = resp
        .blobs
        .iter()
        .map(|b| decode_blob_to_json(&b.blob_id, &b.data, &blob_map))
        .collect();

    Json(json!({ "blobs": blobs })).into_response()
}

#[derive(Debug, Deserialize)]
struct SendMessageInput {
    #[serde(default)]
    target_id: Option<String>,
    text: String,
    #[serde(default)]
    model_id: Option<String>,
    #[serde(default)]
    mode: Option<String>,
}

async fn send_message(
    State(hub): State<RemoteHub>,
    headers: HeaderMap,
    Path(session_id): Path<String>,
    Json(input): Json<SendMessageInput>,
) -> Response<axum::body::Body> {
    if let Err(resp) = require_auth(&hub, &headers, None).await {
        return *resp;
    }
    if input.text.trim().is_empty() {
        return Error::Config("message text cannot be empty".into()).into_response();
    }
    let target_id = match hub.resolve_target_id(input.target_id.as_deref()).await {
        Ok(id) => id,
        Err(err) => return err.into_response(),
    };
    let model_id = input
        .model_id
        .map(|m| m.trim().to_owned())
        .filter(|m| !m.is_empty());

    let mode_enum = input.mode.as_deref().and_then(parse_agent_mode);
    if let Some(agent_mode) = mode_enum {
        let user_msg = pb::UserMessage {
            text: input.text,
            message_id: uuid::Uuid::new_v4().to_string(),
            mode: agent_mode as i32,
            ..Default::default()
        };
        let action = pb::ConversationAction {
            action: Some(pb::conversation_action::Action::UserMessageAction(
                pb::UserMessageAction {
                    user_message: Some(user_msg),
                    ..Default::default()
                },
            )),
            ..Default::default()
        };
        let req = pb::SendAgentHostActionRequest {
            session_id,
            action: Some(action),
            model_id,
            client_instance_id: Some("keybridge-remote".into()),
            ..Default::default()
        };
        return match hub
            .call_agent_host_proto::<_, pb::SendAgentHostActionResponse>(
                &target_id,
                "/agent.v1.AgentHostService/SendAction",
                &req,
            )
            .await
        {
            Ok(resp) => Json(json!({ "turn_id": resp.turn_id })).into_response(),
            Err(err) => err.into_response(),
        };
    }

    let req = pb::SendAgentHostMessageRequest {
        session_id,
        text: input.text,
        model_id,
        message_id: Some(uuid::Uuid::new_v4().to_string()),
        client_instance_id: Some("keybridge-remote".into()),
        ..Default::default()
    };
    match hub
        .call_agent_host_proto::<_, pb::SendAgentHostMessageResponse>(
            &target_id,
            "/agent.v1.AgentHostService/SendMessage",
            &req,
        )
        .await
    {
        Ok(resp) => Json(json!({ "turn_id": resp.turn_id })).into_response(),
        Err(err) => err.into_response(),
    }
}

#[derive(Debug, Deserialize, Default)]
struct InterruptInput {
    #[serde(default)]
    target_id: Option<String>,
    #[serde(default)]
    turn_id: Option<String>,
}

async fn interrupt_turn(
    State(hub): State<RemoteHub>,
    headers: HeaderMap,
    Path(session_id): Path<String>,
    input: Option<Json<InterruptInput>>,
) -> Response<axum::body::Body> {
    if let Err(resp) = require_auth(&hub, &headers, None).await {
        return *resp;
    }
    let input = input.map(|Json(v)| v).unwrap_or_default();
    let target_id = match hub.resolve_target_id(input.target_id.as_deref()).await {
        Ok(id) => id,
        Err(err) => return err.into_response(),
    };
    let req = pb::InterruptAgentHostTurnRequest {
        session_id,
        turn_id: input.turn_id.unwrap_or_default(),
        reason: Some("interrupted from phone".into()),
        ..Default::default()
    };
    match hub
        .call_agent_host_proto::<_, pb::InterruptAgentHostTurnResponse>(
            &target_id,
            "/agent.v1.AgentHostService/InterruptTurn",
            &req,
        )
        .await
    {
        Ok(resp) => Json(json!({ "interrupted": resp.interrupted })).into_response(),
        Err(err) => err.into_response(),
    }
}

#[derive(Debug, Deserialize, Default)]
struct CancelQueuedInput {
    #[serde(default)]
    target_id: Option<String>,
}

async fn cancel_queued_turn(
    State(hub): State<RemoteHub>,
    headers: HeaderMap,
    Path((session_id, turn_id)): Path<(String, String)>,
    input: Option<Json<CancelQueuedInput>>,
) -> Response<axum::body::Body> {
    if let Err(resp) = require_auth(&hub, &headers, None).await {
        return *resp;
    }
    let input = input.map(|Json(v)| v).unwrap_or_default();
    let target_id = match hub.resolve_target_id(input.target_id.as_deref()).await {
        Ok(id) => id,
        Err(err) => return err.into_response(),
    };
    let req = pb::CancelQueuedAgentHostTurnRequest {
        session_id,
        turn_id,
        reason: Some("cancelled from phone".into()),
        ..Default::default()
    };
    match hub
        .call_agent_host_proto::<_, pb::CancelQueuedAgentHostTurnResponse>(
            &target_id,
            "/agent.v1.AgentHostService/CancelQueuedTurn",
            &req,
        )
        .await
    {
        Ok(resp) => Json(json!({ "cancelled": resp.cancelled })).into_response(),
        Err(err) => err.into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct RespondInteractionInput {
    #[serde(default)]
    target_id: Option<String>,
    #[serde(default = "default_exec_approval")]
    kind: String,
    #[serde(default)]
    approved: bool,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    payload: Option<Value>,
}

fn default_exec_approval() -> String {
    "exec_approval".into()
}

async fn respond_to_interaction(
    State(hub): State<RemoteHub>,
    headers: HeaderMap,
    Path((session_id, interaction_id)): Path<(String, String)>,
    Json(input): Json<RespondInteractionInput>,
) -> Response<axum::body::Body> {
    if let Err(resp) = require_auth(&hub, &headers, None).await {
        return *resp;
    }
    let target_id = match hub.resolve_target_id(input.target_id.as_deref()).await {
        Ok(id) => id,
        Err(err) => return err.into_response(),
    };

    let answer = match input.kind.as_str() {
        "mcp_elicitation" => {
            let action = if input.approved {
                pb::mcp_elicitation_response::Action::Accept as i32
            } else {
                pb::mcp_elicitation_response::Action::Decline as i32
            };
            pb::respond_to_agent_host_interaction_request::Answer::McpElicitation(
                pb::McpElicitationResponse {
                    action,
                    content: None,
                },
            )
        }
        "interaction_response" => {
            let query_id = input
                .payload
                .as_ref()
                .and_then(|p| p.get("query_id"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32;
            let subtype = input
                .payload
                .as_ref()
                .and_then(|p| p.get("subtype"))
                .and_then(Value::as_str)
                .unwrap_or("switch_mode");
            let reason = input
                .reason
                .clone()
                .unwrap_or_else(|| "Rejected from phone".into());
            let result = match subtype {
                "web_search" => {
                    let inner = if input.approved {
                        pb::web_search_request_response::Result::Approved(
                            pb::web_search_request_response::Approved {},
                        )
                    } else {
                        pb::web_search_request_response::Result::Rejected(
                            pb::web_search_request_response::Rejected { reason },
                        )
                    };
                    Some(pb::interaction_response::Result::WebSearchRequestResponse(
                        pb::WebSearchRequestResponse {
                            result: Some(inner),
                        },
                    ))
                }
                "web_fetch" => {
                    let inner = if input.approved {
                        pb::web_fetch_request_response::Result::Approved(
                            pb::web_fetch_request_response::Approved {},
                        )
                    } else {
                        pb::web_fetch_request_response::Result::Rejected(
                            pb::web_fetch_request_response::Rejected { reason },
                        )
                    };
                    Some(pb::interaction_response::Result::WebFetchRequestResponse(
                        pb::WebFetchRequestResponse {
                            result: Some(inner),
                        },
                    ))
                }
                "mcp_auth" => {
                    let inner = if input.approved {
                        pb::mcp_auth_request_response::Result::Approved(
                            pb::mcp_auth_request_response::Approved {},
                        )
                    } else {
                        pb::mcp_auth_request_response::Result::Rejected(
                            pb::mcp_auth_request_response::Rejected { reason },
                        )
                    };
                    Some(pb::interaction_response::Result::McpAuthRequestResponse(
                        pb::McpAuthRequestResponse {
                            result: Some(inner),
                        },
                    ))
                }
                _ => {
                    let inner = if input.approved {
                        pb::switch_mode_request_response::Result::Approved(
                            pb::switch_mode_request_response::Approved {},
                        )
                    } else {
                        pb::switch_mode_request_response::Result::Rejected(
                            pb::switch_mode_request_response::Rejected { reason },
                        )
                    };
                    Some(pb::interaction_response::Result::SwitchModeRequestResponse(
                        pb::SwitchModeRequestResponse {
                            result: Some(inner),
                        },
                    ))
                }
            };
            pb::respond_to_agent_host_interaction_request::Answer::InteractionResponse(
                pb::InteractionResponse {
                    id: query_id,
                    result,
                },
            )
        }
        _ => pb::respond_to_agent_host_interaction_request::Answer::ExecApproval(
            pb::AgentHostApprovalResult {
                approved: input.approved,
                reason: input.reason,
                allowlist_entries: Vec::new(),
            },
        ),
    };

    let req = pb::RespondToAgentHostInteractionRequest {
        session_id,
        interaction_id,
        answer: Some(answer),
    };
    match hub
        .call_agent_host_proto::<_, pb::RespondToAgentHostInteractionResponse>(
            &target_id,
            "/agent.v1.AgentHostService/RespondToInteraction",
            &req,
        )
        .await
    {
        Ok(resp) => {
            let status = match pb::AgentHostInteractionResponseStatus::try_from(resp.status) {
                Ok(pb::AgentHostInteractionResponseStatus::Accepted) => "accepted",
                Ok(pb::AgentHostInteractionResponseStatus::AlreadyResolved) => "already_resolved",
                Ok(pb::AgentHostInteractionResponseStatus::NotFound) => "not_found",
                _ => "unspecified",
            };
            Json(json!({ "status": status })).into_response()
        }
        Err(err) => err.into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct ReadFileInput {
    #[serde(default)]
    target_id: Option<String>,
    path: String,
    #[serde(default)]
    offset: Option<u64>,
    #[serde(default)]
    limit: Option<u64>,
}

async fn read_file(
    State(hub): State<RemoteHub>,
    headers: HeaderMap,
    Json(input): Json<ReadFileInput>,
) -> Response<axum::body::Body> {
    if let Err(resp) = require_auth(&hub, &headers, None).await {
        return *resp;
    }
    let target_id = match hub.resolve_target_id(input.target_id.as_deref()).await {
        Ok(id) => id,
        Err(err) => return err.into_response(),
    };
    let req = pb::ReadAgentHostFileRequest {
        path: input.path,
        read_offset: input.offset.unwrap_or(0),
        read_limit: input.limit.unwrap_or(512 * 1024),
        cached_mtime_ms: None,
    };
    let mut guard = match hub
        .call_stream(
            &target_id,
            "/agent.v1.AgentHostService/ReadFile",
            req.encode_to_vec(),
        )
        .await
    {
        Ok(g) => g,
        Err(err) => return err.into_response(),
    };

    let mut total_bytes: u64 = 0;
    let mut mtime_ms: i64 = 0;
    let mut buf = Vec::new();
    let mut too_large = false;
    while let Some(item) = guard.rx.recv().await {
        match item {
            Ok(bytes) => {
                if let Ok(chunk) = pb::ReadAgentHostFileResponse::decode(bytes.as_slice()) {
                    total_bytes = chunk.total_bytes;
                    mtime_ms = chunk.mtime_ms;
                    match chunk.result {
                        Some(pb::read_agent_host_file_response::Result::Chunk(c)) => {
                            buf.extend_from_slice(&c.data);
                        }
                        Some(pb::read_agent_host_file_response::Result::TooLarge(_)) => {
                            too_large = true;
                        }
                        _ => {}
                    }
                }
            }
            Err(err) => {
                guard.mark_finished();
                return Error::Provider(err).into_response();
            }
        }
    }
    guard.mark_finished();

    let content_utf8 = if too_large {
        None
    } else {
        Some(String::from_utf8_lossy(&buf).into_owned())
    };
    Json(json!({
        "total_bytes": total_bytes,
        "mtime_ms": mtime_ms,
        "content_utf8": content_utf8,
        "too_large": too_large,
    }))
    .into_response()
}

fn sse_response<S>(stream: S) -> Response<axum::body::Body>
where
    S: Stream<Item = std::result::Result<Event, Infallible>> + Send + 'static,
{
    let mut resp = Sse::new(stream)
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(15))
                .event(Event::default().event("keepalive").data("{}")),
        )
        .into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    resp
}

fn parse_agent_mode(mode: &str) -> Option<pb::AgentMode> {
    match mode.trim().to_ascii_lowercase().as_str() {
        "agent" => Some(pb::AgentMode::Agent),
        "ask" => Some(pb::AgentMode::Ask),
        "plan" => Some(pb::AgentMode::Plan),
        "debug" => Some(pb::AgentMode::Debug),
        _ => None,
    }
}

fn serialize_session(s: &pb::AgentHostSession) -> Value {
    let status = match pb::AgentHostSessionStatus::try_from(s.status) {
        Ok(pb::AgentHostSessionStatus::Running) => "running",
        Ok(pb::AgentHostSessionStatus::AwaitingInput) => "awaiting_input",
        _ => "idle",
    };
    let updated_at_ms = s
        .updated_at
        .as_ref()
        .map(|ts| ts.seconds.saturating_mul(1000) + i64::from(ts.nanos / 1_000_000))
        .unwrap_or(0);
    let workspace_paths = s
        .workspace
        .as_ref()
        .map(|w| w.workspace_paths.clone())
        .unwrap_or_default();
    let is_archived = s.marks.as_ref().is_some_and(|m| m.is_archived);
    json!({
        "session_id": s.session_id,
        "title": s.title.clone().unwrap_or_else(|| "Untitled Session".into()),
        "workspace_paths": workspace_paths,
        "model_id": s.model_id,
        "status": status,
        "updated_at_ms": updated_at_ms,
        "is_archived": is_archived,
        "running_turn_id": s.running_turn_id,
        "queued_turn_ids": s.queued_turn_ids,
    })
}

fn normalize_session_event(ev: &pb::AgentHostSessionEvent) -> Value {
    let event_id = ev.event_id.to_string();
    let Some(ref inner) = ev.event else {
        return json!({ "event_id": event_id, "kind": "heartbeat" });
    };
    match inner {
        pb::agent_host_session_event::Event::InteractionUpdate(update) => {
            normalize_interaction_update(&event_id, update)
        }
        pb::agent_host_session_event::Event::ConversationState(state) => {
            let turn_blob_ids: Vec<String> = state.turns.iter().map(|b| BASE64.encode(b)).collect();
            json!({
                "event_id": event_id,
                "kind": "conversation_state",
                "state": {
                    "turn_blob_ids": turn_blob_ids,
                    "queued_turns": [],
                    "active_turn_id": Value::Null,
                    "pending_interactions": [],
                }
            })
        }
        pb::agent_host_session_event::Event::TurnStarted(started) => json!({
            "event_id": event_id,
            "kind": "turn_started",
            "turn_id": started.turn_id,
        }),
        pb::agent_host_session_event::Event::TurnAwaitingInput(awaiting) => {
            let interaction = normalize_awaiting_interaction(
                &awaiting.interaction_id,
                awaiting.question.as_ref(),
            );
            json!({
                "event_id": event_id,
                "kind": "turn_awaiting_input",
                "turn_id": awaiting.turn_id,
                "interaction": interaction,
            })
        }
        pb::agent_host_session_event::Event::TurnSettled(settled) => {
            let outcome = match pb::AgentHostTurnOutcome::try_from(settled.outcome) {
                Ok(pb::AgentHostTurnOutcome::Completed) => "completed",
                Ok(pb::AgentHostTurnOutcome::Interrupted) => "interrupted",
                Ok(pb::AgentHostTurnOutcome::Failed) => "error",
                _ => "completed",
            };
            let error_text = settled
                .error
                .as_ref()
                .and_then(|e| e.detail.clone().or_else(|| e.title.clone()))
                .or_else(|| settled.detail.clone());
            json!({
                "event_id": event_id,
                "kind": "turn_settled",
                "turn_id": settled.turn_id,
                "status": outcome,
                "text": error_text,
            })
        }
        pb::agent_host_session_event::Event::InteractionResolved(resolved) => json!({
            "event_id": event_id,
            "kind": "interaction_resolved",
            "turn_id": resolved.turn_id,
            "interaction_id": resolved.interaction_id,
        }),
        _ => json!({ "event_id": event_id, "kind": "other" }),
    }
}

fn normalize_interaction_update(event_id: &str, update: &pb::InteractionUpdate) -> Value {
    use pb::interaction_update::Message as Msg;
    let Some(ref msg) = update.message else {
        return json!({ "event_id": event_id, "kind": "other" });
    };
    match msg {
        Msg::TextDelta(delta) => json!({
            "event_id": event_id,
            "kind": "text_delta",
            "text": delta.text,
        }),
        Msg::ThinkingDelta(delta) => json!({
            "event_id": event_id,
            "kind": "thinking_delta",
            "text": delta.text,
        }),
        Msg::ThinkingCompleted(done) => json!({
            "event_id": event_id,
            "kind": "thinking_completed",
            "thinking_duration_ms": done.thinking_duration_ms,
        }),
        Msg::ToolCallStarted(tc) => {
            let info = tc
                .tool_call
                .as_ref()
                .map(summarize_tool_call)
                .unwrap_or_default();
            json!({
                "event_id": event_id,
                "kind": "tool_call_started",
                "call_id": tc.call_id,
                "tool_name": info.name,
                "tool_summary": info.summary,
                "tool_path": info.path,
                "tool_diff": info.diff,
            })
        }
        Msg::PartialToolCall(tc) => {
            let info = tc
                .tool_call
                .as_ref()
                .map(summarize_tool_call)
                .unwrap_or_default();
            json!({
                "event_id": event_id,
                "kind": "tool_call_delta",
                "call_id": tc.call_id,
                "tool_name": info.name,
                "tool_summary": info.summary,
                "tool_path": info.path,
                "text": tc.args_text_delta,
            })
        }
        Msg::ToolCallCompleted(tc) => {
            let info = tc
                .tool_call
                .as_ref()
                .map(summarize_tool_call)
                .unwrap_or_default();
            json!({
                "event_id": event_id,
                "kind": "tool_call_completed",
                "call_id": tc.call_id,
                "tool_name": info.name,
                "tool_summary": info.summary,
                "tool_path": info.path,
                "tool_diff": info.diff,
                "tool_output": info.output,
                "tool_is_error": info.is_error,
            })
        }
        Msg::ShellOutputDelta(shell) => {
            let output = match shell.event.as_ref() {
                Some(pb::shell_output_delta_update::Event::Stdout(s)) => s.data.clone(),
                Some(pb::shell_output_delta_update::Event::Stderr(s)) => s.data.clone(),
                _ => String::new(),
            };
            json!({
                "event_id": event_id,
                "kind": "tool_call_delta",
                "tool_name": "shell",
                "tool_output": output,
            })
        }
        Msg::TurnEnded(_) => json!({
            "event_id": event_id,
            "kind": "turn_ended",
        }),
        Msg::Heartbeat(_) => json!({
            "event_id": event_id,
            "kind": "heartbeat",
        }),
        Msg::RoutedModel(routed) => json!({
            "event_id": event_id,
            "kind": "routed_model",
            "display_name": routed.display_name,
        }),
        Msg::ModelCallCompleted(usage) => json!({
            "event_id": event_id,
            "kind": "model_call_completed",
            "input_tokens": usage.input_tokens,
            "output_tokens": usage.output_tokens,
            "cache_read_tokens": usage.cache_read_tokens,
            "reasoning_tokens": usage.reasoning_tokens,
        }),
        _ => json!({ "event_id": event_id, "kind": "other" }),
    }
}

fn normalize_awaiting_interaction(
    interaction_id: &str,
    question: Option<&pb::agent_host_turn_awaiting_input::Question>,
) -> Value {
    use pb::agent_host_turn_awaiting_input::Question;
    match question {
        Some(Question::ExecApproval(req)) => {
            let mut title = "Approve tool action".to_owned();
            let mut description = String::new();
            let mut command = None;
            let mut path = None;
            let mut diff = None;
            if let Some(op) = req.operation.as_ref() {
                match op.details.as_ref() {
                    Some(pb::agent_host_approval_operation::Details::Shell(sh)) => {
                        title = "Run shell command".into();
                        description = sh
                            .reason
                            .clone()
                            .unwrap_or_else(|| sh.working_directory.clone());
                        command = Some(sh.command.clone());
                    }
                    Some(pb::agent_host_approval_operation::Details::Write(w)) => {
                        title = if w.is_new_file {
                            "Create file".into()
                        } else {
                            "Edit file".into()
                        };
                        description = w.reason.clone();
                        path = Some(w.path.clone());
                        if !w.diff_string.is_empty() {
                            diff = Some(w.diff_string.clone());
                        }
                    }
                    Some(pb::agent_host_approval_operation::Details::Read(r)) => {
                        title = "Read file".into();
                        description = r.reason.clone().unwrap_or_default();
                        path = Some(r.path.clone());
                    }
                    Some(pb::agent_host_approval_operation::Details::Delete(d)) => {
                        title = "Delete file".into();
                        path = Some(d.path.clone());
                    }
                    Some(pb::agent_host_approval_operation::Details::Mcp(m)) => {
                        title = format!("Run MCP tool: {}", m.tool_name);
                        description = m.reason.clone().unwrap_or_else(|| m.name.clone());
                    }
                    None => {}
                }
            }
            json!({
                "interaction_id": interaction_id,
                "kind": "exec_approval",
                "title": title,
                "description": description,
                "command": command,
                "path": path,
                "diff": diff,
                "options": ["Approve", "Reject"],
            })
        }
        Some(Question::McpElicitation(mcp)) => json!({
            "interaction_id": interaction_id,
            "kind": "mcp_elicitation",
            "title": format!("MCP Input: {}", mcp.tool_name),
            "description": mcp.elicitation.as_ref().map(|e| e.message.clone()).unwrap_or_default(),
            "options": ["Accept", "Decline"],
        }),
        Some(Question::InteractionQuery(q)) => {
            let (title, description, subtype) = match q.query.as_ref() {
                Some(pb::interaction_query::Query::SwitchModeRequestQuery(sm)) => (
                    "Switch Mode".to_owned(),
                    sm.args
                        .as_ref()
                        .and_then(|a| a.explanation.clone())
                        .unwrap_or_default(),
                    "switch_mode",
                ),
                Some(pb::interaction_query::Query::WebSearchRequestQuery(ws)) => (
                    "Approve Web Search".to_owned(),
                    ws.args
                        .as_ref()
                        .map(|a| a.search_term.clone())
                        .unwrap_or_default(),
                    "web_search",
                ),
                Some(pb::interaction_query::Query::WebFetchRequestQuery(wf)) => (
                    "Approve Web Fetch".to_owned(),
                    wf.args.as_ref().map(|a| a.url.clone()).unwrap_or_default(),
                    "web_fetch",
                ),
                Some(pb::interaction_query::Query::McpAuthRequestQuery(ma)) => (
                    "Approve MCP Auth".to_owned(),
                    ma.args
                        .as_ref()
                        .map(|a| a.server_identifier.clone())
                        .unwrap_or_default(),
                    "mcp_auth",
                ),
                _ => ("Agent Prompt".to_owned(), String::new(), "switch_mode"),
            };
            json!({
                "interaction_id": interaction_id,
                "kind": "interaction_response",
                "title": title,
                "description": description,
                "payload": { "query_id": q.id, "subtype": subtype },
                "options": ["Approve", "Reject"],
            })
        }
        None => json!({
            "interaction_id": interaction_id,
            "kind": "exec_approval",
            "title": "Action requires approval",
            "description": "",
            "options": ["Approve", "Reject"],
        }),
    }
}

#[derive(Default)]
struct ToolSummary {
    name: String,
    summary: String,
    path: Option<String>,
    diff: Option<String>,
    output: Option<String>,
    is_error: bool,
}

fn summarize_tool_call(tc: &pb::ToolCall) -> ToolSummary {
    use pb::tool_call::Tool;
    let Some(ref tool) = tc.tool else {
        return ToolSummary {
            name: "tool".into(),
            ..Default::default()
        };
    };
    match tool {
        Tool::ShellToolCall(sh) => {
            let cmd = sh
                .args
                .as_ref()
                .map(|a| a.command.clone())
                .unwrap_or_default();
            let (output, is_error) = match sh.result.as_ref().and_then(|r| r.result.as_ref()) {
                Some(pb::shell_result::Result::Success(s)) => {
                    let out = s
                        .interleaved_output
                        .clone()
                        .unwrap_or_else(|| format!("{}{}", s.stdout, s.stderr));
                    (Some(out), s.exit_code != 0)
                }
                Some(pb::shell_result::Result::Failure(f)) => {
                    let out = f
                        .interleaved_output
                        .clone()
                        .unwrap_or_else(|| format!("{}{}", f.stdout, f.stderr));
                    (Some(out), true)
                }
                Some(pb::shell_result::Result::Rejected(_)) => {
                    (Some("Command rejected".into()), true)
                }
                Some(pb::shell_result::Result::Timeout(_)) => {
                    (Some("Command timed out".into()), true)
                }
                _ => (None, false),
            };
            ToolSummary {
                name: "shell".into(),
                summary: cmd,
                path: None,
                diff: None,
                output,
                is_error,
            }
        }
        Tool::EditToolCall(ed) => {
            let path = ed.args.as_ref().map(|a| a.path.clone());
            let (diff, output, is_error) = match ed.result.as_ref().and_then(|r| r.result.as_ref())
            {
                Some(pb::edit_result::Result::Success(s)) => {
                    (s.diff_string.clone(), s.message.clone(), false)
                }
                Some(pb::edit_result::Result::Error(e)) => (None, Some(e.error.clone()), true),
                Some(pb::edit_result::Result::Rejected(_)) => {
                    (None, Some("Edit rejected".into()), true)
                }
                _ => (None, None, false),
            };
            ToolSummary {
                name: "edit".into(),
                summary: path.clone().unwrap_or_else(|| "Edit file".into()),
                path,
                diff,
                output,
                is_error,
            }
        }
        Tool::ReadToolCall(rd) => {
            let path = rd.args.as_ref().map(|a| a.path.clone());
            ToolSummary {
                name: "read".into(),
                summary: path.clone().unwrap_or_else(|| "Read file".into()),
                path,
                ..Default::default()
            }
        }
        Tool::GrepToolCall(gr) => {
            let pattern = gr
                .args
                .as_ref()
                .map(|a| a.pattern.clone())
                .unwrap_or_default();
            let path = gr.args.as_ref().and_then(|a| a.path.clone());
            ToolSummary {
                name: "grep".into(),
                summary: pattern,
                path,
                ..Default::default()
            }
        }
        Tool::GlobToolCall(gl) => {
            let pattern = gl
                .args
                .as_ref()
                .map(|a| a.glob_pattern.clone())
                .unwrap_or_default();
            let path = gl.args.as_ref().and_then(|a| a.target_directory.clone());
            ToolSummary {
                name: "glob".into(),
                summary: pattern,
                path,
                ..Default::default()
            }
        }
        Tool::DeleteToolCall(del) => {
            let path = del.args.as_ref().map(|a| a.path.clone());
            ToolSummary {
                name: "delete".into(),
                summary: path.clone().unwrap_or_else(|| "Delete file".into()),
                path,
                ..Default::default()
            }
        }
        Tool::McpToolCall(mcp) => {
            let name = mcp
                .args
                .as_ref()
                .map(|a| format!("mcp:{}", a.tool_name))
                .unwrap_or_else(|| "mcp".into());
            let summary = mcp
                .description
                .clone()
                .or_else(|| mcp.args.as_ref().map(|a| a.name.clone()))
                .unwrap_or_default();
            ToolSummary {
                name,
                summary,
                ..Default::default()
            }
        }
        Tool::TaskToolCall(task) => {
            let summary = task
                .args
                .as_ref()
                .map(|a| a.description.clone())
                .unwrap_or_else(|| "Subagent task".into());
            ToolSummary {
                name: "subagent".into(),
                summary,
                ..Default::default()
            }
        }
        Tool::ComputerUseToolCall(cu) => {
            let summary = cu
                .args
                .as_ref()
                .and_then(|a| a.description.clone())
                .unwrap_or_else(|| "Computer use".into());
            ToolSummary {
                name: "computer_use".into(),
                summary,
                ..Default::default()
            }
        }
        _ => ToolSummary {
            name: "tool".into(),
            summary: String::new(),
            ..Default::default()
        },
    }
}

fn decode_blob_to_json(
    blob_id: &[u8],
    data: &[u8],
    all_blobs: &std::collections::HashMap<Vec<u8>, Vec<u8>>,
) -> Value {
    let id = BASE64.encode(blob_id);
    let raw_base64 = BASE64.encode(data);

    if let Ok(turn) = pb::ConversationTurnStructure::decode(data) {
        if let Some(pb::conversation_turn_structure::Turn::AgentConversationTurn(agent_turn)) =
            turn.turn
        {
            let user_text = all_blobs
                .get(&agent_turn.user_message)
                .and_then(|bytes| pb::UserMessage::decode(bytes.as_slice()).ok())
                .map(|m| m.text);
            let mut assistant_parts = Vec::new();
            let mut thinking_parts = Vec::new();
            let mut steps = Vec::new();
            for step_id in &agent_turn.steps {
                let Some(step_bytes) = all_blobs.get(step_id) else {
                    continue;
                };
                let Ok(step) = pb::ConversationStep::decode(step_bytes.as_slice()) else {
                    continue;
                };
                match step.message {
                    Some(pb::conversation_step::Message::AssistantMessage(a)) => {
                        assistant_parts.push(a.text.clone());
                        steps.push(json!({
                            "kind": "assistant",
                            "text": a.text,
                        }));
                    }
                    Some(pb::conversation_step::Message::ThinkingMessage(t)) => {
                        thinking_parts.push(t.text.clone());
                        steps.push(json!({
                            "kind": "assistant",
                            "thinking": t.text,
                        }));
                    }
                    Some(pb::conversation_step::Message::ToolCall(tc)) => {
                        let info = summarize_tool_call(&tc);
                        steps.push(json!({
                            "kind": "tool",
                            "tool_name": info.name,
                            "tool_summary": info.summary,
                            "tool_path": info.path,
                            "tool_diff": info.diff,
                            "tool_output": info.output,
                            "tool_is_error": info.is_error,
                        }));
                    }
                    None => {}
                }
            }
            return json!({
                "id": id,
                "kind": "turn",
                "turn": {
                    "user_text": user_text,
                    "assistant_text": if assistant_parts.is_empty() { Value::Null } else { Value::String(assistant_parts.join("\n")) },
                    "thinking_text": if thinking_parts.is_empty() { Value::Null } else { Value::String(thinking_parts.join("\n")) },
                    "steps": steps,
                },
                "raw_base64": raw_base64,
            });
        }
    }

    if let Ok(user_msg) = pb::UserMessage::decode(data) {
        if !user_msg.text.is_empty() {
            return json!({
                "id": id,
                "kind": "user_message",
                "turn": { "user_text": user_msg.text, "steps": [] },
                "raw_base64": raw_base64,
            });
        }
    }

    if let Ok(step) = pb::ConversationStep::decode(data) {
        if let Some(msg) = step.message {
            match msg {
                pb::conversation_step::Message::AssistantMessage(a) => {
                    return json!({
                        "id": id,
                        "kind": "assistant_message",
                        "turn": { "assistant_text": a.text, "steps": [{ "kind": "assistant", "text": a.text }] },
                        "raw_base64": raw_base64,
                    });
                }
                pb::conversation_step::Message::ToolCall(tc) => {
                    let info = summarize_tool_call(&tc);
                    return json!({
                        "id": id,
                        "kind": "tool_result",
                        "turn": {
                            "steps": [{
                                "kind": "tool",
                                "tool_name": info.name,
                                "tool_summary": info.summary,
                                "tool_path": info.path,
                                "tool_diff": info.diff,
                                "tool_output": info.output,
                                "tool_is_error": info.is_error,
                            }]
                        },
                        "raw_base64": raw_base64,
                    });
                }
                _ => {}
            }
        }
    }

    json!({
        "id": id,
        "kind": "raw",
        "raw_base64": raw_base64,
    })
}
