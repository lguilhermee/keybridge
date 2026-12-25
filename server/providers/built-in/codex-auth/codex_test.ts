import type {
  JsonValue,
  NetworkEventStream,
  NetworkResponse,
  ProviderContext,
} from "cursor-byok:provider";
import type { LlmRequest, ModelEvent } from "cursor-byok:channel";
import type { ResourceSnapshot } from "cursor-byok:resource";
import { codexDeviceOAuth } from "./oauth.ts";
import { parseOfficialModels, resolveReasoningEffort } from "./models.ts";
import { buildResponsesBody } from "cursor-byok:protocol/openai-responses";
import { codexChannel, isQuotaError } from "./channel.ts";
import {
  accountIdentity,
  consumeResetCardAction,
  credentialDraft,
  listResetCardsAction,
  parseCodexUsage,
  parseCredentialFiles,
  presentAccount,
  quotaState,
  refreshAccount,
  RESOURCE_TYPE,
} from "./resources.ts";

function assert(condition: unknown, message = "assertion failed"): asserts condition {
  if (!condition) throw new Error(message);
}

function assertEquals(actual: unknown, expected: unknown): void {
  const left = JSON.stringify(actual);
  const right = JSON.stringify(expected);
  if (left !== right) throw new Error(`expected ${right}, received ${left}`);
}

function jwt(payload: Record<string, unknown>): string {
  const encoded = btoa(JSON.stringify(payload)).replace(/=/g, "").replace(/\+/g, "-").replace(
    /\//g,
    "_",
  );
  return `header.${encoded}.signature`;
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
    key: "codex:acct-1",
    privateData,
    state: { status: "ready" },
  };
}

async function* sse(lines: string[]): AsyncGenerator<string> {
  for (const line of lines) yield line;
}

function request(): LlmRequest {
  return {
    instructions: "You are a coding assistant.",
    messages: [{ role: "user", content: [{ type: "text", text: "hi" }] }],
    tools: [],
    reasoning: { enabled: true, effort: "medium" },
    latency: "fast",
    maxOutputTokens: 128_000,
    contextWindow: null,
    cacheKey: "conversation-1",
  };
}

Deno.test("account identity prioritizes ChatGPT account ID and drafts keep tokens private-side", async () => {
  const token = jwt({
    "https://api.openai.com/auth": { chatgpt_account_id: "acct-1" },
    sub: "subject-1",
    email: "person@example.com",
  });
  assertEquals(await accountIdentity(token), {
    key: "codex:acct-1",
    displayName: "person@example.com",
  });
  const draft = await credentialDraft({
    accessToken: token,
    refreshToken: null,
    displayName: null,
  });
  assertEquals(draft.key, "codex:acct-1");
  const view = presentAccount(snapshot(draft.privateData));
  assert(!JSON.stringify(view).includes(token), "resource view exposed an access token");
  assertEquals(view.displayName, "person@example.com");
});

Deno.test("credential import accepts Codex auth JSON files", () => {
  const { credentials, warnings } = parseCredentialFiles([
    {
      name: "auth.json",
      content: JSON.stringify({
        tokens: {
          access_token: "access-secret",
          refresh_token: "refresh-secret",
          id_token: jwt({ email: "person@example.com" }),
        },
      }),
    },
    { name: "broken.json", content: "{not json" },
  ]);
  assertEquals(credentials, [{
    accessToken: "access-secret",
    refreshToken: "refresh-secret",
    displayName: "person@example.com",
  }]);
  assertEquals(warnings, ["broken.json: not valid JSON"]);
});

Deno.test("usage maps secondary to weekly and primary to five-hour quota", () => {
  const quota = parseCodexUsage({
    plan_type: "plus",
    rate_limit: {
      primary_window: { used_percent: 80, reset_at: 1_800_000_000 },
      secondary_window: { used_percent: 25, reset_at: 1_900_000_000 },
    },
    rate_limit_reset_credits: { available_count: 2 },
  }, 1_700_000_000_000);
  assertEquals(quota.planLabel, "ChatGPT Plus");
  assertEquals(quota.weekly?.remainingPercent, 75);
  assertEquals(quota.fiveHour?.remainingPercent, 20);
  assertEquals(quota.weekly?.resetAtMs, 1_900_000_000_000);
  assertEquals(quota.resetCreditsAvailable, 2);
  assertEquals(quotaState(quota, 1_700_000_000_000), { status: "ready" });
});

