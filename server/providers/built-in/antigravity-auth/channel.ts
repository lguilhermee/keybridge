import type {
  ChannelInvokeInput,
  ChannelOutput,
  ChannelResult,
  ChannelSupport,
  LlmContentPart,
  LlmMessage,
  LlmRequest,
} from "cursor-byok:channel";
import type { JsonValue, NetworkEventStream, ProviderContext } from "cursor-byok:provider";
import type { ResourcePatch } from "cursor-byok:resource";
import { HttpError } from "cursor-byok:protocol/openai-chat";
import {
  ANTIGRAVITY_CLIENT_HEADERS,
  ANTIGRAVITY_ENDPOINTS,
  ANTIGRAVITY_USER_AGENT,
  antigravityModels,
  gemini4Family,
  supportsPriorityLatency,
  tierModelId,
} from "./models.ts";
import {
  type AccountData,
  accountData,
  exhaustedUntil,
  isModelDisabledForAccount,
  isTokenExpired,
  isTosViolation,
  quotaExhaustedPatch,
  type QuotaFamily,
  quotaFamily,
  refreshAccount,
  RESOURCE_TYPE,
  tosViolationMessage,
} from "./resources.ts";
import { generateAntigravityImage } from "./images.ts";
import {
  ANTIGRAVITY_IDENTITY,
  buildCallIdMap,
  buildToolNameMap,
  type CallIdMap,
  deriveSessionSeed,
  EMPTY_CALL_ID_MAP,
  EMPTY_TOOL_NAME_MAP,
  firstUserMessageText,
  mapCallIdForward,
  mapCallIdReverse,
  mapToolNameForward,
  mapToolNameReverse,
  sanitizeContentText,
  sanitizeSystemPrompt,
  sanitizeToolDescription,
  sanitizeToolResultText,
  type ToolNameMap,
} from "./sanitize.ts";

export {
  ANTIGRAVITY_IDENTITY,
  buildCallIdMap,
  buildToolNameMap,
  deriveSessionSeed,
  mapCallIdForward,
  mapCallIdReverse,
  mapToolNameForward,
  mapToolNameReverse,
  sanitizeContentText,
  sanitizeSystemPrompt,
  sanitizeToolDescription,
  sanitizeToolResultText,
};

export function isQuotaError(error: string): boolean {
  const message = error.toLowerCase();
  return message.includes("resource_exhausted") ||
    message.includes("quota_exceeded") ||
    message.includes("quota_exhausted") ||
    message.includes("rate_limit_exceeded") ||
    message.includes("rate limit") ||
    message.includes("model_capacity_exhausted") ||
    message.includes("too many requests") ||
    message.includes("429");
}

function isQuotaHttpError(error: HttpError): boolean {
  if (error.status === 429) return true;
  const body = error.body.toLowerCase();
  return body.includes("resource_exhausted") ||
    body.includes("quota_exceeded") ||
    body.includes("quota_exhausted") ||
    body.includes("rate_limit_exceeded") ||
    body.includes("rate limit") ||
    body.includes("model_capacity_exhausted") ||
    body.includes("user rate limit exceeded") ||
    body.includes("too many requests");
}

/** Waits allowed on one account before failing over, matching gemini-cli's 5s→30s backoff. */
const RATE_LIMIT_ATTEMPTS = 3;
const RATE_LIMIT_INITIAL_DELAY_MS = 5_000;
const RATE_LIMIT_MAX_DELAY_MS = 30_000;
/** How long an exhausted quota pool is parked when Google gives no reset delay. */
const QUOTA_COOLDOWN_MS = 60_000;

export type RateLimit = { retryable: boolean; retryAfterMs: number | null };

/** Parses Google durations: `1.5s`, `500ms`, and Go-style `3h20m0s`. */
export function parseGoogleDuration(value: unknown): number | null {
  if (typeof value !== "string") return null;
  const match = /^\s*(?:([0-9.]+)h)?(?:([0-9.]+)m(?!s))?(?:([0-9.]+)(ms|s))?\s*$/.exec(value);
  if (!match || (!match[1] && !match[2] && !match[3])) return null;
  const seconds = Number(match[3] ?? 0);
  const ms = Number(match[1] ?? 0) * 3_600_000 + Number(match[2] ?? 0) * 60_000 +
    (match[4] === "ms" ? seconds : seconds * 1000);
  return Number.isFinite(ms) ? Math.round(ms) : null;
}

/**
 * Classifies a CloudCode 429 body the way Google's gemini-cli does: QUOTA_EXHAUSTED,
 * `limit: 0`, and RATE_LIMIT_EXCEEDED without a delay are exhausted quota; a 429 without
 * details or with a short RetryInfo delay is a temporary throttle worth retrying.
 */
export function classifyRateLimit(body: string): RateLimit {
  let error: Record<string, unknown> | null = null;
  try {
    const parsed = JSON.parse(body);
    if (isPlainObject(parsed) && isPlainObject(parsed.error)) error = parsed.error;
  } catch {
    // Non-JSON bodies fall back to text matching below.
  }
  const message = typeof error?.message === "string" ? error.message : body;
  const details = Array.isArray(error?.details) ? error.details.filter(isPlainObject) : [];
  const typed = (suffix: string) =>
    details.find((detail) => String(detail["@type"] ?? "").endsWith(suffix));
  const errorInfo = typed("google.rpc.ErrorInfo");
  const metadata = isPlainObject(errorInfo?.metadata) ? errorInfo.metadata : {};
  const reason = typeof errorInfo?.reason === "string" ? errorInfo.reason : null;
  const retryAfterMs = parseGoogleDuration(typed("google.rpc.RetryInfo")?.retryDelay) ??
    parseGoogleDuration(metadata.quotaResetDelay) ??
    parseGoogleDuration(/retry in ((?:[0-9.]+h)?(?:[0-9.]+m(?!s))?(?:[0-9.]+(?:ms|s))?)/i.exec(message)?.[1]);

  const exhausted = reason === "QUOTA_EXHAUSTED" ||
    reason === "INSUFFICIENT_G1_CREDITS_BALANCE" ||
    (reason === "RATE_LIMIT_EXCEEDED" && retryAfterMs === null) ||
    /limit:\s*0(?!\d|\.\d)/i.test(message);
  const retryable = !exhausted &&
    (retryAfterMs === null || retryAfterMs <= RATE_LIMIT_MAX_DELAY_MS);
  return { retryable, retryAfterMs };
}

/**
 * Patch for a rate-limited call. A temporary throttle leaves the account untouched: retries
 * already waited it out and the next request may succeed. Exhausted quota parks only the
 * model's pool for Google's reset delay, so the account's other pool keeps serving.
 */
export function rateLimitPatch(
  data: AccountData,
  family: QuotaFamily,
  body: string,
): ResourcePatch | null {
  const limit = classifyRateLimit(body);
  if (limit.retryable) return null;
  return quotaExhaustedPatch(data, family, limit.retryAfterMs ?? QUOTA_COOLDOWN_MS);
}

function formatWait(ms: number): string {
  const seconds = Math.max(1, Math.ceil(ms / 1000));
  if (seconds >= 3600) return `${Math.floor(seconds / 3600)}h${Math.floor(seconds % 3600 / 60)}m`;
  if (seconds >= 60) return `${Math.ceil(seconds / 60)}m`;
  return `${seconds}s`;
}

function abortableDelay(ms: number, signal: AbortSignal): Promise<void> {
  return new Promise((resolve, reject) => {
    if (signal.aborted) return reject(signal.reason);
    const onAbort = () => {
      clearTimeout(timer);
      reject(signal.reason);
    };
    const timer = setTimeout(() => {
      signal.removeEventListener("abort", onAbort);
      resolve();
    }, ms);
    signal.addEventListener("abort", onAbort, { once: true });
  });
}

async function* replayLines(body: string): AsyncGenerator<string> {
  yield body;
}

/**
 * Opens the CloudCode stream, waiting out temporary 429 throttles on the same account
 * with jittered exponential backoff. Exhausted quota and the final throttle return the
 * 429 so the host cools this account and fails over.
 */
