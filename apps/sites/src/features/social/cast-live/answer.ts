// The bounds of Cast requests and what the pages say of a request that failed. No imports: the
// watcher route takes it without the streamer's state machine.

/** A stream link check that has not answered by then is stopped. */
export const TOKEN_TIMEOUT_MS = 15_000;
/** A join (token, module, room) that has not answered by then is stopped. */
export const JOIN_TIMEOUT_MS = 45_000;
/** An automatic watcher rejoin has this long to answer, so the three tries of a lost Cast end
 * in 47 s (their waits and three bounds), not in 152 s. A join by a click keeps `JOIN_TIMEOUT_MS`. */
export const REJOIN_TIMEOUT_MS = 10_000;
/** What the page says of a request nobody answered in its bound. */
export const NO_ANSWER = "The Cast server did not answer in time";
/** What the page says of a request that failed with no words for the person. */
export const TRY_AGAIN = "Try again in a moment.";

/** What a person reads of a request that failed, from the error's text: `NO_ANSWER` as it is,
 * plain words for any other ("Catalyst returned 502 Bad Gateway"). The text itself goes to
 * telemetry and the console only. A refusal in the server's own words is not a failure. */
export function failureWords(reason: unknown): string {
  return reason === NO_ANSWER ? NO_ANSWER : TRY_AGAIN;
}

/** `run`'s answer, or a rejection with `NO_ANSWER` when it has none in `ms`: its signal aborts
 * then, as it does with `signal`. A run the page abandoned (`signal`) is never rejected.
 * Avoids `AbortSignal.any` / `AbortSignal.timeout` for older Safari. */
export function answeredIn<T>(ms: number, signal: AbortSignal, run: (signal: AbortSignal) => Promise<T>): Promise<T> {
  const controller = new AbortController();
  let timer: ReturnType<typeof setTimeout> | undefined;
  const forwardAbort = () => {
    clearTimeout(timer);
    controller.abort(signal.reason);
  };
  if (signal.aborted) {
    forwardAbort();
  } else {
    signal.addEventListener("abort", forwardAbort, { once: true });
  }
  const late = new Promise<never>((_, reject) => {
    if (signal.aborted) return;
    timer = setTimeout(() => {
      if (signal.aborted) return;
      const err = new Error(NO_ANSWER);
      controller.abort(err);
      reject(err);
    }, ms);
  });
  return Promise.race([run(controller.signal), late]).finally(() => {
    clearTimeout(timer);
    signal.removeEventListener("abort", forwardAbort);
  });
}
