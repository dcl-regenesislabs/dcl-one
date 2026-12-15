import { data } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { loadPlace } from "@/data/lib/catalyst/places/index.server";
import { loadPlaceTravel } from "@/data/lib/catalyst/places/world-scenes";
import { loader } from "./places_.$id";

vi.mock("@/data/lib/catalyst/places/destinations", () => ({ fetchDestinations: async () => ({ data: [] }) }));
vi.mock("@/data/lib/catalyst/places/live-players.server", () => ({ loadLivePlayers: async () => 0, isMobileRequest: () => false }));
vi.mock("@/data/lib/catalyst/places/index.server", () => ({ loadPlace: vi.fn() }));
vi.mock("@/data/lib/catalyst/places/world-scenes", async (original) => ({ ...await original<typeof import("@/data/lib/catalyst/places/world-scenes")>(), loadPlaceTravel: vi.fn() }));
vi.mock("@/core/lib/telemetry/page-loader", () => ({
  pageLoaderWith: async (_request: Request, _context: unknown, _defaults: unknown, load: () => Promise<unknown>) => ({ sid: "travel-test", data: await load(), wrap: data }),
}));

describe("when retrying travel through a single-fetch data request", () => {
  let request: Request;
  let result: Awaited<ReturnType<typeof loader>>;
  beforeEach(() => {
    request = new Request("https://site.example/places/66ef7bd9-3060-4e1a-a6d7-edc8d251e0cb.data?retry_travel=1&_routes=routes%2Fplaces_.%24id&tab=details");
    vi.mocked(loadPlace).mockResolvedValue({ id: "66ef7bd9-3060-4e1a-a6d7-edc8d251e0cb", world: false, world_name: null, base_position: "1,2" } as Awaited<ReturnType<typeof loadPlace>>);
    vi.mocked(loadPlaceTravel).mockResolvedValue({ playBase: "/play/", jumpHref: "/play/?realm=node&position=1%2C2" });
  });
  afterEach(() => vi.resetAllMocks());

  it("should refresh and redirect to the document URL without internal request parameters", async () => {
    result = await loader({ request, params: { id: "66ef7bd9-3060-4e1a-a6d7-edc8d251e0cb" } } as never);
    expect(loadPlaceTravel).toHaveBeenCalledWith(expect.anything(), { signal: request.signal, refreshRealm: true });
    expect(result).toBeInstanceOf(Response);
    expect((result as Response).status).toBe(303);
    expect((result as Response).headers.get("Location")).toBe("/places/66ef7bd9-3060-4e1a-a6d7-edc8d251e0cb?tab=details");
  });

  describe("and the detail requests a refresh without navigation", () => {
    beforeEach(() => {
      request = new Request("https://site.example/places/66ef7bd9-3060-4e1a-a6d7-edc8d251e0cb.data?retry_travel=load");
    });

    it("should refresh the realm and return the resulting travel data", async () => {
      result = await loader({ request, params: { id: "66ef7bd9-3060-4e1a-a6d7-edc8d251e0cb" } } as never);
      expect(loadPlaceTravel).toHaveBeenCalledWith(expect.anything(), { signal: request.signal, refreshRealm: true });
      expect(result).toMatchObject({ data: { travel: { jumpHref: "/play/?realm=node&position=1%2C2" } }, init: { status: 200 } });
    });

    it("should return a retryable error without redirecting when the realm is still unavailable", async () => {
      vi.mocked(loadPlaceTravel).mockResolvedValueOnce(null);
      result = await loader({ request, params: { id: "66ef7bd9-3060-4e1a-a6d7-edc8d251e0cb" } } as never);
      expect(result).toMatchObject({
        data: { place: { id: "66ef7bd9-3060-4e1a-a6d7-edc8d251e0cb" }, travel: { launchError: "Travel is temporarily unavailable. Please retry." } },
        init: { status: 200 },
      });
    });
  });

  describe("and a normal read has no resolved realm", () => {
    beforeEach(() => {
      request = new Request("https://site.example/places/66ef7bd9-3060-4e1a-a6d7-edc8d251e0cb");
      vi.mocked(loadPlaceTravel).mockResolvedValueOnce(null);
    });
    it("should keep the place available and present a travel failure", async () => {
      result = await loader({ request, params: { id: "66ef7bd9-3060-4e1a-a6d7-edc8d251e0cb" } } as never);
      expect(result).toMatchObject({ data: { place: { id: "66ef7bd9-3060-4e1a-a6d7-edc8d251e0cb" }, travel: { launchError: "Travel is temporarily unavailable. Please retry." } }, init: { status: 200 } });
    });
  });
});
