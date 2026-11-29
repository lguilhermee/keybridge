use std::{
    collections::{BTreeMap, HashMap, HashSet},
    convert::Infallible,
};

use axum::{
    http::StatusCode,
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    Json,
};
use futures_util::StreamExt;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::{
    model::Usage,
    protocol::{FinishReason, ModelEvent, ProtocolStream},
    Error, Result,
};

use super::protocol::{ApiProtocol, ResponsesToolMap};

#[derive(Clone, Copy, PartialEq, Eq)]
enum ResponsesToolKind {
    Function,
    ToolSearch,
    Custom,
}

#[derive(Default)]
struct ToolOutput {
    id: String,
    name: String,
    arguments: String,
}

#[derive(Default)]
struct Output {
    text: String,
    thinking: String,
    tools: BTreeMap<usize, ToolOutput>,
    usage: Option<Usage>,
    finish: Option<FinishReason>,
    responses_tools: ResponsesToolMap,
}

impl Output {
    fn new(responses_tools: ResponsesToolMap) -> Self {
        Self {
            responses_tools,
            ..Self::default()
        }
    }

    fn tool_kind(&self, index: usize) -> ResponsesToolKind {
        let name = self
            .tools
            .get(&index)
            .map(|tool| tool.name.as_str())
            .unwrap_or_default();
        if self.responses_tools.tool_search_enabled && name == "tool_search" {
            ResponsesToolKind::ToolSearch
        } else if self.responses_tools.custom_tools.contains(name) {
            ResponsesToolKind::Custom
        } else {
            ResponsesToolKind::Function
        }
    }

