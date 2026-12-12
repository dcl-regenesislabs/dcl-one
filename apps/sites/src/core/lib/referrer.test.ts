// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest";

import {
  clearDownloadReferrer,
  clearReferrer,
  parseReferrer,
  readStoredReferrer,
  REFERRER_STORAGE_KEY,
  REFERRER_TTL_MS,
  referrerFromPath,
  resolveReferrer,
  signInReferrer,
  storeReferrer,
  withReferrer,
} from "./referrer";

const VALID = "0xAbCdEf0123456789abcdef0123456789ABCDEF01";
const LOWER = VALID.toLowerCase();

afterEach(() => {
  window.sessionStorage.clear();
  window.localStorage.clear();
});

describe("referrer helpers", () => {
  it("validates and lowercases 0x + 40 hex addresses only", () => {
    expect(parseReferrer(VALID)).toBe(LOWER);
    for (const bad of [null, undefined, "", "0x123", "alice.dcl.eth", ` ${LOWER}`]) {
      expect(parseReferrer(bad)).toBeNull();
    }
  });

  it("prefers OAuth state referrer over query referrer", () => {
    const other = "0x1111111111111111111111111111111111111111";
    expect(signInReferrer(new URLSearchParams({ referrer: other }), VALID)).toBe(LOWER);
    expect(signInReferrer(new URLSearchParams({ referrer: VALID }), "invalid")).toBe(LOWER);
  });

  it("extracts a valid referrer from a same-site redirect path", () => {
    expect(referrerFromPath(`/download?referrer=${VALID}`)).toBe(LOWER);
    expect(referrerFromPath("/download?referrer=bad")).toBeNull();
    expect(referrerFromPath("/download")).toBeNull();
  });

  it("stores and resolves a tab referrer, letting an invalid query clear only the tab download hop", () => {
    storeReferrer(VALID);
    expect(window.sessionStorage.getItem(REFERRER_STORAGE_KEY)).toBe(LOWER);
    expect(resolveReferrer("")).toBe(LOWER);
    expect(resolveReferrer("?referrer=bad")).toBeNull();
    expect(window.sessionStorage.getItem(REFERRER_STORAGE_KEY)).toBeNull();
    expect(readStoredReferrer()).toBe(LOWER);
    clearReferrer();
    expect(readStoredReferrer()).toBeNull();
  });

  it("keeps the first non-expired inviter unless replace is passed, and ignores empty or invalid writes", () => {
    const other = "0x1111111111111111111111111111111111111111";
    const now = 1_700_000_000_000;
    storeReferrer(VALID, { now });
    storeReferrer(other, { now: now + 1_000 });
    expect(readStoredReferrer(now + 1_000)).toBe(LOWER);
    expect(window.sessionStorage.getItem(REFERRER_STORAGE_KEY)).toBe(LOWER);

    storeReferrer(null, { now: now + 2_000 });
    storeReferrer("not-an-address", { now: now + 2_000 });
    expect(readStoredReferrer(now + 2_000)).toBe(LOWER);

    storeReferrer(other, { replace: true, now: now + 3_000 });
    expect(readStoredReferrer(now + 3_000)).toBe(other);
    expect(window.sessionStorage.getItem(REFERRER_STORAGE_KEY)).toBe(other);
  });

  it("persists a referrer across tabs with a 7-day TTL and survives clearDownloadReferrer", () => {
    const now = 1_700_000_000_000;
    storeReferrer(VALID, { now });
    clearDownloadReferrer();
    expect(window.sessionStorage.getItem(REFERRER_STORAGE_KEY)).toBeNull();
    expect(resolveReferrer("")).toBeNull();
    expect(readStoredReferrer(now + REFERRER_TTL_MS - 1)).toBe(LOWER);
    expect(readStoredReferrer(now + REFERRER_TTL_MS)).toBeNull();
    expect(window.localStorage.getItem(REFERRER_STORAGE_KEY)).toBeNull();
  });

  it("appends referrer to relative paths and absolute URLs without clobbering existing query", () => {
    expect(withReferrer("/play/?position=0,0", LOWER)).toBe(`/play/?position=0%2C0&referrer=${LOWER}`);
    expect(withReferrer("https://cdn.example/installer.dmg", LOWER)).toBe(
      `https://cdn.example/installer.dmg?referrer=${LOWER}`,
    );
    expect(withReferrer("/play/", null)).toBe("/play/");
  });
});
