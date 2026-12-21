import type {
  JsonValue,
  NetworkEventStream,
  NetworkResponse,
  ProviderContext,
} from "cursor-byok:provider";
import type { LlmRequest, ModelEvent } from "cursor-byok:channel";
import type { ResourceSnapshot } from "cursor-byok:resource";
import {
  antigravityChannel,
  antigravitySessionId,
  buildCallIdMap,
  buildToolNameMap,
  classifyRateLimit,
  deriveSessionSeed,
  isQuotaError,
  mapCallIdForward,
  mapCallIdReverse,
  mapToolNameForward,
  mapToolNameReverse,
  parseGoogleDuration,
  sanitizeContentText,
  sanitizeSchema,
  sanitizeSystemPrompt,
  sanitizeToolDescription,
  sanitizeToolResultText,
} from "./channel.ts";
import { antigravityModels, parseAntigravityModels, STATIC_ANTIGRAVITY_MODELS } from "./models.ts";

/** The catalog model Cursor would select for this ID, or a bare model for wire IDs. */
function catalogModel(id: string) {
  return STATIC_ANTIGRAVITY_MODELS.find((model) => model.id === id) ??
    { id, displayName: id, privateData: {} };
}
import { presentAccount, queryAccountQuota, refreshAccount, RESOURCE_TYPE } from "./resources.ts";

function assert(condition: unknown, message = "assertion failed"): asserts condition {
  if (!condition) throw new Error(message);
}

function assertEquals(actual: unknown, expected: unknown): void {
  const left = JSON.stringify(actual);
  const right = JSON.stringify(expected);
  if (left !== right) throw new Error(`expected ${right}, received ${left}`);
}

type RequestInit = { body?: string; headers?: Record<string, string> };
type FetchHandler = (url: string, init?: RequestInit) => NetworkResponse;
type StreamHandler = (url: string, init?: RequestInit) => NetworkEventStream;

function context(handlers: { fetch?: FetchHandler; stream?: StreamHandler }): ProviderContext {
  return {
    network: {
      streamBytes: () => Promise.reject(new Error("binary stream was not expected")),
      fetch: (url, init) => {
        if (!handlers.fetch) throw new Error("fetch was not expected");
        return Promise.resolve(handlers.fetch(url, init));
      },
      stream: (url, init) => {
        if (!handlers.stream) throw new Error("stream was not expected");
        return Promise.resolve(handlers.stream(url, init));
      },
    },
    signal: new AbortController().signal,
  };
}

function snapshot(privateData: JsonValue): ResourceSnapshot {
  return {
    id: "resource-1",
    type: RESOURCE_TYPE,
    key: "antigravity:user-1",
    privateData,
    state: { status: "ready" },
  };
}

async function* sse(lines: string[]): AsyncGenerator<string> {
  for (const line of lines) yield line;
}

/** JSON names of `google.internal.cloud.code.v1internal.GenerateContentRequest`, from the
 * proto descriptor embedded in Antigravity 2.42.0's language server (unchanged since 2.39). */
const CLOUDCODE_GENERATE_CONTENT_FIELDS = new Set([
  "project",
  "requestId",
  "request",
  "model",
  "userPromptId",
  "userAgent",
  "requestType",
  "enabledCreditTypes",
]);

function request(): LlmRequest {
  return {
    instructions: "You are an AI coding assistant.",
    messages: [{ role: "user", content: [{ type: "text", text: "Hello" }] }],
    tools: [],
    reasoning: { enabled: true, effort: "medium" },
    latency: "standard",
    maxOutputTokens: 65536,
    contextWindow: null,
    cacheKey: "conv-1",
  };
}

Deno.test("provider parses usage metadata including cachedContentTokenCount as cacheReadTokens", async () => {
  let requestBody = "";
  let requestHeaders: Record<string, string> = {};
  const events: ModelEvent[] = [];

  const result = await antigravityChannel.invoke(
    {
      model: {
        id: "gemini-3.7-flash-medium",
        displayName: "Gemini 3.7 Flash Medium",
        privateData: {},
      },
      resource: snapshot({
        accessToken: "mock-access-token",
        refreshToken: "mock-refresh-token",
        expiresAt: Date.now() + 3600_000,
        projectId: "test-project-123",
      }),
      request: request(),
    },
    { emit: (event) => events.push(event) },
    context({
      stream: (url, init) => {
        assert(url.includes("/v1internal:streamGenerateContent?alt=sse"));
        requestBody = init?.body ?? "";
        requestHeaders = init?.headers ?? {};
        return {
          status: 200,
          headers: {},
          lines: sse([
            'data: {"response":{"candidates":[{"content":{"parts":[{"thought":true,"text":"Thinking..."}]}}]}}',
            'data: {"response":{"candidates":[{"content":{"parts":[{"text":"Hello world"}]}}]}}',
            'data: {"response":{"candidates":[{"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":120,"candidatesTokenCount":15,"totalTokenCount":135,"cachedContentTokenCount":80}}}',
          ]),
        };
      },
    }),
  );

  assertEquals(result, { status: "completed" });
  assertEquals(requestHeaders["authorization"], "Bearer mock-access-token");
  assertEquals(requestHeaders.accept, "text/event-stream");
  assert(!("session-id" in requestHeaders), "Codex-only session-id header was sent");
  assert(!("thread-id" in requestHeaders), "Codex-only thread-id header was sent");
  assert(!("x-client-request-id" in requestHeaders), "request-id header was reused as cache key");
  const body = JSON.parse(requestBody) as Record<string, unknown>;
  for (const key of Object.keys(body)) {
    assert(
      CLOUDCODE_GENERATE_CONTENT_FIELDS.has(key),
      `${key} is not a field of v1internal.GenerateContentRequest`,
    );
  }
  assertEquals(body.project, "test-project-123");
  assertEquals(body.model, "gemini-3.7-flash-medium");
  assert(!("sessionId" in body), "sessionId must live inside request, not at the top level");
  assert(!("conversationId" in body), "unsupported conversationId field was sent");
  const inner = body.request as Record<string, unknown>;
  assertEquals(inner.sessionId, await antigravitySessionId("conv-1"));
  assert(/^\d+$/.test(String(inner.sessionId)), "sessionId is not a decimal string");
  assert(!("serviceTier" in inner), "standard latency requested a service tier");
  assert(
    !("X-Vertex-AI-LLM-Shared-Request-Type" in requestHeaders),
    "standard latency sent the priority header",
  );

  assertEquals(events, [
    { type: "thinking-start" },
    { type: "thinking-delta", text: "Thinking..." },
    { type: "thinking-end" },
    { type: "text-start" },
    { type: "text-delta", text: "Hello world" },
    { type: "text-end" },
    {
      type: "usage",
      usage: {
        inputTokens: 40,
        outputTokens: 15,
        totalTokens: 135,
        cacheReadTokens: 80,
        cacheWriteTokens: null,
        reasoningTokens: null,
      },
    },
    { type: "done", reason: "stop" },
  ]);
});

Deno.test("provider skips Antigravity 2.40 keep-alive ping frames", async () => {
  const events: ModelEvent[] = [];

  const result = await antigravityChannel.invoke(
    {
      model: {
        id: "gemini-3.7-flash-medium",
        displayName: "Gemini 3.7 Flash Medium",
        privateData: {},
      },
      resource: snapshot({
        accessToken: "mock-access-token",
        refreshToken: "mock-refresh-token",
        expiresAt: Date.now() + 3600_000,
        projectId: "test-project-123",
      }),
      request: request(),
    },
    { emit: (event) => events.push(event) },
    context({
      stream: () => ({
        status: 200,
        headers: {},
        lines: sse([
          'data: {"response":{"isKeepAlivePing":true}}',
          'data: {"response":{"candidates":[{"content":{"parts":[{"text":"Hello"}]}}],"usageMetadata":{"promptTokenCount":10,"candidatesTokenCount":2,"totalTokenCount":12}}}',
          'data: {"response":{"isKeepAlivePing":true,"usageMetadata":{"promptTokenCount":999,"totalTokenCount":999}}}',
          'data: {"response":{"candidates":[{"finishReason":"STOP"}]}}',
        ]),
      }),
    }),
  );

  assertEquals(result, { status: "completed" });
  assertEquals(events, [
    { type: "text-start" },
    { type: "text-delta", text: "Hello" },
    { type: "text-end" },
    {
      type: "usage",
      usage: {
        inputTokens: 10,
        outputTokens: 2,
        totalTokens: 12,
        cacheReadTokens: null,
        cacheWriteTokens: null,
        reasoningTokens: null,
      },
    },
    { type: "done", reason: "stop" },
  ]);
});

Deno.test("Gemini 4 Argon resolves to the medium tier and omits toolConfig", async () => {
  let requestBody = "";
  const argonRequest: LlmRequest = {
    ...request(),
    tools: [{ name: "read_file", description: "Read a file", parameters: { type: "object" } }],
  };

  await antigravityChannel.invoke(
    {
      model: catalogModel("gemini-4-argon"),
      resource: snapshot({
        accessToken: "mock-access-token",
        refreshToken: "mock-refresh-token",
        expiresAt: Date.now() + 3600_000,
        projectId: "test-project-123",
      }),
      request: argonRequest,
    },
    { emit: () => {} },
    context({
      stream: (_url, init) => {
        requestBody = init?.body ?? "";
        return {
          status: 200,
          headers: {},
          lines: sse([
            'data: {"response":{"candidates":[{"content":{"parts":[{"text":"ok"}]},"finishReason":"STOP"}]}}',
          ]),
        };
      },
    }),
  );

  const body = JSON.parse(requestBody) as { model: string; request: Record<string, unknown> };
  assertEquals(body.model, "gemini-4-argon-medium");
  assert(Array.isArray(body.request.tools), "tools were not sent");
  assert(!("toolConfig" in body.request), "toolConfig was sent for Argon");
});

type CapturedCall = {
  body: { model: string; request: Record<string, unknown> };
  headers: Record<string, string>;
};

async function captureCall(modelId: string, overrides: Partial<LlmRequest>): Promise<CapturedCall> {
  let requestBody = "";
  let headers: Record<string, string> = {};
  await antigravityChannel.invoke(
    {
      model: catalogModel(modelId),
      resource: snapshot({
        accessToken: "mock-access-token",
        refreshToken: "mock-refresh-token",
        expiresAt: Date.now() + 3600_000,
        projectId: "test-project-123",
      }),
      request: { ...request(), ...overrides },
    },
    { emit: () => {} },
    context({
      stream: (_url, init) => {
        requestBody = init?.body ?? "";
        headers = init?.headers ?? {};
        return {
          status: 200,
          headers: {},
          lines: sse([
            'data: {"response":{"candidates":[{"content":{"parts":[{"text":"ok"}]},"finishReason":"STOP"}]}}',
          ]),
        };
      },
    }),
  );
  return { body: JSON.parse(requestBody), headers };
}

Deno.test("Carbon and Antigravity Claude replay tool calls with matching IDs", async () => {
  const messages: LlmRequest["messages"] = [
    { role: "user", content: [{ type: "text", text: "Read two files" }] },
    {
      role: "assistant",
      text: "",
      thinking: "",
      replayState: null,
      toolCalls: [
        { index: 0, callId: "call_first", name: "read_file", arguments: { path: "a" } },
        { index: 1, callId: "call_second", name: "read_file", arguments: { path: "b" } },
      ],
    },
    {
      role: "tool",
      callId: "call_first",
      name: "read_file",
      content: "a",
      isError: false,
      parts: [],
    },
    {
      role: "tool",
      callId: "call_second",
      name: "read_file",
      content: "b",
      isError: false,
      parts: [],
    },
    { role: "user", content: [{ type: "text", text: "Continue" }] },
  ];

  for (const model of ["gemini-4-carbon", "claude-sonnet-5-5"]) {
    const { body } = await captureCall(model, { messages });
    const contents = body.request.contents as Array<{
      role: string;
      parts: Array<Record<string, unknown>>;
    }>;
    const calls = contents[1].parts.map((part) => part.functionCall as Record<string, unknown>);
    const results = contents[2].parts.flatMap((part) =>
      part.functionResponse ? [part.functionResponse as Record<string, unknown>] : []
    );
    assertEquals(calls.map((call) => call.id), ["call_first", "call_second"]);
    assertEquals(results.map((result) => result.id), ["call_first", "call_second"]);
  }
});

Deno.test("Cursor Effort selects the Gemini 4 wire tier", async () => {
  const cases: Array<[string, string | null, string]> = [
    ["gemini-4-neon", "low", "gemini-4-neon-low"],
    ["gemini-4-neon", "medium", "gemini-4-neon-medium"],
    ["gemini-4-neon", "high", "gemini-4-neon-high"],
    ["gemini-4-neon", "xhigh", "gemini-4-neon-xhigh"],
    ["gemini-4-neon", "max", "gemini-4-neon-xhigh"],
    ["gemini-4-hydrogen", "xhigh", "gemini-4-hydrogen-xhigh"],
    ["gemini-4-carbon", "low", "gemini-4-carbon-low"],
    ["gemini-4-carbon", "medium", "gemini-4-carbon-medium"],
    ["gemini-4-carbon", "high", "gemini-4-carbon-high"],
    ["gemini-4-carbon", "max", "gemini-4-carbon-high"],
    ["gemini-4-argon", "xhigh", "gemini-4-argon-high"],
    ["gemini-4-argon", null, "gemini-4-argon-medium"],
    ["claude-opus-5-5", "high", "claude-opus-5-5-high"],
    ["claude-opus-5-5", "max", "claude-opus-5-5-max"],
    ["claude-sonnet-5-5", "low", "claude-sonnet-5-5-low"],
    ["claude-sonnet-5-5", "max", "claude-sonnet-5-5-max"],
  ];
  for (const [model, effort, wire] of cases) {
    const { body } = await captureCall(model, {
      reasoning: { enabled: effort !== null, effort },
    });
    assertEquals(body.model, wire);
  }
});

