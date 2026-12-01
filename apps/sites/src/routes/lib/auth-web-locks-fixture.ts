// Test fixture: an in-memory Web Locks manager (exclusive locks only) for jsdom, which has none. Every page rendered in
// one test shares it, as the tabs of one browser share theirs.

type Waiter = { start: () => void; abandon: () => void };

export type FakeLocks = {
  /** Whether a lock named `name` is held. */
  isHeld: (name: string) => boolean;
  /** Takes `name` for a page that never lets go (a frozen tab), until the returned function is called. */
  hold: (name: string) => () => void;
  uninstall: () => void;
};

export function installFakeLocks(): FakeLocks {
  const held = new Set<string>();
  const queues = new Map<string, Waiter[]>();

  const release = (name: string) => {
    held.delete(name);
    const next = queues.get(name)?.shift();
    next?.start();
  };

  function request<T>(
    name: string,
    optionsOrCallback: LockOptions | ((lock: Lock | null) => Promise<T> | T),
    maybeCallback?: (lock: Lock | null) => Promise<T> | T,
  ): Promise<T> {
    const options = typeof optionsOrCallback === "function" ? {} : optionsOrCallback;
    const callback = (typeof optionsOrCallback === "function" ? optionsOrCallback : maybeCallback)!;
    return new Promise<T>((resolve, reject) => {
      const run = () => {
        held.add(name);
        Promise.resolve()
          .then(() => callback({ name, mode: "exclusive" } as Lock))
          .then(
            (value) => {
              release(name);
              resolve(value);
            },
            (err: unknown) => {
              release(name);
              reject(err);
            },
          );
      };
      // As in the Web Locks API, a lock is granted at once only when it is free and no request is queued for it.
      if (!held.has(name) && !queues.get(name)?.length) {
        run();
        return;
      }
      if (options.ifAvailable) {
        Promise.resolve()
          .then(() => callback(null))
          .then(resolve, reject);
        return;
      }
      const signal = options.signal;
      if (signal?.aborted) {
        reject(signal.reason);
        return;
      }
      const queue = queues.get(name) ?? [];
      const waiter: Waiter = {
        start: () => {
          signal?.removeEventListener("abort", waiter.abandon);
          run();
        },
        abandon: () => {
          const pending = queues.get(name) ?? [];
          queues.set(
            name,
            pending.filter((other) => other !== waiter),
          );
          reject(signal?.reason);
        },
      };
      signal?.addEventListener("abort", waiter.abandon, { once: true });
      queue.push(waiter);
      queues.set(name, queue);
    });
  }

  const locks = {
    request,
    query: async () => ({ held: [...held].map((name) => ({ name, mode: "exclusive" })), pending: [] }),
  };
  const previous = Object.getOwnPropertyDescriptor(navigator, "locks");
  Object.defineProperty(navigator, "locks", { value: locks, configurable: true });

  return {
    isHeld: (name) => held.has(name),
    hold: (name) => {
      let letGo!: () => void;
      void request(name, () => new Promise<void>((done) => (letGo = done)));
      return () => letGo();
    },
    uninstall: () => {
      if (previous) Object.defineProperty(navigator, "locks", previous);
      else delete (navigator as { locks?: unknown }).locks;
    },
  };
}
