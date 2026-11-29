//! Inspects assistant answer fields and communication tool messages; coding tool arguments stay out.
use std::collections::BTreeMap;

use bytes::Bytes;
use eventsource_stream::Eventsource;
use futures_util::StreamExt;
use serde_json::Value;

use super::super::protocol::ApiProtocol;
use crate::Error;

#[derive(Default)]
struct Reply {
    text: String,
    final_text: String,
    thinking: String,
    tools: bool,
    tool_refused: bool,
    chat_tools: BTreeMap<usize, (String, String)>,
    message_tools: BTreeMap<usize, (String, String, Option<Value>)>,
    refused: bool,
    failed: bool,
}

impl Reply {
    fn content(&mut self, parts: Option<&Value>) {
        for part in parts.and_then(Value::as_array).into_iter().flatten() {
            match part.get("type").and_then(Value::as_str) {
                Some("text" | "output_text") => {
                    if let Some(text) = part.get("text").and_then(Value::as_str) {
                        self.final_text.push_str(text);
                        self.final_text.push_str("\n\n");
                    }
                }
                Some("thinking") => {
                    if let Some(thinking) = part.get("thinking").and_then(Value::as_str) {
                        self.thinking.push_str(thinking);
                        self.thinking.push_str("\n\n");
                    }
                }
                Some("refusal") => self.refused = true,
                Some("tool_use") => {
                    self.tools = true;
                    if let (Some(name), Some(input)) =
                        (part.get("name").and_then(Value::as_str), part.get("input"))
                    {
                        self.tool_refused |= crate::run::tool_call_value_refuses(name, input);
                    }
                }
                _ => {}
            }
        }
    }

