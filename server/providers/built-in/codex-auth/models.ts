import type { JsonValue } from "cursor-byok:provider";
import type { ModelDefinition, ModelSnapshot, ModelSupport } from "cursor-byok:model";
import { accountData, accountHeaders } from "./resources.ts";

const MODELS_URL = "https://chatgpt.com/backend-api/codex/models?client_version=1.0.0";

/**
 * Codex models default to a ~272K context window (`context_window`) but accept up to
 * `max_context_window`; the Context picker spans that whole range. This is the fallback when
 * discovery omits both.
 */
const CODEX_CONTEXT_WINDOW = 272_000;

function object(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? value as Record<string, unknown>
    : null;
}

function text(value: unknown): string | null {
  return typeof value === "string" && value.trim() ? value.trim() : null;
}

function positiveInteger(value: unknown): number | null {
  const parsed = typeof value === "number"
    ? value
    : typeof value === "string"
    ? Number(value)
    : NaN;
  return Number.isFinite(parsed) && parsed > 0 ? Math.floor(parsed) : null;
}

function parseReasoningEfforts(model: Record<string, unknown>): string[] {
  const source = model.supported_reasoning_levels ??
    model.supportedReasoningLevels ??
    model.reasoning_levels ??
    model.reasoningLevels ??
    model.supported_reasoning_efforts ??
    model.supportedReasoningEfforts ??
    model.reasoning_efforts ??
    model.reasoningEfforts;
  if (!Array.isArray(source)) return [];
  const values = source.flatMap((item) => {
    if (typeof item === "string") return [item.trim()];
    const entry = object(item);
    const value = text(entry?.effort ?? entry?.id ?? entry?.value ?? entry?.name);
    return value ? [value] : [];
  }).filter(Boolean);
  return [...new Set(values)];
}

/** Daybreak: OpenAI's approval-gated cyber access programs, selected per request. */
export const DAYBREAK_BLUE = "daybreak_blue";
export const DAYBREAK_RED = "daybreak_red";

const DAYBREAK_PROGRAMS: ReadonlyArray<{ program: string; suffix: string; label: string }> = [
  { program: DAYBREAK_BLUE, suffix: "daybreak-blue", label: "Daybreak Blue" },
  { program: DAYBREAK_RED, suffix: "daybreak-red", label: "Daybreak Red" },
];

/** The cyber access programs that `available_access_programs.cyber` lists for this account. */
function cyberPrograms(model: Record<string, unknown>): string[] {
  const programs = object(model.available_access_programs ?? model.availableAccessPrograms);
  const availability = text(
    programs?.daybreak_availability ?? programs?.daybreakAvailability,
  )?.toLowerCase();
  if (availability && availability !== "available") return [];
  const cyber = programs?.cyber;
  return Array.isArray(cyber)
    ? cyber.filter((item): item is string => typeof item === "string")
    : [];
}

function serviceTierIds(model: Record<string, unknown>): string[] {
  const tiers = model.service_tiers ?? model.serviceTiers;
  const ids = Array.isArray(tiers)
    ? tiers.flatMap((tier) => {
      const id = text(object(tier)?.id);
      return id ? [id] : [];
    })
    : [];
  const defaultTier = text(model.default_service_tier ?? model.defaultServiceTier);
  if (defaultTier && !ids.includes(defaultTier)) {
    ids.push(defaultTier);
  }
  const speedTiers = model.additional_speed_tiers ?? model.additionalSpeedTiers;
  if (
    Array.isArray(speedTiers) &&
    speedTiers.some((tier) => typeof tier === "string" && tier.toLowerCase() === "fast") &&
    !ids.includes("priority")
  ) {
    ids.push("priority");
  }
  return ids;
}

function supportsImageInput(model: Record<string, unknown>): boolean {
  const modalities = model.input_modalities ?? model.inputModalities;
  if (!Array.isArray(modalities) || modalities.length === 0) return true;
  return modalities.some(
    (item) => typeof item === "string" && item.toLowerCase().includes("image"),
  );
}

function finiteNumber(value: unknown): number | null {
  if (typeof value === "number" && Number.isFinite(value)) return value;
  if (typeof value === "string" && value.trim()) {
    const parsed = Number(value);
    return Number.isFinite(parsed) ? parsed : null;
  }
  return null;
}

function modelId(value: unknown): string | null {
  if (typeof value === "string") return text(value);
  const model = object(value);
  return model ? text(model.slug ?? model.id ?? model.model ?? model.name) : null;
}

