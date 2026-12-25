import type {
  ChannelInvokeInput,
  ChannelOutput,
  ChannelResult,
  ChannelSupport,
} from "cursor-byok:channel";
import type { JsonValue, ProviderContext } from "cursor-byok:provider";
import { HttpError, streamOpenAiResponses } from "cursor-byok:protocol/openai-responses";
import { codexModels, resolveReasoningEffort, upstreamModel } from "./models.ts";
import { generateCodexImage } from "./images.ts";
import {
  type AccountData,
  accountData,
  chatGptAccountId,
  CODEX_USER_AGENT,
  isTokenExpired,
  quotaExhaustedPatch,
  refreshAccessToken,
  RESOURCE_TYPE,
} from "./resources.ts";

const RESPONSES_URL = "https://chatgpt.com/backend-api/codex/responses";
const EXCLUDED_RESPONSE_FIELDS = "tools,usage.attribution";
const EXCLUDED_STREAM_FIELDS = "delta.sequence_number,reasoning.added.encrypted_content";

/** In-stream errors only carry text, classified by quota keywords. */
export function isQuotaError(error: string): boolean {
  const message = error.toLowerCase();
  return message.includes("insufficient_quota") ||
    message.includes("usage_limit_reached") ||
    message.includes("usage_limit_exceeded") ||
    message.includes("organization_usage_limit_exceeded") ||
    message.includes("credits_depleted") ||
    message.includes("spend_control") ||
    message.includes("exceeded your current quota") ||
    message.includes("quota_exceeded") ||
    message.includes("5-hour") ||
    message.includes("5 hour") ||
    (message.includes("429") &&
      (message.includes("quota") || message.includes("usage_limit") ||
        message.includes("insufficient")));
}

/** HTTP failures carry structured status codes; on 429 the body-match condition is relaxed. */
function isQuotaHttpError(error: HttpError): boolean {
  const body = error.body.toLowerCase();
  return body.includes("insufficient_quota") ||
    body.includes("usage_limit_reached") ||
    body.includes("usage_limit_exceeded") ||
    body.includes("organization_usage_limit_exceeded") ||
    body.includes("credits_depleted") ||
    body.includes("spend_control") ||
    body.includes("exceeded your current quota") ||
    body.includes("quota_exceeded") ||
    body.includes("5-hour") ||
    body.includes("5 hour") ||
    (error.status === 429 &&
      (body.includes("quota") || body.includes("usage_limit") || body.includes("insufficient")));
}

function invalidResult(
  message: string,
  stateMessage: string,
  patchData?: AccountData | null,
): ChannelResult {
  return {
    status: "resource-error",
    message,
    patch: {
      ...(patchData ? { privateData: patchData as unknown as JsonValue } : {}),
      state: { status: "invalid", message: stateMessage },
    },
  };
}

function headers(data: AccountData, cacheKey: string | null): Record<string, string> {
  const result: Record<string, string> = {
    authorization: `Bearer ${data.accessToken}`,
    originator: "codex_cli_rs",
    "user-agent": CODEX_USER_AGENT,
    "x-codex-exclude": EXCLUDED_RESPONSE_FIELDS,
    "x-codex-exclude-stream-fields": EXCLUDED_STREAM_FIELDS,
  };
  const accountId = data.accountId ?? chatGptAccountId(data.accessToken);
  if (accountId) result["ChatGPT-Account-Id"] = accountId;
  // Codex backend's cache-affinity contract: session-id / thread-id / x-codex-window-id /
  // prompt_cache_key share one source (see codex-rs client.rs); a missing header lands requests on
  // random shards.
  if (cacheKey !== null) {
    result["session-id"] = cacheKey;
    result["thread-id"] = cacheKey;
    result["x-client-request-id"] = cacheKey;
    result["x-codex-window-id"] = `${cacheKey}:0`;
  }
  return result;
}

async function invoke(
  input: ChannelInvokeInput,
  output: ChannelOutput,
  context: ProviderContext,
): Promise<ChannelResult> {
  if (!input.resource) {
    return { status: "request-error", message: "add a ChatGPT account before calling Codex" };
  }
  let data: AccountData;
  try {
    data = accountData(input.resource);
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    return invalidResult(message, message);
  }

  let patchData: AccountData | null = null;
  let refreshedOnce = false;
  if (data.refreshToken && isTokenExpired(data.accessToken)) {
    try {
      const outcome = await refreshAccessToken(data, context);
      if (outcome.kind === "invalid") {
        return invalidResult(outcome.message, outcome.message);
      }
      if (outcome.kind === "refreshed") {
        data = outcome.data;
        patchData = data;
        refreshedOnce = true;
      }
    } catch {
      // Continue with existing token if refresh encounters a transient transport error.
    }
  }

  const reasoning = input.request.reasoning;
  const effort = resolveReasoningEffort(input.model, reasoning.effort);
  const upstream = upstreamModel(input.model);

  const runStream = (account: AccountData) =>
    streamOpenAiResponses(
      {
        url: RESPONSES_URL,
        model: upstream.id,
        // The Codex subscription endpoint rejects max_output_tokens; the fast tier maps to
        // service_tier: "priority" via the protocol library.
        request: {
          ...input.request,
          reasoning: { enabled: reasoning.enabled, effort },
          latency: upstream.offersPriority ? input.request.latency : "standard",
          maxOutputTokens: null,
        },
        headers: headers(account, input.request.cacheKey),
        extraBody: {
          store: false,
          ...(upstream.cyberAccessProgram
            ? { access_programs: { cyber: upstream.cyberAccessProgram } }
            : {}),
        },
      },
      output,
      context,
    );

  try {
    await runStream(data);
    return patchData
      ? {
        status: "completed",
        patch: { privateData: patchData as unknown as JsonValue, state: { status: "ready" } },
      }
      : { status: "completed" };
  } catch (initialError) {
    let error = initialError;
    if (error instanceof HttpError && error.status === 401 && data.refreshToken && !refreshedOnce) {
      let retryStarted = false;
      try {
        const outcome = await refreshAccessToken(data, context);
        if (outcome.kind === "invalid") {
          return invalidResult(error.message, outcome.message);
        }
        if (outcome.kind === "refreshed") {
          data = outcome.data;
          patchData = data;
          retryStarted = true;
          await runStream(data);
          return {
            status: "completed",
            patch: { privateData: data as unknown as JsonValue, state: { status: "ready" } },
          };
        }
      } catch (retryError) {
        if (retryStarted) error = retryError;
      }
    }
    if (error instanceof HttpError) {
      if (error.status === 401) {
        return invalidResult(
          error.message,
          "ChatGPT authorization expired; sign in again",
          patchData,
        );
      }
      if (isQuotaHttpError(error)) {
        return {
          status: "resource-error",
          message: error.message,
          patch: quotaExhaustedPatch(data, error.body),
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
      return { status: "resource-error", message, patch: quotaExhaustedPatch(data, message) };
    }
    return {
      status: "request-error",
      message,
      ...(patchData ? { patch: { privateData: patchData as unknown as JsonValue } } : {}),
    };
  }
}

export const codexChannel: ChannelSupport = {
  id: "codex",
  displayName: "OpenAI Codex",
  description: {
    "en-US": "ChatGPT subscription access through the official Codex Responses API.",
    "zh-CN": "通过官方 Codex Responses API 使用 ChatGPT 订阅。",
  },
  brand: "openai",
  resourceType: RESOURCE_TYPE,
  models: codexModels,
  invoke,
  generateImage: generateCodexImage,
};
