#[path = "support/fixtures.rs"]
mod fixtures;

use std::{
    fs,
    io::Write,
    path::Path,
    sync::{Arc, Mutex},
};

use async_stream::try_stream;
use axum::{
    body::{to_bytes, Body},
    http::{header, Request, StatusCode},
};
use cursor_server::{
    api::devin,
    cursor::protocol::connect::{decode_frames, END_STREAM_FLAG},
    headroom::HeadroomRuntime,
    local_app::DevinHarness,
    model::{
        ModelConfigInput, ModelInvocation, ModelType, ProjectedContent, ProtocolReplayState, Role,
        Usage, OPENAI_CHAT_ENDPOINT,
    },
    network::NetworkClients,
    protocol::{FinishReason, ModelEvent, Protocol, ProtocolStream},
    provider::{ProviderRegistry, ProviderRuntime},
    store::Store,
};
use flate2::{write::GzEncoder, Compression};
use prost::Message;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

fn model_input(model_id: &str, display_name: &str, sort_order: i64) -> ModelConfigInput {
    ModelConfigInput {
        sort_order,
        display_name: display_name.into(),
        group_name: Some("work".into()),
        model_type: ModelType::OpenAi,
        base_url: "https://example.com/v1".into(),
        use_full_url: false,
        api_key: "upstream".into(),
        tooltip_data: "test".into(),
        model_id: model_id.into(),
        reasoning_effort: None,
        openai_endpoint: OPENAI_CHAT_ENDPOINT.into(),
        openai_extra_params_enabled: false,
        openai_extra_params: json!({}),
        custom_headers_enabled: false,
        custom_headers: json!({}),
        anthropic_extra_params_enabled: false,
        anthropic_extra_params: json!({}),
        context_window_tokens: Some(200_000),
        max_completion_tokens: Some(32_000),
        anthropic_max_tokens: None,
        anthropic_thinking_effort: None,
        thinking_budget_tokens: None,
    }
}

fn providers(store: &Store) -> ProviderRegistry {
    ProviderRegistry::managed(
        store.clone(),
        ProviderRuntime::managed().unwrap(),
        "0.1.0".into(),
        HeadroomRuntime::new(store.clone(), NetworkClients::new(store.clone())),
    )
    .unwrap()
}

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

#[derive(Clone)]
struct MockProtocol {
    invocations: Arc<Mutex<Vec<ModelInvocation>>>,
    events: Vec<ModelEvent>,
}

impl Protocol for MockProtocol {
    fn stream(
        &self,
        invocation: ModelInvocation,
        _cancellation: CancellationToken,
    ) -> ProtocolStream {
        self.invocations.lock().unwrap().push(invocation);
        let events = self.events.clone();
        Box::pin(try_stream! {
            for event in events {
                yield event;
            }
        })
    }
}

#[derive(Clone, PartialEq, Message)]
struct WireMetadata {
    #[prost(string, tag = "3")]
    api_key: String,
}

#[derive(Clone, PartialEq, Message)]
struct WireUnaryRequest {
    #[prost(message, optional, tag = "1")]
    metadata: Option<WireMetadata>,
}

#[derive(Clone, PartialEq, Message)]
struct WireToolDef {
    #[prost(string, tag = "1")]
    name: String,
    #[prost(string, tag = "2")]
    description: String,
    #[prost(string, tag = "3")]
    json_schema_string: String,
}

#[derive(Clone, PartialEq, Message)]
struct WireToolCall {
    #[prost(string, tag = "1")]
    id: String,
    #[prost(string, tag = "2")]
    name: String,
    #[prost(string, tag = "3")]
    arguments_json: String,
}

#[derive(Clone, PartialEq, Message)]
struct WireChatMessagePrompt {
    #[prost(int32, tag = "2")]
    source: i32,
    #[prost(string, tag = "3")]
    prompt: String,
    #[prost(message, repeated, tag = "6")]
    tool_calls: Vec<WireToolCall>,
    #[prost(string, tag = "7")]
    tool_call_id: String,
    #[prost(string, tag = "11")]
    thinking: String,
    #[prost(string, tag = "12")]
    signature: String,
}

