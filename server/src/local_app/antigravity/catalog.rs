//! Builds the `models` block for Antigravity's native gateway configuration.
//!
//! Reverse-engineered from Antigravity 2.39.0 and re-verified in 2.42.0
//! (`language_server.exe` + the Hub `main.js` embedded in its asset zip):
//! - `gateway.buildResponseFromAdminModelList` uses two distinct `Model` enum pools:
//!   1. Built-in `geminimodels` slugs (`gemini-4-neon-{low,medium,high,xhigh}`, etc.) keep their
//!      built-in `Model` enum and consume **0** custom placeholder slots.
//!   2. All other model IDs allocate from 32 hardcoded custom placeholder slots (`0x536..0x555`);
//!      any custom entry beyond 32 is skipped by Antigravity.
//! - The Hub model picker collapses sibling entries whose `displayName` shares a base and ends in
//!   `(None)`, `(Low)`, `(Medium)`, `(High)`, `(XHigh)`, or `(Max)` into a single model row with a
//!   native right-hand `Thinking effort` submenu (`(None)` since 2.41), and `/swarm` requires
//!   unique display names.
use std::collections::{HashMap, HashSet};

use serde_json::{json, Value};

use crate::api::byok::PublicModel;

/// Maximum custom gateway placeholder entries Antigravity accepts (`0x536..0x555`, 32 slots)
/// before skipping extras to avoid `Model` enum collisions.
pub(super) const MAX_GATEWAY_MODELS: usize = 32;

const DEFAULT_CONTEXT_WINDOW: u64 = 1_000_000;
const DEFAULT_MAX_OUTPUT_TOKENS: u64 = 128_000;

/// Canonical Antigravity UI thinking effort suffixes, in the Hub's submenu order.
const ANTIGRAVITY_EFFORTS: [&str; 6] = ["none", "low", "medium", "high", "xhigh", "max"];

const ANTIGRAVITY_PROVIDER_PREFIX: &str =
    "provider:dev.cursorbyok.providers.antigravity-auth:antigravity/";

/// Built-in Gemini model families recognized by `geminimodels.LookupModelInfo` in
/// Antigravity 2.42.0 (`language_server.exe`), each backed by its own built-in `Model`
/// enum values outside the 32 custom gateway placeholder slots.
/// Note: `gemini-helium` is not in Antigravity 2.42.0's local `geminimodels` map yet, so it
/// consumes custom placeholder slots and is deliberately omitted here.
#[derive(Clone, Copy)]
struct BuiltinGeminiFamily {
    id: &'static str,
    efforts: &'static [&'static str],
}

const BUILTIN_GEMINI_FAMILIES: &[BuiltinGeminiFamily] = &[
    BuiltinGeminiFamily {
        id: "gemini-4-neon",
        efforts: &["low", "medium", "high", "xhigh"],
    },
    BuiltinGeminiFamily {
        id: "gemini-4-carbon",
        efforts: &["low", "medium", "high"],
    },
    BuiltinGeminiFamily {
        id: "gemini-4-hydrogen",
        efforts: &["low", "medium", "high", "xhigh"],
    },
    BuiltinGeminiFamily {
        id: "gemini-4-argon",
        efforts: &["low", "medium", "high"],
    },
    BuiltinGeminiFamily {
        id: "gemini-3.8-flash",
        efforts: &["low", "medium", "high"],
    },
    BuiltinGeminiFamily {
        id: "gemini-3.7-flash",
        efforts: &["low", "medium", "high"],
    },
    BuiltinGeminiFamily {
        id: "gemini-3.6-flash",
        efforts: &["low", "medium", "high"],
    },
    BuiltinGeminiFamily {
        id: "gemini-3.1-pro",
        efforts: &["low", "high"],
    },
    BuiltinGeminiFamily {
        id: "gemini-3.5-flash-lite",
        efforts: &[],
    },
    BuiltinGeminiFamily {
        id: "gemini-3.1-flash-lite",
        efforts: &[],
    },
    BuiltinGeminiFamily {
        id: "gemini-3.1-flash-lite-preview",
        efforts: &[],
    },
    BuiltinGeminiFamily {
        id: "gemini-3-flash",
        efforts: &[],
    },
    BuiltinGeminiFamily {
        id: "gemini-2.5-pro",
        efforts: &[],
    },
    BuiltinGeminiFamily {
        id: "gemini-2.5-flash",
        efforts: &[],
    },
    BuiltinGeminiFamily {
        id: "gemini-nano-banana-3",
        efforts: &[],
    },
    BuiltinGeminiFamily {
        id: "gemini-nano-banana-2.1",
        efforts: &[],
    },
    BuiltinGeminiFamily {
        id: "gemini-3.1-flash-image",
        efforts: &[],
    },
    BuiltinGeminiFamily {
        id: "gemini-3.1-flash-lite-image",
        efforts: &[],
    },
    BuiltinGeminiFamily {
        id: "gemini-3-pro-image",
        efforts: &[],
    },
];

