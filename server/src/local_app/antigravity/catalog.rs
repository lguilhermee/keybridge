//! Builds the `models` block for Antigravity's native gateway configuration.
//!
//! Antigravity maps custom gateway models onto at most 32 reserved `Model` enum
//! placeholders (`gateway.buildResponseFromAdminModelList`). Its Hub UI groups
//! sibling entries whose `displayName` shares a base and ends in `(Low)`,
//! `(Medium)`, `(High)`, `(XHigh)`, or `(Max)` into a single model row with a
//! native Thinking Mode selector, and `/swarm` (`native_swarm`) requires unique
//! display names across all entries.
use std::collections::{HashMap, HashSet};

use serde_json::{json, Value};

use crate::api::byok::PublicModel;

/// Maximum custom gateway model entries Antigravity accepts before skipping extras
/// to avoid `Model` placeholder enum collisions.
pub(super) const MAX_GATEWAY_MODELS: usize = 32;

const DEFAULT_CONTEXT_WINDOW: u64 = 200_000;
const DEFAULT_MAX_OUTPUT_TOKENS: u64 = 65_536;

/// Canonical Antigravity UI thinking effort suffixes (`R8b` in Hub `main.js`).
const ANTIGRAVITY_EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

pub(super) struct RenderedCatalog {
    pub models_value: Value,
    pub offered_models: usize,
    pub used_slots: usize,
}