#[derive(Clone, PartialEq, Message)]
struct WireGetChatMessageRequest {
    #[prost(message, optional, tag = "1")]
    metadata: Option<WireMetadata>,
    #[prost(string, tag = "2")]
    prompt: String,
    #[prost(message, repeated, tag = "3")]
    chat_message_prompts: Vec<WireChatMessagePrompt>,
    #[prost(message, repeated, tag = "10")]
    tools: Vec<WireToolDef>,
    #[prost(string, tag = "21")]
    chat_model_uid: String,
    #[prost(string, tag = "28")]
    session_id: String,
}

#[derive(Clone, PartialEq, Message)]
struct WireUsage {
    #[prost(uint64, tag = "2")]
    input_tokens: u64,
    #[prost(uint64, tag = "3")]
    output_tokens: u64,
    #[prost(uint64, tag = "5")]
    cache_read_tokens: u64,
    #[prost(string, tag = "9")]
    model_uid: String,
}

#[derive(Clone, PartialEq, Message)]
struct WireGetChatMessageResponse {
    #[prost(string, tag = "3")]
    delta_text: String,
    #[prost(int32, tag = "5")]
    stop_reason: i32,
    #[prost(message, repeated, tag = "6")]
    delta_tool_calls: Vec<WireToolCall>,
    #[prost(message, optional, tag = "7")]
    usage: Option<WireUsage>,
    #[prost(string, tag = "9")]
    delta_thinking: String,
    #[prost(string, tag = "10")]
    delta_signature: String,
    #[prost(string, optional, tag = "23")]
    actual_model_uid: Option<String>,
    #[prost(bool, tag = "32")]
    thinking_started: bool,
}

#[derive(Clone, PartialEq, Message)]
struct WireClientModelConfig {
    #[prost(string, tag = "1")]
    label: String,
    #[prost(string, tag = "22")]
    model_uid: String,
}

#[derive(Clone, PartialEq, Message)]
struct WireGetCliModelConfigsResponse {
    #[prost(message, repeated, tag = "1")]
    client_model_configs: Vec<WireClientModelConfig>,
    #[prost(string, tag = "4")]
    subagent_default_model_uid: String,
}

#[tokio::test]
async fn connects_refreshes_and_restores_devin_desktop_and_cli_configs() {
    let (directory, store) = fixtures::temp_store().await;
    store
        .create_model(&model_input("gpt-5", "GPT-5", 0))
        .await
        .unwrap();

    let devin_root = directory.path().join("Devin");
    let settings_path = devin_root.join("User").join("settings.json");
    let credentials_path = devin_root.join("credentials.toml");
    fs::create_dir_all(settings_path.parent().unwrap()).unwrap();

    let original_settings = json!({
        "devin.acp.preferredAgent": "devin-cli",
        "devin.acp.agentEnv": {
            "devin-cli": { "EXISTING_FLAG": "1" }
        }
    });
    fs::write(
        &settings_path,
        serde_json::to_string_pretty(&original_settings).unwrap(),
    )
    .unwrap();
    let original_creds =
        "windsurf_api_key = \"real-user-key\"\ndevin_webapp_host = \"app.devin.ai\"\n";
    fs::write(&credentials_path, original_creds).unwrap();

    let harness = DevinHarness::new(
        store.clone(),
        providers(&store),
        settings_path.clone(),
        credentials_path.clone(),
    );
    harness.set_backend_addr("127.0.0.1:4321".parse().unwrap());

    let status = serde_json::to_value(harness.set_enabled(true).await.unwrap()).unwrap();
    assert_eq!(status["integration"], "enabled");
    assert_eq!(status["endpoint_url"], "http://127.0.0.1:4321");

    let connected_settings = read_json(&settings_path);
    for agent in ["devin-cli", "summary-agent", "codemap-agent"] {
        assert_eq!(
            connected_settings["devin.acp.agentEnv"][agent]["WINDSURF_API_SERVER_URL"],
            json!("http://127.0.0.1:4321")
        );
    }
    assert_eq!(
        connected_settings["devin.acp.agentEnv"]["devin-cli"]["EXISTING_FLAG"],
        json!("1")
    );
    let connected_creds = fs::read_to_string(&credentials_path).unwrap();
    assert!(connected_creds.contains("api_server_url = \"http://127.0.0.1:4321\""));
    assert!(connected_creds.contains("windsurf_api_key = \"real-user-key\""));

    // Port changes refresh both files cleanly.
    harness.set_backend_addr("127.0.0.1:5678".parse().unwrap());
    harness.refresh().await;
    assert_eq!(
        read_json(&settings_path)["devin.acp.agentEnv"]["devin-cli"]["WINDSURF_API_SERVER_URL"],
        json!("http://127.0.0.1:5678")
    );

    // Releasing restores original user files while keeping takeover enabled for next startup.
    harness.release().await.unwrap();
    assert_eq!(read_json(&settings_path), original_settings);
    assert_eq!(
        fs::read_to_string(&credentials_path).unwrap(),
        original_creds
    );

    // Next startup reconnects automatically.
    harness.set_backend_addr("127.0.0.1:6789".parse().unwrap());
    harness.refresh().await;
    assert_eq!(
        read_json(&settings_path)["devin.acp.agentEnv"]["devin-cli"]["WINDSURF_API_SERVER_URL"],
        json!("http://127.0.0.1:6789")
    );

    // Disabling permanently restores original user files.
    let disabled = serde_json::to_value(harness.set_enabled(false).await.unwrap()).unwrap();
    assert_eq!(disabled["integration"], "disabled");
    assert_eq!(read_json(&settings_path), original_settings);
    assert_eq!(
        fs::read_to_string(&credentials_path).unwrap(),
        original_creds
    );
}

