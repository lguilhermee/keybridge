import type { JsonValue, ProviderContext } from "cursor-byok:provider";

export const SERVER = "https://server.codeium.com";
export const SERVICE = `${SERVER}/exa.api_server_pb.ApiServerService`;
const encoder = new TextEncoder();
const decoder = new TextDecoder("utf-8", { fatal: true });
const MAX_FRAME_BYTES = 16 * 1024 * 1024;

/** Devin's Connect endpoints use the same metadata/authentication as devin2api. */
export function metadata(token: string): Record<string, string> {
  return {
    apiKey: token,
    extensionName: "chisel",
    extensionVersion: "3000.2.17",
    ideName: "chisel",
    ideVersion: "3000.2.17",
    locale: "en",
    os: "mac",
  };
}

export class ConnectError extends Error {
  constructor(public code: string, public detail: string) {
    super(`Devin ${code}: ${detail}`);
  }

  /**
   * The model's vendor refused the request ("This request was refused by
   * Anthropic's content policy"). Upstream sends that as an error, not as a
   * refusal in the stream.
   */
  get isRefusal(): boolean {
    return /\brefused by .+ content policy\b/i.test(this.detail);
  }
}

/** Upstream errors can echo metadata; never return credentials to the UI/log. */
export function connectError(
  body: string,
  status: number,
  secrets: string[],
): ConnectError {
  let code = `http_${status}`;
  let message = "request failed";
  try {
    const value = JSON.parse(body);
    code = value.code ?? code;
    message = value.message ?? message;
  } catch { /* A non-JSON gateway error carries only its HTTP status. */ }
  for (const secret of secrets) {
    if (secret) message = message.replaceAll(secret, "[redacted]");
  }
  return new ConnectError(code, message);
}

export async function unary(
  method: string,
  token: string,
  context: ProviderContext,
): Promise<Record<string, unknown>> {
  const response = await context.network.fetch(`${SERVICE}/${method}`, {
    method: "POST",
    headers: {
      authorization: `Basic ${token}-${token}`,
      "content-type": "application/json",
      "connect-protocol-version": "1",
      "user-agent": "",
    },
    body: JSON.stringify({ metadata: metadata(token) }),
  });
  if (response.status !== 200) {
    throw connectError(response.body, response.status, [token]);
  }
  return JSON.parse(response.body);
}

/** The transport envelope uses byte lengths, including for non-ASCII JSON. */
export function encodeFrame(value: JsonValue): Uint8Array {
  const payload = encoder.encode(JSON.stringify(value));
  if (payload.length > MAX_FRAME_BYTES) {
    throw new Error("Devin request exceeds the frame limit");
  }
  const frame = new Uint8Array(5 + payload.length);
  new DataView(frame.buffer).setUint32(1, payload.length);
  frame.set(payload, 5);
  return frame;
}

export function base64(bytes: Uint8Array): string {
  let binary = "";
  for (let index = 0; index < bytes.length; index += 32 * 1024) {
    binary += String.fromCharCode(...bytes.subarray(index, index + 32 * 1024));
  }
  return btoa(binary);
}

/** Framing is independent of HTTP chunks; EOF without EndStream is a failure. */
export async function* decodeFrames(
  chunks: AsyncIterable<Uint8Array>,
): AsyncGenerator<Record<string, any>> {
  let pending: Uint8Array = new Uint8Array(0);
  let head = 0;
  let ended = false;
  for await (const chunk of chunks) {
    if (ended && chunk.length) {
      throw new Error("Devin sent data after EndStream");
    }
    if (chunk.length === 0) continue;
    const unread = pending.length - head;
    if (unread === 0) {
      pending = chunk;
      head = 0;
    } else {
      const joined = new Uint8Array(unread + chunk.length);
      joined.set(pending.subarray(head));
      joined.set(chunk, unread);
      pending = joined;
      head = 0;
    }
    while (pending.length - head >= 5) {
      const flags = pending[head];
      const length =
        ((pending[head + 1] << 24) >>> 0) |
        (pending[head + 2] << 16) |
        (pending[head + 3] << 8) |
        pending[head + 4];
      if (flags !== 0 && flags !== 2) {
        throw new Error("Unsupported Devin Connect frame flags");
      }
      if (length > MAX_FRAME_BYTES) {
        throw new Error("Devin response exceeds the frame limit");
      }
      if (pending.length - head < 5 + length) break;
      const value = JSON.parse(
        decoder.decode(pending.subarray(head + 5, head + 5 + length)),
      );
      head += 5 + length;
      if (flags === 2) {
        if (value.error) {
          throw new ConnectError(value.error.code, value.error.message);
        }
        if (pending.length - head > 0) {
          throw new Error("Devin sent data after EndStream");
        }
        ended = true;
        break;
      }
      yield value;
    }
    if (head > 0) {
      if (head === pending.length) {
        pending = new Uint8Array(0);
      } else if (head >= 64 * 1024) {
        pending = pending.slice(head);
      }
      if (pending.length === 0 || head >= 64 * 1024) head = 0;
    }
  }
  if (pending.length - head > 0 || !ended) {
    throw new Error("Devin stream ended before its final Connect envelope");
  }
}