pub(super) struct RenderedCatalog {
    pub models_value: Value,
    pub offered_models: usize,
    /// Number of custom gateway placeholder slots consumed (out of `MAX_GATEWAY_MODELS = 32`).
    /// Built-in `geminimodels` variants consume 0 custom placeholder slots.
    pub used_slots: usize,
}

/// Resolves an Antigravity built-in Gemini wire ID (e.g. `"gemini-4-neon-high"` or bare
/// `"gemini-4-neon"`, as emitted by `geminimodels` / `codeassistclient.vertexModelID`) back
/// to the canonical Google/Antigravity model configured in Keybridge plus any effort override.
pub(crate) fn resolve_builtin_model<'a>(
    models: &'a [PublicModel],
    requested_id: &str,
) -> Option<(&'a PublicModel, Option<&'static str>)> {
    let mut trimmed = requested_id.trim();
    if let Some(rest) = strip_prefix_ignore_ascii_case(trimmed, "publishers/google/models/") {
        trimmed = rest;
    } else if let Some(rest) = strip_prefix_ignore_ascii_case(trimmed, "models/") {
        trimmed = rest;
    }
    let (family, effort) = parse_builtin_wire_id(trimmed)?;
    let target_model = find_builtin_owner(models, family.id)?;
    Some((target_model, effort))
}

fn parse_builtin_wire_id(
    wire_id: &str,
) -> Option<(&'static BuiltinGeminiFamily, Option<&'static str>)> {
    for family in BUILTIN_GEMINI_FAMILIES {
        if wire_id.eq_ignore_ascii_case(family.id) {
            return Some((family, None));
        }
        if let Some(rest) = strip_prefix_ignore_ascii_case(wire_id, family.id) {
            if let Some(suffix) = rest.strip_prefix('-') {
                if let Some(&effort) = family
                    .efforts
                    .iter()
                    .find(|candidate| candidate.eq_ignore_ascii_case(suffix))
                {
                    return Some((family, Some(effort)));
                }
                if suffix.eq_ignore_ascii_case("preview")
                    || suffix.eq_ignore_ascii_case("preview-customtools")
                {
                    return Some((family, None));
                }
            }
        }
    }
    None
}

fn strip_prefix_ignore_ascii_case<'a>(value: &'a str, prefix: &str) -> Option<&'a str> {
    if value.len() < prefix.len() || !value.is_char_boundary(prefix.len()) {
        return None;
    }
    let (head, tail) = value.split_at(prefix.len());
    head.eq_ignore_ascii_case(prefix).then_some(tail)
}

fn model_slug(public_id: &str) -> &str {
    public_id
        .rsplit_once('/')
        .map_or(public_id, |(_, slug)| slug)
}

fn is_canonical_google_model(model: &PublicModel) -> bool {
    model.public_id.starts_with(ANTIGRAVITY_PROVIDER_PREFIX)
        || model.provider_name.trim().eq_ignore_ascii_case("google")
}

fn find_builtin_owner<'a>(models: &'a [PublicModel], family_id: &str) -> Option<&'a PublicModel> {
    let preferred = format!("{ANTIGRAVITY_PROVIDER_PREFIX}{family_id}");
    models
        .iter()
        .find(|model| model.public_id.eq_ignore_ascii_case(&preferred))
        .or_else(|| {
            models.iter().find(|model| {
                is_canonical_google_model(model)
                    && model_slug(&model.public_id).eq_ignore_ascii_case(family_id)
            })
        })
}

type PlannedModel<'a> = (
    &'a PublicModel,
    Option<&'static BuiltinGeminiFamily>,
    Vec<&'static str>,
);

fn builtin_family_for(
    model: &PublicModel,
    all_models: &[PublicModel],
) -> Option<&'static BuiltinGeminiFamily> {
    if !is_canonical_google_model(model) {
        return None;
    }
    let slug = model_slug(&model.public_id);
    let family = BUILTIN_GEMINI_FAMILIES
        .iter()
        .find(|candidate| candidate.id.eq_ignore_ascii_case(slug))?;
    // Ensure only the single canonical owner (matching `resolve_builtin_model`) claims this
    // built-in family so enum slots never collide and routing is always unambiguous.
    let owner = find_builtin_owner(all_models, family.id)?;
    (owner.public_id == model.public_id).then_some(family)
}

