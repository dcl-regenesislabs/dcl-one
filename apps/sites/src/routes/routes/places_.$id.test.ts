import { RouterContextProvider } from "react-router";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { CatalystError } from "@/data/lib/catalyst/client";
import { destination } from "@/data/lib/catalyst/places/destination.fixture";
import { fetchDestinations } from "@/data/lib/catalyst/places/destinations";
import { loadPlace } from "@/data/lib/catalyst/places/index.server";
import { loader } from "./places_.$id";

vi.mock("@/data/lib/catalyst/places/destinations", () => ({ fetchDestinations: vi.fn() }));
vi.mock("@/data/lib/catalyst/places/live-players.server", () => ({ loadLivePlayers: async () => 3, isMobileRequest: () => false }));
vi.mock("@/data/lib/catalyst/places/world-scenes", () => ({
  loadPlaceTravel: async () => ({ playBase: "/play/", jumpHref: "/play/?position=34%2C17" }),
  loadWorldScenes: async () => [],
}));
vi.mock("@/data/lib/catalyst/places/index.server", () => ({ loadPlace: vi.fn() }));
vi.mock("@/core/lib/telemetry/track", () => ({ track: vi.fn() }));
vi.mock("@/core/lib/telemetry/page-loader", () => ({
  pageLoaderWith: vi.fn(
    async (
      _request: Request,
      _context: unknown,
      _defaults: unknown,
      load: (base: { sid: string }) => Promise<unknown>,
    ) => ({
      sid: "sid-1",
      data: await load({ sid: "sid-1" }),
      wrap: (payload: unknown, init?: { status?: number }) => ({ data: payload, init: { status: init?.status ?? 200 } }),
    }),
  ),
}));

const CANONICAL = "66ef7bd9-3060-4e1a-a6d7-edc8d251e0cb";
// uuid5(NAMESPACE_URL, "34,17"): the id the content-derived catalog minted for that parcel.
const PARCEL_ALIAS = "3ae8c888-1c33-5c77-b82f-ab14bd047f13";

function place(id: string) {
  return { id, title: "New Scene 12", base_position: "34,17", positions: ["34,17"], world: false };
}

async function run(path: string, id: string) {
  return loader({ request: new Request(`https://sites.test${path}`), params: { id }, context: new RouterContextProvider() } as never);
}

beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(fetchDestinations).mockResolvedValue({ data: [], total: 0, copy: null });
});

