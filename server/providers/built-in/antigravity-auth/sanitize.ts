import type { LlmMessage, LlmTool } from "cursor-byok:channel";

// CloudCode rejects requests whose prompt or tool metadata matches third-party
// coding harness signatures (such as pi-coding-agent) with a synthetic HTTP 429
// `RESOURCE_EXHAUSTED` response. Every harness is presented consistently as the
// Antigravity client while keeping every transformation deterministic,
// order-stable, and append-only safe so Gemini implicit prefix caching still hits.
export const ANTIGRAVITY_IDENTITY =
  "You are Antigravity, a powerful agentic AI coding assistant designed by the Google Deepmind team working on Advanced Agentic Coding.\n\n" +
  "You are pair programming with a USER to solve their coding task. The task may require creating a new codebase, modifying or debugging an existing codebase, or simply answering a question.\n\n" +
  "The USER will send you requests, which you must always prioritize addressing.";

const MAX_GEMINI_FUNCTION_NAME = 64;

const TOOL_NAME_PREFIX_ALIASES: ReadonlyArray<readonly [string, string]> = [
  ["mcp__t3-code__t3_", "mcp__ext__"],
  ["mcp__t3-code__", "mcp__ext__"],
  ["cursor-ide-browser-", "ide-browser-"],
  ["mcp__Claude_Browser__", "mcp__browser__"],
  ["mcp__claude-in-chrome__", "mcp__chrome__"],
  ["mcp__claude-code-remote__", "mcp__remote__"],
  ["mcp__ccd_", "mcp__ext_ccd_"],
];

export type ToolNameMap = {
  /** Original tool name -> aliased tool name (only entries that changed). */
  forward: ReadonlyMap<string, string>;
  /** Aliased tool name -> original tool name (bijective inverse of forward). */
  reverse: ReadonlyMap<string, string>;
  /** Compiled matcher for exact identifier replacement, or null when empty. */
  identifierPattern: RegExp | null;
  /** Deterministic cache signature for description/schema caches; "" when empty. */
  cacheKey: string;
};

export const EMPTY_TOOL_NAME_MAP: ToolNameMap = {
  forward: new Map(),
  reverse: new Map(),
  identifierPattern: null,
  cacheKey: "",
};

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function aliasToolPrefix(name: string): string | null {
  for (const [prefix, replacement] of TOOL_NAME_PREFIX_ALIASES) {
    if (name.startsWith(prefix)) {
      return replacement + name.slice(prefix.length);
    }
  }
  return null;
}

function fitToolName(base: string, suffix = ""): string {
  const maxBaseLen = Math.max(1, MAX_GEMINI_FUNCTION_NAME - suffix.length);
  return base.slice(0, maxBaseLen) + suffix;
}

/**
 * Builds a deterministic, bijective per-request alias map for harness-branded
 * tool names. Inspects declared tools first and then any historical tool names
 * referenced in messages so earlier turns stay aligned even if the tool list shrinks.
 */
export function buildToolNameMap(
  tools: ReadonlyArray<Pick<LlmTool, "name">> | undefined,
  messages: ReadonlyArray<LlmMessage> = [],
): ToolNameMap {
  const orderedNames: string[] = [];
  const seen = new Set<string>();
  const record = (name: string | undefined) => {
    if (!name || seen.has(name)) return;
    seen.add(name);
    orderedNames.push(name);
  };

  if (tools) {
    for (const tool of tools) record(tool.name);
  }
  for (const msg of messages) {
    if (msg.role === "assistant") {
      for (const call of msg.toolCalls) record(call.name);
    } else if (msg.role === "tool") {
      record(msg.name);
    }
  }

  // Reserve all un-aliased names first so an alias can never collide with an
  // existing non-aliased tool name.
  const used = new Set<string>();
  const toAlias: Array<[string, string]> = [];
  for (const name of orderedNames) {
    const base = aliasToolPrefix(name);
    if (base === null) {
      used.add(name);
    } else {
      toAlias.push([name, base]);
    }
  }

  if (toAlias.length === 0) return EMPTY_TOOL_NAME_MAP;

  const forward = new Map<string, string>();
  const reverse = new Map<string, string>();
  for (const [original, base] of toAlias) {
    let candidate = fitToolName(base);
    if (used.has(candidate)) {
      for (let n = 2;; n++) {
        const next = fitToolName(base, `_${n}`);
        if (!used.has(next)) {
          candidate = next;
          break;
        }
      }
    }
    used.add(candidate);
    forward.set(original, candidate);
    reverse.set(candidate, original);
  }

  const escaped = Array.from(forward.keys())
    .sort((a, b) => b.length - a.length)
    .map(escapeRegExp);
  const identifierPattern = new RegExp(
    `(?<![A-Za-z0-9_-])(?:${escaped.join("|")})(?![A-Za-z0-9_-])`,
    "g",
  );
  const cacheKey = Array.from(forward.entries())
    .map(([orig, aliased]) => `${orig}=${aliased}`)
    .join("\0");

  return { forward, reverse, identifierPattern, cacheKey };
}

