import type { Op } from './types';
import type { Reply } from './worker';

export class EngineFailure extends Error {}

/** Promise-based access to the engine worker. */
export class Client {
  #worker: Worker;
  #next = 1;
  #open = new Map<number, { resolve: (value: unknown) => void; reject: (error: Error) => void }>();
  memory = 0;

  constructor() {
    this.#worker = this.#start();
  }

  #start(): Worker {
    const worker = new Worker(new URL('./worker.ts', import.meta.url), { type: 'module' });
    worker.onmessage = ({ data }: MessageEvent<Reply>) => {
      const call = this.#open.get(data.id);
      this.#open.delete(data.id);
      if (data.crash !== undefined) {
        call?.reject(new EngineFailure(data.crash));
        return;
      }
      this.memory = data.memory;
      call?.resolve(data.result);
    };
    worker.onerror = (event) => this.#failAll(event.message || 'Worker error');
    return worker;
  }

  #failAll(message: string) {
    for (const call of this.#open.values()) call.reject(new EngineFailure(message));
    this.#open.clear();
  }

  /** Replaces a crashed engine by an empty one. */
  restart() {
    this.#worker.terminate();
    this.#failAll('Engine restarted');
    this.#worker = this.#start();
  }

  call<T>(op: Op, input = ''): Promise<T> {
    const id = this.#next++;
    return new Promise<T>((resolve, reject) => {
      this.#open.set(id, { resolve: resolve as (value: unknown) => void, reject });
      this.#worker.postMessage({ id, op, input });
    });
  }
}
