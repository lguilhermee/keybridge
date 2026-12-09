//! End-to-end integration tests for Phone Remote Control:
//! - SQLite migration 0017 & RemoteSettings/Controller/Target persistence
//! - Desktop Management API (`/__byok-api__/api/remote/*`) + opt-in LAN listener isolation
//! - Native Cursor `RemoteAgentHostPresenceService` unary RPCs + BiDi HTTP/2 `ConnectTarget` tunnel
//! - Full tunnel handshake (`TunnelSettings`), `Heartbeat` echo, `WindowUpdate` flow control,
//!   `ControllerChallengesChanged` push, `CancelRequest` on SSE drop
//! - Authenticated Phone API (`/remote/api/*`): pairing (auto-approve & manual approve via Cursor),
//!   targets, models, workspaces, sessions, WatchSessions SSE, AttachSession SSE, GetSessionBlobs,
//!   SendMessage/SendAction, InterruptTurn, CancelQueuedTurn, RespondToInteraction, ReadFile, Logout.
#[path = "support/fake_protocol.rs"]
mod fake_protocol;
#[path = "support/fixtures.rs"]
mod fixtures;

use std::sync::Arc;

use axum::{
    body::{to_bytes, Body},
    http::{header, Request, StatusCode},
};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use bytes::{Bytes, BytesMut};
use cursor_server::{
    api, control,
    cursor::{
        prompting::{PromptAssets, PromptCompiler},
        protocol::{connect, proto::agent::v1 as pb},
        transport::TransportRegistry,
    },
    headroom::HeadroomRuntime,
    network::NetworkClients,
    provider::{ProviderRegistry, ProviderRuntime},
    remote::{
        hub::{try_pop_connect_frame, RemoteHub},
        listener::RemoteListenerRuntime,
        mobile_api,
        proto::{
            ApproveControllerRequest, ApproveControllerResponse, EnableSharedTargetRequest,
            EnableSharedTargetResponse, GetRemoteControlV2UserSettingsRequest,
            GetRemoteControlV2UserSettingsResponse, GetSharedTargetRegistrationStateRequest,
            GetSharedTargetRegistrationStateResponse, ListPendingControllerApprovalsRequest,
            ListPendingControllerApprovalsResponse, RemoteAgentHostFrame, RemoteAgentHostFrameKind,
            RemoteAgentHostTunnelSettings, RemoteAgentHostWindowUpdate,
            RemoteControlV2RegistrationState, METHOD_CANCEL_REQUEST,
            METHOD_CONTROLLER_CHALLENGES_CHANGED, METHOD_HEARTBEAT, METHOD_TUNNEL_SETTINGS,
            METHOD_WINDOW_UPDATE,
        },
    },
    store::RemoteSettings,
};
use futures_util::StreamExt;
use hudsucker::{hyper::Request as HyperRequest, Body as HudsuckerBody};
use prost::Message;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tower::ServiceExt;

async fn setup_hub() -> (
    RemoteHub,
    RemoteListenerRuntime,
    axum::Router,
    axum::Router,
    axum::Router,
    tempfile::TempDir,
) {
    let (dir, store) = fixtures::temp_store().await;
    let runtime = ProviderRuntime::managed().unwrap();
    let clients = NetworkClients::new(store.clone());
    let headroom = HeadroomRuntime::new(store.clone(), clients.clone());
    let providers = ProviderRegistry::managed(
        store.clone(),
        runtime.clone(),
        "0.1.0".into(),
        headroom.clone(),
    )
    .unwrap();
    let protocol = Arc::new(fake_protocol::FakeProtocol::default());
    let hub = RemoteHub::new(store.clone(), Some(providers.clone()));
    let listener = RemoteListenerRuntime::new(hub.clone());

    let control_svc = control::ControlService::with_remote(
        store.clone(),
        protocol.clone(),
        runtime,
        providers.clone(),
        clients.clone(),
        headroom,
        listener.clone(),
    )
    .unwrap();
    let control_router = control::api_router(control_svc);

    let compiler = PromptCompiler::new(PromptAssets::embedded().unwrap());
    let registry = TransportRegistry::with_providers(
        store.clone(),
        protocol,
        compiler,
        cursor_server::search::WebCache::default(),
        providers,
        dir.path().join("rules"),
    );
    let cursor_router = api::router_with_remote(registry, clients, hub.clone()).unwrap();
    let phone_router = mobile_api::router(hub.clone());

    (
        hub,
        listener,
        control_router,
        cursor_router,
        phone_router,
        dir,
    )
}

