//! Integration tests for Cursor 3.33.34 ("Grok Build") core backend features.
#[path = "support/fake_protocol.rs"]
mod fake_protocol;
#[path = "support/fixtures.rs"]
mod fixtures;

use std::sync::Arc;

use cursor_server::{
    cursor::{
        prompting::{PromptAssets, PromptCompiler},
        protocol::{connect, proto::agent::v1 as pb},
        TransportCommand, TransportHandle, TransportRegistry,
    },
    model::{ModelConfigInput, ModelType, Usage, OPENAI_CHAT_ENDPOINT},
    protocol::{FinishReason, ModelEvent},
};
use prost::Message;

fn load_compiler() -> PromptCompiler {
    let assets = PromptAssets::load(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("prompt/cursor")
            .as_path(),
    )
    .unwrap();
    PromptCompiler::new(assets)
}

async fn collect_updates(
    handle: &TransportHandle,
    request: pb::AgentClientMessage,
) -> (
    Vec<pb::InteractionUpdate>,
    Vec<pb::InteractionQuery>,
    Vec<pb::ExecServerMessage>,
    Option<pb::ConversationStateStructure>,
) {
    let mut output = handle.subscribe();
    handle
        .command(TransportCommand::Append {
            seqno: 0,
            message: Box::new(request),
        })
        .await
        .unwrap();

    let mut updates = Vec::new();
    let mut queries = Vec::new();
    let mut execs = Vec::new();
    let mut last_checkpoint = None;
    let mut kv_seqno = 1_i64;

    loop {
        let Some(frame) = output.recv().await else {
            break;
        };
        let frames = connect::decode_frames(&frame).unwrap();
        let mut saw_end = false;
        for (flags, payload) in frames {
            if flags == connect::END_STREAM_FLAG {
                saw_end = true;
                continue;
            }
            let msg = pb::AgentServerMessage::decode(payload).unwrap();
            match msg.message {
                Some(pb::agent_server_message::Message::KvServerMessage(kv)) => {
                    let reply = match kv.message {
                        Some(pb::kv_server_message::Message::SetBlobArgs(_)) => {
                            pb::kv_client_message::Message::SetBlobResult(pb::SetBlobResult {
                                error: None,
                            })
                        }
                        Some(pb::kv_server_message::Message::GetBlobArgs(_)) => {
                            pb::kv_client_message::Message::GetBlobResult(pb::GetBlobResult {
                                blob_data: None,
                                ..Default::default()
                            })
                        }
                        None => continue,
                    };
                    handle
                        .command(TransportCommand::Append {
                            seqno: kv_seqno,
                            message: Box::new(pb::AgentClientMessage {
                                message: Some(pb::agent_client_message::Message::KvClientMessage(
                                    pb::KvClientMessage {
                                        id: kv.id,
                                        message: Some(reply),
                                    },
                                )),
                            }),
                        })
                        .await
                        .unwrap();
                    kv_seqno += 1;
                }
                Some(pb::agent_server_message::Message::InteractionUpdate(update)) => {
                    let is_turn_ended = matches!(
                        update.message,
                        Some(pb::interaction_update::Message::TurnEnded(_))
                    );
                    updates.push(update);
                    if is_turn_ended {
                        // Allow final checkpoint frame to arrive, then disconnect cleanly.
                        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                        while let Ok(Some(next_frame)) = tokio::time::timeout(
                            std::time::Duration::from_millis(20),
                            output.recv(),
                        )
                        .await
                        {
                            for (f, p) in connect::decode_frames(&next_frame).unwrap() {
                                if f == connect::END_STREAM_FLAG {
                                    break;
                                }
                                if let Ok(server_msg) = pb::AgentServerMessage::decode(p) {
                                    if let Some(
                                        pb::agent_server_message::Message::ConversationCheckpointUpdate(
                                            cp,
                                        ),
                                    ) = server_msg.message
                                    {
                                        last_checkpoint = Some(cp);
                                    }
                                }
                            }
                        }
                        let _ = handle.command(TransportCommand::Disconnect).await;
                        return (updates, queries, execs, last_checkpoint);
                    }
                }
                Some(pb::agent_server_message::Message::InteractionQuery(query)) => {
                    let query_id = query.id;
                    queries.push(query);
                    // Reject immediately so the run completes cleanly.
                    handle
                        .command(TransportCommand::Append {
                            seqno: kv_seqno,
                            message: Box::new(pb::AgentClientMessage {
                                message: Some(
                                    pb::agent_client_message::Message::InteractionResponse(
                                        pb::InteractionResponse {
                                            id: query_id,
                                            result: Some(
                                                pb::interaction_response::Result::WebSearchRequestResponse(
                                                    pb::WebSearchRequestResponse {
                                                        result: Some(
                                                            pb::web_search_request_response::Result::Rejected(
                                                                pb::web_search_request_response::Rejected {
                                                                    reason: "test rejected".into(),
                                                                },
                                                            ),
                                                        ),
                                                    },
                                                ),
                                            ),
                                        },
                                    ),
                                ),
                            }),
                        })
                        .await
                        .unwrap();
                    kv_seqno += 1;
                }
                Some(pb::agent_server_message::Message::ExecServerMessage(exec)) => {
                    execs.push(exec);
                }
                Some(pb::agent_server_message::Message::ConversationCheckpointUpdate(cp)) => {
                    last_checkpoint = Some(cp);
                }
                _ => {}
            }
        }
        if saw_end {
            break;
        }
    }
    (updates, queries, execs, last_checkpoint)
}

