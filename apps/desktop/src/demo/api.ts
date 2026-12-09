import {
  pricingForModel,
  type AntigravityHarnessStatus,
  type ApiTunnelSettings,
  type ApiTunnelStatus,
  type CallDetail,
  type CodexHarnessStatus,
  type ClaudeCodeHarnessStatus,
  type CursorHarnessStatus,
  type DevinHarnessStatus,
  type ExternalApiSettings,
  type ImageGenerationSettings,
  type ImageGenerationStatus,
  type LlmCall,
  type Model,
  type Overview,
  type OverviewModelUsage,
  type OverviewTokenUsageBucket,
  type ProxySettings,
  type RefusalFallback,
  type StatisticsStorage,
  type TabSettings,
  type TokenPricingSettings,
} from "../shared/api";

const API_ROOT = "/__byok-api__/api";
const FIXED_NOW = Date.UTC(2026, 7, 27, 8, 0, 0);

const models: Model[] = [
  createModel({ hash: "mock-claude-sonnet", order: 1, name: "Claude Sonnet 4", type: "anthropic", url: "https://api.anthropic.com", modelId: "claude-sonnet-4-20250514" }),
  createModel({ hash: "mock-claude-opus", order: 2, name: "Claude Opus 4", type: "anthropic", url: "https://api.anthropic.com", modelId: "claude-opus-4-20250514" }),
  createModel({ hash: "mock-gpt", order: 3, name: "GPT-5.2", type: "openai", url: "https://api.openai.com", modelId: "gpt-5.2" }),
  createModel({ hash: "mock-o3", order: 4, name: "o3", type: "openai", url: "https://api.openai.com", modelId: "o3" }),
  createModel({ hash: "mock-deepseek-v3", order: 5, name: "DeepSeek V3.2", type: "openai", url: "https://api.deepseek.com", modelId: "deepseek-chat", endpoint: "/v1/chat/completions" }),
  createModel({ hash: "mock-deepseek-r1", order: 6, name: "DeepSeek R1", type: "openai", url: "https://api.deepseek.com", modelId: "deepseek-reasoner", endpoint: "/v1/chat/completions" }),
  createModel({ hash: "mock-gemini-pro", order: 7, name: "Gemini 2.5 Pro", type: "openai", url: "https://generativelanguage.googleapis.com", modelId: "gemini-2.5-pro", endpoint: "/v1beta/openai/chat/completions" }),
  createModel({ hash: "mock-gemini-flash", order: 8, name: "Gemini 2.5 Flash", type: "openai", url: "https://generativelanguage.googleapis.com", modelId: "gemini-2.5-flash", endpoint: "/v1beta/openai/chat/completions" }),
  createModel({ hash: "mock-qwen-max", order: 9, name: "Qwen3 Max", type: "openai", url: "https://dashscope.aliyuncs.com/compatible-mode", modelId: "qwen3-max", endpoint: "/v1/chat/completions" }),
  createModel({ hash: "mock-qwen-plus", order: 10, name: "Qwen Plus", type: "openai", url: "https://dashscope.aliyuncs.com/compatible-mode", modelId: "qwen-plus", endpoint: "/v1/chat/completions" }),
  createModel({ hash: "mock-kimi-k2", order: 11, name: "Kimi K2", type: "openai", url: "https://api.moonshot.cn", modelId: "kimi-k2-0711-preview", endpoint: "/v1/chat/completions" }),
  createModel({ hash: "mock-kimi-128k", order: 12, name: "Moonshot V1 128K", type: "openai", url: "https://api.moonshot.cn", modelId: "moonshot-v1-128k", endpoint: "/v1/chat/completions" }),
  createModel({ hash: "mock-glm-45", order: 13, name: "GLM-4.5", type: "openai", url: "https://open.bigmodel.cn", modelId: "glm-4.5", endpoint: "/api/paas/v4/chat/completions" }),
  createModel({ hash: "mock-glm-air", order: 14, name: "GLM-4.5-Air", type: "openai", url: "https://open.bigmodel.cn", modelId: "glm-4.5-air", endpoint: "/api/paas/v4/chat/completions" }),
  createModel({ hash: "mock-mistral-large", order: 15, name: "Mistral Large", type: "openai", url: "https://api.mistral.ai", modelId: "mistral-large-latest", endpoint: "/v1/chat/completions" }),
  createModel({ hash: "mock-mistral-small", order: 16, name: "Mistral Small", type: "openai", url: "https://api.mistral.ai", modelId: "mistral-small-latest", endpoint: "/v1/chat/completions" }),
];