/// Renders Antigravity's `models` configuration (`list`, `defaultModelId`, `tiers`).
pub(super) fn render(
    models: &[PublicModel],
    selected_models: &[String],
    selected_default: Option<&str>,
) -> RenderedCatalog {
    let candidates = candidate_models(models, selected_models);
    let auto_mode = selected_models.is_empty();
    let mut seen_bases: HashSet<String> = HashSet::new();
    let mut entries: Vec<Value> = Vec::new();
    let mut offered_refs: Vec<(&PublicModel, Vec<(&'static str, String)>)> = Vec::new();

    let planned = allocate_efforts(&candidates, auto_mode);

    for (model, chosen_efforts) in planned {
        let base_name = unique_base_name(model, &mut seen_bases);
        let provider = model.provider_name.trim();
        let description = if provider.is_empty() {
            "Keybridge".to_owned()
        } else {
            format!("Keybridge · {provider}")
        };
        let agy_provider = antigravity_provider(model);
        let max_tokens = model.context_window.unwrap_or(DEFAULT_CONTEXT_WINDOW);
        let max_output = model.max_output_tokens.unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS);

        if chosen_efforts.len() >= 2 {
            let mut variant_ids = Vec::with_capacity(chosen_efforts.len());
            for effort in chosen_efforts {
                let variant_id = format!("{}@{effort}", model.public_id);
                let display_name = format!("{base_name} ({})", effort_label(effort));
                entries.push(json!({
                    "modelId": variant_id,
                    "displayName": display_name,
                    "description": description,
                    "provider": agy_provider,
                    "maxTokens": max_tokens,
                    "maxOutputTokens": max_output,
                    "supportsThinking": true,
                    "thinkingBudget": effort_thinking_budget(effort),
                    "supportsThoughtCirculation": true,
                    "supportsImages": model.images,
                }));
                variant_ids.push((effort, variant_id));
            }
            offered_refs.push((model, variant_ids));
        } else {
            let single_effort = chosen_efforts.first().copied();
            let supports_thinking = single_effort.is_some();
            let mut entry = json!({
                "modelId": model.public_id,
                "displayName": base_name,
                "description": description,
                "provider": agy_provider,
                "maxTokens": max_tokens,
                "maxOutputTokens": max_output,
                "supportsThinking": supports_thinking,
                "supportsThoughtCirculation": supports_thinking,
                "supportsImages": model.images,
            });
            if let Some(effort) = single_effort {
                entry["thinkingBudget"] = json!(effort_thinking_budget(effort));
            }
            entries.push(entry);
            offered_refs.push((model, vec![("", model.public_id.clone())]));
        }
    }

    let pro = ordered_tier_ids(
        &offered_refs,
        |model| !is_fast_tier(model) && !is_lite_tier(model),
        &["high", "medium", "xhigh", "max", "low", ""],
    );
    let flash = ordered_tier_ids(
        &offered_refs,
        |model| is_fast_tier(model) && !is_lite_tier(model),
        &["medium", "low", "high", ""],
    );
    let flash_lite = ordered_tier_ids(&offered_refs, is_lite_tier, &["low", "medium", ""]);

    let all_ids: HashSet<&str> = entries
        .iter()
        .filter_map(|entry| entry.get("modelId").and_then(Value::as_str))
        .collect();
    let default_model_id = selected_default
        .filter(|selected| all_ids.contains(*selected))
        .map(str::to_owned)
        .or_else(|| {
            // Prefer medium (or high) of the top pro model so Antigravity opens with a
            // thinking-enabled variant selected and the effort picker immediately visible.
            offered_refs
                .iter()
                .find(|(model, _)| !is_fast_tier(model) && !is_lite_tier(model))
                .or_else(|| offered_refs.first())
                .and_then(|(_, variants)| {
                    pick_variant(variants, &["medium", "high", "low", "xhigh", "max", ""])
                })
        })
        .or_else(|| pro.first().cloned());

    let mut out = json!({
        "list": entries,
        "tiers": {
            "pro": pro,
            "flash": flash,
            "flashLite": flash_lite,
        },
    });
    if let Some(default_id) = default_model_id {
        out["defaultModelId"] = Value::String(default_id);
    }

    let used_slots = out["list"].as_array().map_or(0, Vec::len);
    RenderedCatalog {
        models_value: out,
        offered_models: offered_refs.len(),
        used_slots,
    }
}

/// Orders candidate models: explicit user picks when configured, otherwise round-robin
/// across provider groups so no single large provider starves the 32-slot budget.
fn candidate_models<'a>(
    models: &'a [PublicModel],
    selected_models: &[String],
) -> Vec<&'a PublicModel> {
    if !selected_models.is_empty() {
        let by_internal: HashMap<&str, &PublicModel> = models
            .iter()
            .map(|model| (model.internal_id.as_str(), model))
            .collect();
        let mut chosen = Vec::new();
        let mut seen = HashSet::new();
        for id in selected_models {
            if seen.insert(id.as_str()) {
                if let Some(model) = by_internal.get(id.as_str()) {
                    chosen.push(*model);
                }
            }
        }
        if !chosen.is_empty() {
            return chosen;
        }
    }

    let mut group_order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, Vec<&PublicModel>> = HashMap::new();
    for model in models {
        let key = model.provider_name.trim().to_ascii_lowercase();
        if let Some(bucket) = groups.get_mut(&key) {
            bucket.push(model);
        } else {
            group_order.push(key.clone());
            groups.insert(key, vec![model]);
        }
    }

    let mut interleaved = Vec::with_capacity(models.len());
    let mut depth = 0usize;
    loop {
        let mut progressed = false;
        for key in &group_order {
            if let Some(model) = groups.get(key).and_then(|bucket| bucket.get(depth)) {
                interleaved.push(*model);
                progressed = true;
            }
        }
        if !progressed {
            break;
        }
        depth += 1;
    }
    interleaved
}

fn supported_efforts(model: &PublicModel, auto_mode: bool) -> Vec<&'static str> {
    let mut efforts = Vec::new();
    for canonical in ANTIGRAVITY_EFFORTS {
        if model
            .options
            .efforts
            .iter()
            .any(|effort| effort.eq_ignore_ascii_case(canonical))
        {
            efforts.push(canonical);
        }
    }
    // In auto mode, keep 4 levels (`low`/`medium`/`high`/`xhigh`) for 5-level models so
    // more providers fit into Antigravity's 32-slot placeholder budget; explicit user picks
    // retain all 5 levels including `max`.
    if auto_mode && efforts.len() > 4 {
        efforts.retain(|effort| *effort != "max");
    }
    efforts
}