Deno.test("reset card action lists safe card metadata and optional expiry", async () => {
  const result = await listResetCardsAction.run(
    snapshot({
      accessToken: "access-secret",
      accountId: "acct-1",
      refreshToken: null,
      displayName: "person@example.com",
      quota: null,
    }),
    null,
    context({
      fetch: (url, init) => {
        assertEquals(url, "https://chatgpt.com/backend-api/wham/rate-limit-reset-credits");
        assertEquals(init?.headers?.["ChatGPT-Account-Id"], "acct-1");
        return {
          status: 200,
          headers: {},
          body: JSON.stringify({
            available_count: 1,
            credits: [{
              id: "credit-1",
              reset_type: "codex_rate_limits",
              status: "available",
              granted_at: "2026-06-12T01:33:14Z",
              expires_at: "2026-07-12T01:33:14Z",
              title: "One free rate limit reset",
            }],
          }),
        };
      },
    }),
  );
  assertEquals(result.cards, [{
    id: "credit-1",
    title: "One free rate limit reset",
    status: "available",
    grantedAtMs: Date.parse("2026-06-12T01:33:14Z"),
    expiresAtMs: Date.parse("2026-07-12T01:33:14Z"),
    fields: [{
      id: "reset-type",
      label: { "en-US": "Reset type", "zh-CN": "重置类型" },
      value: "codex_rate_limits",
    }],
  }]);
});

Deno.test("reset card action consumes a selected card and refreshes quota state", async () => {
  let requestNumber = 0;
  const result = await consumeResetCardAction.run(
    snapshot({
      accessToken: "access-secret",
      accountId: "acct-1",
      refreshToken: null,
      displayName: "person@example.com",
      quota: null,
    }),
    { cardId: "credit-1" },
    context({
      fetch: (url, init) => {
        requestNumber += 1;
        if (requestNumber === 1 || requestNumber === 4) {
          assertEquals(url, "https://chatgpt.com/backend-api/wham/rate-limit-reset-credits");
          return {
            status: 200,
            headers: {},
            body: JSON.stringify(
              requestNumber === 1
                ? { available_count: 1, credits: [{ id: "credit-1", status: "available" }] }
                : { available_count: 0, credits: [] },
            ),
          };
        }
        if (requestNumber === 2) {
          assertEquals(
            url,
            "https://chatgpt.com/backend-api/wham/rate-limit-reset-credits/consume",
          );
          assertEquals(JSON.parse(init?.body ?? "{}"), {
            credit_id: "credit-1",
            redeem_request_id: JSON.parse(init?.body ?? "{}").redeem_request_id,
          });
          return { status: 200, headers: {}, body: JSON.stringify({ code: "reset" }) };
        }
        assertEquals(url, "https://chatgpt.com/backend-api/wham/usage");
        return {
          status: 200,
          headers: {},
          body: JSON.stringify({ rate_limit_reset_credits: { available_count: 0 } }),
        };
      },
    }),
  );
  assertEquals(requestNumber, 4);
  assertEquals(result.cards, []);
  const quota = (result.patch?.privateData as Record<string, unknown>).quota as Record<
    string,
    unknown
  >;
  assertEquals(quota.resetCreditsAvailable, 0);
  assertEquals(quota.weekly, null);
  assertEquals(quota.fiveHour, null);
});

Deno.test("exhausted quota projects a cooling state until the latest reset", () => {
  const quota = parseCodexUsage({
    rate_limit: {
      primary_window: { used_percent: 100, reset_at: 1_800_000_000 },
      secondary_window: { used_percent: 100, reset_at: 1_900_000_000 },
    },
  }, 1_700_000_000_000);
  assertEquals(quotaState(quota, 1_700_000_000_000), {
    status: "cooling",
    retryAtMs: 1_900_000_000_000,
    message: "ChatGPT quota is exhausted",
  });
});

Deno.test("official model discovery excludes hidden models and puts the default first", () => {
  const models = parseOfficialModels({
    default_model: "gpt-second",
    models: [
      {
        slug: "gpt-first",
        display_name: "GPT First",
        supported_in_api: true,
        visibility: "list",
        supported_reasoning_levels: [
          { effort: "low", description: "Fast responses" },
          { effort: "medium", description: "Balanced" },
        ],
        default_reasoning_level: "medium",
        service_tiers: [{ id: "priority" }],
        context_window: 272_000,
        max_context_window: 872_000,
      },
      {
        slug: "gpt-second",
        supported_in_api: true,
        visibility: "list",
        context_window: 400_000,
      },
      { slug: "gpt-hidden", supported_in_api: true, visibility: "hidden" },
      { slug: "gpt-internal", supported_in_api: false, visibility: "list" },
    ],
  });
  assertEquals(models.map((model) => model.id), ["gpt-second", "gpt-first"]);
  // The picker spans the larger of context_window and max_context_window (272K if both missing).
  assertEquals(models[0].contextWindow, 400_000);
  assertEquals(models[1].contextWindow, 872_000);
  assertEquals(models[1].capabilities, { images: true });
  assertEquals(models[1].privateData, {
    reasoningEfforts: ["low", "medium"],
    serviceTiers: ["priority"],
  });
  // The picker offers exactly the upstream efforts, its default, and Fast for the priority tier.
  assertEquals(models[1].options, {
    efforts: ["low", "medium"],
    defaultEffort: "medium",
    fast: true,
  });
  assertEquals(models[0].options, undefined);
});