const calls: LlmCall[] = Array.from({ length: 24 }, (_, index) => {
  const model = models[index % models.length];
  const failed = index === 7 || index === 19;
  return {
    call_kind: "provider_llm",
    route: "local_byok",
    call_id: `mock-call-${String(index + 1).padStart(3, "0")}`,
    run_id: `mock-run-${Math.floor(index / 3) + 1}`,
    conversation_id: `mock-conversation-${Math.floor(index / 4) + 1}`,
    provider_call_index: index + 1,
    model_hash: model.model_hash,
    protocol_type: model.type === "anthropic" ? "anthropic" : model.openai_endpoint === "/v1/chat/completions" ? "openai-chat" : "openai-responses",
    endpoint_url: model.type === "anthropic" ? `${model.base_url}/v1/messages` : `${model.base_url}${model.openai_endpoint}`,
    model_id: model.model_id,
    display_name: model.display_name,
    reasoning_effort: index % 2 === 0 ? "high" : null,
    fast: index % 3 === 0,
    status: failed ? "failed" : "completed",
    finish_reason: failed ? null : "stop",
    created_at_ms: FIXED_NOW - index * 3 * 60_000,
    ttfb_ms: 210 + index * 13,
    ttfr_ms: 290 + index * 15,
    ttft_ms: 370 + index * 17,
    duration_ms: failed ? 812 : 1_420 + index * 71,
    input_tokens: 4_800 + index * 337,
    output_tokens: failed ? 0 : 820 + index * 43,
    total_tokens: failed ? 4_800 + index * 337 : 5_620 + index * 380,
    cache_read_tokens: 3_100 + index * 251,
    cache_write_tokens: 320 + index * 19,
    reasoning_tokens: index % 2 === 0 ? 420 + index * 11 : null,
    message_count: 14 + (index % 8),
    tool_count: 3 + (index % 5),
    http_status: failed ? 429 : 200,
    error_kind: failed ? "provider_rate_limit" : null,
    error_message: failed ? "Mock provider rate limit" : null,
    estimated_output_tokens: null,
    output_estimated: false,
    tokens_per_second: failed ? null : (820 + index * 43) / (((1_420 + index * 71) - (290 + index * 15)) / 1000),
    usage: {
      input_tokens: 4_800 + index * 337,
      context_input_tokens: 8_220 + index * 607,
      output_tokens: failed ? 0 : 820 + index * 43,
      total_tokens: failed ? 4_800 + index * 337 : 5_620 + index * 380,
      cache_read_tokens: 3_100 + index * 251,
      cache_write_tokens: 320 + index * 19,
      reasoning_tokens: index % 2 === 0 ? 420 + index * 11 : null,
    },
    detailed: true,
  };
});

let harnessStatus: CursorHarnessStatus = {
  platform: "macos",
  ca: "ready",
  configured_models: models.length,
  enabled_models: models.length,
  integration: "enabled",
  settings_applied: true,
  proxy_url: "http://127.0.0.1:54321",
  ca_install_command: null,
};

let codexStatus: CodexHarnessStatus = {
  integration: "disabled",
  installed: true,
  config_path: "~/.codex/config.toml",
  configured_models: models.length,
  model: null,
};

let claudeCodeStatus: ClaudeCodeHarnessStatus = {
  integration: "disabled",
  installed: true,
  config_path: "~/.claude/settings.json",
  configured_models: models.length,
  model: null,
};

let antigravityStatus: AntigravityHarnessStatus = {
  integration: "disabled",
  installed: true,
  config_path: "~/.gemini/config/config.json",
  configured_models: models.length,
  offered_models: Math.min(models.length, 32),
  used_slots: Math.min(models.length * 4, 32),
  max_models: 32,
  selected_models: [],
  model: null,
};

let devinStatus: DevinHarnessStatus = {
  integration: "disabled",
  installed: true,
  config_path: "~/Library/Application Support/Devin/User/settings.json",
  credentials_path: "~/.config/devin/credentials.toml",
  configured_models: models.length,
  endpoint_url: null,
};

