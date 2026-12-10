import type {
  GeneratedImage,
  ImageGenerateInput,
  ImageGenerateResult,
} from "cursor-byok:channel";
import type { JsonValue, ProviderContext } from "cursor-byok:provider";
import {
  ANTIGRAVITY_CLIENT_HEADERS,
  ANTIGRAVITY_ENDPOINTS,
  ANTIGRAVITY_USER_AGENT,
} from "./models.ts";
import {
  type AccountData,
  accountData,
  isTokenExpired,
  isTosViolation,
  refreshAccount,
  tosViolationMessage,
} from "./resources.ts";

export const DEFAULT_ANTIGRAVITY_IMAGE_MODEL = "gemini-nano-banana-3";
const FALLBACK_ANTIGRAVITY_IMAGE_MODELS = [
  "gemini-nano-banana-2.1",
  "gemini-3.1-flash-image",
  "gemini-3-pro-image",
];

const SUPPORTED_ASPECT_RATIOS = new Set([
  "1:1",
  "2:3",
  "3:2",
  "3:4",
  "4:3",
  "4:5",
  "5:4",
  "9:16",
  "16:9",
  "21:9",
]);

function object(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? value as Record<string, unknown>
    : null;
}

function text(value: unknown): string | null {
  return typeof value === "string" && value.trim() ? value.trim() : null;
}

function randomHex(length = 8): string {
  const array = new Uint8Array(Math.ceil(length / 2));
  crypto.getRandomValues(array);
  return Array.from(array, (byte) => byte.toString(16).padStart(2, "0")).join("").slice(0, length);
}

export function resolveAntigravityImageModel(requested: string | null): string {
  const raw = requested?.trim();
  if (!raw || raw === "auto" || raw === "default") return DEFAULT_ANTIGRAVITY_IMAGE_MODEL;
  const lower = raw.toLowerCase();
  if (
    lower === "nano-banana" ||
    lower === "nano-banana-3" ||
    lower === "nano-banana-3.0" ||
    lower === "google-banana" ||
    lower === "banana"
  ) {
    return DEFAULT_ANTIGRAVITY_IMAGE_MODEL;
  }
  if (lower === "nano-banana-2.1") return "gemini-nano-banana-2.1";
  if (lower === "nano-banana-2") return "gemini-3.1-flash-image";
  if (lower === "nano-banana-2-lite") return "gemini-3.1-flash-lite-image";
  if (lower === "nano-banana-pro") return "gemini-3-pro-image";
  return raw;
}

export function resolveAntigravityAspectRatio(
  aspectRatio: string | null,
  size: string | null,
): string {
  const rawRatio = aspectRatio?.trim();
  if (rawRatio && SUPPORTED_ASPECT_RATIOS.has(rawRatio)) return rawRatio;
  switch (rawRatio?.toLowerCase()) {
    case "square":
      return "1:1";
    case "landscape":
      return "16:9";
    case "portrait":
      return "9:16";
    default:
      break;
  }
  const sizeMatch = /^(\d+)x(\d+)$/i.exec(size?.trim() ?? "");
  if (sizeMatch) {
    const width = Number(sizeMatch[1]);
    const height = Number(sizeMatch[2]);
    if (width > 0 && height > 0) {
      const ratio = width / height;
      if (Math.abs(ratio - 1) < 0.08) return "1:1";
      if (Math.abs(ratio - 16 / 9) < 0.12) return "16:9";
      if (Math.abs(ratio - 9 / 16) < 0.12) return "9:16";
      if (Math.abs(ratio - 3 / 2) < 0.12) return "3:2";
      if (Math.abs(ratio - 2 / 3) < 0.12) return "2:3";
      if (Math.abs(ratio - 4 / 3) < 0.12) return "4:3";
      if (Math.abs(ratio - 3 / 4) < 0.12) return "3:4";
      return width > height ? "16:9" : "9:16";
    }
  }
  return "1:1";
}

function isQuotaStatus(status: number, body: string): boolean {
  if (status === 429) return true;
  const lower = body.toLowerCase();
  return lower.includes("resource_exhausted") ||
    lower.includes("quota_exceeded") ||
    lower.includes("quota_exhausted") ||
    lower.includes("rate_limit_exceeded") ||
    lower.includes("model_capacity_exhausted") ||
    lower.includes("too many requests");
}