Deno.test("model discovery adds a Daybreak Blue model only where the account catalog lists it", () => {
  const models = parseOfficialModels({
    models: [
      {
        slug: "gpt-blue",
        display_name: "GPT Blue",
        supported_in_api: true,
        visibility: "list",
        supported_reasoning_levels: [{ effort: "high" }],
        available_access_programs: { cyber: ["standard", "daybreak_blue"] },
      },
      {
        slug: "gpt-standard",
        supported_in_api: true,
        visibility: "list",
        available_access_programs: { cyber: ["standard"] },
      },
    ],
  });
  assertEquals(models.map((model) => model.id), [
    "gpt-blue",
    "gpt-blue-daybreak-blue",
    "gpt-standard",
  ]);
  assertEquals(models[1].displayName, "GPT Blue Daybreak Blue");
  assertEquals(models[1].privateData, {
    reasoningEfforts: ["high"],
    serviceTiers: [],
    upstreamId: "gpt-blue",
    cyberAccessProgram: "daybreak_blue",
  });
});

Deno.test("model discovery keeps the service tiers each model offers", () => {
  const models = parseOfficialModels({
    models: [
      {
        slug: "gpt-fast",
        supported_in_api: true,
        visibility: "list",
        service_tiers: [{ id: "priority", name: "Fast", description: "1.5x speed" }],
        available_access_programs: { cyber: ["standard", "daybreak_blue"] },
      },
      { slug: "gpt-mini", supported_in_api: true, visibility: "list", service_tiers: [] },
    ],
  });
  assertEquals(
    models.map((model) => [model.id, (model.privateData as Record<string, unknown>).serviceTiers]),
    [["gpt-fast", ["priority"]], ["gpt-fast-daybreak-blue", ["priority"]], ["gpt-mini", []]],
  );
});

Deno.test("fast latency requests the priority tier only on models that offer it", async () => {
  const token = jwt({ "https://api.openai.com/auth": { chatgpt_account_id: "acct-1" } });
  const draft = await credentialDraft({
    accessToken: token,
    refreshToken: null,
    displayName: null,
  });
  const tiers: unknown[] = [];
  for (const serviceTiers of [["priority"], []]) {
    await codexChannel.invoke(
      {
        model: { id: "gpt-test", displayName: "GPT Test", privateData: { serviceTiers } },
        resource: snapshot(draft.privateData),
        request: request(),
      },
      { emit: () => {} },
      context({
        stream: (_url, init) => {
          tiers.push(JSON.parse(init?.body ?? "{}").service_tier ?? null);
          return {
            status: 200,
            headers: {},
            lines: sse(['data: {"type":"response.completed","response":{}}']),
          };
        },
      }),
    );
  }
  assertEquals(tiers, ["priority", null]);
});

Deno.test("invoke sends the Daybreak Blue program with the upstream model slug", async () => {
  const token = jwt({ "https://api.openai.com/auth": { chatgpt_account_id: "acct-1" } });
  const draft = await credentialDraft({
    accessToken: token,
    refreshToken: null,
    displayName: null,
  });
  const bodies: Record<string, unknown>[] = [];
  const invoke = (model: { id: string; displayName: string; privateData?: JsonValue }) =>
    codexChannel.invoke(
      { model, resource: snapshot(draft.privateData), request: request() },
      { emit: () => {} },
      context({
        stream: (_url, init) => {
          bodies.push(JSON.parse(init?.body ?? "{}"));
          return {
            status: 200,
            headers: {},
            lines: sse(['data: {"type":"response.completed","response":{}}']),
          };
        },
      }),
    );
  await invoke({
    id: "gpt-blue-daybreak-blue",
    displayName: "GPT Blue Daybreak Blue",
    privateData: {
      reasoningEfforts: ["medium"],
      upstreamId: "gpt-blue",
      cyberAccessProgram: "daybreak_blue",
    },
  });
  await invoke({ id: "gpt-blue", displayName: "GPT Blue", privateData: { reasoningEfforts: [] } });
  assertEquals(bodies[0].model, "gpt-blue");
  assertEquals(bodies[0].access_programs, { cyber: "daybreak_blue" });
  assertEquals(bodies[1].model, "gpt-blue");
  assert(!("access_programs" in bodies[1]), "standard models must not send an access program");
});

