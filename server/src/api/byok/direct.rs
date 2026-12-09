//! Forwards matching HTTP protocols without projecting protocol messages.
use std::time::Duration;

use async_stream::try_stream;
use axum::{
    body::Body,
    http::{header, HeaderMap, StatusCode},
    response::Response,
};
use bytes::Bytes;
use eventsource_stream::Eventsource;
use futures_util::StreamExt;
use serde_json::Value;
use tokio_stream::wrappers::ReceiverStream;

use crate::{
    model::{ModelConfig, NewLlmCall, Usage},
    network::NetworkClients,
    protocol::{custom_headers, CallRecorder, FinishReason, ModelEvent, Refusal},
    store::Store,
    Error, Result,
};

use super::protocol::ApiProtocol;

#[derive(Clone)]
pub struct NativeForwarder {
    store: Store,
    clients: NetworkClients,
    headroom: crate::headroom::HeadroomRuntime,
    request_timeout: Duration,
    stream_idle_timeout: Duration,
}

impl NativeForwarder {
    pub fn new(
        store: Store,
        clients: NetworkClients,
        headroom: crate::headroom::HeadroomRuntime,
        request_timeout: Duration,
        stream_idle_timeout: Duration,
    ) -> Self {
        Self {
            store,
            clients,
            headroom,
            request_timeout,
            stream_idle_timeout,
        }
    }

    pub(super) async fn forward(
        &self,
        protocol: ApiProtocol,
        incoming_headers: &HeaderMap,
        mut body: Value,
        model: &ModelConfig,
    ) -> Result<Response> {
        let call_id = format!("external-api:{}", uuid::Uuid::new_v4());
        let request_url = model.request_url()?;
        let new_call = NewLlmCall {
            call_id: call_id.clone(),
            run_id: call_id.clone(),
            conversation_id: call_id.clone(),
            provider_call_index: 0,
            model_hash: model.model_hash.clone(),
            protocol_type: model.protocol_type(),
            endpoint_url: request_url.clone(),
            model_id: model.model_id.clone(),
            display_name: model.display_name.clone(),
            reasoning_effort: model.reasoning_effort.clone(),
            fast: false,
            message_count: body
                .get("messages")
                .or_else(|| body.get("input"))
                .and_then(Value::as_array)
                .map_or(1, Vec::len),
            tool_count: body
                .get("tools")
                .and_then(Value::as_array)
                .map_or(0, Vec::len),
            detailed: false,
        };
        body["model"] = Value::String(model.model_id.clone());
        let mut upstream_headers = HeaderMap::new();
        for (name, value) in incoming_headers {
            if !matches!(
                name.as_str(),
                "authorization"
                    | "x-api-key"
                    | "host"
                    | "content-length"
                    | "content-type"
                    | "connection"
                    | "transfer-encoding"
                    | "accept-encoding"
                    | "cookie"
                    | "proxy-authorization"
                    | "proxy-authenticate"
                    | "te"
                    | "trailer"
                    | "upgrade"
            ) {
                upstream_headers.append(name, value.clone());
            }
        }
        if model.custom_headers_enabled {
            upstream_headers.extend(custom_headers(&model.custom_headers, &call_id)?);
        }
        match protocol {
            ApiProtocol::Messages => {
                upstream_headers.insert(
                    "x-api-key",
                    model.api_key.parse().map_err(|error| {
                        Error::Config(format!("invalid API key header: {error}"))
                    })?,
                );
                if !upstream_headers.contains_key("anthropic-version") {
                    upstream_headers.insert("anthropic-version", "2023-06-01".parse().unwrap());
                }
            }
            ApiProtocol::Chat | ApiProtocol::Responses => {
                upstream_headers.insert(
                    header::AUTHORIZATION,
                    format!("Bearer {}", model.api_key)
                        .parse()
                        .map_err(|error| {
                            Error::Config(format!("invalid API key header: {error}"))
                        })?,
                );
            }
        }
        let client = self.clients.protocol_client(self.request_timeout).await?;
        if let Some(route) = self.headroom.route(&call_id).await {
            crate::headroom::compress_body(&client, &route, &mut body, &mut upstream_headers).await;
        }
        let logged_headers = upstream_headers
            .iter()
            .filter(|(name, _)| !crate::model::is_sensitive_header(name.as_str()))
            .filter_map(|(name, value)| {
                value
                    .to_str()
                    .ok()
                    .map(|value| (name.as_str().to_owned(), Value::String(value.to_owned())))
            })
            .collect::<serde_json::Map<_, _>>();
        let recorder = CallRecorder::start(self.store.clone(), new_call).await?;
        recorder
            .request(Value::Object(logged_headers), &body)
            .await?;
        let response = match client
            .post(&request_url)
            .headers(upstream_headers)
            .json(&body)
            .send()
            .await
        {
            Ok(response) => response,
            Err(error) => {
                let error = Error::Http(error);
                recorder.failed(&error).await?;
                return Err(error);
            }
        };
        let status = response.status();
        recorder.response_headers(status.as_u16()).await?;
        let headers = response.headers().clone();
        let stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
        if stream && status.is_success() {
            Ok(self.stream_response(protocol, response, recorder, status, &headers))
        } else {
            let bytes = match response.bytes().await {
                Ok(bytes) => bytes,
                Err(error) => {
                    let error = Error::Http(error);
                    recorder.failed(&error).await?;
                    return Err(error);
                }
            };
            recorder.response_chunk(&bytes).await?;
            if status.is_success() {
                if let Ok(value) = serde_json::from_slice::<Value>(&bytes) {
                    let summary = NativeSummary::from_value(protocol, &value);
                    if let Some(usage) = summary.usage {
                        recorder.usage(usage).await?;
                    }
                    if let Some(message) = summary.failure {
                        recorder.failed(&Error::Provider(message)).await?;
                    } else {
                        recorder
                            .completed(&summary.finish.unwrap_or(FinishReason::Stop))
                            .await?;
                    }
                } else {
                    recorder.completed(&FinishReason::Stop).await?;
                }
            } else {
                recorder
                    .failed(&Error::Provider(format!("upstream returned {status}")))
                    .await?;
            }
            Ok(build_response(status, &headers, Body::from(bytes)))
        }
    }