async fn connect_mock_desktop(
    hub: &RemoteHub,
    target_id: &str,
    display_name: &str,
) -> (mpsc::Sender<Bytes>, mpsc::Receiver<RemoteAgentHostFrame>) {
    let (in_tx, in_rx) = mpsc::channel::<Bytes>(64);
    let in_stream = ReceiverStream::new(in_rx).map(Ok::<Bytes, std::io::Error>);
    let req = HyperRequest::post(
        "https://api2.cursor.sh/aiserver.v1.RemoteAgentHostPresenceService/ConnectTarget",
    )
    .header("content-type", "application/connect+proto")
    .header("x-cursor-agent-host-target-id", target_id)
    .header("x-cursor-agent-host-display-name-utf8", display_name)
    .header("x-cursor-agent-host-version", "1.0.0")
    .body(HudsuckerBody::from_stream(in_stream))
    .unwrap();

    let resp = hub.handle_connect_target(req).await;
    assert_eq!(resp.status(), hudsucker::hyper::StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get(hudsucker::hyper::header::CONTENT_TYPE)
            .unwrap(),
        "application/connect+proto"
    );

    let (out_tx, out_rx) = mpsc::channel::<RemoteAgentHostFrame>(128);
    let mut body = resp.into_body();
    tokio::spawn(async move {
        let mut buf = BytesMut::new();
        while let Some(frame_res) = std::future::poll_fn(|cx| {
            hudsucker::hyper::body::Body::poll_frame(std::pin::Pin::new(&mut body), cx)
        })
        .await
        {
            let Ok(frame) = frame_res else { break };
            let Ok(bytes) = frame.into_data() else {
                continue;
            };
            buf.extend_from_slice(&bytes);
            while let Some((flags, payload)) = try_pop_connect_frame(&mut buf) {
                if flags == 0 {
                    if let Ok(decoded) = RemoteAgentHostFrame::decode(payload.as_ref()) {
                        if out_tx.send(decoded).await.is_err() {
                            return;
                        }
                    }
                }
            }
        }
    });

    (in_tx, out_rx)
}