let detailed = true;
let portSettings = { proxy_port: 0, service_port: 0 };
let externalApiSettings: ExternalApiSettings = { enabled: false, api_key: "" };
let apiTunnelStatus: ApiTunnelStatus = {
  enabled: false,
  state: "disabled",
  provider: "cloudflare",
  public_url: null,
  api_base_url: null,
  detail: null,
  downloaded_bytes: 0,
  total_bytes: null,
};
let proxySettings: ProxySettings = {
  mode: "default",
  address: "",
  auth_enabled: false,
  username: "",
  has_password: false,
};
let tabSettings: TabSettings = { mode: "public", address: "" };
let imageGenSettings: ImageGenerationStatus = {
  mode: "auto",
  codexModel: "gpt-image-2",
  antigravityModel: "gemini-nano-banana-3",
  codexReady: true,
  antigravityReady: true,
};
let pricingSettings: TokenPricingSettings = {
  input_per_million: 5.0,
  output_per_million: 25.0,
  cache_read_per_million: 0.5,
  cache_write_per_million: 6.25,
  model_prices: {},
};
let storage: StatisticsStorage = { call_count: calls.length, trace_count: calls.length };
let refusalFallbacks: RefusalFallback[] = [];

export function installDemoApi() {
  const nativeFetch = window.fetch.bind(window);

  window.fetch = async (input, init) => {
    const requestUrl = input instanceof Request ? input.url : input instanceof URL ? input.href : input;
    const url = new URL(requestUrl, window.location.href);
    if (!url.pathname.startsWith(API_ROOT)) return nativeFetch(input, init);

    const path = url.pathname.slice(API_ROOT.length) || "/";
    const method = (init?.method ?? (input instanceof Request ? input.method : "GET")).toUpperCase();
    const body = await readBody(input, init);

    if (path === "/models" && method === "GET") return json(models);
    if (path === "/refusal-fallbacks" && method === "GET") return json(refusalFallbacks);
    if (path === "/refusal-fallbacks" && method === "PUT") {
      refusalFallbacks = ((body as { fallbacks?: RefusalFallback[] } | null)?.fallbacks ?? []).map((entry) => ({ ...entry }));
      return json(refusalFallbacks);
    }
    if (path === "/models" && method === "POST") return json(models);
    if (path === "/models/order") return json(models);
    if (path === "/models/discover") return json({ models: models.map((model) => model.model_id) });
    if (path === "/models/import-v0049" && method === "GET") {
      return json({ source: "demo", total: 0, new_models: 0, existing_models: 0, models: [] });
    }
    if (path === "/models/import-v0049") return json({ imported: 0, skipped: 0, total: 0 });
    if (/^\/models\/[^/]+\/test\/[^/]+$/.test(path) && method === "POST") {
      return json({ duration_ms: 1_284, first_valid_response_ms: 418, output_tokens: 42, tokens_per_second: 38.6, tokens_estimated: false, output: "Mock connectivity test passed." });
    }
    if (/^\/models\/[^/]+\/test\/[^/]+$/.test(path) || /^\/models\/[^/]+$/.test(path)) {
      return method === "DELETE" ? empty() : json(models[0]);
    }
    if (path === "/overview") return json(createOverview(url.searchParams));
    if (path === "/llm-calls") return json(filterCalls(url.searchParams));
    if (path.startsWith("/llm-calls/")) return json(createCallDetail(path.slice("/llm-calls/".length)));
    if (path === "/harness/cursor/status") return json(harnessStatus);
    if (path === "/harness/cursor/ca/initialize") return json(harnessStatus);
    if (path === "/harness/cursor/enabled") {
      const enabled = Boolean((body as { enabled?: unknown } | null)?.enabled);
      harnessStatus = {
        ...harnessStatus,
        integration: enabled ? "enabled" : "disabled",
        settings_applied: enabled,
        proxy_url: enabled ? "http://127.0.0.1:54321" : null,
      };
      return json(harnessStatus);
    }
  if (path === "/harness/codex/status") return json(codexStatus);
  if (path === "/harness/codex/enabled") {
    const enabled = Boolean((body as { enabled?: unknown } | null)?.enabled);
    codexStatus = {
      ...codexStatus,
      integration: enabled ? "enabled" : "disabled",
      model: enabled ? models[0]?.model_id ?? null : null,
    };
    return json(codexStatus);
  }
  if (path === "/harness/claude-code/status") return json(claudeCodeStatus);
  if (path === "/harness/claude-code/enabled") {
    const enabled = Boolean((body as { enabled?: unknown } | null)?.enabled);
    claudeCodeStatus = {
      ...claudeCodeStatus,
      integration: enabled ? "enabled" : "disabled",
      model: enabled ? models[0]?.model_id ?? null : null,
    };
    return json(claudeCodeStatus);
  }
  if (path === "/harness/antigravity/status") return json(antigravityStatus);
  if (path === "/harness/antigravity/enabled") {
    const enabled = Boolean((body as { enabled?: unknown } | null)?.enabled);
    antigravityStatus = {
      ...antigravityStatus,
      integration: enabled ? "enabled" : "disabled",
      model: enabled ? models[0]?.model_id ?? null : null,
    };
    return json(antigravityStatus);
  }
  if (path === "/harness/antigravity/models") {
    const selected = Array.isArray((body as { selected_models?: unknown } | null)?.selected_models)
      ? ((body as { selected_models: unknown[] }).selected_models).filter((item): item is string => typeof item === "string")
      : [];
    const offered = selected.length ? Math.min(selected.length, 32) : Math.min(models.length, 32);
    antigravityStatus = {
      ...antigravityStatus,
      selected_models: selected,
      offered_models: offered,
      used_slots: Math.min(offered * 4, 32),
    };
    return json(antigravityStatus);
  }
  if (path === "/harness/devin/status") return json(devinStatus);
  if (path === "/harness/devin/enabled") {
    const enabled = Boolean((body as { enabled?: unknown } | null)?.enabled);
    devinStatus = {
      ...devinStatus,
      integration: enabled ? "enabled" : "disabled",
      endpoint_url: enabled ? "http://127.0.0.1:4321" : null,
    };
    return json(devinStatus);
  }
    if (path === "/settings/observability" && method === "GET") return json({ detailed });
    if (path === "/settings/observability") {
      detailed = Boolean((body as { detailed?: unknown } | null)?.detailed);
      return json({ detailed });
    }
    if (path === "/settings/ports" && method === "GET") return json(portSettings);
    if (path === "/settings/ports") {
      portSettings = body as typeof portSettings;
      return json(portSettings);
    }
    if (path === "/settings/external-api" && method === "GET") return json(externalApiSettings);
    if (path === "/settings/external-api") {
      externalApiSettings = body as ExternalApiSettings;
      return json(externalApiSettings);
    }
    if (path === "/settings/api-tunnel" && method === "GET") return json(apiTunnelStatus);
    if (path === "/settings/api-tunnel") {
      const enabled = Boolean((body as ApiTunnelSettings | null)?.enabled);
      if (enabled) {
        if (!externalApiSettings.api_key) externalApiSettings.api_key = "kb-demo-tunnel-key";
        externalApiSettings.enabled = true;
        apiTunnelStatus = {
          enabled: true,
          state: "running",
          provider: "cloudflare",
          public_url: "https://keybridge-demo.trycloudflare.com",
          api_base_url: "https://keybridge-demo.trycloudflare.com/v1",
          detail: null,
          downloaded_bytes: 0,
          total_bytes: null,
        };
      } else {
        apiTunnelStatus = {
          enabled: false,
          state: "disabled",
          provider: "cloudflare",
          public_url: null,
          api_base_url: null,
          detail: null,
          downloaded_bytes: 0,
          total_bytes: null,
        };
      }
      return json(apiTunnelStatus);
    }
    if (path === "/settings/storage/statistics" && method === "GET") return json(storage);
    if (path === "/settings/storage/statistics") {
      const scope = (body as { scope?: string } | null)?.scope ?? "details";
      storage = scope === "all" ? { call_count: 0, trace_count: 0 } : storage;
      return json(storage);
    }
    if (path === "/settings/proxy" && method === "GET") return json(proxySettings);
    if (path === "/settings/proxy") {
      const next = body as Partial<ProxySettings>;
      proxySettings = { ...proxySettings, ...next, has_password: Boolean(next.has_password) };
      return json(proxySettings);
    }
    if (path === "/settings/tab" && method === "GET") return json(tabSettings);
    if (path === "/settings/tab") {
      tabSettings = body as TabSettings;
      return json(tabSettings);
    }
    if (path === "/settings/image-generation" && method === "GET") return json(imageGenSettings);
    if (path === "/settings/image-generation") {
      imageGenSettings = { ...imageGenSettings, ...(body as ImageGenerationSettings) };
      return json(imageGenSettings);
    }
    if (path === "/settings/pricing" && method === "GET") return json(pricingSettings);
    if (path === "/settings/pricing") {
      pricingSettings = body as TokenPricingSettings;
      return json(pricingSettings);
    }
    if (path === "/settings/desktop" && method === "GET") return json({ silent_start: false, show_dock_icon: true, minimize_to_tray: true });
    if (path === "/settings/desktop") return json(body);
    if (path === "/desktop/open-external-url") {
      const target = (body as { url?: string } | null)?.url;
      if (target) {
        const next = new URL(target, window.location.href);
        if (next.origin === window.location.origin && next.hash) window.location.hash = next.hash;
      }
      return empty();
    }
    if (path.endsWith("/dismissals")) return empty();

    return json({ message: `Unhandled demo endpoint: ${method} ${path}` }, 404);
  };
}

