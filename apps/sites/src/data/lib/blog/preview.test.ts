import { afterEach, describe, expect, it, vi } from "vitest";

import { category, CMS_CATEGORIES, CMS_POSTS, FIRST_POST_BODY, installFakeCms, post, requestedUrls } from "./cms.test-utils";
import type { CmsEntry } from "./normalize";
import { BLOG_PREVIEW_TIMEOUT_MS, CONTENTFUL_PREVIEW_URL, loadBlogPreview, parsePreviewParams, PREVIEW_HEADERS, type BlogPreviewData } from "./preview";

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllEnvs();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

const TOKEN = "example-preview-token-0000";
const DRAFT = post({ id: "d1", slug: "draft-post", title: "Draft Post", category: "cat-platform", author: "author-jane", image: "hero-1", date: "2026-12-01T10:00:00Z", body: FIRST_POST_BODY });

const link = (params: Record<string, string>) =>
  new Request(`https://sites.test/blog/preview?${new URLSearchParams(params)}`);
const valid = (extra: Record<string, string> = {}) => link({ contentful_id: "draft-post", contentful_env: "master", token: TOKEN, ...extra });

const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
const isPreview = (url: URL) => url.origin === CONTENTFUL_PREVIEW_URL;

/** The fake cms-server plus a fake preview API answering `preview(url, init)`. */
function installPreview(preview: (url: URL, init?: RequestInit) => Response | Promise<Response>, categories?: () => CmsEntry[]) {
  let lastInit: RequestInit | undefined;
  const fetchMock = installFakeCms(undefined, {
    fail: (url) => (isPreview(url) ? (undefined as never) : undefined),
    ...(categories ? { categories } : {}),
  });
  const cms = fetchMock.getMockImplementation()!;
  fetchMock.mockImplementation(async (input, init) => {
    const url = new URL(typeof input === "string" ? input : input instanceof URL ? input.href : input.url);
    if (!isPreview(url)) return cms(input, init);
    lastInit = init;
    return preview(url, init);
  });
  return { fetchMock, init: () => lastInit };
}

const draftList = (items: CmsEntry[] = [DRAFT]) => () => json({ items, total: items.length });

describe("parsePreviewParams", () => {
  it("should read the three parameters", () => {
    expect(parsePreviewParams(new URL(valid().url).searchParams)).toEqual({ id: "draft-post", env: "master", token: TOKEN });
  });

  it.each([
    ["no token", { token: "" }],
    ["a short token", { token: "short" }],
    ["a token with a separator", { token: `${TOKEN}&x=1` }],
    ["no id", { contentful_id: "" }],
    ["an id too long", { contentful_id: "a".repeat(201) }],
    ["an id with a control character", { contentful_id: "a\u0000b" }],
    ["no environment", { contentful_env: "" }],
    ["an environment that climbs the path", { contentful_env: "../../spaces/other" }],
    ["an environment that is a parent step", { contentful_env: ".." }],
    ["an environment that is a current step", { contentful_env: "." }],
  ])("should refuse %s", (_name, extra) => {
    expect(parsePreviewParams(new URL(valid(extra).url).searchParams)).toBeNull();
  });

  it.each(["post.with.dots", "a/b", "año-2026"])("should accept the slug %s, which only goes into the query string", (id) => {
    expect(parsePreviewParams(new URL(valid({ contentful_id: id }).url).searchParams)?.id).toBe(id);
  });

  it("should keep an environment name that only contains dots", () => {
    expect(parsePreviewParams(new URL(valid({ contentful_env: "release.2026" }).url).searchParams)?.env).toBe("release.2026");
  });
});