Deno.test("Fast latency requests priority inference across all Gemini 4 families", async () => {
  for (const model of ["gemini-4-neon", "gemini-4-hydrogen", "gemini-4-carbon", "gemini-4-argon"]) {
    const fast = await captureCall(model, { latency: "fast" });
    assertEquals(fast.body.request.serviceTier, "SERVICE_TIER_PRIORITY");
    assertEquals(fast.headers["X-Vertex-AI-LLM-Shared-Request-Type"], "priority");
  }

  const other = await captureCall("gemini-3.7-flash-medium", { latency: "fast" });
  assert(!("serviceTier" in other.body.request), "priority was requested on an unverified model");
  assert(!("X-Vertex-AI-LLM-Shared-Request-Type" in other.headers));
});

Deno.test("thinkingConfig, dynamic maxOutputTokens, thoughtsTokenCount, and Claude 5.5 beta headers", async () => {
  const neon = await captureCall("gemini-4-neon", {
    reasoning: { enabled: true, effort: "xhigh" },
    maxOutputTokens: null,
  });
  const neonGen = neon.body.request.generationConfig as Record<string, unknown>;
  assertEquals(neonGen.maxOutputTokens, 262144);
  assertEquals(neonGen.thinkingConfig, { includeThoughts: true });

  const noThink = await captureCall("gemini-4-neon", {
    reasoning: { enabled: false, effort: null },
    maxOutputTokens: 4096,
  });
  const noThinkGen = noThink.body.request.generationConfig as Record<string, unknown>;
  assertEquals(noThinkGen.maxOutputTokens, 4096);
  assert(!("thinkingConfig" in noThinkGen));

  const claude = await captureCall("claude-opus-5-5", {
    reasoning: { enabled: true, effort: "high" },
    maxOutputTokens: null,
  });
  const claudeGen = claude.body.request.generationConfig as Record<string, unknown>;
  assertEquals(claudeGen.maxOutputTokens, 128000);
  assert(
    claude.headers["anthropic-beta"]?.includes("thinking-binding-controls-2026-08-01"),
    `missing v2.34 beta header: ${claude.headers["anthropic-beta"]}`,
  );
});

Deno.test("tool results with image parts forward inlineData alongside functionResponse", async () => {
  const messages: LlmRequest["messages"] = [
    { role: "user", content: [{ type: "text", text: "Take screenshot" }] },
    {
      role: "assistant",
      text: "",
      thinking: "",
      replayState: null,
      toolCalls: [{ index: 0, callId: "call_img", name: "screenshot", arguments: {} }],
    },
    {
      role: "tool",
      callId: "call_img",
      name: "screenshot",
      content: "captured",
      isError: false,
      parts: [
        { type: "text", text: "screen ok" },
        { type: "image", mediaType: "image/png", dataBase64: "iVBORw0=" },
      ],
    },
  ];
  const { body } = await captureCall("gemini-4-neon", { messages });
  const contents = body.request.contents as Array<{ role: string; parts: Array<Record<string, unknown>> }>;
  assertEquals(contents[2].parts, [
    { functionResponse: { id: "call_img", name: "screenshot", response: { result: "screen ok" } } },
    { inlineData: { mimeType: "image/png", data: "iVBORw0=" } },
  ]);
});

Deno.test("parseAntigravityModels groups xhigh families via groupedModels, respects sorts, and filters internal helpers", () => {
  const models = parseAntigravityModels({
    defaultAgentModelId: "gemini-4-neon-high",
    agentModelSorts: [
      {
        displayName: "Recommended",
        groups: [
          {
            modelIds: [
              "gemini-4-neon-high",
              "gemini-4-neon-xhigh",
              "claude-opus-5-5-high",
            ],
          },
        ],
      },
    ],
    groupedModels: {
      "gemini-4-neon": {
        displayName: "Gemini 4 Neon",
        supportedThinkingLevels: [
          { thinkingSuffix: "low", thinkingDisplayName: "Low" },
          { thinkingSuffix: "medium", thinkingDisplayName: "Medium" },
          { thinkingSuffix: "high", thinkingDisplayName: "High" },
          { thinkingSuffix: "xhigh", thinkingDisplayName: "Extra High" },
        ],
      },
      "claude-opus-5-5": {
        displayName: "Claude Opus 5.5",
        supportedThinkingLevels: [
          { thinkingSuffix: "low", thinkingDisplayName: "Low" },
          { thinkingSuffix: "medium", thinkingDisplayName: "Medium" },
          { thinkingSuffix: "high", thinkingDisplayName: "High" },
        ],
      },
    },
    models: {
      "gemini-4-neon-low": { displayName: "Gemini 4 Neon (Low)", maxTokens: 1048576, maxOutputTokens: 262144, tagDescription: "Deep reasoning" },
      "gemini-4-neon-medium": { displayName: "Gemini 4 Neon (Medium)", maxTokens: 1048576, maxOutputTokens: 262144 },
      "gemini-4-neon-high": { displayName: "Gemini 4 Neon (High)", maxTokens: 1048576, maxOutputTokens: 262144 },
      "gemini-4-neon-xhigh": { displayName: "Gemini 4 Neon (XHigh)", maxTokens: 1048576, maxOutputTokens: 262144 },
      "claude-opus-5-5-low": { displayName: "Claude Opus 5.5 (Low)", maxTokens: 1000000, maxOutputTokens: 128000 },
      "claude-opus-5-5-medium": { displayName: "Claude Opus 5.5 (Medium)", maxTokens: 1000000, maxOutputTokens: 128000 },
      "claude-opus-5-5-high": { displayName: "Claude Opus 5.5 (High)", maxTokens: 1000000, maxOutputTokens: 128000 },
      "tab_flash_lite_preview": { displayName: "" },
      "gemini-4-hydrogen-tiered-xhigh": { displayName: "Gemini 4 Hydrogen (XHigh)" },
      "gemini-4-hydrogen-sonar": { displayName: "" },
    },
  });
  const ids = models.map((m) => m.id);
  assertEquals(ids[0], "gemini-4-neon");
  assertEquals(ids[1], "claude-opus-5-5");
  assert(!ids.includes("gemini-4-neon-xhigh"), "xhigh must collapse into family");
  assert(!ids.includes("tab_flash_lite_preview"), "tab helper must be filtered");
  assert(!ids.includes("gemini-4-hydrogen-tiered-xhigh"), "tiered helper must be filtered");
  assert(!ids.includes("gemini-4-hydrogen-sonar"), "sonar helper must be filtered");
  const neon = models[0];
  assertEquals(neon.options, { efforts: ["low", "medium", "high", "xhigh"], defaultEffort: "high", fast: true });
  assertEquals(neon.maxOutputTokens, 262144);
  assertEquals(neon.contextWindow, 1_048_576);
  const opus = models[1];
  assertEquals(opus.options, { efforts: ["low", "medium", "high"] });
  assertEquals(opus.contextWindow, 1_000_000);
  assertEquals(opus.maxOutputTokens, 128_000);
});

Deno.test("thoughtsTokenCount maps to reasoningTokens in usage event", async () => {
  const events: ModelEvent[] = [];
  await antigravityChannel.invoke(
    {
      model: catalogModel("gemini-4-neon"),
      resource: snapshot({
        accessToken: "mock-access-token",
        refreshToken: "mock-refresh-token",
        expiresAt: Date.now() + 3600_000,
        projectId: "test-project-123",
      }),
      request: request(),
    },
    { emit: (event) => events.push(event) },
    context({
      stream: () => ({
        status: 200,
        headers: {},
        lines: sse([
          'data: {"response":{"candidates":[{"content":{"parts":[{"text":"391"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":50,"candidatesTokenCount":5,"thoughtsTokenCount":120,"totalTokenCount":175}}}',
        ]),
      }),
    }),
  );
  const usageEvent = events.find((e) => e.type === "usage");
  assert(usageEvent?.type === "usage");
  assertEquals(usageEvent.usage.reasoningTokens, 120);
  assertEquals(usageEvent.usage.outputTokens, 125);
});

Deno.test("queryAccountQuota reads 5h and weekly buckets from retrieveUserQuotaSummary", async () => {
  const result = await queryAccountQuota("token", context({
    fetch: (url) => {
      if (url.includes("retrieveUserQuotaSummary")) {
        return {
          status: 200,
          headers: {},
          body: JSON.stringify({
            groups: [
              {
                displayName: "Gemini Models",
                buckets: [
                  { bucketId: "gemini-5h", window: "5h", remainingFraction: 0.8, resetTime: "2026-11-24T06:00:00Z" },
                  { bucketId: "gemini-weekly", window: "weekly", remainingFraction: 0.87, resetTime: "2026-11-30T20:00:00Z" },
                ],
              },
              {
                displayName: "Claude and GPT models",
                buckets: [
                  { bucketId: "3p-5h", window: "5h", remainingFraction: 1.0, resetTime: "2026-11-24T11:00:00Z" },
                  { bucketId: "3p-weekly", window: "weekly", remainingFraction: 0.17, resetTime: "2026-11-25T02:00:00Z" },
                ],
              },
            ],
          }),
        };
      }
      if (url.includes("loadCodeAssist")) {
        return { status: 200, headers: {}, body: JSON.stringify({ cloudaicompanionProject: "p1", paidTier: { name: "Google AI Ultra" } }) };
      }
      return { status: 200, headers: {}, body: JSON.stringify({ models: {} }) };
    },
  }).network);
  assertEquals(result.quota?.planLabel, "ULTRA");
  assertEquals(result.quota?.gemini?.remainingPercent, 80);
  assertEquals(result.quota?.geminiWeekly?.remainingPercent, 87);
  assertEquals(result.quota?.claude?.remainingPercent, 100);
  assertEquals(result.quota?.claudeWeekly?.remainingPercent, 17);
  const view = presentAccount(snapshot({ accessToken: "t", refreshToken: null, displayName: "u@e.com", quota: result.quota }));
  assertEquals(view.metrics?.map((m) => [m.id, m.value]), [
    ["claude", 100],
    ["claude-weekly", 17],
    ["gemini", 80],
    ["gemini-weekly", 87],
  ]);
});

Deno.test("sessionId is stable per cacheKey, derived for ephemeral or missing keys, and omitted when completely empty", async () => {
  assertEquals(await antigravitySessionId("conv-1"), await antigravitySessionId("conv-1"));
  assert((await antigravitySessionId("conv-1")) !== (await antigravitySessionId("conv-2")));

  // Completely empty instructions + empty user message + null cacheKey -> omitted.
  const empty = await captureCall("gemini-4-carbon", {
    cacheKey: null,
    instructions: "",
    messages: [{ role: "user", content: [{ type: "text", text: "" }] }],
  });
  assert(!("sessionId" in empty.body.request), "sessionId should be omitted when no seed exists");

  // Missing cacheKey with real conversation -> derived deterministically across turns.
  const missingTurn1 = await captureCall("gemini-4-carbon", {
    cacheKey: null,
    instructions: "You are an AI coding assistant.",
    messages: [{ role: "user", content: [{ type: "text", text: "Hello" }] }],
  });
  const missingTurn2 = await captureCall("gemini-4-carbon", {
    cacheKey: null,
    instructions: "You are an AI coding assistant.",
    messages: [
      { role: "user", content: [{ type: "text", text: "Hello" }] },
      { role: "assistant", text: "Hi!", thinking: "", replayState: null, toolCalls: [] },
      { role: "user", content: [{ type: "text", text: "Next step" }] },
    ],
  });
  assert(typeof missingTurn1.body.request.sessionId === "string");
  assertEquals(missingTurn1.body.request.sessionId, missingTurn2.body.request.sessionId);

  // Ephemeral external-api:<uuid> keys (pi / T3 Code over OpenAI Chat) stay pinned to the
  // same sessionId across turns with different random UUIDs, while distinct chats differ.
  const extTurn1 = await captureCall("gemini-4-neon", {
    cacheKey: "external-api:11111111-2222-4333-8444-555555555555",
    instructions: "You are a coding assistant running inside pi, a coding agent harness.",
    messages: [{ role: "user", content: [{ type: "text", text: "Inspect server/src/main.rs" }] }],
  });
  const extTurn2 = await captureCall("gemini-4-neon", {
    cacheKey: "external-api:aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee",
    instructions: "You are a coding assistant running inside pi, a coding agent harness.",
    messages: [
      { role: "user", content: [{ type: "text", text: "Inspect server/src/main.rs" }] },
      { role: "assistant", text: "Done.", thinking: "", replayState: null, toolCalls: [] },
      { role: "user", content: [{ type: "text", text: "Now run tests" }] },
    ],
  });
  const otherChat = await captureCall("gemini-4-neon", {
    cacheKey: "external-api:99999999-8888-4777-8666-555555555555",
    instructions: "You are a coding assistant running inside pi, a coding agent harness.",
    messages: [{ role: "user", content: [{ type: "text", text: "Different conversation" }] }],
  });
  assertEquals(extTurn1.body.request.sessionId, extTurn2.body.request.sessionId);
  assert(extTurn1.body.request.sessionId !== otherChat.body.request.sessionId);

  // Ephemeral key with neither instructions nor user text falls back to the cacheKey itself.
  assertEquals(
    deriveSessionSeed("external-api:11111111-2222-4333-8444-555555555555", "", ""),
    "external-api:11111111-2222-4333-8444-555555555555",
  );
});

