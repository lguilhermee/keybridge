//! Encodes Keybridge `ModelEvent` streams into Devin's Connect-RPC `GetChatMessageResponse` frames.
use std::collections::BTreeMap;

use async_stream::stream;
use axum::{
    body::Body,
    http::{header, HeaderValue, StatusCode},
    response::Response,
};
use bytes::Bytes;
use futures_util::StreamExt;
use tokio_util::sync::CancellationToken;

use crate::{
    cursor::protocol::connect::{
        encode_end_stream, encode_error_end_stream, encode_message, ConnectCode, ConnectStreamError,
    },
    model::Usage,
    protocol::{FinishReason, ModelEvent, ProtocolStream},
    Error,
};

use super::{
    proto::{
        ChatToolCall, GetChatMessageResponse, ModelUsageStats, STOP_REASON_CONTENT_FILTER,
        STOP_REASON_FUNCTION_CALL, STOP_REASON_MAX_TOKENS, STOP_REASON_STOP_PATTERN,
    },
    translate::REPLAY_SIGNATURE_PREFIX,
};

struct PendingToolCall {
    call_id: String,
    name: String,
    arguments_json: String,
}

pub(super) fn connect_stream_response(
    mut upstream: ProtocolStream,
    cancellation: CancellationToken,
    message_id: String,
    model_uid: String,
) -> Response {
    let body = Body::from_stream(stream! {
        let mut pending_tools: BTreeMap<usize, PendingToolCall> = BTreeMap::new();
        let mut latest_usage: Option<Usage> = None;
        let mut sent_done = false;

        while let Some(item) = upstream.next().await {
            match item {
                Ok(ModelEvent::Start { .. })
                | Ok(ModelEvent::TextStart)
                | Ok(ModelEvent::TextEnd)
                | Ok(ModelEvent::ThinkingEnd) => {}
                Ok(ModelEvent::ThinkingStart) => {
                    let frame = GetChatMessageResponse {
                        message_id: message_id.clone(),
                        thinking_started: true,
                        ..Default::default()
                    };
                    if let Ok(bytes) = encode_message(&frame) {
                        yield Ok::<Bytes, std::io::Error>(bytes);
                    }
                }
                Ok(ModelEvent::ThinkingDelta(delta)) if !delta.is_empty() => {
                    let frame = GetChatMessageResponse {
                        message_id: message_id.clone(),
                        delta_thinking: delta,
                        ..Default::default()
                    };
                    if let Ok(bytes) = encode_message(&frame) {
                        yield Ok(bytes);
                    }
                }
                Ok(ModelEvent::ThinkingDelta(_)) => {}
                Ok(ModelEvent::TextDelta(delta)) if !delta.is_empty() => {
                    let frame = GetChatMessageResponse {
                        message_id: message_id.clone(),
                        delta_text: delta,
                        ..Default::default()
                    };
                    if let Ok(bytes) = encode_message(&frame) {
                        yield Ok(bytes);
                    }
                }
                Ok(ModelEvent::TextDelta(_)) => {}
                Ok(ModelEvent::ToolCallStart { index, call_id, name }) => {
                    pending_tools.insert(
                        index,
                        PendingToolCall {
                            call_id,
                            name,
                            arguments_json: String::new(),
                        },
                    );
                }
                Ok(ModelEvent::ToolCallArgumentsDelta { index, delta }) => {
                    if let Some(call) = pending_tools.get_mut(&index) {
                        call.arguments_json.push_str(&delta);
                    }
                }
                Ok(ModelEvent::ToolCallEnd { index }) => {
                    if let Some(call) = pending_tools.remove(&index) {
                        let frame = tool_call_frame(&message_id, call);
                        if let Ok(bytes) = encode_message(&frame) {
                            yield Ok(bytes);
                        }
                    }
                }
                Ok(ModelEvent::ProtocolReplayState(state)) => {
                    if let Ok(encoded) = serde_json::to_string(&state) {
                        let frame = GetChatMessageResponse {
                            message_id: message_id.clone(),
                            delta_signature: format!("{REPLAY_SIGNATURE_PREFIX}{encoded}"),
                            delta_signature_type: "kb-replay".into(),
                            ..Default::default()
                        };
                        if let Ok(bytes) = encode_message(&frame) {
                            yield Ok(bytes);
                        }
                    }
                }
                Ok(ModelEvent::Usage(usage)) => {
                    latest_usage = Some(usage);
                }
                Ok(ModelEvent::Done(reason)) => {
                    for (_, call) in std::mem::take(&mut pending_tools) {
                        let frame = tool_call_frame(&message_id, call);
                        if let Ok(bytes) = encode_message(&frame) {
                            yield Ok(bytes);
                        }
                    }
                    let (stop_reason, provider_refusal) = match reason {
                        FinishReason::Stop => (STOP_REASON_STOP_PATTERN, false),
                        FinishReason::Length => (STOP_REASON_MAX_TOKENS, false),
                        FinishReason::ToolUse => (STOP_REASON_FUNCTION_CALL, false),
                        FinishReason::Refusal(_) => (STOP_REASON_CONTENT_FILTER, true),
                    };
                    let usage = latest_usage.take().map(|u| to_proto_usage(u, &message_id, &model_uid, provider_refusal)).or_else(|| {
                        provider_refusal.then(|| ModelUsageStats {
                            message_id: message_id.clone(),
                            model_uid: model_uid.clone(),
                            provider_refusal: true,
                            ..Default::default()
                        })
                    });
                    let frame = GetChatMessageResponse {
                        message_id: message_id.clone(),
                        stop_reason,
                        usage,
                        actual_model_uid: Some(model_uid.clone()),
                        ..Default::default()
                    };
                    if let Ok(bytes) = encode_message(&frame) {
                        yield Ok(bytes);
                    }
                    yield Ok(encode_end_stream());
                    sent_done = true;
                    break;
                }
                Err(error) => {
                    let connect_error = ConnectStreamError {
                        code: map_connect_code(&error),
                        message: error.to_string(),
                        details: Vec::new(),
                    };
                    if let Ok(bytes) = encode_error_end_stream(&connect_error) {
                        yield Ok(bytes);
                    }
                    sent_done = true;
                    break;
                }
            }
        }

        if !sent_done {
            for (_, call) in std::mem::take(&mut pending_tools) {
                let frame = tool_call_frame(&message_id, call);
                if let Ok(bytes) = encode_message(&frame) {
                    yield Ok(bytes);
                }
            }
            let usage = latest_usage
                .take()
                .map(|u| to_proto_usage(u, &message_id, &model_uid, false));
            let frame = GetChatMessageResponse {
                message_id: message_id.clone(),
                stop_reason: STOP_REASON_STOP_PATTERN,
                usage,
                actual_model_uid: Some(model_uid.clone()),
                ..Default::default()
            };
            if let Ok(bytes) = encode_message(&frame) {
                yield Ok(bytes);
            }
            yield Ok(encode_end_stream());
        }
        cancellation.cancel();
    });

    let mut response = Response::new(body);
    *response.status_mut() = StatusCode::OK;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/connect+proto"),
    );
    response
}