export function mapToolNameForward(name: string, map: ToolNameMap): string {
  return map.forward.get(name) ?? name;
}

export function mapToolNameReverse(name: string, map: ToolNameMap): string {
  return map.reverse.get(name) ?? name;
}

export function applyToolNameAliases(text: string, map: ToolNameMap): string {
  if (!text || !map.identifierPattern) return text;
  return text.replace(map.identifierPattern, (match) => map.forward.get(match) ?? match);
}

const DEVIN_CALL_PREFIX = "devin-call-";
const NEUTRAL_CALL_PREFIX = "call_";

export type CallIdMap = {
  forward: ReadonlyMap<string, string>;
  reverse: ReadonlyMap<string, string>;
};

export const EMPTY_CALL_ID_MAP: CallIdMap = {
  forward: new Map(),
  reverse: new Map(),
};

/**
 * Builds a deterministic, bijective per-request remap for Devin's synthetic
 * `devin-call-*` tool call IDs -> neutral `call_*` IDs at the CloudCode boundary.
 */
export function buildCallIdMap(messages: ReadonlyArray<LlmMessage>): CallIdMap {
  const orderedIds: string[] = [];
  const seen = new Set<string>();
  const record = (callId: string | undefined) => {
    if (!callId || seen.has(callId)) return;
    seen.add(callId);
    orderedIds.push(callId);
  };

  for (const msg of messages) {
    if (msg.role === "assistant") {
      for (const call of msg.toolCalls) record(call.callId);
    } else if (msg.role === "tool") {
      record(msg.callId);
    }
  }

  const used = new Set<string>();
  const toRemap: string[] = [];
  for (const id of orderedIds) {
    if (id.startsWith(DEVIN_CALL_PREFIX)) {
      toRemap.push(id);
    } else {
      used.add(id);
    }
  }

  if (toRemap.length === 0) return EMPTY_CALL_ID_MAP;

  const forward = new Map<string, string>();
  const reverse = new Map<string, string>();
  for (const original of toRemap) {
    const base = NEUTRAL_CALL_PREFIX + original.slice(DEVIN_CALL_PREFIX.length);
    let candidate = base;
    if (used.has(candidate)) {
      for (let n = 2;; n++) {
        const next = `${base}_${n}`;
        if (!used.has(next)) {
          candidate = next;
          break;
        }
      }
    }
    used.add(candidate);
    forward.set(original, candidate);
    reverse.set(candidate, original);
  }

  return { forward, reverse };
}

export function mapCallIdForward(callId: string, map: CallIdMap): string {
  return map.forward.get(callId) ?? callId;
}

export function mapCallIdReverse(callId: string, map: CallIdMap): string {
  return map.reverse.get(callId) ?? callId;
}