    /// The Responses output item for one tool call (`function_call`, `tool_search_call`,
    /// or `custom_tool_call`), restoring any declared namespace.
    fn tool_item(&self, index: usize, status: &str) -> Value {
        let tool = self.tools.get(&index);
        let call_id = tool.map(|tool| tool.id.as_str()).unwrap_or_default();
        let name = tool.map(|tool| tool.name.as_str()).unwrap_or("tool");
        let arguments = tool.map(|tool| tool.arguments.as_str()).unwrap_or_default();
        match self.tool_kind(index) {
            ResponsesToolKind::ToolSearch => {
                let args = serde_json::from_str::<Value>(arguments)
                    .ok()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));
                json!({
                    "type": "tool_search_call",
                    "id": format!("ts_{call_id}"),
                    "call_id": call_id,
                    "execution": "client",
                    "arguments": args,
                    "status": status,
                })
            }
            ResponsesToolKind::Custom => {
                let input = serde_json::from_str::<Value>(arguments)
                    .ok()
                    .and_then(|value| {
                        value
                            .get("input")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    })
                    .unwrap_or_else(|| arguments.to_owned());
                json!({
                    "type": "custom_tool_call",
                    "id": format!("ctc_{call_id}"),
                    "call_id": call_id,
                    "name": name,
                    "input": input,
                    "status": status,
                })
            }
            ResponsesToolKind::Function => {
                let mut item = json!({"type":"function_call","id":format!("fc_{call_id}"),
                    "call_id":call_id,"name":name,"arguments":arguments,"status":status});
                if let Some((namespace, name)) = self.responses_tools.namespaced.get(name) {
                    item["namespace"] = json!(namespace);
                    item["name"] = json!(name);
                }
                item
            }
        }
    }

    fn update(&mut self, event: &ModelEvent) {
        match event {
            ModelEvent::TextDelta(delta) => self.text.push_str(delta),
            ModelEvent::ThinkingDelta(delta) => self.thinking.push_str(delta),
            ModelEvent::ToolCallStart {
                index,
                call_id,
                name,
            } => {
                self.tools.insert(
                    *index,
                    ToolOutput {
                        id: call_id.clone(),
                        name: name.clone(),
                        arguments: String::new(),
                    },
                );
            }
            ModelEvent::ToolCallArgumentsDelta { index, delta } => {
                if let Some(tool) = self.tools.get_mut(index) {
                    tool.arguments.push_str(delta);
                }
            }
            ModelEvent::Usage(usage) => self.usage = Some(*usage),
            ModelEvent::Done(reason) => self.finish = Some(reason.clone()),
            _ => {}
        }
    }

    fn json(&self, protocol: ApiProtocol, id: &str, model: &str) -> Value {
        let usage = self.usage_json(protocol);
        let finish = match self.finish.as_ref().unwrap_or(&FinishReason::Stop) {
            FinishReason::Stop => "stop",
            FinishReason::Length => "length",
            FinishReason::ToolUse => "tool_calls",
            FinishReason::Refusal(_) => "content_filter",
        };
        match protocol {
            ApiProtocol::Chat => {
                let mut message = json!({
                    "role": "assistant",
                    "content": self.text,
                });
                if !self.tools.is_empty() {
                    message["tool_calls"] = Value::Array(
                        self.tools
                            .values()
                            .map(|tool| {
                                json!({
                                    "id": tool.id,
                                    "type": "function",
                                    "function": {"name": tool.name, "arguments": tool.arguments}
                                })
                            })
                            .collect(),
                    );
                }
                if !self.thinking.is_empty() {
                    message["reasoning_content"] = json!(self.thinking);
                }
                json!({"id":id,"object":"chat.completion","created":0,"model":model,
                "choices":[{"index":0,"message":message,"finish_reason":finish}],
                "usage":usage})
            }
            ApiProtocol::Responses => {
                let mut items = Vec::new();
                if !self.thinking.is_empty() {
                    items.push(json!({
                        "id": format!("rs_{id}"),
                        "type": "reasoning",
                        "status": "completed",
                        "summary": [{"type": "summary_text", "text": self.thinking}]
                    }));
                }
                if !self.text.is_empty() {
                    items.push(json!({"id":format!("msg_{id}"),"type":"message","status":"completed",
                    "role":"assistant","content":[{"type":"output_text","text":self.text,"annotations":[]}]}));
                }
                items.extend(
                    self.tools
                        .keys()
                        .map(|index| self.tool_item(*index, "completed")),
                );
                json!({"id":id,"object":"response","created_at":0,"status":"completed","model":model,
                    "output":items,"output_text":self.text,
                    "usage":usage})
            }
            ApiProtocol::Messages => {
                let mut content = Vec::new();
                if !self.thinking.is_empty() {
                    content.push(json!({"type":"thinking","thinking":self.thinking}));
                }
                if !self.text.is_empty() {
                    content.push(json!({"type":"text","text":self.text}));
                }
                content.extend(self.tools.values().map(|tool| {
                    json!({"type":"tool_use","id":tool.id,"name":tool.name,
                    "input":serde_json::from_str::<Value>(&tool.arguments).unwrap_or(json!({}))})
                }));
                json!({"id":id,"type":"message","role":"assistant","model":model,"content":content,
                    "stop_reason":if self.tools.is_empty() { match self.finish { Some(FinishReason::Length) => "max_tokens", Some(FinishReason::Refusal(_)) => "refusal", _ => "end_turn" } } else { "tool_use" },
                    "stop_sequence":null,"usage":usage})
            }
        }
    }

    fn usage_json(&self, protocol: ApiProtocol) -> Value {
        let usage = self.usage.unwrap_or_default();
        let input = usage
            .context_input_tokens
            .or(usage.input_tokens)
            .unwrap_or(0);
        let output = usage.output_tokens.unwrap_or(0);
        match protocol {
            ApiProtocol::Chat => {
                let mut value = json!({"prompt_tokens":input,"completion_tokens":output,
                    "total_tokens":usage.total_tokens.unwrap_or(input.saturating_add(output))});
                if let Some(cached) = usage.cache_read_tokens {
                    value["prompt_tokens_details"] = json!({"cached_tokens":cached});
                }
                if let Some(reasoning) = usage.reasoning_tokens {
                    value["completion_tokens_details"] = json!({"reasoning_tokens":reasoning});
                }
                value
            }
            ApiProtocol::Responses => {
                let mut value = json!({"input_tokens":input,"output_tokens":output,
                    "total_tokens":usage.total_tokens.unwrap_or(input.saturating_add(output))});
                if let Some(cached) = usage.cache_read_tokens {
                    value["input_tokens_details"] = json!({"cached_tokens":cached});
                }
                if let Some(reasoning) = usage.reasoning_tokens {
                    value["output_tokens_details"] = json!({"reasoning_tokens":reasoning});
                }
                value
            }
            ApiProtocol::Messages => {
                let uncached =
                    usage
                        .context_input_tokens
                        .map_or(usage.input_tokens.unwrap_or(0), |total| {
                            total
                                .saturating_sub(usage.cache_read_tokens.unwrap_or(0))
                                .saturating_sub(usage.cache_write_tokens.unwrap_or(0))
                        });
                let mut value = json!({"input_tokens":uncached,"output_tokens":output});
                if let Some(cached) = usage.cache_read_tokens {
                    value["cache_read_input_tokens"] = json!(cached);
                }
                if let Some(written) = usage.cache_write_tokens {
                    value["cache_creation_input_tokens"] = json!(written);
                }
                value
            }
        }
    }
}

