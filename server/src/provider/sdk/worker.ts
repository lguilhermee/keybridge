import { __getRegisteredProvider, type JsonValue, type NetworkBinaryStream, type NetworkEventStream, type ProviderContext } from "cursor-byok:provider";
import type { ChannelSupport, ModelEvent } from "cursor-byok:channel";
import type { ResourceAddMethod, ResourceSupport } from "cursor-byok:resource";

if (Deno.args.length !== 1) throw new Error("provider entry URL is required");
await import(Deno.args[0]);
const provider = __getRegisteredProvider();
const encoder = new TextEncoder();
const writer = Deno.stdout.writable.getWriter();
const pendingHost = new Map<string, { resolve(value: unknown): void; reject(error: Error): void }>();
const controllers = new Map<string, AbortController>();
let hostSequence = 0;
// Events and the final result share one serial write queue to preserve order.
let writeQueue = Promise.resolve();
let pendingLines: string[] = [];
let pendingBatchPromise: Promise<void> | null = null;
let resolvePendingBatch: (() => void) | null = null;

function flushWrites() {
  const lines = pendingLines;
  const resolveBatch = resolvePendingBatch;
  pendingLines = [];
  pendingBatchPromise = null;
  resolvePendingBatch = null;
  if (lines.length === 0) {
    resolveBatch?.();
    return;
  }
  const payload = lines.join("");
  const operation = writeQueue.then(() => writer.write(encoder.encode(payload)));
  writeQueue = operation.catch(() => undefined);
  void operation.finally(() => resolveBatch?.());
}

function send(value: unknown): Promise<void> {
  pendingLines.push(JSON.stringify(value) + "\n");
  if (!pendingBatchPromise) {
    pendingBatchPromise = new Promise<void>((resolve) => {
      resolvePendingBatch = resolve;
    });
    queueMicrotask(flushWrites);
  }
  return pendingBatchPromise;
}

function hostCall(requestId: string, method: string, params: unknown): Promise<unknown> {
  const id = `${requestId}:host:${++hostSequence}`;
  return new Promise((resolve, reject) => {
    pendingHost.set(id, { resolve, reject });
    void send({ type: "host_call", id, requestId, method, params });
  });
}

type StreamQueue = {
  chunks: string[][];
  head: number;
  done: boolean;
  error: string | null;
  notify: (() => void) | null;
};

const activeStreams = new Map<string, StreamQueue>();

function getOrCreateStream(streamId: string): StreamQueue {
  let queue = activeStreams.get(streamId);
  if (!queue) {
    queue = { chunks: [], head: 0, done: false, error: null, notify: null };
    activeStreams.set(streamId, queue);
  }
  return queue;
}

function decodeBase64(encoded: string): Uint8Array {
  const binary = atob(encoded);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes;
}

async function* streamLines(requestId: string, streamId: string): AsyncGenerator<string> {
  const queue = getOrCreateStream(streamId);
  try {
    for (;;) {
      while (queue.head < queue.chunks.length) {
        const batch = queue.chunks[queue.head++];
        for (const line of batch) yield line;
      }
      if (queue.head > 0) {
        queue.chunks.length = 0;
        queue.head = 0;
      }
      if (queue.error !== null) {
        throw new Error(queue.error);
      }
      if (queue.done) return;
      await new Promise<void>((resolve) => {
        queue.notify = resolve;
      });
    }
  } finally {
    const finished = queue.done;
    activeStreams.delete(streamId);
    if (!finished) {
      void hostCall(requestId, "network.stream.close", { streamId }).catch(() => undefined);
    }
  }
}

function contextFor(requestId: string, signal: AbortSignal): ProviderContext {
  return {
    network: {
      fetch: (url, init = {}) => hostCall(requestId, "network.fetch", { url, ...init }) as ReturnType<ProviderContext["network"]["fetch"]>,
      stream: async (url, init = {}): Promise<NetworkEventStream> => {
        const opened = await hostCall(requestId, "network.stream.open", { url, ...init }) as {
          streamId: string;
          status: number;
          headers: Record<string, string>;
        };
        return {
          status: opened.status,
          headers: opened.headers,
          lines: streamLines(requestId, opened.streamId),
        };
      },
      streamBytes: async (url, init = {}): Promise<NetworkBinaryStream> => {
        const opened = await hostCall(requestId, "network.stream.open", { url, ...init, binary: true }) as {
          streamId: string;
          status: number;
          headers: Record<string, string>;
        };
        async function* chunks(): AsyncGenerator<Uint8Array> {
          for await (const encoded of streamLines(requestId, opened.streamId)) {
            yield decodeBase64(encoded);
          }
        }
        return { status: opened.status, headers: opened.headers, chunks: chunks() };
      },
    },
    signal,
  };
}

function channel(id: unknown): ChannelSupport {
  const found = provider.channels.find((channel) => channel.id === id);
  if (!found) throw new Error(`unknown provider channel: ${id}`);
  return found;
}

function resourceSupport(type: unknown): ResourceSupport {
  const found = (provider.resources ?? []).find((resource) => resource.type === type);
  if (!found) throw new Error(`unknown provider resource type: ${type}`);
  return found;
}

function addMethod(support: ResourceSupport, methodId: unknown): ResourceAddMethod {
  const found = (support.add ?? []).find((method) => method.id === methodId);
  if (!found) throw new Error(`unknown provider add method: ${methodId}`);
  return found;
}