async function openStream(
  context: ProviderContext,
  url: string,
  init: { method: string; headers: Record<string, string>; body: string },
): Promise<NetworkEventStream> {
  let backoffMs = RATE_LIMIT_INITIAL_DELAY_MS;
  for (let attempt = 1;; attempt++) {
    const response = await context.network.stream(url, init);
    if (response.status !== 429) return response;
    const body = await readBody(response.lines);
    const limit = classifyRateLimit(body);
    if (!limit.retryable || attempt >= RATE_LIMIT_ATTEMPTS) {
      return { ...response, lines: replayLines(body) };
    }
    const jitter = backoffMs * 0.3 * (Math.random() * 2 - 1);
    await abortableDelay(limit.retryAfterMs ?? Math.max(0, backoffMs + jitter), context.signal);
    backoffMs = Math.min(RATE_LIMIT_MAX_DELAY_MS, backoffMs * 2);
  }
}

function isThoughtSignatureHttpError(error: HttpError): boolean {
  if (error.status !== 400) return false;
  const body = error.body.toLowerCase();
  return body.includes("invalid_thought_signature") ||
    body.includes("corrupted thought signature");
}

/// Finish reasons that state a policy block rather than a normal stop.
const BLOCKED_FINISH_REASONS = new Set([
  "SAFETY",
  "RECITATION",
  "BLOCKLIST",
  "PROHIBITED_CONTENT",
  "SPII",
  "IMAGE_SAFETY",
]);

function invalidResult(
  message: string,
  stateMessage: string,
  privateData?: AccountData | null,
): ChannelResult {
  return {
    status: "resource-error",
    message,
    patch: {
      ...(privateData ? { privateData: privateData as unknown as JsonValue } : {}),
      state: { status: "invalid", message: stateMessage },
    },
  };
}

async function readBody(lines: AsyncIterable<string>): Promise<string> {
  const collected: string[] = [];
  for await (const line of lines) collected.push(line);
  return collected.join("\n");
}

function resolveAntigravityModel(modelId: string): string {
  const raw = modelId.trim();
  const lower = raw.toLowerCase();

  // 1. If explicit tier or current Antigravity wire ID is specified, pass it directly.
  if (
    lower.startsWith("gemini-4-") ||
    lower.startsWith("gemini-pro-orchestrator") ||
    lower.startsWith("gemini-3.8-flash-") ||
    lower.startsWith("gemini-3.7-flash-") ||
    lower.startsWith("gemini-3.6-flash-") ||
    lower.startsWith("gemini-3.1-pro-") ||
    lower.startsWith("claude-opus-5-5") ||
    lower.startsWith("claude-sonnet-5-5") ||
    lower.startsWith("claude-opus-4-8") ||
    lower === "gemini-3.8-flash" ||
    lower === "gemini-3.7-flash" ||
    lower === "gemini-3.6-flash" ||
    lower === "gemini-2.5-flash" ||
    lower === "gemini-2.5-pro" ||
    lower === "gemini-2.0-flash" ||
    lower === "claude-sonnet-4-6" ||
    lower === "claude-sonnet-4-6-thinking" ||
    lower === "claude-opus-4-6-thinking" ||
    lower.startsWith("gemini-nano-banana") ||
    lower === "gemini-3.1-flash-image" ||
    lower === "gemini-3.1-flash-lite-image" ||
    lower === "gemini-3-pro-image" ||
    lower === "gemini-2.5-flash-image" ||
    lower === "gpt-oss-120b-medium"
  ) {
    if (lower === "gemini-3.1-pro-high") return "gemini-pro-agent";
    return raw;
  }

  // 2. Canonical Antigravity-Manager mapping for aliases
  if (
    lower === "claude-3-7-sonnet" || lower === "claude-3-5-sonnet" || lower === "claude-sonnet-4-5"
  ) {
    return "claude-sonnet-4-6";
  }
  if (lower === "claude-3-5-haiku" || lower === "claude-haiku-4") {
    return "claude-sonnet-4-6";
  }
  if (
    lower === "claude-3-7-opus" || lower === "claude-opus-4" || lower === "claude-opus-4.6" ||
    lower === "claude-opus-4-5-thinking"
  ) {
    return "claude-opus-4-6-thinking";
  }
  if (
    lower === "gpt-4" || lower === "gpt-4o" || lower === "gpt-4o-mini" || lower === "gpt-3.5-turbo"
  ) {
    return "gemini-2.5-flash";
  }
  if (lower === "gemini-2.5-flash-lite") {
    return "gemini-2.5-flash";
  }
  if (lower === "gemini-3-flash" || lower === "gemini-3.5-flash") {
    return "gemini-3.7-flash";
  }
  if (lower === "gemini-3-pro" || lower === "gemini-3.1-pro") {
    return "gemini-3.1-pro-preview";
  }
  if (lower === "gemini-3-pro-high") {
    return "gemini-pro-agent";
  }
  return raw;
}

/** Antigravity clients send Gemini 4 Argon requests without toolConfig. */
function isGeminiArgonModel(model: string): boolean {
  const lower = model.trim().toLowerCase();
  return gemini4Family(lower) === "gemini-4-argon" || lower === "gemini-pro-orchestrator-argon";
}

const SKIP_THOUGHT_SIGNATURE = "skip_thought_signature_validator";

type SignatureProvider = "gemini" | "claude" | "other";

function signatureProvider(model: string): SignatureProvider {
  const lower = model.trim().toLowerCase();
  if (lower.startsWith("gemini")) return "gemini";
  if (lower.includes("claude")) return "claude";
  return "other";
}

function signatureModelFamily(model: string): string {
  return model.trim().toLowerCase().replace(/-(?:low|medium|high|xhigh|max)$/, "");
}

function decodeBase64Bytes(value: string): Uint8Array | null {
  const trimmed = value.trim();
  if (!trimmed || trimmed === SKIP_THOUGHT_SIGNATURE) return null;
  try {
    const normalized = trimmed.replace(/-/g, "+").replace(/_/g, "/");
    const padded = normalized.padEnd(Math.ceil(normalized.length / 4) * 4, "=");
    const binary = atob(padded);
    const bytes = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
    return bytes;
  } catch {
    return null;
  }
}

/**
 * CloudCode wraps Claude's ASCII base64 thinking signature in base64 because the
 * `thoughtSignature` proto field is `bytes` (e.g. `Q0FR...` -> `CAQ...`), whereas
 * Gemini signatures decode to binary protobuf bytes (typically starting with 0x12).
 */
function looksLikeClaudeSignature(signature: string): boolean {
  const bytes = decodeBase64Bytes(signature);
  if (!bytes || bytes.length < 4) return false;
  let text = "";
  for (const byte of bytes) {
    if (byte < 0x20 || byte > 0x7e) return false;
    text += String.fromCharCode(byte);
  }
  return /^[A-Za-z0-9+/=_-]+$/.test(text);
}

function looksLikeGeminiSignature(signature: string): boolean {
  const bytes = decodeBase64Bytes(signature);
  if (!bytes || bytes.length < 4) return false;
  return !looksLikeClaudeSignature(signature);
}

/**
 * Resolves replayed thought signatures compatible with `targetModel`.
 * Matches Antigravity's `shouldStripThinking`: never replays signatures across
 * different model families or providers, and validates legacy untagged signatures
 * by wire format so prior Claude turns do not trigger Gemini INVALID_THOUGHT_SIGNATURE.
 */