export function parseOfficialModels(body: unknown): ModelDefinition[] {
  const root = object(body);
  const source = root?.models ?? root?.data ?? body;
  if (!Array.isArray(source)) {
    throw new Error("Codex model discovery response does not contain a model list");
  }
  const seen = new Set<string>();
  const entries: Array<{ model: ModelDefinition; priority: number | null; order: number }> = [];
  let order = 0;
  for (const raw of source) {
    const model = object(raw);
    if (!model || model.supported_in_api === false || model.supportedInApi === false) continue;
    const visibility = text(model.visibility)?.toLowerCase();
    if (visibility === "hidden" || visibility === "hide" || visibility === "none") continue;
    const id = modelId(model);
    if (!id || seen.has(id)) continue;
    seen.add(id);
    const efforts = parseReasoningEfforts(model);
    const description = text(model.description);
    const maxOutputTokens = positiveInteger(
      model.max_output_tokens ?? model.maxOutputTokens ?? model.max_completion_tokens ??
        model.maxCompletionTokens,
    );
    const contextWindow = Math.max(
      positiveInteger(
        model.context_window ?? model.contextWindow ?? model.context_length ??
          model.contextLength ?? model.max_input_tokens ?? model.maxInputTokens,
      ) ?? CODEX_CONTEXT_WINDOW,
      positiveInteger(model.max_context_window ?? model.maxContextWindow) ?? 0,
    );
    const displayName =
      text(model.display_name ?? model.displayName ?? model.title ?? model.name) ?? id;
    const serviceTiers = serviceTierIds(model);
    const defaultEffort = text(model.default_reasoning_level ?? model.defaultReasoningLevel);
    const multiAgentReasoningEffort = text(
      model.multi_agent_reasoning_effort ?? model.multiAgentReasoningEffort,
    );
    const priority = finiteNumber(model.priority);
    const options = {
      ...(efforts.length
        ? {
          efforts,
          ...(defaultEffort && efforts.includes(defaultEffort) ? { defaultEffort } : {}),
        }
        : {}),
      ...(serviceTiers.includes("priority") ? { fast: true } : {}),
    };
    const shared = {
      ...(description ? { description } : {}),
      ...(maxOutputTokens !== null ? { maxOutputTokens } : {}),
      contextWindow,
      capabilities: { images: supportsImageInput(model) },
      ...(Object.keys(options).length ? { options } : {}),
    };
    const basePrivateData: Record<string, JsonValue> = {
      reasoningEfforts: efforts,
      serviceTiers,
      ...(multiAgentReasoningEffort ? { multiAgentReasoningEffort } : {}),
    };
    entries.push({
      model: {
        id,
        displayName,
        ...shared,
        privateData: basePrivateData,
      },
      priority,
      order: order++,
    });
    const programs = cyberPrograms(model);
    for (const { program, suffix, label } of DAYBREAK_PROGRAMS) {
      if (!programs.includes(program)) continue;
      entries.push({
        model: {
          id: `${id}-${suffix}`,
          displayName: `${displayName} ${label}`,
          ...shared,
          privateData: {
            ...basePrivateData,
            upstreamId: id,
            cyberAccessProgram: program,
          },
        },
        priority,
        order: order++,
      });
    }
  }
  const defaultModel = modelId(
    root?.default_model ??
      root?.defaultModel ??
      root?.default_model_slug ??
      root?.defaultModelSlug ??
      root?.primary_model ??
      root?.primaryModel,
  );
  // Put the upstream default model first, then follow Codex's ascending priority order.
  entries.sort((left, right) => {
    const defaultDiff = Number(right.model.id === defaultModel) -
      Number(left.model.id === defaultModel);
    if (defaultDiff !== 0) return defaultDiff;
    const leftPriority = left.priority ?? Number.MAX_SAFE_INTEGER;
    const rightPriority = right.priority ?? Number.MAX_SAFE_INTEGER;
    if (leftPriority !== rightPriority) return leftPriority - rightPriority;
    return left.order - right.order;
  });
  return entries.map((entry) => entry.model);
}

export function reasoningEfforts(model: ModelSnapshot): string[] {
  const data = object(model.privateData);
  const efforts = data?.reasoningEfforts;
  return Array.isArray(efforts) ? efforts.filter((item) => typeof item === "string") : [];
}

/**
 * Resolves a selected effort to the value sent on an ordinary Codex Responses API request,
 * matching `codex-rs/protocol/src/openai_models/reasoning_effort.rs`:
 * - `"ultra"` is a UI/multi-agent alias and maps to `multi_agent_reasoning_effort` (if supported
 *   and non-ultra), else `"max"`, else the highest supported non-ultra effort, else `"medium"`.
 * - `"persistent"` maps to `"disabled"` on the wire.
 */
export function resolveReasoningEffort(
  model: ModelSnapshot,
  effort: string | null,
): string | null {
  if (effort === null) return null;
  const normalized = effort.trim().toLowerCase();
  if (!normalized) return null;
  const efforts = reasoningEfforts(model).map((item) => item.toLowerCase());
  if (normalized === "persistent" || normalized === "disabled") return "disabled";
  if (normalized === "ultra") {
    const multiAgent = text(object(model.privateData)?.multiAgentReasoningEffort)?.toLowerCase();
    if (
      multiAgent && multiAgent !== "ultra" && multiAgent !== "persistent" &&
      efforts.includes(multiAgent)
    ) {
      return multiAgent;
    }
    if (efforts.includes("max")) return "max";
    for (let index = efforts.length - 1; index >= 0; index--) {
      const candidate = efforts[index];
      if (candidate !== "ultra" && candidate !== "persistent") return candidate;
    }
    return "medium";
  }
  return efforts.includes(normalized) ? normalized : null;
}

export function upstreamModel(
  model: ModelSnapshot,
): { id: string; cyberAccessProgram: string | null; offersPriority: boolean } {
  const data = object(model.privateData);
  const serviceTiers = data?.serviceTiers;
  return {
    id: text(data?.upstreamId) ?? model.id,
    cyberAccessProgram: text(data?.cyberAccessProgram),
    offersPriority: Array.isArray(serviceTiers) && serviceTiers.includes("priority"),
  };
}

export const codexModels: ModelSupport = {
  list: async ({ resource }, context): Promise<ModelDefinition[]> => {
    if (!resource) throw new Error("add a ChatGPT account before syncing Codex models");
    const data = accountData(resource);
    const response = await context.network.fetch(MODELS_URL, {
      method: "GET",
      headers: accountHeaders(data),
    });
    if (response.status < 200 || response.status >= 300) {
      throw new Error(`Codex model discovery failed (HTTP ${response.status}): ${response.body}`);
    }
    let body: unknown;
    try {
      body = JSON.parse(response.body) as JsonValue;
    } catch {
      throw new Error("Codex model discovery returned invalid JSON");
    }
    const models = parseOfficialModels(body);
    if (models.length === 0) {
      throw new Error("Codex model discovery returned no supported models");
    }
    return models;
  },
};
