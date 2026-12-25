//! Builds the model catalog file that makes Keybridge models selectable in Codex.
use serde_json::{json, Value};

use crate::{api::byok::PublicModel, provider::ModelOptions};

/// The instructions Codex gives to models it has no built-in profile for, taken from
/// openai/codex `codex-rs/models-manager/prompt.md` (Apache-2.0). Codex refuses a
/// catalog entry without instructions, so every Keybridge model carries these.
const BASE_INSTRUCTIONS: &str = include_str!("base_instructions.md");

/// Used when a model does not declare its context window. Codex compacts a thread as
/// it approaches this size, so a conservative value avoids overflowing the model.
const DEFAULT_CONTEXT_WINDOW: u64 = 200_000;

/// Upper bound exposed in `max_context_window` when a manual model does not declare one,
/// so Codex Settings / `model_context_window` in `config.toml` can still raise the limit.
const MAX_UNSPECIFIED_CONTEXT_WINDOW: u64 = 1_000_000;

/// One catalog entry per model, matching the fields Codex `ModelInfo` expects so MCP
/// tools stay deferred behind `tool_search`, context limits are configurable, and token
/// truncation + reasoning summaries work properly.
pub(super) fn render(models: &[PublicModel]) -> Value {
    let entries = models
        .iter()
        .enumerate()
        .map(|(index, model)| {
            let provider = model.provider_name.trim();
            let description = if provider.is_empty() {
                "Keybridge".to_owned()
            } else {
                format!("Keybridge · {provider}")
            };
            let context_window = model.context_window.unwrap_or(DEFAULT_CONTEXT_WINDOW);
            let max_context_window = model
                .context_window
                .unwrap_or(MAX_UNSPECIFIED_CONTEXT_WINDOW)
                .max(context_window);
            let mut entry = json!({
                "slug": model.public_id,
                "display_name": model.labeled_display_name(),
                "description": description,
                "shell_type": "unified_exec",
                "visibility": "list",
                "supported_in_api": true,
                "priority": index,
                "availability_nux": null,
                "upgrade": null,
                "base_instructions": BASE_INSTRUCTIONS,
                "prefer_websockets": false,
                "use_responses_lite": false,
                "supports_parallel_tool_calls": true,
                "support_verbosity": false,
                "default_verbosity": null,
                "default_service_tier": null,
                "apply_patch_tool_type": null,
                "web_search_tool_type": if model.images {
                    "text_and_image"
                } else {
                    "text"
                },
                "truncation_policy": {"mode": "tokens", "limit": 10_000},
                "supports_image_detail_original": model.images,
                "context_window": context_window,
                "max_context_window": max_context_window,
                "auto_compact_token_limit": null,
                "effective_context_window_percent": 95,
                "supports_search_tool": true,
                "supports_experimental_context": false,
                "experimental_supported_tools": [],
                "input_modalities": if model.images {
                    json!(["text", "image"])
                } else {
                    json!(["text"])
                },
            });
            apply_options(&mut entry, &model.options);
            entry
        })
        .collect::<Vec<_>>();
    json!({ "models": entries })
}

