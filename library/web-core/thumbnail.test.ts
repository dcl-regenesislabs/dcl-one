import { afterEach, beforeEach, describe, expect, it, test, vi } from "vitest";
import { nodeMapImage, publicThumbnail, publicThumbnailSet } from "./thumbnail";

afterEach(() => {
  vi.unstubAllEnvs();
  vi.unstubAllGlobals();
});

test("SSR and hydrated thumbnails share the same public URL even with a different server API origin", () => {
  vi.stubEnv("CATALYST_URL", "https://catalyst.example.org");
  vi.stubEnv("VITE_CATALYST_URL", "");
  const source = "https://worlds-content-server.decentraland.org/contents/bafytest";
  vi.stubEnv("SSR", true);
  const server = publicThumbnail(source);
  vi.stubEnv("SSR", false);
  expect(publicThumbnail(source)).toBe(server);
  expect(server).toBe("/media/convert?width=640&url=" + encodeURIComponent(source));
});

test("an explicit public media origin is shared by both renders", () => {
  vi.stubEnv("VITE_CATALYST_URL", "https://media.example.com/");
  for (const ssr of [true, false]) {
    vi.stubEnv("SSR", ssr);
    expect(publicThumbnail("https://peer.decentraland.org/content/contents/test")).toMatch(/^https:\/\/media.example.com\/media\/convert\?/);
  }
});

test("known public image sources use bounded thumbnails without rewriting private, signed or animated images", () => {
  const source = "https://peer-ec1.decentraland.org/content/contents/bafytest";
  const result = new URL(publicThumbnail(source, 320)!, "https://example.org");
  expect(result.pathname).toBe("/media/convert");
  expect(result.searchParams.get("width")).toBe("320");
  expect(result.searchParams.get("url")).toBe(source);
  expect(publicThumbnail("https://events-assets-099ac00.decentraland.org/poster/poster.webp")).toContain("/media/convert?width=640");
  for (const url of ["/private/image", "data:image/png;base64,AA==", "https://example.com/photo.jpg", `${source}?signature=secret`, "https://events-assets-099ac00.decentraland.org/poster/poster.gif"]) expect(publicThumbnail(url)).toBe(url);
});

test("local catalog thumbnails use native derivatives instead of the remote URL converter", () => {
  vi.stubEnv("VITE_CATALYST_URL", "https://catalyst.example.org");
  const source = "https://catalyst.example.org/lambdas/collections/contents/urn:decentraland:matic:collections-v2:0xabc:1/thumbnail";
  expect(publicThumbnail(source, 80)).toBe(`${source}?width=80`);
  expect(publicThumbnailSet(source, [80, 160])).toBe(`${source}?width=80 80w, ${source}?width=160 160w`);
  vi.stubEnv("VITE_CATALYST_URL", "https://my-node.example/");
  const local = source.replace("catalyst.example.org", "my-node.example");
  expect(publicThumbnail(local, 320)).toBe(`${local}?width=320`);
  expect(publicThumbnail(source, 80)).toBe(source);
});

test("unknown, credentialed and signed sources never get synthetic responsive variants", () => {
  for (const source of [
    "https://unknown.example/lambdas/collections/contents/test/thumbnail",
    "https://peer.decentraland.org/image.png?signature=secret",
    "https://user:password@peer.decentraland.org/image.png",
    "https://peer.decentraland.org/image.gif", "/local.webp",
  ]) {
    expect(publicThumbnail(source, 320)).toBe(source);
    expect(publicThumbnailSet(source, [320, 640])).toBeUndefined();
  }
});

describe("when the event poster is a relative mounted upload", () => {
  let source: string;

  beforeEach(() => {
    source = `/events-assets-099ac00/poster-vertical/${"ab".repeat(32)}.webp`;
  });

  it("should keep the mounted poster URL", () => {
    expect(publicThumbnail(source, 320)).toBe(source);
  });
});

test("the embedded player sends thumbnails through the site it stands in for", () => {
  vi.stubEnv("VITE_CATALYST_URL", "");
  const w = window as Window & { __DCL_PLAY_EMBEDDED__?: boolean; __SITE_BASE__?: string };
  const source = "https://events-assets-099ac00.decentraland.org/poster/poster.webp";
  try {
    w.__DCL_PLAY_EMBEDDED__ = true;
    w.__SITE_BASE__ = "https://example.org/";
    expect(publicThumbnail(source)).toBe("https://example.org/media/convert?width=640&url=" + encodeURIComponent(source));
    delete w.__DCL_PLAY_EMBEDDED__;
    expect(publicThumbnail(source)).toBe("/media/convert?width=640&url=" + encodeURIComponent(source));
  } finally {
    delete w.__DCL_PLAY_EMBEDDED__;
    delete w.__SITE_BASE__;
  }
});