function resolveReplaySignatures(
  replayVal: Record<string, unknown> | null,
  targetModel: string,
  stripThoughtSignatures: boolean,
): { messageSignature: string | null; toolCallSignatures: Record<string, string> } {
  if (stripThoughtSignatures || !replayVal) {
    return { messageSignature: null, toolCallSignatures: {} };
  }
  const targetProvider = signatureProvider(targetModel);
  if (targetProvider === "other") {
    return { messageSignature: null, toolCallSignatures: {} };
  }
  const sourceModel = typeof replayVal.model === "string" && replayVal.model.trim()
    ? replayVal.model.trim()
    : null;
  if (sourceModel) {
    if (
      signatureProvider(sourceModel) !== targetProvider ||
      signatureModelFamily(sourceModel) !== signatureModelFamily(targetModel)
    ) {
      return { messageSignature: null, toolCallSignatures: {} };
    }
  }

  const isCompatible = (sig: unknown): sig is string => {
    if (typeof sig !== "string" || !sig.trim() || sig === SKIP_THOUGHT_SIGNATURE) {
      return false;
    }
    return targetProvider === "gemini"
      ? looksLikeGeminiSignature(sig)
      : looksLikeClaudeSignature(sig);
  };

  const messageSignature = isCompatible(replayVal.thoughtSignature)
    ? replayVal.thoughtSignature
    : null;

  const toolCallSignatures: Record<string, string> = {};
  const rawCallSigs = replayVal.toolCallSignatures;
  if (rawCallSigs && typeof rawCallSigs === "object" && !Array.isArray(rawCallSigs)) {
    for (const [callId, sig] of Object.entries(rawCallSigs as Record<string, unknown>)) {
      if (isCompatible(sig)) {
        toolCallSignatures[callId] = sig;
      }
    }
  }

  return { messageSignature, toolCallSignatures };
}

function randomHex(length = 8): string {
  const array = new Uint8Array(Math.ceil(length / 2));
  crypto.getRandomValues(array);
  return Array.from(array, (byte) => byte.toString(16).padStart(2, "0")).join("").slice(0, length);
}

function generateRequestId(): string {
  return `agent/${Date.now()}/${randomHex(8)}`;
}

/**
 * Antigravity's language server sends a per-conversation `request.sessionId` so multi-turn calls
 * stay on the replica holding Gemini's implicit prefix cache. A decimal int63 digest of Cursor's
 * cacheKey gives the same per-conversation stability.
 */
const SESSION_ENCODER = new TextEncoder();
const SESSION_ID_CACHE = new Map<string, string>();
const MAX_SESSION_ID_CACHE = 512;

export async function antigravitySessionId(cacheKey: string): Promise<string> {
  const cached = SESSION_ID_CACHE.get(cacheKey);
  if (cached !== undefined) return cached;
  const digest = new Uint8Array(
    await crypto.subtle.digest(
      "SHA-256",
      SESSION_ENCODER.encode(`antigravity\0cursor-byok\0${cacheKey}`),
    ),
  );
  let value = 0n;
  for (const byte of digest.subarray(0, 8)) value = (value << 8n) | BigInt(byte);
  const id = (value & 0x7fff_ffff_ffff_ffffn).toString();
  if (SESSION_ID_CACHE.size >= MAX_SESSION_ID_CACHE) {
    const oldest = SESSION_ID_CACHE.keys().next().value;
    if (oldest !== undefined) SESSION_ID_CACHE.delete(oldest);
  }
  SESSION_ID_CACHE.set(cacheKey, id);
  return id;
}

const PROTO_TYPE_MAP: Record<string, string> = {
  string: "STRING",
  number: "NUMBER",
  integer: "INTEGER",
  boolean: "BOOLEAN",
  array: "ARRAY",
  object: "OBJECT",
};

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function appendDescription(existing: string | undefined, note: string): string {
  if (!existing) return note;
  if (existing.includes(note)) return existing;
  return `${existing} (${note})`;
}

function resolveLocalRef(
  ref: string,
  root: Record<string, unknown>,
): Record<string, unknown> | null {
  if (!ref.startsWith("#/")) return null;
  const segments = ref.slice(2).split("/").map((s) => s.replace(/~1/g, "/").replace(/~0/g, "~"));
  let current: unknown = root;
  for (const segment of segments) {
    if (!isPlainObject(current) || !Object.prototype.hasOwnProperty.call(current, segment)) {
      return null;
    }
    current = current[segment];
  }
  return isPlainObject(current) ? current : null;
}

function isPureNullSchema(node: Record<string, unknown>): boolean {
  if (typeof node.type === "string" && node.type.toLowerCase() === "null") return true;
  if (
    Array.isArray(node.type) &&
    node.type.length > 0 &&
    node.type.every((t) => typeof t === "string" && t.toLowerCase() === "null")
  ) {
    return true;
  }
  if (node.const === null) return true;
  if (Array.isArray(node.enum) && node.enum.length > 0 && node.enum.every((v) => v === null)) {
    return true;
  }
  return false;
}

function resolveNodeRefs(
  value: Record<string, unknown>,
  root: Record<string, unknown>,
  seenRefs: Set<string>,
): { node: Record<string, unknown>; seenRefs: Set<string>; cyclic: boolean } {
  let node = value;
  let nextSeen = seenRefs;
  while (typeof node.$ref === "string") {
    const ref = node.$ref;
    if (nextSeen.has(ref)) {
      return { node, seenRefs: nextSeen, cyclic: true };
    }
    const target = resolveLocalRef(ref, root);
    nextSeen = new Set(nextSeen);
    nextSeen.add(ref);
    const { $ref: _, ...siblings } = node;
    node = target ? { ...target, ...siblings } : siblings;
  }
  return { node, seenRefs: nextSeen, cyclic: false };
}

function mergeAllOf(
  node: Record<string, unknown>,
  root: Record<string, unknown>,
  seenRefs: Set<string>,
): Record<string, unknown> {
  if (!Array.isArray(node.allOf) || node.allOf.length === 0) return node;
  const merged: Record<string, unknown> = { ...node };
  delete merged.allOf;
  const mergedProps: Record<string, unknown> = isPlainObject(merged.properties)
    ? { ...merged.properties }
    : {};
  let hasProps = isPlainObject(merged.properties);
  const mergedRequired = new Set<string>(
    Array.isArray(merged.required)
      ? merged.required.filter((r): r is string => typeof r === "string")
      : [],
  );

  for (const entry of node.allOf) {
    if (!isPlainObject(entry)) continue;
    const { node: resolvedEntry, seenRefs: branchSeen, cyclic } = resolveNodeRefs(
      entry,
      root,
      seenRefs,
    );
    if (cyclic) continue;
    const resolved = Array.isArray(resolvedEntry.allOf)
      ? mergeAllOf(resolvedEntry, root, branchSeen)
      : resolvedEntry;
    if (isPlainObject(resolved.properties)) {
      hasProps = true;
      Object.assign(mergedProps, resolved.properties);
    }
    if (Array.isArray(resolved.required)) {
      for (const req of resolved.required) {
        if (typeof req === "string") mergedRequired.add(req);
      }
    }
    if (merged.type === undefined && resolved.type !== undefined) {
      merged.type = resolved.type;
    }
    if (merged.description === undefined && typeof resolved.description === "string") {
      merged.description = resolved.description;
    }
    if (merged.items === undefined && resolved.items !== undefined) {
      merged.items = resolved.items;
    }
    if (merged.enum === undefined && resolved.enum !== undefined) {
      merged.enum = resolved.enum;
    }
  }

  if (hasProps) merged.properties = mergedProps;
  if (mergedRequired.size > 0) merged.required = Array.from(mergedRequired);
  return merged;
}

function inferTypeFromValues(values: unknown[]): string | undefined {
  if (values.length === 0) return undefined;
  if (values.every((v) => typeof v === "string")) return "STRING";
  if (values.every((v) => typeof v === "boolean")) return "BOOLEAN";
  if (values.every((v) => typeof v === "number" && Number.isInteger(v))) return "INTEGER";
  if (values.every((v) => typeof v === "number")) return "NUMBER";
  if (values.every((v) => Array.isArray(v))) return "ARRAY";
  if (values.every((v) => isPlainObject(v))) return "OBJECT";
  return undefined;
}

function copyNonNegativeInt(
  source: Record<string, unknown>,
  target: Record<string, unknown>,
  key: string,
): void {
  const val = source[key];
  if (typeof val === "number" && Number.isInteger(val) && val >= 0) {
    target[key] = val;
  }
}