/// Effort levels and Fast tier Codex shows in its picker. Codex sends the chosen effort as
/// `reasoning.effort` and Fast as `service_tier: "priority"`, which the external API maps back.
fn apply_options(entry: &mut Value, options: &ModelOptions) {
    let levels = options
        .efforts
        .iter()
        .map(|effort| json!({"effort": effort, "description": effort}))
        .collect::<Vec<_>>();
    let supports_reasoning = !levels.is_empty();
    entry["supported_reasoning_levels"] = Value::Array(levels);
    entry["supports_reasoning_effort_updates"] = json!(supports_reasoning);
    if supports_reasoning {
        entry["supports_reasoning_summaries"] = json!(true);
        entry["supports_reasoning_summary_parameter"] = json!(true);
        entry["default_reasoning_summary"] = json!("auto");
    }
    if let Some(effort) = options.preselected_effort() {
        entry["default_reasoning_level"] = json!(effort);
    }
    if options.fast {
        entry["additional_speed_tiers"] = json!(["fast"]);
        entry["service_tiers"] = json!([{
            "id": "priority",
            "name": "Fast",
            "description": "Faster responses, higher usage",
        }]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_model_is_listed_in_order_with_provider_prefix_and_instructions() {
        let models = [
            PublicModel {
                public_id: "work/model-a".into(),
                internal_id: "hash-a".into(),
                provider_name: "Work".into(),
                display_name: "Model A".into(),
                context_window: Some(1_000_000),
                max_output_tokens: Some(128_000),
                images: false,
                options: ModelOptions::manual(),
            },
            PublicModel {
                public_id: "provider:x:y/model-b".into(),
                internal_id: "provider:x/y/model-b".into(),
                provider_name: "Codex".into(),
                display_name: "Model B".into(),
                context_window: None,
                max_output_tokens: None,
                images: true,
                options: ModelOptions::default(),
            },
        ];
        let catalog = render(&models);
        let entries = catalog["models"].as_array().unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0]["slug"], "work/model-a");
        assert_eq!(entries[0]["display_name"], "[Work] Model A");
        assert_eq!(entries[0]["description"], "Keybridge · Work");
        assert_eq!(entries[0]["priority"], 0);
        assert_eq!(entries[0]["context_window"], 1_000_000);
        assert_eq!(entries[0]["max_context_window"], 1_000_000);
        assert_eq!(entries[0]["effective_context_window_percent"], 95);
        assert_eq!(entries[0]["supports_search_tool"], true);
        assert_eq!(entries[0]["prefer_websockets"], false);
        assert_eq!(entries[0]["use_responses_lite"], false);
        assert_eq!(entries[0]["supports_parallel_tool_calls"], true);
        assert_eq!(entries[0]["supports_reasoning_effort_updates"], true);
        assert_eq!(entries[0]["web_search_tool_type"], "text");
        assert_eq!(entries[0]["supports_reasoning_summaries"], true);
        assert_eq!(entries[0]["default_reasoning_summary"], "auto");
        assert_eq!(
            entries[0]["truncation_policy"],
            json!({"mode": "tokens", "limit": 10_000})
        );
        assert_eq!(entries[0]["input_modalities"], json!(["text"]));
        assert_eq!(entries[1]["slug"], "provider:x:y/model-b");
        assert_eq!(entries[1]["display_name"], "[Codex] Model B");
        assert_eq!(entries[1]["description"], "Keybridge · Codex");
        assert_eq!(entries[1]["priority"], 1);
        assert_eq!(entries[1]["context_window"], DEFAULT_CONTEXT_WINDOW);
        assert_eq!(
            entries[1]["max_context_window"],
            MAX_UNSPECIFIED_CONTEXT_WINDOW
        );
        assert_eq!(entries[1]["supports_search_tool"], true);
        assert_eq!(entries[1]["supports_reasoning_effort_updates"], false);
        assert_eq!(entries[1]["web_search_tool_type"], "text_and_image");
        assert_eq!(entries[1]["input_modalities"], json!(["text", "image"]));
        let levels = entries[0]["supported_reasoning_levels"].as_array().unwrap();
        assert_eq!(levels.len(), 5);
        assert_eq!(levels[3]["effort"], "xhigh");
        assert_eq!(entries[0]["default_reasoning_level"], "high");
        assert_eq!(entries[0]["service_tiers"][0]["id"], "priority");
        assert_eq!(entries[1]["supported_reasoning_levels"], json!([]));
        assert!(entries[1].get("default_reasoning_level").is_none());
        assert!(entries[1].get("service_tiers").is_none());

        for entry in entries {
            assert_eq!(entry["visibility"], "list");
            assert!(!entry["base_instructions"].as_str().unwrap().is_empty());
        }
    }
}