test("legacy mirrored event posters get the same bounded derivatives during SSR and hydration", () => {
  vi.stubEnv("VITE_CATALYST_URL", "");
  for (const folder of ["poster", "poster-vertical"]) {
    const source = `https://events-assets-099ac00.legacy.example/${folder}/local-upload.webp`;
    for (const ssr of [true, false]) {
      vi.stubEnv("SSR", ssr);
      expect(publicThumbnail(source, 320)).toBe(`/media/convert?width=320&url=${encodeURIComponent(source.replace("legacy.example", "decentraland.org"))}`);
      expect(publicThumbnailSet(source, [320, 640])).toContain("width=640");
    }
  }
  for (const source of [
    "https://events-assets-099ac00.legacy.example/private/image.webp",
    "https://events-assets-099ac00.legacy.example/poster/image.gif",
    "https://events-assets-099ac00.legacy.example/poster/image.webp?signature=secret",
  ]) {
    expect(publicThumbnail(source, 320)).toBe(source);
    expect(publicThumbnailSet(source, [320, 640])).toBeUndefined();
  }
});

test("another node's poster copies are sized from the upstream bucket, its own uploads are not", () => {
  vi.stubEnv("VITE_CATALYST_URL", "");
  for (const host of ["events-assets-099ac00.example.org", "events-assets-099ac00.nested.example"]) {
    for (const folder of ["poster", "poster-vertical"]) {
      const upstream = `https://events-assets-099ac00.decentraland.org/${folder}/1ad0d5dd6a03ac29.jpg`;
      expect(publicThumbnail(`https://${host}/${folder}/1ad0d5dd6a03ac29.jpg`, 320)).toBe(`/media/convert?width=320&url=${encodeURIComponent(upstream)}`);
    }
    const upload = `https://${host}/poster/${"ab".repeat(32)}.webp`;
    expect(publicThumbnail(upload, 320)).toBe(upload);
    expect(publicThumbnailSet(upload, [320, 640])).toBeUndefined();
    for (const other of [`https://${host}/private/image.webp`, `https://${host}/poster/image.gif`]) expect(publicThumbnail(other, 320)).toBe(other);
  }
});

test("resizes posters served from paths on the node", () => {
  vi.stubEnv("VITE_CATALYST_URL", "");
  vi.stubGlobal("__CATALYST_BASE__", "https://node.example");
  for (const folder of ["poster", "poster-vertical"]) {
    const path = `/${folder}/1ad0d5dd6a03ac29.jpg`;
    const source = `https://node.example/events-assets-099ac00${path}`;
    const upstream = `https://events-assets-099ac00.decentraland.org${path}`;
    expect(publicThumbnail(source, 320)).toBe(`https://node.example/media/convert?width=320&url=${encodeURIComponent(upstream)}`);
  }
});

test("leaves unrecognized node poster paths, other origins, local uploads, signed and animated posters alone", () => {
  vi.stubEnv("VITE_CATALYST_URL", "");
  vi.stubGlobal("__CATALYST_BASE__", "https://node.example");
  for (const url of [
    "https://node.example/events-assets-099ac00/private/a.webp",
    "https://node.example/events-assets-099ac00/poster/a.gif",
    `https://node.example/events-assets-099ac00/poster/${"ab".repeat(32)}.webp`,
    "https://other.example/events-assets-099ac00/poster/a.webp",
    "https://node.example/events-assets-099ac00/poster/a.webp?signature=secret",
  ]) {
    expect(publicThumbnail(url)).toBe(url);
    expect(publicThumbnailSet(url, [320, 640])).toBeUndefined();
  }
});

