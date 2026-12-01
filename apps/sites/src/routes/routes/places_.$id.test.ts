import { RouterContextProvider } from "react-router";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { CatalystError } from "@/data/lib/catalyst/client";
import { loadPlace } from "@/data/lib/catalyst/places/index.server";
import { loader } from "./places_.$id";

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

beforeEach(() => vi.clearAllMocks());

describe("/places/:id", () => {
  it("serves a place under its own id", async () => {
    vi.mocked(loadPlace).mockResolvedValueOnce(place(CANONICAL) as never);
    const result = (await run(`/places/${CANONICAL}`, CANONICAL)) as unknown as { init: { status: number; headers: Headers }; data: { place: { id: string } } };
    expect(result.init.status).toBe(200);
    expect(result.data.place.id).toBe(CANONICAL);
    expect(result.init.headers.get("Vary")).toBe("User-Agent");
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
