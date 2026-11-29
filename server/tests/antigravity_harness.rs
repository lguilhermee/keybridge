#[path = "support/fixtures.rs"]
mod fixtures;

use std::{fs, path::Path};

use cursor_server::{
    headroom::HeadroomRuntime,
    local_app::AntigravityHarness,
    model::{ModelConfigInput, ModelType, OPENAI_CHAT_ENDPOINT},
    network::NetworkClients,
    provider::{ProviderRegistry, ProviderRuntime},
    store::Store,
};
use serde_json::{json, Value};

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
        context_window_tokens: Some(1_000_000),
        max_completion_tokens: Some(128_000),
        anthropic_max_tokens: None,
        anthropic_thinking_effort: None,
        thinking_budget_tokens: None,
    }
}

fn harness(store: &Store, path: &Path) -> AntigravityHarness {
    let providers = ProviderRegistry::managed(
        store.clone(),
        ProviderRuntime::managed().unwrap(),
        "0.1.0".into(),
        HeadroomRuntime::new(store.clone(), NetworkClients::new(store.clone())),
    )
    .unwrap();
    AntigravityHarness::new(store.clone(), providers, path.to_owned())
}

fn read(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

#[tokio::test]
async fn connects_and_restores_antigravity_config_preserving_swarm_and_user_settings() {
    let (directory, store) = fixtures::temp_store().await;
    let opus = store
        .create_model(&model_input("claude-opus-5-5", "Opus 5.5", 0))
        .await
        .unwrap();
    store
        .create_model(&model_input("gemini-4-flash", "Gemini Flash", 1))
        .await
        .unwrap();
    let path = directory
        .path()
        .join("gemini")
        .join("config")
        .join("config.json");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let original = json!({
        "plugins": {
            "swarm": { "enabled": true }
        },
        "sidecars": {
            "swarm/swarm_board": {
                "projectId": "proj-1",
                "resolvedPermissions": {},
                "schemaVersion": 1
            }
        },
        "userSettings": {
            "permissionGrantsV2Migrated": true,
            "remoteControlHostname": "devbox"
        }
    });
    fs::write(&path, serde_json::to_string_pretty(&original).unwrap()).unwrap();

    let harness = harness(&store, &path);
    harness.set_backend_addr("127.0.0.1:4321".parse().unwrap());
    let status = serde_json::to_value(harness.set_enabled(true).await.unwrap()).unwrap();
    assert_eq!(status["integration"], "enabled");
    let configured = status["configured_models"].as_u64().unwrap();
    assert!(configured >= 2);
    let offered = status["offered_models"].as_u64().unwrap();
    assert!(offered >= 2);
    let used_slots = status["used_slots"].as_u64().unwrap();
    assert!((8..=32).contains(&used_slots));
    assert_eq!(status["max_models"], 32);
    assert_eq!(status["selected_models"], json!([]));
    assert_eq!(status["model"], "work/claude-opus-5-5@medium");

    let connected = read(&path);
    assert_eq!(connected["plugins"], original["plugins"]);
    assert_eq!(connected["sidecars"], original["sidecars"]);
    assert_eq!(connected["userSettings"], original["userSettings"]);
    assert_eq!(connected["gateway"]["enabled"], true);
    assert_eq!(connected["gateway"]["url"], "http://127.0.0.1:4321/byok/v1");
    assert_eq!(connected["gateway"]["wireProtocol"], "openai");
    assert_eq!(connected["gateway"]["routeWebFetch"], true);
    let api = store.external_api_settings().await.unwrap();
    assert_eq!(connected["gateway"]["apiKey"], api.api_key);
    assert_eq!(
        connected["models"]["defaultModelId"],
        "work/claude-opus-5-5@medium"
    );
    assert_eq!(
        connected["models"]["tiers"]["pro"][0],
        "work/claude-opus-5-5@high"
    );
    assert_eq!(
        connected["models"]["tiers"]["flash"][0],
        "work/gemini-4-flash@medium"
    );
    assert_eq!(connected["models"]["list"][0]["supportsThinking"], true);
    assert_eq!(
        connected["models"]["list"][0]["supportsThoughtCirculation"],
        true
    );

    // Explicit model selection keeps all 5 effort levels including `@max`.
    let selected = serde_json::to_value(
        harness
            .set_models(vec![opus.model_hash.clone()])
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(selected["offered_models"], 1);
    assert_eq!(selected["used_slots"], 5);
    assert_eq!(selected["selected_models"], json!([opus.model_hash]));
    let selected_ids: Vec<String> = read(&path)["models"]["list"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["modelId"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        selected_ids,
        vec![
            "work/claude-opus-5-5@low",
            "work/claude-opus-5-5@medium",
            "work/claude-opus-5-5@high",
            "work/claude-opus-5-5@xhigh",
            "work/claude-opus-5-5@max",
        ]
    );
    harness.set_models(vec![]).await.unwrap();

    harness.release().await.unwrap();
    assert_eq!(read(&path), original);
    assert_eq!(
        serde_json::to_value(harness.status().await.unwrap()).unwrap()["integration"],
        "degraded"
    );

    harness.set_backend_addr("127.0.0.1:5000".parse().unwrap());
    harness.refresh().await;
    assert_eq!(
        read(&path)["gateway"]["url"],
        "http://127.0.0.1:5000/byok/v1"
    );

    harness.set_enabled(false).await.unwrap();
    assert_eq!(read(&path), original);
}

#[tokio::test]
async fn malformed_antigravity_config_is_not_overwritten() {
    let (directory, store) = fixtures::temp_store().await;
    store
        .create_model(&model_input("gpt-5", "GPT 5", 0))
        .await
        .unwrap();
    let path = directory.path().join("config.json");
    fs::write(&path, "{ invalid").unwrap();
    let harness = harness(&store, &path);
    harness.set_backend_addr("127.0.0.1:4321".parse().unwrap());
    assert!(harness.set_enabled(true).await.is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "{ invalid");
}
