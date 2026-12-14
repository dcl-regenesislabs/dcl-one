import { afterEach, describe, expect, it, vi } from "vitest";

import { installFakeCms, post, FIRST_POST_BODY } from "@/data/lib/blog/cms.test-utils";
import { CONTENTFUL_PREVIEW_URL, PREVIEW_HEADERS } from "@/data/lib/blog/preview";

import { headers, loader, meta } from "./blog.preview";

type Result = { type: string; data: Record<string, unknown>; init: ResponseInit | null };

const TOKEN = "example-preview-token-0000";
const DRAFT = post({ id: "d1", slug: "draft-post", title: "Draft Post", category: "cat-platform", author: "author-jane", image: "hero-1", date: "2026-12-01T10:00:00Z", body: FIRST_POST_BODY });
const VALID = `contentful_id=draft-post&contentful_env=master&token=${TOKEN}`;

const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });

/** The fake cms-server, with the preview API answering `preview()`. */
function installPreview(preview: () => Response) {
  const fetchMock = installFakeCms();
  const cms = fetchMock.getMockImplementation()!;
  fetchMock.mockImplementation(async (input, init) => {
    const url = new URL(typeof input === "string" ? input : input instanceof URL ? input.href : input.url);
    return url.origin === CONTENTFUL_PREVIEW_URL ? preview() : cms(input, init);
  });
}

const call = async (search: string) =>
  (await loader({ request: new Request(`https://sites.test/blog/preview?${search}`), params: {}, context: {} } as never)) as unknown as Result;

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllEnvs();
  vi.unstubAllGlobals();
});

describe("/blog/preview", () => {
  describe.each([
    ["the draft is found", VALID, () => json({ items: [DRAFT], total: 1 }), 200, "ok"],
    ["the link misses its token", "contentful_id=draft-post&contentful_env=master", () => json({ items: [] }), 400, "invalid-link"],
    ["the environment is malformed", VALID.replace("master", ".."), () => json({ items: [] }), 400, "invalid-link"],
    ["the token is refused", VALID, () => json({}, 401), 401, "denied"],
    ["no draft has that slug", VALID, () => json({ items: [], total: 0 }), 404, "not-found"],
    ["the preview API fails", VALID, () => json({}, 500), 503, "unavailable"],
  ])("when %s", (_name, search, preview, status, state) => {
    it(`should answer ${status} with the ${state} state and every preview header`, async () => {
      installPreview(preview);
      const result = await call(search);
      expect(result.init?.status).toBe(status);
      expect(result.data.state).toBe(state);
      const sent = new Headers(result.init?.headers);
      for (const [name, value] of Object.entries(PREVIEW_HEADERS)) expect(sent.get(name)).toBe(value);
    });
  });

  describe("when the loader fails unexpectedly", () => {
    it("should still answer 503 with every preview header", async () => {
      installPreview(() => json({ items: [DRAFT], total: 1 }));
      vi.spyOn(console, "error").mockImplementation(() => {});
      const preview = await import("@/data/lib/blog/preview");
      vi.spyOn(preview, "loadBlogPreview").mockRejectedValueOnce(new TypeError("bug"));
      const result = await call(VALID);
      expect(result.init?.status).toBe(503);
      expect(result.data.state).toBe("unavailable");
      const sent = new Headers(result.init?.headers);
      for (const [name, value] of Object.entries(PREVIEW_HEADERS)) expect(sent.get(name)).toBe(value);
    });
  });

  describe("when the document's headers are built", () => {
    it("should set every preview header over the parent's caching", () => {
      const built = headers({ parentHeaders: new Headers({ "Cache-Control": "public, max-age=300" }), loaderHeaders: new Headers() } as never);
      for (const [name, value] of Object.entries(PREVIEW_HEADERS)) expect(built.get(name)).toBe(value);
    });
  });

  describe("when the page's meta is built", () => {
    it("should keep a draft out of search engines", () => {
      expect(meta({ loaderData: { state: "denied" } } as never)).toContainEqual({ name: "robots", content: "noindex, nofollow" });
    });

    it("should name the draft in the title", () => {
      expect(meta({ loaderData: { state: "ok", post: { title: "Draft Post" } } } as never)).toContainEqual({ title: "Preview: Draft Post | Decentraland" });
    });
  });
});
