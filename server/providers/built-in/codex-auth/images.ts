import type {
  GeneratedImage,
  ImageGenerateInput,
  ImageGenerateResult,
} from "cursor-byok:channel";
import type { JsonValue, ProviderContext } from "cursor-byok:provider";
import {
  type AccountData,
  accountData,
  accountHeaders,
  isTokenExpired,
  quotaExhaustedPatch,
  refreshAccessToken,
} from "./resources.ts";

export const IMAGES_GENERATIONS_URL = "https://chatgpt.com/backend-api/codex/images/generations";
export const IMAGES_EDITS_URL = "https://chatgpt.com/backend-api/codex/images/edits";
export const DEFAULT_CODEX_IMAGE_MODEL = "gpt-image-2";
const FALLBACK_CODEX_IMAGE_MODEL = "gpt-image-1.5";

function object(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? value as Record<string, unknown>
    : null;
}

function text(value: unknown): string | null {
  return typeof value === "string" && value.trim() ? value.trim() : null;
}

export function resolveCodexImageModel(requested: string | null): string {
  const raw = requested?.trim();
  if (!raw || raw === "auto" || raw === "default") return DEFAULT_CODEX_IMAGE_MODEL;
  const lower = raw.toLowerCase();
  if (lower === "chatgpt-image" || lower === "gpt-image") return DEFAULT_CODEX_IMAGE_MODEL;
  if (lower === "dall-e-3" || lower === "dall-e-2") return DEFAULT_CODEX_IMAGE_MODEL;
  return raw;
}

export function resolveCodexImageSize(
  size: string | null,
  aspectRatio: string | null,
): string | null {
  const rawSize = size?.trim();
  if (rawSize) return rawSize;
  const ratio = aspectRatio?.trim().toLowerCase();
  if (!ratio || ratio === "auto") return null;
  switch (ratio) {
    case "1:1":
    case "square":
      return "1024x1024";
    case "16:9":
    case "3:2":
    case "4:3":
    case "21:9":
    case "landscape":
      return "1536x1024";
    case "9:16":
    case "2:3":
    case "3:4":
    case "portrait":
      return "1024x1536";
    default:
      return null;
  }
}

function mediaTypeFromOutputFormat(format: string | null): string {
  switch (format?.toLowerCase()) {
    case "webp":
      return "image/webp";
    case "jpeg":
    case "jpg":
      return "image/jpeg";
    case "gif":
      return "image/gif";
    default:
      return "image/png";
  }
}

function isQuotaStatus(status: number, body: string): boolean {
  const lower = body.toLowerCase();
  return lower.includes("insufficient_quota") ||
    lower.includes("usage_limit_reached") ||
    lower.includes("usage_limit_exceeded") ||
    lower.includes("quota_exceeded") ||
    lower.includes("5-hour") ||
    lower.includes("5 hour") ||
    (status === 429 &&
      (lower.includes("quota") || lower.includes("usage_limit") || lower.includes("limit") ||
        lower.includes("insufficient")));
}

function isModelUnavailableError(status: number, body: string): boolean {
  if (status !== 400 && status !== 404) return false;
  const lower = body.toLowerCase();
  return lower.includes("model_not_found") ||
    lower.includes("model not found") ||
    lower.includes("does not exist") ||
    lower.includes("invalid model") ||
    lower.includes("unsupported model");
}

