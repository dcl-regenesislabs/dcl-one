import { afterEach, describe, expect, it, vi } from "vitest";
import type { Room, RoomEvent as RoomEventEnum } from "livekit-client";

import { CLAIM, claimPresenter, RETRY_MS } from "./presenter";

const RoomEvent = {
  ParticipantConnected: "participantConnected",
  ParticipantDisconnected: "participantDisconnected",
  ParticipantMetadataChanged: "participantMetadataChanged",
  RoomMetadataChanged: "roomMetadataChanged",
  Reconnected: "reconnected",
  Disconnected: "disconnected",
} as unknown as typeof RoomEventEnum;

const ME = "stream:place:me";
const BOT = "presentation-bot:room:uuid";
const SLIDE = { url: "https://node.test/slide.png", width: 1280, height: 720 };

/** A room with the bot's metadata `state`, after `claimPresenter` looked at it. */
function roomWith(state: object | string, others: string[] = []) {
  const handlers = new Map<string, Array<() => void>>();
  const text = (next: object | string) => (typeof next === "string" ? next : JSON.stringify({ role: "presentation", ...next }));
  const bot = { identity: BOT, metadata: text(state) };
  const publishData = vi.fn(async (_packet: Uint8Array, _opts: object) => {});
  const room = {
    state: "connected",
    localParticipant: { identity: ME, publishData },
    remoteParticipants: new Map<string, { identity: string; metadata?: string }>([[BOT, bot]]),
    on: (ev: string, fn: () => void) => handlers.set(ev, [...(handlers.get(ev) ?? []), fn]),
    off: (ev: string, fn: () => void) =>
      handlers.set(
        ev,
        (handlers.get(ev) ?? []).filter((h) => h !== fn),
      ),
  };
  for (const identity of others) room.remoteParticipants.set(identity, { identity });
  const cleanup = claimPresenter(room as unknown as Room, RoomEvent);
  const emit = (ev: string) => [...(handlers.get(ev) ?? [])].forEach((fn) => fn());
  const change = (next: object) => {
    bot.metadata = text(next);
    emit("participantMetadataChanged");
  };
  return { publishData, change, emit, room, cleanup, handlers };
}

afterEach(() => {
  vi.useRealTimers();
});