fn is_builtin_variant(family: Option<&BuiltinGeminiFamily>, effort: Option<&str>) -> bool {
    let Some(family) = family else {
        return false;
    };
    match effort {
        Some(effort) => family.efforts.contains(&effort),
        None => family.efforts.is_empty(),
    }
}

fn variant_wire_id(
    model: &PublicModel,
    family: Option<&BuiltinGeminiFamily>,
    effort: Option<&str>,
    multi_variant: bool,
) -> (String, bool) {
    if is_builtin_variant(family, effort) {
        let family = family.expect("checked above");
        let wire_id = match effort {
            Some(effort) => format!("{}-{effort}", family.id),
            None => family.id.to_owned(),
        };
        return (wire_id, true);
    }
    let wire_id = match effort {
        Some(effort) if multi_variant => format!("{}@{effort}", model.public_id),
        _ => model.public_id.clone(),
    };
    (wire_id, false)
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
    let mut used_custom_slots = 0usize;

    let mut planned = allocate_models(models, &candidates, auto_mode);
    if auto_mode {
        planned = group_planned_by_provider(models, planned);
    }

    for (model, builtin, chosen_efforts) in planned {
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
                let (variant_id, is_builtin) = variant_wire_id(model, builtin, Some(effort), true);
                if !is_builtin {
                    used_custom_slots += 1;
                }
                let display_name = format!("{base_name} ({})", effort_label(effort));
                let thinking = effort != "none";
                let mut entry = json!({
                    "modelId": variant_id,
                    "displayName": display_name,
                    "description": description,
                    "provider": agy_provider,
                    "maxTokens": max_tokens,
                    "maxOutputTokens": max_output,
                    "supportsThinking": thinking,
                    "supportsThoughtCirculation": thinking,
                    "supportsImages": model.images,
                });
                if thinking {
                    entry["thinkingBudget"] = json!(effort_thinking_budget(effort));
                }
                entries.push(entry);
                variant_ids.push((effort, variant_id));
            }
            offered_refs.push((model, variant_ids));
        } else {
            let single_effort = chosen_efforts.first().copied();
            let supports_thinking = single_effort.is_some_and(|effort| effort != "none");
            let (wire_id, is_builtin) = variant_wire_id(model, builtin, single_effort, false);
            if !is_builtin {
                used_custom_slots += 1;
            }
            let mut entry = json!({
                "modelId": wire_id,
                "displayName": base_name,
                "description": description,
                "provider": agy_provider,
                "maxTokens": max_tokens,
                "maxOutputTokens": max_output,
                "supportsThinking": supports_thinking,
                "supportsThoughtCirculation": supports_thinking,
                "supportsImages": model.images,
            });
            if let Some(effort) = single_effort.filter(|_| supports_thinking) {
                entry["thinkingBudget"] = json!(effort_thinking_budget(effort));
            }
            entries.push(entry);
            offered_refs.push((model, vec![("", wire_id)]));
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

    RenderedCatalog {
        models_value: out,
        offered_models: offered_refs.len(),
        used_slots: used_custom_slots,
    }
}

/// Orders candidate models: explicit user picks when configured, otherwise round-robin
/// across provider groups so no single large provider starves the 32-slot custom budget.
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

    let mut free_builtins: Vec<&PublicModel> = Vec::new();
    let mut group_order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, Vec<&PublicModel>> = HashMap::new();
    let mut claimed_builtin: HashSet<&'static str> = HashSet::new();
    for model in models {
        let builtin =
            builtin_family_for(model, models).filter(|family| claimed_builtin.insert(family.id));
        let efforts = supported_efforts(model);
        // Free built-in Gemini models consume 0 custom placeholder slots; keep them out of the
        // per-provider round-robin so they never push a provider's non-builtin models (such as
        // `gemini-helium`) behind other providers' later depths.
        if custom_slot_cost(builtin, &efforts) == 0 {
            free_builtins.push(model);
            continue;
        }
        let key = model.provider_name.trim().to_ascii_lowercase();
        if let Some(bucket) = groups.get_mut(&key) {
            bucket.push(model);
        } else {
            group_order.push(key.clone());
            groups.insert(key, vec![model]);
        }
    }

    let mut interleaved = Vec::with_capacity(models.len());
    interleaved.extend(free_builtins);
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

fn supported_efforts(model: &PublicModel) -> Vec<&'static str> {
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
    efforts
}

