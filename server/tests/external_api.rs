#[path = "support/fake_protocol.rs"]
mod fake_protocol;
#[path = "support/fixtures.rs"]
mod fixtures;

use std::{collections::HashSet, sync::Arc, time::Duration};

use axum::{
    body::{to_bytes, Body},
    http::{header, HeaderMap, Request, StatusCode},
    response::IntoResponse,
    routing::post,
    Json, Router,
};
use cursor_server::{
    api::byok,
    control,
    model::{
        ModelConfigInput, ModelType, ProjectedContent, Usage, OPENAI_CHAT_ENDPOINT,
        OPENAI_RESPONSES_ENDPOINT,
    },
    network::NetworkClients,
    protocol::{FinishReason, ModelEvent, ProtocolRouter},
    provider::{ProviderRegistry, ProviderRuntime},
    store::{ExternalApiSettings, LlmCallFilter},
};
use serde_json::{json, Value};
use tower::ServiceExt;

fn model_input() -> ModelConfigInput {
    ModelConfigInput {
        sort_order: 0,
        display_name: "Example".into(),
        group_name: Some("work".into()),
        model_type: ModelType::OpenAi,
        base_url: "https://example.com/v1".into(),
        use_full_url: false,
        api_key: "upstream".into(),
        tooltip_data: "test".into(),
        model_id: "qwen/model".into(),
        reasoning_effort: None,
        openai_endpoint: OPENAI_CHAT_ENDPOINT.into(),
        openai_extra_params_enabled: false,
        openai_extra_params: json!({}),
        custom_headers_enabled: false,
        custom_headers: json!({}),
        anthropic_extra_params_enabled: false,
        anthropic_extra_params: json!({}),
        context_window_tokens: None,
        max_completion_tokens: None,
        anthropic_max_tokens: None,
        anthropic_thinking_effort: None,
        thinking_budget_tokens: None,
    }
}

fn headroom(store: &cursor_server::store::Store) -> cursor_server::headroom::HeadroomRuntime {
    cursor_server::headroom::HeadroomRuntime::new(store.clone(), NetworkClients::new(store.clone()))
}

async fn setup() -> (
    axum::Router,
    fake_protocol::FakeProtocol,
    cursor_server::store::Store,
    tempfile::TempDir,
) {
    let (directory, store) = fixtures::temp_store().await;
    store.create_model(&model_input()).await.unwrap();
    let runtime = ProviderRuntime::managed().unwrap();
    let providers = ProviderRegistry::managed(
        store.clone(),
        runtime.clone(),
        "0.1.0".into(),
        headroom(&store),
    )
    .unwrap();
    let protocol = fake_protocol::FakeProtocol::default();
    let shared_protocol = Arc::new(protocol.clone());
    let control = control::ControlService::new(
        store.clone(),
        shared_protocol.clone(),
        runtime,
        providers.clone(),
        NetworkClients::new(store.clone()),
        headroom(&store),
    )
    .unwrap();
    let router = byok::router(store.clone(), providers, shared_protocol, None)
        .merge(control::api_router(control));
    (router, protocol, store, directory)
}

#[tokio::test]
async fn long_context_requests_exceed_the_default_json_body_limit() {
    let (router, protocol, store, _directory) = setup().await;
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();
    let input = "context ".repeat(300_000);
    assert!(input.len() > 2 * 1024 * 1024);
    for (path, body) in [
        (
            "/byok/v1/responses",
            json!({"model":"work/qwen/model","input":input}),
        ),
        (
            "/byok/v1/chat/completions",
            json!({"model":"work/qwen/model","messages":[{"role":"user","content":input}]}),
        ),
        (
            "/byok/v1/messages",
            json!({"model":"work/qwen/model","max_tokens":16,"messages":[{"role":"user","content":input}]}),
        ),
    ] {
        protocol.push(vec![
            ModelEvent::TextDelta("ok".into()),
            ModelEvent::Done(FinishReason::Stop),
        ]);
        let (status, response) = send(router.clone(), "POST", path, Some("secret"), body).await;
        assert_eq!(status, StatusCode::OK, "{path}: {response}");
    }
    assert_eq!(protocol.requests().len(), 3);
    for request in protocol.requests() {
        let serialized = serde_json::to_string(&request).unwrap();
        assert!(serialized.contains(&input), "long input was truncated");
    }
}