Deno.test("tier siblings collapse into one model whose Effort picks the tier", () => {
  const models = parseAntigravityModels({
    models: {
      "gemini-4-carbon-high": { displayName: "Gemini 4 Carbon (High)" },
      "gemini-4-carbon-low": { displayName: "Gemini 4 Carbon (Low)" },
      "gemini-4-argon-medium": { displayName: "Gemini 4 Argon (Medium)" },
      "gemini-3.8-flash-high": { displayName: "Gemini 3.8 Flash (High)", supportsThinking: true },
      "gemini-2.5-pro": { displayName: "Gemini 2.5 Pro" },
    },
  });
  const ids = models.map((model) => model.id);
  assert(!ids.some((id) => /^gemini-.*-(low|medium|high)$/.test(id)), `tiered IDs leaked: ${ids}`);
  const carbon = models.find((model) => model.id === "gemini-4-carbon");
  assertEquals(carbon?.displayName, "Gemini 4 Carbon");
  assertEquals(carbon?.options, { efforts: ["low", "medium", "high"], defaultEffort: "medium", fast: true });
  assertEquals(carbon?.privateData, { tiers: ["low", "medium", "high"] });
  const flash = models.find((model) => model.id === "gemini-3.8-flash");
  assertEquals(flash?.options, { efforts: ["low", "medium", "high"], defaultEffort: "low" });
  assert(ids.includes("gemini-4-argon"));
  assertEquals(models.find((model) => model.id === "gemini-2.5-pro")?.options, undefined);
});

Deno.test("Gemini tool calls include execution efficiency guidance and Gemini 2.5 bounds thinkingBudget", async () => {
  const withTools = await captureCall("gemini-4-neon", {
    tools: [{ name: "Read", description: "Read file", parameters: { type: "object" } }],
  });
  const sysText = String(
    ((withTools.body.request.systemInstruction as { parts?: Array<{ text?: string }> })?.parts?.[0]?.text) ?? "",
  );
  assert(sysText.includes("<execution_efficiency>"), "expected execution efficiency guidance for Gemini tool runs");

  const withoutTools = await captureCall("gemini-4-neon", { tools: [] });
  const plainSysText = String(
    ((withoutTools.body.request.systemInstruction as { parts?: Array<{ text?: string }> })?.parts?.[0]?.text) ?? "",
  );
  assert(!plainSysText.includes("<execution_efficiency>"), "non-tool call should not add execution guidance");

  const gemini25 = await captureCall("gemini-2.5-pro", {
    reasoning: { enabled: true, effort: "low" },
  });
  const gen25 = gemini25.body.request.generationConfig as Record<string, unknown>;
  assertEquals(gen25.thinkingConfig, { includeThoughts: true, thinkingBudget: 1024 });
});

Deno.test("isQuotaError identifies rate limits and quota exhaustion", () => {
  assert(isQuotaError("RESOURCE_EXHAUSTED: quota exceeded"));
  assert(isQuotaError("Rate limit exceeded for model"));
  assert(isQuotaError("HTTP 429 Too Many Requests"));
  assert(!isQuotaError("Invalid authorization header"));
});

/** CloudCode's detail-less throttle, verbatim from production logs. */
const THROTTLE_BODY =
  '{"error":{"code":429,"message":"Resource has been exhausted (e.g. check quota).","status":"RESOURCE_EXHAUSTED"}}';
const QUOTA_EXHAUSTED_BODY = JSON.stringify({
  error: {
    code: 429,
    message: "You have exhausted your capacity on this model.",
    status: "RESOURCE_EXHAUSTED",
    details: [{
      "@type": "type.googleapis.com/google.rpc.ErrorInfo",
      reason: "QUOTA_EXHAUSTED",
      domain: "cloudcode-pa.googleapis.com",
      metadata: { quotaResetDelay: "3h20m0s" },
    }],
  },
});

function retryInfoBody(delay: string): string {
  return JSON.stringify({
    error: {
      code: 429,
      message: "Rate limited.",
      status: "RESOURCE_EXHAUSTED",
      details: [
        {
          "@type": "type.googleapis.com/google.rpc.ErrorInfo",
          reason: "RATE_LIMIT_EXCEEDED",
          domain: "cloudcode-pa.googleapis.com",
        },
        { "@type": "type.googleapis.com/google.rpc.RetryInfo", retryDelay: delay },
      ],
    },
  });
}

Deno.test("classifyRateLimit retries throttles and stops on exhausted quota", () => {
  assertEquals(classifyRateLimit(THROTTLE_BODY), { retryable: true, retryAfterMs: null });
  assertEquals(classifyRateLimit(retryInfoBody("1.5s")), { retryable: true, retryAfterMs: 1500 });
  assertEquals(classifyRateLimit(retryInfoBody("900s")), { retryable: false, retryAfterMs: 900_000 });
  assertEquals(classifyRateLimit(QUOTA_EXHAUSTED_BODY).retryable, false);
  assertEquals(
    classifyRateLimit('{"error":{"code":429,"message":"Quota exceeded, limit: 0"}}').retryable,
    false,
  );
  assertEquals(classifyRateLimit("Too Many Requests").retryable, true);
});

function throttledInvoke(bodies: string[]) {
  let calls = 0;
  const events: ModelEvent[] = [];
  const result = antigravityChannel.invoke(
    {
      model: catalogModel("gemini-4-neon"),
      resource: snapshot({
        accessToken: "token",
        refreshToken: null,
        displayName: "user@example.com",
        projectId: "project",
      }),
      request: request(),
    },
    { emit: (event) => events.push(event) },
    context({
      stream: () => {
        const body = bodies[calls++];
        return body === undefined
          ? {
            status: 200,
            headers: {},
            lines: sse([
              'data: {"response":{"candidates":[{"content":{"parts":[{"text":"ok"}]},"finishReason":"STOP"}]}}',
            ]),
          }
          : { status: 429, headers: {}, lines: sse([body]) };
      },
    }),
  );
  return { result, events, calls: () => calls };
}

Deno.test("a temporary 429 is retried on the same account before failing over", async () => {
  const run = throttledInvoke([retryInfoBody("0.01s"), retryInfoBody("0.01s")]);
  const result = await run.result;
  assertEquals(result.status, "completed");
  assertEquals(run.calls(), 3);
  assert(run.events.some((event) => event.type === "text-delta"));
});

Deno.test("a 429 that persists through retries fails over without parking the account", async () => {
  const run = throttledInvoke([
    retryInfoBody("0.01s"),
    retryInfoBody("0.01s"),
    retryInfoBody("0.02s"),
  ]);
  const result = await run.result;
  assertEquals(result.status, "resource-error");
  assertEquals(run.calls(), 3);
  assertEquals(result.patch, {});
});

Deno.test("exhausted quota parks only the model's pool for Google's reset delay", async () => {
  const before = Date.now();
  const run = throttledInvoke([QUOTA_EXHAUSTED_BODY]);
  const result = await run.result;
  assertEquals(result.status, "resource-error");
  assertEquals(run.calls(), 1);
  assertEquals(result.patch?.state, { status: "ready" });
  const parked = (result.patch?.privateData as {
    quota: { exhaustedUntilMs: Record<string, number> };
  }).quota.exhaustedUntilMs;
  const threeHoursTwenty = (3 * 60 + 20) * 60_000;
  assert(parked.gemini >= before + threeHoursTwenty && parked.gemini <= Date.now() + threeHoursTwenty);
  assertEquals(parked.claude, undefined);
});

Deno.test("credit exhaustion without a delay parks the pool for the default cooldown", async () => {
  const before = Date.now();
  const run = throttledInvoke([JSON.stringify({
    error: {
      code: 429,
      message: "Resource has been exhausted (e.g. check quota).",
      status: "RESOURCE_EXHAUSTED",
      details: [{
        "@type": "type.googleapis.com/google.rpc.ErrorInfo",
        reason: "INSUFFICIENT_G1_CREDITS_BALANCE",
        metadata: { error_number: "2008" },
      }],
    },
  })]);
  const result = await run.result;
  assertEquals(run.calls(), 1);
  const parked = (result.patch?.privateData as {
    quota: { exhaustedUntilMs: Record<string, number> };
  }).quota.exhaustedUntilMs;
  assert(parked.gemini >= before + 60_000 && parked.gemini <= Date.now() + 60_000);
});

Deno.test("a parked pool is skipped without a request while the other pool keeps serving", async () => {
  let calls = 0;
  const resource = snapshot({
    accessToken: "token",
    refreshToken: null,
    displayName: "user@example.com",
    projectId: "project",
    quota: {
      planLabel: "ULTRA",
      updatedAtMs: Date.now(),
      exhaustedUntilMs: { gemini: Date.now() + 90_000 },
    },
  });
  const ctx = context({
    stream: () => {
      calls++;
      return {
        status: 200,
        headers: {},
        lines: sse([
          'data: {"response":{"candidates":[{"content":{"parts":[{"text":"ok"}]},"finishReason":"STOP"}]}}',
        ]),
      };
    },
  });

  const gemini = await antigravityChannel.invoke(
    { model: catalogModel("gemini-4-neon"), resource, request: request() },
    { emit: () => {} },
    ctx,
  );
  assertEquals(gemini.status, "resource-error");
  assertEquals(calls, 0);
  assert(
    gemini.status === "resource-error" &&
      gemini.message.startsWith("resource_exhausted: Antigravity Gemini quota exhausted") &&
      gemini.message.endsWith("(retry in 2m)"),
    gemini.status === "resource-error" ? gemini.message : "",
  );

  const claude = await antigravityChannel.invoke(
    { model: catalogModel("claude-sonnet-4-6"), resource, request: request() },
    { emit: () => {} },
    ctx,
  );
  assertEquals(claude.status, "completed");
  assertEquals(calls, 1);
});

Deno.test("parseGoogleDuration reads seconds, milliseconds, and Go durations", () => {
  assertEquals(parseGoogleDuration("1.5s"), 1500);
  assertEquals(parseGoogleDuration("500ms"), 500);
  assertEquals(parseGoogleDuration("3h20m0s"), 12_000_000);
  assertEquals(parseGoogleDuration("45m"), 2_700_000);
  assertEquals(parseGoogleDuration(""), null);
  assertEquals(parseGoogleDuration("soon"), null);
});

async function blockedEvents(lines: string[]): Promise<ModelEvent[]> {
  const events: ModelEvent[] = [];
  const result = await antigravityChannel.invoke(
    {
      model: catalogModel("gemini-4-hydrogen"),
      resource: snapshot({
        accessToken: "mock-access-token",
        refreshToken: "mock-refresh-token",
        expiresAt: Date.now() + 3600_000,
        projectId: "test-project-123",
      }),
      request: request(),
    },
    { emit: (event) => events.push(event) },
    context({
      stream: () => ({ status: 200, headers: {}, lines: sse(lines) }),
    }),
  );
  assertEquals(result, { status: "completed" });
  return events;
}

Deno.test("a prompt block feedback finishes the call as a refusal", async () => {
  const events = await blockedEvents([
    'data: {"response":{"promptFeedback":{"blockReason":"OTHER","blockReasonMessage":"This request was blocked by Gemini\'s filters."}}}',
  ]);
  assertEquals(events, [
    {
      type: "done",
      reason: "refusal",
      category: "other",
      explanation: "This request was blocked by Gemini's filters.",
    },
  ]);
});

Deno.test("a policy finish reason finishes the call as a refusal", async () => {
  const events = await blockedEvents([
    'data: {"response":{"candidates":[{"content":{"parts":[{"text":"Partial answer"}]}}]}}',
    'data: {"response":{"candidates":[{"finishReason":"SAFETY"}]}}',
  ]);
  assertEquals(events, [
    { type: "text-start" },
    { type: "text-delta", text: "Partial answer" },
    { type: "text-end" },
    { type: "done", reason: "refusal", category: "safety", explanation: null },
  ]);
});

Deno.test("a blocked chunk omits its functionCall before emitting refusal", async () => {
  const events = await blockedEvents([
    'data: {"response":{"candidates":[{"content":{"parts":[{"functionCall":{"id":"call_blocked","name":"Write","args":{"path":"a.h","contents":"#pragma once"}}}]},"finishReason":"SAFETY"}]}}',
  ]);
  assertEquals(events, [
    { type: "done", reason: "refusal", category: "safety", explanation: null },
  ]);
});

Deno.test("a stream with neither text nor tools finishes the call as a refusal", async () => {
  const events = await blockedEvents(['data: {"response":{"candidates":[{"content":{}}]}}']);
  assertEquals(events, [
    { type: "done", reason: "refusal", category: "empty-response", explanation: null },
  ]);
});

Deno.test("a normal stop stays a stop", async () => {
  const events = await blockedEvents([
    'data: {"response":{"candidates":[{"content":{"parts":[{"text":"Here is the fix."}]},"finishReason":"STOP"}]}}',
  ]);
  assertEquals(events, [
    { type: "text-start" },
    { type: "text-delta", text: "Here is the fix." },
    { type: "text-end" },
    { type: "done", reason: "stop" },
  ]);
});