    fn stream_response(
        &self,
        protocol: ApiProtocol,
        response: reqwest::Response,
        recorder: CallRecorder,
        status: StatusCode,
        headers: &HeaderMap,
    ) -> Response {
        let idle_timeout = self.stream_idle_timeout;
        let output = try_stream! {
            let _cancel = recorder.cancel_on_drop();
            let (sender, receiver) = tokio::sync::mpsc::channel::<Bytes>(8);
            let observer = tokio::spawn(observe_events(protocol, receiver, recorder.clone()));
            let mut upstream = response.bytes_stream();
            loop {
                let next = tokio::time::timeout(idle_timeout, upstream.next()).await;
                let chunk = match next {
                    Ok(Some(Ok(chunk))) => chunk,
                    Ok(None) => break,
                    Ok(Some(Err(error))) => {
                        let error = Error::Http(error);
                        recorder.failed(&error).await?;
                        Err::<Bytes, Error>(error)?
                    }
                    Err(_) => {
                        let error = Error::Provider("native upstream stream idle timeout".into());
                        recorder.failed(&error).await?;
                        Err::<Bytes, Error>(error)?
                    }
                };
                recorder.response_chunk(&chunk).await?;
                let _ = sender.send(chunk.clone()).await;
                yield chunk;
            }
            drop(sender);
            if let Ok(summary) = observer.await {
                if let Some(usage) = summary.usage { recorder.usage(usage).await?; }
                if let Some(message) = summary.failure {
                    recorder.failed(&Error::Provider(message)).await?;
                } else {
                    recorder.completed(&summary.finish.unwrap_or(FinishReason::Stop)).await?;
                }
            } else {
                recorder.completed(&FinishReason::Stop).await?;
            }
        };
        let output = output.map(|result: Result<Bytes>| result);
        build_response(status, headers, Body::from_stream(output))
    }
}