function copyFiniteNumber(
  source: Record<string, unknown>,
  target: Record<string, unknown>,
  key: string,
): void {
  const val = source[key];
  if (typeof val === "number" && Number.isFinite(val)) {
    target[key] = val;
  }
}

/**
 * Converts arbitrary JSON Schema (draft-07 / 2020-12 / MCP / Zod / Pydantic) into a
 * valid `google.cloud.aiplatform.master.Schema` proto object:
 * - Only emits fields defined on the Schema proto (allowlist, never a fragile blocklist).
 * - Sanitizes `properties` as a `map<string, Schema>` without touching user property names
 *   (e.g. parameters named `properties`, `type`, `format`, `title`, `default`, `const`).
 * - Converts JSON Schema type arrays (`["string", "null"]`, `["string", "number"]`) into
 *   scalar `type` + `nullable` or `anyOf` branches.
 * - Restricts `enum` to `string[]` on `STRING` schemas; non-string enums (booleans/numbers)
 *   are preserved as description hints instead of violating `TYPE_STRING` proto parsing.
 * - Folds `oneOf` into `anyOf`, collapses null branches into `nullable: true`, resolves
 *   local `$ref`, and flattens `allOf`.
 */
function sanitizeSchemaNode(
  value: unknown,
  root: Record<string, unknown>,
  seenRefs: Set<string>,
  toolNameMap: ToolNameMap = EMPTY_TOOL_NAME_MAP,
): Record<string, unknown> {
  if (!isPlainObject(value)) {
    return { type: "OBJECT" };
  }

  const refResolved = resolveNodeRefs(value, root, seenRefs);
  if (refResolved.cyclic) {
    const cyclicDescription = typeof refResolved.node.description === "string" &&
        refResolved.node.description.length > 0
      ? sanitizeToolDescription(refResolved.node.description, toolNameMap)
      : undefined;
    return cyclicDescription ? { type: "OBJECT", description: cyclicDescription } : { type: "OBJECT" };
  }
  let node = refResolved.node;
  const nextSeenRefs = refResolved.seenRefs;

  if (Array.isArray(node.allOf)) {
    node = mergeAllOf(node, root, nextSeenRefs);
  }

  let description = typeof node.description === "string" && node.description.length > 0
    ? sanitizeToolDescription(node.description, toolNameMap)
    : undefined;
  let nullable = node.nullable === true;

  // 1. Handle union schemas (`anyOf` / `oneOf`).
  const rawUnion: unknown[] = [];
  if (Array.isArray(node.anyOf)) rawUnion.push(...node.anyOf);
  if (Array.isArray(node.oneOf)) rawUnion.push(...node.oneOf);
  if (rawUnion.length > 0) {
    const parentProps = isPlainObject(node.properties) ? node.properties : null;
    const parentReq = Array.isArray(node.required)
      ? node.required.filter((r): r is string => typeof r === "string")
      : [];
    const branches: Record<string, unknown>[] = [];
    for (const entry of rawUnion) {
      if (!isPlainObject(entry)) continue;
      if (isPureNullSchema(entry)) {
        nullable = true;
        continue;
      }
      let branchInput = entry;
      if (
        parentProps &&
        (isPlainObject(entry.properties) ||
          entry.type === "object" ||
          (entry.type === undefined && Array.isArray(entry.required)))
      ) {
        branchInput = {
          ...entry,
          type: entry.type ?? "object",
          properties: {
            ...parentProps,
            ...(isPlainObject(entry.properties) ? entry.properties : {}),
          },
          ...(parentReq.length > 0 || Array.isArray(entry.required)
            ? {
              required: Array.from(
                new Set([
                  ...parentReq,
                  ...(Array.isArray(entry.required)
                    ? entry.required.filter((r): r is string => typeof r === "string")
                    : []),
                ]),
              ),
            }
            : {}),
        };
      }
      const sanitized = sanitizeSchemaNode(branchInput, root, nextSeenRefs, toolNameMap);
      if (Array.isArray(sanitized.anyOf) && !sanitized.description) {
        if (sanitized.nullable === true) nullable = true;
        for (const nested of sanitized.anyOf) {
          if (isPlainObject(nested)) branches.push(nested);
        }
      } else {
        branches.push(sanitized);
      }
    }
    if (branches.length === 0) {
      return {
        type: "STRING",
        ...(description ? { description } : {}),
        nullable: true,
      };
    }
    if (branches.length === 1) {
      const single = { ...branches[0] };
      if (description && !single.description) single.description = description;
      if (nullable) single.nullable = true;
      return single;
    }
    return {
      anyOf: branches,
      ...(description ? { description } : {}),
      ...(nullable ? { nullable: true } : {}),
    };
  }

  // 2. Parse `type` (scalar string or JSON Schema type array like `["string", "null"]`).
  let resolvedType: string | undefined;
  if (typeof node.type === "string") {
    const lower = node.type.toLowerCase();
    if (lower === "null") {
      nullable = true;
    } else if (PROTO_TYPE_MAP[lower]) {
      resolvedType = PROTO_TYPE_MAP[lower];
    }
  } else if (Array.isArray(node.type)) {
    const seen = new Set<string>();
    const nonNull: string[] = [];
    for (const entry of node.type) {
      if (typeof entry !== "string") continue;
      const lower = entry.toLowerCase();
      if (lower === "null") {
        nullable = true;
        continue;
      }
      if (PROTO_TYPE_MAP[lower] && !seen.has(lower)) {
        seen.add(lower);
        nonNull.push(lower);
      }
    }
    if (nonNull.length === 1) {
      resolvedType = PROTO_TYPE_MAP[nonNull[0]];
    } else if (nonNull.length > 1) {
      const branches = nonNull.map((t) => {
        const branchNode: Record<string, unknown> = { type: t };
        if (t === "array") {
          if (node.items !== undefined) branchNode.items = node.items;
          if (node.prefixItems !== undefined) branchNode.prefixItems = node.prefixItems;
          if (node.minItems !== undefined) branchNode.minItems = node.minItems;
          if (node.maxItems !== undefined) branchNode.maxItems = node.maxItems;
        } else if (t === "object") {
          if (node.properties !== undefined) branchNode.properties = node.properties;
          if (node.required !== undefined) branchNode.required = node.required;
          if (node.minProperties !== undefined) branchNode.minProperties = node.minProperties;
          if (node.maxProperties !== undefined) branchNode.maxProperties = node.maxProperties;
        } else if (t === "string") {
          if (Array.isArray(node.enum)) {
            const strings = node.enum.filter((v): v is string => typeof v === "string");
            if (strings.length > 0) branchNode.enum = strings;
          }
          if (node.minLength !== undefined) branchNode.minLength = node.minLength;
          if (node.maxLength !== undefined) branchNode.maxLength = node.maxLength;
          if (node.pattern !== undefined) branchNode.pattern = node.pattern;
        } else if (t === "number" || t === "integer") {
          if (node.minimum !== undefined) branchNode.minimum = node.minimum;
          if (node.maximum !== undefined) branchNode.maximum = node.maximum;
        }
        return sanitizeSchemaNode(branchNode, root, nextSeenRefs, toolNameMap);
      });
      return {
        anyOf: branches,
        ...(description ? { description } : {}),
        ...(nullable ? { nullable: true } : {}),
      };
    }
  }

  // 3. Handle `enum` and `const` (`Schema.enum` is `repeated string` and only valid on `STRING`).
  let stringEnum: string[] | undefined;
  const rawEnumValues = Array.isArray(node.enum)
    ? node.enum
    : node.const !== undefined
    ? [node.const]
    : null;
  if (rawEnumValues !== null) {
    const nonNullValues: unknown[] = [];
    for (const val of rawEnumValues) {
      if (val === null) {
        nullable = true;
      } else if (val !== undefined) {
        nonNullValues.push(val);
      }
    }
    if (nonNullValues.length > 0) {
      const inferred = inferTypeFromValues(nonNullValues);
      if (!resolvedType && inferred) {
        resolvedType = inferred;
      }
      if (resolvedType === "STRING") {
        const coerced = Array.from(
          new Set(
            nonNullValues
              .filter((v) => typeof v !== "object")
              .map((v) => String(v)),
          ),
        );
        if (coerced.length > 0) stringEnum = coerced;
      } else {
        const formatted = Array.from(
          new Set(nonNullValues.map((v) => JSON.stringify(v))),
        );
        const label = formatted.length === 1
          ? `Allowed value: ${formatted[0]}`
          : `Allowed values: ${formatted.join(", ")}`;
        description = appendDescription(description, label);
      }
    }
  }

  // 4. Infer missing `type` from structural keywords.
  if (!resolvedType) {
    if (isPlainObject(node.properties)) {
      resolvedType = "OBJECT";
    } else if (node.items !== undefined || Array.isArray(node.prefixItems)) {
      resolvedType = "ARRAY";
    } else if (node.minimum !== undefined || node.maximum !== undefined) {
      resolvedType = "NUMBER";
    } else if (
      node.minLength !== undefined || node.maxLength !== undefined ||
      typeof node.pattern === "string"
    ) {
      resolvedType = "STRING";
    } else if (nullable) {
      resolvedType = "STRING";
    } else {
      resolvedType = "OBJECT";
    }
  }

  const out: Record<string, unknown> = { type: resolvedType };
  if (description) out.description = description;
  if (nullable) out.nullable = true;

  // 5. Emit only Schema proto fields valid for `resolvedType`.
  if (resolvedType === "STRING") {
    if (stringEnum && stringEnum.length > 0) out.enum = stringEnum;
    copyNonNegativeInt(node, out, "minLength");
    copyNonNegativeInt(node, out, "maxLength");
    if (typeof node.pattern === "string") out.pattern = node.pattern;
  } else if (resolvedType === "NUMBER" || resolvedType === "INTEGER") {
    copyFiniteNumber(node, out, "minimum");
    copyFiniteNumber(node, out, "maximum");
  } else if (resolvedType === "ARRAY") {
    const rawItems = node.items !== undefined ? node.items : node.prefixItems;
    if (Array.isArray(rawItems)) {
      const tupleItems = rawItems
        .filter((entry) => isPlainObject(entry))
        .map((entry) => sanitizeSchemaNode(entry, root, nextSeenRefs, toolNameMap));
      if (tupleItems.length === 1) {
        out.items = tupleItems[0];
      } else if (tupleItems.length > 1) {
        out.items = { anyOf: tupleItems };
      } else {
        out.items = { type: "OBJECT" };
      }
    } else if (isPlainObject(rawItems)) {
      out.items = sanitizeSchemaNode(rawItems, root, nextSeenRefs, toolNameMap);
    } else {
      out.items = { type: "STRING" };
    }
    copyNonNegativeInt(node, out, "minItems");
    copyNonNegativeInt(node, out, "maxItems");
  } else if (resolvedType === "OBJECT") {
    if (isPlainObject(node.properties)) {
      const cleanProps: Record<string, unknown> = {};
      for (const [propName, propSchema] of Object.entries(node.properties)) {
        cleanProps[propName] = sanitizeSchemaNode(propSchema, root, nextSeenRefs, toolNameMap);
      }
      out.properties = cleanProps;
      if (Array.isArray(node.required)) {
        const cleanReq = Array.from(
          new Set(
            node.required.filter(
              (r): r is string =>
                typeof r === "string" &&
                Object.prototype.hasOwnProperty.call(cleanProps, r),
            ),
          ),
        );
        if (cleanReq.length > 0) out.required = cleanReq;
      }
    }
    copyNonNegativeInt(node, out, "minProperties");
    copyNonNegativeInt(node, out, "maxProperties");
  }

  return out;
}

