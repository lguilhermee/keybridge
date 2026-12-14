import type { JsonValue } from "cursor-byok:provider";
import type { ModelDefinition, ModelSnapshot, ModelSupport } from "cursor-byok:model";
import {
  accountData,
  ANTHROPIC_VERSION,
  apiAuthHeaders,
  CLAUDE_CLI_VERSION,
  oauthHeaders,
} from "./resources.ts";

/** Claude Code's model catalog endpoint; it lists every model the signed-in organization can call. */
export const MODELS_URL = "https://api.anthropic.com/v1/models?beta=true&limit=1000";

/** Effort levels in the order Anthropic's `capabilities.effort` reports them. */
const EFFORT_LEVELS = ["low", "medium", "high", "xhigh", "max"] as const;

/** Models that accept `speed: "fast"`; other models reject it, so they run at standard speed. */
export const FAST_MODE_MODELS: ReadonlySet<string> = new Set([
  "claude-opus-5-5",
  "claude-opus-5",
  "claude-fable-5-2",
  "claude-mythos-5-2",
]);

/** Request shape a model accepts, read from its Models API `capabilities`. */
export type ClaudeModelTraits = {
  /** Accepts `thinking: {type: "adaptive"}`. */
  adaptiveThinking: boolean;
  /** Accepts `thinking: {type: "enabled", budget_tokens}`. */
  budgetThinking: boolean;
  /** Accepted `output_config.effort` levels; empty when effort is unsupported. */
  efforts: string[];
};

function object(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? value as Record<string, unknown>
    : null;
}

function text(value: unknown): string | null {
  return typeof value === "string" && value.trim() ? value.trim() : null;
}

function positiveInteger(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) && value > 0
    ? Math.floor(value)
    : null;
}

function supported(value: unknown): boolean {
  return object(value)?.supported === true;
}

function traitsOf(capabilities: Record<string, unknown> | null): ClaudeModelTraits {
  const thinking = object(capabilities?.thinking);
  const thinkingTypes = object(thinking?.types);
  const effort = object(capabilities?.effort);
  return {
    adaptiveThinking: supported(thinking) && supported(thinkingTypes?.adaptive),
    budgetThinking: supported(thinking) && supported(thinkingTypes?.enabled),
    efforts: supported(effort) ? EFFORT_LEVELS.filter((level) => supported(effort?.[level])) : [],
  };
}

export function parseClaudeModels(body: unknown): ModelDefinition[] {
  const data = object(body)?.data;
  if (!Array.isArray(data)) {
    throw new Error("Claude model discovery response does not contain a model list");
  }
  const seen = new Set<string>();
  const models: ModelDefinition[] = [];
  for (const raw of data) {
    const model = object(raw);
    const id = text(model?.id);
    if (!model || !id || seen.has(id)) continue;
    seen.add(id);
    const capabilities = object(model.capabilities);
    const traits = traitsOf(capabilities);
    const contextWindow = positiveInteger(model.max_input_tokens);
    const maxOutputTokens = positiveInteger(model.max_tokens);
    const options = {
      ...(traits.efforts.length ? { efforts: traits.efforts } : {}),
      ...(FAST_MODE_MODELS.has(id) ? { fast: true } : {}),
    };
    models.push({
      id,
      displayName: text(model.display_name) ?? id,
      ...(maxOutputTokens !== null ? { maxOutputTokens } : {}),
      ...(contextWindow !== null ? { contextWindow } : {}),
      capabilities: { images: supported(capabilities?.image_input) },
      ...(Object.keys(options).length ? { options } : {}),
      privateData: traits as unknown as JsonValue,
    });
  }
  return models;
}

export function modelTraits(model: ModelSnapshot): ClaudeModelTraits {
  const data = object(model.privateData);
  const efforts = Array.isArray(data?.efforts)
    ? data.efforts.filter((item): item is string => typeof item === "string")
    : [];
  return {
    adaptiveThinking: data?.adaptiveThinking === true,
    budgetThinking: data?.budgetThinking === true,
    efforts,
  };
}

export const claudeModels: ModelSupport = {
  async list({ resource }, context) {
    if (!resource) throw new Error("add a Claude account before syncing Claude models");
    const data = accountData(resource);
    const response = await context.network.fetch(MODELS_URL, {
      method: "GET",
      headers: data.apiKey
        ? {
          ...apiAuthHeaders(data),
          "anthropic-version": ANTHROPIC_VERSION,
          "user-agent": `claude-cli/${CLAUDE_CLI_VERSION} (external, cli)`,
          accept: "application/json",
        }
        : { ...oauthHeaders(data.accessToken, true), accept: "application/json" },
    });
    if (response.status < 200 || response.status >= 300) {
      throw new Error(`Claude model discovery failed (HTTP ${response.status}): ${response.body}`);
    }
    let body: unknown;
    try {
      body = JSON.parse(response.body);
    } catch {
      throw new Error("Claude model discovery returned invalid JSON");
    }
    const models = parseClaudeModels(body);
    if (models.length === 0) throw new Error("Claude model discovery returned no models");
    return models;
  },
};
