import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { profileFaceUrl, profileSnapshotUrl } from "./profile-face-url";

const base = "https://interconnected.online";
const entity = "bafkreihhikmllnupataciq7w4vnznkwbxlyrh773u4ydx7n65mti6brahy";

it.each([
  `https://profile-images.decentraland.org/entities/${entity}/face.png`,
  `https://profile-images-bucket-43d0c58.s3.us-east-1.amazonaws.com/v1/entities/${entity}/face.png`,
])("loads the upstream avatar through the local image service: %s", face => {
  expect(profileFaceUrl(face, base)).toBe(`${base}/profile-images/entities/${entity}/face.png`);
});

it("preserves content snapshots, local images and unrelated origins", () => {
  expect(profileFaceUrl(entity, base)).toBe(`${base}/content/contents/${entity}`);
  for (const face of ["data:image/png;base64,AA", "/profile-images/entities/local/face.png", "https://other.example/face.png", `https://profile-images.decentraland.org.evil.example/entities/${entity}/face.png`]) {
    expect(profileFaceUrl(face, base)).toBe(face);
  }
  expect(profileFaceUrl(undefined, base)).toBe("");
  expect(profileFaceUrl("https://[", base)).toBe("");
});


describe("when an allowlisted host serves the wrong snapshot path", () => {
  it.each(["body.png", "missing.png", "../face.png"])("should reject %s as a face snapshot", file => {
    expect(profileFaceUrl(`https://profile-images.decentraland.org/entities/${entity}/${file}`, base)).toBe("");
  });
});

describe("when no base is given", () => {
  const upstreamFace = `https://profile-images.decentraland.org/entities/${entity}/face.png`;

  beforeEach(() => {
    vi.stubEnv("CATALYST_URL", "http://catalyst.internal:5210");
    vi.stubEnv("PUBLIC_CATALYST_URL", "");
  });

  afterEach(() => {
    vi.unstubAllEnvs();
    vi.unstubAllGlobals();
  });

  describe("and the server reads the catalyst at an address the browser cannot reach", () => {
    it("should build the snapshot on the page's own origin", () => {
      expect(profileFaceUrl(upstreamFace)).toBe(`/profile-images/entities/${entity}/face.png`);
      expect(profileSnapshotUrl(entity, "body.png")).toBe(`/content/contents/${entity}`);
    });
  });

  describe("and a public catalyst address is configured", () => {
    it("should build the snapshot on the public address", () => {
      vi.stubEnv("PUBLIC_CATALYST_URL", "https://dcl.example/");
      expect(profileFaceUrl(upstreamFace)).toBe(`https://dcl.example/profile-images/entities/${entity}/face.png`);
    });
  });

  describe("and the browser was handed a public catalyst address", () => {
    it("should build the snapshot on that address", () => {
      vi.stubGlobal("window", { __CATALYST_BASE__: "https://dcl.example", location: { origin: "https://page.example" } });
      expect(profileFaceUrl(upstreamFace)).toBe(`https://dcl.example/profile-images/entities/${entity}/face.png`);
    });
  });

  describe("and the browser was handed no public catalyst address", () => {
    it("should build the snapshot on the page's own origin", () => {
      vi.stubGlobal("window", { location: { origin: "https://page.example" } });
      expect(profileFaceUrl(upstreamFace)).toBe(`/profile-images/entities/${entity}/face.png`);
    });
  });
});

describe("when the base is empty", () => {
  it("should build the snapshot as a path on the page's own origin", () => {
    expect(profileFaceUrl(`https://profile-images.decentraland.org/entities/${entity}/face.png`, "")).toBe(`/profile-images/entities/${entity}/face.png`);
    expect(profileSnapshotUrl(entity, "body.png", "")).toBe(`/content/contents/${entity}`);
  });
});
