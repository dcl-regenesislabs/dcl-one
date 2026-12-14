// What the streamer page decides apart from the room: the notices about its devices, and
// which failed joins are worth trying again.

/** A notice about the streamer's devices; `about` is what turning on clears it. */
export type DeviceNotice = {
  about: "microphone" | "camera" | "both";
  title: string;
  message: string;
};

/** Why the browser would not open `source`, in words a streamer can act on. */
export function deviceError(source: "microphone" | "camera", error: unknown): DeviceNotice {
  const name = error instanceof Error ? error.name : "";
  const message =
    name === "NotAllowedError" || name === "SecurityError"
      ? `Your browser is blocking the ${source}. Allow it in the site settings, then try again.`
      : name === "NotFoundError" || name === "OverconstrainedError"
        ? `No ${source} was found on this device.`
        : name === "NotReadableError" || name === "AbortError"
          ? `The ${source} is in use by another application, or could not be started.`
          : `The ${source} could not be turned on.`;
  return {
    about: source,
    title: source === "microphone" ? "Microphone unavailable" : "Camera unavailable",
    message,
  };
}

/** The notice for a join that left the microphone and camera both unpublished, if any: on a
 * first join the browser refused them, on a rejoin they were off when the room was lost. */
export function joinNotice(
  now: { microphone: boolean; camera: boolean },
  rejoin: boolean,
): DeviceNotice | null {
  if (now.microphone || now.camera) return null;
  return rejoin
    ? {
        about: "both",
        title: "Viewers cannot see or hear you",
        message:
          "You are back in the cast with your microphone and camera off. Turn one on, or share your screen.",
      }
    : {
        about: "both",
        title: "Camera & microphone blocked",
        message:
          "You are in the cast without a camera or microphone. Allow them in your browser's site settings and turn them on, or share your screen.",
      };
}

/** The notice left once `source` is on (`on`) or off: one about that device, or about having
 * neither, is answered by turning a device on; one about the other device stays. */
export function noticeAfterToggle(
  notice: DeviceNotice | null,
  source: "microphone" | "camera",
  on: boolean,
): DeviceNotice | null {
  if (!notice) return null;
  if (notice.about === source) return null;
  if (notice.about === "both" && on) return null;
  return notice;
}

/** False for a failure that trying again cannot fix: the server refused the request (a 4xx,
 * such as a replaced or revoked stream link) or answered something unreadable. */
export function isTransient(error: unknown): boolean {
  if (typeof error !== "object" || error === null) return true;
  const { status, name } = error as { status?: unknown; name?: unknown };
  if (typeof status === "number" && status >= 400 && status < 500) return false;
  return name !== "ZodError";
}

/** Runs `run`, and after a failure `retryable` accepts runs it again once `wait` settles, up to
 * `retries` more times. The last failure is thrown; an aborted `signal` stops the retries. */
export async function withRetries<T>(
  run: () => Promise<T>,
  opts: {
    retries: number;
    wait: () => Promise<void>;
    retryable?: (error: unknown) => boolean;
    signal?: AbortSignal;
  },
): Promise<T> {
  for (let attempt = 0; ; attempt += 1) {
    try {
      return await run();
    } catch (error) {
      if (attempt >= opts.retries || opts.signal?.aborted) throw error;
      if (opts.retryable && !opts.retryable(error)) throw error;
      await opts.wait();
      if (opts.signal?.aborted) throw error;
    }
  }
}