Deno.test("device OAuth begins with a host-held session and completes with a resource draft", async () => {
  const accessToken = jwt({
    "https://api.openai.com/auth": { chatgpt_account_id: "acct-oauth" },
    email: "oauth@example.com",
  });
  let requestNumber = 0;
  const flowContext = context({
    fetch: (url, init) => {
      requestNumber += 1;
      if (requestNumber === 1) {
        assertEquals(url, "https://auth.openai.com/api/accounts/deviceauth/usercode");
        return {
          status: 200,
          headers: {},
          body: JSON.stringify({
            device_auth_id: "private-device-id",
            user_code: "ABCD-EFGH",
            expires_in: 900,
            interval: 5,
          }),
        };
      }
      if (requestNumber === 2) {
        assertEquals(url, "https://auth.openai.com/api/accounts/deviceauth/token");
        return {
          status: 200,
          headers: {},
          body: JSON.stringify({
            authorization_code: "authorization-code",
            code_verifier: "pkce-verifier",
          }),
        };
      }
      assertEquals(url, "https://auth.openai.com/oauth/token");
      assert(init?.body?.includes("grant_type=authorization_code"));
      assert(init?.body?.includes("code_verifier=pkce-verifier"));
      return {
        status: 200,
        headers: {},
        body: JSON.stringify({ access_token: accessToken, refresh_token: "refresh-secret" }),
      };
    },
  });

  const begun = await codexDeviceOAuth.begin(flowContext);
  assertEquals(begun.userCode, "ABCD-EFGH");
  assertEquals(begun.pollIntervalMs, 5000);

  const polled = await codexDeviceOAuth.poll(begun.session, flowContext);
  assert(polled.status === "completed", `expected completed, received ${polled.status}`);
  assertEquals(polled.resources[0].key, "codex:acct-oauth");
  assertEquals(requestNumber, 3);
});

Deno.test("invoke streams normalized events from the Codex Responses API", async () => {
  const token = jwt({ "https://api.openai.com/auth": { chatgpt_account_id: "acct-1" } });
  const draft = await credentialDraft({
    accessToken: token,
    refreshToken: null,
    displayName: null,
  });
  let requestBody = "";
  let requestHeaders: Record<string, string> = {};
  const events: ModelEvent[] = [];
  const result = await codexChannel.invoke(
    {
      model: {
        id: "gpt-test",
        displayName: "GPT Test",
        privateData: { reasoningEfforts: ["medium"], serviceTiers: ["priority"] },
      },
      resource: snapshot(draft.privateData),
      request: request(),
    },
    { emit: (event) => events.push(event) },
    context({
      stream: (url, init) => {
        assertEquals(url, "https://chatgpt.com/backend-api/codex/responses");
        requestBody = init?.body ?? "";
        requestHeaders = init?.headers ?? {};
        return {
          status: 200,
          headers: {},
          lines: sse([
            'data: {"type":"response.output_text.delta","delta":"Hel"}',
            'data: {"type":"response.output_text.delta","delta":"lo"}',
            'data: {"type":"response.completed","response":{"usage":{"input_tokens":10,"output_tokens":2,"input_tokens_details":{"cached_tokens":4}}}}',
          ]),
        };
      },
    }),
  );
  assertEquals(result, { status: "completed" });
  const body = JSON.parse(requestBody) as Record<string, unknown>;
  assertEquals(body.model, "gpt-test");
  assertEquals(body.store, false);
  assertEquals(body.reasoning, { summary: "auto", effort: "medium" });
  assertEquals(body.instructions, "You are a coding assistant.");
  assertEquals(body.include, ["reasoning.encrypted_content"]);
  assert(!("max_output_tokens" in body), "Codex endpoint rejects max_output_tokens");
  assertEquals(body.service_tier, "priority");
  assertEquals(body.prompt_cache_key, "conversation-1");
  // The cache-affinity header shares its source with prompt_cache_key.
  assertEquals(requestHeaders["session-id"], "conversation-1");
  assertEquals(requestHeaders["thread-id"], "conversation-1");
  assertEquals(requestHeaders["x-client-request-id"], "conversation-1");
  assertEquals(requestHeaders["x-codex-window-id"], "conversation-1:0");
  assertEquals(requestHeaders["x-codex-exclude"], "tools,usage.attribution");
  assertEquals(
    requestHeaders["x-codex-exclude-stream-fields"],
    "delta.sequence_number,reasoning.added.encrypted_content",
  );
  assert(requestHeaders["user-agent"]?.startsWith("codex_cli_rs/0.179.0"));
  assertEquals(events, [
    { type: "text-start" },
    { type: "text-delta", text: "Hel" },
    { type: "text-delta", text: "lo" },
    {
      type: "usage",
      usage: {
        inputTokens: 6,
        outputTokens: 2,
        totalTokens: null,
        cacheReadTokens: 4,
        cacheWriteTokens: null,
        reasoningTokens: null,
      },
    },
    { type: "text-end" },
    { type: "done", reason: "stop" },
  ]);
});

Deno.test("reasoning replay projects response items to valid input items", () => {
  const replayRequest = request();
  replayRequest.messages = [{
    role: "assistant",
    text: "",
    thinking: "",
    replayState: {
      protocolKind: "openai_responses",
      value: {
        items: [{
          type: "reasoning",
          id: "item-1",
          status: "completed",
          summary: [{ type: "summary_text", text: "why" }],
          content: [],
          encrypted_content: "opaque",
          output_only: true,
        }],
      },
    },
    toolCalls: [],
  }];

  const body = buildResponsesBody({
    url: "https://example.com/responses",
    model: "gpt-test",
    request: replayRequest,
  });
  assertEquals(body.input, [{
    type: "reasoning",
    id: "item-1",
    summary: [{ type: "summary_text", text: "why" }],
    content: [],
    encrypted_content: "opaque",
  }]);
});