/// Allocates slots across candidates so up to 32 distinct models are always exposed
/// first, then distributes remaining slots fairly to expand thinking-effort levels
/// (`Medium/High` up to `Low/Medium/High/XHigh/Max`) across multi-effort models.
fn allocate_efforts<'a>(
    candidates: &[&'a PublicModel],
    auto_mode: bool,
) -> Vec<(&'a PublicModel, Vec<&'static str>)> {
    let selected: Vec<&PublicModel> = candidates
        .iter()
        .copied()
        .take(MAX_GATEWAY_MODELS)
        .collect();
    let full: Vec<Vec<&'static str>> = selected
        .iter()
        .map(|model| supported_efforts(model, auto_mode))
        .collect();
    let mut budgets: Vec<usize> = vec![1; selected.len()];
    let mut remaining = MAX_GATEWAY_MODELS.saturating_sub(selected.len());

    while remaining > 0 {
        let mut progressed = false;
        for (index, efforts) in full.iter().enumerate() {
            if remaining == 0 {
                break;
            }
            let max_slots = efforts.len().max(1);
            if budgets[index] < max_slots {
                budgets[index] += 1;
                remaining -= 1;
                progressed = true;
            }
        }
        if !progressed {
            break;
        }
    }

    selected
        .into_iter()
        .zip(full)
        .zip(budgets)
        .map(|((model, efforts), budget)| (model, pick_efforts_for_budget(model, &efforts, budget)))
        .collect()
}

fn pick_efforts_for_budget(
    model: &PublicModel,
    efforts: &[&'static str],
    budget: usize,
) -> Vec<&'static str> {
    if efforts.is_empty() || budget >= efforts.len() {
        return efforts.to_vec();
    }
    if budget == 1 {
        let preferred = model
            .options
            .default_effort
            .as_deref()
            .and_then(|def| {
                efforts
                    .iter()
                    .copied()
                    .find(|e| e.eq_ignore_ascii_case(def))
            })
            .or_else(|| efforts.iter().copied().find(|e| *e == "medium"))
            .or_else(|| efforts.iter().copied().find(|e| *e == "high"))
            .unwrap_or(efforts[0]);
        return vec![preferred];
    }
    let priority: &[&str] = match budget {
        2 | 3 => &["medium", "high", "xhigh", "low", "max"],
        4 => &["low", "medium", "high", "xhigh", "max"],
        _ => &ANTIGRAVITY_EFFORTS,
    };
    let mut chosen: Vec<&'static str> = Vec::with_capacity(budget);
    for wanted in priority {
        if chosen.len() == budget {
            break;
        }
        if let Some(&effort) = efforts.iter().find(|e| *e == wanted) {
            chosen.push(effort);
        }
    }
    ANTIGRAVITY_EFFORTS
        .into_iter()
        .filter(|effort| chosen.contains(effort))
        .collect()
}

fn effort_label(effort: &str) -> &'static str {
    match effort {
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "XHigh",
        "max" => "Max",
        _ => "Medium",
    }
}

/// Maps effort to Antigravity's `openaiconverter.setConfigFromProto` thinkingBudget bands
/// (`<=1024 -> low`, `<=8192 -> medium`, `>8192 -> high`), while `@effort` on `modelId`
/// carries exact `xhigh`/`max` fidelity straight to Keybridge.
fn effort_thinking_budget(effort: &str) -> u64 {
    match effort {
        "low" => 1_024,
        "medium" => 8_192,
        "high" => 16_384,
        "xhigh" => 32_768,
        "max" => 65_536,
        _ => 8_192,
    }
}

/// Maps a Keybridge model to one of Antigravity's accepted gateway provider keys
/// (`"google"`, `"anthropic"`, `"openai"`).
fn antigravity_provider(model: &PublicModel) -> &'static str {
    let combined = format!(
        "{} {} {}",
        model.provider_name, model.public_id, model.display_name
    )
    .to_ascii_lowercase();
    if combined.contains("claude") || combined.contains("anthropic") {
        "anthropic"
    } else if combined.contains("gemini") || combined.contains("google") {
        "google"
    } else {
        "openai"
    }
}