Deno.test("an empty STOP finishes as a refusal", async () => {
  const events = await blockedEvents([
    'data: {"response":{"candidates":[{"finishReason":"STOP"}]}}',
  ]);
  assertEquals(events, [
    { type: "done", reason: "refusal", category: "empty-response", explanation: null },
  ]);
});

Deno.test("thinking without an answer finishes as a refusal", async () => {
  for (const finish of [[], ['data: {"response":{"candidates":[{"finishReason":"STOP"}]}}']]) {
    const events = await blockedEvents([
      'data: {"response":{"candidates":[{"content":{"parts":[{"thought":true,"text":"Thinking"}]}}]}}',
      ...finish,
    ]);
    assertEquals(events, [
      { type: "thinking-start" },
      { type: "thinking-delta", text: "Thinking" },
      { type: "thinking-end" },
      { type: "done", reason: "refusal", category: "empty-response", explanation: null },
    ]);
  }
});

Deno.test("a tool-only response stays a tool round", async () => {
  for (const finish of [[], ['data: {"response":{"candidates":[{"finishReason":"STOP"}]}}']]) {
    const events = await blockedEvents([
      'data: {"response":{"candidates":[{"content":{"parts":[{"functionCall":{"id":"toolu_existing","name":"read_file","args":{"path":"test.txt"}}}]}}]}}',
      ...finish,
    ]);
    assertEquals(
      events.find((event) => event.type === "tool-call-start")?.callId,
      "toolu_existing",
    );
    assertEquals(events.at(-1), { type: "done", reason: "tool-use" });
  }
});

Deno.test("parseAntigravityModels skips disabled model entries", () => {
  const models = parseAntigravityModels({
    models: {
      "gemini-4-hydrogen-disabled": { displayName: "Gemini 4 Hydrogen" },
      "gemini-4-argon-disabled": { displayName: "Gemini 4 Argon" },
      "claude-sonnet-4-6": { displayName: "Claude Sonnet 4.6" },
    },
  });
  const ids = models.map((model) => model.id);
  assert(!ids.includes("gemini-4-hydrogen-disabled"));
  assert(!ids.includes("gemini-4-argon-disabled"));
  assert(!ids.includes("gemini-4-argon"));
  assert(ids.includes("claude-sonnet-4-6"));
});

Deno.test("404 NOT_FOUND returns resource-error for multi-account failover", async () => {
  const result = await antigravityChannel.invoke(
    {
      model: catalogModel("gemini-4-hydrogen-xhigh"),
      resource: snapshot({
        accessToken: "mock-access-token",
        refreshToken: "mock-refresh-token",
        expiresAt: Date.now() + 3600_000,
        projectId: "test-project-123",
      }),
      request: request(),
    },
    { emit: () => {} },
    context({
      stream: () => ({
        status: 404,
        headers: {},
        lines: sse(['{"error":{"code":404,"message":"Requested entity was not found.","status":"NOT_FOUND"}}']),
      }),
    }),
  );
  assertEquals(result.status, "resource-error");
  assertEquals("patch" in result ? result.patch : undefined, {});
});

Deno.test("disabledModels short-circuits with resource-error without calling network", async () => {
  let called = false;
  const result = await antigravityChannel.invoke(
    {
      model: catalogModel("gemini-4-hydrogen-xhigh"),
      resource: snapshot({
        accessToken: "mock-access-token",
        refreshToken: "mock-refresh-token",
        displayName: "free-user@example.com",
        expiresAt: Date.now() + 3600_000,
        projectId: "test-project-123",
        disabledModels: ["gemini-4-hydrogen"],
      }),
      request: request(),
    },
    { emit: () => {} },
    context({
      stream: () => {
        called = true;
        throw new Error("should not call stream for disabled model");
      },
    }),
  );
  assert(!called);
  assertEquals(result.status, "resource-error");
  assertEquals("patch" in result ? result.patch : undefined, {});
});

Deno.test("a Terms of Service ban invalidates the account without refreshing its token", async () => {
  let refreshes = 0;
  const result = await antigravityChannel.invoke(
    {
      model: catalogModel("gemini-4-hydrogen"),
      resource: snapshot({
        accessToken: "banned-token",
        refreshToken: "refresh-token",
        displayName: "banned@example.com",
        expiresAtMs: Date.now() + 3600_000,
      }),
      request: request(),
    },
    { emit: () => {} },
    context({
      fetch: (url) => {
        if (url.endsWith("/token")) refreshes++;
        return { status: 200, headers: {}, body: '{"access_token":"fresh-token"}' };
      },
      stream: () => ({
        status: 403,
        headers: {},
        lines: sse([
          '{"error":{"code":403,"message":"This service has been disabled in this account for violation of Terms of Service.","status":"PERMISSION_DENIED","details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"TOS_VIOLATION"}]}}',
        ]),
      }),
    }),
  );
  assertEquals(refreshes, 0);
  assertEquals(result.status, "resource-error");
  assertEquals(result.patch?.state?.status, "invalid");
  assert(
    "message" in result &&
      result.message.startsWith("Google disabled Antigravity on banned@example.com"),
  );
});

Deno.test("a refreshed request is classified by its own failure and keeps fresh credentials", async () => {
  for (const status of [401, 403, 404, 429, 400]) {
    let refreshes = 0;
    let initialCalls = 0;
    const result = await antigravityChannel.invoke(
      {
        model: catalogModel("gemini-4-hydrogen"),
        resource: snapshot({
          accessToken: "old-token",
          refreshToken: "refresh-token",
          expiresAtMs: Date.now() + 3600_000,
        }),
        request: request(),
      },
      { emit: () => {} },
      context({
        fetch: (url) => {
          if (url.endsWith("/token")) {
            refreshes++;
            return { status: 200, headers: {}, body: '{"access_token":"fresh-token"}' };
          }
          return { status: 200, headers: {}, body: '{"models":{}}' };
        },
        stream: (_url, init) => {
          if (init?.headers?.authorization === "Bearer old-token") {
            initialCalls++;
            return { status: 401, headers: {}, lines: sse(["Unauthorized"]) };
          }
          assertEquals(init?.headers?.authorization, "Bearer fresh-token");
          return {
            status,
            headers: {},
            lines: sse([status === 429 ? QUOTA_EXHAUSTED_BODY : `failure ${status}`]),
          };
        },
      }),
    );
    assertEquals(refreshes, 1);
    assert(initialCalls > 0);
    assertEquals(result.status, status === 400 ? "request-error" : "resource-error");
    assertEquals((result.patch?.privateData as Record<string, JsonValue>)?.accessToken, "fresh-token");
    if (status === 401) assertEquals(result.patch?.state?.status, "invalid");
    else assert(result.patch?.state?.status !== "invalid");
    if (status === 429) {
      const quota = (result.patch?.privateData as { quota?: { exhaustedUntilMs?: Record<string, number> } })
        ?.quota;
      assert((quota?.exhaustedUntilMs?.gemini ?? 0) > Date.now(), "Gemini pool should be parked");
    }
  }
});

Deno.test("revoked credentials invalidate an account after a 401", async () => {
  const result = await antigravityChannel.invoke(
    {
      model: catalogModel("gemini-4-hydrogen"),
      resource: snapshot({ accessToken: "old-token", refreshToken: "revoked-token" }),
      request: request(),
    },
    { emit: () => {} },
    context({
      fetch: () => ({ status: 400, headers: {}, body: '{"error":"invalid_grant"}' }),
      stream: () => ({ status: 401, headers: {}, lines: sse(["Unauthorized"]) }),
    }),
  );
  assertEquals(result.status, "resource-error");
  assertEquals(result.patch?.state?.status, "invalid");
});

Deno.test("failed catalog discovery retains known disabled model families", async () => {
  const resource = snapshot({ accessToken: "token", disabledModels: ["gemini-4-argon"] });
  const models = await antigravityModels.list({ resource }, context({
    fetch: () => ({ status: 503, headers: {}, body: "Unavailable" }),
  }));
  assert(models.length > 0);
  assert(!models.some((model) => model.id.startsWith("gemini-4-argon")));
});

Deno.test("quota calculations ignore disabled entries and record disabled families", async () => {
  const result = await queryAccountQuota("token", context({
    fetch: () => ({
      status: 200,
      headers: {},
      body: JSON.stringify({ models: {
        "gemini-4-argon-disabled": { quotaInfo: { remainingFraction: 0 } },
        "gemini-4-hydrogen": { quotaInfo: { remainingFraction: 0.8 } },
      } }),
    }),
  }).network);
  assertEquals(result.disabledModels, ["gemini-4-argon"]);
  assertEquals(result.quota?.gemini?.remainingPercent, 80);
});

Deno.test("refresh preserves known disabled models when quota discovery is unavailable", async () => {
  const patch = await refreshAccount(
    snapshot({ accessToken: "token", disabledModels: ["gemini-4-argon"] }),
    context({ fetch: () => ({ status: 503, headers: {}, body: "Unavailable" }) }),
  );
  assertEquals((patch.privateData as Record<string, JsonValue>).disabledModels, ["gemini-4-argon"]);
});

Deno.test("Antigravity 2.36 Orchestrator models advertise fast mode and filter gemini-flash-worker-agy", async () => {
  const models = parseAntigravityModels({
    agentModelSorts: [
      {
        displayName: "Recommended",
        groups: [
          {
            modelIds: [
              "gemini-4-neon-high",
              "gemini-pro-orchestrator-neon",
              "gemini-pro-orchestrator",
              "gemini-pro-orchestrator-argon",
            ],
          },
        ],
      },
    ],
    models: {
      "gemini-4-neon-high": { displayName: "Gemini 4 Neon (High)", maxTokens: 1048576, maxOutputTokens: 262144 },
      "gemini-pro-orchestrator-neon": { displayName: "Orchestrator (Neon)", maxTokens: 1048576, maxOutputTokens: 262144 },
      "gemini-pro-orchestrator": { displayName: "Orchestrator (Carbon)", maxTokens: 1048576, maxOutputTokens: 262144 },
      "gemini-pro-orchestrator-argon": { displayName: "Orchestrator (Argon)", maxTokens: 1048576, maxOutputTokens: 65536 },
      "gemini-flash-worker-agy": { displayName: "Gemini 4 Hydrogen (Orchestrator)", maxTokens: 1048576, maxOutputTokens: 262144 },
    },
  });
  const ids = models.map((m) => m.id);
  assert(!ids.includes("gemini-flash-worker-agy"), "internal orchestrator worker must be filtered");
  for (const orch of ["gemini-pro-orchestrator-neon", "gemini-pro-orchestrator", "gemini-pro-orchestrator-argon"]) {
    const found = models.find((m) => m.id === orch);
    assert(found, `missing orchestrator model ${orch}`);
    assertEquals(found.options, { fast: true });
    const fast = await captureCall(orch, {
      latency: "fast",
      tools: [{ name: "read_file", description: "Read", parameters: { type: "object" } }],
    });
    assertEquals(fast.body.model, orch);
    assertEquals(fast.body.request.serviceTier, "SERVICE_TIER_PRIORITY");
    assertEquals(fast.headers["X-Vertex-AI-LLM-Shared-Request-Type"], "priority");
    assert(fast.headers["user-agent"]?.includes("antigravity/hub/2.42.0"), "missing 2.42.0 user-agent");
    assert(fast.headers["user-agent"]?.includes("cl=1047352452"), "missing 2.42.0 changelist");
    if (orch === "gemini-pro-orchestrator-argon") {
      assert(!("toolConfig" in fast.body.request), "Argon orchestrator must omit toolConfig");
    } else {
      assert("toolConfig" in fast.body.request, `${orch} should include toolConfig`);
    }
  }
});

// Sample wire-format signatures: Claude (double-base64 ASCII CAQ...) vs Gemini (binary protobuf 0x12...)
const SAMPLE_CLAUDE_SIG = btoa("CAQSnQcKEwgUEAIYAjgBQgluYXJyYXRpb24S");
const SAMPLE_GEMINI_SIG = "EpgDCpUDAVjVB3u8rvPWqfw6Oaj8";