fn tool_call_frame(message_id: &str, call: PendingToolCall) -> GetChatMessageResponse {
    let arguments_json = if call.arguments_json.trim().is_empty() {
        "{}".to_owned()
    } else {
        call.arguments_json
    };
    GetChatMessageResponse {
        message_id: message_id.to_owned(),
        delta_tool_calls: vec![ChatToolCall {
            id: call.call_id,
            name: call.name,
            arguments_json,
            ..Default::default()
        }],
        ..Default::default()
    }
}

fn to_proto_usage(
    usage: Usage,
    message_id: &str,
    model_uid: &str,
    provider_refusal: bool,
) -> ModelUsageStats {
    let input_tokens = usage
        .input_tokens
        .or(usage.context_input_tokens)
        .unwrap_or_default();
    ModelUsageStats {
        input_tokens,
        output_tokens: usage.output_tokens.unwrap_or_default(),
        cache_write_tokens: usage.cache_write_tokens.unwrap_or_default(),
        cache_read_tokens: usage.cache_read_tokens.unwrap_or_default(),
        message_id: message_id.to_owned(),
        model_uid: model_uid.to_owned(),
        provider_refusal,
        ..Default::default()
    }
}

fn map_connect_code(error: &Error) -> ConnectCode {
    match error {
        Error::Protocol(_) | Error::Config(_) => ConnectCode::InvalidArgument,
        Error::Provider(_) | Error::Http(_) | Error::Io(_) => ConnectCode::Unavailable,
        _ => ConnectCode::Internal,
    }
}
