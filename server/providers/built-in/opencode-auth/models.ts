import type { JsonValue, ProviderContext } from "cursor-byok:provider";
import type { ModelDefinition, ModelSupport } from "cursor-byok:model";
import type { ResourceSnapshot } from "cursor-byok:resource";
import { accountData, authHeaders, MODELS_URL } from "./resources.ts";

export type Lane = "chat" | "responses";

export type CatalogEntry = {
  id: string;
  name: string;
  lane: Lane;
  description?: string;
  images?: boolean;
  contextWindow?: number;
  maxOutputTokens?: number;
  efforts?: string[];
};

/**
 * Fallback family routing when a catalog entry omits `recommended_api` / `api`:
 * Grok, GPT, Muse Spark, SubQ Savant, and Tinsel use /responses; other chat models
 * route through /chat/completions.
 */
const FAMILIES: { match: RegExp; lane: Lane }[] = [
  { match: /^(grok|gpt|muse[-_]?spark|subq[-_]?savant|tinsel[-_]?alpha)/i, lane: "responses" },
];

// Fallback catalog when /inference/go/v1/models cannot be reached.
const CURATED: CatalogEntry[] = [
  { id: "glm-5.4", name: "GLM 5.4", lane: "chat", images: true, contextWindow: 1_000_000, maxOutputTokens: 131_072, efforts: ["low", "high", "max"] },
  { id: "glm-5.3", name: "GLM 5.3", lane: "chat", contextWindow: 1_000_000, maxOutputTokens: 131_072, efforts: ["low", "high", "max"] },
  { id: "glm-5.3-flash", name: "GLM 5.3 Flash", lane: "chat", images: true, contextWindow: 1_000_000, maxOutputTokens: 131_072, efforts: ["low", "high", "max"] },
  { id: "kimi-k3.1-pro", name: "Kimi K3.1 Pro", lane: "chat", images: true, contextWindow: 1_048_576, maxOutputTokens: 1_048_576, efforts: ["low", "high", "max"] },
  { id: "kimi-k3", name: "Kimi K3", lane: "chat", images: true, contextWindow: 1_048_576, maxOutputTokens: 1_048_576, efforts: ["max"] },
  { id: "minimax-m4", name: "MiniMax M4", lane: "chat", images: true, contextWindow: 1_000_000, maxOutputTokens: 262_144, efforts: ["low", "medium", "high", "xhigh", "max"] },
  { id: "minimax-m3.1-flash", name: "MiniMax M3.1 Flash", lane: "chat", images: true, contextWindow: 1_000_000, maxOutputTokens: 524_288, efforts: ["low", "medium", "high", "xhigh", "max"] },
  { id: "minimax-m3", name: "MiniMax M3", lane: "chat", images: true, contextWindow: 1_000_000, maxOutputTokens: 131_072, efforts: [] },
  { id: "qwen4-max", name: "Qwen4 Max", lane: "chat", images: true, contextWindow: 1_000_000, maxOutputTokens: 262_144, efforts: ["low", "high", "xhigh"] },
  { id: "qwen3.8-max", name: "Qwen3.8 Max", lane: "chat", images: true, contextWindow: 1_000_000, maxOutputTokens: 131_072, efforts: ["low", "medium", "xhigh"] },
  { id: "qwen3.8-flash", name: "Qwen3.8 Flash", lane: "chat", images: true, contextWindow: 1_000_000, maxOutputTokens: 131_072, efforts: ["low", "medium", "xhigh"] },
  { id: "qwen3.7-plus", name: "Qwen3.7 Plus", lane: "chat", images: true, contextWindow: 1_000_000, maxOutputTokens: 65_536, efforts: [] },
  { id: "deepseek-v4.1-flash", name: "DeepSeek V4.1 Flash", lane: "chat", images: true, contextWindow: 1_000_000, maxOutputTokens: 384_000, efforts: ["low", "high", "max"] },
  { id: "deepseek-v4-pro", name: "DeepSeek V4 Pro", lane: "chat", contextWindow: 1_000_000, maxOutputTokens: 384_000, efforts: ["high", "max"] },
  { id: "mimo-v2.6-pro", name: "MiMo V2.6 Pro", lane: "chat", images: true, contextWindow: 1_048_576, maxOutputTokens: 131_072, efforts: [] },
  { id: "mimo-v2.6-flash", name: "MiMo V2.6 Flash", lane: "chat", images: true, contextWindow: 1_048_576, maxOutputTokens: 131_072, efforts: [] },
  { id: "longcat-2.5", name: "LongCat 2.5", lane: "chat", images: true, contextWindow: 1_000_000, maxOutputTokens: 262_144, efforts: [] },
  { id: "step-5", name: "Step 5", lane: "chat", images: true, contextWindow: 1_000_000, maxOutputTokens: 65_536, efforts: [] },
  { id: "hy4", name: "Hy4", lane: "chat", images: true, contextWindow: 1_048_576, maxOutputTokens: 65_536, efforts: ["none", "high"] },
  { id: "hy4-flash", name: "Hy4 Flash", lane: "chat", images: true, contextWindow: 1_048_576, maxOutputTokens: 65_536, efforts: ["none", "high"] },
  { id: "claude-haiku-5-5", name: "Claude Haiku 5.5", lane: "chat", images: true, contextWindow: 1_000_000, maxOutputTokens: 128_000, efforts: ["low", "medium", "high", "xhigh", "max"] },
  { id: "gemini-4-argon", name: "Gemini 4 Argon", lane: "chat", images: true, contextWindow: 1_048_576, maxOutputTokens: 65_536, efforts: ["low", "medium", "high"] },
  { id: "beam-contributor", name: "Beam Contributor", lane: "chat", contextWindow: 1_048_576, maxOutputTokens: 131_072, efforts: ["low", "medium", "high", "xhigh", "max"] },
  { id: "iceman-contributor-free", name: "Iceman Contributor Free", lane: "chat", contextWindow: 262_144, maxOutputTokens: 131_072, efforts: [] },
  { id: "grok-4.7", name: "Grok 4.7", lane: "responses", images: true, contextWindow: 500_000, maxOutputTokens: 500_000, efforts: ["low", "medium", "high", "xhigh"] },
  { id: "gpt-6-luna", name: "GPT 6 Luna", lane: "responses", images: true, contextWindow: 1_050_000, maxOutputTokens: 128_000, efforts: ["none", "low", "medium", "high", "xhigh", "max"] },
  { id: "gpt-5.6-luna", name: "GPT 5.6 Luna", lane: "responses", images: true, contextWindow: 1_050_000, maxOutputTokens: 128_000, efforts: ["none", "low", "medium", "high", "xhigh", "max"] },
  { id: "muse-spark-1.3-contributor", name: "Muse Spark 1.3 Contributor", lane: "responses", images: true, contextWindow: 1_048_576, maxOutputTokens: 131_072, efforts: ["minimal", "low", "medium", "high", "xhigh"] },
  { id: "muse-spark-1.2-contributor", name: "Muse Spark 1.2 Contributor", lane: "responses", images: true, contextWindow: 1_048_576, maxOutputTokens: 131_072, efforts: ["minimal", "low", "medium", "high", "xhigh"] },
  { id: "subq-savant-1.4-free", name: "SubQ Savant 1.4 Free", lane: "responses", images: true, contextWindow: 4_194_304, maxOutputTokens: 4_194_304, efforts: ["low", "high", "max"] },
];