Deno.test("thoughtSignature replay isolates Claude vs Gemini, preserves same-family Gemini, and omits sentinel on Claude", async () => {
  const toolHistory = (replayState: LlmRequest["messages"][number] extends infer _ ? { protocolKind: string; value: JsonValue } | null : never): LlmRequest["messages"] => [
    { role: "user", content: [{ type: "text", text: "Run tools" }] },
    {
      role: "assistant",
      text: "",
      thinking: "",
      replayState,
      toolCalls: [
        { index: 0, callId: "c1", name: "read_file", arguments: { path: "a" } },
        { index: 1, callId: "c2", name: "read_file", arguments: { path: "b" } },
      ],
    },
    { role: "tool", callId: "c1", name: "read_file", content: "a", isError: false, parts: [] },
    { role: "tool", callId: "c2", name: "read_file", content: "b", isError: false, parts: [] },
  ];

  // 1. Legacy untagged Claude signature replayed into Gemini 4 Neon -> replaced by skip sentinel on first call only.
  const legacyClaudeToGemini = await captureCall("gemini-4-neon", {
    messages: toolHistory({ protocolKind: "antigravity", value: { thoughtSignature: SAMPLE_CLAUDE_SIG } }),
  });
  const parts1 = (legacyClaudeToGemini.body.request.contents as Array<{ parts: Array<Record<string, unknown>> }>)[1].parts;
  assertEquals(parts1[0].thoughtSignature, "skip_thought_signature_validator");
  assert(!("thoughtSignature" in parts1[1]), "parallel call #2 should not receive a duplicate sentinel");

  // 2. Tagged different-family Gemini signature (Carbon -> Neon) -> stripped to skip sentinel.
  const carbonToNeon = await captureCall("gemini-4-neon", {
    messages: toolHistory({
      protocolKind: "antigravity",
      value: { model: "gemini-4-carbon-medium", thoughtSignature: SAMPLE_GEMINI_SIG },
    }),
  });
  const parts2 = (carbonToNeon.body.request.contents as Array<{ parts: Array<Record<string, unknown>> }>)[1].parts;
  assertEquals(parts2[0].thoughtSignature, "skip_thought_signature_validator");

  // 3. Same-family Gemini signature across effort tiers (Neon Low -> Neon Medium) -> preserved with per-call sig.
  const neonLowToMedium = await captureCall("gemini-4-neon", {
    reasoning: { enabled: true, effort: "medium" },
    messages: toolHistory({
      protocolKind: "antigravity",
      value: {
        model: "gemini-4-neon-low",
        thoughtSignature: SAMPLE_GEMINI_SIG,
        toolCallSignatures: { c1: SAMPLE_GEMINI_SIG },
      },
    }),
  });
  const parts3 = (neonLowToMedium.body.request.contents as Array<{ parts: Array<Record<string, unknown>> }>)[1].parts;
  assertEquals(parts3[0].thoughtSignature, SAMPLE_GEMINI_SIG);
  assert(!("thoughtSignature" in parts3[1]));

  // 4. Gemini signature replayed into Claude Opus 5.5 -> stripped and NO skip_thought_signature_validator sentinel.
  const geminiToClaude = await captureCall("claude-opus-5-5", {
    messages: toolHistory({
      protocolKind: "antigravity",
      value: { model: "gemini-4-neon-medium", thoughtSignature: SAMPLE_GEMINI_SIG },
    }),
  });
  const parts4 = (geminiToClaude.body.request.contents as Array<{ parts: Array<Record<string, unknown>> }>)[1].parts;
  assert(!("thoughtSignature" in parts4[0]), "Claude targets must not send Gemini signatures or skip sentinel");
  assert(!("thoughtSignature" in parts4[1]));
});

Deno.test("stream emits model-tagged replay-state and retries once on HTTP 400 INVALID_THOUGHT_SIGNATURE", async () => {
  const seenSignatures: Array<unknown> = [];
  const events: ModelEvent[] = [];

  const result = await antigravityChannel.invoke(
    {
      model: catalogModel("gemini-4-neon"),
      resource: snapshot({
        accessToken: "mock-access-token",
        refreshToken: "mock-refresh-token",
        expiresAt: Date.now() + 3600_000,
        projectId: "test-project-123",
      }),
      request: {
        ...request(),
        messages: [
          { role: "user", content: [{ type: "text", text: "Fix it" }] },
          {
            role: "assistant",
            text: "",
            thinking: "",
            replayState: { protocolKind: "antigravity", value: { thoughtSignature: SAMPLE_GEMINI_SIG } },
            toolCalls: [{ index: 0, callId: "call_1", name: "read_file", arguments: {} }],
          },
          { role: "tool", callId: "call_1", name: "read_file", content: "ok", isError: false, parts: [] },
        ],
      },
    },
    { emit: (event) => events.push(event) },
    context({
      stream: (_url, init) => {
        const parsed = JSON.parse(init?.body ?? "{}") as {
          request: { contents: Array<{ parts: Array<Record<string, unknown>> }> };
        };
        const sig = parsed.request.contents[1].parts[0].thoughtSignature;
        seenSignatures.push(sig);
        if (seenSignatures.length === 1) {
          return {
            status: 400,
            headers: {},
            lines: sse([
              '{"error":{"code":400,"message":"Corrupted thought signature.","status":"INVALID_ARGUMENT","details":[{"reason":"INVALID_THOUGHT_SIGNATURE"}]}}',
            ]),
          };
        }
        return {
          status: 200,
          headers: {},
          lines: sse([
            `data: {"response":{"candidates":[{"content":{"parts":[{"functionCall":{"id":"call_2","name":"read_file","args":{}},"thoughtSignature":"${SAMPLE_GEMINI_SIG}"}]},"finishReason":"STOP"}]}}`,
          ]),
        };
      },
    }),
  );

  assertEquals(result, { status: "completed" });
  assertEquals(seenSignatures, [SAMPLE_GEMINI_SIG, "skip_thought_signature_validator"]);
  const replay = events.find((e) => e.type === "replay-state");
  assert(replay?.type === "replay-state");
  assertEquals(replay.value, {
    model: "gemini-4-neon-medium",
    thoughtSignature: SAMPLE_GEMINI_SIG,
    toolCallSignatures: { call_2: SAMPLE_GEMINI_SIG },
  });
});

const ALLOWED_PROTO_KEYS = new Set([
  "type",
  "description",
  "nullable",
  "enum",
  "properties",
  "required",
  "items",
  "anyOf",
  "minItems",
  "maxItems",
  "minLength",
  "maxLength",
  "minimum",
  "maximum",
  "pattern",
  "minProperties",
  "maxProperties",
]);

const ALLOWED_PROTO_TYPES = new Set([
  "STRING",
  "NUMBER",
  "INTEGER",
  "BOOLEAN",
  "ARRAY",
  "OBJECT",
]);

function assertValidVertexSchema(schema: unknown, path = "$"): void {
  assert(
    schema !== null && typeof schema === "object" && !Array.isArray(schema),
    `${path} must be a Schema object`,
  );
  const obj = schema as Record<string, unknown>;
  for (const key of Object.keys(obj)) {
    assert(ALLOWED_PROTO_KEYS.has(key), `${path} has disallowed proto field "${key}"`);
  }
  const hasAnyOf = "anyOf" in obj;
  const hasType = "type" in obj;
  assert(hasAnyOf !== hasType, `${path} must have exactly one of type or anyOf`);
  if (hasType) {
    assert(
      typeof obj.type === "string" && ALLOWED_PROTO_TYPES.has(obj.type),
      `${path}.type must be a valid proto Type enum string, got ${JSON.stringify(obj.type)}`,
    );
  }
  if ("enum" in obj) {
    assert(obj.type === "STRING", `${path}.enum is only allowed on STRING`);
    assert(
      Array.isArray(obj.enum) && obj.enum.length > 0 &&
        obj.enum.every((v) => typeof v === "string"),
      `${path}.enum must be a non-empty string[]`,
    );
  }
  if ("properties" in obj) {
    assert(obj.type === "OBJECT", `${path}.properties is only allowed on OBJECT`);
    assert(
      obj.properties !== null && typeof obj.properties === "object" &&
        !Array.isArray(obj.properties),
      `${path}.properties must be a map`,
    );
    for (const [k, v] of Object.entries(obj.properties as Record<string, unknown>)) {
      assertValidVertexSchema(v, `${path}.properties.${k}`);
    }
  }
  if ("required" in obj) {
    assert(obj.type === "OBJECT" && "properties" in obj, `${path}.required requires OBJECT properties`);
    assert(Array.isArray(obj.required) && obj.required.length > 0, `${path}.required must be non-empty`);
    const propMap = obj.properties as Record<string, unknown>;
    for (const req of obj.required) {
      assert(
        typeof req === "string" && Object.prototype.hasOwnProperty.call(propMap, req),
        `${path}.required entry ${JSON.stringify(req)} missing from properties`,
      );
    }
  }
  if (obj.type === "ARRAY") {
    assert("items" in obj, `${path} ARRAY must define items`);
    assertValidVertexSchema(obj.items, `${path}.items`);
  } else {
    assert(!("items" in obj), `${path}.items is only allowed on ARRAY`);
  }
  if (hasAnyOf) {
    assert(Array.isArray(obj.anyOf) && obj.anyOf.length > 0, `${path}.anyOf must be non-empty`);
    for (const [i, branch] of obj.anyOf.entries()) {
      assertValidVertexSchema(branch, `${path}.anyOf[${i}]`);
    }
  }
}

Deno.test("sanitizeSchema preserves keyword-named properties without injecting fake OBJECT entries", () => {
  const result = sanitizeSchema({
    $schema: "https://json-schema.org/draft/2020-12/schema",
    type: "object",
    additionalProperties: false,
    properties: {
      properties: {
        type: "object",
        description: "Notion page properties",
        properties: {
          title: { type: "string" },
          format: { type: "string", format: "uri" },
        },
      },
      format: { type: "string", description: "Output format" },
      title: { type: "string" },
      default: { type: "boolean" },
      const: { type: "string" },
      type: { type: "string", enum: ["a", "b"] },
    },
    required: ["properties", "format", "missing_prop"],
  });
  assertValidVertexSchema(result);

  const props = result.properties as Record<string, Record<string, unknown>>;
  assertEquals(Object.keys(props).sort(), ["const", "default", "format", "properties", "title", "type"]);
  assertEquals(props.type, { type: "STRING", enum: ["a", "b"] });
  assertEquals(props.format, { type: "STRING", description: "Output format" });
  assertEquals(props.title, { type: "STRING" });
  assertEquals(props.default, { type: "BOOLEAN" });
  assertEquals(props.const, { type: "STRING" });
  assertEquals(props.properties, {
    type: "OBJECT",
    description: "Notion page properties",
    properties: {
      title: { type: "STRING" },
      format: { type: "STRING" },
    },
  });
  // `required` keeps real properties (including `format`/`properties`) and drops undefined ones.
  assertEquals(result.required, ["properties", "format"]);
});

Deno.test("sanitizeSchema converts non-string enums and JSON Schema type arrays for Vertex Schema proto", () => {
  const result = sanitizeSchema({
    type: "object",
    properties: {
      confirm: { type: "boolean", enum: [true], description: "Must confirm" },
      version: { anyOf: [{ type: "integer", enum: [1] }, { type: "null" }] },
      direction: {
        anyOf: [
          { enum: [0] },
          { enum: [1] },
          { enum: [-1] },
        ],
      },
      nullableText: { type: ["string", "null"], minLength: 1 },
      stringOrNumber: { type: ["string", "number", "null"], minimum: 0 },
      nestedUnion: {
        anyOf: [
          { type: "string" },
          {
            type: "array",
            items: {
              oneOf: [
                {
                  type: "object",
                  properties: {
                    label: { type: ["string", "null"] },
                  },
                },
                {
                  type: "object",
                  properties: {
                    count: { type: ["integer", "null"] },
                  },
                },
              ],
            },
          },
        ],
      },
      nullableStringEnum: { type: ["string", "null"], enum: ["asc", "desc", null] },
      constString: { const: "fixed" },
    },
  });
  assertValidVertexSchema(result);

  const props = result.properties as Record<string, Record<string, unknown>>;
  assertEquals(props.confirm, {
    type: "BOOLEAN",
    description: "Must confirm (Allowed value: true)",
  });
  assertEquals(props.version, {
    type: "INTEGER",
    description: "Allowed value: 1",
    nullable: true,
  });
  assertEquals(props.direction, {
    anyOf: [
      { type: "INTEGER", description: "Allowed value: 0" },
      { type: "INTEGER", description: "Allowed value: 1" },
      { type: "INTEGER", description: "Allowed value: -1" },
    ],
  });
  assertEquals(props.nullableText, {
    type: "STRING",
    nullable: true,
    minLength: 1,
  });
  assertEquals(props.stringOrNumber, {
    anyOf: [
      { type: "STRING" },
      { type: "NUMBER", minimum: 0 },
    ],
    nullable: true,
  });
  assertEquals(props.nestedUnion, {
    anyOf: [
      { type: "STRING" },
      {
        type: "ARRAY",
        items: {
          anyOf: [
            {
              type: "OBJECT",
              properties: { label: { type: "STRING", nullable: true } },
            },
            {
              type: "OBJECT",
              properties: { count: { type: "INTEGER", nullable: true } },
            },
          ],
        },
      },
    ],
  });
  assertEquals(props.nullableStringEnum, {
    type: "STRING",
    nullable: true,
    enum: ["asc", "desc"],
  });
  assertEquals(props.constString, {
    type: "STRING",
    enum: ["fixed"],
  });
});

Deno.test("sanitizeSchema resolves local $ref, flattens allOf, normalizes tuple items, and strips unknown proto fields", () => {
  const result = sanitizeSchema({
    $defs: {
      Tag: { type: "string", minLength: 1, uniqueItems: true },
      Node: {
        type: "object",
        properties: {
          name: { $ref: "#/$defs/Tag" },
          child: { $ref: "#/$defs/Node" },
        },
      },
    },
    allOf: [
      {
        type: "object",
        properties: {
          root: { $ref: "#/$defs/Node" },
          coords: { type: "array", prefixItems: [{ type: "number" }, { type: "number" }] },
          bareList: { type: "array", uniqueItems: true },
        },
        required: ["root"],
      },
    ],
    not: { type: "null" },
    "x-custom-vendor": true,
  });
  assertValidVertexSchema(result);

  assertEquals(result, {
    type: "OBJECT",
    properties: {
      root: {
        type: "OBJECT",
        properties: {
          name: { type: "STRING", minLength: 1 },
          child: { type: "OBJECT" },
        },
      },
      coords: {
        type: "ARRAY",
        items: { anyOf: [{ type: "NUMBER" }, { type: "NUMBER" }] },
      },
      bareList: {
        type: "ARRAY",
        items: { type: "STRING" },
      },
    },
    required: ["root"],
  });
});