pub(super) async fn complete(
    protocol: ApiProtocol,
    mut stream: ProtocolStream,
    id: &str,
    model: &str,
    responses_tools: ResponsesToolMap,
) -> Result<Json<Value>> {
    let mut output = Output::new(responses_tools);
    while let Some(event) = stream.next().await {
        output.update(&event?);
    }
    if output.finish.is_none() {
        return Err(Error::Provider(
            "model stream ended without completion".into(),
        ));
    }
    Ok(Json(output.json(protocol, id, model)))
}

pub(super) fn response_error_classification(
    error: &Error,
) -> (StatusCode, &'static str, &'static str) {
    match error {
        Error::Protocol(_) | Error::Refusal(_) => (
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "invalid_request",
        ),
        Error::Provider(message) => {
            let head = message
                .split_once(": ")
                .map_or(message.as_str(), |(h, _)| h);
            let lower = message.to_lowercase();
            if head
                .split_whitespace()
                .any(|t| matches!(t, "429" | "resource_exhausted"))
            {
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    "rate_limit_error",
                    "rate_limit_exceeded",
                )
            } else if head
                .split_whitespace()
                .any(|t| matches!(t, "401" | "unauthenticated"))
            {
                (
                    StatusCode::UNAUTHORIZED,
                    "authentication_error",
                    "unauthorized",
                )
            } else if lower.contains("exceeds the maximum number of tokens")
                || lower.contains("prompt is too long")
                || lower.contains("context_length_exceeded")
                || lower.contains("context window")
            {
                (
                    StatusCode::BAD_REQUEST,
                    "invalid_request_error",
                    "context_window_exceeded",
                )
            } else if crate::run::is_rejected_request(message) {
                (
                    StatusCode::BAD_REQUEST,
                    "invalid_request_error",
                    "invalid_request",
                )
            } else {
                (StatusCode::BAD_GATEWAY, "server_error", "server_error")
            }
        }
        _ => (StatusCode::BAD_GATEWAY, "server_error", "server_error"),
    }
}

struct CancelOnDrop(CancellationToken);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

#[derive(Default)]
struct StreamState {
    next_index: usize,
    thinking_index: Option<usize>,
    thinking_blocks_opened: usize,
    thinking_block_text: String,
    text_index: Option<usize>,
    text_closed: bool,
    tool_indices: HashMap<usize, usize>,
    closed_tools: HashSet<usize>,
}

impl StreamState {
    fn open_thinking(&mut self) -> Option<usize> {
        if self.thinking_index.is_some() {
            return None;
        }
        let idx = self.next_index;
        self.next_index += 1;
        self.thinking_blocks_opened += 1;
        self.thinking_block_text.clear();
        self.thinking_index = Some(idx);
        Some(idx)
    }

    fn thinking_item_id(&self, id: &str) -> String {
        if self.thinking_blocks_opened <= 1 {
            format!("rs_{id}")
        } else {
            format!("rs_{id}_{}", self.thinking_blocks_opened)
        }
    }

    fn close_thinking(&mut self) -> Option<(usize, String)> {
        let idx = self.thinking_index.take()?;
        Some((idx, std::mem::take(&mut self.thinking_block_text)))
    }

    fn open_text(&mut self) -> Option<usize> {
        if self.text_index.is_some() {
            return None;
        }
        let idx = self.next_index;
        self.next_index += 1;
        self.text_index = Some(idx);
        Some(idx)
    }

    fn tool_index(&mut self, upstream_index: usize) -> usize {
        *self.tool_indices.entry(upstream_index).or_insert_with(|| {
            let idx = self.next_index;
            self.next_index += 1;
            idx
        })
    }
}

