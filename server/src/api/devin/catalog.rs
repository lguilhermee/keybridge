//! Maps Keybridge configured models into Devin's `GetCliModelConfigsResponse` catalog
//! and resolves incoming Devin model UIDs back to Keybridge models and reasoning effort.
use crate::api::byok::{split_effort_variant, PublicModel};

use super::proto::{
    ClientModelConfig, DefaultOverrideModelConfig, GetCliModelConfigsResponse, ModelFamilyMetadata,
    ModelFamilyMetadataEntry, ModelFamilyMetadataValue, ModelInfo, ModelOrAlias,
    API_PROVIDER_ANTHROPIC, API_PROVIDER_GOOGLE_GEMINI, API_PROVIDER_OPENAI,
    API_PROVIDER_OPENAI_COMPATIBLE_EXTERNAL, API_PROVIDER_XAI, CONTROL_TYPE_SELECT,
    MODEL_PROVIDER_ANTHROPIC, MODEL_PROVIDER_DEEPSEEK, MODEL_PROVIDER_GOOGLE,
    MODEL_PROVIDER_MINIMAX, MODEL_PROVIDER_MOONSHOT, MODEL_PROVIDER_OPENAI, MODEL_PROVIDER_QWEN,
    MODEL_PROVIDER_XAI, MODEL_PROVIDER_ZAI, MODEL_TYPE_CHAT,
};

const DEFAULT_CONTEXT_WINDOW: i32 = 200_000;
const DEFAULT_MAX_OUTPUT_TOKENS: i32 = 16_384;

pub(super) fn build_model_configs(models: &[PublicModel]) -> GetCliModelConfigsResponse {
    let mut configs = Vec::new();
    let mut default_uid: Option<String> = None;

    for model in models {
        let efforts = normalized_efforts(&model.options.efforts);
        let (provider, api_provider) = infer_providers(model);
        let max_tokens = clamp_i32(model.context_window, DEFAULT_CONTEXT_WINDOW);
        let max_output_tokens = clamp_i32(model.max_output_tokens, DEFAULT_MAX_OUTPUT_TOKENS);
        let family_label = model.labeled_display_name();

        if efforts.is_empty() {
            let uid = model.public_id.clone();
            if default_uid.is_none() {
                default_uid = Some(uid.clone());
            }
            configs.push(build_single_config(
                model,
                uid,
                family_label,
                provider,
                api_provider,
                max_tokens,
                max_output_tokens,
                None,
                true,
            ));
            continue;
        }

        let default_effort =
            choose_default_effort(&efforts, model.options.default_effort.as_deref());
        for (order, effort) in efforts.iter().enumerate() {
            let uid = format!("{}@{effort}", model.public_id);
            let is_default = *effort == default_effort;
            if is_default && default_uid.is_none() {
                default_uid = Some(uid.clone());
            }
            let effort_title = title_case_effort(effort);
            let label = format!("{family_label} {effort_title}");
            let family_meta = ModelFamilyMetadata {
                model_family_label: family_label.clone(),
                entries: vec![ModelFamilyMetadataEntry {
                    key: "Reasoning Effort".into(),
                    value: Some(ModelFamilyMetadataValue {
                        order: order as i32,
                        name: effort_title.into(),
                        control_type: CONTROL_TYPE_SELECT,
                    }),
                }],
                is_default_model_in_family: is_default,
            };
            configs.push(build_single_config(
                model,
                uid,
                label,
                provider,
                api_provider,
                max_tokens,
                max_output_tokens,
                Some(family_meta),
                is_default,
            ));
        }
    }

    let default_uid = default_uid.unwrap_or_default();
    let default_override = (!default_uid.is_empty()).then(|| DefaultOverrideModelConfig {
        version_id: "1".into(),
        model_uid: default_uid.clone(),
    });

    GetCliModelConfigsResponse {
        client_model_configs: configs,
        default_override_model_config: default_override,
        subagent_default_model_uid: default_uid,
    }
}

