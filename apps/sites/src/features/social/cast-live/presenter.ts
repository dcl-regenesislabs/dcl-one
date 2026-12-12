// Names this streamer as the presenter of the room's presentation so clients that draw
// the presenter's camera beside a slide can read the presenter's identity from the bot.
import type { ConnectionState, Room, RoomEvent as RoomEventEnum } from "livekit-client";

/** `presentation:presenter:claim` as the bot reads it (`cast_presenter/wire.rs`): the RFC-4
 * `Packet { scene(6) { data(2) } }`, data `[3][topic length, u16 LE][topic][json]`. Every length
 * is under 128, so each is one byte. */
export const CLAIM = (() => {
  const text = new TextEncoder();
  const topic = text.encode("presentation");
  const data = [3, topic.length, 0, ...topic, ...text.encode('{"type":"presentation:presenter:claim"}')];
  return new Uint8Array([0x32, data.length + 2, 0x12, data.length, ...data]);
})();

/** The bot drops a claim it refuses, and one whose authority check ran out of time, with no answer.
 * A claim that changed nothing is sent again after this wait, at most `RETRIES` times in a row. */
export const RETRY_MS = 5_000;
const RETRIES = 2;

/** Sends the claim when the presentation bot shows a slide whose presenter is not in the room,
 * once for each presenter the bot names. A bot that composes no slide names none: nothing is sent. */
export function claimPresenter(room: Room, RoomEvent: typeof RoomEventEnum): () => void {
  let claimedFor: string | null | undefined;
  let retriesLeft = RETRIES;
  let retry: ReturnType<typeof setTimeout> | undefined;
  let stopped = false;
  const settled = () => {
    claimedFor = undefined;
    retriesLeft = RETRIES;
    clearTimeout(retry);
    retry = undefined;
  };
  const look = () => {
    if (stopped) return;
    // While this page reconnects, the room lists nobody: the presenter is not absent.
    const state: `${ConnectionState}` = room.state;
    if (state !== "connected") return;
    for (const bot of room.remoteParticipants.values()) {
      if (!bot.identity.startsWith("presentation-bot:")) continue;
      let state: { slide?: unknown; presenterIdentity?: unknown } | null = null;
      try {
        state = JSON.parse(bot.metadata ?? "");
      } catch {
        // Not the bot's state.
      }
      if (!state?.slide) continue;
      const named = state.presenterIdentity;
      const presenter = typeof named === "string" && named !== "" ? named : null;
      const here = presenter === room.localParticipant.identity || room.remoteParticipants.has(presenter ?? "");
      if (here) return settled();
      if (claimedFor === presenter) return;
      if (claimedFor !== undefined) retriesLeft = RETRIES;
      claimedFor = presenter;
      clearTimeout(retry);
      retry = setTimeout(() => {
        if (stopped || retriesLeft === 0) return;
        retriesLeft--;
        if (claimedFor === presenter) claimedFor = undefined;
        look();
      }, RETRY_MS);
      room.localParticipant.publishData(CLAIM, { reliable: true }).catch(() => {
        if (claimedFor === presenter) claimedFor = undefined;
      });
      return;
    }
    settled();
  };
  const retryAndLook = () => {
    claimedFor = undefined;
    retriesLeft = RETRIES;
    look();
  };
  const lookEvents = [
    RoomEvent.ParticipantConnected,
    RoomEvent.ParticipantDisconnected,
    RoomEvent.ParticipantMetadataChanged,
  ];
  const retryEvents = [RoomEvent.RoomMetadataChanged, RoomEvent.Reconnected];
  const cleanup = () => {
    if (stopped) return;
    stopped = true;
    clearTimeout(retry);
    retry = undefined;
    for (const ev of lookEvents) room.off?.(ev, look);
    for (const ev of retryEvents) room.off?.(ev, retryAndLook);
    if (RoomEvent.Disconnected) room.off?.(RoomEvent.Disconnected, cleanup);
  };
  for (const ev of lookEvents) {
    room.on(ev, look);
  }
  for (const ev of retryEvents) {
    room.on(ev, retryAndLook);
  }
  if (RoomEvent.Disconnected) {
    room.on(RoomEvent.Disconnected, cleanup);
  }
  look();
  return cleanup;
}