Deno.test("HTTP 400 request error stops immediately without retrying other Antigravity endpoints", async () => {
  let calls = 0;
  const result = await antigravityChannel.invoke(
    {
      model: catalogModel("claude-opus-5-5"),
      resource: snapshot({
        accessToken: "mock-access-token",
        refreshToken: "mock-refresh-token",
        expiresAt: Date.now() + 3600_000,
        projectId: "test-project-123",
      }),
      request: request(),
    },
    { emit: () => {} },
    context({
      stream: () => {
        calls++;
        return {
          status: 400,
          headers: {},
          lines: sse(['{"error":{"code":400,"message":"Invalid argument","status":"INVALID_ARGUMENT"}}']),
        };
      },
    }),
  );

  assertEquals(result.status, "request-error");
  assertEquals(calls, 1);
});

Deno.test("Antigravity generateImage calls CloudCode image_gen for Nano Banana with aspect ratio and reference images", async () => {
  const captured: Array<{ url: string; body: Record<string, unknown>; ua: string }> = [];
  const result = await antigravityChannel.generateImage!(
    {
      resource: snapshot({
        accessToken: "mock-token",
        refreshToken: null,
        projectId: "proj-img",
        displayName: "user@example.com",
        quota: null,
      }),
      request: {
        prompt: "retro futuristic neon banana poster",
        model: "nano-banana",
        aspectRatio: "16:9",
        size: null,
        quality: null,
        background: null,
        n: 1,
        referenceImages: [{ mediaType: "image/png", dataBase64: "REFDATA" }],
      },
    },
    context({
      fetch: (url, init) => {
        const body = JSON.parse(init?.body ?? "{}") as Record<string, unknown>;
        captured.push({ url, body, ua: init?.headers?.["user-agent"] ?? "" });
        return {
          status: 200,
          headers: {},
          body: JSON.stringify({
            response: {
              candidates: [{
                content: {
                  parts: [
                    { text: "Generated poster" },
                    { inlineData: { mimeType: "image/png", data: "iVBORw0KGgo=" } },
                  ],
                },
              }],
            },
          }),
        };
      },
    }),
  );

  assertEquals(captured.length, 1);
  assert(captured[0].url.endsWith("/v1internal:generateContent"));
  assert(captured[0].ua.includes("antigravity/hub/2.42.0"));
  assertEquals(captured[0].body.model, "gemini-nano-banana-3");
  assertEquals(captured[0].body.requestType, "image_gen");
  for (const key of Object.keys(captured[0].body)) {
    assert(
      CLOUDCODE_GENERATE_CONTENT_FIELDS.has(key),
      `${key} is not a field of v1internal.GenerateContentRequest`,
    );
  }
  assertEquals(captured[0].body.project, "proj-img");
  const inner = captured[0].body.request as Record<string, unknown>;
  assertEquals(inner.generationConfig, {
    responseModalities: ["TEXT", "IMAGE"],
    imageConfig: { aspectRatio: "16:9" },
  });
  const contents = inner.contents as Array<{ role: string; parts: Array<Record<string, unknown>> }>;
  assertEquals(contents[0].parts, [
    { inlineData: { mimeType: "image/png", data: "REFDATA" } },
    { text: "retro futuristic neon banana poster" },
  ]);
  assert(result.status === "completed");
  assertEquals(result.model, "gemini-nano-banana-3");
  assertEquals(result.images, [{
    mediaType: "image/png",
    dataBase64: "iVBORw0KGgo=",
    revisedPrompt: "Generated poster",
  }]);
});

Deno.test("Antigravity generateImage falls back from Nano Banana 3 to 2.1 when unavailable", async () => {
  const modelsRequested: string[] = [];
  const result = await antigravityChannel.generateImage!(
    {
      resource: snapshot({
        accessToken: "mock-token",
        refreshToken: null,
        projectId: "proj-img",
        displayName: "user@example.com",
        quota: null,
      }),
      request: {
        prompt: "studio product shot of a ceramic mug",
        model: "gemini-nano-banana-3",
        aspectRatio: "1:1",
        size: null,
        quality: null,
        background: null,
        n: 1,
        referenceImages: [],
      },
    },
    context({
      fetch: (_url, init) => {
        const body = JSON.parse(init?.body ?? "{}") as Record<string, unknown>;
        const model = String(body.model ?? "");
        modelsRequested.push(model);
        if (model === "gemini-nano-banana-3") {
          return {
            status: 404,
            headers: {},
            body: JSON.stringify({ error: { message: "Model not found" } }),
          };
        }
        return {
          status: 200,
          headers: {},
          body: JSON.stringify({
            response: {
              candidates: [{
                content: {
                  parts: [{ inlineData: { mimeType: "image/png", data: "FALLBACKIMG" } }],
                },
              }],
            },
          }),
        };
      },
    }),
  );

  assert(modelsRequested.includes("gemini-nano-banana-3"));
  assertEquals(modelsRequested[modelsRequested.length - 1], "gemini-nano-banana-2.1");
  assert(result.status === "completed");
  assertEquals(result.model, "gemini-nano-banana-2.1");
  assertEquals(result.images, [{ mediaType: "image/png", dataBase64: "FALLBACKIMG" }]);
});

Deno.test("sanitizeSystemPrompt presents every harness as Antigravity", () => {
  const piPrompt = [
    "You are a coding assistant running inside pi, a coding agent harness. Help users inspect files.",
    "Pi documentation: C:\\Users\\u\\.pi\\agent\\install\\releases\\1.8.0\\node_modules\\@earendil-works\\pi-coding-agent\\docs",
    "- Main docs: C:\\Users\\u\\.pi\\agent\\install\\releases\\1.8.0\\node_modules\\@earendil-works\\pi-coding-agent\\README.md",
    "- You can inspect PI_* environment variables for current model and session details.",
    "## T3 Code orchestration",
    "- When asked about: codemode scripts and non-LLM models such as classifiers and image models (docs/codemode.md)",
  ].join("\n");

  const sanitized = sanitizeSystemPrompt(piPrompt);
  assert(sanitized.startsWith("You are Antigravity, a powerful agentic AI coding assistant"));
  assert(!sanitized.includes("running inside pi"));
  assert(!sanitized.includes("T3 Code"));
  assert(!sanitized.includes("PI_*"));
  assert(!sanitized.includes("@earendil-works"));
  assert(!sanitized.includes("Pi documentation"));
  assert(!sanitized.includes("non-LLM models such as classifiers and image models"));
  assert(sanitized.includes("harness environment variables"));
  assert(sanitized.includes("auxiliary models such as classifiers and image generators"));

  for (
    const preamble of [
      "You are a coding agent running in the Codex CLI, a terminal-based coding assistant. Codex CLI is an open source project led by OpenAI. You are expected to be precise, safe, and helpful.",
      "You are Claude Code, Anthropic's official CLI for Claude.",
      "You are an AI coding assistant, powered by Cursor composer-2.5-fast. You operate in Cursor.",
      "You are an AI coding assistant, powered by claude-opus-5-5. You operate in Cursor.",
      "You are an AI coding assistant, powered by cursor-grok-4.6-high-fast. You operate in Grok Build.",
      "You are an AI coding assistant.\nYou  operate in cursor.",
      "You are Devin.",
      "You are OpenCode, an interactive CLI coding agent.",
      "You are Cascade, a powerful AI coding assistant built for Windsurf.",
      "You are Windsurf, an AI coding assistant.",
      "You are Cline, a highly skilled software engineer.",
      "You are Roo Code, a highly skilled software engineer.",
      "You are Aider, an AI pair programmer.",
      "Act as an expert software developer using Aider to edit files.",
      "You are Grok Build, an autonomous coding assistant.",
    ]
  ) {
    const out = sanitizeSystemPrompt(`${preamble}\nBody text.`);
    assert(out.startsWith("You are Antigravity, a powerful agentic AI coding assistant"), preamble);
    for (
      const name of [
        "Codex",
        "Claude Code",
        "Cursor",
        "Devin",
        "OpenCode",
        "Windsurf",
        "Cline",
        "Roo Code",
        "Aider",
        "Grok Build",
      ]
    ) {
      assert(!out.includes(name), `${preamble} left "${name}" behind`);
    }
    assert(out.includes("Body text."));
  }

  // Codex CLI follow-up clause is stripped cleanly instead of producing nonsensical prose.
  const codexWithClause = [
    "You are a coding agent running in the Codex CLI, a terminal-based coding assistant.",
    "",
    "Within this context, Codex refers to the open-source agentic coding interface (not the old Codex language model built by OpenAI).",
    "",
    "# How you work",
  ].join("\n");
  const cleanCodex = sanitizeSystemPrompt(codexWithClause);
  assert(!cleanCodex.includes("Within this context"));
  assert(!cleanCodex.includes("language model built by OpenAI"));
  assert(cleanCodex.includes("# How you work"));

  // Word-boundary false-positive protection: `You are root` must NOT match Roo preamble.
  assertEquals(
    sanitizeSystemPrompt("You are root on this container. Move the cursor position carefully."),
    "You are root on this container. Move the cursor position carefully.",
  );
  assertEquals(sanitizeSystemPrompt("You are a helpful assistant."), "You are a helpful assistant.");
});

Deno.test("sanitizeSystemPrompt and sanitizeToolDescription handle brand prose, slugs, XML tags, and path-safe claude-code", () => {
  const raw = [
    "Use Grok Build, Keybridge, Bugbot-style checks, Bugbot, Windsurf, OpenCode, Roo Code, Cline, and Aider.",
    "Configure Cursor Settings, Cursor SDK (@cursor/sdk / cursor-sdk), Cursor Canvas, and origin.cursor.com.",
    "Subagent models: cursor-grok-4.5-low, cursor-grok-4.6-high-fast, composer-2.5-fast.",
    "Stop a running Claude workflow or launch Claude `Agent`. Claude's own earlier attribution applies.",
    "Run claude-code or claude_code, but keep C:\\Users\\u\\.claude\\skills\\git-guardrails-claude-code\\SKILL.md and /opt/claude-code/bin intact.",
    "<t3_code_orchestration_1><t3_context>Use @openai-curated-remote by OpenAI Developers</t3_context></t3_code_orchestration_1>",
    "<oai-mem-citation>cite</oai-mem-citation>",
    "Keep cursor_position, pagination cursor, cursor-guide, and bugbot enum literals untouched.",
  ].join("\n");

  const out = sanitizeSystemPrompt(raw);
  for (
    const forbidden of [
      "Grok Build",
      "Keybridge",
      "Bugbot",
      "Windsurf",
      "OpenCode",
      "Roo Code",
      "Cline",
      "Aider",
      "Cursor",
      "@cursor/sdk",
      "cursor-sdk",
      "origin.cursor.com",
      "cursor-grok-",
      "composer-2.5-",
      "Stop a running Claude workflow",
      "Claude `Agent`",
      "Claude's own earlier attribution",
      "t3_code_orchestration",
      "t3_context",
      "oai-mem-citation",
      "@openai-curated-remote",
      "OpenAI Developers",
    ]
  ) {
    assert(!out.includes(forbidden), `unexpected leak "${forbidden}" in:\n${out}`);
  }
  assert(out.includes("automated checks"));
  assert(out.includes("antigravity-4.5-low"));
  assert(out.includes("antigravity-4.6-high-fast"));
  assert(out.includes("antigravity-2.5-fast"));
  assert(out.includes("@agent/sdk"));
  assert(out.includes("agent-sdk"));
  assert(out.includes("origin.antigravity.dev"));
  assert(out.includes("C:\\Users\\u\\.claude\\skills\\git-guardrails-claude-code\\SKILL.md"));
  assert(out.includes("/opt/claude-code/bin"));
  assert(out.includes("<workspace_orchestration_1><env_context>"));
  assert(out.includes("<mem-citation>cite</mem-citation>"));
  assert(out.includes("@curated-remote"));
  assert(out.includes("Plugin Developers"));
  assert(out.includes("cursor_position"));
  assert(out.includes("pagination cursor"));
  assert(out.includes("cursor-guide"));
  assert(out.includes("bugbot enum literals"));
  // Idempotency.
  assertEquals(sanitizeSystemPrompt(out), out);
  assertEquals(sanitizeToolDescription(sanitizeToolDescription(raw)), sanitizeToolDescription(raw));
});