Deno.test("invoke streams incremental tool calls and replays reasoning items", async () => {
  const token = jwt({ "https://api.openai.com/auth": { chatgpt_account_id: "acct-1" } });
  const draft = await credentialDraft({
    accessToken: token,
    refreshToken: null,
    displayName: null,
  });
  const events: ModelEvent[] = [];
  const result = await codexChannel.invoke(
    {
      model: { id: "gpt-test", displayName: "GPT Test" },
      resource: snapshot(draft.privateData),
      request: request(),
    },
    { emit: (event) => events.push(event) },
    context({
      stream: () => ({
        status: 200,
        headers: {},
        lines: sse([
          'data: {"type":"response.output_item.added","output_index":0,"item":{"type":"function_call","call_id":"call-1","name":"read_file"}}',
          'data: {"type":"response.function_call_arguments.delta","output_index":0,"delta":"{\\"path\\":"}',
          'data: {"type":"response.function_call_arguments.delta","output_index":0,"delta":"\\"a.ts\\"}"}',
          'data: {"type":"response.output_item.done","output_index":0,"item":{"type":"function_call","call_id":"call-1","name":"read_file","arguments":"{\\"path\\":\\"a.ts\\"}"}}',
          'data: {"type":"response.output_item.done","output_index":1,"item":{"type":"reasoning","encrypted_content":"opaque"}}',
          'data: {"type":"response.completed","response":{}}',
        ]),
      }),
    }),
  );
  assertEquals(result, { status: "completed" });
  assertEquals(events, [
    { type: "tool-call-start", index: 0, callId: "call-1", name: "read_file" },
    { type: "tool-call-arguments-delta", index: 0, delta: '{"path":' },
    { type: "tool-call-arguments-delta", index: 0, delta: '"a.ts"}' },
    { type: "tool-call-end", index: 0 },
    {
      type: "replay-state",
      protocolKind: "openai_responses",
      value: { items: [{ type: "reasoning", encrypted_content: "opaque" }] },
    },
    { type: "done", reason: "tool-use" },
  ]);
});

Deno.test("invoke reports a refusal from the Responses API instead of a normal or cut-off answer", async () => {
  const draft = await credentialDraft({
    accessToken: jwt({ "https://api.openai.com/auth": { chatgpt_account_id: "acct-1" } }),
    refreshToken: null,
    displayName: null,
  });
  const run = async (lines: string[]) => {
    const events: ModelEvent[] = [];
    const result = await codexChannel.invoke(
      {
        model: { id: "gpt-test", displayName: "GPT Test" },
        resource: snapshot(draft.privateData),
        request: request(),
      },
      { emit: (event) => events.push(event) },
      context({ stream: () => ({ status: 200, headers: {}, lines: sse(lines) }) }),
    );
    assertEquals(result, { status: "completed" });
    return events;
  };
  assertEquals(
    await run([
      'data: {"type":"response.refusal.delta","delta":"I cannot "}',
      'data: {"type":"response.refusal.done","refusal":"I cannot help with that."}',
      'data: {"type":"response.completed","response":{}}',
    ]),
    [{ type: "done", reason: "refusal", category: null, explanation: "I cannot help with that." }],
  );
  assertEquals(
    await run([
      'data: {"type":"response.output_item.added","output_index":0,"item":{"type":"function_call","call_id":"call-1","name":"read_file"}}',
      'data: {"type":"response.output_item.done","output_index":0,"item":{"type":"function_call","call_id":"call-1","name":"read_file","arguments":"{}"}}',
      'data: {"type":"response.output_item.done","output_index":1,"item":{"type":"message","content":[{"type":"refusal","refusal":"No."}]}}',
      'data: {"type":"response.completed","response":{}}',
    ]).then((events) => events.at(-1)),
    { type: "done", reason: "refusal", category: null, explanation: "No." },
  );
  assertEquals(
    await run([
      'data: {"type":"response.output_text.delta","delta":"Par"}',
      'data: {"type":"response.incomplete","response":{"incomplete_details":{"reason":"content_filter"}}}',
    ]),
    [
      { type: "text-start" },
      { type: "text-delta", text: "Par" },
      { type: "text-end" },
      { type: "done", reason: "refusal", category: null, explanation: null },
    ],
  );
  assertEquals(
    await run([
      'data: {"type":"response.incomplete","response":{"incomplete_details":{"reason":"max_output_tokens"}}}',
    ]),
    [{ type: "done", reason: "length" }],
  );
});
Deno.test("invoke maps quota failures to a cooling resource error", async () => {
  assert(!isQuotaError("429 rate_limit_reached"));
  assert(isQuotaError("429 usage_limit_reached: 5-hour limit"));
  const token = jwt({ "https://api.openai.com/auth": { chatgpt_account_id: "acct-1" } });
  const draft = await credentialDraft({
    accessToken: token,
    refreshToken: null,
    displayName: null,
  });
  const result = await codexChannel.invoke(
    {
      model: { id: "gpt-test", displayName: "GPT Test" },
      resource: snapshot(draft.privateData),
      request: request(),
    },
    { emit: () => {} },
    context({
      stream: () => ({
        status: 429,
        headers: {},
        lines: sse(['{"detail":"usage_limit_reached","reset_after_seconds":600}']),
      }),
    }),
  );
  assert(result.status === "resource-error", `expected resource-error, received ${result.status}`);
  assert(result.patch.state?.status === "cooling", "quota failure should cool the resource");
  assert(
    result.patch.state.retryAtMs !== undefined && result.patch.state.retryAtMs > Date.now(),
    "cooling should carry the parsed reset time",
  );
});