function parseErrorMessage(status: number, body: string): string {
  try {
    const parsed = object(JSON.parse(body));
    const nested = object(parsed?.error);
    const msg = text(nested?.message) ?? text(parsed?.detail) ?? text(parsed?.message);
    if (msg) return `Codex image generation failed (HTTP ${status}): ${msg}`;
  } catch {
    // Keep raw summary
  }
  const snippet = body.trim().slice(0, 300);
  return snippet
    ? `Codex image generation failed (HTTP ${status}): ${snippet}`
    : `Codex image generation failed (HTTP ${status})`;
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

function parseImagesResponse(body: string): GeneratedImage[] {
  let parsed: Record<string, unknown> | null = null;
  try {
    parsed = object(JSON.parse(body));
  } catch {
    throw new Error("Codex image generation returned invalid JSON");
  }
  const items = Array.isArray(parsed?.data) ? parsed.data : [];
  const defaultMediaType = mediaTypeFromOutputFormat(text(parsed?.output_format));
  const images: GeneratedImage[] = [];
  for (const raw of items) {
    const item = object(raw);
    const b64 = text(item?.b64_json);
    if (!b64) continue;
    const revisedPrompt = text(item?.revised_prompt);
    images.push({
      mediaType: defaultMediaType,
      dataBase64: b64,
      ...(revisedPrompt ? { revisedPrompt } : {}),
    });
  }
  return images;
}

export async function generateCodexImage(
  input: ImageGenerateInput,
  context: ProviderContext,
): Promise<ImageGenerateResult> {
  if (!input.resource) {
    return { status: "request-error", message: "add a ChatGPT account before generating images" };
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
      // Continue with existing token on transient refresh transport errors.
    }
  }

  const prompt = input.request.prompt.trim();
  if (!prompt) {
    return { status: "request-error", message: "image generation prompt cannot be empty" };
  }

  const requestedExplicitModel = Boolean(
    input.request.model?.trim() &&
      !["auto", "default", "chatgpt-image", "gpt-image"].includes(
        input.request.model.trim().toLowerCase(),
      ),
  );
  const initialModel = resolveCodexImageModel(input.request.model);
  const modelsToTry = !requestedExplicitModel && initialModel === DEFAULT_CODEX_IMAGE_MODEL
    ? [DEFAULT_CODEX_IMAGE_MODEL, FALLBACK_CODEX_IMAGE_MODEL]
    : [initialModel];

  const isEdit = input.request.referenceImages.length > 0;
  const url = isEdit ? IMAGES_EDITS_URL : IMAGES_GENERATIONS_URL;
  const size = resolveCodexImageSize(input.request.size, input.request.aspectRatio);

  const sendRequest = async (account: AccountData, model: string) => {
    const body: Record<string, unknown> = {
      prompt,
      model,
      ...(isEdit
        ? {
          images: input.request.referenceImages.map((image) => ({
            image_url: `data:${image.mediaType};base64,${image.dataBase64}`,
          })),
        }
        : {}),
      ...(size ? { size } : {}),
      ...(input.request.quality ? { quality: input.request.quality } : {}),
      ...(input.request.background ? { background: input.request.background } : {}),
      ...(input.request.n && input.request.n > 1 ? { n: input.request.n } : {}),
    };
    return await context.network.fetch(url, {
      method: "POST",
      headers: {
        ...accountHeaders(account),
        "content-type": "application/json",
      },
      body: JSON.stringify(body),
    });
  };

  for (let index = 0; index < modelsToTry.length; index++) {
    const model = modelsToTry[index];
    let response = await sendRequest(data, model);

    if (response.status === 401 && data.refreshToken && !refreshedOnce) {
      refreshedOnce = true;
      const outcome = await refreshAccessToken(data, context);
      if (outcome.kind === "invalid") {
        return invalidResult(parseErrorMessage(401, response.body), outcome.message);
      }
      if (outcome.kind === "refreshed") {
        data = outcome.data;
        patchData = data;
        response = await sendRequest(data, model);
      }
    }

    if (response.status >= 200 && response.status < 300) {
      const images = parseImagesResponse(response.body);
      if (images.length === 0) {
        return {
          status: "request-error",
          message: "Codex image generation returned no image data",
          ...(patchData ? { patch: { privateData: patchData as unknown as JsonValue } } : {}),
        };
      }
      return {
        status: "completed",
        model,
        images,
        ...(patchData
          ? { patch: { privateData: patchData as unknown as JsonValue, state: { status: "ready" } } }
          : {}),
      };
    }

    if (index + 1 < modelsToTry.length && isModelUnavailableError(response.status, response.body)) {
      continue;
    }

    const message = parseErrorMessage(response.status, response.body);
    if (response.status === 401) {
      return invalidResult(message, "ChatGPT authorization expired; sign in again", patchData);
    }
    if (isQuotaStatus(response.status, response.body)) {
      return {
        status: "resource-error",
        message,
        patch: quotaExhaustedPatch(data, response.body),
      };
    }
    return {
      status: "request-error",
      message,
      ...(patchData ? { patch: { privateData: patchData as unknown as JsonValue } } : {}),
    };
  }

  return {
    status: "request-error",
    message: "Codex image generation failed for all candidate models",
    ...(patchData ? { patch: { privateData: patchData as unknown as JsonValue } } : {}),
  };
}