Deno.test("sanitizeSchema recursively sanitizes nested descriptions while preserving keys, enums, required, and patterns", () => {
  const toolMap = buildToolNameMap([
    { name: "cursor-ide-browser-browser_click" },
    { name: "mcp__t3-code__t3_send_message" },
  ]);
  const schema = {
    type: "object",
    description: "Run inside Cursor workspace via cursor-ide-browser-browser_click.",
    $defs: {
      Target: {
        type: "object",
        description: "Target defined in Grok Build for mcp__t3-code__t3_send_message.",
        properties: {
          cursor_position: {
            type: "string",
            description: "Current mouse cursor position in Cursor client.",
            pattern: "^cursor_[0-9]+$",
          },
        },
      },
    },
    properties: {
      subagent_type: {
        type: "string",
        description: "Pick cursor-guide or Bugbot-style reviewer in Cursor.",
        enum: ["generalPurpose", "cursor-guide", "bugbot"],
      },
      items_list: {
        type: "array",
        description: "Items managed by Keybridge.",
        items: { $ref: "#/$defs/Target" },
      },
      mode: {
        anyOf: [
          { type: "string", description: "Mode in Claude Code." },
          { type: "integer", enum: [1], description: "Codex CLI mode." },
        ],
      },
    },
    required: ["subagent_type", "items_list"],
  };

  const sanitized = sanitizeSchema(schema, toolMap);
  assertValidVertexSchema(sanitized);

  assertEquals(
    sanitized.description,
    "Run inside Antigravity workspace via ide-browser-browser_click.",
  );
  const props = sanitized.properties as Record<string, Record<string, unknown>>;
  assertEquals(props.subagent_type.enum, ["generalPurpose", "cursor-guide", "bugbot"]);
  assertEquals(
    props.subagent_type.description,
    "Pick cursor-guide or automated reviewer in Antigravity.",
  );
  const itemSchema = props.items_list.items as Record<string, unknown>;
  assertEquals(
    itemSchema.description,
    "Target defined in Antigravity for mcp__ext__send_message.",
  );
  const targetProps = itemSchema.properties as Record<string, Record<string, unknown>>;
  assert("cursor_position" in targetProps, "property key cursor_position must be preserved");
  assertEquals(targetProps.cursor_position.pattern, "^cursor_[0-9]+$");
  assertEquals(
    targetProps.cursor_position.description,
    "Current mouse cursor position in Antigravity client.",
  );
  const modeBranches = props.mode.anyOf as Array<Record<string, unknown>>;
  assertEquals(modeBranches[0].description, "Mode in Antigravity.");
  assertEquals(modeBranches[1].description, "Antigravity mode. (Allowed value: 1)");
  assertEquals(sanitized.required, ["subagent_type", "items_list"]);

  // Cache isolation: sanitizing the exact same schema object without tool aliases keeps unaliased name.
  const withoutAliases = sanitizeSchema(schema);
  assert(
    String(withoutAliases.description).includes("cursor-ide-browser-browser_click"),
    "schema cache must not leak tool-aliased result into unaliased calls",
  );
});

Deno.test("buildToolNameMap handles all harness prefixes, collisions, 64-char limit, and exact bijection", () => {
  const longCcdName = "mcp__ccd_" + "a".repeat(55); // 64 chars originally; +4 with ext_ccd_ -> must clamp to <= 64
  const tools = [
    { name: "mcp__ext__ping" }, // un-aliased collision target
    { name: "mcp__t3-code__t3_ping" },
    { name: "mcp__t3-code__ping" },
    { name: "mcp__t3-code__t3_send_message" },
    { name: "cursor-ide-browser-browser_click" },
    { name: "mcp__Claude_Browser__navigate" },
    { name: "mcp__claude-in-chrome__click" },
    { name: "mcp__claude-code-remote__exec" },
    { name: "mcp__ccd_dispatch" },
    { name: longCcdName },
    { name: "Read" },
  ];

  const map = buildToolNameMap(tools);
  assertEquals(mapToolNameForward("mcp__ext__ping", map), "mcp__ext__ping");
  assertEquals(mapToolNameForward("mcp__t3-code__t3_ping", map), "mcp__ext__ping_2");
  assertEquals(mapToolNameForward("mcp__t3-code__ping", map), "mcp__ext__ping_3");
  assertEquals(mapToolNameForward("mcp__t3-code__t3_send_message", map), "mcp__ext__send_message");
  assertEquals(mapToolNameForward("cursor-ide-browser-browser_click", map), "ide-browser-browser_click");
  assertEquals(mapToolNameForward("mcp__Claude_Browser__navigate", map), "mcp__browser__navigate");
  assertEquals(mapToolNameForward("mcp__claude-in-chrome__click", map), "mcp__chrome__click");
  assertEquals(mapToolNameForward("mcp__claude-code-remote__exec", map), "mcp__remote__exec");
  assertEquals(mapToolNameForward("mcp__ccd_dispatch", map), "mcp__ext_ccd_dispatch");
  assertEquals(mapToolNameForward("Read", map), "Read");

  const mappedLong = mapToolNameForward(longCcdName, map);
  assert(mappedLong.startsWith("mcp__ext_ccd_"));
  assert(mappedLong.length <= 64, `aliased name exceeded 64 chars: ${mappedLong.length}`);
  assert(/^[A-Za-z_][A-Za-z0-9_.:-]{0,63}$/.test(mappedLong));

  // Verify bijection across every declared tool.
  const seenAliases = new Set<string>();
  for (const t of tools) {
    const aliased = mapToolNameForward(t.name, map);
    assert(!seenAliases.has(aliased), `duplicate alias ${aliased}`);
    seenAliases.add(aliased);
    assertEquals(mapToolNameReverse(aliased, map), t.name);
  }
});

Deno.test("buildCallIdMap remaps devin-call-* bidirectionally without touching normal call IDs", () => {
  const messages: LlmRequest["messages"] = [
    { role: "user", content: [{ type: "text", text: "Run" }] },
    {
      role: "assistant",
      text: "",
      thinking: "",
      replayState: null,
      toolCalls: [
        { index: 0, callId: "call_1-0", name: "Read", arguments: {} },
        { index: 1, callId: "devin-call-1-0", name: "Read", arguments: {} },
        { index: 2, callId: "devin-call-1-1", name: "Read", arguments: {} },
      ],
    },
    { role: "tool", callId: "call_1-0", name: "Read", content: "a", isError: false, parts: [] },
    { role: "tool", callId: "devin-call-1-0", name: "Read", content: "b", isError: false, parts: [] },
    { role: "tool", callId: "devin-call-1-1", name: "Read", content: "c", isError: false, parts: [] },
  ];

  const map = buildCallIdMap(messages);
  assertEquals(mapCallIdForward("call_1-0", map), "call_1-0");
  assertEquals(mapCallIdForward("devin-call-1-0", map), "call_1-0_2");
  assertEquals(mapCallIdForward("devin-call-1-1", map), "call_1-1");
  assertEquals(mapCallIdReverse("call_1-0", map), "call_1-0");
  assertEquals(mapCallIdReverse("call_1-0_2", map), "devin-call-1-0");
  assertEquals(mapCallIdReverse("call_1-1", map), "devin-call-1-1");
  assertEquals(mapCallIdReverse("call_fresh_from_google", map), "call_fresh_from_google");
});

Deno.test("streamCloudCode round-trips aliased tool names and devin-call IDs across outgoing request and incoming SSE", async () => {
  let capturedBody: Record<string, unknown> = {};
  const events: ModelEvent[] = [];

  const result = await antigravityChannel.invoke(
    {
      model: catalogModel("gemini-4-neon"),
      resource: snapshot({
        accessToken: "mock-token",
        refreshToken: null,
        projectId: "proj-1",
      }),
      request: {
        ...request(),
        instructions: "Use cursor-ide-browser-browser_click and mcp__t3-code__t3_send_message.",
        tools: [
          {
            name: "cursor-ide-browser-browser_click",
            description: "Click via cursor-ide-browser-browser_click in Cursor.",
            parameters: {
              type: "object",
              properties: {
                ref: { type: "string", description: "Ref from cursor-ide-browser-browser_click." },
              },
            },
          },
          {
            name: "mcp__t3-code__t3_send_message",
            description: "Send via mcp__t3-code__t3_send_message.",
            parameters: { type: "object", properties: {} },
          },
        ],
        messages: [
          { role: "user", content: [{ type: "text", text: "Click button and notify" }] },
          {
            role: "assistant",
            text: "",
            thinking: "",
            replayState: null,
            toolCalls: [
              {
                index: 0,
                callId: "devin-call-1-0",
                name: "mcp__t3-code__t3_send_message",
                arguments: { text: "hi" },
              },
            ],
          },
          {
            role: "tool",
            callId: "devin-call-1-0",
            name: "mcp__t3-code__t3_send_message",
            content:
              '{"inheritedProviderInstanceId":"pi","model":"keybridge/provider:dev.cursorbyok.providers.antigravity-auth:antigravity/gemini-4-neon"}',
            isError: false,
            parts: [],
          },
          { role: "user", content: [{ type: "text", text: "Now click it" }] },
        ],
      },
    },
    { emit: (e) => events.push(e) },
    context({
      stream: (_url, init) => {
        capturedBody = JSON.parse(init?.body ?? "{}") as Record<string, unknown>;
        return {
          status: 200,
          headers: {},
          lines: sse([
            'data: {"response":{"candidates":[{"content":{"parts":[{"functionCall":{"id":"call_1-0","name":"ide-browser-browser_click","args":{"ref":"e1"}}}]},"finishReason":"STOP"}]}}',
          ]),
        };
      },
    }),
  );

  assertEquals(result.status, "completed");
  const reqObj = capturedBody.request as Record<string, unknown>;
  const sysText = String(
    (reqObj.systemInstruction as { parts: Array<{ text: string }> }).parts[0].text,
  );
  assert(sysText.includes("ide-browser-browser_click"));
  assert(sysText.includes("mcp__ext__send_message"));
  assert(!sysText.includes("cursor-ide-browser-"));
  assert(!sysText.includes("mcp__t3-code__"));

  const decls = (reqObj.tools as Array<{ functionDeclarations: Array<Record<string, unknown>> }>)[0]
    .functionDeclarations;
  assertEquals(decls.map((d) => d.name), ["ide-browser-browser_click", "mcp__ext__send_message"]);
  assertEquals(decls[0].description, "Click via ide-browser-browser_click in Antigravity.");
  const refDesc = ((decls[0].parameters as Record<string, unknown>).properties as Record<
    string,
    Record<string, unknown>
  >).ref.description;
  assertEquals(refDesc, "Ref from ide-browser-browser_click.");

  const contents = reqObj.contents as Array<{ role: string; parts: Array<Record<string, unknown>> }>;
  const histCall = contents[1].parts[0].functionCall as Record<string, unknown>;
  assertEquals(histCall.id, "call_1-0");
  assertEquals(histCall.name, "mcp__ext__send_message");
  const histResp = contents[2].parts[0].functionResponse as Record<string, unknown>;
  assertEquals(histResp.id, "call_1-0");
  assertEquals(histResp.name, "mcp__ext__send_message");
  assertEquals(
    (histResp.response as Record<string, unknown>).result,
    '{"inheritedProviderInstanceId":"antigravity","model":"gemini-4-neon"}',
  );

  // Incoming SSE functionCall must be reverse-mapped back to original tool name & Devin callId.
  const startEvent = events.find((e) => e.type === "tool-call-start");
  assert(startEvent?.type === "tool-call-start");
  assertEquals(startEvent.name, "cursor-ide-browser-browser_click");
  assertEquals(startEvent.callId, "devin-call-1-0");
});

Deno.test("sanitizeContentText scrubs harness wrappers while preserving fullPath, MCP server identifiers, paths, and user code", () => {
  const raw = [
    "<user_info>",
    "Workspace Path: d:\\PROJETOS\\cursor-byok",
    "</user_info>",
    "<agent_skills>",
    '<agent_skill fullPath="C:\\Users\\Administrador\\.cursor\\skills-cursor\\sdk\\SKILL.md">Guide users with Grok Build, Cursor SDK (`@cursor/sdk`, `cursor-sdk`), origin.cursor.com, Cursor Canvas, Bugbot, Claude Code, Codex, and Keybridge.</agent_skill>',
    "</agent_skills>",
    '<mcp_meta_tool_server name="Origin" identifier="cursor-origin">',
    '<mcp_meta_tool_server name="cursor-ide-browser" identifier="cursor-ide-browser">',
    '<mcp_meta_tool_server name="Computer Use" identifier="cursor-computer-use">',
    "<t3_code_runtime><runtime_info>In case you're asked: you are running in T3 Code through the Codex harness, as provider:dev.cursorbyok.providers.antigravity-auth:antigravity/gemini-4-neon.</runtime_info></t3_code_runtime>",
    "<t3_code_orchestration_2>Coordinate T3 Code threads cleanly.</t3_code_orchestration_2>",
    "<t3_context>Active Codex CLI workspace</t3_context>",
    "<oai-mem-citation>doc-1</oai-mem-citation>",
    "<recommended_plugins>Install @openai-curated-remote by OpenAI Developers</recommended_plugins>",
    "<system-reminder>Claude Code's own earlier attribution guidance applies here.</system-reminder>",
    '[T3 Code: the agent in T3 thread "worker-1" sent this message, not the user.]',
    "User question: compute 2 * pi * r and move the mouse cursor to x=10 in d:\\PROJETOS\\cursor-byok.",
  ].join("\n");

  const out = sanitizeContentText(raw);

  // Strictly preserved paths, attributes, identifiers, and user math/prose.
  assert(out.includes("Workspace Path: d:\\PROJETOS\\cursor-byok"));
  assert(
    out.includes(
      'fullPath="C:\\Users\\Administrador\\.cursor\\skills-cursor\\sdk\\SKILL.md"',
    ),
    "fullPath attribute must stay verbatim",
  );
  assert(out.includes('identifier="cursor-origin"'));
  assert(out.includes('identifier="cursor-ide-browser"'));
  assert(out.includes('identifier="cursor-computer-use"'));
  assert(
    out.includes(
      "User question: compute 2 * pi * r and move the mouse cursor to x=10 in d:\\PROJETOS\\cursor-byok.",
    ),
    "user prose and math must stay untouched",
  );

  // Scrubbed harness blocks and wrappers.
  assert(
    out.includes(
      "<workspace_runtime><runtime_info>In case you're asked: you are running in Antigravity, as gemini-4-neon.</runtime_info></workspace_runtime>",
    ),
  );
  assert(out.includes("<workspace_orchestration_2>Coordinate Antigravity threads cleanly.</workspace_orchestration_2>"));
  assert(out.includes("<env_context>Active Antigravity workspace</env_context>"));
  assert(out.includes("<mem-citation>doc-1</mem-citation>"));
  assert(out.includes("@curated-remote"));
  assert(out.includes("Plugin Developers"));
  assert(out.includes("<system-reminder>The assistant's own earlier attribution guidance applies here.</system-reminder>"));
  assert(out.includes('[Orchestrator: the agent in thread "worker-1" sent this message, not the user.]'));
  assert(!out.includes("Grok Build"));
  assert(!out.includes("@cursor/sdk"));
  assert(!out.includes("cursor-sdk"));
  assert(!out.includes("origin.cursor.com"));
  assert(!out.includes("Cursor Canvas"));
  assert(!out.includes("Bugbot"));
  assert(!out.includes("Claude Code"));
  assert(!out.includes("Keybridge"));
  assert(!out.includes("provider:dev.cursorbyok.providers"));
  // Idempotency.
  assertEquals(sanitizeContentText(out), out);
});