describe("when a mounted poster uses the page's public base", () => {
  let base: string;
  let source: string;

  beforeEach(() => {
    vi.stubEnv("CATALYST_URL", "http://127.0.0.1:5210");
    vi.stubEnv("VITE_CATALYST_URL", "");
    base = "https://node.example";
    source = `${base}/events-assets-099ac00/poster/copied.webp`;
  });

  describe("and the site has no explicit public base", () => {
    beforeEach(() => {
      vi.stubEnv("PUBLIC_CATALYST_URL", "");
      vi.stubGlobal("window", { location: new URL(base) });
    });

    it("should leave the poster unchanged in both renders", () => {
      for (const ssr of [true, false]) {
        vi.stubEnv("SSR", ssr);
        expect(publicThumbnail(source)).toBe(source);
      }
    });
  });

  describe("and the public base comes from the rendered page", () => {
    let expected: string;

    beforeEach(() => {
      vi.stubEnv("PUBLIC_CATALYST_URL", "");
      expected = `${base}/media/convert?width=640&url=` + encodeURIComponent("https://events-assets-099ac00.decentraland.org/poster/copied.webp");
    });

    it("should resize on both server and client with the same page base", () => {
      for (const ssr of [true, false]) {
        vi.stubEnv("SSR", ssr);
        expect(publicThumbnail(source, 640, base)).toBe(expected);
      }
    });
  });

  describe("and the public base includes a prefix and port", () => {
    let expected: string;

    beforeEach(() => {
      base = "https://node.example:8443/prefix";
      source = `${base}/events-assets-099ac00/poster/copied.webp`;
      expected = `${base}/media/convert?width=640&url=` + encodeURIComponent("https://events-assets-099ac00.decentraland.org/poster/copied.webp");
      vi.stubEnv("PUBLIC_CATALYST_URL", base);
      vi.stubGlobal("__CATALYST_BASE__", base);
    });

    it("should use the same prefixed converter path in both renders", () => {
      for (const ssr of [true, false]) {
        vi.stubEnv("SSR", ssr);
        expect(publicThumbnail(source)).toBe(expected);
      }
    });
  });
});

describe("when the media base is a relative mount", () => {
  let source: string;
  let expected: string;

  beforeEach(() => {
    vi.stubEnv("VITE_CATALYST_URL", "/mount");
    source = "https://peer.decentraland.org/content/contents/example";
    expected = "/mount/media/convert?width=320&url=" + encodeURIComponent(source);
  });

  it("should still resize an allowlisted upstream image", () => {
    expect(publicThumbnail(source, 320)).toBe(expected);
  });
});

test("a Foundation peer's collection thumbnail comes from the serving node's own derivative", () => {
  vi.stubEnv("VITE_CATALYST_URL", "");
  const path = "/lambdas/collections/contents/urn:decentraland:matic:collections-v2:0xabc:0/thumbnail";
  for (const host of ["peer.decentraland.org", "peer-ec1.decentraland.org"]) {
    for (const ssr of [true, false]) {
      vi.stubEnv("SSR", ssr);
      expect(publicThumbnail(`https://${host}${path}`, 320)).toBe(`${path}?width=320`);
    }
  }
  expect(publicThumbnailSet(`https://peer.decentraland.org${path}`, [320, 640])).toBe(`${path}?width=320 320w, ${path}?width=640 640w`);
  vi.stubEnv("VITE_CATALYST_URL", "https://media.example.com/");
  expect(publicThumbnail(`https://peer.decentraland.org${path}`, 80)).toBe(`https://media.example.com${path}?width=80`);
});
test("LAND and estate map images come from the serving node's /api mirror", () => {
  vi.stubEnv("VITE_CATALYST_URL", "https://node.example");
  expect(nodeMapImage("https://api.decentraland.org/v1/estates/6513/map.png")).toBe("https://node.example/api/v1/estates/6513/map.png");
  expect(nodeMapImage("https://api.decentraland.org/v2/parcels/-10/42/map.png?size=24")).toBe("https://node.example/api/v2/parcels/-10/42/map.png?size=24");
  expect(nodeMapImage("https://api.decentraland.org/v1/tiles")).toBe("https://api.decentraland.org/v1/tiles");
  expect(nodeMapImage("https://elsewhere.example/v1/estates/1/map.png")).toBe("https://elsewhere.example/v1/estates/1/map.png");
  expect(nodeMapImage(undefined)).toBeUndefined();
});
test("a map image without a build base: the page's own node, or the site the embedded player stands in for", () => {
  vi.stubEnv("VITE_CATALYST_URL", "");
  const w = window as Window & { __DCL_PLAY_EMBEDDED__?: boolean; __SITE_BASE__?: string };
  const source = "https://api.decentraland.org/v2/parcels/23/-14/map.png";
  try {
    // /play on a node's own site (the in-world Shop's Lands): the node serving the page has the mirror.
    expect(nodeMapImage(source)).toBe("/api/v2/parcels/23/-14/map.png");
    w.__DCL_PLAY_EMBEDDED__ = true;
    w.__SITE_BASE__ = "https://example.org/";
    expect(nodeMapImage(source)).toBe("https://example.org/api/v2/parcels/23/-14/map.png");
  } finally {
    delete w.__DCL_PLAY_EMBEDDED__;
    delete w.__SITE_BASE__;
  }
});