function parseErrorMessage(status: number, body: string): string {
  try {
    const parsed = object(JSON.parse(body));
    const nested = object(parsed?.error);
    const msg = text(nested?.message) ?? text(parsed?.message);
    if (msg) return `Antigravity image generation failed (HTTP ${status}): ${msg}`;
  } catch {
    // Keep snippet
  }
  const snippet = body.trim().slice(0, 300);
  return snippet
    ? `Antigravity image generation failed (HTTP ${status}): ${snippet}`
    : `Antigravity image generation failed (HTTP ${status})`;
}

function invalidResult(
  message: string,
  stateMessage: string,
  patchData?: AccountData | null,
): ImageGenerateResult {
  return {
    status: "resource-error",
    message,
    patch: {
      ...(patchData ? { privateData: patchData as unknown as JsonValue } : {}),
      state: { status: "invalid", message: stateMessage },
    },
  };
}

/** Extracts inlineData images from CloudCode GenerateContentResponse (`ccpa.ExtractGeneratedImage`). */
export function extractGeneratedImages(body: string): GeneratedImage[] {
  let parsed: Record<string, unknown> | null = null;
  try {
    parsed = object(JSON.parse(body));
  } catch {
    throw new Error("Antigravity image generation returned invalid JSON");
  }
  const resp = object(parsed?.response) ?? parsed;
  const candidates = Array.isArray(resp?.candidates) ? resp.candidates : [];
  const images: GeneratedImage[] = [];
  let textNote: string | null = null;

  for (const rawCandidate of candidates) {
    const candidate = object(rawCandidate);
    const content = object(candidate?.content);
    const parts = Array.isArray(content?.parts) ? content.parts : [];
    for (const rawPart of parts) {
      const part = object(rawPart);
      if (!part) continue;
      if (part.thought !== true && typeof part.text === "string" && part.text.trim()) {
        textNote = textNote ? `${textNote}\n${part.text.trim()}` : part.text.trim();
      }
      const inline = object(part.inlineData ?? part.inline_data);
      const data = text(inline?.data);
      if (!data) continue;
      const mimeType = text(inline?.mimeType ?? inline?.mime_type) ?? "image/png";
      images.push({
        mediaType: mimeType,
        dataBase64: data,
      });
    }
  }
  if (textNote && images.length > 0) {
    images[0].revisedPrompt = textNote;
  }
  return images;
}

