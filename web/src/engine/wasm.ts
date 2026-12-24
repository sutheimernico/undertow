import { OPS, type Op } from './types';

interface Exports {
  memory: WebAssembly.Memory;
  ut_alloc(len: number): number;
  ut_free(ptr: number, len: number): void;
  ut_call(op: number, ptr: number, len: number): bigint;
}

export interface Engine {
  call(op: Op, input: string): unknown;
  memoryBytes(): number;
}

/** Thrown when the engine trapped. Its memory is undefined afterwards, so it must be recreated. */
export class EngineCrash extends Error {}

export async function instantiate(bytes: BufferSource): Promise<Engine> {
  let lastPanic = '';
  const imports = {
    host: {
      now: () => performance.now(),
      panic: (ptr: number, len: number) => {
        lastPanic = new TextDecoder().decode(new Uint8Array(exports.memory.buffer, ptr, len));
      },
    },
  };
  const { instance } = await WebAssembly.instantiate(bytes, imports);
  const exports = instance.exports as unknown as Exports;
  const encoder = new TextEncoder();
  const decoder = new TextDecoder();
  return {
    memoryBytes: () => exports.memory.buffer.byteLength,
    call(op, input) {
      const bytes = encoder.encode(input);
      try {
        const ptr = exports.ut_alloc(bytes.length);
        new Uint8Array(exports.memory.buffer, ptr, bytes.length).set(bytes);
        const packed = BigInt.asUintN(64, exports.ut_call(OPS[op], ptr, bytes.length));
        exports.ut_free(ptr, bytes.length);
        const [outPtr, outLen] = [Number(packed >> 32n), Number(packed & 0xffffffffn)];
        // The call may have grown the memory, which detaches older views; always make a new one.
        const text = decoder.decode(new Uint8Array(exports.memory.buffer, outPtr, outLen));
        exports.ut_free(outPtr, outLen);
        return JSON.parse(text);
      } catch (error) {
        throw new EngineCrash(lastPanic || String(error));
      }
    },
  };
}