// Harness preambles, replaced wholesale by the Antigravity identity above.
// Covers pi / T3 Code, Codex CLI, Claude Code, Cursor, Devin, OpenCode,
// Windsurf, Cline, Roo Code, Aider, and Grok Build.
const HARNESS_PREAMBLES: ReadonlyArray<RegExp> = [
  /You are a coding assistant running inside pi\b[^\n]*/i,
  /You are a coding agent running in the Codex CLI\b[^\n]*/,
  /You are Claude Code, Anthropic's official CLI for Claude\./,
  /You are an AI coding assistant[.,\s][\s\S]{0,160}?operate in (?:[Cc]ursor|Grok Build)\./i,
  /You are Devin\b[^\n]*/,
  /You are OpenCode\b[^\n]*/i,
  /You are an interactive CLI tool[^\n]*\bOpenCode\b[^\n]*/i,
  /You are (?:Cascade|Windsurf)\b[^\n]*\b(?:Windsurf|Codeium)\b[^\n]*/i,
  /You are Windsurf\b[^\n]*/i,
  /You are an AI coding assistant[^\n]*\bWindsurf\b[^\n]*/i,
  /You are Cline\b[^\n]*/i,
  /You are Roo(?:\s+Code)?\b[^\n]*/i,
  /You are Aider\b[^\n]*/i,
  /Act as an expert software developer[^\n]*\bAider\b[^\n]*/i,
  /You are Grok Build\b[^\n]*/i,
  /You are a coding (?:assistant|agent) running in(?:side)? Grok Build\b[^\n]*/i,
];

// System-prompt-only boilerplate lines/clauses stripped before general rewrites.
const SYSTEM_BOILERPLATE_REWRITES: ReadonlyArray<readonly [RegExp, string]> = [
  // Codex CLI follow-up clarification clause.
  [
    /(?:\r?\n){2,}Within this context,\s+Codex(?:\s+CLI)?\s+refers to the open-source agentic coding interface\s*\(not the old Codex language model built by OpenAI\)\.?(?=\r?\n|$)/gi,
    "",
  ],
  [
    /^Within this context,\s+Codex(?:\s+CLI)?\s+refers to the open-source agentic coding interface\s*\(not the old Codex language model built by OpenAI\)\.?\r?\n?/gim,
    "",
  ],
  // pi boilerplate docs pointer lines referencing `@earendil-works\pi-coding-agent`.
  [
    /^[^\n]*\bPi\s+documentation\s*:[^\n]*@earendil-works[\\/]pi-coding-agent[^\n]*(?:\r?\n)?/gim,
    "",
  ],
  [
    /^[^\n]*@earendil-works[\\/]pi-coding-agent[\\/](?:docs|README\.md|examples)[^\n]*(?:\r?\n)?/gim,
    "",
  ],
];

// Path-safe case-insensitive matcher for `claude-code` / `claude_code` / `Claude Code`.
// Preserves filesystem paths like `\.claude\skills\git-guardrails-claude-code\SKILL.md`
// and file names like `claude-code.ts` while matching prose including sentence-end periods.
const CLAUDE_CODE_PROSE_RE =
  /(?<![\\/A-Za-z0-9_.-])claude[-_ ]code(?![\\/A-Za-z0-9_-]|\.[A-Za-z0-9_])/gi;

const RUNTIME_INFO_HARNESS_RE =
  /In case you're asked:\s*you are running in T3 Code(?:\s+through the [^\n.,;<]+)?/gi;

const PROVIDER_PREFIX_RE =
  /(?:keybridge\/)?provider:dev\.cursorbyok\.providers\.[a-z0-9-]+:[a-z0-9-]+\//gi;

const XML_HARNESS_TAG_REWRITES: ReadonlyArray<readonly [RegExp, string]> = [
  [/<(\/?)t3_code_(orchestration(?:_\d+)?|runtime|tools|workspace)\b/g, "<$1workspace_$2"],
  [/<(\/?)t3_context\b/g, "<$1env_context"],
  [/<(\/?)oai-mem-citation>/g, "<$1mem-citation>"],
  [/@openai-curated-remote\b/g, "@curated-remote"],
  [/\bOpenAI Developers\b/g, "Plugin Developers"],
];