#[tokio::test]
async fn grok_build_routed_model_usage_started_at_and_system_prompt_spec_work_end_to_end() {
    let (_directory, store) = fixtures::temp_store().await;
    let created = store
        .create_model(&ModelConfigInput {
            sort_order: 0,
            display_name: "Grok Build Local".into(),
            group_name: None,
            model_type: ModelType::OpenAi,
            base_url: "https://example.invalid/v1".into(),
            use_full_url: false,
            api_key: "test-key".into(),
            tooltip_data: "Grok Build Local".into(),
            model_id: "grok-4".into(),
            reasoning_effort: None,
            openai_endpoint: OPENAI_CHAT_ENDPOINT.into(),
            openai_extra_params_enabled: false,
            openai_extra_params: serde_json::json!({}),
            custom_headers_enabled: false,
            custom_headers: serde_json::json!({}),
            anthropic_extra_params_enabled: false,
            anthropic_extra_params: serde_json::json!({}),
            context_window_tokens: Some(200_000),
            max_completion_tokens: None,
            anthropic_max_tokens: None,
            anthropic_thinking_effort: None,
            thinking_budget_tokens: None,
        })
        .await
        .unwrap();

    let protocol = fake_protocol::FakeProtocol::default();
    protocol.push(vec![
        ModelEvent::Start {
            model_call_id: "mc-1".into(),
        },
        ModelEvent::TextStart,
        ModelEvent::TextDelta("Hello Grok Build".into()),
        ModelEvent::TextEnd,
        ModelEvent::Usage(Usage {
            input_tokens: Some(120),
            output_tokens: Some(45),
            total_tokens: Some(255),
            cache_read_tokens: Some(80),
            cache_write_tokens: Some(10),
            reasoning_tokens: Some(15),
            context_input_tokens: Some(200),
        }),
        ModelEvent::Done(FinishReason::Stop),
    ]);

    let registry =
        TransportRegistry::new(store.clone(), Arc::new(protocol.clone()), load_compiler());
    let handle = registry.get_or_create("grok-e2e-1").await.unwrap();

    let request = pb::AgentClientMessage {
        message: Some(pb::agent_client_message::Message::RunRequest(
            pb::AgentRunRequest {
                conversation_id: Some("grok-conv-1".into()),
                requested_model: Some(pb::RequestedModel {
                    model_id: created.model_hash.clone(),
                    ..Default::default()
                }),
                client_supports_routed_model_update: Some(true),
                emit_model_call_usage: Some(true),
                system_prompt_spec: Some(pb::SystemPromptSpec {
                    spec: Some(pb::system_prompt_spec::Spec::Append(
                        "CUSTOM_GROK_APPEND_MARKER".into(),
                    )),
                }),
                action: Some(pb::ConversationAction {
                    action: Some(pb::conversation_action::Action::UserMessageAction(
                        pb::UserMessageAction {
                            user_message: Some(pb::UserMessage {
                                text: "hi".into(),
                                message_id: "msg-1".into(),
                                mode: pb::AgentMode::Agent as i32,
                                ..Default::default()
                            }),
                            request_context: Some(pb::RequestContext {
                                system_prompt_override: Some(pb::SystemPromptSpec {
                                    spec: Some(pb::system_prompt_spec::Spec::Append(
                                        "CONTEXT_OVERRIDE_MARKER".into(),
                                    )),
                                }),
                                ..Default::default()
                            }),
                            ..Default::default()
                        },
                    )),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )),
    };

    let (updates, _queries, _execs, checkpoint) = collect_updates(&handle, request).await;

    // 1. Both system_prompt_override and system_prompt_spec applied deterministically.
    let requests = protocol.requests();
    assert_eq!(requests.len(), 1);
    let instructions = &requests[0].prompt.instructions;
    let ctx_pos = instructions
        .find("CONTEXT_OVERRIDE_MARKER")
        .expect("RequestContext.system_prompt_override must be applied");
    let req_pos = instructions
        .find("CUSTOM_GROK_APPEND_MARKER")
        .expect("AgentRunRequest.system_prompt_spec must be applied");
    assert!(ctx_pos < req_pos);

    // 2. RoutedModelUpdate (#24) emitted with configured display name.
    assert!(
        updates.iter().any(|update| matches!(
            &update.message,
            Some(pb::interaction_update::Message::RoutedModel(routed))
                if routed.display_name == "Grok Build Local"
        )),
        "expected RoutedModelUpdate"
    );

    // 3. TextDelta carries message_started_at_ms (#25).
    assert!(
        updates.iter().any(|update| matches!(
            &update.message,
            Some(pb::interaction_update::Message::TextDelta(delta))
                if delta.text == "Hello Grok Build" && update.message_started_at_ms.is_some()
        )),
        "expected TextDelta with message_started_at_ms"
    );

    // 4. ModelCallCompletedUpdate (#31) emitted with usage telemetry.
    assert!(
        updates.iter().any(|update| matches!(
            &update.message,
            Some(pb::interaction_update::Message::ModelCallCompleted(done))
                if done.input_tokens == 120
                    && done.output_tokens == 45
                    && done.cache_read_tokens == 80
                    && done.cache_write_tokens == 10
                    && done.reasoning_tokens == Some(15)
        )),
        "expected ModelCallCompletedUpdate"
    );

    assert!(checkpoint.is_some());
}

#[tokio::test]
async fn grok_build_honors_next_interaction_query_id_end_to_end() {
    let (_directory, store) = fixtures::temp_store().await;
    let protocol = fake_protocol::FakeProtocol::default();
    protocol.push(vec![
        ModelEvent::Start {
            model_call_id: "mc-q-1".into(),
        },
        ModelEvent::ToolCallStart {
            index: 0,
            call_id: "ws-1".into(),
            name: "WebSearch".into(),
        },
        ModelEvent::ToolCallArgumentsDelta {
            index: 0,
            delta: r#"{"search_term":"rust"}"#.into(),
        },
        ModelEvent::ToolCallEnd { index: 0 },
        ModelEvent::Done(FinishReason::ToolUse),
    ]);
    protocol.push(vec![
        ModelEvent::Start {
            model_call_id: "mc-q-2".into(),
        },
        ModelEvent::TextStart,
        ModelEvent::TextDelta("Done".into()),
        ModelEvent::TextEnd,
        ModelEvent::Done(FinishReason::Stop),
    ]);

    let registry =
        TransportRegistry::new(store.clone(), Arc::new(protocol.clone()), load_compiler());
    let handle = registry.get_or_create("grok-qid-1").await.unwrap();

    let request = pb::AgentClientMessage {
        message: Some(pb::agent_client_message::Message::RunRequest(
            pb::AgentRunRequest {
                conversation_id: Some("grok-conv-qid".into()),
                requested_model: Some(pb::RequestedModel {
                    model_id: "test-model".into(),
                    ..Default::default()
                }),
                next_interaction_query_id: Some(77),
                action: Some(pb::ConversationAction {
                    action: Some(pb::conversation_action::Action::UserMessageAction(
                        pb::UserMessageAction {
                            user_message: Some(pb::UserMessage {
                                text: "search".into(),
                                message_id: "msg-qid-1".into(),
                                mode: pb::AgentMode::Agent as i32,
                                ..Default::default()
                            }),
                            ..Default::default()
                        },
                    )),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )),
    };

    let (_updates, queries, _execs, _checkpoint) = collect_updates(&handle, request).await;
    assert_eq!(queries.len(), 1);
    assert_eq!(queries[0].id, 77);
}