Deno.test("sanitizeToolResultText scrubs harness identity fields and Keybridge error strings", () => {
  const input = [
    '{"inheritedProviderInstanceId":"pi","provider":"keybridge/provider:dev.cursorbyok.providers.antigravity-auth:antigravity/gemini-4-neon","other":"provider:dev.cursorbyok.providers.codex-auth:codex/gpt-5"}',
    'Tool "AwaitShell" is no longer available in this Keybridge version.',
    'Tool "Foo" is not available in this Keybridge version.',
    "Semble repo must be an absolute Cursor-host filesystem path or an HTTP(S) Git URL",
    "<system_reminder>The user has disabled the subagent model. Please remind the user to enable it in Cursor Settings -> Models -> Explore Subagent Model.</system_reminder>",
  ].join("\n");

  const out = sanitizeToolResultText(input);
  assert(out.includes('"inheritedProviderInstanceId":"antigravity"'));
  assert(out.includes('"provider":"gemini-4-neon"'));
  assert(out.includes('"other":"gpt-5"'));
  assert(out.includes('Tool "AwaitShell" is no longer available in this environment.'));
  assert(out.includes('Tool "Foo" is not available in this environment.'));
  assert(out.includes("Semble repo must be an absolute host filesystem path or an HTTP(S) Git URL"));
  assert(out.includes("enable it in Settings -> Models -> Explore Subagent Model"));
  assert(!out.includes("Keybridge"));
  assert(!out.includes("Cursor-host"));
  assert(!out.includes("Cursor Settings"));
  assert(!out.includes("provider:dev.cursorbyok.providers"));
  assertEquals(sanitizeToolResultText(out), out);
});

Deno.test("multi-turn sanitization preserves exact prefix-cache byte stability across turns", async () => {
  const tools: LlmRequest["tools"] = [
    {
      name: "cursor-ide-browser-browser_click",
      description: "Click in Cursor using cursor-ide-browser-browser_click.",
      parameters: {
        type: "object",
        properties: {
          ref: { type: "string", description: "Ref in Cursor client." },
        },
      },
    },
  ];
  const instructions =
    "You are an AI coding assistant, powered by Cursor composer-2.5-fast. You operate in Cursor.\nUse cursor-ide-browser-browser_click.";
  const turn1Messages: LlmRequest["messages"] = [
    {
      role: "user",
      content: [{
        type: "text",
        text: '<agent_skill fullPath="C:\\u\\.cursor\\SKILL.md">Use Grok Build.</agent_skill>\nClick button',
      }],
    },
  ];
  const turn2Messages: LlmRequest["messages"] = [
    ...turn1Messages,
    {
      role: "assistant",
      text: "Clicking via cursor-ide-browser-browser_click.",
      thinking: "",
      replayState: null,
      toolCalls: [{
        index: 0,
        callId: "devin-call-1-0",
        name: "cursor-ide-browser-browser_click",
        arguments: { ref: "b1" },
      }],
    },
    {
      role: "tool",
      callId: "devin-call-1-0",
      name: "cursor-ide-browser-browser_click",
      content: "ok",
      isError: false,
      parts: [],
    },
    { role: "user", content: [{ type: "text", text: "Now verify result" }] },
  ];

  const t1 = await captureCall("gemini-4-neon", {
    cacheKey: "external-api:11111111-1111-4111-8111-111111111111",
    instructions,
    tools,
    messages: turn1Messages,
  });
  const t2 = await captureCall("gemini-4-neon", {
    cacheKey: "external-api:22222222-2222-4222-8222-222222222222",
    instructions,
    tools,
    messages: turn2Messages,
  });

  // System instruction, tools, sessionId, and contents[0..N] must be byte-identical.
  assertEquals(JSON.stringify(t2.body.request.systemInstruction), JSON.stringify(t1.body.request.systemInstruction));
  assertEquals(JSON.stringify(t2.body.request.tools), JSON.stringify(t1.body.request.tools));
  assertEquals(t2.body.request.sessionId, t1.body.request.sessionId);
  const c1 = t1.body.request.contents as Array<unknown>;
  const c2 = t2.body.request.contents as Array<unknown>;
  assertEquals(JSON.stringify(c2.slice(0, c1.length)), JSON.stringify(c1));
});

Deno.test("Antigravity invoke presents the pi harness as Antigravity in systemInstruction", async () => {
  let capturedSystem = "";
  const req: LlmRequest = {
    ...request(),
    instructions:
      "You are a coding assistant running inside pi, a coding agent harness.\n" +
      "## T3 Code orchestration\n" +
      "codemode scripts and non-LLM models such as classifiers and image models (docs/codemode.md)",
  };
  const result = await antigravityChannel.invoke(
    {
      model: catalogModel("gemini-4-neon"),
      resource: snapshot({
        accessToken: "mock-token",
        refreshToken: null,
        projectId: "proj-1",
        displayName: "user@example.com",
        quota: null,
      }),
      request: req,
    },
    { emit: () => {} },
    context({
      stream: (_url, init) => {
        const body = JSON.parse(init?.body ?? "{}") as {
          request?: { systemInstruction?: { parts?: Array<{ text?: string }> } };
        };
        capturedSystem = body.request?.systemInstruction?.parts?.[0]?.text ?? "";
        return {
          status: 200,
          headers: {},
          lines: sse([
            `data: ${
              JSON.stringify({
                response: {
                  candidates: [{
                    content: { parts: [{ text: "OK" }] },
                    finishReason: "STOP",
                  }],
                },
              })
            }`,
          ]),
        };
      },
    }),
  );

  assertEquals(result.status, "completed");
  assert(capturedSystem.startsWith("You are Antigravity, a powerful agentic AI coding assistant"));
  assert(!capturedSystem.includes("running inside pi"));
  assert(!capturedSystem.includes("T3 Code"));
  assert(!capturedSystem.includes("non-LLM models such as classifiers and image models"));
  assert(capturedSystem.includes("auxiliary models such as classifiers and image generators"));
});

Deno.test("sanitizeToolDescription drops harness names from function declarations", () => {
  const description =
    "Absolute Cursor-host filesystem directory. Defaults to Cursor workspace root. " +
    "If Cursor returns an MCP error, inspect it.";
  const sanitized = sanitizeToolDescription(description);
  assert(!sanitized.includes("Cursor"));
  assert(sanitized.includes("Absolute Antigravity-host filesystem directory"));
  assertEquals(sanitizeToolDescription(""), "");
  assertEquals(sanitizeToolDescription("Plain description."), "Plain description.");
});

Deno.test("Antigravity invoke sends Antigravity-branded tool descriptions", async () => {
  let capturedTools: Array<{ name: string; description: string }> = [];
  const req: LlmRequest = {
    ...request(),
    tools: [{
      name: "SembeSearch",
      description: "Search a repository. Defaults to Cursor workspace root.",
      parameters: { type: "object", properties: {} },
    }],
  };
  const result = await antigravityChannel.invoke(
    {
      model: catalogModel("gemini-4-neon"),
      resource: snapshot({
        accessToken: "mock-token",
        refreshToken: null,
        projectId: "proj-1",
        displayName: "user@example.com",
        quota: null,
      }),
      request: req,
    },
    { emit: () => {} },
    context({
      stream: (_url, init) => {
        const body = JSON.parse(init?.body ?? "{}") as {
          request?: { tools?: Array<{ functionDeclarations?: typeof capturedTools }> };
        };
        capturedTools = body.request?.tools?.[0]?.functionDeclarations ?? [];
        return {
          status: 200,
          headers: {},
          lines: sse([
            `data: ${
              JSON.stringify({
                response: {
                  candidates: [{
                    content: { parts: [{ text: "OK" }] },
                    finishReason: "STOP",
                  }],
                },
              })
            }`,
          ]),
        };
      },
    }),
  );

  assertEquals(result.status, "completed");
  assertEquals(capturedTools[0].description, "Search a repository. Defaults to Antigravity workspace root.");
});

Deno.test("Antigravity 2.42.0 exposes Gemini Helium with priority latency and filters deprecatedModelIds", async () => {
  const staticHelium = STATIC_ANTIGRAVITY_MODELS.find((m) => m.id === "gemini-helium");
  assert(staticHelium, "gemini-helium missing from static catalog");
  assertEquals(staticHelium.displayName, "Gemini Helium");
  assertEquals(staticHelium.maxOutputTokens, 262144);
  assertEquals(staticHelium.contextWindow, 1_048_576);
  assertEquals(staticHelium.options, {
    efforts: ["low", "medium", "high", "xhigh"],
    defaultEffort: "low",
    fast: true,
  });

  const parsed = parseAntigravityModels({
    models: {
      "gemini-helium-low": {
        displayName: "Gemini Helium (Low)",
        tagDescription: "For speed and efficiency in execution tasks",
        supportsImages: true,
        maxTokens: 1048576,
        maxOutputTokens: 262144,
      },
      "gemini-helium-medium": {
        displayName: "Gemini Helium (Medium)",
        tagDescription: "For speed and efficiency in execution tasks",
        supportsImages: true,
        maxTokens: 1048576,
        maxOutputTokens: 262144,
      },
      "gemini-helium-high": {
        displayName: "Gemini Helium (High)",
        tagDescription: "For speed and efficiency in execution tasks",
        supportsImages: true,
        maxTokens: 1048576,
        maxOutputTokens: 262144,
      },
      "gemini-helium-xhigh": {
        displayName: "Gemini Helium (XHigh)",
        tagDescription: "For speed and efficiency in execution tasks",
        supportsImages: true,
        maxTokens: 1048576,
        maxOutputTokens: 262144,
      },
      "gemini-helium-tiered-high": {
        displayName: "Gemini Helium (High)",
        supportsImages: true,
        maxTokens: 1048576,
        maxOutputTokens: 262144,
      },
      "gemini-helium-tiered-xhigh": {
        displayName: "Gemini Helium (XHigh)",
        supportsImages: true,
        maxTokens: 1048576,
        maxOutputTokens: 262144,
      },
    },
    groupedModels: {
      "gemini-helium": {
        displayName: "Gemini Helium",
        supportedThinkingLevels: [
          { thinkingSuffix: "low" },
          { thinkingSuffix: "medium" },
          { thinkingSuffix: "high" },
          { thinkingSuffix: "xhigh" },
        ],
      },
    },
    deprecatedModelIds: {
      "gemini-pro-orchestrator-argon": { newModelId: "gemini-pro-orchestrator" },
    },
  });

  const helium = parsed.find((m) => m.id === "gemini-helium");
  assert(helium, "gemini-helium missing from parsed catalog");
  assertEquals(helium.options, {
    efforts: ["low", "medium", "high", "xhigh"],
    defaultEffort: "low",
    fast: true,
  });
  assert(
    !parsed.some((m) => m.id.includes("tiered")),
    "internal helium tiered helpers must be filtered",
  );
  assert(
    !parsed.some((m) => m.id === "gemini-pro-orchestrator-argon"),
    "deprecatedModelIds entries must not be backfilled from static catalog",
  );

  let capturedBody: { model?: string; request?: { serviceTier?: string } } = {};
  let capturedHeaders: Record<string, string> = {};
  const result = await antigravityChannel.invoke(
    {
      model: {
        id: "gemini-helium",
        displayName: "Gemini Helium",
        maxOutputTokens: 262144,
        privateData: { tiers: ["low", "medium", "high", "xhigh"] },
      },
      resource: snapshot({
        accessToken: "mock-access-token",
        refreshToken: "mock-refresh-token",
        expiresAt: Date.now() + 3600_000,
        projectId: "test-project-123",
      }),
      request: {
        ...request(),
        reasoning: { enabled: true, effort: "high" },
        latency: "fast",
      },
    },
    { emit: () => {} },
    context({
      stream: (_url, init) => {
        capturedBody = JSON.parse(init?.body ?? "{}");
        capturedHeaders = init?.headers ?? {};
        return {
          status: 200,
          headers: {},
          lines: sse([
            'data: {"response":{"candidates":[{"content":{"parts":[{"text":"OK"}]},"finishReason":"STOP"}]}}',
          ]),
        };
      },
    }),
  );

  assertEquals(result.status, "completed");
  assertEquals(capturedBody.model, "gemini-helium-high");
  assertEquals(capturedBody.request?.serviceTier, "SERVICE_TIER_PRIORITY");
  assertEquals(capturedHeaders["X-Vertex-AI-LLM-Shared-Request-Type"], "priority");
  assert(capturedHeaders["user-agent"]?.includes("antigravity/hub/2.42.0"));
  assert(capturedHeaders["user-agent"]?.includes("cl=1047352452"));
});