describe("/places/:id", () => {
  it("serves a place under its own id", async () => {
    vi.mocked(loadPlace).mockResolvedValueOnce(place(CANONICAL) as never);
    const result = (await run(`/places/${CANONICAL}`, CANONICAL)) as unknown as { init: { status: number; headers: Headers }; data: { place: { id: string } } };
    expect(result.init.status).toBe(200);
    expect(result.data.place.id).toBe(CANONICAL);
    expect(result.init.headers.get("Vary")).toBe("User-Agent");
  });

  describe("when opening a populated place directly without event data on the place row", () => {
    beforeEach(() => {
      vi.mocked(loadPlace).mockResolvedValueOnce(place(CANONICAL) as never);
    });

    it("should return the current event and keep the canonical place details", async () => {
      const event = destination({ id: CANONICAL, live: true, live_event_name: "Encore" });
      vi.mocked(fetchDestinations).mockResolvedValueOnce({ data: [event], total: 1, copy: null });
      const result = await run(`/places/${CANONICAL}`, CANONICAL);
      expect(fetchDestinations).toHaveBeenCalledWith({ ids: CANONICAL, limit: 1 }, expect.anything());
      expect(result).toMatchObject({
        data: { place: { id: CANONICAL, title: "New Scene 12", live: true, live_event_name: "Encore" }, livePlayers: 3, mobile: false },
        init: { status: 200 },
      });
    });

    it.each([
      ["a different place", [destination({ id: PARCEL_ALIAS, live: true, live_event_name: "Elsewhere" })]],
      ["an ended event", [destination({ id: CANONICAL, live: false, live_event_name: "Ended" })]],
      ["no matches", []],
    ] as const)("should keep the jump-in card when the lookup returns %s", async (_, rows) => {
      vi.mocked(fetchDestinations).mockResolvedValueOnce({ data: [...rows], total: rows.length, copy: null });
      expect(await run(`/places/${CANONICAL}`, CANONICAL)).toMatchObject({
        data: { place: { id: CANONICAL, live: false, live_event_name: null }, livePlayers: 3 },
      });
    });

    it("should propagate cancellation while looking up the event", async () => {
      const controller = new AbortController();
      const request = new Request(`https://sites.test/places/${CANONICAL}`, { signal: controller.signal });
      const cancellation = new Error("navigation cancelled");
      vi.mocked(fetchDestinations).mockImplementationOnce(async () => {
        controller.abort(cancellation);
        throw cancellation;
      });
      await expect(loader({ request, params: { id: CANONICAL }, context: new RouterContextProvider() } as never)).rejects.toBe(cancellation);
    });

    it("should preserve travel when the optional event lookup fails", async () => {
      vi.mocked(fetchDestinations).mockRejectedValueOnce(new Error("offline"));
      expect(await run(`/places/${CANONICAL}`, CANONICAL)).toMatchObject({
        data: { place: { id: CANONICAL, live: false }, travel: { jumpHref: "/play/?position=34%2C17" } },
        init: { status: 200 },
      });
    });
  });

  it("redirects a derive-era parcel id to the canonical place URL, keeping the query", async () => {
    vi.mocked(loadPlace).mockResolvedValueOnce(place(CANONICAL) as never);
    const result = await run(`/places/${PARCEL_ALIAS}?from=open-screen`, PARCEL_ALIAS);
    expect(result).toBeInstanceOf(Response);
    const response = result as Response;
    expect(response.status).toBe(301);
    expect(response.headers.get("Location")).toBe(`/places/${CANONICAL}?from=open-screen`);
    expect(loadPlace).toHaveBeenCalledWith(PARCEL_ALIAS, expect.anything());
  });

  it("answers 404 for an id nothing resolves", async () => {
    vi.mocked(loadPlace).mockRejectedValueOnce(new CatalystError("not found", `/api/places/${CANONICAL}`, 404));
    const result = (await run(`/places/${CANONICAL}`, CANONICAL)) as unknown as { init: { status: number }; data: { place: unknown } };
    expect(result.init.status).toBe(404);
    expect(result.data.place).toBeNull();
  });

  it("answers 503 when the places service is unreachable", async () => {
    vi.mocked(loadPlace).mockRejectedValueOnce(new Error("connect ECONNREFUSED"));
    const result = (await run(`/places/${CANONICAL}`, CANONICAL)) as unknown as { init: { status: number } };
    expect(result.init.status).toBe(503);
  });

  it("serves a World scene under its own id, not the World's page", async () => {
    vi.mocked(loadPlace).mockResolvedValueOnce({ ...place(CANONICAL), world: true, world_name: "shroomzoom.dcl.eth" } as never);
    const result = (await run(`/places/${CANONICAL}`, CANONICAL)) as unknown as { init: { status: number }; data: { place: { id: string } } };
    expect(result.init.status).toBe(200);
    expect(result.data.place.id).toBe(CANONICAL);
  });

  describe("when the id is not a place id", () => {
    it("redirects it as a World name to the World page, keeping the query", async () => {
      const response = (await run("/places/shroomzoom.dcl.eth?from=browse", "shroomzoom.dcl.eth")) as Response;
      expect(response.status).toBe(301);
      expect(response.headers.get("Location")).toBe("/places/world/shroomzoom.dcl.eth?from=browse");
      expect(loadPlace).not.toHaveBeenCalled();
    });

    it("lowercases a mixed-case World name", async () => {
      const response = (await run("/places/ShroomZoom.dcl.eth", "ShroomZoom.dcl.eth")) as Response;
      expect(response.status).toBe(301);
      expect(response.headers.get("Location")).toBe("/places/world/shroomzoom.dcl.eth");
    });

    it("encodes a name that is not a valid World so the World page answers its 404", async () => {
      const response = (await run("/places/a%20b", "a b")) as Response;
      expect(response.status).toBe(301);
      expect(response.headers.get("Location")).toBe("/places/world/a%20b");
      expect(loadPlace).not.toHaveBeenCalled();
    });
  });
});
