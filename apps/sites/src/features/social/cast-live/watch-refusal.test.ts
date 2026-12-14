import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

import { CatalystError } from "@/data/lib/catalyst/client";

import { TRY_AGAIN } from "./answer";
import { watchRefusal } from "./LiveCastWatch";

const err = (status: number, message: string | null) =>
  new CatalystError(message ?? `Catalyst returned ${status}`, "u", status, message !== null);

describe("watchRefusal", () => {
  it("shows no stream as waiting and an expired link as ended", () => {
    expect(watchRefusal(err(404, "No active stream found for 0,0"))).toMatchObject({ kind: "waiting" });
    expect(watchRefusal(err(404, null))).toMatchObject({ kind: "waiting" });
    expect(watchRefusal(err(401, "Stream access has expired. Please generate a new stream link."))).toMatchObject({
      kind: "waiting",
      title: "This Cast has ended",
    });
  });

  it("shows a ban as an access refusal with no new join", () => {
    for (const [status, message] of [
      [403, "You are banned from this scene"],
      [403, "Access denied, platform-banned user"],
      [401, "Access denied, deny-listed wallet."],
    ] as const) {
      expect(watchRefusal(err(status, message))).toEqual({ kind: "error", title: "You cannot join this Cast", message, again: false });
    }
  });

  it("shows other 401/403 responses as access refusals, with Access denied fallback when empty", () => {
    expect(watchRefusal(err(401, "Access denied, you are not authorized to access this world"))).toEqual({
      kind: "error",
      title: "You cannot join this Cast",
      message: "Access denied, you are not authorized to access this world",
      again: true,
    });
    expect(watchRefusal(err(403, null))).toEqual({
      kind: "error",
      title: "You cannot join this Cast",
      message: "Access denied.",
      again: false,
    });
  });

  it("shows non-auth 4xx refusals (missing place, bad request) as Could not join rather than Access denied", () => {
    expect(watchRefusal(err(404, "No place found with parcel 0,0"))).toEqual({
      kind: "error",
      title: "Could not join the cast",
      message: "No place found with parcel 0,0",
      again: true,
    });
    expect(watchRefusal(err(400, "A parcel is required to resolve a scene in multi-scene world w.dcl.eth"))).toEqual({
      kind: "error",
      title: "Could not join the cast",
      message: "A parcel is required to resolve a scene in multi-scene world w.dcl.eth",
      again: true,
    });
    expect(watchRefusal(err(400, null))).toEqual({
      kind: "error",
      title: "Could not join the cast",
      message: TRY_AGAIN,
      again: true,
    });
  });

  it("calls a request that failed (including 429 rate limits) no refusal", () => {
    expect(watchRefusal(err(429, "Too many requests"))).toBeNull();
    expect(watchRefusal(err(429, null))).toBeNull();
    expect(watchRefusal(err(503, "World authorization unavailable"))).toBeNull();
    expect(watchRefusal(err(0, null))).toBeNull();
    expect(watchRefusal(new Error("offline"))).toBeNull();
  });

  it("stays pinned to the gatekeeper's watcher-token error strings", () => {
    const castRs = readFileSync(
      new URL("../../../../../../services/catalyst/comms/src/gatekeeper/streaming_cast.rs", import.meta.url),
      "utf8",
    );
    const voiceRs = readFileSync(
      new URL("../../../../../../services/catalyst/comms/src/gatekeeper/voice/mod.rs", import.meta.url),
      "utf8",
    );

    const expired = "Stream access has expired. Please generate a new stream link.";
    const denyListed = "Access denied, deny-listed wallet.";
    const worldDenied = "Access denied, you are not authorized to access this world";
    const sceneBanned = "You are banned from this scene";

    expect(castRs).toContain(`"${expired}"`);
    expect(voiceRs).toContain(`"${denyListed}"`);
    expect(castRs).toContain(`"${worldDenied}"`);
    expect(castRs).toContain(`"${sceneBanned}"`);
    expect(castRs).toContain("No active stream found for {location}");
    expect(castRs).toContain("No world scene place found for world {location}");
    expect(castRs).toContain("No place found with parcel {location}");
    expect(castRs).toContain("No place found with id {id}");

    expect(watchRefusal(err(401, expired))).toMatchObject({ kind: "waiting", title: "This Cast has ended" });
    expect(watchRefusal(err(401, denyListed))).toMatchObject({ kind: "error", title: "You cannot join this Cast", again: false });
    expect(watchRefusal(err(401, worldDenied))).toMatchObject({ kind: "error", title: "You cannot join this Cast", again: true });
    expect(watchRefusal(err(403, sceneBanned))).toMatchObject({ kind: "error", title: "You cannot join this Cast", again: false });
    expect(watchRefusal(err(404, "No active stream found for 0,0"))).toMatchObject({ kind: "waiting" });
    expect(watchRefusal(err(404, "No world scene place found for world w.dcl.eth"))).toMatchObject({
      kind: "error",
      title: "Could not join the cast",
      again: true,
    });
  });
});