/** Default effort levels when a catalog entry omits `capabilities.reasoning.effort`. */
export const LANE_EFFORTS: Record<Lane, string[]> = {
  chat: ["low", "high", "max"],
  responses: ["low", "medium", "high", "xhigh"],
};

function object(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? value as Record<string, unknown>
    : null;
}

function text(value: unknown): string | null {
  return typeof value === "string" && value.trim() ? value.trim() : null;
}

function positiveInt(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value) && value > 0
    ? Math.floor(value)
    : undefined;
}

export function laneForModel(modelId: string): Lane {
  const base = modelId.replace(/\([^()]+\)\s*$/, "").trim();
  for (const family of FAMILIES) {
    if (family.match.test(base)) return family.lane;
  }
  const curated = CURATED.find((entry) => entry.id === base);
  return curated?.lane ?? "chat";
}

function laneFromMetadata(entry: Record<string, unknown>, id: string): Lane {
  const recommended = text(entry.recommended_api)?.toLowerCase();
  if (recommended === "responses") return "responses";
  if (recommended === "chat-completions") return "chat";
  const apis = object(entry.api);
  if (apis && "responses" in apis && !("chat-completions" in apis)) return "responses";
  return laneForModel(id);
}

export function supportsImagesFromMetadata(entry: Record<string, unknown>, id: string): boolean {
  const modalities = object(entry.modalities);
  const input = modalities?.input;
  if (Array.isArray(input)) {
    return input.some((mode) =>
      typeof mode === "string" && mode.toLowerCase().startsWith("image")
    );
  }
  const curated = CURATED.find((item) => item.id === id);
  if (curated?.images !== undefined) return curated.images;
  return /-vl|-vision|vision/i.test(id);
}

function parseEfforts(entry: Record<string, unknown>): string[] | undefined {
  const capabilities = object(entry.capabilities);
  if (!capabilities) return undefined;
  const reasoning = object(capabilities.reasoning);
  if (!reasoning) return [];
  if (Array.isArray(reasoning.effort)) {
    return reasoning.effort
      .filter((item): item is string => typeof item === "string" && item.trim() !== "")
      .map((item) => item.trim().toLowerCase());
  }
  return [];
}

function displayNameFor(id: string, fallbackList: readonly CatalogEntry[] = CURATED): string {
  const curated = fallbackList.find((entry) => entry.id === id);
  if (curated) return curated.name;
  return id
    .split(/[-_]/)
    .map((part) => (part ? part[0].toUpperCase() + part.slice(1) : part))
    .join(" ");
}