const SANITIZED_SCHEMA_WEAK_CACHE = new WeakMap<object, Record<string, unknown>>();
// Across worker turns each request arrives via JSON.parse() as fresh JS objects,
// so key by serialized schema JSON (plus any active tool alias signature) for real
// cross-turn hits (bounded LRU).
const SANITIZED_SCHEMA_JSON_CACHE = new Map<string, Record<string, unknown>>();
const MAX_SANITIZED_SCHEMA_CACHE = 256;

export function sanitizeSchema(
  value: unknown,
  toolNameMap: ToolNameMap = EMPTY_TOOL_NAME_MAP,
): Record<string, unknown> {
  if (!isPlainObject(value)) {
    return { type: "OBJECT", properties: {} };
  }
  const hasToolAliases = toolNameMap.cacheKey.length > 0;
  if (!hasToolAliases) {
    const weakHit = SANITIZED_SCHEMA_WEAK_CACHE.get(value);
    if (weakHit) return weakHit;
  }
  let cacheKey: string | null = null;
  try {
    const rawJson = JSON.stringify(value);
    cacheKey = hasToolAliases ? `${toolNameMap.cacheKey}\0${rawJson}` : rawJson;
  } catch {
    cacheKey = null;
  }
  if (cacheKey !== null) {
    const jsonHit = SANITIZED_SCHEMA_JSON_CACHE.get(cacheKey);
    if (jsonHit) {
      if (!hasToolAliases) SANITIZED_SCHEMA_WEAK_CACHE.set(value, jsonHit);
      return jsonHit;
    }
  }
  const clean = sanitizeSchemaNode(value, value, new Set(), toolNameMap);
  let result: Record<string, unknown>;
  if (clean.type === "OBJECT") {
    result = clean;
  } else if (Array.isArray(clean.anyOf)) {
    const mergedProps: Record<string, unknown> = {};
    for (const branch of clean.anyOf) {
      if (isPlainObject(branch) && isPlainObject(branch.properties)) {
        Object.assign(mergedProps, branch.properties);
      }
    }
    result = {
      type: "OBJECT",
      ...(typeof clean.description === "string" ? { description: clean.description } : {}),
      properties: mergedProps,
    };
  } else {
    result = {
      type: "OBJECT",
      ...(typeof clean.description === "string" ? { description: clean.description } : {}),
      properties: {},
    };
  }
  if (!hasToolAliases) SANITIZED_SCHEMA_WEAK_CACHE.set(value, result);
  if (cacheKey !== null) {
    if (SANITIZED_SCHEMA_JSON_CACHE.size >= MAX_SANITIZED_SCHEMA_CACHE) {
      const oldest = SANITIZED_SCHEMA_JSON_CACHE.keys().next().value;
      if (oldest !== undefined) SANITIZED_SCHEMA_JSON_CACHE.delete(oldest);
    }
    SANITIZED_SCHEMA_JSON_CACHE.set(cacheKey, result);
  }
  return result;
}

