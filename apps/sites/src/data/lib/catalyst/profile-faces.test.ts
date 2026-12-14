import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { fetchCommunityProfiles, PROFILE_FACES_PATH, PROFILES_PATH } from "@web-core/catalyst/memberProfiles";

import { fetchPlaceCreators } from "./places/discover";
import { loadProfiles } from "./places/live-now.server";
import { fetchCreatorProfiles } from "./social/creator-profiles";
import { fetchMemberProfiles } from "./social/member-profiles";

// The five batch readers of a name and a face read the node's profile faces: `/lambdas/profiles`'
// answer with every avatar's items left out. Each must show the same thing from either answer, in
// as many requests as before, and read `/lambdas/profiles` from a node that serves no faces read.

const BASE = "https://node.example";
const wallet = (n: number) => `0x${n.toString(16).padStart(40, "0")}`;
const CLAIMED = wallet(1);
const FOREIGN = wallet(2);
const ADDRESS_NAMED = wallet(3);
const UPSTREAM_FACE = wallet(4);
const ADDRESSES = Array.from({ length: 150 }, (_, i) => wallet(i + 1));

const items = {
  wearables: ["urn:decentraland:off-chain:base-avatars:eyes_00", "urn:decentraland:matic:collections-v2:0xc0ffee0000000000000000000000000000000000:1:105312291668557186697918027683670432318895095400549111254310977537"],
  emotes: [{ slot: 0, urn: "urn:decentraland:matic:collections-v2:0xc0ffee0000000000000000000000000000000000:2" }],
};

/** A wallet's profile as `/lambdas/profiles` answers it. */
function profile(address: string) {
  const [name, hasClaimedName, face256] =
    address === CLAIMED
      ? ["alice", true, `${BASE}/content/contents/bafyalice`]
      : address === FOREIGN
        ? ["bob", false, "bafybob"]
        : address === ADDRESS_NAMED
          ? [ADDRESS_NAMED, false, undefined]
          : address === UPSTREAM_FACE
            ? ["carol", false, "https://profile-images.decentraland.org/entities/bafycarol/face.png"]
            : [`member${parseInt(address, 16)}`, false, `${BASE}/content/contents/bafy${parseInt(address, 16)}`];
  return {
    timestamp: 1700000000000,
    avatars: [
      {
        userId: address,
        ethAddress: address,
        name,
        hasClaimedName,
        description: "",
        avatar: {
          bodyShape: "urn:decentraland:off-chain:base-avatars:BaseMale",
          snapshots: face256 ? { face256, body: "bafybody" } : {},
          ...items,
        },
      },
    ],
  };
}

/** The same profile as the faces read answers it. */
function face(address: string) {
  const answer = profile(address);
  for (const avatar of answer.avatars) avatar.avatar = { ...avatar.avatar, wearables: [], emotes: [] };
  return answer;
}

type Request = { path: string; ids: string[] };

/** A node that serves no faces read (404) and answers `/lambdas/profiles`, or one whose faces read fails with `status`. */
function nodeWithoutFaces(requests: Request[], status = 404) {
  const full = node(profile, requests);
  return vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    if (new URL(String(input)).pathname !== PROFILE_FACES_PATH) return full(input, init);
    requests.push({ path: PROFILE_FACES_PATH, ids: (JSON.parse(String(init?.body)) as { ids: string[] }).ids });
    return new Response(JSON.stringify({ error: "Not Found" }), { status, headers: { "content-type": "application/json" } });
  });
}

/** A node that answers each wallet asked for with `shape`, recording each request. */
function node(shape: (address: string) => unknown, requests: Request[]) {
  return vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = new URL(String(input));
    const { ids } = JSON.parse(String(init?.body)) as { ids: string[] };
    requests.push({ path: url.pathname, ids });
    return new Response(JSON.stringify(ids.filter((id) => ADDRESSES.includes(id)).map(shape)), {
      status: 200,
      headers: { "content-type": "application/json" },
    });
  });
}

const READERS = {
  fetchCommunityProfiles: (addresses: string[]) => fetchCommunityProfiles(addresses, { base: BASE }),
  fetchMemberProfiles: (addresses: string[]) => fetchMemberProfiles(addresses, { base: BASE }),
  fetchCreatorProfiles: (addresses: string[]) => fetchCreatorProfiles(addresses),
  fetchPlaceCreators: (addresses: string[]) => fetchPlaceCreators(addresses),
  loadProfiles: (addresses: string[]) => loadProfiles(addresses, { base: BASE }),
} satisfies Record<string, (addresses: string[]) => Promise<unknown>>;