fn custom_slot_cost(builtin: Option<&BuiltinGeminiFamily>, efforts: &[&'static str]) -> usize {
    if efforts.is_empty() {
        usize::from(!is_builtin_variant(builtin, None))
    } else {
        efforts
            .iter()
            .filter(|effort| !is_builtin_variant(builtin, Some(effort)))
            .count()
    }
}

/// Allocates built-in Gemini slots (0 custom slots) and the 32 custom gateway placeholder slots.
///
/// - Built-in `geminimodels` families (e.g. `gemini-4-neon`, `gemini-4-carbon`,
///   `gemini-4-hydrogen`, `gemini-4-argon`) always get all their built-in effort levels for free.
/// - In automatic mode (`selected_models` empty), multi-effort custom models always reserve at
///   least 3 slots (or 2 for 2-effort models) so Antigravity's native right-hand `Thinking effort`
///   submenu is always shown rather than starving every model down to 1 flat entry; leftover slots
///   expand admitted models up to their full effort list (including `XHigh`/`Max`).
/// - In explicit selection mode, up to 32 custom models are admitted first (plus all selected
///   built-in Gemini models for free) and remaining custom slots expand thinking efforts fairly.
fn allocate_models<'a>(
    all_models: &'a [PublicModel],
    candidates: &[&'a PublicModel],
    auto_mode: bool,
) -> Vec<PlannedModel<'a>> {
    let mut claimed_builtin: HashSet<&'static str> = HashSet::new();
    let candidate_info: Vec<PlannedModel<'a>> = candidates
        .iter()
        .map(|&model| {
            let builtin = builtin_family_for(model, all_models)
                .filter(|family| claimed_builtin.insert(family.id));
            let efforts = supported_efforts(model);
            (model, builtin, efforts)
        })
        .collect();

    if auto_mode {
        allocate_auto(&candidate_info)
    } else {
        allocate_explicit(&candidate_info)
    }
}

fn allocate_auto<'a>(candidates: &[PlannedModel<'a>]) -> Vec<PlannedModel<'a>> {
    let mut admitted: Vec<(
        &'a PublicModel,
        Option<&'static BuiltinGeminiFamily>,
        Vec<&'static str>,
        usize,
    )> = Vec::new();
    let mut used_custom = 0usize;

    // Pass 1: admit all built-in Gemini models for free (0 custom slots) and admit round-robin
    // custom models with at least 3 effort levels (or 2 for 2-effort models) so every thinking
    // model gets Antigravity's native right-hand Thinking effort submenu.
    for (model, builtin, efforts) in candidates {
        let builtin_efforts: Vec<&'static str> = efforts
            .iter()
            .copied()
            .filter(|effort| is_builtin_variant(*builtin, Some(effort)))
            .collect();
        if builtin.is_some() && (efforts.is_empty() || builtin_efforts.len() == efforts.len()) {
            let cost = custom_slot_cost(*builtin, efforts);
            if used_custom + cost <= MAX_GATEWAY_MODELS {
                used_custom += cost;
                admitted.push((*model, *builtin, efforts.clone(), efforts.len().max(1)));
            }
            continue;
        }

        let base_budget = if efforts.is_empty() {
            1
        } else {
            efforts.len().min(3)
        };
        let picked = pick_efforts_for_budget(model, efforts, base_budget);
        let cost = custom_slot_cost(*builtin, &picked);
        if used_custom + cost <= MAX_GATEWAY_MODELS {
            used_custom += cost;
            admitted.push((*model, *builtin, efforts.clone(), base_budget));
        }
    }

    // Pass 2: distribute remaining custom slots round-robin to expand admitted models from 3 -> 4
    // (and further if room remains, exposing `XHigh`, `Max`, and finally `None`).
    let mut remaining = MAX_GATEWAY_MODELS.saturating_sub(used_custom);
    while remaining > 0 {
        let mut progressed = false;
        for (model, builtin, efforts, budget) in &mut admitted {
            if remaining == 0 {
                break;
            }
            let max_budget = efforts.len().max(1);
            if *budget >= max_budget {
                continue;
            }
            let current_cost =
                custom_slot_cost(*builtin, &pick_efforts_for_budget(model, efforts, *budget));
            let next_cost = custom_slot_cost(
                *builtin,
                &pick_efforts_for_budget(model, efforts, *budget + 1),
            );
            let delta = next_cost.saturating_sub(current_cost);
            if delta <= remaining {
                *budget += 1;
                remaining -= delta;
                progressed = true;
            }
        }
        if !progressed {
            break;
        }
    }

    admitted
        .into_iter()
        .map(|(model, builtin, efforts, budget)| {
            let chosen = pick_efforts_for_budget(model, &efforts, budget);
            (model, builtin, chosen)
        })
        .collect()
}