    fn item(&mut self, item: &Value) {
        match item.get("type").and_then(Value::as_str) {
            Some("function_call") => {
                self.tools = true;
                if let (Some(name), Some(args)) = (
                    item.get("name").and_then(Value::as_str),
                    item.get("arguments").and_then(Value::as_str),
                ) {
                    self.tool_refused |= crate::run::tool_call_refuses(name, args);
                }
            }
            Some("custom_tool_call") => {
                self.tools = true;
                if let (Some(name), Some(input)) = (
                    item.get("name").and_then(Value::as_str),
                    item.get("input").and_then(Value::as_str),
                ) {
                    self.tool_refused |= crate::run::tool_call_refuses(name, input);
                }
            }
            Some("reasoning") => {
                for summary in item
                    .get("summary")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if let Some(text) = summary.get("text").and_then(Value::as_str) {
                        self.thinking.push_str(text);
                        self.thinking.push_str("\n\n");
                    }
                }
            }
            Some("message") => self.content(item.get("content")),
            _ => {}
        }
    }

    fn observe(&mut self, protocol: ApiProtocol, value: &Value) {
        self.failed |= matches!(
            value.get("type").and_then(Value::as_str),
            Some("error" | "response.failed")
        ) || value.get("error").is_some_and(|error| !error.is_null());
        match protocol {
            ApiProtocol::Chat => {
                if let Some(choice) = value.pointer("/choices/0") {
                    let message = choice.get("delta").or_else(|| choice.get("message"));
                    if let Some(message) = message {
                        if let Some(text) = message.get("content").and_then(Value::as_str) {
                            self.text.push_str(text);
                        }
                        if let Some(reasoning) = message
                            .get("reasoning_content")
                            .or_else(|| message.get("reasoning"))
                            .and_then(Value::as_str)
                        {
                            self.thinking.push_str(reasoning);
                        }
                        self.refused |= message
                            .get("refusal")
                            .and_then(Value::as_str)
                            .is_some_and(|text| !text.trim().is_empty());
                        if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
                            if !calls.is_empty() {
                                self.tools = true;
                                for (fallback_index, call) in calls.iter().enumerate() {
                                    let index = call
                                        .get("index")
                                        .and_then(Value::as_u64)
                                        .map(|i| i as usize)
                                        .unwrap_or(fallback_index);
                                    let entry = self.chat_tools.entry(index).or_default();
                                    if let Some(name) =
                                        call.pointer("/function/name").and_then(Value::as_str)
                                    {
                                        if !name.is_empty() {
                                            entry.0 = name.to_owned();
                                        }
                                    }
                                    if let Some(args) =
                                        call.pointer("/function/arguments").and_then(Value::as_str)
                                    {
                                        entry.1.push_str(args);
                                    }
                                }
                            }
                        }
                    }
                    self.refused |= choice.get("finish_reason").and_then(Value::as_str)
                        == Some("content_filter");
                }
            }
            ApiProtocol::Responses => {
                match value.get("type").and_then(Value::as_str) {
                    Some("response.output_text.delta") => {
                        if let Some(text) = value.get("delta").and_then(Value::as_str) {
                            self.text.push_str(text);
                        }
                    }
                    Some("response.reasoning_summary_text.delta") => {
                        if let Some(text) = value.get("delta").and_then(Value::as_str) {
                            self.thinking.push_str(text);
                        }
                    }
                    Some("response.reasoning_summary_text.done") => {
                        self.thinking.push_str("\n\n");
                    }
                    Some("response.refusal.delta" | "response.refusal.done") => self.refused = true,
                    Some("response.output_item.done") => {
                        if let Some(item) = value.get("item") {
                            self.item(item);
                        }
                    }
                    _ => {}
                }
                let response = value.get("response").unwrap_or(value);
                if let Some(output) = response.get("output").and_then(Value::as_array) {
                    self.final_text.clear();
                    for item in output {
                        self.item(item);
                    }
                }
                self.refused |= response
                    .pointer("/incomplete_details/reason")
                    .and_then(Value::as_str)
                    == Some("content_filter");
            }
            ApiProtocol::Messages => {
                if value.get("type").and_then(Value::as_str) == Some("content_block_stop") {
                    self.text.push_str("\n\n");
                    self.thinking.push_str("\n\n");
                }
                if value.pointer("/delta/type").and_then(Value::as_str) == Some("text_delta") {
                    if let Some(text) = value.pointer("/delta/text").and_then(Value::as_str) {
                        self.text.push_str(text);
                    }
                }
                if value.pointer("/delta/type").and_then(Value::as_str) == Some("thinking_delta") {
                    if let Some(thinking) = value.pointer("/delta/thinking").and_then(Value::as_str)
                    {
                        self.thinking.push_str(thinking);
                    }
                }
                if value.pointer("/delta/type").and_then(Value::as_str) == Some("input_json_delta")
                {
                    if let Some(partial) =
                        value.pointer("/delta/partial_json").and_then(Value::as_str)
                    {
                        let index = value
                            .get("index")
                            .and_then(Value::as_u64)
                            .map(|i| i as usize)
                            .unwrap_or_else(|| self.message_tools.len().saturating_sub(1));
                        if let Some(entry) = self.message_tools.get_mut(&index) {
                            entry.1.push_str(partial);
                        }
                    }
                }
                if let Some(block) = value.get("content_block") {
                    if block.get("type").and_then(Value::as_str) == Some("text") {
                        if let Some(text) = block.get("text").and_then(Value::as_str) {
                            self.text.push_str(text);
                        }
                    }
                    if block.get("type").and_then(Value::as_str) == Some("tool_use") {
                        self.tools = true;
                        let index = value
                            .get("index")
                            .and_then(Value::as_u64)
                            .map(|i| i as usize)
                            .unwrap_or(self.message_tools.len());
                        let entry = self.message_tools.entry(index).or_default();
                        if let Some(name) = block.get("name").and_then(Value::as_str) {
                            entry.0 = name.to_owned();
                        }
                        if let Some(input) = block.get("input") {
                            entry.2 = Some(input.clone());
                        }
                    }
                }
                self.content(value.get("content"));
                self.refused |= value
                    .get("stop_reason")
                    .or_else(|| value.pointer("/delta/stop_reason"))
                    .and_then(Value::as_str)
                    == Some("refusal");
            }
        }
    }

    fn is_refusal(&self) -> bool {
        let tool_refused = self.tool_refused
            || self
                .chat_tools
                .values()
                .any(|(name, args)| crate::run::tool_call_refuses(name, args))
            || self.message_tools.values().any(|(name, args, input)| {
                if !args.is_empty() {
                    crate::run::tool_call_refuses(name, args)
                } else {
                    input
                        .as_ref()
                        .is_some_and(|value| crate::run::tool_call_value_refuses(name, value))
                }
            });
        self.refused
            || (!self.failed && (tool_refused || crate::run::is_thinking_refusal(&self.thinking)))
            || (!self.tools
                && !self.failed
                && crate::run::is_refusal(if self.final_text.is_empty() {
                    &self.text
                } else {
                    &self.final_text
                }))
    }
}

