//! Implements unary `aiserver.v1.RemoteAgentHostPresenceService` endpoints locally when
//! Keybridge local Remote Control relay is active or the request uses a local Cursor token;
//! forwards to official Cursor upstream otherwise.
use axum::{
    body::{to_bytes, Body, Bytes},
    extract::Extension,
    http::{header, HeaderValue, Request, Response, StatusCode},
    routing::post,
    Router,
};
use futures_util::StreamExt;
use prost::Message;
use tokio_stream::wrappers::ReceiverStream;

use crate::{
    api::cursor::proxy::{self, CursorProxy},
    cursor::protocol::connect,
    local_app,
    remote::{
        hub::{now_ms, thumbprint_from_jwk, RemoteHub},
        proto::{
            get_controller_trust_status_request, ApproveControllerRequest,
            ApproveControllerResponse, CallAgentHostRequest, CallAgentHostResponse,
            EnableSharedTargetRequest, EnableSharedTargetResponse, GetControllerTrustStatusRequest,
            GetControllerTrustStatusResponse, GetRemoteControlV2UserSettingsResponse,
            GetSharedTargetRegistrationStateRequest, GetSharedTargetRegistrationStateResponse,
            ListControllersRequest, ListControllersResponse, ListPendingControllerApprovalsRequest,
            ListPendingControllerApprovalsResponse, ListSharedTargetsRequest,
            ListSharedTargetsResponse, RejectControllerRequest, RejectControllerResponse,
            RemoteAgentHostControllerMethod, RemoteAgentHostControllerPairing,
            RemoteAgentHostTargetPresence, RemoteControlV2Policy, RemoteControlV2RegistrationState,
            RemoteControlV2UserSettings, RevokeControllerRequest, RevokeControllerResponse,
            RevokeSharedTargetRequest, RevokeSharedTargetResponse, SharedRemoteAgentHostTarget,
            StreamAgentHostRequest, StreamAgentHostResponse, TrustControllerRequest,
            TrustControllerResponse, TrustedController, UnpairControllerRequest,
            UnpairControllerResponse, UpdateRemoteControlV2UserSettingsRequest,
            UpdateRemoteControlV2UserSettingsResponse,
        },
    },
    store::RemoteTargetRecord,
    Error, Result,
};

pub const PRESENCE_UNARY_PATHS: &[&str] = &[
    "/aiserver.v1.RemoteAgentHostPresenceService/GetRemoteControlV2UserSettings",
    "/aiserver.v1.RemoteAgentHostPresenceService/UpdateRemoteControlV2UserSettings",
    "/aiserver.v1.RemoteAgentHostPresenceService/EnableSharedTarget",
    "/aiserver.v1.RemoteAgentHostPresenceService/RevokeSharedTarget",
    "/aiserver.v1.RemoteAgentHostPresenceService/GetSharedTargetRegistrationState",
    "/aiserver.v1.RemoteAgentHostPresenceService/ListSharedTargets",
    "/aiserver.v1.RemoteAgentHostPresenceService/TrustController",
    "/aiserver.v1.RemoteAgentHostPresenceService/GetControllerTrustStatus",
    "/aiserver.v1.RemoteAgentHostPresenceService/ListPendingControllerApprovals",
    "/aiserver.v1.RemoteAgentHostPresenceService/ApproveController",
    "/aiserver.v1.RemoteAgentHostPresenceService/RejectController",
    "/aiserver.v1.RemoteAgentHostPresenceService/ListControllers",
    "/aiserver.v1.RemoteAgentHostPresenceService/UnpairController",
    "/aiserver.v1.RemoteAgentHostPresenceService/RevokeController",
    "/aiserver.v1.RemoteAgentHostPresenceService/CallAgentHost",
    "/aiserver.v1.RemoteAgentHostPresenceService/StreamAgentHost",
];

pub fn is_presence_unary_path(path: &str) -> bool {
    PRESENCE_UNARY_PATHS.contains(&path)
}