function convertToCloudCodeContents(
  instructions: string,
  messages: LlmMessage[],
  actualModel: string,
  stripThoughtSignatures = false,
  toolNameMap: ToolNameMap = EMPTY_TOOL_NAME_MAP,
  callIdMap: CallIdMap = EMPTY_CALL_ID_MAP,
): {
  contents: Array<{ role: string; parts: Array<Record<string, unknown>> }>;
  systemInstruction?: { role: string; parts: Array<{ text: string }> };
  sentRealThoughtSignature: boolean;
} {
  const rawContents: Array<{ role: string; parts: Array<Record<string, unknown>> }> = [];
  let systemText = instructions || "";
  let sentRealThoughtSignature = false;
  const targetIsGemini = signatureProvider(actualModel) === "gemini";

  for (const msg of messages) {
    if (msg.role === "system") {
      const txt = msg.content
        .map((p) => (p.type === "text" ? p.text : ""))
        .filter(Boolean)
        .join("\n");
      if (txt) {
        systemText += (systemText ? "\n\n" : "") + txt;
      }
      continue;
    }

    if (msg.role === "assistant") {
      const parts: Array<Record<string, unknown>> = [];
      if (msg.text) {
        parts.push({ text: sanitizeContentText(msg.text, toolNameMap) });
      }

      const replayVal = msg.replayState?.protocolKind === "antigravity"
        ? (msg.replayState.value as Record<string, unknown> | null)
        : null;
      const { messageSignature, toolCallSignatures } = resolveReplaySignatures(
        replayVal,
        actualModel,
        stripThoughtSignatures,
      );

      for (const [index, call] of msg.toolCalls.entries()) {
        const mappedCallId = mapCallIdForward(call.callId, callIdMap);
        const perCallSig = toolCallSignatures[call.callId] ??
          toolCallSignatures[mappedCallId] ?? null;
        const sig = perCallSig ?? (index === 0 ? messageSignature : null);
        if (sig) {
          sentRealThoughtSignature = true;
        }
        // Match Antigravity ccpa.BuildRequest: only Gemini targets require a thoughtSignature
        // on the first functionCall part, falling back to the validator sentinel when absent.
        const effectiveSig = sig ??
          (targetIsGemini && index === 0 ? SKIP_THOUGHT_SIGNATURE : null);
        parts.push({
          functionCall: {
            id: mappedCallId,
            name: mapToolNameForward(call.name, toolNameMap),
            args: typeof call.arguments === "object" && call.arguments !== null
              ? call.arguments
              : {},
          },
          ...(effectiveSig ? { thoughtSignature: effectiveSig } : {}),
        });
      }

      if (parts.length > 0) {
        rawContents.push({ role: "model", parts });
      }
    } else if (msg.role === "tool") {
      const toolText = msg.parts && msg.parts.length > 0
        ? msg.parts
          .filter((p): p is { type: "text"; text: string } => p.type === "text")
          .map((p) => p.text)
          .join("\n") || msg.content
        : msg.content;
      const parts: Array<Record<string, unknown>> = [
        {
          functionResponse: {
            id: mapCallIdForward(msg.callId, callIdMap),
            name: mapToolNameForward(msg.name || "function", toolNameMap),
            response: { result: sanitizeToolResultText(toolText) },
          },
        },
      ];
      if (msg.parts && msg.parts.length > 0) {
        for (const p of msg.parts) {
          if (p.type === "image") {
            parts.push({
              inlineData: {
                mimeType: p.mediaType,
                data: p.dataBase64,
              },
            });
          }
        }
      }
      rawContents.push({ role: "user", parts });
    } else if (msg.role === "user") {
      const parts: Array<Record<string, unknown>> = [];
      for (const p of msg.content) {
        if (p.type === "text") {
          if (p.text) parts.push({ text: sanitizeContentText(p.text, toolNameMap) });
        } else if (p.type === "image") {
          parts.push({
            inlineData: {
              mimeType: p.mediaType,
              data: p.dataBase64,
            },
          });
        }
      }
      if (parts.length === 0) {
        parts.push({ text: " " });
      }
      rawContents.push({ role: "user", parts });
    }
  }

  // Merge consecutive same-role messages so contents strictly alternate user -> model -> user -> model
  const contents: Array<{ role: string; parts: Array<Record<string, unknown>> }> = [];
  for (const item of rawContents) {
    if (item.parts.length === 0) continue;
    const last = contents[contents.length - 1];
    if (last && last.role === item.role) {
      last.parts.push(...item.parts);
    } else {
      contents.push(item);
    }
  }

  if (contents.length > 0 && contents[0].role !== "user") {
    contents.unshift({ role: "user", parts: [{ text: " " }] });
  }

  const sanitizedSystem = sanitizeSystemPrompt(systemText.trim(), toolNameMap);
  return {
    contents,
    ...(sanitizedSystem
      ? { systemInstruction: { role: "system", parts: [{ text: sanitizedSystem }] } }
      : {}),
    sentRealThoughtSignature,
  };
}

const GEMINI_EXECUTION_EFFICIENCY = `<execution_efficiency>
Batch independent Read, Grep, Glob, and Shell tool calls together in a single turn instead of making sequential one-by-one tool calls.
Avoid re-reading files or repeating searches already in context.
Move directly to edits or your answer once you have enough information—avoid extra exploratory steps before acting.
</execution_efficiency>`;

function gemini25ThinkingBudget(effort: string | null): number {
  switch (effort?.toLowerCase()) {
    case "none":
      return 0;
    case "minimal":
    case "low":
      return 1024;
    case "high":
      return 16384;
    case "xhigh":
    case "max":
    case "ultra":
      return 24576;
    default:
      return 4096;
  }
}

