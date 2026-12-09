//! Implements Cursor analytics endpoints and event handling.
use axum::{
    body::{Body, Bytes},
    extract::Extension,
    http::{header, HeaderValue, Request, Response, StatusCode},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use bytes::{BufMut, BytesMut};
use prost::Message;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::{
    api::cursor::proxy, cursor::protocol::proto::aiserver::v1 as ai, local_app, Error, Result,
};

pub const BOOTSTRAP_STATSIG_PATH: &str = "/aiserver.v1.AnalyticsService/BootstrapStatsig";
pub const LOG_STATSIG_EXPOSURES_PATH: &str = "/aiserver.v1.AnalyticsService/LogStatsigExposures";
pub const FIRST_WINDOW_STATSIG_DECISION_PATH: &str =
    "/aiserver.v1.AnalyticsService/GetFirstWindowStatsigDecision";

const AGENT_RETRIES_GATE: &str = "nal_agent_retries";
const CLIENT_AGENT_LOOP_GATE: &str = "agent_host_local_loop";
const GOAL_CONTINUATION_GATE: &str = "agent_goal_continuation";
const NAL_WEBSOCKET_CLIENT_GATE: &str = "nal_websocket_client";
const RUN_INFERENCE_WEBSOCKET_CLIENT_GATE: &str = "run_inference_websocket_client";
const REMOTE_AGENT_HOST_GLASS_GATE: &str = "remote_agent_host_glass";
const REMOTE_AGENT_HOST_QR_PAIRING_GATE: &str = "remote_agent_host_qr_pairing";
const LOCAL_RULE: &str = "local_enabled";

#[derive(Clone, PartialEq, Message)]
struct BootstrapStatsigResponse {
    #[prost(string, tag = "1")]
    config: String,
    #[prost(uint64, tag = "2")]
    generated_at_ms: u64,
}

pub async fn bootstrap_statsig(
    Extension(upstream): Extension<proxy::CursorProxy>,
    request: Request<Body>,
) -> Result<Response<Body>> {
    bootstrap_statsig_with_remote(upstream, request, false).await
}

pub async fn bootstrap_statsig_with_remote(
    upstream: proxy::CursorProxy,
    request: Request<Body>,
    remote_control_enabled: bool,
) -> Result<Response<Body>> {
    match proxy::forward_buffered(&upstream, request).await {
        Ok(response) if response.status.is_success() => {
            match patch_upstream(response, remote_control_enabled) {
                Ok(response) => Ok(response),
                Err(error) => {
                    tracing::warn!(%error, "Cursor Statsig bootstrap was invalid; using local bootstrap");
                    local_response(remote_control_enabled)
                }
            }
        }
        Ok(response) => {
            tracing::warn!(status = %response.status, "Cursor Statsig bootstrap was rejected; using local bootstrap");
            local_response(remote_control_enabled)
        }
        Err(error) => {
            tracing::warn!(%error, "Cursor Statsig bootstrap was unavailable; using local bootstrap");
            local_response(remote_control_enabled)
        }
    }
}

pub async fn log_statsig_exposures(
    Extension(upstream): Extension<proxy::CursorProxy>,
    request: Request<Body>,
) -> Result<Response<Body>> {
    if local_app::request_uses_local_cursor_token(request.headers()) {
        consume_body(request).await?;
        return Ok(proto_response(ai::LogStatsigExposuresResponse {}));
    }
    proxy::forward(Extension(upstream), request).await
}

pub async fn get_first_window_statsig_decision(
    Extension(upstream): Extension<proxy::CursorProxy>,
    request: Request<Body>,
) -> Result<Response<Body>> {
    if local_app::request_uses_local_cursor_token(request.headers()) {
        consume_body(request).await?;
        return Ok(proto_response(ai::GetFirstWindowStatsigDecisionResponse {
            variant: "control".into(),
            reason: "local".into(),
        }));
    }
    proxy::forward(Extension(upstream), request).await
}

async fn consume_body(request: Request<Body>) -> Result<()> {
    axum::body::to_bytes(request.into_body(), usize::MAX)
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

fn patch_upstream(
    response: proxy::BufferedResponse,
    remote_control_enabled: bool,
) -> Result<Response<Body>> {
    let (framed, payload) = unary_payload(&response.body)?;
    let mut message = BootstrapStatsigResponse::decode(payload)?;
    let mut config = serde_json::from_str::<Value>(&message.config)?;
    configure_agent_runtime_with_remote(&mut config, remote_control_enabled)?;
    message.config = serde_json::to_string(&config)?;
    Ok(response.with_body(encode_unary(&message, framed)))
}

fn local_response(remote_control_enabled: bool) -> Result<Response<Body>> {
    let generated_at_ms = chrono::Utc::now().timestamp_millis() as u64;
    let mut config = json!({
        "feature_gates": {},
        "dynamic_configs": {},
        "layer_configs": {},
        "user": {
            "userID": "local_ultra",
            "customIDs": { "localUserID": "local_ultra" }
        },
        "has_updates": true,
        "hash_used": "none",
        "sdkParams": {
            "stableID": "local_ultra",
            "disableDiagnosticsLogging": true
        },
        "time": generated_at_ms
    });
    configure_agent_runtime_with_remote(&mut config, remote_control_enabled)?;
    let message = BootstrapStatsigResponse {
        config: serde_json::to_string(&config)?,
        generated_at_ms,
    };
    Ok(proto_response(message))
}

pub fn configure_agent_runtime(config: &mut Value) -> Result<()> {
    configure_agent_runtime_with_remote(config, false)
}

pub fn configure_agent_runtime_with_remote(
    config: &mut Value,
    remote_control_enabled: bool,
) -> Result<()> {
    let retries_key = statsig_key(config, AGENT_RETRIES_GATE);
    let loop_key = statsig_key(config, CLIENT_AGENT_LOOP_GATE);
    let goal_key = statsig_key(config, GOAL_CONTINUATION_GATE);
    let nal_ws_key = statsig_key(config, NAL_WEBSOCKET_CLIENT_GATE);
    let inference_ws_key = statsig_key(config, RUN_INFERENCE_WEBSOCKET_CLIENT_GATE);
    let remote_glass_key = statsig_key(config, REMOTE_AGENT_HOST_GLASS_GATE);
    let remote_qr_key = statsig_key(config, REMOTE_AGENT_HOST_QR_PAIRING_GATE);
    let root = config
        .as_object_mut()
        .ok_or_else(|| Error::Protocol("Statsig bootstrap config must be an object".into()))?;
    let gates = root
        .entry("feature_gates")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| Error::Protocol("Statsig feature_gates must be an object".into()))?;
    gates.insert(retries_key.clone(), feature_gate(&retries_key, true));
    // BYOK owns the agent loop through AgentService/RunSSE. Cursor's client-owned
    // loop uses InferenceService/RunInferenceSSE and a different Bidi protocol.
    gates.insert(loop_key.clone(), feature_gate(&loop_key, false));
    // Cursor's idle scheduler dispatches GoalContinuationAction only with this gate enabled.
    gates.insert(goal_key.clone(), feature_gate(&goal_key, true));
    // Cursor 3.33.34 ("Grok Build") switches to wss://api2.cursor.sh/agent/v1/run
    // when HTTP/2 is disabled and these gates are enabled; keep traffic on RunSSE.
    gates.insert(nal_ws_key.clone(), feature_gate(&nal_ws_key, false));
    gates.insert(
        inference_ws_key.clone(),
        feature_gate(&inference_ws_key, false),
    );
    if remote_control_enabled {
        gates.insert(
            remote_glass_key.clone(),
            feature_gate(&remote_glass_key, true),
        );
        gates.insert(remote_qr_key.clone(), feature_gate(&remote_qr_key, true));
    }
    Ok(())
}

fn statsig_key(config: &Value, name: &str) -> String {
    match config.get("hash_used").and_then(Value::as_str) {
        Some("djb2") => djb2(name),
        Some("sha256") => STANDARD.encode(Sha256::digest(name.as_bytes())),
        _ => name.to_owned(),
    }
}

fn djb2(value: &str) -> String {
    value
        .encode_utf16()
        .fold(0_u32, |hash, character| {
            hash.wrapping_mul(31).wrapping_add(u32::from(character))
        })
        .to_string()
}

fn feature_gate(name: &str, value: bool) -> Value {
    json!({
        "name": name,
        "value": value,
        "rule_id": LOCAL_RULE,
        "ruleID": LOCAL_RULE,
        "group_name": LOCAL_RULE,
        "groupName": LOCAL_RULE,
        "secondary_exposures": [],
        "secondaryExposures": [],
        "undelegated_secondary_exposures": [],
        "undelegatedSecondaryExposures": [],
        "is_device_based": false,
        "isDeviceBased": false,
        "id_type": "userID",
        "idType": "userID"
    })
}

fn unary_payload(body: &Bytes) -> Result<(bool, &[u8])> {
    if body.len() < 5 {
        return Ok((false, body));
    }
    let flags = body[0];
    let length = u32::from_be_bytes([body[1], body[2], body[3], body[4]]) as usize;
    if length != body.len() - 5 {
        return Ok((false, body));
    }
    if flags != 0 {
        return Err(Error::Protocol(format!(
            "cannot patch compressed or terminal Statsig frame: flags={flags}"
        )));
    }
    Ok((true, &body[5..]))
}

fn encode_unary(message: &impl Message, framed: bool) -> Bytes {
    let payload = message.encode_to_vec();
    if !framed {
        return Bytes::from(payload);
    }
    let mut output = BytesMut::with_capacity(5 + payload.len());
    output.put_u8(0);
    output.put_u32(payload.len() as u32);
    output.extend_from_slice(&payload);
    output.freeze()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bootstrap_enables_native_goal_continuation() {
        for hash_used in ["none", "djb2", "sha256"] {
            let mut config = json!({"hash_used": hash_used, "feature_gates": {}});
            let goal_key = statsig_key(&config, "agent_goal_continuation");
            config["feature_gates"][&goal_key] = json!({"value": false});
            configure_agent_runtime(&mut config).unwrap();
            assert_eq!(
                config["feature_gates"][&goal_key]["value"], true,
                "{hash_used}"
            );
        }
    }

    #[test]
    fn bootstrap_selects_the_byok_server_owned_agent_loop() {
        for hash_used in ["none", "djb2", "sha256"] {
            let mut config = json!({"hash_used": hash_used, "feature_gates": {}});
            let loop_key = statsig_key(&config, "agent_host_local_loop");
            let host_key = statsig_key(&config, "cursor_agent_host");
            let retries_key = statsig_key(&config, AGENT_RETRIES_GATE);
            config["feature_gates"][&loop_key] = json!({"value": true});
            config["feature_gates"][&host_key] = json!({"value": true});

            configure_agent_runtime(&mut config).unwrap();

            assert_eq!(
                config["feature_gates"][&loop_key]["value"], false,
                "{hash_used}"
            );
            assert_eq!(config["feature_gates"][&host_key]["value"], true);
            assert_eq!(config["feature_gates"][&retries_key]["value"], true);
        }
    }

    #[test]
    fn bootstrap_disables_websocket_agent_transport_gates() {
        for hash_used in ["none", "djb2", "sha256"] {
            let mut config = json!({"hash_used": hash_used, "feature_gates": {}});
            let nal_ws_key = statsig_key(&config, NAL_WEBSOCKET_CLIENT_GATE);
            let inference_ws_key = statsig_key(&config, RUN_INFERENCE_WEBSOCKET_CLIENT_GATE);
            config["feature_gates"][&nal_ws_key] = json!({"value": true});
            config["feature_gates"][&inference_ws_key] = json!({"value": true});

            configure_agent_runtime(&mut config).unwrap();

            assert_eq!(
                config["feature_gates"][&nal_ws_key]["value"], false,
                "{hash_used}"
            );
            assert_eq!(
                config["feature_gates"][&inference_ws_key]["value"], false,
                "{hash_used}"
            );
        }
    }

    #[test]
    fn bootstrap_enables_remote_control_gates_only_when_requested() {
        for hash_used in ["none", "djb2", "sha256"] {
            let mut disabled = json!({"hash_used": hash_used, "feature_gates": {}});
            let glass_key = statsig_key(&disabled, REMOTE_AGENT_HOST_GLASS_GATE);
            let qr_key = statsig_key(&disabled, REMOTE_AGENT_HOST_QR_PAIRING_GATE);

            configure_agent_runtime_with_remote(&mut disabled, false).unwrap();
            assert!(
                disabled["feature_gates"].get(&glass_key).is_none(),
                "{hash_used}"
            );
            assert!(
                disabled["feature_gates"].get(&qr_key).is_none(),
                "{hash_used}"
            );

            let mut enabled = json!({"hash_used": hash_used, "feature_gates": {}});
            enabled["feature_gates"][&glass_key] = json!({"value": false});
            enabled["feature_gates"][&qr_key] = json!({"value": false});

            configure_agent_runtime_with_remote(&mut enabled, true).unwrap();
            assert_eq!(
                enabled["feature_gates"][&glass_key]["value"], true,
                "{hash_used}"
            );
            assert_eq!(
                enabled["feature_gates"][&qr_key]["value"], true,
                "{hash_used}"
            );
        }
    }
}
