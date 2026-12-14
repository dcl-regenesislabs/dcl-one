// @vitest-environment jsdom
import "../test-setup";
import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { CARD_READ_BOUND_MS, type CardPurchases } from "@shop/credits/credits";
import { useCardSwitch } from "./cardSwitch";

const A = "0x00000000000000000000000000000000000000aa";
const B = "0x00000000000000000000000000000000000000bb";

beforeEach(() => vi.useFakeTimers());
afterEach(() => vi.useRealTimers());

describe("the card switch Buy follows while its read is pending", () => {
  const pending = (read: CardPurchases | undefined, account: string | null = A) =>
    renderHook(({ read, account }) => useCardSwitch(read, account), { initialProps: { read, account } });

  it("stays pending until the bound, then lets Buy through as open", () => {
    const { result } = pending(undefined);
    act(() => vi.advanceTimersByTime(CARD_READ_BOUND_MS - 1));
    expect(result.current).toBeUndefined();
    act(() => vi.advanceTimersByTime(1));
    expect(result.current).toBe("open");
  });

  it("follows a paused answer that lands before the bound, and never reads open", () => {
    const { result, rerender } = pending(undefined);
    act(() => vi.advanceTimersByTime(CARD_READ_BOUND_MS - 1));
    rerender({ read: "paused", account: A });
    expect(result.current).toBe("paused");
    act(() => vi.advanceTimersByTime(CARD_READ_BOUND_MS * 2));
    expect(result.current).toBe("paused");
  });

  it("turns paused when the answer lands after the bound", () => {
    const { result, rerender } = pending(undefined);
    act(() => vi.advanceTimersByTime(CARD_READ_BOUND_MS));
    expect(result.current).toBe("open");
    rerender({ read: "paused", account: A });
    expect(result.current).toBe("paused");
  });

  it("waits the bound again for another account, from the render that changes it, and again for the first one", () => {
    const { result, rerender } = pending(undefined, A);
    act(() => vi.advanceTimersByTime(CARD_READ_BOUND_MS));
    expect(result.current).toBe("open");
    rerender({ read: undefined, account: B });
    expect(result.current).toBeUndefined();
    act(() => vi.advanceTimersByTime(CARD_READ_BOUND_MS - 1));
    expect(result.current).toBeUndefined();
    rerender({ read: undefined, account: A });
    expect(result.current).toBeUndefined();
    act(() => vi.advanceTimersByTime(CARD_READ_BOUND_MS - 1));
    expect(result.current).toBeUndefined();
    act(() => vi.advanceTimersByTime(1));
    expect(result.current).toBe("open");
  });

  it("treats the same account in another case as the same read", () => {
    const { result, rerender } = pending(undefined, A);
    act(() => vi.advanceTimersByTime(CARD_READ_BOUND_MS));
    rerender({ read: undefined, account: A.toUpperCase().replace("0X", "0x") });
    expect(result.current).toBe("open");
  });

  it("waits the bound again for a read pending again after one landed", () => {
    const { result, rerender } = pending(undefined);
    act(() => vi.advanceTimersByTime(CARD_READ_BOUND_MS));
    rerender({ read: "open", account: A });
    rerender({ read: undefined, account: A });
    expect(result.current).toBeUndefined();
    act(() => vi.advanceTimersByTime(CARD_READ_BOUND_MS));
    expect(result.current).toBe("open");
  });
});