/// Strips any trailing `(Low|Medium|High|XHigh|Max)` suffix before appending variant labels
/// and guarantees unique base names so Antigravity's UI groups cleanly and `/swarm` never
/// hits display-name ambiguity.
fn unique_base_name(model: &PublicModel, seen: &mut HashSet<String>) -> String {
    let labeled = model.labeled_display_name();
    let base = strip_effort_parens(&labeled).trim().to_owned();
    let key = base.to_ascii_lowercase();
    if seen.insert(key) {
        return base;
    }
    let disambiguated = format!("{base} · {}", model.public_id);
    seen.insert(disambiguated.to_ascii_lowercase());
    disambiguated
}

fn strip_effort_parens(name: &str) -> &str {
    let trimmed = name.trim_end();
    if let Some(open) = trimmed.rfind('(') {
        if trimmed.ends_with(')') {
            let inside = trimmed[open + 1..trimmed.len() - 1]
                .trim()
                .to_ascii_lowercase();
            let inside = inside.strip_suffix(" thinking").unwrap_or(&inside).trim();
            if matches!(inside, "low" | "medium" | "high" | "xhigh" | "max") {
                return trimmed[..open].trim_end();
            }
        }
    }
    trimmed
}

fn has_token(model: &PublicModel, tokens: &[&str]) -> bool {
    let text = format!("{} {}", model.public_id, model.display_name).to_ascii_lowercase();
    text.split(|ch: char| !ch.is_ascii_alphanumeric())
        .any(|part| tokens.contains(&part))
}

fn is_lite_tier(model: &PublicModel) -> bool {
    has_token(model, &["lite", "mini", "haiku", "nano"])
}

fn is_fast_tier(model: &PublicModel) -> bool {
    has_token(model, &["flash", "hydrogen", "fast", "sonnet", "mini"])
}

