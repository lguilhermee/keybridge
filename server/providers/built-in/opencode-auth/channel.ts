import type { JsonValue } from "cursor-byok:provider";
import type { ChannelSupport } from "cursor-byok:channel";
import { HttpError as ChatHttpError, streamOpenAiChat } from "cursor-byok:protocol/openai-chat";
import {
  HttpError as ResponsesHttpError,
  streamOpenAiResponses,
} from "cursor-byok:protocol/openai-responses";
import {
  clampEffortToSupported,
  type Lane,
  opencodeModels,
} from "./models.ts";
import {
  accountData,
  API_BASE,
  authHeaders,
  isOpenCodeQuotaError,
  quotaExhaustedPatch,
  RESOURCE_TYPE,
} from "./resources.ts";

const CHAT_URL = `${API_BASE}/chat/completions`;
const RESPONSES_URL = `${API_BASE}/responses`;

const BASE62 = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
const SESSION_ENCODER = new TextEncoder();
const SESSION_ID_CACHE = new Map<string, string>();
const MAX_SESSION_ID_CACHE = 512;

/**
 * The x-opencode-session header replicates the official client's ses_<12hex><14base62> format;
 * session affinity + usage attribution are derived stably from the cacheKey.
 */
export async function sessionId(cacheKey: string | null): Promise<string> {
  const key = cacheKey ?? "default";
  const cached = SESSION_ID_CACHE.get(key);
  if (cached !== undefined) return cached;
  const digest = new Uint8Array(
    await crypto.subtle.digest(
      "SHA-256",
      SESSION_ENCODER.encode(`opencode\0cursor-byok\0${key}`),
    ),
  );
  const timeHex = [...digest.subarray(0, 6)]
    .map((byte) => byte.toString(16).padStart(2, "0"))
    .join("");
  let randomPart = "";
  for (let index = 6; index < 20; index++) {
    randomPart += BASE62[digest[index] % 62];
  }
  const result = `ses_${timeHex}${randomPart}`;
  if (SESSION_ID_CACHE.size >= MAX_SESSION_ID_CACHE) {
    const oldest = SESSION_ID_CACHE.keys().next().value;
    if (oldest !== undefined) SESSION_ID_CACHE.delete(oldest);
  }
  SESSION_ID_CACHE.set(key, result);
  return result;
}

function requestLane(privateData: JsonValue | undefined): Lane {
  const data = privateData as Record<string, JsonValue> | null | undefined;
  return data?.lane === "responses" ? "responses" : "chat";
}

function modelEfforts(privateData: JsonValue | undefined): string[] | null {
  const data = privateData as Record<string, JsonValue> | null | undefined;
  if (!data || !Array.isArray(data.efforts)) return null;
  return data.efforts.filter((item): item is string => typeof item === "string");
}

function resolveGoEffort(
  effort: string | null,
  privateData: JsonValue | undefined,
  lane: Lane,
): string | null {
  const supported = modelEfforts(privateData);
  if (supported !== null) return clampEffortToSupported(effort, supported);
  return lane === "chat" ? zenEffort(effort) : effort;
}
export function zenEffort(effort: string | null): string | null {
  if (effort === null) return null;
  switch (effort.toLowerCase()) {
    case "minimal":
    case "none":
    case "off":
    case "low":
      return "low";
    case "medium":
    case "high":
      return "high";
    case "xhigh":
    case "ultra":
    case "max":
      return "max";
    default:
      return effort;
  }
}

function invalidResource(message: string) {
  return {
    status: "resource-error" as const,
    message,
    patch: {
      state: {
        status: "invalid" as const,
        message: "OpenCode Go API key rejected; import a fresh key",
      },
    },
  };
}

/** 403 EntitlementError = no subscription; other 4xx are treated as request problems. */
function isEntitlementError(body: string): boolean {
  return /EntitlementError|subscription required|no active subscription/i.test(body);
}

export const opencodeChannel: ChannelSupport = {
  id: "opencode-go",
  displayName: "OpenCode Go",
  description:
    "Connect to OpenCode Go with a subscription API key from opencode.ai/auth. Model calls run inside Keybridge.",
  brand: "opencode",
  resourceType: RESOURCE_TYPE,
  models: opencodeModels,
  async invoke(input, output, context) {
    if (!input.resource) {
      return {
        status: "request-error",
        message: "Import an OpenCode Go API key first",
      };
    }
    const data = { ...accountData(input.resource) };
    const session = await sessionId(input.request.cacheKey);
    const headers = {
      ...authHeaders(data.apiKey),
      "x-opencode-session": session,
      "x-opencode-session-id": session,
      "x-session-affinity": session,
      "x-session-id": session,
      "x-opencode-project": "global",
    };
    const redact = (message: string) =>
      message.replaceAll(data.apiKey, "[redacted]");
    const lane = requestLane(input.model.privateData);
    const effort = resolveGoEffort(input.request.reasoning.effort, input.model.privateData, lane);
    try {
      if (lane === "responses") {
        await streamOpenAiResponses(
          {
            url: RESPONSES_URL,
            model: input.model.id,
            request: {
              ...input.request,
              reasoning: { ...input.request.reasoning, effort },
            },
            headers,
            extraBody: { store: false },
          },
          output,
          context,
        );
      } else {
        await streamOpenAiChat(
          {
            url: CHAT_URL,
            model: input.model.id,
            request: {
              ...input.request,
              reasoning: {
                ...input.request.reasoning,
                effort,
              },
            },
            headers,
          },
          output,
          context,
        );
      }
      return { status: "completed" };
    } catch (error) {
      const status = error instanceof ChatHttpError || error instanceof ResponsesHttpError
        ? error.status
        : 0;
      const body = error instanceof ChatHttpError || error instanceof ResponsesHttpError
        ? error.body
        : "";
      const message = redact(error instanceof Error ? error.message : String(error));
      if (status === 401) return invalidResource(message);
      if (status === 403 && isEntitlementError(body)) {
        return {
          status: "resource-error",
          message,
          patch: {
            state: {
              status: "invalid",
              message: "OpenCode Go subscription required for this key",
            },
          },
        };
      }
      if (
        status === 429 || status === 402 || isOpenCodeQuotaError(message) ||
        isOpenCodeQuotaError(body)
      ) {
        return {
          status: "resource-error",
          message,
          patch: await quotaExhaustedPatch(data, message, context),
        };
      }
      return { status: "request-error", message };
    }
  },
};