pub fn router<S: Clone + Send + Sync + 'static>() -> Router<S> {
    Router::new()
        .route(
            "/aiserver.v1.RemoteAgentHostPresenceService/GetRemoteControlV2UserSettings",
            post(get_user_settings),
        )
        .route(
            "/aiserver.v1.RemoteAgentHostPresenceService/UpdateRemoteControlV2UserSettings",
            post(update_user_settings),
        )
        .route(
            "/aiserver.v1.RemoteAgentHostPresenceService/EnableSharedTarget",
            post(enable_shared_target),
        )
        .route(
            "/aiserver.v1.RemoteAgentHostPresenceService/RevokeSharedTarget",
            post(revoke_shared_target),
        )
        .route(
            "/aiserver.v1.RemoteAgentHostPresenceService/GetSharedTargetRegistrationState",
            post(get_shared_target_registration_state),
        )
        .route(
            "/aiserver.v1.RemoteAgentHostPresenceService/ListSharedTargets",
            post(list_shared_targets),
        )
        .route(
            "/aiserver.v1.RemoteAgentHostPresenceService/TrustController",
            post(trust_controller),
        )
        .route(
            "/aiserver.v1.RemoteAgentHostPresenceService/GetControllerTrustStatus",
            post(get_controller_trust_status),
        )
        .route(
            "/aiserver.v1.RemoteAgentHostPresenceService/ListPendingControllerApprovals",
            post(list_pending_controller_approvals),
        )
        .route(
            "/aiserver.v1.RemoteAgentHostPresenceService/ApproveController",
            post(approve_controller),
        )
        .route(
            "/aiserver.v1.RemoteAgentHostPresenceService/RejectController",
            post(reject_controller),
        )
        .route(
            "/aiserver.v1.RemoteAgentHostPresenceService/ListControllers",
            post(list_controllers),
        )
        .route(
            "/aiserver.v1.RemoteAgentHostPresenceService/UnpairController",
            post(unpair_controller),
        )
        .route(
            "/aiserver.v1.RemoteAgentHostPresenceService/RevokeController",
            post(revoke_controller),
        )
        .route(
            "/aiserver.v1.RemoteAgentHostPresenceService/CallAgentHost",
            post(call_agent_host),
        )
        .route(
            "/aiserver.v1.RemoteAgentHostPresenceService/StreamAgentHost",
            post(stream_agent_host),
        )
}

fn should_handle_locally(hub: &RemoteHub, request: &Request<Body>) -> bool {
    hub.local_relay_active() || local_app::request_uses_local_cursor_token(request.headers())
}

fn local_policy(hub: &RemoteHub) -> RemoteControlV2Policy {
    let auto_reg = hub.automatic_registration_enabled();
    RemoteControlV2Policy {
        enabled: Some(true),
        automatic_registration_enabled: Some(auto_reg),
        available: Some(true),
        automatic_registration_released: Some(true),
        remote_control_denying_org_name: None,
        automatic_registration_denying_org_name: None,
    }
}

fn local_user_settings(hub: &RemoteHub) -> RemoteControlV2UserSettings {
    RemoteControlV2UserSettings {
        automatic_registration_enabled: Some(hub.automatic_registration_enabled()),
    }
}

async fn read_request_body(request: Request<Body>) -> Result<(bool, Bytes)> {
    let framed = request_is_connect_framed(&request);
    let body = to_bytes(request.into_body(), 16 * 1024 * 1024)
        .await
        .map_err(|error| Error::Protocol(format!("cannot read presence request body: {error}")))?;
    Ok((framed, body))
}

fn request_is_connect_framed(request: &Request<Body>) -> bool {
    request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|ct| {
            ct.contains("application/connect+proto") || ct.contains("application/grpc")
        })
}

fn unary_response<M: Message>(message: &M, framed: bool) -> Result<Response<Body>> {
    let (content_type, payload) = if framed {
        (
            "application/connect+proto",
            connect::encode_message(message)?,
        )
    } else {
        ("application/proto", Bytes::from(message.encode_to_vec()))
    };
    let mut response = Response::new(Body::from(payload));
    *response.status_mut() = StatusCode::OK;
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    Ok(response)
}