Deno.test("Codex 0.174+ discovery filters hide/none visibility, sorts by priority, and exposes Daybreak Red + speed tiers", () => {
  const models = parseOfficialModels({
    models: [
      {
        slug: "gpt-later",
        display_name: "GPT Later",
        supported_in_api: true,
        visibility: "list",
        priority: 10,
        input_modalities: ["text"],
        additional_speed_tiers: ["fast"],
      },
      {
        slug: "codex-auto-review",
        supported_in_api: true,
        visibility: "hide",
        priority: 1,
      },
      {
        slug: "gpt-none",
        supported_in_api: true,
        visibility: "none",
        priority: 2,
      },
      {
        slug: "gpt-6.2-sol",
        display_name: "GPT-6.2-Sol",
        supported_in_api: true,
        visibility: "list",
        priority: 3,
        supported_reasoning_levels: [
          { effort: "low" },
          { effort: "high" },
          { effort: "xhigh" },
          { effort: "max" },
          { effort: "ultra" },
        ],
        multi_agent_reasoning_effort: "xhigh",
        available_access_programs: { cyber: ["standard", "daybreak_blue", "daybreak_red"] },
      },
    ],
  });
  assertEquals(models.map((m) => m.id), [
    "gpt-6.2-sol",
    "gpt-6.2-sol-daybreak-blue",
    "gpt-6.2-sol-daybreak-red",
    "gpt-later",
  ]);
  assertEquals(models[2].displayName, "GPT-6.2-Sol Daybreak Red");
  assertEquals(models[2].privateData, {
    reasoningEfforts: ["low", "high", "xhigh", "max", "ultra"],
    serviceTiers: [],
    multiAgentReasoningEffort: "xhigh",
    upstreamId: "gpt-6.2-sol",
    cyberAccessProgram: "daybreak_red",
  });
  assertEquals(models[3].capabilities, { images: false });
  assertEquals(models[3].options, { fast: true });
});

Deno.test("resolveReasoningEffort translates ultra and persistent like Codex 0.174+", () => {
  const withMultiAgent = {
    id: "gpt-6.2-sol",
    displayName: "GPT-6.2-Sol",
    privateData: {
      reasoningEfforts: ["low", "medium", "high", "xhigh", "max", "ultra"],
      multiAgentReasoningEffort: "xhigh",
    },
  };
  assertEquals(resolveReasoningEffort(withMultiAgent, "ultra"), "xhigh");
  assertEquals(resolveReasoningEffort(withMultiAgent, "max"), "max");
  assertEquals(resolveReasoningEffort(withMultiAgent, "persistent"), "disabled");

  const withoutMultiAgent = {
    id: "gpt-6-sol",
    displayName: "GPT-6-Sol",
    privateData: { reasoningEfforts: ["low", "high", "max", "ultra"] },
  };
  assertEquals(resolveReasoningEffort(withoutMultiAgent, "ultra"), "max");

  const withoutMax = {
    id: "gpt-legacy",
    displayName: "GPT Legacy",
    privateData: { reasoningEfforts: ["low", "xhigh", "ultra"] },
  };
  assertEquals(resolveReasoningEffort(withoutMax, "ultra"), "xhigh");
});