fn build_response(status: StatusCode, headers: &HeaderMap, body: Body) -> Response {
    let mut response = Response::new(body);
    *response.status_mut() = status;
    for (name, value) in headers {
        if !matches!(
            name.as_str(),
            "content-length" | "content-encoding" | "transfer-encoding" | "connection"
        ) {
            response.headers_mut().append(name, value.clone());
        }
    }
    response
}

#[derive(Default)]
struct NativeSummary {
    usage: Option<Usage>,
    finish: Option<FinishReason>,
    failure: Option<String>,
}

impl NativeSummary {
    fn from_value(protocol: ApiProtocol, value: &Value) -> Self {
        let mut summary = Self::default();
        summary.observe(protocol, value);
        summary
    }

    fn observe(&mut self, protocol: ApiProtocol, value: &Value) {
        if matches!(
            value.get("type").and_then(Value::as_str),
            Some("error" | "response.failed")
        ) || value.get("error").is_some_and(|error| !error.is_null())
        {
            self.failure = Some(
                value
                    .pointer("/error/message")
                    .or_else(|| value.pointer("/response/error/message"))
                    .or_else(|| value.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("upstream error event")
                    .to_owned(),
            );
        }
        let usage = match protocol {
            ApiProtocol::Chat => value.get("usage"),
            ApiProtocol::Responses => value
                .pointer("/response/usage")
                .or_else(|| value.get("usage")),
            ApiProtocol::Messages => value
                .pointer("/message/usage")
                .or_else(|| value.get("usage")),
        }
        .filter(|usage| !usage.is_null())
        .map(|usage| crate::protocol::native_usage(protocol.protocol_type(), usage));
        if let Some(usage) = usage {
            let current = self.usage.get_or_insert_default();
            for (target, incoming) in [
                (&mut current.input_tokens, usage.input_tokens),
                (
                    &mut current.context_input_tokens,
                    usage.context_input_tokens,
                ),
                (&mut current.output_tokens, usage.output_tokens),
                (&mut current.total_tokens, usage.total_tokens),
                (&mut current.cache_read_tokens, usage.cache_read_tokens),
                (&mut current.cache_write_tokens, usage.cache_write_tokens),
                (&mut current.reasoning_tokens, usage.reasoning_tokens),
            ] {
                if incoming.is_some() {
                    *target = incoming;
                }
            }
        }
        let reason = match protocol {
            ApiProtocol::Chat => value
                .pointer("/choices/0/finish_reason")
                .and_then(Value::as_str),
            ApiProtocol::Responses => value
                .pointer("/response/incomplete_details/reason")
                .and_then(Value::as_str),
            ApiProtocol::Messages => value
                .pointer("/delta/stop_reason")
                .or_else(|| value.get("stop_reason"))
                .and_then(Value::as_str),
        };
        self.finish = match reason {
            Some("tool_calls" | "tool_use") => Some(FinishReason::ToolUse),
            Some("length" | "max_tokens" | "max_output_tokens") => Some(FinishReason::Length),
            Some("content_filter" | "refusal") => Some(FinishReason::Refusal(Refusal::default())),
            Some(_) => Some(FinishReason::Stop),
            None => self.finish.take(),
        };
        if matches!(protocol, ApiProtocol::Responses)
            && (value.pointer("/item/type").and_then(Value::as_str) == Some("function_call")
                || value
                    .pointer("/response/output")
                    .and_then(Value::as_array)
                    .is_some_and(|items| {
                        items.iter().any(|item| {
                            item.get("type").and_then(Value::as_str) == Some("function_call")
                        })
                    }))
        {
            self.finish = Some(FinishReason::ToolUse);
        }
    }
}

fn native_stream_events(protocol: ApiProtocol, value: &Value) -> Vec<ModelEvent> {
    let mut events = Vec::new();
    match protocol {
        ApiProtocol::Chat => {
            let Some(delta) = value.pointer("/choices/0/delta") else {
                return events;
            };
            if let Some(thinking) = delta
                .get("reasoning_content")
                .or_else(|| delta.get("reasoning"))
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
            {
                events.push(ModelEvent::ThinkingDelta(thinking.to_owned()));
            }
            if let Some(text) = delta
                .get("content")
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
            {
                events.push(ModelEvent::TextDelta(text.to_owned()));
            }
            if let Some(tools) = delta.get("tool_calls").and_then(Value::as_array) {
                for (position, tool) in tools.iter().enumerate() {
                    let index = tool
                        .get("index")
                        .and_then(Value::as_u64)
                        .map_or(position, |idx| idx as usize);
                    let call_id = tool
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let function = tool.get("function").unwrap_or(&Value::Null);
                    let name = function
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    if !call_id.is_empty() || !name.is_empty() {
                        events.push(ModelEvent::ToolCallStart {
                            index,
                            call_id,
                            name,
                        });
                    }
                    if let Some(arguments) = function
                        .get("arguments")
                        .and_then(Value::as_str)
                        .filter(|text| !text.is_empty())
                    {
                        events.push(ModelEvent::ToolCallArgumentsDelta {
                            index,
                            delta: arguments.to_owned(),
                        });
                    }
                }
            }
        }
        ApiProtocol::Responses => {
            let kind = value
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or_default();
            match kind {
                "response.output_text.delta" => {
                    if let Some(delta) = value
                        .get("delta")
                        .and_then(Value::as_str)
                        .filter(|text| !text.is_empty())
                    {
                        events.push(ModelEvent::TextDelta(delta.to_owned()));
                    }
                }
                "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                    if let Some(delta) = value
                        .get("delta")
                        .and_then(Value::as_str)
                        .filter(|text| !text.is_empty())
                    {
                        events.push(ModelEvent::ThinkingDelta(delta.to_owned()));
                    }
                }
                "response.output_item.added" => {
                    let item = value.get("item").unwrap_or(&Value::Null);
                    if matches!(
                        item.get("type").and_then(Value::as_str),
                        Some("function_call" | "custom_tool_call" | "tool_search_call")
                    ) {
                        let index = value
                            .get("output_index")
                            .and_then(Value::as_u64)
                            .unwrap_or_default() as usize;
                        let call_id = item
                            .get("call_id")
                            .or_else(|| item.get("id"))
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        let name = item
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("tool")
                            .to_owned();
                        events.push(ModelEvent::ToolCallStart {
                            index,
                            call_id,
                            name,
                        });
                    }
                }
                "response.function_call_arguments.delta"
                | "response.custom_tool_call_input.delta" => {
                    if let Some(delta) = value
                        .get("delta")
                        .and_then(Value::as_str)
                        .filter(|text| !text.is_empty())
                    {
                        let index = value
                            .get("output_index")
                            .and_then(Value::as_u64)
                            .unwrap_or_default() as usize;
                        events.push(ModelEvent::ToolCallArgumentsDelta {
                            index,
                            delta: delta.to_owned(),
                        });
                    }
                }
                _ => {}
            }
        }
        ApiProtocol::Messages => {
            let kind = value
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or_default();
            match kind {
                "content_block_start" => {
                    let block = value.get("content_block").unwrap_or(&Value::Null);
                    if block.get("type").and_then(Value::as_str) == Some("tool_use") {
                        let index = value
                            .get("index")
                            .and_then(Value::as_u64)
                            .unwrap_or_default() as usize;
                        let call_id = block
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        let name = block
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        events.push(ModelEvent::ToolCallStart {
                            index,
                            call_id,
                            name,
                        });
                    }
                }
                "content_block_delta" => {
                    let delta = value.get("delta").unwrap_or(&Value::Null);
                    let index = value
                        .get("index")
                        .and_then(Value::as_u64)
                        .unwrap_or_default() as usize;
                    match delta.get("type").and_then(Value::as_str) {
                        Some("text_delta") => {
                            if let Some(text) = delta
                                .get("text")
                                .and_then(Value::as_str)
                                .filter(|text| !text.is_empty())
                            {
                                events.push(ModelEvent::TextDelta(text.to_owned()));
                            }
                        }
                        Some("thinking_delta") => {
                            if let Some(thinking) = delta
                                .get("thinking")
                                .and_then(Value::as_str)
                                .filter(|text| !text.is_empty())
                            {
                                events.push(ModelEvent::ThinkingDelta(thinking.to_owned()));
                            }
                        }
                        Some("input_json_delta") => {
                            if let Some(partial) = delta
                                .get("partial_json")
                                .and_then(Value::as_str)
                                .filter(|text| !text.is_empty())
                            {
                                events.push(ModelEvent::ToolCallArgumentsDelta {
                                    index,
                                    delta: partial.to_owned(),
                                });
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }
    events
}

async fn observe_events(
    protocol: ApiProtocol,
    receiver: tokio::sync::mpsc::Receiver<Bytes>,
    recorder: CallRecorder,
) -> NativeSummary {
    let source = ReceiverStream::new(receiver)
        .map(Ok::<_, Error>)
        .eventsource();
    futures_util::pin_mut!(source);
    let mut summary = NativeSummary::default();
    while let Some(event) = source.next().await {
        let Ok(event) = event else {
            break;
        };
        if let Ok(value) = serde_json::from_str::<Value>(&event.data) {
            summary.observe(protocol, &value);
            for model_event in native_stream_events(protocol, &value) {
                let _ = recorder.event(&model_event).await;
            }
        }
    }
    summary
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ProtocolType;
    use serde_json::json;

    #[test]
    fn native_stream_events_extracts_deltas_across_protocols() {
        assert_eq!(
            native_stream_events(
                ApiProtocol::Chat,
                &json!({"choices":[{"delta":{"reasoning_content":"think","content":"hello"}}]}),
            ),
            vec![
                ModelEvent::ThinkingDelta("think".into()),
                ModelEvent::TextDelta("hello".into()),
            ]
        );
        assert_eq!(
            native_stream_events(
                ApiProtocol::Responses,
                &json!({"type":"response.output_text.delta","delta":"world"}),
            ),
            vec![ModelEvent::TextDelta("world".into())]
        );
        assert_eq!(
            native_stream_events(
                ApiProtocol::Messages,
                &json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hi"}}),
            ),
            vec![ModelEvent::TextDelta("hi".into())]
        );
    }

    #[tokio::test]
    async fn observe_events_records_first_response_first_text_and_token_estimate() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::connect(&format!(
            "sqlite://{}",
            directory.path().join("test.db").display()
        ))
        .await
        .unwrap();
        let recorder = CallRecorder::start(
            store.clone(),
            NewLlmCall {
                call_id: "native-obs".into(),
                run_id: "native-obs".into(),
                conversation_id: "native-obs".into(),
                provider_call_index: 0,
                model_hash: "hash".into(),
                protocol_type: ProtocolType::OpenAiChat,
                endpoint_url: "https://example.test/v1/chat/completions".into(),
                model_id: "gpt-test".into(),
                display_name: "GPT Test".into(),
                reasoning_effort: None,
                fast: false,
                message_count: 1,
                tool_count: 0,
                detailed: false,
            },
        )
        .await
        .unwrap();
        let (sender, receiver) = tokio::sync::mpsc::channel(8);
        let observer = tokio::spawn(observe_events(
            ApiProtocol::Chat,
            receiver,
            recorder.clone(),
        ));
        sender
            .send(Bytes::from_static(
                b"data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"plan\"}}]}\n\n",
            ))
            .await
            .unwrap();
        sender
            .send(Bytes::from_static(
                b"data: {\"choices\":[{\"delta\":{\"content\":\"hello world\"}}]}\n\n",
            ))
            .await
            .unwrap();
        sender
            .send(Bytes::from_static(
                b"data: {\"choices\":[{\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":3,\"total_tokens\":13}}\n\ndata: [DONE]\n\n",
            ))
            .await
            .unwrap();
        drop(sender);
        let summary = observer.await.unwrap();
        assert_eq!(summary.usage.unwrap().output_tokens, Some(3));
        recorder.completed(&FinishReason::Stop).await.unwrap();

        let call = store.llm_call("native-obs").await.unwrap().unwrap();
        assert!(call.ttfr_ms.is_some());
        assert!(call.ttft_ms.is_some());
        assert!(call.estimated_output_tokens.unwrap_or(0) > 0);
    }
}