export function modelDefinition(
  entry: CatalogEntry,
  defaultEfforts: Record<Lane, string[]> = LANE_EFFORTS,
): ModelDefinition {
  const efforts = entry.efforts ?? defaultEfforts[entry.lane];
  const privateData: Record<string, JsonValue> = {
    lane: entry.lane,
    ...(entry.efforts !== undefined ? { efforts: entry.efforts } : {}),
  };
  return {
    id: entry.id,
    displayName: entry.name,
    ...(entry.description ? { description: entry.description } : {}),
    ...(entry.contextWindow ? { contextWindow: entry.contextWindow } : {}),
    ...(entry.maxOutputTokens ? { maxOutputTokens: entry.maxOutputTokens } : {}),
    ...(efforts.length > 0 ? { options: { efforts } } : {}),
    privateData,
    ...(entry.images ? { capabilities: { images: true } } : {}),
  };
}

/**
 * Parses OpenCode `/inference/[go/]v1/models` responses, filtering out non-chat types
 * (`decision`, `embedding`, `video`, `realtime`, `transcription`) and preserving
 * upstream lane, modality, context/output limits, and per-model effort lists.
 */
export function parseOpenCodeCatalog(
  body: unknown,
  options: {
    filter?: (id: string) => boolean;
    fallbackList?: readonly CatalogEntry[];
    defaultEfforts?: Record<Lane, string[]>;
  } = {},
): ModelDefinition[] {
  const parsed = object(body);
  const rawList = Array.isArray(body)
    ? body
    : Array.isArray(parsed?.data)
    ? parsed.data
    : Array.isArray(parsed?.models)
    ? parsed.models
    : [];
  const fallbackList = options.fallbackList ?? CURATED;
  const defaultEfforts = options.defaultEfforts ?? LANE_EFFORTS;
  const seen = new Set<string>();
  const models: ModelDefinition[] = [];

  for (const item of rawList) {
    if (typeof item === "string") {
      const id = item.trim();
      if (!id || seen.has(id) || (options.filter && !options.filter(id))) continue;
      seen.add(id);
      const lane = laneForModel(id);
      models.push(
        modelDefinition({ id, name: displayNameFor(id, fallbackList), lane }, defaultEfforts),
      );
      continue;
    }
    const entry = object(item);
    if (!entry) continue;
    const type = text(entry.type)?.toLowerCase();
    if (type && type !== "chat") continue;
    const id = text(entry.id);
    if (!id || seen.has(id) || (options.filter && !options.filter(id))) continue;
    seen.add(id);

    const lane = laneFromMetadata(entry, id);
    const limit = object(entry.limit);
    const efforts = parseEfforts(entry);
    models.push(
      modelDefinition(
        {
          id,
          name: text(entry.name) ?? displayNameFor(id, fallbackList),
          lane,
          description: text(entry.description) ?? undefined,
          images: supportsImagesFromMetadata(entry, id),
          contextWindow: positiveInt(limit?.context),
          maxOutputTokens: positiveInt(limit?.output),
          ...(efforts !== undefined ? { efforts } : {}),
        },
        defaultEfforts,
      ),
    );
  }
  return models;
}

const EFFORT_SCALE = ["none", "minimal", "low", "medium", "high", "xhigh", "max"] as const;

function effortRank(effort: string): number {
  const normalized = effort.toLowerCase();
  if (normalized === "off") return 0;
  if (normalized === "ultra") return EFFORT_SCALE.indexOf("max");
  return EFFORT_SCALE.indexOf(normalized as (typeof EFFORT_SCALE)[number]);
}

/**
 * Maps a requested effort onto the target model's supported effort list.
 * Returns `null` when the model declares `efforts: []` (no reasoning effort control).
 */
export function clampEffortToSupported(
  effort: string | null,
  supported: readonly string[],
): string | null {
  if (effort === null || supported.length === 0) return null;
  const normalized = effort.trim().toLowerCase();
  if (!normalized) return null;
  if (supported.includes(normalized)) return normalized;
  if (normalized === "off" && supported.includes("none")) return "none";
  if (normalized === "ultra" && supported.includes("max")) return "max";
  const target = effortRank(normalized);
  if (target < 0) return supported[0];
  let best = supported[0];
  let bestDist = Infinity;
  for (const candidate of supported) {
    const rank = effortRank(candidate);
    if (rank < 0) continue;
    const dist = Math.abs(rank - target);
    // On tie (e.g. medium between low and high), prefer the higher tier to match zenEffort.
    if (dist < bestDist || (dist === bestDist && rank > effortRank(best))) {
      best = candidate;
      bestDist = dist;
    }
  }
  return best;
}

async function fetchCatalog(
  resource: ResourceSnapshot,
  context: ProviderContext,
): Promise<ModelDefinition[]> {
  const data = accountData(resource);
  const response = await context.network.fetch(MODELS_URL, {
    method: "GET",
    headers: authHeaders(data.apiKey),
  });
  if (response.status !== 200) return [];
  return parseOpenCodeCatalog(JSON.parse(response.body));
}

export const opencodeModels: ModelSupport = {
  async list(input, context) {
    if (input.resource) {
      try {
        const models = await fetchCatalog(input.resource, context);
        if (models.length) return models;
      } catch {
        // Falls back to the curated list when the catalog endpoint fails.
      }
    }
    return CURATED.map((entry) => modelDefinition(entry));
  },
};