Deno.test("invoke and refreshAccount automatically refresh expired ChatGPT OAuth tokens", async () => {
  const expiredToken = jwt({
    "https://api.openai.com/auth": { chatgpt_account_id: "acct-1" },
    exp: Math.floor(Date.now() / 1000) - 60,
  });
  const freshToken = jwt({
    "https://api.openai.com/auth": { chatgpt_account_id: "acct-1" },
    exp: Math.floor(Date.now() / 1000) + 7200,
    email: "refreshed@example.com",
  });
  const draft = await credentialDraft({
    accessToken: expiredToken,
    refreshToken: "rt-old",
    displayName: null,
  });

  let streamAuth = "";
  let refreshCalls = 0;
  const result = await codexChannel.invoke(
    {
      model: { id: "gpt-6.2-sol", displayName: "GPT-6.2-Sol", privateData: { reasoningEfforts: ["low", "max", "ultra"], multiAgentReasoningEffort: "max" } },
      resource: snapshot(draft.privateData),
      request: { ...request(), reasoning: { enabled: true, effort: "ultra" } },
    },
    { emit: () => {} },
    context({
      fetch: (url, init) => {
        refreshCalls += 1;
        assertEquals(url, "https://auth.openai.com/oauth/token");
        assertEquals(JSON.parse(init?.body ?? "{}"), {
          client_id: "app_EMoamEEZ73f0CkXaXp7hrann",
          grant_type: "refresh_token",
          refresh_token: "rt-old",
        });
        return {
          status: 200,
          headers: {},
          body: JSON.stringify({ access_token: freshToken, refresh_token: "rt-new" }),
        };
      },
      stream: (_url, init) => {
        streamAuth = init?.headers?.authorization ?? "";
        assertEquals(JSON.parse(init?.body ?? "{}").reasoning?.effort, "max");
        return {
          status: 200,
          headers: {},
          lines: sse(['data: {"type":"response.completed","response":{}}']),
        };
      },
    }),
  );
  assertEquals(refreshCalls, 1);
  assertEquals(streamAuth, `Bearer ${freshToken}`);
  assertEquals(result.status, "completed");
  const patched = (result.patch?.privateData as Record<string, unknown>);
  assertEquals(patched.accessToken, freshToken);
  assertEquals(patched.refreshToken, "rt-new");

  // Permanent refresh rejection invalidates the account cleanly.
  const invalidPatch = await refreshAccount(
    snapshot(draft.privateData),
    context({
      fetch: () => ({
        status: 400,
        headers: {},
        body: JSON.stringify({ error: { code: "refresh_token_reused" } }),
      }),
    }),
  );
  assertEquals(invalidPatch.state?.status, "invalid");
});

Deno.test("parseCodexUsage maps new ChatGPT plan types", () => {
  assertEquals(parseCodexUsage({ plan_type: "prolite" }).planLabel, "ChatGPT Pro Lite");
  assertEquals(parseCodexUsage({ plan_type: "promax" }).planLabel, "ChatGPT Pro Max");
  assertEquals(parseCodexUsage({ plan_type: "edu" }).planLabel, "ChatGPT Edu");
});

Deno.test("Codex generateImage supports text-to-image, reference edits, and fallback model", async () => {
  const token = jwt({ "https://api.openai.com/auth": { chatgpt_account_id: "acct-1" } });
  const draft = await credentialDraft({
    accessToken: token,
    refreshToken: null,
    displayName: null,
  });

  const calls: Array<{ url: string; body: Record<string, unknown> }> = [];
  const generated = await codexChannel.generateImage!(
    {
      resource: snapshot(draft.privateData),
      request: {
        prompt: "a glowing fox in a forest",
        model: null,
        aspectRatio: "16:9",
        size: null,
        quality: "high",
        background: null,
        n: 1,
        referenceImages: [],
      },
    },
    context({
      fetch: (url, init) => {
        const body = JSON.parse(init?.body ?? "{}") as Record<string, unknown>;
        calls.push({ url, body });
        if (body.model === "gpt-image-2") {
          return {
            status: 404,
            headers: {},
            body: JSON.stringify({ error: { message: "model_not_found" } }),
          };
        }
        return {
          status: 200,
          headers: {},
          body: JSON.stringify({
            created: 1_700_000_000,
            output_format: "png",
            data: [{ b64_json: "iVBORw0KGgo=", revised_prompt: "glowing fox" }],
          }),
        };
      },
    }),
  );
  assertEquals(calls.map((c) => [c.url, c.body.model, c.body.size]), [
    ["https://chatgpt.com/backend-api/codex/images/generations", "gpt-image-2", "1536x1024"],
    ["https://chatgpt.com/backend-api/codex/images/generations", "gpt-image-1.5", "1536x1024"],
  ]);
  assert(generated.status === "completed");
  assertEquals(generated.model, "gpt-image-1.5");
  assertEquals(generated.images, [{
    mediaType: "image/png",
    dataBase64: "iVBORw0KGgo=",
    revisedPrompt: "glowing fox",
  }]);

  // Reference images route to /images/edits with data URLs.
  let editUrl = "";
  let editBody: Record<string, unknown> = {};
  const edited = await codexChannel.generateImage!(
    {
      resource: snapshot(draft.privateData),
      request: {
        prompt: "make it nighttime",
        model: "gpt-image-2",
        aspectRatio: "1:1",
        size: null,
        quality: null,
        background: "transparent",
        n: null,
        referenceImages: [{ mediaType: "image/png", dataBase64: "AAAA" }],
      },
    },
    context({
      fetch: (url, init) => {
        editUrl = url;
        editBody = JSON.parse(init?.body ?? "{}") as Record<string, unknown>;
        return {
          status: 200,
          headers: {},
          body: JSON.stringify({
            output_format: "webp",
            data: [{ b64_json: "UklGRg==" }],
          }),
        };
      },
    }),
  );
  assertEquals(editUrl, "https://chatgpt.com/backend-api/codex/images/edits");
  assertEquals(editBody.images, [{ image_url: "data:image/png;base64,AAAA" }]);
  assertEquals(editBody.background, "transparent");
  assert(edited.status === "completed");
  assertEquals(edited.images[0].mediaType, "image/webp");
});