async function streamCloudCode(
  accessToken: string,
  projectId: string,
  modelId: string,
  input: ChannelInvokeInput,
  output: ChannelOutput,
  context: ProviderContext,
  stripThoughtSignatures = false,
): Promise<void> {
  const actualModel = resolveAntigravityModel(
    tierModelId({ ...input.model, id: modelId }, input.request.reasoning.effort),
  );
  const toolNameMap = buildToolNameMap(input.request.tools, input.request.messages);
  const callIdMap = buildCallIdMap(input.request.messages);
  const { contents, systemInstruction, sentRealThoughtSignature } = convertToCloudCodeContents(
    input.request.instructions,
    input.request.messages,
    actualModel,
    stripThoughtSignatures,
    toolNameMap,
    callIdMap,
  );

  const tools = input.request.tools && input.request.tools.length > 0
    ? [
      {
        functionDeclarations: input.request.tools.map((t) => ({
          name: mapToolNameForward(t.name, toolNameMap),
          description: sanitizeToolDescription(t.description || "", toolNameMap),
          parameters: sanitizeSchema(t.parameters, toolNameMap),
        })),
      },
    ]
    : undefined;

  const effectiveSystemInstruction =
    tools && signatureProvider(actualModel) === "gemini"
      ? {
        role: "system",
        parts: [
          {
            text: systemInstruction?.parts?.[0]?.text
              ? `${systemInstruction.parts[0].text}\n\n${GEMINI_EXECUTION_EFFICIENCY}`
              : GEMINI_EXECUTION_EFFICIENCY,
          },
        ],
      }
      : systemInstruction;

  const toolConfig = tools && !isGeminiArgonModel(actualModel)
    ? {
      functionCallingConfig: { mode: "AUTO" },
    }
    : undefined;

  // Priority inference is verified on Gemini 4 and Orchestrator models over cloudcode-pa.
  const priority = input.request.latency === "fast" && supportsPriorityLatency(actualModel);
  const sessionSeed = deriveSessionSeed(
    input.request.cacheKey,
    systemInstruction?.parts?.[0]?.text ?? "",
    firstUserMessageText(input.request.messages, toolNameMap),
  );
  const sessionId = sessionSeed === null ? null : await antigravitySessionId(sessionSeed);
  const modelMaxOutput = input.model.maxOutputTokens ?? 65536;
  const maxOutputTokens = input.request.maxOutputTokens !== null &&
      input.request.maxOutputTokens > 0
    ? Math.min(input.request.maxOutputTokens, modelMaxOutput)
    : modelMaxOutput;
  const thinkingConfig = input.request.reasoning.enabled
    ? {
      includeThoughts: true,
      ...(actualModel.toLowerCase().startsWith("gemini-2.5-")
        ? { thinkingBudget: gemini25ThinkingBudget(input.request.reasoning.effort) }
        : {}),
    }
    : undefined;

  const payload = {
    project: projectId || "bamboo-precept-lgxtn",
    model: actualModel,
    userAgent: "antigravity",
    requestType: "agent",
    requestId: generateRequestId(),
    enabledCreditTypes: ["GOOGLE_ONE_AI"],
    request: {
      contents,
      ...(effectiveSystemInstruction ? { systemInstruction: effectiveSystemInstruction } : {}),
      ...(tools ? { tools } : {}),
      ...(toolConfig ? { toolConfig } : {}),
      generationConfig: {
        maxOutputTokens,
        ...(thinkingConfig ? { thinkingConfig } : {}),
      },
      ...(sessionId ? { sessionId } : {}),
      ...(priority ? { serviceTier: "SERVICE_TIER_PRIORITY" } : {}),
    },
  };

  const headers: Record<string, string> = {
    authorization: `Bearer ${accessToken}`,
    "content-type": "application/json",
    accept: "text/event-stream",
    "user-agent": ANTIGRAVITY_USER_AGENT,
    ...ANTIGRAVITY_CLIENT_HEADERS,
  };
  if (priority) headers["X-Vertex-AI-LLM-Shared-Request-Type"] = "priority";
  if (actualModel.toLowerCase().includes("claude")) {
    headers["anthropic-beta"] =
      "claude-code-20250219,interleaved-thinking-2025-05-14,fine-grained-tool-streaming-2025-05-14,thinking-binding-controls-2026-08-01";
  }

  let lastError: Error | null = null;
  let hasEmittedAnyChunk = false;

  for (const endpoint of ANTIGRAVITY_ENDPOINTS) {
    if (hasEmittedAnyChunk) break;

    try {
      const response = await openStream(
        context,
        `${endpoint}/v1internal:streamGenerateContent?alt=sse`,
        {
          method: "POST",
          headers,
          body: JSON.stringify(payload),
        },
      );

      if (response.status < 200 || response.status >= 300) {
        const errorBody = await readBody(response.lines);
        const httpError = new HttpError(response.status, errorBody);
        if (
          !stripThoughtSignatures &&
          sentRealThoughtSignature &&
          !hasEmittedAnyChunk &&
          isThoughtSignatureHttpError(httpError)
        ) {
          return await streamCloudCode(
            accessToken,
            projectId,
            modelId,
            input,
            output,
            context,
            true,
          );
        }
        lastError = httpError;
        if (
          response.status === 503 || response.status === 502 || response.status === 504 ||
          response.status === 404
        ) {
          continue;
        }
        break;
      }

      let textStarted = false;
      let thinkingStarted = false;
      let doneEmitted = false;
      let hasTools = false;
      let hasText = false;
      let toolIndex = 0;
      let lastThoughtSignature: string | null = null;
      const toolCallSignatures: Record<string, string> = {};
      let replayStateEmitted = false;
      let blocked: { category: string; explanation: string | null } | null = null;
      let finalUsage: {
        inputTokens: number | null;
        outputTokens: number | null;
        totalTokens: number | null;
        cacheReadTokens: number | null;
        reasoningTokens: number | null;
      } | null = null;

      const emitReplayState = () => {
        if (replayStateEmitted) return;
        const hasCallSigs = Object.keys(toolCallSignatures).length > 0;
        if (!lastThoughtSignature && !hasCallSigs) return;
        replayStateEmitted = true;
        output.emit({
          type: "replay-state",
          protocolKind: "antigravity",
          value: {
            model: actualModel,
            ...(lastThoughtSignature ? { thoughtSignature: lastThoughtSignature } : {}),
            ...(hasCallSigs ? { toolCallSignatures: { ...toolCallSignatures } } : {}),
          },
        });
      };

      for await (const line of response.lines) {
        if (!line.startsWith("data:")) continue;
        const raw = line.slice(5).trim();
        if (!raw || raw === "[DONE]") break;

        let json: Record<string, unknown>;
        try {
          json = JSON.parse(raw) as Record<string, unknown>;
        } catch {
          continue;
        }

        const resp = (json.response as Record<string, unknown> | undefined) ?? json;
        if (!resp) continue;
        // Antigravity 2.40 `GenerateContentResponse.is_keep_alive_ping`: the server holds the
        // stream open with empty frames that carry no content or final usage.
        if (resp.isKeepAlivePing === true) continue;

        // A blocked prompt carries its reason outside the candidates and often
        // has no candidate at all, so it would otherwise end as a bare stop.
        const promptFeedback = resp.promptFeedback as Record<string, unknown> | undefined;
        if (typeof promptFeedback?.blockReason === "string" && promptFeedback.blockReason) {
          blocked = {
            category: promptFeedback.blockReason.toLowerCase(),
            explanation: typeof promptFeedback.blockReasonMessage === "string"
              ? promptFeedback.blockReasonMessage
              : null,
          };
        }

        const usage = resp.usageMetadata as Record<string, number> | undefined;
        if (usage) {
          const promptTokens = typeof usage.promptTokenCount === "number"
            ? usage.promptTokenCount
            : null;
          const cachedTokens = typeof usage.cachedContentTokenCount === "number"
            ? usage.cachedContentTokenCount
            : null;
          const candidateTokens = typeof usage.candidatesTokenCount === "number"
            ? usage.candidatesTokenCount
            : null;
          const thoughtTokens = typeof usage.thoughtsTokenCount === "number"
            ? usage.thoughtsTokenCount
            : null;
          // Gemini reports `thoughtsTokenCount` separately from `candidatesTokenCount`
          // (`totalTokenCount = prompt + candidates + thoughts`). Include thinking tokens
          // in `outputTokens` to match OpenAI and Anthropic usage semantics.
          const outputTokens = candidateTokens !== null || thoughtTokens !== null
            ? (candidateTokens ?? 0) + (thoughtTokens ?? 0)
            : null;
          finalUsage = {
            inputTokens: promptTokens === null
              ? null
              : Math.max(0, promptTokens - (cachedTokens ?? 0)),
            outputTokens,
            totalTokens: typeof usage.totalTokenCount === "number" ? usage.totalTokenCount : null,
            cacheReadTokens: cachedTokens,
            reasoningTokens: thoughtTokens,
          };
        }

        const candidates = resp.candidates as Array<Record<string, unknown>> | undefined;
        const candidate = candidates?.[0];
        const content = candidate?.content as Record<string, unknown> | undefined;
        const parts = content?.parts as Array<Record<string, unknown>> | undefined;
        const finishReason = typeof candidate?.finishReason === "string"
          ? candidate.finishReason
          : null;
        const chunkBlocked = blocked !== null ||
          (finishReason !== null && BLOCKED_FINISH_REASONS.has(finishReason));

        if (parts) {
          for (const part of parts) {
            const sig = typeof part.thoughtSignature === "string" ? part.thoughtSignature : null;
            if (sig) {
              lastThoughtSignature = sig;
            }

            const isThought = part.thought === true;
            const textPart = typeof part.text === "string" ? part.text : null;

            if (isThought && textPart) {
              const cleanThought = textPart.replace(/<\/?think>/gi, "");
              if (cleanThought) {
                hasEmittedAnyChunk = true;
                if (!thinkingStarted) {
                  thinkingStarted = true;
                  output.emit({ type: "thinking-start" });
                }
                output.emit({ type: "thinking-delta", text: cleanThought });
              }
            } else if (textPart) {
              if (thinkingStarted) {
                thinkingStarted = false;
                output.emit({ type: "thinking-end" });
              }
              const cleanText = textPart.replace(/<\/?think>/gi, "");
              if (cleanText) {
                hasText = true;
                hasEmittedAnyChunk = true;
                if (!textStarted) {
                  textStarted = true;
                  output.emit({ type: "text-start" });
                }
                output.emit({ type: "text-delta", text: cleanText });
              }
            }

            const fnCall = part.functionCall as
              | { id?: string; name: string; args: unknown }
              | undefined;
            if (fnCall && !chunkBlocked) {
              hasEmittedAnyChunk = true;
              if (thinkingStarted) {
                thinkingStarted = false;
                output.emit({ type: "thinking-end" });
              }
              if (textStarted) {
                textStarted = false;
                output.emit({ type: "text-end" });
              }
              hasTools = true;
              const currentIdx = toolIndex++;
              const rawCallId = typeof fnCall.id === "string" && fnCall.id
                ? fnCall.id
                : `call_${Date.now()}_${currentIdx}`;
              const callId = mapCallIdReverse(rawCallId, callIdMap);
              const originalName = mapToolNameReverse(fnCall.name, toolNameMap);
              if (sig) {
                toolCallSignatures[callId] = sig;
              }
              output.emit({
                type: "tool-call-start",
                index: currentIdx,
                callId,
                name: originalName,
              });
              const argsStr = typeof fnCall.args === "string"
                ? fnCall.args
                : JSON.stringify(fnCall.args || {});
              output.emit({
                type: "tool-call-arguments-delta",
                index: currentIdx,
                delta: argsStr,
              });
              output.emit({
                type: "tool-call-end",
                index: currentIdx,
              });
            }
          }
        }

        if (finishReason) {
          if (thinkingStarted) {
            thinkingStarted = false;
            output.emit({ type: "thinking-end" });
          }
          if (textStarted) {
            textStarted = false;
            output.emit({ type: "text-end" });
          }
          emitReplayState();
          if (finalUsage) {
            output.emit({
              type: "usage",
              usage: {
                inputTokens: finalUsage.inputTokens,
                outputTokens: finalUsage.outputTokens,
                totalTokens: finalUsage.totalTokens,
                cacheReadTokens: finalUsage.cacheReadTokens,
                cacheWriteTokens: null,
                reasoningTokens: finalUsage.reasoningTokens,
              },
            });
            finalUsage = null;
          }
          const isTool = finishReason === "STOP" &&
            (hasTools || parts?.some((p) => p.functionCall));
          const blockedFinish = blocked ??
            (BLOCKED_FINISH_REASONS.has(finishReason)
              ? { category: finishReason.toLowerCase(), explanation: null }
              : !hasText && !hasTools
              ? { category: "empty-response", explanation: null }
              : null);
          output.emit(
            blockedFinish
              ? { type: "done", reason: "refusal", ...blockedFinish }
              : { type: "done", reason: isTool ? "tool-use" : "stop" },
          );
          doneEmitted = true;
          break;
        }
      }

      if (thinkingStarted) {
        output.emit({ type: "thinking-end" });
      }
      if (textStarted) {
        output.emit({ type: "text-end" });
      }
      emitReplayState();
      if (finalUsage) {
        output.emit({
          type: "usage",
          usage: {
            inputTokens: finalUsage.inputTokens,
            outputTokens: finalUsage.outputTokens,
            totalTokens: finalUsage.totalTokens,
            cacheReadTokens: finalUsage.cacheReadTokens,
            cacheWriteTokens: null,
            reasoningTokens: finalUsage.reasoningTokens,
          },
        });
      }
      if (!doneEmitted) {
        // A block can end the stream before the first chunk; an answer with no
        // text and no tool call is the same "blocked by the filters" reply.
        const refusal = blocked === null && (hasText || hasTools) ? null : {
          category: blocked?.category ?? "empty-response",
          explanation: blocked?.explanation ?? null,
        };
        output.emit(
          refusal
            ? { type: "done", reason: "refusal", ...refusal }
            : { type: "done", reason: hasTools ? "tool-use" : "stop" },
        );
      }
      return;
    } catch (err) {
      lastError = err instanceof Error ? err : new Error(String(err));
      if (hasEmittedAnyChunk) {
        throw lastError;
      }
    }
  }

  if (lastError) throw lastError;
}

