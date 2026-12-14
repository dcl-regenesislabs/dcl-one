// A mirrored catalogue's answer carries `as_of`, its mirror's last complete pass, and `stale_after_secs`,
// the node's budget for it (services/catalyst/shared/src/as_of.rs); the loaders hand both to the pages'
// as-of notice, with the rows they describe.
import { describe, expect, it } from "vitest";

import { apiSource } from "./api";
import { fetchEvents } from "./places/events";
import { loadCommunity } from "./social/communities";

const AS_OF = "2026-09-30T08:00:00.500Z";
const COPY = { asOf: Date.parse(AS_OF), staleAfterMs: 7_200_000 };
const COMMUNITY = "0b3e3a64-8c3f-4b1f-9f0b-1c2d3e4f5a6b";

function answering(body: (path: string) => unknown): typeof fetch {
  return (async (input: RequestInfo | URL) => {
    const path = new URL(String(input), "http://node.invalid").pathname;
    return new Response(JSON.stringify(body(path)), {
      status: 200,
      headers: { "content-type": "application/json" },
    });
  }) as typeof fetch;
}

const stamped = (body: object, asOf = AS_OF) => ({ as_of: asOf, stale_after_secs: 7200, ...body });

describe("the copy's stamp reaches the pages", () => {
  it("places and events carry the stamp and its budget, a live answer none", async () => {
    const places = await apiSource.fetchPlaces({}, { fetchImpl: answering(() => stamped({ ok: true, data: [], total: 0 })) });
    expect(places.copy).toEqual(COPY);
    const live = await apiSource.fetchPlaces({}, { fetchImpl: answering(() => ({ ok: true, data: [], total: 0 })) });
    expect(live.copy).toBeNull();

    const events = await fetchEvents({ list: "active" }, { fetchImpl: answering(() => stamped({ ok: true, data: [], total: 0 })) });
    expect(events.copy).toEqual(COPY);
  });

  it("a mirrored community carries its mirror's stamp, the node's own none", async () => {
    const community = { id: COMMUNITY, name: "Builders", ownerAddress: "0xabcabcabcabcabcabcabcabcabcabcabcabcabca", privacy: "public" };
    const mirrored = await loadCommunity(COMMUNITY, {
      fetchImpl: answering((path) => (path.endsWith("/members") ? { data: { results: [] } } : stamped({ data: community }))),
    });
    expect(mirrored?.copy).toEqual(COPY);
    const own = await loadCommunity(COMMUNITY, {
      fetchImpl: answering((path) => (path.endsWith("/members") ? { data: { results: [] } } : { data: community })),
    });
    expect(own?.community.id).toBe(COMMUNITY);
    expect(own?.copy).toBeNull();
  });
});