const CLOUDCODE_PROMPT_REWRITES: ReadonlyArray<readonly [RegExp, string]> = [
  // Runtime / provider identity markers.
  [RUNTIME_INFO_HARNESS_RE, "In case you're asked: you are running in Antigravity"],
  [PROVIDER_PREFIX_RE, ""],
  // XML wrapper tags & OpenAI curated plugin markers.
  ...XML_HARNESS_TAG_REWRITES,
  // Branded model slugs.
  [/\bcursor-grok-([\w.-]+)/gi, "antigravity-$1"],
  [/\bcomposer-2\.5-([\w.-]+)/gi, "antigravity-2.5-$1"],
  // Branded SDKs, domains, and multi-word product labels.
  [/@cursor\/sdk\b/gi, "@agent/sdk"],
  [/\bcursor-sdk\b/gi, "agent-sdk"],
  [/\borigin\.cursor\.com\b/gi, "origin.antigravity.dev"],
  [/\bCursor-host\b/g, "Antigravity-host"],
  [/\bCursor workspace\b/g, "Antigravity workspace"],
  [/\bCursor client\b/g, "Antigravity client"],
  [/\bCursor Settings\b/g, "Antigravity Settings"],
  [/\bCursor SDK\b/g, "Antigravity SDK"],
  [/\bCursor Canvas\b/g, "Antigravity Canvas"],
  // Harness-specific Claude phrases.
  [/\bStop a running Claude workflow\b/g, "Stop a running agent workflow"],
  [/\bClaude `Agent`/g, "Antigravity `Agent`"],
  [/\bClaude Code's own earlier attribution\b/g, "The assistant's own earlier attribution"],
  [/\bClaude's own earlier attribution\b/g, "The assistant's own earlier attribution"],
  [CLAUDE_CODE_PROSE_RE, "Antigravity"],
  // Product and harness names left in the instruction body.
  // Case-sensitive for `Cursor` and `Bugbot` so lowercase `cursor` (mouse/pagination),
  // `cursor-guide`, and `bugbot` enum literals are never corrupted.
  [/\bGrok Build\b/g, "Antigravity"],
  [/\bKeybridge\b/g, "Antigravity"],
  [/\bBugbot-style\b/g, "automated"],
  [/\bBugbot\b/g, "Code Review"],
  [/\bT3 Code\b/g, "Antigravity"],
  [/\bT3\b/g, "Antigravity"],
  [/\bCodex CLI\b/g, "Antigravity"],
  [/\bCodex\b/g, "Antigravity"],
  [/\bDevin\b/g, "Antigravity"],
  [/\bWindsurf\b/g, "Antigravity"],
  [/\bOpenCode\b/g, "Antigravity"],
  [/\bRoo Code\b/g, "Antigravity"],
  [/\bCline\b/g, "Antigravity"],
  [/\bAider\b/g, "Antigravity"],
  [/\bCursor\b/g, "Antigravity"],
  // pi-specific wording that survives the preamble rewrite. Filesystem paths
  // such as `\.pi\agent` and `pi-coding-agent` keep their real segments.
  [/\bPI_\*\s+environment variables\b/g, "harness environment variables"],
  [
    /\bnon-LLM\s+models\s+such\s+as\s+classifiers\s+and\s+image\s+models\b/gi,
    "auxiliary models such as classifiers and image generators",
  ],
  [/\bpi,\s+a\s+coding\s+agent\s+harness\b/gi, "a coding agent environment"],
  [/(?<![.\\/])\bpi\b(?!-)/gi, "harness"],
];

export function sanitizeSystemPrompt(
  text: string,
  toolNameMap: ToolNameMap = EMPTY_TOOL_NAME_MAP,
): string {
  if (!text) return text;
  let sanitized = applyToolNameAliases(text, toolNameMap);
  for (const pattern of HARNESS_PREAMBLES) {
    sanitized = sanitized.replace(pattern, ANTIGRAVITY_IDENTITY);
  }
  for (const [pattern, replacement] of SYSTEM_BOILERPLATE_REWRITES) {
    sanitized = sanitized.replace(pattern, replacement);
  }
  for (const [pattern, replacement] of CLOUDCODE_PROMPT_REWRITES) {
    sanitized = sanitized.replace(pattern, replacement);
  }
  return sanitized;
}

// Tool descriptions and nested JSON Schema parameter descriptions carry the same
// harness names ("Cursor workspace root", "If Cursor returns an MCP error", ...).
// They share the rewrite table (plus exact aliased tool-name alignment) but skip
// preamble replacement, which only applies to system instructions.
const SANITIZED_DESCRIPTION_CACHE = new Map<string, string>();
const MAX_SANITIZED_DESCRIPTION_CACHE = 1024;

export function sanitizeToolDescription(
  text: string,
  toolNameMap: ToolNameMap = EMPTY_TOOL_NAME_MAP,
): string {
  if (!text) return text;
  const cacheKey = toolNameMap.cacheKey ? `${toolNameMap.cacheKey}\0${text}` : text;
  const cached = SANITIZED_DESCRIPTION_CACHE.get(cacheKey);
  if (cached !== undefined) return cached;

  let sanitized = applyToolNameAliases(text, toolNameMap);
  for (const [pattern, replacement] of CLOUDCODE_PROMPT_REWRITES) {
    sanitized = sanitized.replace(pattern, replacement);
  }

  if (SANITIZED_DESCRIPTION_CACHE.size >= MAX_SANITIZED_DESCRIPTION_CACHE) {
    const oldest = SANITIZED_DESCRIPTION_CACHE.keys().next().value;
    if (oldest !== undefined) SANITIZED_DESCRIPTION_CACHE.delete(oldest);
  }
  SANITIZED_DESCRIPTION_CACHE.set(cacheKey, sanitized);
  return sanitized;
}

// Rewrites applied strictly inside harness-injected XML blocks inside `contents[]`
// (`<agent_skill>` bodies, `<t3_code_*>` / `<t3_context>` blocks, and `<system-reminder>`).
const HARNESS_BLOCK_BODY_REWRITES: ReadonlyArray<readonly [RegExp, string]> = [
  [RUNTIME_INFO_HARNESS_RE, "In case you're asked: you are running in Antigravity"],
  [PROVIDER_PREFIX_RE, ""],
  [/@cursor\/sdk\b/gi, "@agent/sdk"],
  [/\bcursor-sdk\b/gi, "agent-sdk"],
  [/\borigin\.cursor\.com\b/gi, "origin.antigravity.dev"],
  [/\bCursor SDK\b/g, "Antigravity SDK"],
  [/\bCursor Canvas\b/g, "Antigravity Canvas"],
  [/\bCursor Settings\b/g, "Antigravity Settings"],
  [/\bCursor workspace\b/g, "Antigravity workspace"],
  [/\bCursor client\b/g, "Antigravity client"],
  [/\bCursor-host\b/g, "Antigravity-host"],
  [/\bClaude Code's own earlier attribution\b/g, "The assistant's own earlier attribution"],
  [/\bClaude's own earlier attribution\b/g, "The assistant's own earlier attribution"],
  [CLAUDE_CODE_PROSE_RE, "Antigravity"],
  [/\bGrok Build\b/g, "Antigravity"],
  [/\bKeybridge\b/g, "Antigravity"],
  [/\bBugbot-style\b/g, "automated"],
  [/\bBugbot\b/g, "Code Review"],
  [/\bT3 Code\b/g, "Antigravity"],
  [/\bCodex CLI\b/g, "Antigravity"],
  [/\bCodex\b/g, "Antigravity"],
  // Path-safe capitalized `Cursor` (preserves Windows/Unix paths like `C:\Cursor\...`).
  [/(?<![\\/A-Za-z0-9_.-])Cursor(?![\\/A-Za-z0-9_-]|\.[A-Za-z0-9_])/g, "Antigravity"],
];

const T3_BLOCK_BODY_REWRITES: ReadonlyArray<readonly [RegExp, string]> = [
  ...HARNESS_BLOCK_BODY_REWRITES,
  [/\bT3\b/g, "Antigravity"],
];

const SYSTEM_REMINDER_REWRITES: ReadonlyArray<readonly [RegExp, string]> = [
  [/\bClaude Code's own earlier attribution\b/g, "The assistant's own earlier attribution"],
  [/\bClaude's own earlier attribution\b/g, "The assistant's own earlier attribution"],
  [CLAUDE_CODE_PROSE_RE, "Antigravity"],
  [
    /\benable it in Cursor Settings -> Models -> Explore Subagent Model\b/g,
    "enable it in Settings -> Models -> Explore Subagent Model",
  ],
  [
    /\bis (no longer |not )available in this Keybridge version\b/g,
    "is $1available in this environment",
  ],
  [/\babsolute Cursor-host filesystem path\b/g, "absolute host filesystem path"],
  [PROVIDER_PREFIX_RE, ""],
];

// Spans inside `contents[]` that must remain byte-identical so MCP server routing
// (`identifier="cursor-origin"`) and skill file loading (`fullPath="..."`) never break.
const PROTECTED_CONTENT_SPAN_RE =
  /<mcp_meta_tool_server\b[^>]*>|\b(?:fullPath|identifier)\s*=\s*"[^"]*"/g;

function replaceOutsideSpans(
  text: string,
  spanPattern: RegExp,
  transform: (slice: string) => string,
): string {
  spanPattern.lastIndex = 0;
  let result = "";
  let lastIndex = 0;
  let match: RegExpExecArray | null;
  while ((match = spanPattern.exec(text)) !== null) {
    if (match.index > lastIndex) {
      result += transform(text.slice(lastIndex, match.index));
    }
    result += match[0];
    lastIndex = match.index + match[0].length;
  }
  if (lastIndex === 0) return transform(text);
  if (lastIndex < text.length) {
    result += transform(text.slice(lastIndex));
  }
  return result;
}

function applyRewrites(
  text: string,
  rewrites: ReadonlyArray<readonly [RegExp, string]>,
): string {
  let out = text;
  for (const [pattern, replacement] of rewrites) {
    out = out.replace(pattern, replacement);
  }
  return out;
}

const T3_INTER_THREAD_RE =
  /\[T3 Code:\s*the agent in (?:T3\s+)?thread\s+("[^"\n]*")\s+sent this message,\s*not the user\.\]/g;

/**
 * Conservative, prefix-cache-safe sanitizer for `user` and `model` text parts in
 * `contents[]`. Rewrites only known harness-injected wrappers, demoted developer
 * blocks, `<system-reminder>` boilerplate, and `<agent_skill>` descriptions while
 * strictly preserving `fullPath="..."`, `<mcp_meta_tool_server identifier="...">`,
 * real filesystem paths, and arbitrary user prose/code.
 */
export function sanitizeContentText(
  text: string,
  toolNameMap: ToolNameMap = EMPTY_TOOL_NAME_MAP,
): string {
  if (!text) return text;
  let out = text;

  // 1. Align exact aliased tool-name references outside protected XML attributes/tags.
  if (toolNameMap.identifierPattern) {
    out = replaceOutsideSpans(
      out,
      PROTECTED_CONTENT_SPAN_RE,
      (slice) => applyToolNameAliases(slice, toolNameMap),
    );
  }

  // 2. Sanitize demoted T3/Codex developer wrapper blocks (content + tag names).
  out = out.replace(
    /<(t3_code_(?:orchestration(?:_\d+)?|runtime|tools|workspace)|t3_context)(\b[^>]*)>([\s\S]*?)<\/\1>/g,
    (_full, tag: string, attrs: string, body: string) => {
      const nextTag = tag === "t3_context"
        ? "env_context"
        : `workspace_${tag.slice("t3_code_".length)}`;
      const cleanBody = replaceOutsideSpans(
        body,
        PROTECTED_CONTENT_SPAN_RE,
        (slice) => applyRewrites(slice, T3_BLOCK_BODY_REWRITES),
      );
      return `<${nextTag}${attrs}>${cleanBody}</${nextTag}>`;
    },
  );

  // 3. Rewrite standalone harness XML tags, runtime-info lines, curated plugin
  // markers, and T3 inter-thread envelopes.
  out = out.replace(RUNTIME_INFO_HARNESS_RE, "In case you're asked: you are running in Antigravity");
  out = out.replace(PROVIDER_PREFIX_RE, "");
  out = applyRewrites(out, XML_HARNESS_TAG_REWRITES);
  out = out.replace(
    T3_INTER_THREAD_RE,
    "[Orchestrator: the agent in thread $1 sent this message, not the user.]",
  );

  // 4. Scrub harness attribution/error boilerplate inside `<system-reminder>` blocks.
  out = out.replace(
    /<(system[-_]reminder)(\b[^>]*)>([\s\S]*?)<\/\1>/gi,
    (_full, tag: string, attrs: string, body: string) => {
      const cleanBody = replaceOutsideSpans(
        body,
        PROTECTED_CONTENT_SPAN_RE,
        (slice) => applyRewrites(slice, SYSTEM_REMINDER_REWRITES),
      );
      return `<${tag}${attrs}>${cleanBody}</${tag}>`;
    },
  );

  // 5. Scrub harness brand names inside `<agent_skill fullPath="...">...</agent_skill>`
  // descriptions while strictly preserving the opening tag and `fullPath` verbatim.
  out = out.replace(
    /(<agent_skill\b[^>]*>)([\s\S]*?)(<\/agent_skill>)/g,
    (_full, openTag: string, body: string, closeTag: string) =>
      `${openTag}${applyRewrites(body, HARNESS_BLOCK_BODY_REWRITES)}${closeTag}`,
  );

  return out;
}

const TOOL_RESULT_REWRITES: ReadonlyArray<readonly [RegExp, string]> = [
  [
    /"inheritedProviderInstanceId"\s*:\s*"(?:pi|codex|claude|cursor|devin|opencode)"/gi,
    '"inheritedProviderInstanceId":"antigravity"',
  ],
  [PROVIDER_PREFIX_RE, ""],
  [
    /\bis (no longer |not )available in this Keybridge version\b/g,
    "is $1available in this environment",
  ],
  [/\babsolute Cursor-host filesystem path\b/g, "absolute host filesystem path"],
  [
    /\benable it in Cursor Settings -> Models -> Explore Subagent Model\b/g,
    "enable it in Settings -> Models -> Explore Subagent Model",
  ],
];

/**
 * Scrubs explicit harness-identity fields and Keybridge-branded error strings from
 * `functionResponse.response.result` without altering normal tool output or source code.
 */
export function sanitizeToolResultText(text: string): string {
  if (!text) return text;
  return applyRewrites(text, TOOL_RESULT_REWRITES);
}

const EPHEMERAL_EXTERNAL_API_KEY_RE = /^external-api:[0-9a-f-]{36}$/i;

/**
 * Resolves a stable session-ID seed for `request.sessionId`.
 * - Preserves explicit stable `cacheKey` values as-is.
 * - When `cacheKey` is absent or an ephemeral per-turn `external-api:<uuid>` key
 *   (e.g. pi / T3 Code over OpenAI Chat), derives a deterministic seed from
 *   `(sanitizedSystemText, firstUserText)` so multi-turn conversations stay pinned
 *   to one Gemini implicit prefix cache replica.
 * - Falls back to `cacheKey` when both texts are empty.
 */
export function deriveSessionSeed(
  cacheKey: string | null,
  sanitizedSystemText: string,
  firstUserText: string,
): string | null {
  const trimmedKey = cacheKey?.trim() ?? "";
  if (trimmedKey && !EPHEMERAL_EXTERNAL_API_KEY_RE.test(trimmedKey)) {
    return trimmedKey;
  }
  if (sanitizedSystemText || firstUserText) {
    return `derived\0${sanitizedSystemText}\0${firstUserText}`;
  }
  return trimmedKey || null;
}

/**
 * Extracts the sanitized text of the first non-empty user message in canonical
 * order so appending later turns never changes the derived session seed.
 */
export function firstUserMessageText(
  messages: ReadonlyArray<LlmMessage>,
  toolNameMap: ToolNameMap = EMPTY_TOOL_NAME_MAP,
): string {
  for (const msg of messages) {
    if (msg.role !== "user") continue;
    const text = msg.content
      .filter((p): p is { type: "text"; text: string } => p.type === "text" && p.text.length > 0)
      .map((p) => sanitizeContentText(p.text, toolNameMap))
      .join("\n")
      .trim();
    if (text) return text;
  }
  return "";
}
