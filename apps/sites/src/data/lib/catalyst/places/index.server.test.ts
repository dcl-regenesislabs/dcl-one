import { afterEach, describe, expect, it, vi } from "vitest";

import { loadPlace } from "./index.server";

afterEach(() => vi.unstubAllEnvs());

describe("when Catalyst has retired a scene", () => {
  it("should honor its 404 even when Sites has database access", async () => {
    vi.stubEnv("CATALYST_DATABASE_URL", "postgresql:///places");
    const fetchImpl = vi.fn<typeof fetch>().mockResolvedValueOnce(new Response(null, { status: 404 }));
    await expect(loadPlace("66ef7bd9-3060-4e1a-a6d7-edc8d251e0cb", { fetchImpl })).rejects.toMatchObject({ status: 404 });
    expect(fetchImpl).toHaveBeenCalledTimes(1);
  });
});
