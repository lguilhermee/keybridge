//! Exercises discovery through the real provider worker and resource persistence.
use super::*;
use crate::provider::state::{ResourceState, ResourceStateInput};

#[tokio::test]
#[ignore = "requires DENO_BIN pointing to a Deno executable"]
async fn discovery_persists_refreshes_and_merges_usable_accounts() {
    let executable = std::path::PathBuf::from(std::env::var_os("DENO_BIN").expect("set DENO_BIN"));
    let directory = tempfile::tempdir().unwrap();
    let providers = directory.path().join("providers");
    let provider = providers.join("fixture");
    std::fs::create_dir_all(&provider).unwrap();
    std::fs::write(provider.join("icon.svg"), "<svg/>").unwrap();
    std::fs::write(
        provider.join("provider.json"),
        r#"{"apiVersion":1,"id":"test.discovery","name":"Discovery","version":"1.0.0","icon":"icon.svg","entry":"index.ts"}"#,
    ).unwrap();
    std::fs::write(
        provider.join("index.ts"),
        r#"
import { defineProvider } from "cursor-byok:provider";
defineProvider({
  resources: [{
    type: "account", displayName: "Account", present: () => ({ displayName: "Account" }),
    refresh: async (resource) => {
      const data = resource.privateData;
      if (data.mode === "transient") throw new Error("Usage endpoint unavailable");
      if (data.mode === "invalid") return { state: { status: "invalid" } };
      if (data.mode === "cooling") return { state: { status: "cooling" } };
      return { privateData: { ...data, token: "fresh" }, state: { status: "ready" } };
    },
  }],
  channels: [{
    id: "chat", displayName: "Chat", brand: "test", resourceType: "account",
    invoke: async () => ({ status: "completed" }),
    models: { list: async ({ resource }) => {
      const data = resource.privateData;
      if (data.mode === "refresh" && data.token !== "fresh") throw new Error("Stale credentials");
      if (data.mode === "malformed") return [{ id: "leaked-partial", displayName: "Partial" }, {}];
      return data.models.map(id => ({ id, displayName: id }));
    } },
  }],
});
"#,
    )
    .unwrap();
    let catalog = ProviderCatalog::for_test(&providers).unwrap();
    let definition = catalog
        .loader()
        .load(&executable, &provider, &provider.join("index.ts"))
        .await
        .unwrap();
    let entry = ProviderEntry {
        directory: provider.clone(),
        entry: provider.join("index.ts"),
        manifest: serde_json::from_slice(&std::fs::read(provider.join("provider.json")).unwrap())
            .unwrap(),
        definition,
        icon: String::new(),
        source_hash: "fixture".into(),
    };
    let store = Store::connect(&format!(
        "sqlite://{}",
        directory.path().join("test.db").display()
    ))
    .await
    .unwrap();
    let state = ProviderStateStore::new(
        ProviderDataStore::for_test(directory.path().join("data")).unwrap(),
    );
    let registry = ProviderRegistry {
        inner: Arc::new(RegistryInner {
            runtime: ProviderRuntime::for_test(directory.path().join("runtime")).unwrap(),
            catalog,
            state: state.clone(),
            headroom: crate::headroom::HeadroomRuntime::new(
                store.clone(),
                crate::network::NetworkClients::new(store.clone()),
            ),
            clients: crate::network::NetworkClients::new(store),
            entries: RwLock::new(Some(vec![entry.clone()])),
            workers: Mutex::new(HashMap::new()),
            oauth_sessions: Mutex::new(HashMap::new()),
            catalog_refreshes: Mutex::new(HashSet::new()),
            resource_scoped_refusals: Mutex::new(HashMap::new()),
        }),
    };
    let drafts = [
        ("refresh", vec!["shared", "only-fresh"]),
        ("transient", vec!["shared", "only-transient"]),
        ("invalid", vec!["invalid-leak"]),
        ("malformed", vec![]),
    ]
    .into_iter()
    .map(|(mode, models)| ResourceDraft {
        key: mode.into(),
        private_data: serde_json::json!({ "mode": mode, "token": "old", "models": models }),
        state: None,
    })
    .collect();
    state
        .upsert_resources("test.discovery", "account", drafts)
        .await
        .unwrap();
    let channel = &entry.definition.channels[0];
    assert_eq!(
        registry
            .sync_channel_models(&entry, &executable, channel)
            .await
            .unwrap(),
        3
    );
    let models = state.models("test.discovery", "chat").await.unwrap();
    let mut ids = models
        .iter()
        .map(|model| model.id.as_str())
        .collect::<Vec<_>>();
    ids.sort_unstable();
    assert_eq!(ids, ["only-fresh", "only-transient", "shared"]);
    let shared = models.iter().find(|model| model.id == "shared").unwrap();
    assert_eq!(shared.resource_models.len(), 2);
    let fresh_only = models
        .iter()
        .find(|model| model.id == "only-fresh")
        .unwrap();
    assert_eq!(fresh_only.resource_models.len(), 1);
    let records = state.resources("test.discovery", "account").await.unwrap();
    let fresh = records
        .iter()
        .find(|record| record.key == "refresh")
        .unwrap();
    assert_eq!(fresh.private_data["token"], "fresh");
    let invalid = records
        .iter()
        .find(|record| record.key == "invalid")
        .unwrap();
    assert!(matches!(invalid.state, ResourceState::Invalid { .. }));
    for record in records {
        state
            .remove_resource("test.discovery", "account", &record.id)
            .await
            .unwrap();
    }
    state
        .upsert_resources(
            "test.discovery",
            "account",
            vec![ResourceDraft {
                key: "cooling".into(),
                private_data: serde_json::json!({ "mode": "cooling", "models": ["cooldown"] }),
                state: Some(ResourceStateInput::Cooling {
                    retry_at_ms: None,
                    message: None,
                }),
            }],
        )
        .await
        .unwrap();
    assert_eq!(
        registry
            .sync_channel_models(&entry, &executable, channel)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        state.models("test.discovery", "chat").await.unwrap()[0].id,
        "cooldown"
    );
    registry.remove("test.discovery").await.unwrap();
    drop(registry);
    drop(state);
}