fn allocate_explicit<'a>(candidates: &[PlannedModel<'a>]) -> Vec<PlannedModel<'a>> {
    let mut admitted: Vec<(
        &'a PublicModel,
        Option<&'static BuiltinGeminiFamily>,
        Vec<&'static str>,
        usize,
    )> = Vec::new();
    let mut used_custom = 0usize;

    // Pass 1: admit every selected built-in Gemini model for free and up to 32 selected custom
    // models (starting at 1 slot each so explicit selections of up to 32 custom models all fit).
    for (model, builtin, efforts) in candidates {
        let builtin_all_free = builtin.is_some()
            && (efforts.is_empty()
                || efforts
                    .iter()
                    .all(|effort| is_builtin_variant(*builtin, Some(effort))));
        if builtin_all_free {
            let cost = custom_slot_cost(*builtin, efforts);
            if used_custom + cost <= MAX_GATEWAY_MODELS {
                used_custom += cost;
                admitted.push((*model, *builtin, efforts.clone(), efforts.len().max(1)));
            }
            continue;
        }
        let picked = pick_efforts_for_budget(model, efforts, 1);
        let cost = custom_slot_cost(*builtin, &picked);
        if used_custom + cost <= MAX_GATEWAY_MODELS {
            used_custom += cost;
            admitted.push((*model, *builtin, efforts.clone(), 1));
        }
    }

    // Pass 2: distribute remaining custom slots fairly across multi-effort custom models.
    let mut remaining = MAX_GATEWAY_MODELS.saturating_sub(used_custom);
    while remaining > 0 {
        let mut progressed = false;
        for (model, builtin, efforts, budget) in &mut admitted {
            if remaining == 0 {
                break;
            }
            let max_budget = efforts.len().max(1);
            if *budget >= max_budget {
                continue;
            }
            let current_cost =
                custom_slot_cost(*builtin, &pick_efforts_for_budget(model, efforts, *budget));
            let next_cost = custom_slot_cost(
                *builtin,
                &pick_efforts_for_budget(model, efforts, *budget + 1),
            );
            let delta = next_cost.saturating_sub(current_cost);
            if delta <= remaining {
                *budget += 1;
                remaining -= delta;
                progressed = true;
            }
        }
        if !progressed {
            break;
        }
    }

    admitted
        .into_iter()
        .map(|(model, builtin, efforts, budget)| {
            let chosen = pick_efforts_for_budget(model, &efforts, budget);
            (model, builtin, chosen)
        })
        .collect()
}

/// Keeps same-provider models contiguous in Antigravity's model menu while preserving
/// each provider's original appearance order.
fn group_planned_by_provider<'a>(
    all_models: &'a [PublicModel],
    planned: Vec<PlannedModel<'a>>,
) -> Vec<PlannedModel<'a>> {
    let mut provider_order: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for model in all_models {
        let key = model.provider_name.trim().to_ascii_lowercase();
        if seen.insert(key.clone()) {
            provider_order.push(key);
        }
    }
    let mut buckets: HashMap<String, Vec<PlannedModel<'a>>> = HashMap::new();
    for item in planned {
        let key = item.0.provider_name.trim().to_ascii_lowercase();
        buckets.entry(key).or_default().push(item);
    }
    let mut ordered = Vec::new();
    for key in provider_order {
        if let Some(items) = buckets.remove(&key) {
            ordered.extend(items);
        }
    }
    for (_, items) in buckets {
        ordered.extend(items);
    }
    ordered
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
            .or_else(|| efforts.iter().copied().find(|e| *e != "none"))
            .unwrap_or(efforts[0]);
        return vec![preferred];
    }
    // `none` is offered last: it only appears once every thinking tier the budget allows fits.
    let priority: &[&str] = match budget {
        2 => &["medium", "max", "xhigh", "high", "low", "none"],
        3 => &["medium", "high", "max", "xhigh", "low", "none"],
        _ => &["medium", "high", "xhigh", "max", "low", "none"],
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
        "none" => "None",
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "XHigh",
        "max" => "Max",
        _ => "Medium",
    }
}

/// Maps effort to Antigravity's `openaiconverter.setConfigFromProto` thinkingBudget bands
/// (`<=1024 -> low`, `<=8192 -> medium`, `>8192 -> high`), while `@effort` / built-in slug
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

/// Strips any trailing `(None|Low|Medium|High|XHigh|Max)` suffix before appending variant labels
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
            if matches!(
                inside,
                "none" | "low" | "medium" | "high" | "xhigh" | "extra high" | "max"
            ) {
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
    has_token(
        model,
        &["flash", "hydrogen", "helium", "fast", "sonnet", "mini"],
    )
}