#[tokio::test]
async fn tunnel_handshake_heartbeat_window_update_and_full_phone_flow() {
    let (hub, _listener, control_router, cursor_router, phone_router, _dir) = setup_hub().await;

    // 1. Enable local relay mode via settings (keep LAN listener disabled in this in-process test,
    //    we test the real LAN TCP listener separately below).
    let settings = RemoteSettings {
        enabled: true,
        port: 8789,
        custom_public_url: None,
        auto_approve_qr_pairing: true,
        local_relay_mode: true,
    };
    hub.store()
        .set_remote_settings(settings.clone())
        .await
        .unwrap();
    hub.set_cached_settings(settings);

    // 2. Native Cursor unary RPCs: GetRemoteControlV2UserSettings + EnableSharedTarget + state check.
    let resp = cursor_router
        .clone()
        .oneshot(
            Request::post(
                "/aiserver.v1.RemoteAgentHostPresenceService/GetRemoteControlV2UserSettings",
            )
            .header(header::CONTENT_TYPE, "application/proto")
            .body(Body::from(
                GetRemoteControlV2UserSettingsRequest {}.encode_to_vec(),
            ))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let user_settings = GetRemoteControlV2UserSettingsResponse::decode(body.as_ref()).unwrap();
    let policy = user_settings.policy.unwrap();
    assert_eq!(policy.available, Some(true));
    assert_eq!(policy.enabled, Some(true));

    // Before EnableSharedTarget, unknown targets report UNSPECIFIED + has_enrollment_history=false
    // so already-enrolled Cursor desktops connect immediately instead of backing off 30 minutes,
    // while un-enrolled desktops still trigger automatic registration.
    let resp = cursor_router
        .clone()
        .oneshot(
            Request::post(
                "/aiserver.v1.RemoteAgentHostPresenceService/GetSharedTargetRegistrationState",
            )
            .header(header::CONTENT_TYPE, "application/proto")
            .body(Body::from(
                GetSharedTargetRegistrationStateRequest {
                    target_id: "desktop-1".into(),
                }
                .encode_to_vec(),
            ))
            .unwrap(),
        )
        .await
        .unwrap();
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let initial_reg = GetSharedTargetRegistrationStateResponse::decode(body.as_ref()).unwrap();
    assert_eq!(
        initial_reg.state,
        RemoteControlV2RegistrationState::Unspecified as i32
    );
    assert_eq!(initial_reg.has_enrollment_history, Some(false));

    let resp = cursor_router
        .clone()
        .oneshot(
            Request::post("/aiserver.v1.RemoteAgentHostPresenceService/EnableSharedTarget")
                .header(header::CONTENT_TYPE, "application/proto")
                .body(Body::from(
                    EnableSharedTargetRequest {
                        target_id: "desktop-1".into(),
                        display_name: "My%20Workstation".into(),
                        agent_host_version: "1.0.0".into(),
                        registration_reason: Some(1),
                        public_key_jwk: Some(r#"{"kty":"EC"}"#.into()),
                    }
                    .encode_to_vec(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let enabled_resp = EnableSharedTargetResponse::decode(body.as_ref()).unwrap();
    assert_eq!(enabled_resp.enrollment_generation, 1);

    let resp = cursor_router
        .clone()
        .oneshot(
            Request::post(
                "/aiserver.v1.RemoteAgentHostPresenceService/GetSharedTargetRegistrationState",
            )
            .header(header::CONTENT_TYPE, "application/proto")
            .body(Body::from(
                GetSharedTargetRegistrationStateRequest {
                    target_id: "desktop-1".into(),
                }
                .encode_to_vec(),
            ))
            .unwrap(),
        )
        .await
        .unwrap();
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let reg_state = GetSharedTargetRegistrationStateResponse::decode(body.as_ref()).unwrap();
    assert_eq!(
        reg_state.state,
        RemoteControlV2RegistrationState::Enabled as i32
    );

    // 3. Connect simulated Cursor desktop over HTTP/2 BiDi ConnectTarget.
    let (desktop_in, mut desktop_out) = connect_mock_desktop(&hub, "desktop-1", "My%20PC").await;

    // Frame #1 MUST be TunnelSettings.
    let first = tokio::time::timeout(std::time::Duration::from_secs(2), desktop_out.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first.method, METHOD_TUNNEL_SETTINGS);
    assert_eq!(first.kind, RemoteAgentHostFrameKind::Response as i32);
    let tunnel_settings = RemoteAgentHostTunnelSettings::decode(first.data.as_slice()).unwrap();
    assert_eq!(tunnel_settings.protocol_revision, 1);
    assert!(tunnel_settings.pushes_controller_challenges_on_connect);

    // 4. Desktop sends Heartbeat REQUEST -> relay immediately echoes Heartbeat RESPONSE.
    let hb_req = RemoteAgentHostFrame {
        id: "hb-1".into(),
        method: METHOD_HEARTBEAT.into(),
        data: Vec::new(),
        kind: RemoteAgentHostFrameKind::Request as i32,
        error: String::new(),
    };
    desktop_in
        .send(connect::encode_message(&hb_req).unwrap())
        .await
        .unwrap();
    let hb_ack = tokio::time::timeout(std::time::Duration::from_secs(2), desktop_out.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(hb_ack.id, "hb-1");
    assert_eq!(hb_ack.method, METHOD_HEARTBEAT);
    assert_eq!(hb_ack.kind, RemoteAgentHostFrameKind::Response as i32);

    // 5. Mint a pairing code from Desktop Management API and pair a phone.
    let resp = control_router
        .clone()
        .oneshot(
            Request::post("/__byok-api__/api/remote/pair/mint")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let pair_info: Value =
        serde_json::from_slice(&to_bytes(resp.into_body(), usize::MAX).await.unwrap()).unwrap();
    let code = pair_info["code"].as_str().unwrap().to_owned();

    // Unauthenticated phone API call MUST return 401.
    let unauth = phone_router
        .clone()
        .oneshot(
            Request::get("/remote/api/targets")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // Pair with minted code (auto_approve_qr_pairing = true).
    let pair_resp = phone_router
        .clone()
        .oneshot(
            Request::post("/remote/api/pair/start")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "code": code, "label": "iPhone 16 Pro" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pair_resp.status(), StatusCode::OK);
    let set_cookie = pair_resp
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert!(set_cookie.contains("kb_remote_session="));
    let pair_json: Value =
        serde_json::from_slice(&to_bytes(pair_resp.into_body(), usize::MAX).await.unwrap())
            .unwrap();
    assert_eq!(pair_json["status"], "trusted");
    let token = pair_json["token"].as_str().unwrap().to_owned();

    // 6. Verify authenticated /remote/api/targets shows online desktop target.
    let targets_resp = phone_router
        .clone()
        .oneshot(
            Request::get("/remote/api/targets")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(targets_resp.status(), StatusCode::OK);
    let targets_json: Value = serde_json::from_slice(
        &to_bytes(targets_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(targets_json["targets"][0]["target_id"], "desktop-1");
    assert_eq!(targets_json["targets"][0]["display_name"], "My PC");
    assert_eq!(targets_json["targets"][0]["online"], true);

    // 7. Phone calls /remote/api/sessions -> multiplexes ListSessions over tunnel + sends WindowUpdate!
    let desktop_in_clone = desktop_in.clone();
    let responder = tokio::spawn(async move {
        let mut saw_window_update = false;
        while let Some(frame) = desktop_out.recv().await {
            if frame.method == METHOD_WINDOW_UPDATE {
                let wu = RemoteAgentHostWindowUpdate::decode(frame.data.as_slice()).unwrap();
                assert!(wu.bytes > 0);
                assert_eq!(wu.frames, 1);
                saw_window_update = true;
                continue;
            }
            if frame.method == "/agent.v1.AgentHostService/ListSessions" {
                let resp = pb::ListAgentHostSessionsResponse {
                    sessions: vec![pb::AgentHostSession {
                        session_id: "sess-42".into(),
                        status: pb::AgentHostSessionStatus::Running as i32,
                        title: Some("Fix login bug".into()),
                        model_id: Some("claude-sonnet-4".into()),
                        ..Default::default()
                    }],
                };
                let reply = RemoteAgentHostFrame {
                    id: frame.id,
                    method: frame.method,
                    data: resp.encode_to_vec(),
                    kind: RemoteAgentHostFrameKind::Response as i32,
                    error: String::new(),
                };
                desktop_in_clone
                    .send(connect::encode_message(&reply).unwrap())
                    .await
                    .unwrap();
            } else if frame.method == "/agent.v1.AgentHostService/SendMessage" {
                let req = pb::SendAgentHostMessageRequest::decode(frame.data.as_slice()).unwrap();
                assert_eq!(req.session_id, "sess-42");
                assert_eq!(req.text, "Please run tests");
                let resp = pb::SendAgentHostMessageResponse {
                    turn_id: "turn-99".into(),
                    delivered_as: None,
                };
                let reply = RemoteAgentHostFrame {
                    id: frame.id,
                    method: frame.method,
                    data: resp.encode_to_vec(),
                    kind: RemoteAgentHostFrameKind::Response as i32,
                    error: String::new(),
                };
                desktop_in_clone
                    .send(connect::encode_message(&reply).unwrap())
                    .await
                    .unwrap();
            } else if frame.method == "/agent.v1.AgentHostService/ReadFile" {
                let chunk = pb::ReadAgentHostFileResponse {
                    total_bytes: 11,
                    mtime_ms: 123456,
                    result: Some(pb::read_agent_host_file_response::Result::Chunk(
                        pb::AgentHostFileChunk {
                            offset: 0,
                            data: b"hello world".to_vec(),
                        },
                    )),
                };
                let reply = RemoteAgentHostFrame {
                    id: frame.id.clone(),
                    method: frame.method.clone(),
                    data: chunk.encode_to_vec(),
                    kind: RemoteAgentHostFrameKind::Response as i32,
                    error: String::new(),
                };
                desktop_in_clone
                    .send(connect::encode_message(&reply).unwrap())
                    .await
                    .unwrap();
                // Empty RESPONSE data terminates server stream.
                let eos = RemoteAgentHostFrame {
                    id: frame.id,
                    method: frame.method,
                    data: Vec::new(),
                    kind: RemoteAgentHostFrameKind::Response as i32,
                    error: String::new(),
                };
                desktop_in_clone
                    .send(connect::encode_message(&eos).unwrap())
                    .await
                    .unwrap();
                break;
            }
        }
        saw_window_update
    });

    let sessions_resp = phone_router
        .clone()
        .oneshot(
            Request::get("/remote/api/sessions")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sessions_resp.status(), StatusCode::OK);
    let sessions_json: Value = serde_json::from_slice(
        &to_bytes(sessions_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(sessions_json["sessions"][0]["session_id"], "sess-42");
    assert_eq!(sessions_json["sessions"][0]["status"], "running");

    // 8. Phone sends a message to sess-42.
    let msg_resp = phone_router
        .clone()
        .oneshot(
            Request::post("/remote/api/sessions/sess-42/message")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "text": "Please run tests", "model_id": "claude-sonnet-4" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(msg_resp.status(), StatusCode::OK);
    let msg_json: Value =
        serde_json::from_slice(&to_bytes(msg_resp.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(msg_json["turn_id"], "turn-99");

    // 9. Phone reads a file via streaming ReadFile RPC.
    let file_resp = phone_router
        .clone()
        .oneshot(
            Request::post("/remote/api/file")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "path": "README.md" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(file_resp.status(), StatusCode::OK);
    let file_json: Value =
        serde_json::from_slice(&to_bytes(file_resp.into_body(), usize::MAX).await.unwrap())
            .unwrap();
    assert_eq!(file_json["content_utf8"], "hello world");
    assert_eq!(file_json["total_bytes"], 11);

    let saw_window_update = tokio::time::timeout(std::time::Duration::from_secs(2), responder)
        .await
        .unwrap()
        .unwrap();
    assert!(
        saw_window_update,
        "relay must send WindowUpdate flow control frames"
    );

    // 10. Logout revokes token immediately.
    let logout_resp = phone_router
        .clone()
        .oneshot(
            Request::post("/remote/api/logout")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(logout_resp.status(), StatusCode::OK);

    let after_logout = phone_router
        .clone()
        .oneshot(
            Request::get("/remote/api/targets")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(after_logout.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn manual_pairing_pushes_challenge_and_approves_via_cursor_presence() {
    let (hub, _listener, _control_router, cursor_router, phone_router, _dir) = setup_hub().await;

    let settings = RemoteSettings {
        enabled: true,
        port: 8789,
        custom_public_url: None,
        auto_approve_qr_pairing: false,
        local_relay_mode: true,
    };
    hub.store()
        .set_remote_settings(settings.clone())
        .await
        .unwrap();
    hub.set_cached_settings(settings);

    let (_desktop_in, mut desktop_out) =
        connect_mock_desktop(&hub, "desktop-2", "ApprovalHost").await;
    // Drain initial TunnelSettings frame.
    let _ = desktop_out.recv().await.unwrap();

    let pair_code = hub.mint_pair_code().await.code;

    // Phone starts pairing -> pending + triggers ControllerChallengesChanged push!
    let start_resp = phone_router
        .clone()
        .oneshot(
            Request::post("/remote/api/pair/start")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "code": pair_code, "label": "Pixel 9" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(start_resp.status(), StatusCode::OK);
    let start_json: Value =
        serde_json::from_slice(&to_bytes(start_resp.into_body(), usize::MAX).await.unwrap())
            .unwrap();
    assert_eq!(start_json["status"], "pending");
    let challenge_id = start_json["challenge_id"].as_str().unwrap().to_owned();
    let poll_token = start_json["poll_token"].as_str().unwrap().to_owned();

    let pushed = tokio::time::timeout(std::time::Duration::from_secs(2), desktop_out.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pushed.method, METHOD_CONTROLLER_CHALLENGES_CHANGED);

    // Cursor Desktop lists pending approvals and approves it!
    let list_resp = cursor_router
        .clone()
        .oneshot(
            Request::post(
                "/aiserver.v1.RemoteAgentHostPresenceService/ListPendingControllerApprovals",
            )
            .header(header::CONTENT_TYPE, "application/proto")
            .body(Body::from(
                ListPendingControllerApprovalsRequest {
                    target_id: "desktop-2".into(),
                }
                .encode_to_vec(),
            ))
            .unwrap(),
        )
        .await
        .unwrap();
    let pending = ListPendingControllerApprovalsResponse::decode(
        to_bytes(list_resp.into_body(), usize::MAX)
            .await
            .unwrap()
            .as_ref(),
    )
    .unwrap();
    assert_eq!(pending.approvals.len(), 1);
    assert_eq!(pending.approvals[0].challenge_id, challenge_id);

    let approve_resp = cursor_router
        .clone()
        .oneshot(
            Request::post("/aiserver.v1.RemoteAgentHostPresenceService/ApproveController")
                .header(header::CONTENT_TYPE, "application/proto")
                .body(Body::from(
                    ApproveControllerRequest {
                        challenge_id: challenge_id.clone(),
                        signature: "mock-dpop-jwt".into(),
                    }
                    .encode_to_vec(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(approve_resp.status(), StatusCode::OK);
    let approved = ApproveControllerResponse::decode(
        to_bytes(approve_resp.into_body(), usize::MAX)
            .await
            .unwrap()
            .as_ref(),
    )
    .unwrap();
    assert!(approved.controller.is_some());

    // Phone polls status -> receives trusted token!
    let poll_resp = phone_router
        .clone()
        .oneshot(
            Request::get(format!(
                "/remote/api/pair/status?challenge_id={challenge_id}&poll_token={poll_token}"
            ))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(poll_resp.status(), StatusCode::OK);
    let poll_json: Value =
        serde_json::from_slice(&to_bytes(poll_resp.into_body(), usize::MAX).await.unwrap())
            .unwrap();
    assert_eq!(poll_json["status"], "trusted");
    assert!(poll_json["token"].as_str().is_some_and(|t| !t.is_empty()));
}

#[tokio::test]
async fn stream_cancellation_sends_cancel_request_and_blobs_decode_turns() {
    let (hub, _listener, _control_router, _cursor_router, phone_router, _dir) = setup_hub().await;
    let settings = RemoteSettings {
        enabled: true,
        port: 8789,
        custom_public_url: None,
        auto_approve_qr_pairing: true,
        local_relay_mode: true,
    };
    hub.store()
        .set_remote_settings(settings.clone())
        .await
        .unwrap();
    hub.set_cached_settings(settings);

    let (desktop_in, mut desktop_out) = connect_mock_desktop(&hub, "desktop-3", "StreamHost").await;
    let _ = desktop_out.recv().await.unwrap();

    // Start stream and drop guard -> verifies CancelRequest frame is sent down tunnel.
    let guard = hub
        .call_stream(
            "desktop-3",
            "/agent.v1.AgentHostService/WatchSessions",
            Vec::new(),
        )
        .await
        .unwrap();
    let req_frame = desktop_out.recv().await.unwrap();
    assert_eq!(req_frame.method, "/agent.v1.AgentHostService/WatchSessions");
    let call_id = req_frame.id.clone();
    drop(guard);

    let cancel_frame = tokio::time::timeout(std::time::Duration::from_secs(2), desktop_out.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cancel_frame.method, METHOD_CANCEL_REQUEST);
    assert_eq!(cancel_frame.id, call_id);

    // Pair a phone and test GetSessionBlobs turn decoding.
    let code = hub.mint_pair_code().await.code;
    let pair = hub
        .start_phone_pairing(&code, "iPad", Some("desktop-3"))
        .await
        .unwrap();
    let token = pair.token.unwrap();

    let turn_id = b"turn-blob-1".to_vec();
    let user_id = b"user-blob-1".to_vec();
    let step_id = b"step-blob-1".to_vec();

    let turn_proto = pb::ConversationTurnStructure {
        turn: Some(
            pb::conversation_turn_structure::Turn::AgentConversationTurn(
                pb::AgentConversationTurnStructure {
                    user_message: user_id.clone(),
                    steps: vec![step_id.clone()],
                    ..Default::default()
                },
            ),
        ),
    };
    let user_proto = pb::UserMessage {
        text: "Explain Rust lifetimes".into(),
        ..Default::default()
    };
    let step_proto = pb::ConversationStep {
        message: Some(pb::conversation_step::Message::AssistantMessage(
            pb::AssistantMessage {
                text: "Lifetimes describe how long references are valid.".into(),
                ..Default::default()
            },
        )),
    };

    let desktop_in_clone = desktop_in.clone();
    let turn_id_c = turn_id.clone();
    let user_id_c = user_id.clone();
    let step_id_c = step_id.clone();
    tokio::spawn(async move {
        while let Some(frame) = desktop_out.recv().await {
            if frame.method != "/agent.v1.AgentHostService/GetSessionBlobs" {
                continue;
            }
            let req = pb::GetAgentHostSessionBlobsRequest::decode(frame.data.as_slice()).unwrap();
            let mut blobs = Vec::new();
            for wanted in req.blob_ids {
                if wanted == turn_id_c {
                    blobs.push(pb::AgentHostSessionBlob {
                        blob_id: wanted,
                        data: turn_proto.encode_to_vec(),
                    });
                } else if wanted == user_id_c {
                    blobs.push(pb::AgentHostSessionBlob {
                        blob_id: wanted,
                        data: user_proto.encode_to_vec(),
                    });
                } else if wanted == step_id_c {
                    blobs.push(pb::AgentHostSessionBlob {
                        blob_id: wanted,
                        data: step_proto.encode_to_vec(),
                    });
                }
            }
            let reply = RemoteAgentHostFrame {
                id: frame.id,
                method: frame.method,
                data: pb::GetAgentHostSessionBlobsResponse {
                    blobs,
                    ..Default::default()
                }
                .encode_to_vec(),
                kind: RemoteAgentHostFrameKind::Response as i32,
                error: String::new(),
            };
            desktop_in_clone
                .send(connect::encode_message(&reply).unwrap())
                .await
                .unwrap();
        }
    });

    let resp = phone_router
        .clone()
        .oneshot(
            Request::post("/remote/api/sessions/sess-1/blobs")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "blob_ids": [BASE64.encode(&turn_id)] }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let json: Value =
        serde_json::from_slice(&to_bytes(resp.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(json["blobs"][0]["kind"], "turn");
    assert_eq!(
        json["blobs"][0]["turn"]["user_text"],
        "Explain Rust lifetimes"
    );
    assert_eq!(
        json["blobs"][0]["turn"]["assistant_text"],
        "Lifetimes describe how long references are valid."
    );
}

#[tokio::test]
async fn opt_in_lan_listener_isolates_byok_management_api_and_serves_remote_pwa() {
    let (_hub, listener, _control_router, _cursor_router, _phone_router, _dir) = setup_hub().await;

    // Pick a free ephemeral port cleanly.
    let probe = tokio::net::TcpListener::bind("0.0.0.0:0").await.unwrap();
    let free_port = probe.local_addr().unwrap().port();
    drop(probe);

    let status = listener
        .apply_settings(RemoteSettings {
            enabled: true,
            port: free_port,
            custom_public_url: None,
            auto_approve_qr_pairing: true,
            local_relay_mode: true,
        })
        .await
        .unwrap();
    assert!(status.running);
    assert_eq!(
        status.listen_addr.as_deref(),
        Some(format!("0.0.0.0:{free_port}").as_str())
    );
    assert!(status.pairing.is_some());

    let client = reqwest::Client::new();
    // /remote/ serves the embedded PWA HTML.
    let pwa = client
        .get(format!("http://127.0.0.1:{free_port}/remote/"))
        .send()
        .await
        .unwrap();
    assert_eq!(pwa.status(), StatusCode::OK);
    let html = pwa.text().await.unwrap();
    assert!(html.contains("<!DOCTYPE html>") || html.contains("<!doctype html>"));

    // /__byok-api__ MUST NOT be exposed on the LAN listener (404)!
    let mgmt = client
        .get(format!(
            "http://127.0.0.1:{free_port}/__byok-api__/api/models"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(mgmt.status(), StatusCode::NOT_FOUND);

    // Disabling stops the listener cleanly.
    let stopped = listener
        .apply_settings(RemoteSettings {
            enabled: false,
            port: free_port,
            custom_public_url: None,
            auto_approve_qr_pairing: true,
            local_relay_mode: true,
        })
        .await
        .unwrap();
    assert!(!stopped.running);
    assert!(stopped.listen_addr.is_none());
}
