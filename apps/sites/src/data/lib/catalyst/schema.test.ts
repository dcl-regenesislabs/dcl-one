import { describe, expect, it, vi } from "vitest";
import fixtures from "../../fixtures/places.json";
import { parsePlace, parsePlaces } from "./schema";

vi.mock("@/core/lib/telemetry/track", () => ({ track: vi.fn() }));

const legacy = { ...fixtures.places.data[0], deployment_id: null };

describe("place API compatibility", () => {
  it("retains a reported event with no visitors and leaves missing event data unknown", () => {
    expect(parsePlace({ ...legacy, user_count: 0, live: true, live_event_name: "Encore" })).toMatchObject({
      user_count: 0, live: true, live_event_name: "Encore",
    });
    expect(parsePlace({ ...legacy, user_count: 7, live: undefined })?.live).toBeUndefined();
  });

  it("keeps records from peers that omit the additive ranking field but still rejects malformed ranking flags and other invalid fields", () => {
    const { exclude_from_ranking: _, ...row } = { ...legacy, exclude_from_ranking: false };
    expect(parsePlace(row)?.id).toBe(legacy.id);
    expect(parsePlaces([row, { ...row, exclude_from_ranking: true }])).toHaveLength(2);

    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    try {
      expect(parsePlace({ ...legacy, exclude_from_ranking: "false" })).toBeNull();
      expect(parsePlace({ ...legacy, id: 17 })).toBeNull();
    } finally { warn.mockRestore(); }
  });
});