#[tokio::test]
async fn management_settings_enable_the_external_route_without_restart() {
    let (router, _protocol, _store, _directory) = setup().await;
    let (status, body) = send(
        router.clone(),
        "GET",
        "/__byok-api__/api/settings/external-api",
        None,
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["enabled"],
        false
    );
    let (status, _) = send(
        router.clone(),
        "PUT",
        "/__byok-api__/api/settings/external-api",
        None,
        json!({"enabled":true,"api_key":"changed-key"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        send(
            router,
            "GET",
            "/byok/v1/models",
            Some("changed-key"),
            json!({})
        )
        .await
        .0,
        StatusCode::OK
    );
}

async fn send(
    router: axum::Router,
    method: &str,
    path: &str,
    key: Option<&str>,
    body: Value,
) -> (StatusCode, String) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(key) = key {
        request = request.header(header::AUTHORIZATION, format!("Bearer {key}"));
    }
    let response = router
        .oneshot(request.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

#[tokio::test]
async fn disabled_and_unauthorized_requests_cannot_list_models() {
    let (router, _protocol, store, _directory) = setup().await;
    assert_eq!(
        send(
            router.clone(),
            "GET",
            "/byok/v1/models",
            Some("secret"),
            json!({})
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();
    assert_eq!(
        send(router.clone(), "GET", "/byok/v1/models", None, json!({}))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(
            router.clone(),
            "GET",
            "/byok/v1/models",
            Some("wrong"),
            json!({})
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    let (status, body) = send(router, "GET", "/byok/v1/models", Some("secret"), json!({})).await;
    assert_eq!(status, StatusCode::OK);
    let listed = serde_json::from_str::<Value>(&body).unwrap();
    assert_eq!(listed["data"][0]["id"], "work/qwen/model");
    assert_eq!(listed["data"][0]["owned_by"], "work");
    assert_eq!(listed["data"][0]["name"], "[work] Example");
}

#[tokio::test]
async fn duplicate_public_model_ids_use_the_first_configured_model() {
    let (router, protocol, store, _directory) = setup().await;
    let first = store.models().await.unwrap().remove(0);
    let mut duplicate = model_input();
    duplicate.sort_order = 1;
    duplicate.display_name = "Backup".into();
    duplicate.base_url = "https://backup.example.com/v1".into();
    store.create_model(&duplicate).await.unwrap();
    let mut distinct = model_input();
    distinct.sort_order = 2;
    distinct.model_id = "qwen/other".into();
    store.create_model(&distinct).await.unwrap();
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();

    let (status, body) = send(
        router.clone(),
        "GET",
        "/byok/v1/models",
        Some("secret"),
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let models = serde_json::from_str::<Value>(&body).unwrap();
    let ids = models["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|model| model["id"].as_str().unwrap())
        // The managed registry also lists the machine's signed-in providers.
        .filter(|id| !id.starts_with("provider:"))
        .collect::<Vec<_>>();
    assert_eq!(ids, ["work/qwen/model", "work/qwen/other"]);

    protocol.push(vec![
        ModelEvent::TextDelta("ok".into()),
        ModelEvent::Done(FinishReason::Stop),
    ]);
    let (status, body) = send(
        router,
        "POST",
        "/byok/v1/chat/completions",
        Some("secret"),
        json!({"model":"work/qwen/model","messages":[{"role":"user","content":"hello"}]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(protocol.requests()[0].model.model_id, first.model_hash);
}

#[tokio::test]
async fn all_three_protocols_use_the_public_model_id() {
    let (router, protocol, store, _directory) = setup().await;
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();
    for (path, body) in [
        (
            "/byok/v1/chat/completions",
            json!({"model":"work/qwen/model","messages":[{"role":"user","content":"hello"}]}),
        ),
        (
            "/byok/v1/responses",
            json!({"model":"work/qwen/model","input":"hello"}),
        ),
        (
            "/byok/v1/messages",
            json!({"model":"work/qwen/model","max_tokens":100,"messages":[{"role":"user","content":"hello"}]}),
        ),
    ] {
        protocol.push(vec![
            ModelEvent::TextStart,
            ModelEvent::TextDelta("world".into()),
            ModelEvent::TextEnd,
            ModelEvent::Done(FinishReason::Stop),
        ]);
        let (status, response) = send(router.clone(), "POST", path, Some("secret"), body).await;
        assert_eq!(status, StatusCode::OK, "{path}: {response}");
        assert!(response.contains("world"), "{path}: {response}");
    }
    assert_eq!(protocol.requests().len(), 3);
    assert!(protocol
        .requests()
        .iter()
        .all(|request| request.model.model_id != "work/qwen/model"));
}

#[tokio::test]
async fn messages_accepts_system_entries_sent_by_claude_desktop() {
    let (router, protocol, store, _directory) = setup().await;
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();
    protocol.push(vec![
        ModelEvent::TextDelta("OK".into()),
        ModelEvent::Done(FinishReason::Stop),
    ]);
    let (status, response) = send(
        router,
        "POST",
        "/byok/v1/messages",
        Some("secret"),
        json!({
            "model":"work/qwen/model",
            "max_tokens":8,
            "output_config":{"effort":"medium"},
            "system":"Top-level instruction",
            "messages":[
                {"role":"system","content":[{"type":"text","text":"Desktop instruction"}]},
                {"role":"user","content":"Reply OK"}
            ]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(
        protocol.requests()[0].prompt.instructions,
        "Top-level instruction\n\nDesktop instruction"
    );
    assert_eq!(protocol.requests()[0].history.len(), 1);
    assert_eq!(
        protocol.requests()[0].model.reasoning.effort.as_deref(),
        Some("medium")
    );
}

#[tokio::test]
async fn streaming_chat_returns_incremental_sse_and_tool_calls() {
    let (router, protocol, store, _directory) = setup().await;
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();
    protocol.push(vec![
        ModelEvent::TextStart,
        ModelEvent::TextDelta("hello".into()),
        ModelEvent::TextEnd,
        ModelEvent::ToolCallStart {
            index: 0,
            call_id: "call_1".into(),
            name: "lookup".into(),
        },
        ModelEvent::ToolCallArgumentsDelta {
            index: 0,
            delta: "{\"q\":1}".into(),
        },
        ModelEvent::ToolCallEnd { index: 0 },
        ModelEvent::Done(FinishReason::ToolUse),
    ]);
    let (status, body) = send(router, "POST", "/byok/v1/chat/completions", Some("secret"),
        json!({"model":"work/qwen/model","stream":true,"messages":[{"role":"user","content":"hello"}]})).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("chat.completion.chunk"));
    assert!(body.contains("lookup"));
    assert!(body.contains("tool_calls"));
    assert!(body.contains("[DONE]"));
}

#[tokio::test]
async fn chat_tool_result_keeps_the_assistant_function_name() {
    let (router, protocol, store, _directory) = setup().await;
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();
    protocol.push(vec![
        ModelEvent::TextDelta("done".into()),
        ModelEvent::Done(FinishReason::Stop),
    ]);
    let body = json!({"model":"work/qwen/model","messages":[
        {"role":"user","content":"find it"},
        {"role":"assistant","tool_calls":[{"id":"call_1","type":"function","function":{"name":"lookup","arguments":"{\"q\":1}"}}]},
        {"role":"tool","tool_call_id":"call_1","content":"found"}
    ]});
    assert_eq!(
        send(
            router,
            "POST",
            "/byok/v1/chat/completions",
            Some("secret"),
            body
        )
        .await
        .0,
        StatusCode::OK
    );
    let requests = protocol.requests();
    let ProjectedContent::ToolResult(result) = &requests[0].history[2].content else {
        panic!("expected tool result");
    };
    assert_eq!(result.name, "lookup");
}

#[tokio::test]
async fn responses_and_messages_stream_with_protocol_end_events() {
    let (router, protocol, store, _directory) = setup().await;
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();
    for (path, request, terminal) in [
        (
            "/byok/v1/responses",
            json!({"model":"work/qwen/model","input":"hello","stream":true}),
            "response.completed",
        ),
        (
            "/byok/v1/messages",
            json!({"model":"work/qwen/model","max_tokens":100,"messages":[{"role":"user","content":"hello"}],"stream":true}),
            "message_stop",
        ),
    ] {
        protocol.push(vec![
            ModelEvent::TextDelta("world".into()),
            ModelEvent::Done(FinishReason::Stop),
        ]);
        let (status, body) = send(router.clone(), "POST", path, Some("secret"), request).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains(terminal), "{path}: {body}");
    }
}

#[tokio::test]
async fn responses_stream_emits_complete_text_and_tool_item_lifecycles() {
    let (router, protocol, store, _directory) = setup().await;
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();
    protocol.push(vec![
        ModelEvent::TextStart,
        ModelEvent::TextDelta("hello".into()),
        ModelEvent::TextEnd,
        ModelEvent::ToolCallStart {
            index: 0,
            call_id: "call_1".into(),
            name: "lookup".into(),
        },
        ModelEvent::ToolCallArgumentsDelta {
            index: 0,
            delta: "{\"q\":1}".into(),
        },
        ModelEvent::ToolCallEnd { index: 0 },
        ModelEvent::Done(FinishReason::ToolUse),
    ]);
    let (status, body) = send(
        router,
        "POST",
        "/byok/v1/responses",
        Some("secret"),
        json!({"model":"work/qwen/model","input":"hello","stream":true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let events = body
        .lines()
        .filter_map(|line| line.strip_prefix("event: "))
        .collect::<Vec<_>>();
    assert_eq!(
        events,
        [
            "response.created",
            "response.in_progress",
            "response.output_item.added",
            "response.content_part.added",
            "response.output_text.delta",
            "response.output_text.done",
            "response.content_part.done",
            "response.output_item.done",
            "response.output_item.added",
            "response.function_call_arguments.delta",
            "response.function_call_arguments.done",
            "response.output_item.done",
            "response.completed",
        ]
    );
    assert!(body.contains("\"output_index\":1"), "{body}");
}

#[tokio::test]
async fn messages_stream_closes_each_content_block_before_stopping() {
    let (router, protocol, store, _directory) = setup().await;
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();
    protocol.push(vec![
        ModelEvent::TextStart,
        ModelEvent::TextDelta("hello".into()),
        ModelEvent::TextEnd,
        ModelEvent::ToolCallStart {
            index: 0,
            call_id: "call_1".into(),
            name: "lookup".into(),
        },
        ModelEvent::ToolCallArgumentsDelta {
            index: 0,
            delta: "{\"q\":1}".into(),
        },
        ModelEvent::ToolCallEnd { index: 0 },
        ModelEvent::Done(FinishReason::ToolUse),
    ]);
    let (status, body) = send(router, "POST", "/byok/v1/messages", Some("secret"),
        json!({"model":"work/qwen/model","max_tokens":100,"messages":[{"role":"user","content":"hello"}],"stream":true})).await;
    assert_eq!(status, StatusCode::OK);
    let events = body
        .lines()
        .filter_map(|line| line.strip_prefix("event: "))
        .collect::<Vec<_>>();
    assert_eq!(
        events,
        [
            "message_start",
            "content_block_start",
            "content_block_delta",
            "content_block_stop",
            "content_block_start",
            "content_block_delta",
            "content_block_stop",
            "message_delta",
            "message_stop",
        ]
    );
    assert!(body.contains("\"index\":1"), "{body}");
}

#[tokio::test]
async fn all_protocols_preserve_cached_usage_in_streaming_and_complete_responses() {
    let (router, protocol, store, _directory) = setup().await;
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();
    let usage = Usage {
        input_tokens: Some(1_000),
        context_input_tokens: Some(1_000),
        output_tokens: Some(50),
        total_tokens: Some(1_050),
        cache_read_tokens: Some(800),
        cache_write_tokens: Some(20),
        reasoning_tokens: Some(10),
    };
    for (path, request, usage_pointer, cached_pointer, expected_input) in [
        (
            "/byok/v1/chat/completions",
            json!({"model":"work/qwen/model","messages":[{"role":"user","content":"hello"}]}),
            "/usage",
            "/prompt_tokens_details/cached_tokens",
            1_000,
        ),
        (
            "/byok/v1/responses",
            json!({"model":"work/qwen/model","input":"hello"}),
            "/response/usage",
            "/input_tokens_details/cached_tokens",
            1_000,
        ),
        (
            "/byok/v1/messages",
            json!({"model":"work/qwen/model","max_tokens":100,"messages":[{"role":"user","content":"hello"}]}),
            "/usage",
            "/cache_read_input_tokens",
            180,
        ),
    ] {
        for stream in [false, true] {
            protocol.push(vec![
                ModelEvent::TextDelta("world".into()),
                ModelEvent::Usage(usage),
                ModelEvent::Done(FinishReason::Stop),
            ]);
            let mut request = request.clone();
            request["stream"] = json!(stream);
            let (status, body) = send(router.clone(), "POST", path, Some("secret"), request).await;
            assert_eq!(status, StatusCode::OK, "{path}: {body}");
            let response = if stream {
                body.lines()
                    .filter_map(|line| line.strip_prefix("data: "))
                    .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                    .find(|event| match path {
                        "/byok/v1/chat/completions" => event.get("usage").is_some(),
                        "/byok/v1/responses" => event["type"] == "response.completed",
                        _ => event["type"] == "message_delta",
                    })
                    .unwrap_or_else(|| panic!("missing usage event in {path}: {body}"))
            } else {
                serde_json::from_str::<Value>(&body).unwrap()
            };
            let usage = response
                .pointer(if stream { usage_pointer } else { "/usage" })
                .unwrap();
            assert_eq!(
                usage.pointer(cached_pointer),
                Some(&json!(800)),
                "{path} stream={stream}: {body}"
            );
            let input_field = if path == "/byok/v1/chat/completions" {
                "prompt_tokens"
            } else {
                "input_tokens"
            };
            assert_eq!(
                usage[input_field], expected_input,
                "{path} stream={stream}: {body}"
            );
            if path == "/byok/v1/messages" {
                assert_eq!(usage["cache_creation_input_tokens"], 20, "{body}");
            }
            if stream && path == "/byok/v1/chat/completions" {
                let finished = body.find("\"finish_reason\":\"stop\"").unwrap();
                let usage_position = body.find("\"cached_tokens\":800").unwrap();
                let done = body.find("[DONE]").unwrap();
                assert!(finished < usage_position && usage_position < done, "{body}");
            }
        }
    }
}

#[tokio::test]
async fn all_entry_and_upstream_protocol_pairs_preserve_cache_usage() {
    let (_directory, store) = fixtures::temp_store().await;
    store.create_model(&model_input()).await.unwrap();
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();
    let runtime = ProviderRuntime::managed().unwrap();
    let providers =
        ProviderRegistry::managed(store.clone(), runtime, "0.1.0".into(), headroom(&store))
            .unwrap();
    let fake = fake_protocol::FakeProtocol::default();
    let inner = byok::router(
        store.clone(),
        providers.clone(),
        Arc::new(fake.clone()),
        None,
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move { axum::serve(listener, inner).await.unwrap() });

    for (order, group, model_type, endpoint) in [
        (1, "bridge-chat", ModelType::OpenAi, OPENAI_CHAT_ENDPOINT),
        (
            2,
            "bridge-responses",
            ModelType::OpenAi,
            OPENAI_RESPONSES_ENDPOINT,
        ),
        (3, "bridge-messages", ModelType::Anthropic, ""),
    ] {
        let mut model = model_input();
        model.sort_order = order;
        model.display_name = format!("Bridge {group}");
        model.group_name = Some(group.into());
        model.model_type = model_type;
        model.openai_endpoint = endpoint.into();
        model.base_url = format!("http://127.0.0.1:{port}/byok/v1");
        model.model_id = "work/qwen/model".into();
        model.api_key = "secret".into();
        store.create_model(&model).await.unwrap();
    }
    let protocol = ProtocolRouter::new(
        store.clone(),
        providers.clone(),
        NetworkClients::new(store.clone()),
        headroom(&store),
        Duration::from_secs(10),
        Duration::from_secs(10),
    );
    let outer = byok::router(
        store.clone(),
        providers,
        Arc::new(protocol),
        Some(byok::NativeForwarder::new(
            store.clone(),
            NetworkClients::new(store.clone()),
            headroom(&store),
            Duration::from_secs(10),
            Duration::from_secs(10),
        )),
    );
    for (path, request) in [
        (
            "/byok/v1/chat/completions",
            json!({"messages":[{"role":"user","content":"hello"}],
                "tools":[{"type":"function","function":{"name":"lookup","description":"Look up a value","parameters":{"type":"object","properties":{"q":{"type":"string"}}}}}]}),
        ),
        (
            "/byok/v1/responses",
            json!({"input":"hello",
            "tools":[{"type":"function","name":"lookup","description":"Look up a value","parameters":{"type":"object","properties":{"q":{"type":"string"}}}}]}),
        ),
        (
            "/byok/v1/messages",
            json!({"max_tokens":100,"messages":[{"role":"user","content":"hello"}],
                "tools":[{"name":"lookup","description":"Look up a value","input_schema":{"type":"object","properties":{"q":{"type":"string"}}}}]}),
        ),
    ] {
        for group in ["bridge-chat", "bridge-responses", "bridge-messages"] {
            for stream in [false, true] {
                let prior_calls: HashSet<_> = store
                    .llm_calls_page(&LlmCallFilter::default(), 0, 100)
                    .await
                    .unwrap()
                    .0
                    .into_iter()
                    .map(|call| call.call_id)
                    .collect();
                fake.push(vec![
                    ModelEvent::TextStart,
                    ModelEvent::TextDelta("world".into()),
                    ModelEvent::TextEnd,
                    ModelEvent::ToolCallStart {
                        index: 0,
                        call_id: "call_1".into(),
                        name: "lookup".into(),
                    },
                    ModelEvent::ToolCallArgumentsDelta {
                        index: 0,
                        delta: "{\"q\":\"x\"}".into(),
                    },
                    ModelEvent::ToolCallEnd { index: 0 },
                    ModelEvent::Usage(Usage {
                        input_tokens: Some(1_000),
                        context_input_tokens: Some(1_000),
                        output_tokens: Some(50),
                        total_tokens: Some(1_050),
                        cache_read_tokens: Some(800),
                        ..Usage::default()
                    }),
                    ModelEvent::Done(FinishReason::ToolUse),
                ]);
                let mut request = request.clone();
                request["model"] = json!(format!("{group}/work/qwen/model"));
                request["stream"] = json!(stream);
                let (status, body) =
                    send(outer.clone(), "POST", path, Some("secret"), request).await;
                assert_eq!(
                    status,
                    StatusCode::OK,
                    "{path} -> {group} stream={stream}: {body}"
                );
                assert!(
                    body.contains("world"),
                    "{path} -> {group} stream={stream}: {body}"
                );
                assert!(
                    body.contains("lookup") && body.contains("call_1"),
                    "{path} -> {group} stream={stream}: {body}"
                );
                let requests = fake.requests();
                let forwarded = requests.last().unwrap();
                assert_eq!(
                    forwarded.prompt.tools.len(),
                    1,
                    "{path} -> {group} stream={stream}"
                );
                assert_eq!(
                    forwarded.prompt.tools[0].name, "lookup",
                    "{path} -> {group} stream={stream}"
                );
                let calls = store
                    .llm_calls_page(&LlmCallFilter::default(), 0, 100)
                    .await
                    .unwrap()
                    .0;
                let call = calls
                    .iter()
                    .find(|call| {
                        call.display_name == format!("Bridge {group}")
                            && !prior_calls.contains(&call.call_id)
                    })
                    .unwrap();
                assert_eq!(
                    call.cache_read_tokens,
                    Some(800),
                    "{path} -> {group} stream={stream}"
                );
            }
        }
    }
    assert_eq!(fake.requests().len(), 18);
    server.abort();
}

#[tokio::test]
async fn matching_http_protocols_forward_native_requests_and_responses() {
    let (directory, store) = fixtures::temp_store().await;
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();
    let runtime = ProviderRuntime::managed().unwrap();
    let providers =
        ProviderRegistry::managed(store.clone(), runtime, "0.1.0".into(), headroom(&store))
            .unwrap();
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel::<(HeaderMap, Value)>();
    let upstream = Router::new().route(
        "/{*path}",
        post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let sender = sender.clone();
            async move {
                sender.send((headers, body.clone())).unwrap();
                if body["native_error"] == true {
                    return (
                        StatusCode::TOO_MANY_REQUESTS,
                        Json(json!({"error":"native-rate-limit"})),
                    )
                        .into_response();
                }
                if body["stream"] == true {
                    (
                        [(header::CONTENT_TYPE, "text/event-stream")],
                        "data: {\"native_marker\":\"untouched-stream\"}\n\n",
                    )
                        .into_response()
                } else {
                    Json(json!({"native_marker":"untouched-complete","echo":body})).into_response()
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    for (order, group, model_type, endpoint, path, request) in [
        (
            1,
            "chat",
            ModelType::OpenAi,
            OPENAI_CHAT_ENDPOINT,
            "/byok/v1/chat/completions",
            json!({"messages":[{"role":"user","content":"hi"}],"native_extension":{"keep":1}}),
        ),
        (
            2,
            "responses",
            ModelType::OpenAi,
            OPENAI_RESPONSES_ENDPOINT,
            "/byok/v1/responses",
            json!({"input":[{"type":"native_unsupported","value":1}],"native_extension":{"keep":2}}),
        ),
        (
            3,
            "messages",
            ModelType::Anthropic,
            "",
            "/byok/v1/messages",
            json!({"max_tokens":100,"messages":[{"role":"user","content":[{"type":"document","source":{"type":"url","url":"https://example.com"}}]}],"native_extension":{"keep":3}}),
        ),
    ] {
        let mut model = model_input();
        model.sort_order = order;
        model.group_name = Some(group.into());
        model.model_type = model_type;
        model.openai_endpoint = endpoint.into();
        model.base_url = format!("http://127.0.0.1:{port}/byok/v1");
        model.model_id = "native-model".into();
        store.create_model(&model).await.unwrap();
        for stream in [false, true] {
            let mut request = request.clone();
            request["model"] = json!(format!("{group}/native-model"));
            request["stream"] = json!(stream);
            let (status, body) = send(
                byok::router(
                    store.clone(),
                    providers.clone(),
                    Arc::new(fake_protocol::FakeProtocol::default()),
                    Some(byok::NativeForwarder::new(
                        store.clone(),
                        NetworkClients::new(store.clone()),
                        headroom(&store),
                        Duration::from_secs(10),
                        Duration::from_secs(10),
                    )),
                ),
                "POST",
                path,
                Some("secret"),
                request.clone(),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{path} stream={stream}: {body}");
            if stream {
                assert_eq!(body, "data: {\"native_marker\":\"untouched-stream\"}\n\n");
            } else {
                assert_eq!(
                    serde_json::from_str::<Value>(&body).unwrap()["native_marker"],
                    "untouched-complete"
                );
            }
            let (upstream_headers, forwarded) = receiver.recv().await.unwrap();
            request["model"] = json!("native-model");
            assert_eq!(forwarded, request);
            if model_type == ModelType::Anthropic {
                assert_eq!(upstream_headers["x-api-key"], "upstream");
                assert_eq!(upstream_headers["anthropic-version"], "2023-06-01");
                assert!(!upstream_headers.contains_key(header::AUTHORIZATION));
            } else {
                assert_eq!(upstream_headers[header::AUTHORIZATION], "Bearer upstream");
                assert!(!upstream_headers.contains_key("x-api-key"));
            }
        }
    }
    let mut error_request = json!({"model":"chat/native-model","messages":[],"native_error":true});
    let (status, body) = send(
        byok::router(
            store.clone(),
            providers,
            Arc::new(fake_protocol::FakeProtocol::default()),
            Some(byok::NativeForwarder::new(
                store.clone(),
                NetworkClients::new(store.clone()),
                headroom(&store),
                Duration::from_secs(10),
                Duration::from_secs(10),
            )),
        ),
        "POST",
        "/byok/v1/chat/completions",
        Some("secret"),
        error_request.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["error"],
        "native-rate-limit"
    );
    error_request["model"] = json!("native-model");
    assert_eq!(receiver.recv().await.unwrap().1, error_request);
    server.abort();
    drop(directory);
}

fn codex_request() -> Value {
    json!({
        "model": "work/qwen/model",
        "stream": true,
        "input": [
            {"type":"message","role":"developer","content":[{"type":"input_text","text":"base instructions"}]},
            {"type":"message","role":"developer","content":[{"type":"input_text","text":"permissions"}]},
            {"type":"message","role":"user","content":[{"type":"input_text","text":"hello"}]},
            {"type":"reasoning","summary":[],"encrypted_content":"opaque"},
            {"type":"message","role":"assistant","content":[{"type":"output_text","text":"working"}]},
            {"type":"function_call","call_id":"call_1","name":"exec_command","arguments":"{\"cmd\":\"ls\"}"},
            {"type":"function_call","call_id":"call_2","namespace":"multi_agent_v1","name":"wait_agent","arguments":""},
            {"type":"web_search_call","status":"completed","action":{"type":"search","query":"x"}},
            {"type":"function_call_output","call_id":"call_1","output":"files"},
            {"type":"function_call_output","call_id":"call_2","output":[{"type":"input_text","text":"done"}]},
            {"type":"message","role":"developer","content":[{"type":"input_text","text":"model switched"}]}
        ],
        "tools": [
            {"type":"function","name":"exec_command","description":"Runs a command","strict":false,
                "parameters":{"type":"object","properties":{"cmd":{"type":"string"}}}},
            {"type":"namespace","name":"multi_agent_v1","description":"Agents","tools":[
                {"type":"function","name":"spawn_agent","description":"Spawns","strict":false,
                    "parameters":{"type":"object","properties":{}}},
                {"type":"function","name":"wait_agent","description":"Waits","strict":false,
                    "parameters":{"type":"object","properties":{}}}
            ]},
            {"type":"web_search","external_web_access":true}
        ],
        "reasoning": {"effort":"high","summary":"auto"},
        "include": ["reasoning.encrypted_content"]
    })
}

#[tokio::test]
async fn responses_accept_a_codex_request_and_return_namespaced_tool_calls() {
    let (router, protocol, store, _directory) = setup().await;
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();
    protocol.push(vec![
        ModelEvent::ToolCallStart {
            index: 0,
            call_id: "call_3".into(),
            name: "multi_agent_v1__spawn_agent".into(),
        },
        ModelEvent::ToolCallArgumentsDelta {
            index: 0,
            delta: "{}".into(),
        },
        ModelEvent::ToolCallEnd { index: 0 },
        ModelEvent::Done(FinishReason::ToolUse),
    ]);
    let (status, body) = send(
        router,
        "POST",
        "/byok/v1/responses",
        Some("secret"),
        codex_request(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let request = protocol.requests().pop().unwrap();
    assert_eq!(
        request.prompt.instructions,
        "base instructions\n\npermissions"
    );
    assert_eq!(
        request
            .prompt
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>(),
        [
            "exec_command",
            "multi_agent_v1__spawn_agent",
            "multi_agent_v1__wait_agent"
        ]
    );
    // user, assistant (text and both calls), two tool results, late developer message.
    assert_eq!(request.history.len(), 5, "{:?}", request.history);
    let ProjectedContent::Assistant { text, calls, .. } = &request.history[1].content else {
        panic!("expected one assistant turn: {:?}", request.history[1]);
    };
    assert_eq!(text, "working");
    assert_eq!(
        calls
            .iter()
            .map(|call| (call.index, call.name.as_str()))
            .collect::<Vec<_>>(),
        [(0, "exec_command"), (1, "multi_agent_v1__wait_agent")]
    );
    assert_eq!(calls[1].arguments, json!({}));
    let ProjectedContent::ToolResult(result) = &request.history[3].content else {
        panic!("expected a tool result: {:?}", request.history[3]);
    };
    assert_eq!(result.name, "multi_agent_v1__wait_agent");
    assert_eq!(result.content, "done");
    assert!(matches!(
        request.history[4].content,
        ProjectedContent::Parts(_)
    ));

    let events = body
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .map(|data| serde_json::from_str::<Value>(data).unwrap())
        .collect::<Vec<_>>();
    let done = events
        .iter()
        .find(|event| event["type"] == "response.output_item.done")
        .unwrap();
    assert_eq!(done["item"]["type"], "function_call");
    assert_eq!(done["item"]["namespace"], "multi_agent_v1");
    assert_eq!(done["item"]["name"], "spawn_agent");
    assert_eq!(done["item"]["call_id"], "call_3");
    let completed = events
        .iter()
        .find(|event| event["type"] == "response.completed")
        .unwrap();
    assert_eq!(completed["response"]["output"][0]["name"], "spawn_agent");
}

#[tokio::test]
async fn responses_stream_reports_an_upstream_failure_as_response_failed() {
    let (router, protocol, store, _directory) = setup().await;
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();
    protocol.push_error(cursor_server::Error::Provider("upstream exploded".into()));
    let (status, body) = send(
        router,
        "POST",
        "/byok/v1/responses",
        Some("secret"),
        json!({"model":"work/qwen/model","input":"hello","stream":true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let failed = body
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .map(|data| serde_json::from_str::<Value>(data).unwrap())
        .find(|event| event["type"] == "response.failed")
        .unwrap_or_else(|| panic!("no response.failed event: {body}"));
    assert_eq!(failed["response"]["status"], "failed");
    assert!(
        failed["response"]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("upstream exploded"),
        "{failed}"
    );
}

#[tokio::test]
async fn thinking_and_tools_stream_with_contiguous_indices_across_all_three_protocols() {
    let (router, protocol, store, _directory) = setup().await;
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();

    let turn = || {
        vec![
            ModelEvent::ThinkingStart,
            ModelEvent::ThinkingDelta("plan step".into()),
            ModelEvent::ThinkingEnd,
            ModelEvent::TextStart,
            ModelEvent::TextDelta("answer".into()),
            ModelEvent::TextEnd,
            ModelEvent::ToolCallStart {
                index: 0,
                call_id: "call_1".into(),
                name: "lookup".into(),
            },
            ModelEvent::ToolCallArgumentsDelta {
                index: 0,
                delta: "{\"q\":1}".into(),
            },
            ModelEvent::ToolCallEnd { index: 0 },
            ModelEvent::Usage(Usage {
                input_tokens: Some(10),
                output_tokens: Some(5),
                total_tokens: Some(25),
                reasoning_tokens: Some(10),
                ..Default::default()
            }),
            ModelEvent::Done(FinishReason::ToolUse),
        ]
    };

    // Anthropic Messages streaming: thinking=0, text=1, tool_use=2
    protocol.push(turn());
    let (status, body) = send(
        router.clone(),
        "POST",
        "/byok/v1/messages",
        Some("secret"),
        json!({
            "model": "work/qwen/model",
            "max_tokens": 64,
            "stream": true,
            "speed": "fast",
            "thinking": {"type": "adaptive"},
            "output_config": {"effort": "xhigh"},
            "messages": [{"role": "user", "content": "hi"}]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let starts = body
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter_map(|data| serde_json::from_str::<Value>(data).ok())
        .filter(|event| event["type"] == "content_block_start")
        .map(|event| {
            (
                event["index"].as_u64().unwrap(),
                event["content_block"]["type"].as_str().unwrap().to_owned(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        starts,
        vec![
            (0, "thinking".into()),
            (1, "text".into()),
            (2, "tool_use".into())
        ]
    );
    assert!(body.contains("thinking_delta"), "{body}");
    assert_eq!(
        protocol.requests()[0].model.latency,
        cursor_server::model::ModelLatency::Fast
    );
    assert_eq!(
        protocol.requests()[0].model.reasoning.effort.as_deref(),
        Some("xhigh")
    );

    // OpenAI Responses streaming: reasoning=0, message=1, function_call=2
    protocol.push(turn());
    let (status, body) = send(
        router.clone(),
        "POST",
        "/byok/v1/responses",
        Some("secret"),
        json!({
            "model": "work/qwen/model",
            "input": "hi",
            "stream": true,
            "service_tier": "priority",
            "reasoning": {"effort": "xhigh"}
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let added = body
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter_map(|data| serde_json::from_str::<Value>(data).ok())
        .filter(|event| event["type"] == "response.output_item.added")
        .map(|event| {
            (
                event["output_index"].as_u64().unwrap(),
                event["item"]["type"].as_str().unwrap().to_owned(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        added,
        vec![
            (0, "reasoning".into()),
            (1, "message".into()),
            (2, "function_call".into())
        ]
    );
    assert!(
        body.contains("response.reasoning_summary_text.delta"),
        "{body}"
    );

    // OpenAI Chat non-streaming: reasoning_content + reasoning_tokens
    protocol.push(turn());
    let (status, body) = send(
        router,
        "POST",
        "/byok/v1/chat/completions",
        Some("secret"),
        json!({"model": "work/qwen/model", "messages": [{"role": "user", "content": "hi"}]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let json = serde_json::from_str::<Value>(&body).unwrap();
    assert_eq!(
        json["choices"][0]["message"]["reasoning_content"],
        "plan step"
    );
    assert_eq!(
        json["usage"]["completion_tokens_details"]["reasoning_tokens"],
        10
    );
}

#[tokio::test]
async fn responses_bridges_codex_tool_search_roundtrip_and_returns_http_429_on_cooldown() {
    let (router, protocol, store, _directory) = setup().await;
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();

    // Turn 1: model calls `tool_search` -> SSE emits `tool_search_call` with object arguments.
    protocol.push(vec![
        ModelEvent::ToolCallStart {
            index: 0,
            call_id: "ts_call_1".into(),
            name: "tool_search".into(),
        },
        ModelEvent::ToolCallArgumentsDelta {
            index: 0,
            delta: "{\"query\":\"read memory\",\"limit\":5}".into(),
        },
        ModelEvent::ToolCallEnd { index: 0 },
        ModelEvent::Done(FinishReason::ToolUse),
    ]);
    let (status, body) = send(
        router.clone(),
        "POST",
        "/byok/v1/responses",
        Some("secret"),
        json!({
            "model": "work/qwen/model",
            "stream": true,
            "tools": [
                {"type": "tool_search", "execution": "client", "description": "Search tools"}
            ],
            "input": [{"type": "message", "role": "user", "content": "read 0x1000"}]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        !body.contains("response.function_call_arguments.delta"),
        "tool_search_call must not emit function_call_arguments deltas: {body}"
    );
    let done_item = body
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter_map(|data| serde_json::from_str::<Value>(data).ok())
        .find(|event| event["type"] == "response.output_item.done")
        .unwrap_or_else(|| panic!("no output_item.done: {body}"));
    assert_eq!(done_item["item"]["type"], "tool_search_call");
    assert_eq!(done_item["item"]["execution"], "client");
    assert_eq!(done_item["item"]["call_id"], "ts_call_1");
    assert_eq!(done_item["item"]["arguments"]["query"], "read memory");

    // Pre-SSE rate-limit / cooldown returns HTTP 429 immediately instead of HTTP 200 + response.failed.
    protocol.push_error(cursor_server::Error::Provider(
        "resource_exhausted: Antigravity rate limit reached (retry in 45s)".into(),
    ));
    let (status, body) = send(
        router,
        "POST",
        "/byok/v1/responses",
        Some("secret"),
        json!({"model": "work/qwen/model", "input": "hello", "stream": true}),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    let err = serde_json::from_str::<Value>(&body).unwrap();
    assert_eq!(err["error"]["code"], "rate_limit_exceeded");
}

#[tokio::test]
async fn chat_completions_supports_antigravity_gateway_features() {
    let (router, protocol, store, _directory) = setup().await;
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "secret".into(),
        })
        .await
        .unwrap();

    protocol.push(vec![
        ModelEvent::ThinkingDelta("checking tools".into()),
        ModelEvent::TextDelta("done".into()),
        ModelEvent::Done(FinishReason::Stop),
    ]);

    let payload = json!({
        "model": "work/qwen/model",
        "stream": true,
        "extra_body": {
            "google": {
                "thinking_config": {
                    "include_thoughts": true,
                    "thinking_level": "HIGH"
                }
            }
        },
        "messages": [
            {"role": "system", "content": "You are Antigravity."},
            {"role": "user", "content": [{"type": "text", "text": ""}, {"type": "text", "text": "Inspect"}]},
            {
                "role": "assistant",
                "content": null,
                "reasoning_content": "Let me call ping.",
                "tool_calls": [
                    {"id": "call_1", "type": "function", "function": {"name": "ping", "arguments": ""}}
                ]
            },
            {
                "role": "tool",
                "tool_call_id": "call_1",
                "content": [
                    {"type": "text", "text": "captured"},
                    {"type": "image_url", "image_url": {"url": "data:image/png;base64,iVBORw0KGgo="}}
                ]
            },
            {"role": "system", "content": "Swarm coordinator update."}
        ]
    });
    let request = Request::builder()
        .method("POST")
        .uri("/byok/v1/chat/completions")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, "Bearer secret")
        .header("X-Goog-Ext-525006001-bin", "stream-abc-123")
        .body(Body::from(payload.to_string()))
        .unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let body = String::from_utf8(
        to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        !body.contains("event: message"),
        "OpenAI Chat Completions SSE must not emit event: message lines: {body}"
    );
    assert!(body.contains("reasoning_content"), "{body}");
    assert!(body.contains("data: [DONE]"), "{body}");

    let recorded = protocol.requests();
    assert_eq!(recorded.len(), 1);
    assert!(recorded[0].model.reasoning.enabled);
    assert_eq!(recorded[0].model.reasoning.effort.as_deref(), Some("high"));
    let ProjectedContent::Assistant {
        thinking, calls, ..
    } = &recorded[0].history[1].content
    else {
        panic!("expected assistant message");
    };
    assert_eq!(thinking, "Let me call ping.");
    assert_eq!(calls[0].arguments, json!({}));
    let ProjectedContent::ToolResult(result) = &recorded[0].history[2].content else {
        panic!("expected tool result");
    };
    assert_eq!(result.provider_parts.len(), 2);

    // Non-streaming response omits empty tool_calls array and honors `@xhigh` effort variant routing.
    protocol.push(vec![
        ModelEvent::TextDelta("plain answer".into()),
        ModelEvent::Done(FinishReason::Stop),
    ]);
    let (status, body) = send(
        router.clone(),
        "POST",
        "/byok/v1/chat/completions",
        Some("secret"),
        json!({
            "model": "work/qwen/model@xhigh",
            "stream": false,
            "messages": [{"role": "user", "content": "hi"}]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let parsed = serde_json::from_str::<Value>(&body).unwrap();
    assert_eq!(parsed["model"], "work/qwen/model@xhigh");
    assert!(parsed["choices"][0]["message"].get("tool_calls").is_none());
    let all = protocol.requests();
    assert_eq!(all.len(), 2);
    assert!(all[1].model.reasoning.enabled);
    assert_eq!(all[1].model.reasoning.effort.as_deref(), Some("xhigh"));

    // Built-in Antigravity Gemini wire IDs (e.g. `gemini-4-neon-high`) route to the configured
    // Google model with the corresponding thinking effort override.
    let mut gemini = model_input();
    gemini.group_name = Some("Google".into());
    gemini.display_name = "Gemini 4 Neon".into();
    gemini.model_id = "gemini-4-neon".into();
    let created_gemini = store.create_model(&gemini).await.unwrap();
    protocol.push(vec![
        ModelEvent::TextDelta("neon answer".into()),
        ModelEvent::Done(FinishReason::Stop),
    ]);
    let (status, body) = send(
        router.clone(),
        "POST",
        "/byok/v1/chat/completions",
        Some("secret"),
        json!({
            "model": "gemini-4-neon-high",
            "stream": false,
            "messages": [{"role": "user", "content": "hi"}]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let all = protocol.requests();
    assert_eq!(all.len(), 3);
    assert!(
        all[2].model.model_id == created_gemini.model_hash
            || all[2].model.model_id
                == "provider:dev.cursorbyok.providers.antigravity-auth/antigravity/gemini-4-neon",
        "unexpected resolved model_id: {}",
        all[2].model.model_id
    );
    assert!(all[2].model.reasoning.enabled);
    assert_eq!(all[2].model.reasoning.effort.as_deref(), Some("high"));

    // Antigravity's built-in `geminimodels` entries send the bare family ID (`gemini-4-neon`)
    // with thinking level in `extra_body.google.thinking_config.thinking_level`.
    protocol.push(vec![
        ModelEvent::TextDelta("bare neon answer".into()),
        ModelEvent::Done(FinishReason::Stop),
    ]);
    let (status, body) = send(
        router.clone(),
        "POST",
        "/byok/v1/chat/completions",
        Some("secret"),
        json!({
            "model": "gemini-4-neon",
            "stream": false,
            "reasoning_effort": "high",
            "extra_body": {
                "google": {
                    "thinking_config": {
                        "include_thoughts": true,
                        "thinking_level": "XHIGH"
                    }
                }
            },
            "messages": [{"role": "user", "content": "hi"}]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let all = protocol.requests();
    assert_eq!(all.len(), 4);
    assert_eq!(all[3].model.model_id, all[2].model.model_id);
    assert!(all[3].model.reasoning.enabled);
    assert_eq!(all[3].model.reasoning.effort.as_deref(), Some("xhigh"));

    // Antigravity 2.41's `(None)` effort variant (`@none`) turns reasoning off.
    protocol.push(vec![
        ModelEvent::TextDelta("no thinking".into()),
        ModelEvent::Done(FinishReason::Stop),
    ]);
    let (status, body) = send(
        router,
        "POST",
        "/byok/v1/chat/completions",
        Some("secret"),
        json!({
            "model": "work/qwen/model@none",
            "stream": false,
            "messages": [{"role": "user", "content": "hi"}]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let all = protocol.requests();
    assert_eq!(all.len(), 5);
    assert!(!all[4].model.reasoning.enabled);
    assert_eq!(all[4].model.reasoning.effort, None);
}

#[tokio::test]
async fn tunnel_router_exposes_authenticated_v1_and_never_mounts_management_api() {
    let (_dir, store) = fixtures::temp_store().await;
    store.create_model(&model_input()).await.unwrap();
    store
        .set_external_api_settings(ExternalApiSettings {
            enabled: true,
            api_key: "tunnel-secret".into(),
        })
        .await
        .unwrap();
    let runtime = ProviderRuntime::managed().unwrap();
    let providers =
        ProviderRegistry::managed(store.clone(), runtime, "0.1.0".into(), headroom(&store))
            .unwrap();
    let protocol = Arc::new(fake_protocol::FakeProtocol::default());
    let router = byok::tunnel_router(store, providers, protocol, None);

    // Health check is public and reports ok.
    let health = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(health.status(), StatusCode::OK);

    // Management plane MUST NOT be mounted on the tunnel listener.
    let mgmt = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/__byok-api__/api/models")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mgmt.status(), StatusCode::NOT_FOUND);

    // /v1/models requires the API key.
    let unauth = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/models")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // /v1/models succeeds with Bearer token.
    let authed = router
        .oneshot(
            Request::builder()
                .uri("/v1/models")
                .header(header::AUTHORIZATION, "Bearer tunnel-secret")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(authed.status(), StatusCode::OK);
    let body = to_bytes(authed.into_body(), usize::MAX).await.unwrap();
    let parsed: Value = serde_json::from_slice(&body).unwrap();
    assert!(parsed["data"].is_array());
}