#[tokio::test]
async fn serves_connect_rpc_catalog_and_gzipped_streaming_chat_with_tools() {
    let (directory, store) = fixtures::temp_store().await;
    let model = store
        .create_model(&model_input("gpt-5", "GPT-5", 0))
        .await
        .unwrap();
    let registry = providers(&store);

    // Enable Devin harness so loopback Connect-RPC accepts Devin Desktop session keys.
    let harness = DevinHarness::new(
        store.clone(),
        registry.clone(),
        directory.path().join("settings.json"),
        directory.path().join("credentials.toml"),
    );
    harness.set_backend_addr("127.0.0.1:4321".parse().unwrap());
    harness.set_enabled(true).await.unwrap();

    let invocations = Arc::new(Mutex::new(Vec::new()));
    let replay_state = ProtocolReplayState {
        protocol_kind: "anthropic".into(),
        value: json!({"blocks": [{"type": "thinking", "thinking": "Step 1", "signature": "sig-abc"}]}),
    };
    let mock = Arc::new(MockProtocol {
        invocations: invocations.clone(),
        events: vec![
            ModelEvent::ThinkingStart,
            ModelEvent::ThinkingDelta("Checking workspace...".into()),
            ModelEvent::ProtocolReplayState(replay_state.clone()),
            ModelEvent::ToolCallStart {
                index: 0,
                call_id: "call_1".into(),
                name: "find_file_by_name".into(),
            },
            ModelEvent::ToolCallArgumentsDelta {
                index: 0,
                delta: r#"{"pattern":"Cargo.toml"}"#.into(),
            },
            ModelEvent::ToolCallEnd { index: 0 },
            ModelEvent::TextDelta("Found it.".into()),
            ModelEvent::Usage(Usage {
                input_tokens: Some(120),
                output_tokens: Some(45),
                cache_read_tokens: Some(80),
                ..Default::default()
            }),
            ModelEvent::Done(FinishReason::ToolUse),
        ],
    });
    let app = devin::router(store.clone(), registry, mock);

    // 1. GetCliModelConfigs returns our configured Keybridge model.
    let unary_body = WireUnaryRequest {
        metadata: Some(WireMetadata {
            api_key: "windsurf-desktop-session-key".into(),
        }),
    }
    .encode_to_vec();
    let configs_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/exa.api_server_pb.ApiServerService/GetCliModelConfigs")
                .header(header::CONTENT_TYPE, "application/proto")
                .body(Body::from(unary_body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(configs_resp.status(), StatusCode::OK);
    let configs_bytes = to_bytes(configs_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let decoded_configs = WireGetCliModelConfigsResponse::decode(configs_bytes.as_ref()).unwrap();
    assert!(decoded_configs
        .client_model_configs
        .iter()
        .any(|c| c.model_uid == "work/gpt-5" || c.model_uid == "work/gpt-5@high"));
    assert!(!decoded_configs.subagent_default_model_uid.is_empty());

    // 2. GetChatMessage accepts a gzipped 5-byte Connect-RPC envelope and streams valid frames.
    let chat_req = WireGetChatMessageRequest {
        metadata: Some(WireMetadata {
            api_key: "windsurf-desktop-session-key".into(),
        }),
        prompt: "You are Devin.".into(),
        chat_message_prompts: vec![WireChatMessagePrompt {
            source: 1,
            prompt: "Find Cargo.toml".into(),
            ..Default::default()
        }],
        tools: vec![WireToolDef {
            name: "find_file_by_name".into(),
            description: "Find files by glob".into(),
            json_schema_string: r#"{"type":"object","properties":{"pattern":{"type":"string"}}}"#
                .into(),
        }],
        chat_model_uid: "work/gpt-5@high".into(),
        session_id: "test-session".into(),
    }
    .encode_to_vec();

    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&chat_req).unwrap();
    let gzipped = encoder.finish().unwrap();
    let mut connect_envelope = Vec::with_capacity(5 + gzipped.len());
    connect_envelope.push(0x01); // gzipped data frame
    connect_envelope.extend_from_slice(&(gzipped.len() as u32).to_be_bytes());
    connect_envelope.extend_from_slice(&gzipped);

    let chat_resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/exa.api_server_pb.ApiServerService/GetChatMessage")
                .header(header::CONTENT_TYPE, "application/connect+proto")
                .header("connect-content-encoding", "gzip")
                .body(Body::from(connect_envelope))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(chat_resp.status(), StatusCode::OK);
    assert_eq!(
        chat_resp.headers().get(header::CONTENT_TYPE).unwrap(),
        "application/connect+proto"
    );

    let stream_bytes = to_bytes(chat_resp.into_body(), usize::MAX).await.unwrap();
    let frames = decode_frames(&stream_bytes).unwrap();
    assert!(frames.len() >= 5);
    assert_eq!(frames.last().unwrap().0, END_STREAM_FLAG);

    let mut thinking = String::new();
    let mut text = String::new();
    let mut signature = String::new();
    let mut tool_calls = Vec::new();
    let mut final_stop = 0;
    let mut final_usage = None;
    for (flags, payload) in &frames {
        if *flags == 0 {
            let chunk = WireGetChatMessageResponse::decode(payload.as_ref()).unwrap();
            thinking.push_str(&chunk.delta_thinking);
            text.push_str(&chunk.delta_text);
            signature.push_str(&chunk.delta_signature);
            tool_calls.extend(chunk.delta_tool_calls);
            if chunk.stop_reason != 0 {
                final_stop = chunk.stop_reason;
            }
            if chunk.usage.is_some() {
                final_usage = chunk.usage;
            }
        }
    }
    assert_eq!(thinking, "Checking workspace...");
    assert_eq!(text, "Found it.");
    assert!(signature.starts_with("kb-replay:"));
    assert_eq!(tool_calls.len(), 1);
    assert_eq!(tool_calls[0].id, "call_1");
    assert_eq!(tool_calls[0].name, "find_file_by_name");
    assert_eq!(tool_calls[0].arguments_json, r#"{"pattern":"Cargo.toml"}"#);
    assert_eq!(final_stop, 10); // STOP_REASON_FUNCTION_CALL
    let usage = final_usage.unwrap();
    assert_eq!(usage.input_tokens, 120);
    assert_eq!(usage.output_tokens, 45);
    assert_eq!(usage.cache_read_tokens, 80);
    assert_eq!(usage.model_uid, "work/gpt-5@high");

    // Verify canonical ModelInvocation sent to ProtocolRouter.
    let recorded = invocations.lock().unwrap();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].conversation_id, "devin:test-session");
    assert_eq!(recorded[0].request.model.model_id, model.model_hash);
    assert_eq!(
        recorded[0].request.model.reasoning.effort.as_deref(),
        Some("high")
    );
    assert_eq!(recorded[0].request.prompt.instructions, "You are Devin.");
    assert_eq!(recorded[0].request.prompt.tools.len(), 1);
    assert_eq!(recorded[0].request.history.len(), 1);
    assert_eq!(recorded[0].request.history[0].role, Role::User);
    assert!(matches!(
        &recorded[0].request.history[0].content,
        ProjectedContent::Parts(_)
    ));
}
