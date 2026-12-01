import { beforeEach, describe, expect, it, vi } from "vitest";

import { CurationCollectionsOutSchema } from "../generated-schemas/builder";

const getJSON = vi.fn();
vi.mock("../client", () => ({ getJSON: (...args: unknown[]) => getJSON(...args) }));

const MEMBER = "0x00000000000000000000000000000000000000bb";
const committee = [{ address: MEMBER, name: "member" }];

describe("GET /v1/collections/curation payload", () => {
  it("validates a queue the node could not list (null) and an empty queue ([])", () => {
    expect(CurationCollectionsOutSchema.safeParse({ committee, collections: null }).success).toBe(
      true,
    );
    expect(CurationCollectionsOutSchema.safeParse({ committee, collections: [] }).success).toBe(
      true,
    );
  });
});

describe("isCommitteeMember", () => {
  beforeEach(() => {
    vi.resetModules();
    getJSON.mockReset();
  });

  it("grants the seat from the committee when the queue is null", async () => {
    getJSON.mockResolvedValue({ ok: true, data: { committee, collections: null } });
    const { isCommitteeMember } = await import("./committee-membership.server");
    expect(await isCommitteeMember(MEMBER)).toBe(true);
    expect(await isCommitteeMember("0x00000000000000000000000000000000000000cc")).toBe(false);
  });
});