fn pick_variant(variants: &[(&'static str, String)], order: &[&str]) -> Option<String> {
    for wanted in order {
        if let Some((_, id)) = variants.iter().find(|(effort, _)| effort == wanted) {
            return Some(id.clone());
        }
    }
    // A thinking variant is a better tier/default than the reasoning-off `None` variant.
    variants
        .iter()
        .find(|(effort, _)| *effort != "none")
        .or_else(|| variants.first())
        .map(|(_, id)| id.clone())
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
    fn builtin_gemini_models_use_native_ids_and_zero_custom_placeholder_slots() {
        let models = vec![
            sample(
                "provider:dev.cursorbyok.providers.antigravity-auth:antigravity/gemini-4-neon",
                "Google",
                "Gemini 4 Neon",
                &["low", "medium", "high", "xhigh"],
            ),
            sample(
                "provider:dev.cursorbyok.providers.antigravity-auth:antigravity/gemini-4-carbon",
                "Google",
                "Gemini 4 Carbon",
                &["low", "medium", "high"],
            ),
            sample(
                "claude/opus-5.5",
                "Claude",
                "Opus 5.5",
                &["low", "medium", "high", "max"],
            ),
            sample("google/gemini-flash", "Google", "Gemini Flash", &[]),
        ];

        let rendered = render(&models, &[], None);
        assert_eq!(rendered.offered_models, 4);
        // 4 Claude Opus slots + 1 non-builtin Gemini Flash slot = 5 custom slots;
        // the 7 built-in Gemini 4 Neon/Carbon entries use 0 custom placeholder slots.
        assert_eq!(rendered.used_slots, 5);
        let list = rendered.models_value["list"].as_array().unwrap();
        assert_eq!(list.len(), 12);
        let pairs: Vec<(&str, &str)> = list
            .iter()
            .map(|e| {
                (
                    e["modelId"].as_str().unwrap(),
                    e["displayName"].as_str().unwrap(),
                )
            })
            .collect();
        assert!(pairs.contains(&("gemini-4-neon-low", "[Google] Gemini 4 Neon (Low)")));
        assert!(pairs.contains(&("gemini-4-neon-medium", "[Google] Gemini 4 Neon (Medium)")));
        assert!(pairs.contains(&("gemini-4-neon-high", "[Google] Gemini 4 Neon (High)")));
        assert!(pairs.contains(&("gemini-4-neon-xhigh", "[Google] Gemini 4 Neon (XHigh)")));
        assert!(pairs.contains(&("gemini-4-carbon-low", "[Google] Gemini 4 Carbon (Low)")));
        assert!(pairs.contains(&("gemini-4-carbon-high", "[Google] Gemini 4 Carbon (High)")));
        assert!(pairs.contains(&("claude/opus-5.5@low", "[Claude] Opus 5.5 (Low)")));
        assert!(pairs.contains(&("claude/opus-5.5@max", "[Claude] Opus 5.5 (Max)")));
        assert!(pairs.contains(&("google/gemini-flash", "[Google] Gemini Flash")));
        assert_eq!(
            rendered.models_value["defaultModelId"],
            "gemini-4-neon-medium"
        );
        assert_eq!(
            rendered.models_value["tiers"]["pro"][0],
            "gemini-4-neon-high"
        );
        assert_eq!(
            rendered.models_value["tiers"]["flash"][0],
            "google/gemini-flash"
        );

        let (resolved, effort) = resolve_builtin_model(&models, "gemini-4-neon-xhigh").unwrap();
        assert_eq!(
            resolved.public_id,
            "provider:dev.cursorbyok.providers.antigravity-auth:antigravity/gemini-4-neon"
        );
        assert_eq!(effort, Some("xhigh"));
        let (bare_resolved, bare_effort) = resolve_builtin_model(&models, "gemini-4-neon").unwrap();
        assert_eq!(bare_resolved.public_id, resolved.public_id);
        assert_eq!(bare_effort, None);
        let (vertex_resolved, vertex_effort) =
            resolve_builtin_model(&models, "publishers/google/models/gemini-4-neon").unwrap();
        assert_eq!(vertex_resolved.public_id, resolved.public_id);
        assert_eq!(vertex_effort, None);
        assert!(resolve_builtin_model(&models, "unknown-model-high").is_none());
    }

    #[test]
    fn auto_mode_with_many_models_always_preserves_thinking_effort_submenus() {
        let mut models = Vec::new();
        for i in 0..20 {
            models.push(sample(
                &format!("devin/m-{i}"),
                "Devin",
                &format!("Devin {i}"),
                &["low", "medium", "high"],
            ));
        }
        for i in 0..20 {
            models.push(sample(
                &format!("opencode/m-{i}"),
                "OpenCode",
                &format!("OpenCode {i}"),
                &["low", "medium", "high", "xhigh"],
            ));
        }
        models.push(sample(
            "provider:dev.cursorbyok.providers.antigravity-auth:antigravity/gemini-4-neon",
            "Google",
            "Gemini 4 Neon",
            &["low", "medium", "high", "xhigh"],
        ));
        models.push(sample(
            "provider:dev.cursorbyok.providers.antigravity-auth:antigravity/gemini-4-hydrogen",
            "Google",
            "Gemini 4 Hydrogen",
            &["low", "medium", "high", "xhigh"],
        ));
        models.push(sample(
            "claude/opus-5.5",
            "Claude",
            "Opus 5.5",
            &["low", "medium", "high", "max"],
        ));
        models.push(sample(
            "manual/opus",
            "Work",
            "Opus",
            &["low", "medium", "high", "xhigh", "max"],
        ));

        let auto = render(&models, &[], None);
        assert_eq!(auto.used_slots, MAX_GATEWAY_MODELS);
        // Built-in Gemini models (2 models, 8 entries) + 10 multi-effort custom models (32 slots).
        assert_eq!(auto.offered_models, 12);
        let list = auto.models_value["list"].as_array().unwrap();
        assert_eq!(list.len(), 40);

        // Every admitted thinking-capable model must have >= 2 effort variants so Antigravity
        // always renders the right-hand Thinking effort submenu instead of flat single rows.
        let mut variants_by_base: HashMap<String, usize> = HashMap::new();
        for entry in list {
            let label = entry["displayName"].as_str().unwrap();
            let base = strip_effort_parens(label).to_owned();
            *variants_by_base.entry(base).or_insert(0) += 1;
        }
        assert_eq!(variants_by_base.len(), 12);
        for (base, count) in &variants_by_base {
            assert!(
                *count >= 3,
                "expected >= 3 effort variants for {base}, got {count}"
            );
        }
        let ids: Vec<&str> = list
            .iter()
            .map(|e| e["modelId"].as_str().unwrap())
            .collect();
        assert!(ids.contains(&"claude/opus-5.5@max"));
        assert!(ids.contains(&"manual/opus@max"));
    }

    #[test]
    fn non_google_gemini_clone_does_not_collide_with_builtin_google_gemini() {
        let models = vec![
            sample(
                "provider:dev.cursorbyok.providers.antigravity-auth:antigravity/gemini-4-neon",
                "Google",
                "Gemini 4 Neon",
                &["low", "medium", "high", "xhigh"],
            ),
            sample(
                "provider:dev.cursorbyok.providers.devin:devin/gemini-4-neon",
                "Devin",
                "Gemini 4 Neon",
                &["low", "medium", "high", "xhigh"],
            ),
        ];

        let rendered = render(&models, &[], None);
        assert_eq!(rendered.offered_models, 2);
        assert_eq!(rendered.used_slots, 4);
        let ids: Vec<&str> = rendered.models_value["list"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["modelId"].as_str().unwrap())
            .collect();
        assert!(ids.contains(&"gemini-4-neon-high"));
        assert!(ids.contains(&"provider:dev.cursorbyok.providers.devin:devin/gemini-4-neon@high"));
    }

    #[test]
    fn explicit_selection_keeps_max_effort_and_scales_up_to_32_custom_models() {
        let mut models = Vec::new();
        for i in 0..34 {
            models.push(sample(
                &format!("refuseless/m-{i}"),
                "Refuseless",
                &format!("Model {i}"),
                &["low", "medium", "high", "xhigh", "max"],
            ));
        }
        models.push(sample(
            "provider:dev.cursorbyok.providers.antigravity-auth:antigravity/gemini-4-neon",
            "Google",
            "Gemini 4 Neon",
            &["low", "medium", "high", "xhigh"],
        ));

        let single = render(&models, &["refuseless/m-0".into()], None);
        let single_ids: Vec<&str> = single.models_value["list"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["modelId"].as_str().unwrap())
            .collect();
        assert_eq!(
            single_ids,
            vec![
                "refuseless/m-0@low",
                "refuseless/m-0@medium",
                "refuseless/m-0@high",
                "refuseless/m-0@xhigh",
                "refuseless/m-0@max",
            ]
        );

        // Selecting 12 multi-effort custom models + 1 built-in Gemini fits all 13 (Gemini is free).
        let mut pick13: Vec<String> = (0..12).map(|i| format!("refuseless/m-{i}")).collect();
        pick13.push(
            "provider:dev.cursorbyok.providers.antigravity-auth:antigravity/gemini-4-neon".into(),
        );
        let rendered13 = render(&models, &pick13, None);
        assert_eq!(rendered13.offered_models, 13);
        assert_eq!(rendered13.used_slots, 32);
        assert_eq!(
            rendered13.models_value["list"].as_array().unwrap().len(),
            36
        );

        // Selecting 32 custom models fits all 32 (1 slot each).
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

    #[test]
    fn none_effort_becomes_a_reasoning_off_variant_in_the_effort_submenu() {
        let models = vec![
            sample("opencode/hy4", "OpenCode", "Hy4", &["none", "high"]),
            sample(
                "opencode/gpt-6-luna",
                "OpenCode",
                "GPT 6 Luna",
                &["none", "low", "medium", "high", "xhigh", "max"],
            ),
        ];

        let rendered = render(&models, &["opencode/hy4".into()], None);
        let list = rendered.models_value["list"].as_array().unwrap();
        let ids: Vec<&str> = list
            .iter()
            .map(|e| e["modelId"].as_str().unwrap())
            .collect();
        assert_eq!(ids, vec!["opencode/hy4@none", "opencode/hy4@high"]);
        assert_eq!(list[0]["displayName"], "[OpenCode] Hy4 (None)");
        assert_eq!(list[0]["supportsThinking"], false);
        assert!(list[0].get("thinkingBudget").is_none());
        assert_eq!(list[1]["supportsThinking"], true);
        assert_eq!(rendered.models_value["defaultModelId"], "opencode/hy4@high");
        assert_eq!(
            rendered.models_value["tiers"]["flashLite"][0],
            "opencode/hy4@high"
        );

        let full = render(&models, &["opencode/gpt-6-luna".into()], None);
        let full_ids: Vec<&str> = full.models_value["list"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["modelId"].as_str().unwrap())
            .collect();
        assert_eq!(full_ids.first(), Some(&"opencode/gpt-6-luna@none"));
        assert_eq!(full_ids.last(), Some(&"opencode/gpt-6-luna@max"));
        assert_eq!(full_ids.len(), 6);

        // With 5 slots the reasoning-off variant is the one left out.
        let models = &models[1..];
        assert_eq!(
            pick_efforts_for_budget(&models[0], &supported_efforts(&models[0]), 5),
            vec!["low", "medium", "high", "xhigh", "max"]
        );
        assert_eq!(
            strip_effort_parens("[OpenCode] Hy4 (None)"),
            "[OpenCode] Hy4"
        );
    }

    #[test]
    fn gemini_helium_is_not_starved_by_free_builtin_google_models_in_auto_mode() {
        let mut models = Vec::new();
        for i in 0..4 {
            models.push(sample(
                &format!("refuseless/m-{i}"),
                "Refuseless",
                &format!("Refuseless {i}"),
                &["medium", "high", "max"],
            ));
        }
        for i in 0..4 {
            models.push(sample(
                &format!("claude/m-{i}"),
                "Claude",
                &format!("Claude {i}"),
                &["medium", "high", "max"],
            ));
        }
        models.push(sample(
            "codex/gpt-6",
            "Codex",
            "GPT-6",
            &["medium", "high", "max"],
        ));
        models.push(sample(
            "devin/swe-2-1",
            "Devin",
            "SWE-2.1",
            &["medium", "high", "max"],
        ));
        models.push(sample(
            "devin/swe-2",
            "Devin",
            "SWE-2",
            &["medium", "high", "max"],
        ));
        models.push(sample(
            "gemini-4-neon",
            "Google",
            "Gemini 4 Neon",
            &["low", "medium", "high", "xhigh"],
        ));
        models.push(sample(
            "gemini-4-carbon",
            "Google",
            "Gemini 4 Carbon",
            &["low", "medium", "high"],
        ));
        models.push(sample(
            "gemini-helium",
            "Google",
            "Gemini Helium",
            &["low", "medium", "high", "xhigh"],
        ));
        models.push(sample(
            "gemini-4-hydrogen",
            "Google",
            "Gemini 4 Hydrogen",
            &["low", "medium", "high", "xhigh"],
        ));
        models.push(sample(
            "opencode/ds",
            "OpenCode",
            "DeepSeek",
            &["low", "high", "max"],
        ));

        let rendered = render(&models, &[], None);
        assert!(rendered.used_slots <= MAX_GATEWAY_MODELS);
        let ids: Vec<&str> = rendered.models_value["list"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["modelId"].as_str().unwrap())
            .collect();
        assert!(ids.contains(&"gemini-4-neon-high"));
        assert!(ids.contains(&"gemini-helium@medium"));
        assert!(ids.contains(&"gemini-helium@high"));
        assert!(ids.contains(&"gemini-helium@xhigh"));
        let flash: Vec<&str> = rendered.models_value["tiers"]["flash"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert!(flash.contains(&"gemini-helium@medium"));
    }
}