/** How each reader batches 150 wallets, one of them asked twice: 100 and 50, or all in one. */
const BATCHES: Record<keyof typeof READERS, number[]> = {
  fetchCommunityProfiles: [100, 51],
  fetchMemberProfiles: [100, 51],
  fetchCreatorProfiles: [151],
  fetchPlaceCreators: [151],
  loadProfiles: [150],
};

describe("when a batch reader reads the profile faces", () => {
  beforeEach(() => {
    vi.stubEnv("VITE_CATALYST_URL", BASE);
  });

  afterEach(() => {
    vi.unstubAllEnvs();
    vi.unstubAllGlobals();
  });

  for (const [name, read] of Object.entries(READERS) as [keyof typeof READERS, (a: string[]) => Promise<unknown>][]) {
    describe(`and the reader is ${name}`, () => {
      const asked = [...ADDRESSES, CLAIMED];
      let fromProfiles: unknown;
      let fromFaces: unknown;
      let profileRequests: Request[];
      let faceRequests: Request[];

      beforeEach(async () => {
        profileRequests = [];
        faceRequests = [];
        vi.stubGlobal("fetch", node(profile, profileRequests));
        fromProfiles = await read(asked);
        vi.stubGlobal("fetch", node(face, faceRequests));
        fromFaces = await read(asked);
      });

      it("should show the same names, faces and claimed flags as from the full profiles", () => {
        expect(fromFaces).toEqual(fromProfiles);
        expect(Object.keys(fromFaces as object)).toHaveLength(150);
      });

      it("should ask the faces read in as many requests as before", () => {
        expect(faceRequests.map((r) => r.path)).toEqual(BATCHES[name].map(() => PROFILE_FACES_PATH));
        expect(faceRequests.map((r) => r.ids.length)).toEqual(BATCHES[name]);
        expect(faceRequests).toEqual(profileRequests);
      });
    });

    describe(`and the node serves no faces read to ${name}`, () => {
      const asked = [...ADDRESSES, CLAIMED];
      let fromProfiles: unknown;
      let fallback: unknown;
      let requests: Request[];

      beforeEach(async () => {
        vi.stubGlobal("fetch", node(profile, []));
        fromProfiles = await read(asked);
        requests = [];
        vi.stubGlobal("fetch", nodeWithoutFaces(requests));
        fallback = await read(asked);
      });

      it("should read the same profiles from /lambdas/profiles", () => {
        expect(fallback).toEqual(fromProfiles);
      });

      it("should ask /lambdas/profiles once after each refused batch", () => {
        expect(requests.map((r) => r.path)).toEqual(BATCHES[name].flatMap(() => [PROFILE_FACES_PATH, PROFILES_PATH]));
      });
    });

    describe(`and the faces read fails otherwise for ${name}`, () => {
      let requests: Request[];

      beforeEach(async () => {
        requests = [];
        vi.stubGlobal("fetch", nodeWithoutFaces(requests, 500));
        await read([CLAIMED]).catch(() => undefined);
      });

      it("should not read /lambdas/profiles instead", () => {
        expect(requests.map((r) => r.path)).not.toContain(PROFILES_PATH);
      });
    });

    describe(`and the node answers no profile (an unpublished index) to ${name}`, () => {
      beforeEach(() => {
        vi.stubGlobal(
          "fetch",
          vi.fn(async () => new Response("[]", { status: 200, headers: { "content-type": "application/json" } })),
        );
      });

      it("should answer no profile", async () => {
        expect(await read([CLAIMED])).toEqual({});
      });
    });
  }

  describe("and the reader keeps its own rules", () => {
    beforeEach(() => {
      vi.stubGlobal("fetch", node(face, []));
    });

    it("should keep the claimed NAME, the foreign one unclaimed and a wallet as no name", async () => {
      const members = await fetchMemberProfiles([CLAIMED, FOREIGN, ADDRESS_NAMED], { base: BASE });
      expect(members[CLAIMED]).toMatchObject({ name: "alice", claimed: true });
      expect(members[FOREIGN]).toMatchObject({ name: "bob", claimed: false });
      expect(members[ADDRESS_NAMED]).toMatchObject({ name: "" });
      const creators = await fetchPlaceCreators([CLAIMED, FOREIGN]);
      expect(creators[CLAIMED]).toMatchObject({ name: "alice", claimed: true });
      expect(creators[FOREIGN]).not.toHaveProperty("claimed");
    });

    it("should rebase an upstream face onto the node it names", async () => {
      const members = await fetchMemberProfiles([UPSTREAM_FACE, CLAIMED], { base: BASE });
      expect(members[UPSTREAM_FACE]?.picture).toBe(`${BASE}/profile-images/entities/bafycarol/face.png`);
      expect(members[CLAIMED]?.picture).toBe(`${BASE}/content/contents/bafyalice`);
    });
  });
});