async fn get_user_settings(
    Extension(hub): Extension<RemoteHub>,
    Extension(upstream): Extension<CursorProxy>,
    request: Request<Body>,
) -> Result<Response<Body>> {
    if !should_handle_locally(&hub, &request) {
        return proxy::forward(Extension(upstream), request).await;
    }
    let (framed, _body) = read_request_body(request).await?;
    tracing::info!(
        local_relay = hub.local_relay_active(),
        auto_reg = hub.automatic_registration_enabled(),
        "handled Cursor GetRemoteControlV2UserSettings locally"
    );
    let resp = GetRemoteControlV2UserSettingsResponse {
        settings: Some(local_user_settings(&hub)),
        policy: Some(local_policy(&hub)),
    };
    unary_response(&resp, framed)
}

async fn update_user_settings(
    Extension(hub): Extension<RemoteHub>,
    Extension(upstream): Extension<CursorProxy>,
    request: Request<Body>,
) -> Result<Response<Body>> {
    if !should_handle_locally(&hub, &request) {
        return proxy::forward(Extension(upstream), request).await;
    }
    let (framed, body) = read_request_body(request).await?;
    let req: UpdateRemoteControlV2UserSettingsRequest = connect::decode_unary(&body)?;
    if let Some(enabled) = req
        .settings
        .and_then(|settings| settings.automatic_registration_enabled)
    {
        hub.set_automatic_registration_enabled(enabled);
    }
    let resp = UpdateRemoteControlV2UserSettingsResponse {
        settings: Some(local_user_settings(&hub)),
        policy: Some(local_policy(&hub)),
    };
    unary_response(&resp, framed)
}

async fn enable_shared_target(
    Extension(hub): Extension<RemoteHub>,
    Extension(upstream): Extension<CursorProxy>,
    request: Request<Body>,
) -> Result<Response<Body>> {
    if !should_handle_locally(&hub, &request) {
        return proxy::forward(Extension(upstream), request).await;
    }
    let (framed, body) = read_request_body(request).await?;
    let req: EnableSharedTargetRequest = connect::decode_unary(&body)?;
    let existing = hub.store().get_remote_target(&req.target_id).await?;
    let next_gen = match existing {
        Some(prev) if prev.registration_state == "enabled" => prev.enrollment_generation.max(1),
        Some(prev) => prev.enrollment_generation + 1,
        None => 1,
    };
    let display_name = if req.display_name.trim().is_empty() {
        req.target_id.clone()
    } else {
        req.display_name.clone()
    };
    hub.store()
        .upsert_remote_target(&RemoteTargetRecord {
            target_id: req.target_id.clone(),
            display_name: display_name.clone(),
            agent_host_version: req.agent_host_version,
            public_key_jwk: req.public_key_jwk,
            enrollment_generation: next_gen,
            registration_state: "enabled".into(),
            updated_at_ms: now_ms(),
        })
        .await?;
    tracing::info!(
        target_id = %req.target_id,
        display_name = %display_name,
        enrollment_generation = next_gen,
        "enabled Cursor Remote Control shared target locally"
    );
    let resp = EnableSharedTargetResponse {
        enrollment_generation: next_gen,
        display_name: Some(display_name),
    };
    unary_response(&resp, framed)
}

async fn revoke_shared_target(
    Extension(hub): Extension<RemoteHub>,
    Extension(upstream): Extension<CursorProxy>,
    request: Request<Body>,
) -> Result<Response<Body>> {
    if !should_handle_locally(&hub, &request) {
        return proxy::forward(Extension(upstream), request).await;
    }
    let (framed, body) = read_request_body(request).await?;
    let req: RevokeSharedTargetRequest = connect::decode_unary(&body)?;
    let existing = hub.store().get_remote_target(&req.target_id).await?;
    let (affected, current) = match existing {
        Some(mut rec) => {
            let gen = rec.enrollment_generation;
            rec.registration_state = "disabled".into();
            rec.updated_at_ms = now_ms();
            hub.store().upsert_remote_target(&rec).await?;
            (gen, gen)
        }
        None => (0, 0),
    };
    let resp = RevokeSharedTargetResponse {
        affected_generation: affected,
        current_generation: current,
    };
    unary_response(&resp, framed)
}