pub(super) fn default_model_uid(models: &[PublicModel]) -> String {
    let Some(first) = models.first() else {
        return String::new();
    };
    let efforts = normalized_efforts(&first.options.efforts);
    if efforts.is_empty() {
        first.public_id.clone()
    } else {
        let effort = choose_default_effort(&efforts, first.options.default_effort.as_deref());
        format!("{}@{effort}", first.public_id)
    }
}

/// Resolves an incoming Devin `chat_model_uid` (or `chat_model_name`) to a configured
/// Keybridge model and optional reasoning effort override.
pub(super) fn resolve_model<'a>(
    models: &'a [PublicModel],
    requested: &str,
) -> Option<(&'a PublicModel, Option<&'static str>)> {
    let trimmed = requested.trim();
    if trimmed.is_empty() {
        return models.first().map(|model| (model, None));
    }
    if let Some(model) = models.iter().find(|model| model.public_id == trimmed) {
        return Some((model, None));
    }
    if let Some((base, effort)) = split_effort_variant(trimmed) {
        if let Some(model) = models.iter().find(|model| model.public_id == base) {
            return Some((model, Some(effort)));
        }
    }
    // Case-insensitive match on public_id or display_name for CLI fuzzy names.
    if let Some(model) = models.iter().find(|model| {
        model.public_id.eq_ignore_ascii_case(trimmed)
            || model.display_name.eq_ignore_ascii_case(trimmed)
    }) {
        return Some((model, None));
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn build_single_config(
    model: &PublicModel,
    uid: String,
    label: String,
    provider: i32,
    api_provider: i32,
    max_tokens: i32,
    max_output_tokens: i32,
    model_family_metadata: Option<ModelFamilyMetadata>,
    is_default_model_in_family: bool,
) -> ClientModelConfig {
    let mut aliases = Vec::new();
    if is_default_model_in_family {
        aliases.push(model.display_name.clone());
        if let Some((_, short)) = model.public_id.rsplit_once('/') {
            if !short.is_empty() && short != model.display_name {
                aliases.push(short.to_owned());
            }
        }
    }
    ClientModelConfig {
        label,
        model_or_alias: Some(ModelOrAlias {
            model_uid: uid.clone(),
        }),
        disabled: false,
        supports_images: model.images,
        provider,
        api_provider,
        max_tokens,
        model_uid: uid.clone(),
        model_info: Some(ModelInfo {
            model_type: MODEL_TYPE_CHAT,
            max_tokens,
            api_provider,
            model_name: uid.clone(),
            supports_context: true,
            chat_model_name: uid.clone(),
            max_output_tokens,
            model_uid: uid,
            harness_uids: Vec::new(),
            model_family_uid: model.public_id.clone(),
            is_model_router: false,
            aliases,
        }),
        description: Some(model.provider_name.clone()),
        model_family_metadata,
        is_default_model_in_family,
    }
}

fn normalized_efforts(efforts: &[String]) -> Vec<&'static str> {
    let mut out = Vec::new();
    for effort in efforts {
        let canonical = match effort.trim().to_ascii_lowercase().as_str() {
            "low" => "low",
            "medium" => "medium",
            "high" => "high",
            "xhigh" => "xhigh",
            "max" => "max",
            _ => continue,
        };
        if !out.contains(&canonical) {
            out.push(canonical);
        }
    }
    out
}

fn choose_default_effort<'a>(efforts: &[&'a str], configured_default: Option<&str>) -> &'a str {
    if let Some(default) = configured_default {
        if let Some(&matched) = efforts
            .iter()
            .find(|effort| effort.eq_ignore_ascii_case(default))
        {
            return matched;
        }
    }
    for preferred in ["medium", "high", "low"] {
        if let Some(&matched) = efforts.iter().find(|effort| **effort == preferred) {
            return matched;
        }
    }
    efforts[0]
}

fn title_case_effort(effort: &str) -> &'static str {
    match effort {
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "XHigh",
        "max" => "Max",
        _ => "Medium",
    }
}

fn clamp_i32(value: Option<u64>, default: i32) -> i32 {
    match value {
        Some(v) if v > 0 => i32::try_from(v).unwrap_or(i32::MAX),
        _ => default,
    }
}