export async function generateAntigravityImage(
  input: ImageGenerateInput,
  context: ProviderContext,
): Promise<ImageGenerateResult> {
  if (!input.resource) {
    return {
      status: "request-error",
      message: "Add a Google Antigravity account before generating images",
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
  let refreshedOnce = false;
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
        refreshedOnce = true;
      }
    } catch {
      // Continue with existing token
    }
  }

  const prompt = input.request.prompt.trim();
  if (!prompt && input.request.referenceImages.length === 0) {
    return { status: "request-error", message: "image generation prompt cannot be empty" };
  }

  const initialModel = resolveAntigravityImageModel(input.request.model);
  const modelsToTry = initialModel === DEFAULT_ANTIGRAVITY_IMAGE_MODEL
    ? [DEFAULT_ANTIGRAVITY_IMAGE_MODEL, ...FALLBACK_ANTIGRAVITY_IMAGE_MODELS]
    : [initialModel];

  const aspectRatio = resolveAntigravityAspectRatio(
    input.request.aspectRatio,
    input.request.size,
  );
  const parts: Array<Record<string, unknown>> = [];
  for (const image of input.request.referenceImages) {
    parts.push({
      inlineData: {
        mimeType: image.mediaType,
        data: image.dataBase64,
      },
    });
  }
  if (prompt) {
    parts.push({ text: prompt });
  }

  const callEndpoint = async (endpoint: string, account: AccountData, model: string) => {
    const payload = {
      project: account.projectId || "bamboo-precept-lgxtn",
      model,
      userAgent: "antigravity",
      requestType: "image_gen",
      requestId: `image_gen/${Date.now()}/${randomHex(8)}`,
      enabledCreditTypes: ["GOOGLE_ONE_AI"],
      request: {
        contents: [{ role: "user", parts }],
        generationConfig: {
          responseModalities: ["TEXT", "IMAGE"],
          imageConfig: { aspectRatio },
        },
      },
    };
    return await context.network.fetch(`${endpoint}/v1internal:generateContent`, {
      method: "POST",
      headers: {
        authorization: `Bearer ${account.accessToken}`,
        "content-type": "application/json",
        accept: "application/json",
        "user-agent": ANTIGRAVITY_USER_AGENT,
        ...ANTIGRAVITY_CLIENT_HEADERS,
      },
      body: JSON.stringify(payload),
    });
  };

  let lastStatus = 0;
  let lastBody = "";

  for (let modelIndex = 0; modelIndex < modelsToTry.length; modelIndex++) {
    const model = modelsToTry[modelIndex];
    let tryNextModel = false;

    for (const endpoint of ANTIGRAVITY_ENDPOINTS) {
      let response = await callEndpoint(endpoint, data, model);

      if (
        (response.status === 401 || response.status === 403) &&
        data.refreshToken &&
        !refreshedOnce &&
        !isQuotaStatus(response.status, response.body) &&
        !isTosViolation(response.status, response.body)
      ) {
        refreshedOnce = true;
        const refreshed = await refreshAccount(input.resource, context);
        if (refreshed.state?.status === "invalid") {
          return {
            status: "resource-error",
            message: parseErrorMessage(response.status, response.body),
            patch: refreshed,
          };
        }
        if (refreshed.privateData) {
          data = refreshed.privateData as unknown as AccountData;
          patchData = data;
          response = await callEndpoint(endpoint, data, model);
        }
      }

      if (response.status >= 200 && response.status < 300) {
        const images = extractGeneratedImages(response.body);
        if (images.length === 0) {
          return {
            status: "request-error",
            message: "Antigravity returned no generated image in response",
            ...(patchData ? { patch: { privateData: patchData as unknown as JsonValue } } : {}),
          };
        }
        return {
          status: "completed",
          model,
          images,
          ...(patchData
            ? {
              patch: {
                privateData: patchData as unknown as JsonValue,
                state: { status: "ready" },
              },
            }
            : {}),
        };
      }

      lastStatus = response.status;
      lastBody = response.body;

      if (isQuotaStatus(response.status, response.body)) {
        return {
          status: "resource-error",
          message: parseErrorMessage(response.status, response.body),
          patch: patchData ? { privateData: patchData as unknown as JsonValue } : {},
        };
      }

      if (isTosViolation(response.status, response.body)) {
        const message = tosViolationMessage(data);
        return invalidResult(message, message, patchData);
      }

      if (response.status === 401) {
        return invalidResult(
          parseErrorMessage(401, response.body),
          "Antigravity authorization expired; sign in again",
          patchData,
        );
      }

      if (response.status === 502 || response.status === 503 || response.status === 504) {
        continue;
      }

      if (response.status === 404) {
        tryNextModel = true;
        continue;
      }

      // 400 or other client error: fail fast unless another default candidate exists for unknown model.
      if (
        response.status === 400 &&
        modelIndex + 1 < modelsToTry.length &&
        /not found|unknown model|unsupported model/i.test(response.body)
      ) {
        tryNextModel = true;
        break;
      }

      if (response.status === 403) {
        return {
          status: "resource-error",
          message: parseErrorMessage(response.status, response.body),
          patch: patchData
            ? { privateData: patchData as unknown as JsonValue, state: { status: "ready" } }
            : {},
        };
      }

      return {
        status: "request-error",
        message: parseErrorMessage(response.status, response.body),
        ...(patchData ? { patch: { privateData: patchData as unknown as JsonValue } } : {}),
      };
    }

    if (tryNextModel && modelIndex + 1 < modelsToTry.length) {
      continue;
    }
    break;
  }

  const message = parseErrorMessage(lastStatus || 502, lastBody);
  if (lastStatus === 404 || lastStatus === 403) {
    return {
      status: "resource-error",
      message,
      patch: patchData
        ? { privateData: patchData as unknown as JsonValue, state: { status: "ready" } }
        : {},
    };
  }
  return {
    status: "request-error",
    message,
    ...(patchData ? { patch: { privateData: patchData as unknown as JsonValue } } : {}),
  };
}