async fn get_shared_target_registration_state(
    Extension(hub): Extension<RemoteHub>,
    Extension(upstream): Extension<CursorProxy>,
    request: Request<Body>,
) -> Result<Response<Body>> {
    if !should_handle_locally(&hub, &request) {
        return proxy::forward(Extension(upstream), request).await;
    }
    let (framed, body) = read_request_body(request).await?;
    let req: GetSharedTargetRegistrationStateRequest = connect::decode_unary(&body)?;
    let resp = match hub.store().get_remote_target(&req.target_id).await? {
        Some(rec) => GetSharedTargetRegistrationStateResponse {
            state: if rec.registration_state == "enabled" {
                RemoteControlV2RegistrationState::Enabled as i32
            } else {
                RemoteControlV2RegistrationState::Disabled as i32
            },
            enrollment_generation: Some(rec.enrollment_generation),
            has_enrollment_history: Some(true),
        },
        // Returning UNSPECIFIED with has_enrollment_history=false lets already-enrolled
        // Cursor desktops proceed straight to ConnectTarget (which auto-registers them)
        // instead of sleeping 15-30 minutes on NOT_ENROLLED, while still allowing
        // un-enrolled desktops to auto-enroll via EnableSharedTarget.
        None => GetSharedTargetRegistrationStateResponse {
            state: RemoteControlV2RegistrationState::Unspecified as i32,
            enrollment_generation: None,
            has_enrollment_history: Some(false),
        },
    };
    tracing::info!(
        target_id = %req.target_id,
        state = resp.state,
        has_history = ?resp.has_enrollment_history,
        "handled Cursor GetSharedTargetRegistrationState locally"
    );
    unary_response(&resp, framed)
}

async fn list_shared_targets(
    Extension(hub): Extension<RemoteHub>,
    Extension(upstream): Extension<CursorProxy>,
    request: Request<Body>,
) -> Result<Response<Body>> {
    if !should_handle_locally(&hub, &request) {
        return proxy::forward(Extension(upstream), request).await;
    }
    let (framed, body) = read_request_body(request).await?;
    let _req: ListSharedTargetsRequest = connect::decode_unary(&body)?;
    let targets = hub
        .list_targets()
        .await?
        .into_iter()
        .map(|t| SharedRemoteAgentHostTarget {
            target_id: t.target_id,
            display_name: t.display_name,
            agent_host_version: t.agent_host_version,
            presence: if t.online {
                RemoteAgentHostTargetPresence::Online as i32
            } else {
                RemoteAgentHostTargetPresence::Offline as i32
            },
            enrollment_generation: t.enrollment_generation,
            controller_pairing: RemoteAgentHostControllerPairing::Paired as i32,
            reset_at_ms: None,
        })
        .collect();
    let resp = ListSharedTargetsResponse {
        targets,
        next_page_token: String::new(),
        recently_reset_targets: Vec::new(),
    };
    unary_response(&resp, framed)
}

async fn trust_controller(
    Extension(hub): Extension<RemoteHub>,
    Extension(upstream): Extension<CursorProxy>,
    request: Request<Body>,
) -> Result<Response<Body>> {
    if !should_handle_locally(&hub, &request) {
        return proxy::forward(Extension(upstream), request).await;
    }
    let (framed, body) = read_request_body(request).await?;
    let req: TrustControllerRequest = connect::decode_unary(&body)?;
    let thumbprint = thumbprint_from_jwk(&req.public_key_jwk);
    let (status, challenge_id, verification_code) = hub
        .create_native_trust_challenge(thumbprint.clone(), req.label, req.target_id)
        .await?;
    let resp = TrustControllerResponse {
        status: status as i32,
        thumbprint,
        challenge_id,
        verification_code,
    };
    unary_response(&resp, framed)
}

