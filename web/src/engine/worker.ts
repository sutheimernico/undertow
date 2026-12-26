import type { Op } from './types';
import { type Engine, EngineCrash, instantiate } from './wasm';

export interface Request {
  id: number;
  op: Op;
  input: string;
}

export interface Reply {
  id: number;
  result?: unknown;
  crash?: string;
  memory: number;
}

const engine: Promise<Engine> = fetch(`${import.meta.env.BASE_URL}undertow.wasm`).then(async (response) => {
  if (!response.ok) throw new Error(`undertow.wasm: HTTP ${response.status}`);
  return instantiate(await response.arrayBuffer());
});

self.onmessage = async ({ data }: MessageEvent<Request>) => {
  const reply: Reply = { id: data.id, memory: 0 };
  try {
    const e = await engine;
    reply.result = e.call(data.op, data.input);
    reply.memory = e.memoryBytes();
  } catch (error) {
    reply.crash = error instanceof EngineCrash ? error.message : String(error);
  }
  self.postMessage(reply);
};