fn pick_variant(variants: &[(&'static str, String)], order: &[&str]) -> Option<String> {
    for wanted in order {
        if let Some((_, id)) = variants.iter().find(|(effort, _)| effort == wanted) {
            return Some(id.clone());
        }
    }
    variants.first().map(|(_, id)| id.clone())
}

fn ordered_tier_ids(
    offered: &[(&PublicModel, Vec<(&'static str, String)>)],
    prefer: impl Fn(&PublicModel) -> bool,
    effort_preference: &[&str],
) -> Vec<String> {
    let mut primary = Vec::new();
    let mut fallback = Vec::new();
    for (model, variants) in offered {
        let Some(id) = pick_variant(variants, effort_preference) else {
            continue;
        };
        if prefer(model) {
            primary.push(id);
        } else {
            fallback.push(id);
        }
    }
    primary.extend(fallback);
    primary
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::ModelOptions;

    fn sample(public_id: &str, provider: &str, display: &str, efforts: &[&str]) -> PublicModel {
        PublicModel {
            public_id: public_id.into(),
            internal_id: public_id.into(),
            provider_name: provider.into(),
            display_name: display.into(),
            context_window: Some(1_000_000),
            max_output_tokens: Some(128_000),
            images: true,
            options: ModelOptions {
                efforts: efforts.iter().map(|s| (*s).to_owned()).collect(),
                default_effort: efforts.first().map(|s| (*s).to_owned()),
                fast: false,
            },
        }
    }

    #[test]
    fn expands_thinking_efforts_for_antigravity_ui_grouping_within_32_slots() {
        let models = vec![
            sample(
                "google/gemini-4-neon",
                "Google",
                "Gemini 4 Neon",
                &["low", "medium", "high", "xhigh"],
            ),
            sample(
                "claude/opus-5.5",
                "Claude",
                "Opus 5.5",
                &["low", "medium", "high"],
            ),
            sample("google/gemini-flash", "Google", "Gemini Flash", &[]),
        ];

        let rendered = render(&models, &[], None);
        assert_eq!(rendered.offered_models, 3);
        assert_eq!(rendered.used_slots, 8);
        let list = rendered.models_value["list"].as_array().unwrap();
        let pairs: Vec<(&str, &str)> = list
            .iter()
            .map(|e| {
                (
                    e["modelId"].as_str().unwrap(),
                    e["displayName"].as_str().unwrap(),
                )
            })
            .collect();
        assert!(pairs.contains(&("google/gemini-4-neon@low", "[Google] Gemini 4 Neon (Low)")));
        assert!(pairs.contains(&(
            "google/gemini-4-neon@medium",
            "[Google] Gemini 4 Neon (Medium)"
        )));
        assert!(pairs.contains(&("google/gemini-4-neon@high", "[Google] Gemini 4 Neon (High)")));
        assert!(pairs.contains(&(
            "google/gemini-4-neon@xhigh",
            "[Google] Gemini 4 Neon (XHigh)"
        )));
        assert!(pairs.contains(&("claude/opus-5.5@low", "[Claude] Opus 5.5 (Low)")));
        assert!(pairs.contains(&("claude/opus-5.5@high", "[Claude] Opus 5.5 (High)")));
        assert!(pairs.contains(&("google/gemini-flash", "[Google] Gemini Flash")));
        assert_eq!(
            rendered.models_value["defaultModelId"],
            "google/gemini-4-neon@medium"
        );
        assert_eq!(
            rendered.models_value["tiers"]["pro"][0],
            "google/gemini-4-neon@high"
        );
        assert_eq!(
            rendered.models_value["tiers"]["flash"][0],
            "google/gemini-flash"
        );
    }

    #[test]
    fn explicit_selection_keeps_max_effort_and_round_robin_balances_providers() {
        let mut models = Vec::new();
        for i in 0..20 {
            models.push(sample(
                &format!("devin/m-{i}"),
                "Devin",
                &format!("Devin {i}"),
                &["low", "medium", "high"],
            ));
        }
        models.push(sample(
            "google/gemini-4-neon",
            "Google",
            "Gemini 4 Neon",
            &["low", "medium", "high", "xhigh"],
        ));
        models.push(sample(
            "manual/opus",
            "Work",
            "Opus",
            &["low", "medium", "high", "xhigh", "max"],
        ));

        let auto = render(&models, &[], None);
        assert_eq!(auto.offered_models, 22);
        assert_eq!(auto.used_slots, MAX_GATEWAY_MODELS);
        let auto_ids: Vec<&str> = auto.models_value["list"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["modelId"].as_str().unwrap())
            .collect();
        assert!(auto_ids.contains(&"google/gemini-4-neon@high"));
        assert!(auto_ids.contains(&"manual/opus@high"));
        assert!(auto_ids.contains(&"devin/m-0@high"));
        assert!(auto_ids.contains(&"devin/m-19"));

        // Explicit user selection includes all 5 levels including `@max`.
        let explicit = render(&models, &["manual/opus".into()], None);
        let explicit_ids: Vec<&str> = explicit.models_value["list"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["modelId"].as_str().unwrap())
            .collect();
        assert_eq!(
            explicit_ids,
            vec![
                "manual/opus@low",
                "manual/opus@medium",
                "manual/opus@high",
                "manual/opus@xhigh",
                "manual/opus@max",
            ]
        );
    }

    #[test]
    fn explicit_selection_fits_up_to_32_models_by_scaling_effort_slots_fairly() {
        let mut models = Vec::new();
        for i in 0..34 {
            models.push(sample(
                &format!("refuseless/m-{i}"),
                "Refuseless",
                &format!("Model {i}"),
                &["low", "medium", "high", "xhigh", "max"],
            ));
        }

        // Selecting 12 multi-effort models fits all 12 within 32 slots (none dropped).
        let pick12: Vec<String> = (0..12).map(|i| format!("refuseless/m-{i}")).collect();
        let rendered12 = render(&models, &pick12, None);
        assert_eq!(rendered12.offered_models, 12);
        assert_eq!(rendered12.used_slots, 32);

        // Selecting 32 multi-effort models fits all 32 (1 slot each).
        let pick32: Vec<String> = (0..32).map(|i| format!("refuseless/m-{i}")).collect();
        let rendered32 = render(&models, &pick32, None);
        assert_eq!(rendered32.offered_models, 32);
        assert_eq!(rendered32.used_slots, 32);
        let ids32: Vec<&str> = rendered32.models_value["list"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["modelId"].as_str().unwrap())
            .collect();
        assert_eq!(ids32[0], "refuseless/m-0");
        assert_eq!(ids32[31], "refuseless/m-31");
    }
}