function createModel({ hash, order, name, type, url, modelId, endpoint = "/v1/responses" }: {
  hash: string;
  order: number;
  name: string;
  type: Model["type"];
  url: string;
  modelId: string;
  endpoint?: string;
}): Model {
  return {
    model_hash: hash,
    sort_order: order,
    display_name: name,
    group_name: null,
    type,
    base_url: url,
    use_full_url: false,
    api_key: "demo-key",
    tooltip_data: `${name} Mock channel`,
    model_id: modelId,
    reasoning_effort: type === "openai" ? "high" : null,
    openai_endpoint: type === "openai" ? endpoint : "",
    openai_extra_params_enabled: false,
    openai_extra_params: {},
    custom_headers_enabled: false,
    custom_headers: {},
    anthropic_extra_params_enabled: false,
    anthropic_extra_params: {},
    context_window_tokens: 200_000,
    max_completion_tokens: type === "openai" ? 32_000 : null,
    anthropic_max_tokens: type === "anthropic" ? 32_000 : null,
    anthropic_thinking_effort: type === "anthropic" ? "high" : null,
    thinking_budget_tokens: null,
    created_at_ms: FIXED_NOW - order * 86_400_000,
    updated_at_ms: FIXED_NOW,
  };
}

function createOverview(params: URLSearchParams): Overview {
  const start = Number(params.get("start_ms"));
  const end = Number(params.get("end_ms"));
  const duration = Number.isFinite(start) && Number.isFinite(end) && end > start ? end - start : 365 * 86_400_000;
  const granularity = duration <= 2 * 60 * 60_000 ? "minute" : duration <= 2 * 86_400_000 ? "hour" : "day";
  const step = granularity === "minute" ? 60_000 : granularity === "hour" ? 3_600_000 : 86_400_000;
  const count = granularity === "minute" ? Math.min(60, Math.max(10, Math.ceil(duration / step))) : granularity === "hour" ? Math.min(24, Math.max(8, Math.ceil(duration / step))) : Math.min(365, Math.max(7, Math.ceil(duration / step)));
  const series = createSeries(count, step, Number.isFinite(end) && end > 0 ? end : FIXED_NOW);
  const totals = series.reduce((sum, bucket) => ({
    input: sum.input + bucket.input_tokens,
    cacheRead: sum.cacheRead + bucket.cache_read_tokens,
    cacheWrite: sum.cacheWrite + bucket.cache_write_tokens,
    output: sum.output + bucket.output_tokens,
  }), { input: 0, cacheRead: 0, cacheWrite: 0, output: 0 });
  const llmCalls = Math.max(12, Math.round(count * 5.4));
  const byModel = createByModel();

  return {
    metrics: {
      llm_calls: llmCalls,
      successful_calls: llmCalls - Math.max(1, Math.floor(llmCalls * 0.008)),
      failed_calls: Math.max(1, Math.floor(llmCalls * 0.008)),
      token_usage: totals.input + totals.cacheRead + totals.cacheWrite + totals.output,
      prompt_tokens: totals.input + totals.cacheRead + totals.cacheWrite,
      input_tokens: totals.input,
      cache_read_tokens: totals.cacheRead,
      cache_write_tokens: totals.cacheWrite,
      output_tokens: totals.output,
      cost: byModel.reduce((sum, model) => sum + model.cost, 0),
      tokens_per_second: byModel.length > 0 ? 74.2 : null,
    },
    token_usage_granularity: granularity,
    token_usage_series: series,
    by_model: byModel,
  };
}