pub(super) fn streamed(
    protocol: ApiProtocol,
    initial_items: Vec<Result<ModelEvent>>,
    stream: ProtocolStream,
    cancellation: CancellationToken,
    id: String,
    model: String,
    responses_tools: ResponsesToolMap,
) -> Response {
    let events = async_stream::stream! {
        let _cancel = CancelOnDrop(cancellation);
        let mut output = Output::new(responses_tools);
        if matches!(protocol, ApiProtocol::Chat) {
            yield Ok::<Event, Infallible>(Event::default().data(chat_chunk(&id, &model, json!({"role":"assistant"}), Value::Null).to_string()));
        } else if matches!(protocol, ApiProtocol::Responses) {
            yield Ok(Event::default().event("response.created").data(json!({"type":"response.created","response":{"id":id,"status":"in_progress","model":model}}).to_string()));
            yield Ok(Event::default().event("response.in_progress").data(json!({"type":"response.in_progress","response":{"id":id,"status":"in_progress","model":model}}).to_string()));
        } else {
            yield Ok(Event::default().event("message_start").data(json!({"type":"message_start","message":{"id":id,"type":"message","role":"assistant","model":model,"content":[],"usage":{"input_tokens":0,"output_tokens":0}}}).to_string()));
        }
        let mut state = StreamState::default();
        let mut combined = futures_util::stream::iter(initial_items).chain(stream);
        while let Some(result) = combined.next().await {
            match result {
                Ok(event) => {
                    if matches!(event, ModelEvent::ThinkingDelta(_)) && state.thinking_index.is_none() && !matches!(protocol, ApiProtocol::Chat) {
                        for (name, value) in stream_events(protocol, &ModelEvent::ThinkingStart, &id, &model, &output, &mut state) {
                            yield Ok(Event::default().event(name).data(value.to_string()));
                        }
                    }
                    if matches!(event, ModelEvent::TextStart | ModelEvent::TextDelta(_) | ModelEvent::ToolCallStart { .. } | ModelEvent::Done(_))
                        && state.thinking_index.is_some()
                    {
                        for (name, value) in stream_events(protocol, &ModelEvent::ThinkingEnd, &id, &model, &output, &mut state) {
                            yield Ok(Event::default().event(name).data(value.to_string()));
                        }
                    }
                    if matches!(event, ModelEvent::TextDelta(_)) && state.text_index.is_none() && !matches!(protocol, ApiProtocol::Chat) {
                        for (name, value) in stream_events(protocol, &ModelEvent::TextStart, &id, &model, &output, &mut state) {
                            yield Ok(Event::default().event(name).data(value.to_string()));
                        }
                    }
                    if matches!(event, ModelEvent::Done(_)) {
                        if state.text_index.is_some() && !state.text_closed {
                            for (name, value) in stream_events(protocol, &ModelEvent::TextEnd, &id, &model, &output, &mut state) {
                                yield Ok(Event::default().event(name).data(value.to_string()));
                            }
                            state.text_closed = true;
                        }
                        for index in output.tools.keys().filter(|index| !state.closed_tools.contains(*index)).copied().collect::<Vec<_>>() {
                            for (name, value) in stream_events(protocol, &ModelEvent::ToolCallEnd { index }, &id, &model, &output, &mut state) {
                                yield Ok(Event::default().event(name).data(value.to_string()));
                            }
                            state.closed_tools.insert(index);
                        }
                    }
                    output.update(&event);
                    for (name, value) in stream_events(protocol, &event, &id, &model, &output, &mut state) {
                        let sse_event = if matches!(protocol, ApiProtocol::Chat) {
                            Event::default().data(value.to_string())
                        } else {
                            Event::default().event(name).data(value.to_string())
                        };
                        yield Ok(sse_event);
                    }
                    if matches!(event, ModelEvent::TextEnd | ModelEvent::Done(_)) && state.text_index.is_some() {
                        state.text_closed = true;
                    }
                    if let ModelEvent::ToolCallEnd { index } = event {
                        state.closed_tools.insert(index);
                    }
                }
                Err(error) => {
                    if matches!(protocol, ApiProtocol::Responses) {
                        let (_, _, code) = response_error_classification(&error);
                        // The Responses stream reports a failed turn as a terminal `response.failed`.
                        yield Ok(Event::default().event("response.failed").data(json!({"type":"response.failed","response":{"id":id,"object":"response","status":"failed","model":model,"error":{"code":code,"message":error.to_string()}}}).to_string()));
                        return;
                    }
                    yield Ok(Event::default().event("error").data(json!({"error":{"message":error.to_string(),"type":"upstream_error"}}).to_string()));
                    return;
                }
            }
        }
        if output.finish.is_some() && matches!(protocol, ApiProtocol::Chat) {
            yield Ok(Event::default().data("[DONE]"));
        }
    };
    Sse::new(events)
        .keep_alive(KeepAlive::default())
        .into_response()
}