async function dispatch(message: { id: string; method: string; params?: JsonValue }) {
  const controller = new AbortController();
  controllers.set(message.id, controller);
  const context = contextFor(message.id, controller.signal);
  const params = (message.params ?? {}) as Record<string, JsonValue>;
  try {
    let result: unknown;
    switch (message.method) {
      case "provider.invoke": {
        const output = {
          emit: (event: ModelEvent) => void send({ type: "event", id: message.id, event }),
        };
        result = await channel(params.channelId).invoke(
          {
            model: params.model as never,
            resource: (params.resource ?? null) as never,
            request: params.request as never,
          },
          output,
          context,
        );
        break;
      }
      case "provider.generateImage": {
        const generateImage = channel(params.channelId).generateImage;
        if (!generateImage) {
          throw new Error(`provider channel ${params.channelId} does not support image generation`);
        }
        result = await generateImage(
          {
            resource: (params.resource ?? null) as never,
            request: params.request as never,
          },
          context,
        );
        break;
      }
      case "models.list": {
        const models = channel(params.channelId).models;
        if (!models) throw new Error(`provider channel ${params.channelId} has no models`);
        result = await models.list({ resource: (params.resource ?? null) as never }, context);
        break;
      }
      case "resource.present": {
        const support = resourceSupport(params.resourceType);
        const resources = Array.isArray(params.resources) ? params.resources : [];
        result = resources.map((resource) => support.present(resource as never));
        break;
      }
      case "resource.refresh": {
        const support = resourceSupport(params.resourceType);
        if (!support.refresh) throw new Error(`resource ${params.resourceType} has no refresh`);
        result = await support.refresh(params.resource as never, context);
        break;
      }
      case "resource.action": {
        const support = resourceSupport(params.resourceType);
        const action = (support.actions ?? []).find((item) => item.id === params.actionId);
        if (!action) throw new Error(`resource ${params.resourceType} has no action ${params.actionId}`);
        result = await action.run(
          params.resource as never,
          params.input ?? null,
          context,
        );
        break;
      }
      case "resource.remove": {
        const support = resourceSupport(params.resourceType);
        await support.remove?.(params.resource as never, context);
        result = null;
        break;
      }
      case "oauth.begin": {
        const support = resourceSupport(params.resourceType);
        const method = addMethod(support, params.methodId);
        result = method.type === "oauth2.authorization-code" ? await method.begin(params.authorization as never, context) : await method.begin(context);
        break;
      }
      case "oauth.poll": {
        const support = resourceSupport(params.resourceType);
        const method = addMethod(support, params.methodId);
        if (method.type !== "oauth2.0") throw new Error(`add method ${method.id} does not support polling`);
        result = await method.poll(params.session ?? null, context);
        break;
      }
      case "oauth.complete": {
        const support = resourceSupport(params.resourceType);
        const method = addMethod(support, params.methodId);
        if (method.type !== "oauth2.authorization-code") {
          throw new Error(`add method ${method.id} does not support authorization-code completion`);
        }
        result = await method.complete(
          params.session ?? null,
          params.authorization as never,
          context,
        );
        break;
      }
      case "import.parse": {
        const support = resourceSupport(params.resourceType);
        if (!support.import) throw new Error(`resource ${params.resourceType} has no import`);
        const files = Array.isArray(params.files) ? params.files : [];
        result = await support.import.parse(files as never, context);
        break;
      }
      default:
        throw new Error(`unknown provider method: ${message.method}`);
    }
    await send({ type: "result", id: message.id, result: result ?? null });
  } catch (error) {
    await send({ type: "result", id: message.id, error: error instanceof Error ? error.message : String(error) });
  } finally {
    controllers.delete(message.id);
  }
}

let buffered = "";
for await (const chunk of Deno.stdin.readable.pipeThrough(new TextDecoderStream())) {
  buffered += chunk;
  let start = 0;
  for (;;) {
    const newline = buffered.indexOf("\n", start);
    if (newline < 0) break;
    const line = buffered.slice(start, newline);
    start = newline + 1;
    if (!line.trim()) continue;
    const message = JSON.parse(line);
    if (message.type === "request") {
      void dispatch(message);
    } else if (message.type === "cancel") {
      controllers.get(message.id)?.abort();
    } else if (message.type === "host_result") {
      const pending = pendingHost.get(message.id);
      if (!pending) continue;
      pendingHost.delete(message.id);
      pending.resolve(message.result);
    } else if (message.type === "stream_chunk") {
      const queue = getOrCreateStream(message.streamId);
      if (Array.isArray(message.lines) && message.lines.length > 0) {
        queue.chunks.push(message.lines);
      }
      if (typeof message.error === "string") {
        queue.error = message.error;
      }
      if (message.done) {
        queue.done = true;
      }
      const wake = queue.notify;
      if (wake) {
        queue.notify = null;
        wake();
      }
    } else if (message.type === "host_error") {
      const pending = pendingHost.get(message.id);
      if (!pending) continue;
      pendingHost.delete(message.id);
      pending.reject(new Error(message.error));
    }
  }
  if (start > 0) {
    buffered = start === buffered.length ? "" : buffered.slice(start);
  }
}