async fn get_controller_trust_status(
    Extension(hub): Extension<RemoteHub>,
    Extension(upstream): Extension<CursorProxy>,
    request: Request<Body>,
) -> Result<Response<Body>> {
    if !should_handle_locally(&hub, &request) {
        return proxy::forward(Extension(upstream), request).await;
    }
    let (framed, body) = read_request_body(request).await?;
    let req: GetControllerTrustStatusRequest = connect::decode_unary(&body)?;
    let thumbprint = match req.key {
        Some(get_controller_trust_status_request::Key::Thumbprint(tp)) => tp,
        Some(get_controller_trust_status_request::Key::PublicKeyJwk(jwk)) => {
            thumbprint_from_jwk(&jwk)
        }
        None => String::new(),
    };
    let (status, challenge_id, verification_code) = hub
        .get_native_trust_status(&thumbprint, &req.target_id)
        .await?;
    let resp = GetControllerTrustStatusResponse {
        status: status as i32,
        thumbprint,
        challenge_id,
        verification_code,
    };
    unary_response(&resp, framed)
}

async fn list_pending_controller_approvals(
    Extension(hub): Extension<RemoteHub>,
    Extension(upstream): Extension<CursorProxy>,
    request: Request<Body>,
) -> Result<Response<Body>> {
    if !should_handle_locally(&hub, &request) {
        return proxy::forward(Extension(upstream), request).await;
    }
    let (framed, body) = read_request_body(request).await?;
    let req: ListPendingControllerApprovalsRequest = connect::decode_unary(&body)?;
    let approvals = hub.list_pending_approvals(&req.target_id).await;
    let resp = ListPendingControllerApprovalsResponse { approvals };
    unary_response(&resp, framed)
}

async fn approve_controller(
    Extension(hub): Extension<RemoteHub>,
    Extension(upstream): Extension<CursorProxy>,
    request: Request<Body>,
) -> Result<Response<Body>> {
    if !should_handle_locally(&hub, &request) {
        return proxy::forward(Extension(upstream), request).await;
    }
    let (framed, body) = read_request_body(request).await?;
    let req: ApproveControllerRequest = connect::decode_unary(&body)?;
    let device = hub.approve_challenge(&req.challenge_id).await?;
    let resp = ApproveControllerResponse {
        controller: Some(TrustedController {
            thumbprint: device.id,
            label: device.label,
            created_at_unix: (device.created_at_ms / 1000).max(0) as u32,
            last_used_at_unix: (device.last_used_at_ms / 1000).max(0) as u32,
            paired_target_ids: Vec::new(),
        }),
    };
    unary_response(&resp, framed)
}

async fn reject_controller(
    Extension(hub): Extension<RemoteHub>,
    Extension(upstream): Extension<CursorProxy>,
    request: Request<Body>,
) -> Result<Response<Body>> {
    if !should_handle_locally(&hub, &request) {
        return proxy::forward(Extension(upstream), request).await;
    }
    let (framed, body) = read_request_body(request).await?;
    let req: RejectControllerRequest = connect::decode_unary(&body)?;
    hub.reject_challenge(&req.challenge_id).await?;
    unary_response(&RejectControllerResponse {}, framed)
}

async fn list_controllers(
    Extension(hub): Extension<RemoteHub>,
    Extension(upstream): Extension<CursorProxy>,
    request: Request<Body>,
) -> Result<Response<Body>> {
    if !should_handle_locally(&hub, &request) {
        return proxy::forward(Extension(upstream), request).await;
    }
    let (framed, body) = read_request_body(request).await?;
    let req: ListControllersRequest = connect::decode_unary(&body)?;
    let controllers = hub.list_trusted_controllers(&req.target_id).await?;
    unary_response(&ListControllersResponse { controllers }, framed)
}