fn infer_providers(model: &PublicModel) -> (i32, i32) {
    let haystack = format!(
        "{} {} {}",
        model.provider_name, model.public_id, model.display_name
    )
    .to_ascii_lowercase();
    if haystack.contains("claude") || haystack.contains("anthropic") {
        (MODEL_PROVIDER_ANTHROPIC, API_PROVIDER_ANTHROPIC)
    } else if haystack.contains("gemini")
        || haystack.contains("google")
        || haystack.contains("antigravity")
    {
        (MODEL_PROVIDER_GOOGLE, API_PROVIDER_GOOGLE_GEMINI)
    } else if haystack.contains("grok") || haystack.contains("xai") || haystack.contains("x.ai") {
        (MODEL_PROVIDER_XAI, API_PROVIDER_XAI)
    } else if haystack.contains("deepseek") {
        (
            MODEL_PROVIDER_DEEPSEEK,
            API_PROVIDER_OPENAI_COMPATIBLE_EXTERNAL,
        )
    } else if haystack.contains("kimi") || haystack.contains("moonshot") {
        (
            MODEL_PROVIDER_MOONSHOT,
            API_PROVIDER_OPENAI_COMPATIBLE_EXTERNAL,
        )
    } else if haystack.contains("qwen") {
        (MODEL_PROVIDER_QWEN, API_PROVIDER_OPENAI_COMPATIBLE_EXTERNAL)
    } else if haystack.contains("glm") || haystack.contains("zhipu") || haystack.contains("zai") {
        (MODEL_PROVIDER_ZAI, API_PROVIDER_OPENAI_COMPATIBLE_EXTERNAL)
    } else if haystack.contains("minimax") {
        (
            MODEL_PROVIDER_MINIMAX,
            API_PROVIDER_OPENAI_COMPATIBLE_EXTERNAL,
        )
    } else {
        (MODEL_PROVIDER_OPENAI, API_PROVIDER_OPENAI)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::ModelOptions;

    fn sample_model(id: &str, name: &str, provider: &str, efforts: &[&str]) -> PublicModel {
        PublicModel {
            public_id: id.into(),
            internal_id: format!("internal:{id}"),
            provider_name: provider.into(),
            display_name: name.into(),
            context_window: Some(200_000),
            max_output_tokens: Some(32_000),
            images: true,
            options: ModelOptions {
                efforts: efforts.iter().map(|e| (*e).into()).collect(),
                default_effort: efforts.first().map(|e| (*e).into()),
                fast: false,
            },
        }
    }

    #[test]
    fn groups_effort_variants_into_native_model_family_metadata() {
        let models = vec![
            sample_model(
                "openai/gpt-5",
                "GPT-5",
                "OpenAI",
                &["low", "medium", "high"],
            ),
            sample_model("anthropic/claude-opus", "Claude Opus", "Anthropic", &[]),
        ];
        let response = build_model_configs(&models);
        assert_eq!(response.client_model_configs.len(), 4);
        assert_eq!(response.subagent_default_model_uid, "openai/gpt-5@low");
        let first = &response.client_model_configs[0];
        assert_eq!(first.model_uid, "openai/gpt-5@low");
        assert!(first.is_default_model_in_family);
        let family = first.model_family_metadata.as_ref().unwrap();
        assert_eq!(family.model_family_label, "[OpenAI] GPT-5");
        assert_eq!(family.entries[0].key, "Reasoning Effort");
        assert_eq!(family.entries[0].value.as_ref().unwrap().name, "Low");
    }

    #[test]
    fn resolves_base_and_effort_variant_uids() {
        let models = vec![sample_model(
            "anthropic/claude-opus",
            "Claude Opus",
            "Anthropic",
            &["medium", "high"],
        )];
        let (found, effort) = resolve_model(&models, "anthropic/claude-opus@high").unwrap();
        assert_eq!(found.public_id, "anthropic/claude-opus");
        assert_eq!(effort, Some("high"));

        let (found_plain, effort_plain) = resolve_model(&models, "anthropic/claude-opus").unwrap();
        assert_eq!(found_plain.public_id, "anthropic/claude-opus");
        assert_eq!(effort_plain, None);
    }
}