describe("loadBlogPreview", () => {
  describe("when the link is missing a parameter", () => {
    it("should answer 400 without asking the preview API", async () => {
      const { fetchMock } = installPreview(draftList());
      const outcome = await loadBlogPreview(link({ contentful_id: "draft-post", contentful_env: "master" }));
      expect(outcome).toEqual({ status: 400, payload: { state: "invalid-link" } });
      expect(requestedUrls(fetchMock).some((u) => u.startsWith(CONTENTFUL_PREVIEW_URL))).toBe(false);
    });
  });

  describe("when the token is valid and the draft exists", () => {
    it("should answer the draft with its published category, author and pictures", async () => {
      installPreview(draftList());
      const outcome = await loadBlogPreview(valid());
      expect(outcome.status).toBe(200);
      const data = outcome.payload as BlogPreviewData;
      expect(data.post).toMatchObject({ slug: "draft-post", title: "Draft Post", category: { slug: "platform" }, author: { slug: "jane-doe" } });
      expect(data.post.image?.url).toBe("https://images.example/hero-1.png");
      expect(Object.keys(data.post.assets)).toEqual(["body-image"]);
      expect(data.publishedDate).toBe("2026-12-01T10:00:00Z");
      expect(data.categories.map((c) => c.slug)).toEqual(["platform", "announcements"]);
    });

    it("should reload the categories once when the draft names one created after the last read", async () => {
      let categories = CMS_CATEGORIES;
      let draft = DRAFT;
      installPreview(() => json({ items: [draft], total: 1 }), () => categories);
      await loadBlogPreview(valid());
      // The CMS gains a category and the draft moves to it, while the memoized list still lacks it.
      categories = [...CMS_CATEGORIES, category("cat-fresh", "fresh", "Fresh")];
      draft = post({ id: "d1", slug: "draft-post", title: "Draft Post", category: "cat-fresh", date: "2026-12-01T10:00:00Z" });
      const data = (await loadBlogPreview(valid())).payload as BlogPreviewData;
      expect(data.post.category).toMatchObject({ slug: "fresh" });
    });

    it("should send the token as a bearer header and never in the URL", async () => {
      const { fetchMock, init } = installPreview(draftList());
      await loadBlogPreview(valid());
      const asked = requestedUrls(fetchMock).find((u) => u.startsWith(CONTENTFUL_PREVIEW_URL))!;
      expect(asked).toBe(`${CONTENTFUL_PREVIEW_URL}/spaces/ea2ybdmmn1kv/environments/master/entries?content_type=blog_post&fields.id=draft-post&limit=1`);
      expect(new Headers(init()?.headers).get("authorization")).toBe(`Bearer ${TOKEN}`);
      expect(init()?.cache).toBe("no-store");
    });

    it("should not return the token in the payload", async () => {
      installPreview(draftList());
      expect(JSON.stringify(await loadBlogPreview(valid()))).not.toContain(TOKEN);
    });

    it("should ask the preview API again on every request", async () => {
      const { fetchMock } = installPreview(draftList());
      await loadBlogPreview(valid());
      await loadBlogPreview(valid({ token: "another-example-token-11" }));
      expect(requestedUrls(fetchMock).filter((u) => u.startsWith(CONTENTFUL_PREVIEW_URL))).toHaveLength(2);
    });
  });

  describe.each([
    ["rejects the token (wrong or expired)", 401],
    ["refuses the token for this space", 403],
  ])("when the preview API %s", (_name, status) => {
    it("should answer 401", async () => {
      installPreview(() => json({ sys: { id: "AccessTokenInvalid" } }, status));
      expect(await loadBlogPreview(valid())).toEqual({ status: 401, payload: { state: "denied" } });
    });
  });

  describe.each([
    ["has no draft with that id", draftList([])],
    ["answers another entry", draftList([CMS_POSTS[0]])],
    ["does not know the environment", () => json({ sys: { id: "NotFound" } }, 404)],
    ["answers a draft without a title", draftList([post({ id: "d2", slug: "draft-post", title: "", category: "cat-platform", date: "" })])],
  ])("when the preview API %s", (_name, answer) => {
    it("should answer 404", async () => {
      installPreview(answer);
      expect(await loadBlogPreview(valid())).toEqual({ status: 404, payload: { state: "not-found" } });
    });
  });

  describe.each([
    ["fails", () => new Response("down", { status: 502 })],
    ["answers something that is not JSON", () => new Response("<html></html>", { status: 200 })],
    ["answers JSON that is not a list", () => json({ message: "hi" })],
    ["cannot be reached", () => Promise.reject(new TypeError("fetch failed"))],
  ])("when the preview API %s", (_name, answer) => {
    it("should answer 503", async () => {
      installPreview(answer);
      expect(await loadBlogPreview(valid())).toEqual({ status: 503, payload: { state: "unavailable" } });
    });
  });

  describe("when the published CMS is not configured", () => {
    it("should answer 503", async () => {
      installPreview(draftList());
      vi.stubEnv("BLOG_CMS_URL", "");
      expect(await loadBlogPreview(valid())).toEqual({ status: 503, payload: { state: "unavailable" } });
    });
  });

  describe("when the preview API does not answer in time", () => {
    it("should answer 503 at the deadline", async () => {
      vi.useFakeTimers();
      installPreview((_url, init) => new Promise((_resolve, reject) => init?.signal?.addEventListener("abort", () => reject(init.signal!.reason))));
      const pending = loadBlogPreview(valid());
      await vi.advanceTimersByTimeAsync(BLOG_PREVIEW_TIMEOUT_MS);
      expect(await pending).toEqual({ status: 503, payload: { state: "unavailable" } });
    });
  });
});

describe("PREVIEW_HEADERS", () => {
  it("should keep every preview answer out of shared caches, search engines and referrers", () => {
    expect(PREVIEW_HEADERS).toEqual({ "Cache-Control": "private, no-store", "Referrer-Policy": "no-referrer", "X-Robots-Tag": "noindex, nofollow" });
  });
});