#[tokio::test]
#[ignore = "requires DENO_BIN pointing to a Deno executable"]
async fn resource_scoped_refusal_switches_accounts_and_remembers_conversation() {
    use crate::{
        model::{ModelRequest, ModelSpec, NewLlmCall, PromptSpec, ProtocolType},
        protocol::FinishReason,
    };
    use futures_util::StreamExt;

    let executable = std::path::PathBuf::from(std::env::var_os("DENO_BIN").expect("set DENO_BIN"));
    let runtime_root = executable
        .ancestors()
        .nth(4)
        .map(std::path::Path::to_path_buf)
        .expect("DENO_BIN should live under a provider runtime root");
    let directory = tempfile::tempdir().unwrap();
    let providers = directory.path().join("providers");
    let provider = providers.join("fixture");
    std::fs::create_dir_all(&provider).unwrap();
    std::fs::write(provider.join("icon.svg"), "<svg/>").unwrap();
    std::fs::write(
        provider.join("provider.json"),
        r#"{"apiVersion":1,"id":"test.refusal","name":"Refusal","version":"1.0.0","icon":"icon.svg","entry":"index.ts"}"#,
    )
    .unwrap();
    std::fs::write(
        provider.join("index.ts"),
        r#"
import { defineProvider } from "cursor-byok:provider";
defineProvider({
  resources: [{
    type: "account", displayName: "Account", present: () => ({ displayName: "Account" }),
  }],
  channels: [{
    id: "chat", displayName: "Chat", brand: "test", resourceType: "account",
    models: { list: async () => [{ id: "opus", displayName: "Opus" }] },
    invoke: async ({ resource }, output) => {
      const tier = resource?.privateData?.tier;
      if (tier === "unverified") {
        output.emit({
          type: "usage",
          usage: {
            inputTokens: 2,
            outputTokens: 0,
            totalTokens: 200002,
            cacheReadTokens: 0,
            cacheWriteTokens: 200000,
            reasoningTokens: null,
          },
        });
        output.emit({
          type: "done",
          reason: "refusal",
          category: "cyber",
          explanation: "Cyber safeguards flagged this message.",
          resourceScoped: true,
        });
        return { status: "completed" };
      }
      output.emit({ type: "text-start" });
      output.emit({ type: "text-delta", text: `ok-from-${tier}` });
      output.emit({ type: "text-end" });
      output.emit({
        type: "usage",
        usage: {
          inputTokens: 5,
          outputTokens: 3,
          totalTokens: 8,
          cacheReadTokens: 0,
          cacheWriteTokens: 0,
          reasoningTokens: null,
        },
      });
      output.emit({ type: "done", reason: "stop" });
      return { status: "completed" };
    },
  }],
});
"#,
    )
    .unwrap();
    let catalog = ProviderCatalog::for_test(&providers).unwrap();
    let definition = catalog
        .loader()
        .load(&executable, &provider, &provider.join("index.ts"))
        .await
        .unwrap();
    let entry = ProviderEntry {
        directory: provider.clone(),
        entry: provider.join("index.ts"),
        manifest: serde_json::from_slice(&std::fs::read(provider.join("provider.json")).unwrap())
            .unwrap(),
        definition,
        icon: String::new(),
        source_hash: "fixture".into(),
    };
    let store = Store::connect(&format!(
        "sqlite://{}",
        directory.path().join("test.db").display()
    ))
    .await
    .unwrap();
    let state = ProviderStateStore::new(
        ProviderDataStore::for_test(directory.path().join("data")).unwrap(),
    );
    let registry = ProviderRegistry {
        inner: Arc::new(RegistryInner {
            runtime: ProviderRuntime::for_test(runtime_root).unwrap(),
            catalog,
            state: state.clone(),
            headroom: crate::headroom::HeadroomRuntime::new(
                store.clone(),
                crate::network::NetworkClients::new(store.clone()),
            ),
            clients: crate::network::NetworkClients::new(store.clone()),
            entries: RwLock::new(Some(vec![entry.clone()])),
            workers: Mutex::new(HashMap::new()),
            oauth_sessions: Mutex::new(HashMap::new()),
            catalog_refreshes: Mutex::new(HashSet::new()),
            resource_scoped_refusals: Mutex::new(HashMap::new()),
        }),
    };
    state
        .upsert_resources(
            "test.refusal",
            "account",
            vec![
                ResourceDraft {
                    key: "sub".into(),
                    private_data: serde_json::json!({ "tier": "unverified" }),
                    state: None,
                },
                ResourceDraft {
                    key: "console".into(),
                    private_data: serde_json::json!({ "tier": "defense" }),
                    state: None,
                },
            ],
        )
        .await
        .unwrap();
    let channel = &entry.definition.channels[0];
    registry
        .sync_channel_models(&entry, &executable, channel)
        .await
        .unwrap();

    let call = |call_id: &str, conv: &str| ModelInvocation {
        call_id: call_id.into(),
        run_id: "run-1".into(),
        conversation_id: conv.into(),
        provider_call_index: 0,
        request: ModelRequest {
            prompt: PromptSpec {
                instructions: String::new(),
                tools: Vec::new(),
            },
            model: ModelSpec::new("provider:test.refusal/chat/opus"),
            history: Vec::new(),
        },
    };
    let run_stream = |invocation: ModelInvocation, store: Store, registry: ProviderRegistry| async move {
        let recorder = CallRecorder::start(
            store,
            NewLlmCall {
                call_id: invocation.call_id.clone(),
                run_id: invocation.run_id.clone(),
                conversation_id: invocation.conversation_id.clone(),
                provider_call_index: 0,
                model_hash: "provider:test.refusal/chat/opus".into(),
                protocol_type: ProtocolType::Provider,
                endpoint_url: "provider://test.refusal/chat".into(),
                model_id: "opus".into(),
                display_name: "Opus".into(),
                reasoning_effort: None,
                fast: false,
                message_count: 1,
                tool_count: 0,
                detailed: false,
            },
        )
        .await
        .unwrap();
        let mut stream = registry.stream_model(invocation, CancellationToken::new(), recorder);
        let mut events = Vec::new();
        while let Some(item) = stream.next().await {
            events.push(item.unwrap());
        }
        events
    };

    // Turn 1: unverified account refuses with resourceScoped=true; host drops its usage/refusal
    // and transparently succeeds on the defense account.
    let events = run_stream(call("call-1", "conv-sec"), store.clone(), registry.clone()).await;
    assert!(events
        .iter()
        .any(|e| matches!(e, ModelEvent::TextDelta(t) if t == "ok-from-defense")));
    assert!(events
        .iter()
        .any(|e| matches!(e, ModelEvent::Done(FinishReason::Stop))));
    assert!(!events
        .iter()
        .any(|e| matches!(e, ModelEvent::Done(FinishReason::Refusal(_)))));
    let usages: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            ModelEvent::Usage(u) => Some(u),
            _ => None,
        })
        .collect();
    assert_eq!(usages.len(), 1);
    assert_eq!(usages[0].output_tokens, Some(3));

    // Unverified account is recorded for conv-sec (so Turn 2 goes straight to defense).
    let refused = registry
        .conversation_refused_resources("test.refusal", "conv-sec")
        .await;
    assert_eq!(refused.len(), 1);
    assert!(registry
        .conversation_refused_resources("test.refusal", "conv-normal")
        .await
        .is_empty());

    // When the unverified account is the ONLY ready account, its refusal is emitted normally.
    let console_id = state
        .resources("test.refusal", "account")
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.key == "console")
        .unwrap()
        .id;
    state
        .remove_resource("test.refusal", "account", &console_id)
        .await
        .unwrap();
    let single_events = run_stream(call("call-2", "conv-only"), store, registry.clone()).await;
    assert!(single_events
        .iter()
        .any(|e| matches!(e, ModelEvent::Done(FinishReason::Refusal(_)))));

    registry.remove("test.refusal").await.unwrap();
}
