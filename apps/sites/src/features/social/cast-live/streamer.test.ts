import { describe, expect, it, vi } from "vitest";

import { deviceError, isTransient, joinNotice, noticeAfterToggle, withRetries } from "./streamer";

function named(name: string) {
  const error = new Error(name);
  error.name = name;
  return error;
}

describe("deviceError", () => {
  it("names the device and the cause the browser gave", () => {
    expect(deviceError("microphone", named("NotAllowedError"))).toMatchObject({
      about: "microphone",
      title: "Microphone unavailable",
      message: expect.stringContaining("blocking the microphone"),
    });
    expect(deviceError("camera", named("NotFoundError")).message).toBe("No camera was found on this device.");
    expect(deviceError("camera", named("NotReadableError")).message).toContain("in use by another application");
    expect(deviceError("camera", "boom")).toMatchObject({
      about: "camera",
      title: "Camera unavailable",
      message: "The camera could not be turned on.",
    });
  });
});

describe("joinNotice", () => {
  it("is none while a device is published, and says why when neither is", () => {
    expect(joinNotice({ microphone: true, camera: false }, false)).toBeNull();
    expect(joinNotice({ microphone: false, camera: true }, true)).toBeNull();
    expect(joinNotice({ microphone: false, camera: false }, false)?.title).toBe("Camera & microphone blocked");
    const back = joinNotice({ microphone: false, camera: false }, true);
    expect(back).toMatchObject({ about: "both", title: "Viewers cannot see or hear you" });
    expect(back?.message).toContain("share your screen");
  });
});

describe("noticeAfterToggle", () => {
  const mic = deviceError("microphone", named("NotAllowedError"));
  const neither = joinNotice({ microphone: false, camera: false }, false);

  it("clears a notice about the toggled device and keeps one about the other", () => {
    expect(noticeAfterToggle(mic, "microphone", true)).toBeNull();
    expect(noticeAfterToggle(mic, "camera", true)).toBe(mic);
    expect(noticeAfterToggle(mic, "camera", false)).toBe(mic);
  });

  it("clears the neither-device notice only when a device turns on", () => {
    expect(noticeAfterToggle(neither, "camera", true)).toBeNull();
    expect(noticeAfterToggle(neither, "camera", false)).toBe(neither);
    expect(noticeAfterToggle(null, "camera", true)).toBeNull();
  });
});

describe("isTransient", () => {
  it("is false for a refused request or an unreadable answer, true for the rest", () => {
    expect(isTransient(Object.assign(new Error("Invalid streaming key"), { status: 404 }))).toBe(false);
    expect(isTransient(Object.assign(new Error("not allowed"), { status: 401 }))).toBe(false);
    expect(isTransient(named("ZodError"))).toBe(false);
    expect(isTransient(Object.assign(new Error("bad gateway"), { status: 502 }))).toBe(true);
    expect(isTransient(Object.assign(new Error("network error"), { status: 0 }))).toBe(true);
    expect(isTransient(new Error("timeout"))).toBe(true);
    expect(isTransient(undefined)).toBe(true);
  });
});

describe("withRetries", () => {
  it("runs again after each failure, waiting in between, and answers the first success", async () => {
    const run = vi.fn<() => Promise<string>>().mockRejectedValueOnce(new Error("offline")).mockResolvedValueOnce("joined");
    const wait = vi.fn(async () => {});
    expect(await withRetries(run, { retries: 2, wait })).toBe("joined");
    expect(run).toHaveBeenCalledTimes(2);
    expect(wait).toHaveBeenCalledTimes(1);
  });

  it("throws the last failure once the retries are used up, and at once with none", async () => {
    const run = vi.fn<() => Promise<string>>().mockRejectedValue(new Error("refused"));
    await expect(withRetries(run, { retries: 2, wait: async () => {} })).rejects.toThrow("refused");
    expect(run).toHaveBeenCalledTimes(3);
    run.mockClear();
    await expect(withRetries(run, { retries: 0, wait: async () => {} })).rejects.toThrow("refused");
    expect(run).toHaveBeenCalledTimes(1);
  });

  it("stops retrying when aborted during the wait", async () => {
    const abort = new AbortController();
    const run = vi.fn<() => Promise<string>>().mockRejectedValue(new Error("offline"));
    const wait = vi.fn(async () => abort.abort());
    await expect(withRetries(run, { retries: 5, wait, signal: abort.signal })).rejects.toThrow("offline");
    expect(run).toHaveBeenCalledTimes(1);
  });
});

describe("withRetries with retryable", () => {
  it("throws at once a failure that is not retryable", async () => {
    const run = vi.fn<() => Promise<string>>().mockRejectedValue(new Error("revoked"));
    const wait = vi.fn(async () => {});
    await expect(withRetries(run, { retries: 4, wait, retryable: () => false })).rejects.toThrow("revoked");
    expect(run).toHaveBeenCalledTimes(1);
    expect(wait).not.toHaveBeenCalled();
  });
});