async fn unpair_controller(
    Extension(hub): Extension<RemoteHub>,
    Extension(upstream): Extension<CursorProxy>,
    request: Request<Body>,
) -> Result<Response<Body>> {
    if !should_handle_locally(&hub, &request) {
        return proxy::forward(Extension(upstream), request).await;
    }
    let (framed, body) = read_request_body(request).await?;
    let req: UnpairControllerRequest = connect::decode_unary(&body)?;
    let _ = hub
        .store()
        .unpair_remote_controller_target(&req.thumbprint, &req.target_id)
        .await?;
    unary_response(&UnpairControllerResponse {}, framed)
}

async fn revoke_controller(
    Extension(hub): Extension<RemoteHub>,
    Extension(upstream): Extension<CursorProxy>,
    request: Request<Body>,
) -> Result<Response<Body>> {
    if !should_handle_locally(&hub, &request) {
        return proxy::forward(Extension(upstream), request).await;
    }
    let (framed, body) = read_request_body(request).await?;
    let req: RevokeControllerRequest = connect::decode_unary(&body)?;
    let _ = hub
        .store()
        .revoke_remote_controller(&req.thumbprint)
        .await?;
    unary_response(&RevokeControllerResponse {}, framed)
}

async fn call_agent_host(
    Extension(hub): Extension<RemoteHub>,
    Extension(upstream): Extension<CursorProxy>,
    request: Request<Body>,
) -> Result<Response<Body>> {
    if !should_handle_locally(&hub, &request) {
        return proxy::forward(Extension(upstream), request).await;
    }
    let (framed, body) = read_request_body(request).await?;
    let req: CallAgentHostRequest = connect::decode_unary(&body)?;
    let method = RemoteAgentHostControllerMethod::try_from(req.method)
        .ok()
        .and_then(|m| m.agent_host_rpc_path())
        .ok_or_else(|| Error::Protocol(format!("unsupported controller method {}", req.method)))?;
    let data = hub.call_unary(&req.target_id, method, req.data).await?;
    unary_response(&CallAgentHostResponse { data }, framed)
}

async fn stream_agent_host(
    Extension(hub): Extension<RemoteHub>,
    Extension(upstream): Extension<CursorProxy>,
    request: Request<Body>,
) -> Result<Response<Body>> {
    if !should_handle_locally(&hub, &request) {
        return proxy::forward(Extension(upstream), request).await;
    }
    let (_framed, body) = read_request_body(request).await?;
    let req: StreamAgentHostRequest = connect::decode_unary(&body)?;
    let method = RemoteAgentHostControllerMethod::try_from(req.method)
        .ok()
        .and_then(|m| m.agent_host_rpc_path())
        .ok_or_else(|| Error::Protocol(format!("unsupported controller method {}", req.method)))?;
    let mut guard = hub.call_stream(&req.target_id, method, req.data).await?;
    let (tx, rx) = tokio::sync::mpsc::channel::<Bytes>(64);
    tokio::spawn(async move {
        while let Some(item) = guard.rx.recv().await {
            match item {
                Ok(data) => {
                    let msg = StreamAgentHostResponse {
                        data,
                        keepalive: false,
                    };
                    if let Ok(frame) = connect::encode_message(&msg) {
                        if tx.send(frame).await.is_err() {
                            return;
                        }
                    }
                }
                Err(error) => {
                    let err = connect::ConnectStreamError {
                        code: connect::ConnectCode::Unavailable,
                        message: error,
                        details: Vec::new(),
                    };
                    if let Ok(frame) = connect::encode_error_end_stream(&err) {
                        let _ = tx.send(frame).await;
                    }
                    guard.mark_finished();
                    return;
                }
            }
        }
        guard.mark_finished();
        let _ = tx.send(connect::encode_end_stream()).await;
    });

    let stream = ReceiverStream::new(rx).map(Ok::<Bytes, std::convert::Infallible>);
    let mut response = Response::new(Body::from_stream(stream));
    *response.status_mut() = StatusCode::OK;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/connect+proto"),
    );
    Ok(response)
}