Deno.test("Codex 0.179.0 discovery gates daybreak availability, parses default_service_tier, and resolves efforts", () => {
  const models = parseOfficialModels({
    models: [
      {
        slug: "gpt-6.3-astra",
        display_name: "GPT-6.3-Astra",
        visibility: "list",
        supported_in_api: true,
        priority: 1,
        context_window: 272_000,
        max_context_window: 872_000,
        default_reasoning_level: "low",
        multi_agent_reasoning_effort: "xhigh",
        supported_reasoning_levels: [
          { effort: "low" },
          { effort: "medium" },
          { effort: "high" },
          { effort: "xhigh" },
          { effort: "max" },
          { effort: "ultra" },
          { effort: "persistent" },
        ],
        default_service_tier: "priority",
        available_access_programs: {
          cyber: ["standard", "daybreak_blue"],
          daybreak_availability: "unavailable_for_model",
        },
      },
      {
        slug: "gpt-6.1-sol",
        display_name: "GPT-6.1-Sol",
        visibility: "list",
        supported_in_api: true,
        priority: 2,
        context_window: 500_000,
        max_context_window: 872_000,
        supported_reasoning_levels: [
          { effort: "low" },
          { effort: "high" },
          { effort: "ultra" },
          { effort: "persistent" },
        ],
        available_access_programs: {
          cyber: ["standard", "daybreak_blue"],
          daybreak_availability: "available",
        },
      },
    ],
  });
  assertEquals(models.map((m) => m.id), [
    "gpt-6.3-astra",
    "gpt-6.1-sol",
    "gpt-6.1-sol-daybreak-blue",
  ]);
  assertEquals(models[0].options?.fast, true);
  assertEquals(resolveReasoningEffort(models[0], "persistent"), "disabled");
  assertEquals(resolveReasoningEffort(models[0], "disabled"), "disabled");
  assertEquals(resolveReasoningEffort(models[0], "ultra"), "xhigh");
  assertEquals(resolveReasoningEffort(models[0], "High"), "high");
  // When neither multiAgentReasoningEffort nor max is present, ultra must skip persistent.
  assertEquals(resolveReasoningEffort(models[1], "ultra"), "high");
});

Deno.test("Codex 0.179.0 usage parses new plan labels, spend_control, allowed=false, and cache_write_tokens", async () => {
  assertEquals(parseCodexUsage({ plan_type: "finserv" }).planLabel, "ChatGPT Financial Services");
  assertEquals(parseCodexUsage({ plan_type: "hc_consumption" }).planLabel, "ChatGPT Healthcare");
  assertEquals(parseCodexUsage({ plan_type: "law" }).planLabel, "ChatGPT Law");
  assertEquals(parseCodexUsage({ plan_type: "quorum" }).planLabel, "ChatGPT Quorum");
  assertEquals(
    parseCodexUsage({ plan_type: "rosalind_academic" }).planLabel,
    "ChatGPT Science Academic",
  );
  assertEquals(parseCodexUsage({ plan_type: "enterprise_cbp_trial" }).planLabel, "ChatGPT Enterprise");
  assertEquals(parseCodexUsage({ rate_limit: { allowed: false } }).limitReached, true);
  assertEquals(parseCodexUsage({ spend_control: { reached: true } }).limitReached, true);
  assertEquals(
    parseCodexUsage({ rate_limit_reached_type: "workspace_owner_credits_depleted" }).limitReached,
    true,
  );
  assert(isQuotaError("organization_usage_limit_exceeded"));
  assert(isQuotaError("usage_limit_exceeded"));

  const token = jwt({ "https://api.openai.com/auth": { chatgpt_account_id: "acct-1" } });
  const draft = await credentialDraft({ accessToken: token, refreshToken: null, displayName: null });
  const events: ModelEvent[] = [];
  const result = await codexChannel.invoke(
    {
      model: { id: "gpt-6.3-astra", displayName: "GPT-6.3-Astra", privateData: { reasoningEfforts: ["low"] } },
      resource: snapshot(draft.privateData),
      request: request(),
    },
    { emit: (event) => events.push(event) },
    context({
      stream: () => ({
        status: 200,
        headers: {},
        lines: sse([
          'data: {"type":"response.output_text.delta","delta":"ok"}',
          'data: {"type":"response.completed","response":{"usage":{"input_tokens":100,"output_tokens":5,"total_tokens":105,"input_tokens_details":{"cached_tokens":30,"cache_write_tokens":20},"output_tokens_details":{"reasoning_tokens":2}}}}',
        ]),
      }),
    }),
  );
  assertEquals(result, { status: "completed" });
  assertEquals(events.find((e) => e.type === "usage"), {
    type: "usage",
    usage: {
      inputTokens: 50,
      outputTokens: 5,
      totalTokens: 105,
      cacheReadTokens: 30,
      cacheWriteTokens: 20,
      reasoningTokens: 2,
    },
  });
});