function createByModel(): OverviewModelUsage[] {
  const groups = new Map<string, OverviewModelUsage & { tpsTokens: number; tpsGenMs: number }>();
  for (const call of calls) {
    const group = groups.get(call.model_id) ?? {
      model_id: call.model_id,
      display_name: call.display_name,
      calls: 0,
      input_tokens: 0,
      cache_read_tokens: 0,
      cache_write_tokens: 0,
      output_tokens: 0,
      cost: 0,
      tokens_per_second: null,
      tpsTokens: 0,
      tpsGenMs: 0,
    };
    group.calls += 1;
    group.input_tokens += call.input_tokens ?? 0;
    group.cache_read_tokens += call.cache_read_tokens ?? 0;
    group.cache_write_tokens += call.cache_write_tokens ?? 0;
    group.output_tokens += call.output_tokens ?? 0;
    if ((call.output_tokens ?? 0) > 0 && call.duration_ms && call.duration_ms > 0) {
      const first = call.ttfr_ms ?? call.ttft_ms;
      const genMs = first != null && first >= 0 && first < call.duration_ms ? call.duration_ms - first : call.duration_ms;
      group.tpsTokens += call.output_tokens ?? 0;
      group.tpsGenMs += genMs;
    }
    groups.set(call.model_id, group);
  }
  return Array.from(groups.values()).map(({ tpsTokens, tpsGenMs, ...group }) => {
    const prices = pricingForModel(pricingSettings, group.model_id);
    return {
      ...group,
      cost: (group.input_tokens * prices.input
        + group.cache_read_tokens * prices.cacheRead
        + group.cache_write_tokens * prices.cacheWrite
        + group.output_tokens * prices.output) / 1_000_000,
      tokens_per_second: tpsTokens > 0 && tpsGenMs > 0 ? tpsTokens / (tpsGenMs / 1000) : null,
    };
  }).sort((a, b) => (b.input_tokens + b.cache_read_tokens + b.cache_write_tokens + b.output_tokens)
    - (a.input_tokens + a.cache_read_tokens + a.cache_write_tokens + a.output_tokens));
}