async function invoke(
  input: ChannelInvokeInput,
  output: ChannelOutput,
  context: ProviderContext,
): Promise<ChannelResult> {
  if (!input.resource) {
    return {
      status: "request-error",
      message: "Add a Google Antigravity account or API key before calling Antigravity",
    };
  }
  let data: AccountData;
  try {
    data = accountData(input.resource);
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    return invalidResult(message, message);
  }

  let patchData: AccountData | null = null;

  // Auto-refresh token if expired or close to expiration (skew 5 mins)
  if (data.refreshToken && isTokenExpired(data)) {
    try {
      const refreshed = await refreshAccount(input.resource, context);
      if (refreshed.state?.status === "invalid") {
        return {
          status: "resource-error",
          message: "Antigravity authorization expired; sign in again",
          patch: refreshed,
        };
      }
      if (refreshed.privateData) {
        data = refreshed.privateData as unknown as AccountData;
        patchData = data;
      }
    } catch {
      // Continue with existing token
    }
  }

  const projectId = data.projectId ?? "bamboo-precept-lgxtn";
  const actualModel = resolveAntigravityModel(
    tierModelId(input.model, input.request.reasoning.effort),
  );
  if (isModelDisabledForAccount(actualModel, data.disabledModels)) {
    return {
      status: "resource-error",
      message: `Model ${actualModel} is disabled on Antigravity account ${data.displayName}`,
      patch: patchData
        ? { privateData: patchData as unknown as JsonValue, state: { status: "ready" } }
        : {},
    };
  }
  const family = quotaFamily(actualModel);
  const parkedUntil = exhaustedUntil(data, family);
  if (parkedUntil !== null) {
    return {
      status: "resource-error",
      message: `resource_exhausted: Antigravity ${
        family === "gemini" ? "Gemini" : "Claude"
      } quota exhausted on ${data.displayName} (retry in ${formatWait(parkedUntil - Date.now())})`,
      patch: patchData ? { privateData: patchData as unknown as JsonValue } : {},
    };
  }
  const rateLimited = (message: string, body: string): ChannelResult => ({
    status: "resource-error",
    message,
    patch: rateLimitPatch(data, family, body) ??
      (patchData ? { privateData: patchData as unknown as JsonValue } : {}),
  });

  try {
    await streamCloudCode(data.accessToken, projectId, input.model.id, input, output, context);
    return patchData
      ? {
        status: "completed",
        patch: { privateData: patchData as unknown as JsonValue, state: { status: "ready" } },
      }
      : { status: "completed" };
  } catch (initialError) {
    let error = initialError;
    if (error instanceof HttpError) {
      if (
        (error.status === 401 || error.status === 403) && data.refreshToken &&
        !isQuotaHttpError(error) && !isTosViolation(error.status, error.body)
      ) {
        let retryStarted = false;
        try {
          const refreshed = await refreshAccount(input.resource, context);
          if (refreshed.state?.status === "invalid") {
            return { status: "resource-error", message: error.message, patch: refreshed };
          }
          if (refreshed.privateData) {
            const freshData = refreshed.privateData as unknown as AccountData;
            data = freshData;
            patchData = freshData;
            if (isModelDisabledForAccount(actualModel, freshData.disabledModels)) {
              return {
                status: "resource-error",
                message: `Model ${actualModel} is disabled on this Antigravity account`,
                patch: { privateData: freshData as unknown as JsonValue, state: { status: "ready" } },
              };
            }
            const freshProj = freshData.projectId ?? projectId;
            retryStarted = true;
            await streamCloudCode(
              freshData.accessToken,
              freshProj,
              input.model.id,
              input,
              output,
              context,
            );
            return {
              status: "completed",
              patch: { privateData: freshData as unknown as JsonValue, state: { status: "ready" } },
            };
          }
        } catch (retryError) {
          // Classify the retried request, not the authentication error it replaced.
          if (retryStarted) error = retryError;
        }
      }
    }
    if (error instanceof HttpError) {
      if (isQuotaHttpError(error)) {
        return rateLimited(error.message, error.body);
      }
      if (isTosViolation(error.status, error.body)) {
        const message = tosViolationMessage(data);
        return invalidResult(message, message, patchData);
      }
      if (error.status === 401) {
        return invalidResult(error.message, "Antigravity authorization expired; sign in again", patchData);
      }
      if (error.status === 404 || error.status === 403) {
        return {
          status: "resource-error",
          message: error.message,
          patch: patchData
            ? { privateData: patchData as unknown as JsonValue, state: { status: "ready" } }
            : {},
        };
      }
      return {
        status: "request-error",
        message: error.message,
        ...(patchData ? { patch: { privateData: patchData as unknown as JsonValue } } : {}),
      };
    }
    const message = error instanceof Error ? error.message : String(error);
    if (isQuotaError(message)) {
      return rateLimited(message, message);
    }
    return {
      status: "request-error",
      message,
      ...(patchData ? { patch: { privateData: patchData as unknown as JsonValue } } : {}),
    };
  }
}

export const antigravityChannel: ChannelSupport = {
  id: "antigravity",
  displayName: {
    "en-US": "Google Antigravity",
    "zh-CN": "Google Antigravity",
  },
  description: {
    "en-US": "Google Antigravity / Gemini model access with hybrid reasoning & agent tools.",
    "zh-CN": "通过 Google Antigravity / Gemini API 使用混合推理与 Agent 工具。",
  },
  brand: "google",
  resourceType: RESOURCE_TYPE,
  models: antigravityModels,
  invoke,
  generateImage: generateAntigravityImage,
};