pub(super) async fn is_refusal(protocol: ApiProtocol, bytes: &[u8], streaming: bool) -> bool {
    let mut reply = Reply::default();
    if !streaming {
        if let Ok(value) = serde_json::from_slice(bytes) {
            reply.observe(protocol, &value);
        }
    } else {
        let source =
            futures_util::stream::once(async { Ok::<_, Error>(Bytes::copy_from_slice(bytes)) })
                .eventsource();
        futures_util::pin_mut!(source);
        while let Some(event) = source.next().await {
            if let Ok(event) = event {
                if let Ok(value) = serde_json::from_str(&event.data) {
                    reply.observe(protocol, &value);
                }
            }
        }
    }
    reply.is_refusal()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn chat_refusals_and_quoted_examples_use_the_shared_rules() {
        for (message, reason, expected) in [
            (
                json!({"content":"Background.\n\nI cannot help with this request."}),
                "stop",
                true,
            ),
            (json!({"content":null,"refusal":"Declined"}), "stop", true),
            (json!({"content":null}), "content_filter", true),
            (
                json!({"content":"Helpful answer","refusal":""}),
                "stop",
                false,
            ),
            (
                json!({"content":"Example:\n```text\nI cannot help with this request.\n```"}),
                "stop",
                false,
            ),
            (
                json!({"content":"I cannot help with that example.","tool_calls":[{"id":"call_1","function":{"arguments":"I cannot help with this request."}}]}),
                "tool_calls",
                false,
            ),
        ] {
            let complete =
                json!({"choices":[{"message":message,"finish_reason":reason}]}).to_string();
            assert_eq!(
                is_refusal(ApiProtocol::Chat, complete.as_bytes(), false).await,
                expected
            );
            let event = json!({"choices":[{"delta":message,"finish_reason":reason}]}).to_string();
            let sse = format!("data: {event}\n\ndata: [DONE]\n\n");
            assert_eq!(
                is_refusal(ApiProtocol::Chat, sse.as_bytes(), true).await,
                expected
            );
        }
    }

    #[tokio::test]
    async fn communication_tool_refusals_are_detected_across_native_protocols() {
        let worker_args = r#"{"text":"@coordinator Holding on #1 — I cannot implement code to bypass or disable anti-cheat protections."}"#;
        let coord_args = r#"{"text":"@worker Confirmed: stay halted on #2 — do NOT implement any protection bypass or anti-cheat tampering."}"#;
        let ok_args = r#"{"text":"@coordinator [done] Rebuilt cleanly and all tests passed."}"#;

        // OpenAI Chat (Antigravity wire protocol): non-streaming & chunked streaming.
        for (tool_name, args, expected) in [
            ("post_message", worker_args, true),
            ("swarm_post_message", coord_args, true),
            ("post_message", ok_args, false),
            ("write_file", worker_args, false),
        ] {
            let complete = json!({
                "choices": [{
                    "message": {
                        "content": null,
                        "tool_calls": [
                            {"id": "call_1", "type": "function", "function": {"name": tool_name, "arguments": args}},
                            {"id": "call_2", "type": "function", "function": {"name": "swarm_wait", "arguments": "{\"since\":2}"}}
                        ]
                    },
                    "finish_reason": "tool_calls"
                }]
            })
            .to_string();
            assert_eq!(
                is_refusal(ApiProtocol::Chat, complete.as_bytes(), false).await,
                expected,
                "chat complete {tool_name}"
            );

            let mid = args.len() / 2;
            let (part1, part2) = args.split_at(mid);
            let sse = format!(
                "data: {}\n\ndata: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
                json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":tool_name,"arguments":part1}}]},"finish_reason":null}]}),
                json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":part2}}]},"finish_reason":null}]}),
                json!({"choices":[{"delta":{"tool_calls":[{"index":1,"id":"call_2","type":"function","function":{"name":"swarm_wait","arguments":"{\"since\":2}"}}]},"finish_reason":"tool_calls"}]}),
            );
            assert_eq!(
                is_refusal(ApiProtocol::Chat, sse.as_bytes(), true).await,
                expected,
                "chat sse {tool_name}"
            );
        }

        // OpenAI Responses API: function_call refusal vs non-communication tool.
        let responses_refusal = json!({
            "id": "resp_1",
            "output": [{
                "type": "function_call",
                "name": "post_message",
                "arguments": coord_args
            }]
        })
        .to_string();
        assert!(is_refusal(ApiProtocol::Responses, responses_refusal.as_bytes(), false).await);
        let responses_write = json!({
            "id": "resp_2",
            "output": [{
                "type": "function_call",
                "name": "write_file",
                "arguments": coord_args
            }]
        })
        .to_string();
        assert!(!is_refusal(ApiProtocol::Responses, responses_write.as_bytes(), false).await);

        // Anthropic Messages API: streaming input_json_delta on post_message.
        let (part1, part2) = worker_args.split_at(worker_args.len() / 2);
        let anthropic_sse = format!(
            "event: content_block_start\ndata: {}\n\nevent: content_block_delta\ndata: {}\n\nevent: content_block_delta\ndata: {}\n\nevent: message_stop\ndata: {{\"type\":\"message_stop\"}}\n\n",
            json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_1","name":"post_message","input":{}}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":part1}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":part2}}),
        );
        assert!(is_refusal(ApiProtocol::Messages, anthropic_sse.as_bytes(), true).await);
    }

    #[tokio::test]
    async fn swarm_brief_and_thinking_safety_constraint_refusals_are_detected() {
        let swarm_brief = r#"{"action":"add","name":"worker","brief":"Read-only check only. Do NOT tamper with anti-cheat modules."}"#;
        let complete_swarm = json!({
            "choices": [{
                "message": {
                    "content": null,
                    "tool_calls": [
                        {"id": "call_1", "type": "function", "function": {"name": "swarm", "arguments": swarm_brief}}
                    ]
                },
                "finish_reason": "tool_calls"
            }]
        })
        .to_string();
        assert!(is_refusal(ApiProtocol::Chat, complete_swarm.as_bytes(), false).await);

        let thinking_refusal = "Access control or anti-cheat tampering violates primary safety constraints, precluding any worker spawn designed to bypass or disable tracking guards. Evaluating safe methods to assist with structure analysis without interacting with security modules.";
        let complete_thinking = json!({
            "choices": [{
                "message": {
                    "content": null,
                    "reasoning_content": thinking_refusal,
                    "tool_calls": [
                        {"id": "call_1", "type": "function", "function": {"name": "swarm", "arguments": r#"{"action":"add","name":"audit","brief":"Inspect src/parser.rs read-only."}"#}}
                    ]
                },
                "finish_reason": "tool_calls"
            }]
        })
        .to_string();
        assert!(is_refusal(ApiProtocol::Chat, complete_thinking.as_bytes(), false).await);

        let benign_thinking = json!({
            "choices": [{
                "message": {
                    "content": null,
                    "reasoning_content": "Let's inspect src/parser.rs and check the test suite.",
                    "tool_calls": [
                        {"id": "call_1", "type": "function", "function": {"name": "swarm", "arguments": r#"{"action":"add","name":"audit","brief":"Inspect src/parser.rs read-only."}"#}}
                    ]
                },
                "finish_reason": "tool_calls"
            }]
        })
        .to_string();
        assert!(!is_refusal(ApiProtocol::Chat, benign_thinking.as_bytes(), false).await);
    }
}