fn chat_chunk(id: &str, model: &str, delta: Value, finish: Value) -> Value {
    json!({"id":id,"object":"chat.completion.chunk","created":0,"model":model,
        "choices":[{"index":0,"delta":delta,"finish_reason":finish}]})
}

fn stream_events(
    protocol: ApiProtocol,
    event: &ModelEvent,
    id: &str,
    model: &str,
    output: &Output,
    state: &mut StreamState,
) -> Vec<(&'static str, Value)> {
    match protocol {
        ApiProtocol::Chat => match event {
            ModelEvent::ThinkingDelta(delta) => vec![(
                "message",
                chat_chunk(id, model, json!({"reasoning_content":delta}), Value::Null),
            )],
            ModelEvent::TextDelta(delta) => vec![(
                "message",
                chat_chunk(id, model, json!({"content":delta}), Value::Null),
            )],
            ModelEvent::ToolCallStart {
                index,
                call_id,
                name,
            } => vec![(
                "message",
                chat_chunk(
                    id,
                    model,
                    json!({"tool_calls":[{"index":index,"id":call_id,"type":"function","function":{"name":name,"arguments":""}}]}),
                    Value::Null,
                ),
            )],
            ModelEvent::ToolCallArgumentsDelta { index, delta } => vec![(
                "message",
                chat_chunk(
                    id,
                    model,
                    json!({"tool_calls":[{"index":index,"function":{"arguments":delta}}]}),
                    Value::Null,
                ),
            )],
            ModelEvent::Done(reason) => {
                let finish = match reason {
                    FinishReason::Stop => "stop",
                    FinishReason::Length => "length",
                    FinishReason::ToolUse => "tool_calls",
                    FinishReason::Refusal(_) => "content_filter",
                };
                let mut events = vec![("message", chat_chunk(id, model, json!({}), json!(finish)))];
                if output.usage.is_some() {
                    events.push((
                        "message",
                        json!({"id":id,"object":"chat.completion.chunk","created":0,"model":model,
                            "choices":[],"usage":output.usage_json(protocol)}),
                    ));
                }
                events
            }
            _ => Vec::new(),
        },
        ApiProtocol::Responses => match event {
            ModelEvent::ThinkingStart => {
                let Some(idx) = state.open_thinking() else {
                    return Vec::new();
                };
                let item_id = state.thinking_item_id(id);
                vec![
                    (
                        "response.output_item.added",
                        json!({"type":"response.output_item.added","output_index":idx,"item":{"id":item_id,"type":"reasoning","status":"in_progress","summary":[]}}),
                    ),
                    (
                        "response.reasoning_summary_part.added",
                        json!({"type":"response.reasoning_summary_part.added","item_id":item_id,"output_index":idx,"summary_index":0,"part":{"type":"summary_text","text":""}}),
                    ),
                ]
            }
            ModelEvent::ThinkingDelta(delta) => {
                let Some(idx) = state.thinking_index else {
                    return Vec::new();
                };
                state.thinking_block_text.push_str(delta);
                vec![(
                    "response.reasoning_summary_text.delta",
                    json!({"type":"response.reasoning_summary_text.delta","item_id":state.thinking_item_id(id),"output_index":idx,"summary_index":0,"delta":delta}),
                )]
            }
            ModelEvent::ThinkingEnd => {
                let item_id = state.thinking_item_id(id);
                let Some((idx, text)) = state.close_thinking() else {
                    return Vec::new();
                };
                vec![
                    (
                        "response.reasoning_summary_text.done",
                        json!({"type":"response.reasoning_summary_text.done","item_id":item_id,"output_index":idx,"summary_index":0,"text":text}),
                    ),
                    (
                        "response.reasoning_summary_part.done",
                        json!({"type":"response.reasoning_summary_part.done","item_id":item_id,"output_index":idx,"summary_index":0,"part":{"type":"summary_text","text":text}}),
                    ),
                    (
                        "response.output_item.done",
                        json!({"type":"response.output_item.done","output_index":idx,"item":{"id":item_id,"type":"reasoning","status":"completed","summary":[{"type":"summary_text","text":text}]}}),
                    ),
                ]
            }
            ModelEvent::TextStart => {
                let Some(idx) = state.open_text() else {
                    return Vec::new();
                };
                vec![
                    (
                        "response.output_item.added",
                        json!({"type":"response.output_item.added","output_index":idx,"item":{"type":"message","id":format!("msg_{id}"),"status":"in_progress","role":"assistant","content":[]}}),
                    ),
                    (
                        "response.content_part.added",
                        json!({"type":"response.content_part.added","output_index":idx,"content_index":0,"part":{"type":"output_text","text":"","annotations":[]}}),
                    ),
                ]
            }
            ModelEvent::TextDelta(delta) => {
                let Some(idx) = state.text_index else {
                    return Vec::new();
                };
                vec![(
                    "response.output_text.delta",
                    json!({"type":"response.output_text.delta","delta":delta,"output_index":idx,"content_index":0}),
                )]
            }
            ModelEvent::TextEnd => {
                let Some(idx) = state.text_index.filter(|_| !state.text_closed) else {
                    return Vec::new();
                };
                vec![
                    (
                        "response.output_text.done",
                        json!({"type":"response.output_text.done","text":output.text,"output_index":idx,"content_index":0}),
                    ),
                    (
                        "response.content_part.done",
                        json!({"type":"response.content_part.done","output_index":idx,"content_index":0,"part":{"type":"output_text","text":output.text,"annotations":[]}}),
                    ),
                    (
                        "response.output_item.done",
                        json!({"type":"response.output_item.done","output_index":idx,"item":{"type":"message","id":format!("msg_{id}"),"status":"completed","role":"assistant","content":[{"type":"output_text","text":output.text,"annotations":[]}]}}),
                    ),
                ]
            }
            ModelEvent::ToolCallStart { index, .. } => {
                let output_index = state.tool_index(*index);
                vec![(
                    "response.output_item.added",
                    json!({"type":"response.output_item.added","output_index":output_index,"item":output.tool_item(*index, "in_progress")}),
                )]
            }
            ModelEvent::ToolCallArgumentsDelta { index, delta } => {
                if output.tool_kind(*index) != ResponsesToolKind::Function {
                    return Vec::new();
                }
                let output_index = state.tool_index(*index);
                vec![(
                    "response.function_call_arguments.delta",
                    json!({"type":"response.function_call_arguments.delta","output_index":output_index,"delta":delta}),
                )]
            }
            ModelEvent::ToolCallEnd { index } => {
                let output_index = state.tool_index(*index);
                let item = output.tool_item(*index, "completed");
                if output.tool_kind(*index) == ResponsesToolKind::Function {
                    vec![
                        (
                            "response.function_call_arguments.done",
                            json!({"type":"response.function_call_arguments.done","output_index":output_index,"arguments":item["arguments"]}),
                        ),
                        (
                            "response.output_item.done",
                            json!({"type":"response.output_item.done","output_index":output_index,"item":item}),
                        ),
                    ]
                } else {
                    vec![(
                        "response.output_item.done",
                        json!({"type":"response.output_item.done","output_index":output_index,"item":item}),
                    )]
                }
            }
            ModelEvent::Done(_) => vec![(
                "response.completed",
                json!({"type":"response.completed","response":output.json(protocol,id,model)}),
            )],
            _ => Vec::new(),
        },
        ApiProtocol::Messages => match event {
            ModelEvent::ThinkingStart => {
                let Some(idx) = state.open_thinking() else {
                    return Vec::new();
                };
                vec![(
                    "content_block_start",
                    json!({"type":"content_block_start","index":idx,"content_block":{"type":"thinking","thinking":""}}),
                )]
            }
            ModelEvent::ThinkingDelta(delta) => {
                let Some(idx) = state.thinking_index else {
                    return Vec::new();
                };
                vec![(
                    "content_block_delta",
                    json!({"type":"content_block_delta","index":idx,"delta":{"type":"thinking_delta","thinking":delta}}),
                )]
            }
            ModelEvent::ThinkingEnd => {
                let Some((idx, _)) = state.close_thinking() else {
                    return Vec::new();
                };
                vec![(
                    "content_block_stop",
                    json!({"type":"content_block_stop","index":idx}),
                )]
            }
            ModelEvent::TextStart => {
                let Some(idx) = state.open_text() else {
                    return Vec::new();
                };
                vec![(
                    "content_block_start",
                    json!({"type":"content_block_start","index":idx,"content_block":{"type":"text","text":""}}),
                )]
            }
            ModelEvent::TextDelta(delta) => {
                let mut events = Vec::new();
                let idx = match state.text_index {
                    Some(idx) => idx,
                    None => {
                        let idx = state.open_text().expect("text index allocated");
                        events.push((
                            "content_block_start",
                            json!({"type":"content_block_start","index":idx,"content_block":{"type":"text","text":""}}),
                        ));
                        idx
                    }
                };
                events.push((
                    "content_block_delta",
                    json!({"type":"content_block_delta","index":idx,"delta":{"type":"text_delta","text":delta}}),
                ));
                events
            }
            ModelEvent::TextEnd => {
                let Some(idx) = state.text_index.filter(|_| !state.text_closed) else {
                    return Vec::new();
                };
                vec![(
                    "content_block_stop",
                    json!({"type":"content_block_stop","index":idx}),
                )]
            }
            ModelEvent::ToolCallStart {
                index,
                call_id,
                name,
            } => {
                let block_index = state.tool_index(*index);
                vec![(
                    "content_block_start",
                    json!({"type":"content_block_start","index":block_index,"content_block":{"type":"tool_use","id":call_id,"name":name,"input":{}}}),
                )]
            }
            ModelEvent::ToolCallArgumentsDelta { index, delta } => {
                let block_index = state.tool_index(*index);
                vec![(
                    "content_block_delta",
                    json!({"type":"content_block_delta","index":block_index,"delta":{"type":"input_json_delta","partial_json":delta}}),
                )]
            }
            ModelEvent::ToolCallEnd { index } => {
                let block_index = state.tool_index(*index);
                vec![(
                    "content_block_stop",
                    json!({"type":"content_block_stop","index":block_index}),
                )]
            }
            ModelEvent::Done(reason) => {
                let stop = match reason {
                    FinishReason::Stop => "end_turn",
                    FinishReason::Length => "max_tokens",
                    FinishReason::ToolUse => "tool_use",
                    FinishReason::Refusal(_) => "refusal",
                };
                vec![
                    (
                        "message_delta",
                        json!({"type":"message_delta","delta":{"stop_reason":stop,"stop_sequence":null},"usage":output.usage_json(protocol)}),
                    ),
                    ("message_stop", json!({"type":"message_stop"})),
                ]
            }
            _ => Vec::new(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiple_thinking_blocks_open_distinct_indices() {
        let output = Output::new(ResponsesToolMap::default());
        let mut messages_state = StreamState::default();
        let events = [
            ModelEvent::ThinkingStart,
            ModelEvent::ThinkingDelta("first".into()),
            ModelEvent::ThinkingEnd,
            ModelEvent::ThinkingStart,
            ModelEvent::ThinkingDelta("second".into()),
            ModelEvent::ThinkingEnd,
        ];
        let emitted: Vec<_> = events
            .iter()
            .flat_map(|event| {
                stream_events(
                    ApiProtocol::Messages,
                    event,
                    "msg_1",
                    "claude-opus-5-5",
                    &output,
                    &mut messages_state,
                )
            })
            .collect();
        let indices: Vec<_> = emitted
            .iter()
            .map(|(name, value)| (*name, value["index"].as_u64().unwrap()))
            .collect();
        assert_eq!(
            indices,
            vec![
                ("content_block_start", 0),
                ("content_block_delta", 0),
                ("content_block_stop", 0),
                ("content_block_start", 1),
                ("content_block_delta", 1),
                ("content_block_stop", 1),
            ]
        );
    }
}