describe("claimPresenter", () => {
  it("claims once, with the packet the bot reads, when a slide has no presenter in the room", () => {
    const { publishData, change } = roomWith({ slide: SLIDE, presenterIdentity: null });
    change({ slide: SLIDE, presenterIdentity: null, currentSlide: 1 });
    expect(publishData).toHaveBeenCalledTimes(1);
    expect(publishData).toHaveBeenCalledWith(CLAIM, { reliable: true });
    // Packet { scene(6) { data(2) } }, data [3][topic length, u16 LE][topic][json].
    expect([...CLAIM.subarray(0, 7)]).toEqual([0x32, CLAIM.length - 2, 0x12, CLAIM.length - 4, 3, 12, 0]);
    expect(new TextDecoder().decode(CLAIM.subarray(7))).toBe('presentation{"type":"presentation:presenter:claim"}');
  });

  it("claims again for a presenter who is not in the room", () => {
    const { publishData, change } = roomWith({ slide: SLIDE, presenterIdentity: null });
    change({ slide: SLIDE, presenterIdentity: "stream:place:gone" });
    expect(publishData).toHaveBeenCalledTimes(2);
  });

  it("claims again after a claim that was not sent, including on room reconnect", async () => {
    const { publishData, change, emit } = roomWith({ slide: null });
    publishData.mockRejectedValueOnce(new Error("not connected"));
    change({ slide: SLIDE });
    await Promise.resolve();
    emit("reconnected");
    expect(publishData).toHaveBeenCalledTimes(2);
  });

  it("claims again for a second presentation after the first stops, and after a named presenter is cleared", () => {
    const { publishData, change } = roomWith({ slide: SLIDE, presenterIdentity: null });
    expect(publishData).toHaveBeenCalledTimes(1);

    // Presentation stops, then a second one starts with no presenter.
    change({ slide: null, presenterIdentity: null });
    change({ slide: SLIDE, presenterIdentity: null });
    expect(publishData).toHaveBeenCalledTimes(2);

    // Bot acknowledges this streamer, then clears presenterIdentity back to null.
    change({ slide: SLIDE, presenterIdentity: ME });
    change({ slide: SLIDE, presenterIdentity: null });
    expect(publishData).toHaveBeenCalledTimes(3);
  });

  it("retries the claim when room metadata changes or the room reconnects", () => {
    const { publishData, emit } = roomWith({ slide: SLIDE, presenterIdentity: null });
    expect(publishData).toHaveBeenCalledTimes(1);
    // Initial claim may have arrived before room metadata listed this identity as a presenter.
    emit("roomMetadataChanged");
    expect(publishData).toHaveBeenCalledTimes(2);
    emit("reconnected");
    expect(publishData).toHaveBeenCalledTimes(3);
  });

  it("sends an unanswered claim again, at most twice, and starts over after the bot named a presenter", () => {
    vi.useFakeTimers();
    const { publishData, change } = roomWith({ slide: SLIDE, presenterIdentity: null });
    // The bot answers a claim with new metadata. With no answer, the claim is sent again.
    vi.advanceTimersByTime(RETRY_MS);
    expect(publishData).toHaveBeenCalledTimes(2);
    vi.advanceTimersByTime(RETRY_MS);
    expect(publishData).toHaveBeenCalledTimes(3);
    vi.advanceTimersByTime(10 * RETRY_MS);
    expect(publishData).toHaveBeenCalledTimes(3);

    // The bot names this streamer: no claim is sent again while that holds.
    change({ slide: SLIDE, presenterIdentity: ME });
    vi.advanceTimersByTime(10 * RETRY_MS);
    expect(publishData).toHaveBeenCalledTimes(3);
    change({ slide: SLIDE, presenterIdentity: null });
    vi.advanceTimersByTime(RETRY_MS);
    expect(publishData).toHaveBeenCalledTimes(5);
  });

  it("does not look for the presenter while this page reconnects", () => {
    const other = "stream:place:other";
    const { publishData, emit, room } = roomWith({ slide: SLIDE, presenterIdentity: other }, [other]);
    // A full reconnect empties the list of participants, and fills it again before `reconnected`.
    room.state = "reconnecting";
    room.remoteParticipants.delete(other);
    emit("participantDisconnected");
    room.remoteParticipants.set(other, { identity: other });
    emit("participantConnected");
    room.state = "connected";
    emit("reconnected");
    expect(publishData).not.toHaveBeenCalled();

    room.remoteParticipants.delete(other);
    emit("participantDisconnected");
    expect(publishData).toHaveBeenCalledTimes(1);
  });

  it("does not claim with no slide, or when the presenter is this streamer or another participant", () => {
    for (const [state, others] of [
      ["not the bot's state", []],
      [{ presenterIdentity: null }, []],
      [{ slide: null, presenterIdentity: null }, []],
      [{ slide: SLIDE, presenterIdentity: ME }, []],
      [{ slide: SLIDE, presenterIdentity: "stream:place:other" }, ["stream:place:other"]],
    ] as const) {
      expect(roomWith(state, [...others]).publishData).not.toHaveBeenCalled();
    }
  });

  it("resets the retry budget on roomMetadataChanged and reconnected", () => {
    vi.useFakeTimers();
    const { publishData, emit } = roomWith({ slide: SLIDE, presenterIdentity: null });
    expect(publishData).toHaveBeenCalledTimes(1);
    vi.advanceTimersByTime(10 * RETRY_MS);
    expect(publishData).toHaveBeenCalledTimes(3);

    emit("roomMetadataChanged");
    expect(publishData).toHaveBeenCalledTimes(4);
    vi.advanceTimersByTime(RETRY_MS);
    expect(publishData).toHaveBeenCalledTimes(5);
    vi.advanceTimersByTime(RETRY_MS);
    expect(publishData).toHaveBeenCalledTimes(6);
    vi.advanceTimersByTime(10 * RETRY_MS);
    expect(publishData).toHaveBeenCalledTimes(6);

    emit("reconnected");
    expect(publishData).toHaveBeenCalledTimes(7);
    vi.advanceTimersByTime(RETRY_MS);
    expect(publishData).toHaveBeenCalledTimes(8);
  });

  it("removes all room listeners and clears pending retries on cleanup() and on Disconnected", () => {
    vi.useFakeTimers();
    for (const via of ["cleanup", "disconnected"] as const) {
      const { publishData, emit, cleanup, handlers, change } = roomWith({ slide: SLIDE, presenterIdentity: null });
      expect(publishData).toHaveBeenCalledTimes(1);
      if (via === "cleanup") cleanup();
      else emit("disconnected");
      for (const fns of handlers.values()) expect(fns).toHaveLength(0);
      vi.advanceTimersByTime(10 * RETRY_MS);
      change({ slide: SLIDE, presenterIdentity: "stream:place:gone" });
      emit("roomMetadataChanged");
      emit("reconnected");
      expect(publishData).toHaveBeenCalledTimes(1);
    }
  });
});
