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
  classifyRateLimit,
  isQuotaError,
  parseGoogleDuration,
  sanitizeSchema,
  sanitizeSystemPrompt,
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

Deno.test("sessionId is stable per cacheKey and omitted without one", async () => {
  assertEquals(await antigravitySessionId("conv-1"), await antigravitySessionId("conv-1"));
  assert((await antigravitySessionId("conv-1")) !== (await antigravitySessionId("conv-2")));
  const { body } = await captureCall("gemini-4-carbon", { cacheKey: null });
  assert(!("sessionId" in body.request), "sessionId was sent without a cacheKey");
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
    assert(fast.headers["user-agent"]?.includes("antigravity/hub/2.38.0"), "missing 2.38.0 user-agent");
    assert(fast.headers["user-agent"]?.includes("cl=1035709027"), "missing 2.38.0 changelist");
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
  assert(captured[0].ua.includes("antigravity/hub/2.38.0"));
  assertEquals(captured[0].body.model, "gemini-nano-banana-3");
  assertEquals(captured[0].body.requestType, "image_gen");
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

Deno.test("sanitizeSystemPrompt rewrites CloudCode-blocked pi harness phrases", () => {
  const prompt = [
    "You are a coding assistant running inside pi, a coding agent harness. Help users inspect files.",
    "- When asked about: codemode scripts and non-LLM models such as classifiers and image models (docs/codemode.md)",
  ].join("\n");

  const sanitized = sanitizeSystemPrompt(prompt);
  assert(!sanitized.includes("pi, a coding agent harness"));
  assert(!sanitized.includes("non-LLM models such as classifiers and image models"));
  assert(sanitized.includes("running inside a coding agent environment"));
  assert(sanitized.includes("auxiliary models such as classifiers and image generators"));
  assertEquals(sanitizeSystemPrompt("You are a helpful assistant."), "You are a helpful assistant.");
});

Deno.test("Antigravity invoke sanitizes blocked pi harness phrases in systemInstruction", async () => {
  let capturedSystem = "";
  const req: LlmRequest = {
    ...request(),
    instructions:
      "You are a coding assistant running inside pi, a coding agent harness.\n" +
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
  assert(!capturedSystem.includes("pi, a coding agent harness"));
  assert(!capturedSystem.includes("non-LLM models such as classifiers and image models"));
  assert(capturedSystem.includes("a coding agent environment"));
  assert(capturedSystem.includes("auxiliary models such as classifiers and image generators"));
});