function filterCalls(params: URLSearchParams) {
  const status = params.get("status");
  const model = params.get("model");
  const q = params.get("q")?.trim().toLowerCase();
  const offset = Math.max(0, Number(params.get("offset") ?? 0) || 0);
  const limit = Math.min(500, Math.max(1, Number(params.get("limit") ?? 100) || 100));
  const normalizedStatus = status === "success" ? "completed" : status === "failed" ? "error" : status;
  const filtered = calls.filter((call) => {
    if (normalizedStatus && call.status !== normalizedStatus) return false;
    if (model && call.model_hash !== model && call.model_id !== model) return false;
    if (q && ![call.model_id, call.display_name, call.conversation_id, call.call_id, call.endpoint_url, call.error_message ?? ""]
      .some((field) => field.toLowerCase().includes(q))) return false;
    return true;
  });
  return { calls: filtered.slice(offset, offset + limit), total: filtered.length };
}

function createSeries(count: number, step: number, end: number): OverviewTokenUsageBucket[] {
  return Array.from({ length: count }, (_, index) => {
    const wave = 0.72 + ((index * 17) % 31) / 50;
    return {
      bucket_start_ms: end - (count - index) * step,
      // input : cache_read = 1 : 99, so the default-metric cache hit rate is exactly 99%
      input_tokens: Math.round(800 * wave),
      cache_read_tokens: Math.round(79_200 * wave),
      cache_write_tokens: Math.round(7_500 * wave),
      output_tokens: Math.round(12_500 * wave),
    };
  });
}

function createCallDetail(id: string): CallDetail {
  const call = calls.find((item) => item.call_id === decodeURIComponent(id)) ?? calls[0];
  return {
    call,
    request: {
      headers: { authorization: "Bearer sk-demo-****", "content-type": "application/json" },
      body: { model: call.model_id, stream: true, messages: [{ role: "user", content: "Mock Agent request" }] },
      byte_count: 8_426,
    },
    response_chunks: [
      { seq: 1, received_offset_ms: 418, data: "event: response.created", byte_count: 128 },
      { seq: 2, received_offset_ms: 512, data: "event: response.output_text.delta", byte_count: 256 },
    ],
    cursor_trace: null,
  };
}

async function readBody(input: RequestInfo | URL, init?: RequestInit): Promise<unknown> {
  const raw = init?.body ?? (input instanceof Request ? await input.clone().text() : null);
  if (typeof raw !== "string" || raw.length === 0) return null;
  try { return JSON.parse(raw) as unknown; }
  catch { return raw; }
}

function json(value: unknown, status = 200) {
  return new Response(JSON.stringify(value), {
    status,
    headers: { "content-type": "application/json" },
  });
}

function empty() {
  return new Response(null, { status: 204 });
}
