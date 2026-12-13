// from: sites@66e95db5: pages/blog/PreviewPage.tsx, features/cms/cms.client.ts (getBlogPostPreview)
// decentraland/sites is Apache-2.0.
// `/blog/preview?contentful_id=&contentful_env=&token=`: a CMS draft read from Contentful's preview
// API with the token the CMS editor put in the link. The token is the only authorization: it is sent
// as a bearer header (never in a URL), never memoized, logged or returned, and every answer carries
// PREVIEW_HEADERS so no shared cache keeps a draft or a refusal.
import type { BlogArticle, BlogCategory, BlogImage } from "@dcl/one-ui";

import type { BaseEnv } from "../catalyst/bases";
import { withDeadline } from "../request-deadline";
import { blogCms, BlogUnavailableError } from "./cms";
import { asCmsList, toCard } from "./normalize";
import { menu } from "./pages";

/** Contentful's preview API and the blog's space, as decentraland/sites. */
export const CONTENTFUL_PREVIEW_URL = "https://preview.contentful.com";
export const CONTENTFUL_SPACE_ID = "ea2ybdmmn1kv";
/** The whole preview loader, the draft and its published references included. */
export const BLOG_PREVIEW_TIMEOUT_MS = 8_000;

/** A draft's answer is for its token holder only: never stored, never indexed, never sent as a referrer. */
export const PREVIEW_HEADERS: Readonly<Record<string, string>> = {
  "Cache-Control": "private, no-store",
  "Referrer-Policy": "no-referrer",
  "X-Robots-Tag": "noindex, nofollow",
};

// The environment and the token reach the upstream URL's path and header: only the characters Contentful uses
// for them, so nothing in the link can change which host or path is asked.
// The post's slug only goes into the query string (`fields.id`), where any character is safe: it is held to a
// length and kept free of control characters, as any slug the CMS stores may be asked for.
const SLUG = /^[^\u0000-\u001f\u007f]{1,200}$/;
// `.` and `..` alone are path steps, not names: they would move the request off the environment.
const ENVIRONMENT = /^(?!\.{1,2}$)[A-Za-z0-9_.-]{1,64}$/;
const TOKEN = /^[A-Za-z0-9_-]{16,256}$/;

export type BlogPreviewParams = { id: string; env: string; token: string };

/** The link's three parameters, or null when one is missing or malformed. */
export function parsePreviewParams(search: URLSearchParams): BlogPreviewParams | null {
  const id = search.get("contentful_id") ?? "";
  const env = search.get("contentful_env") ?? "";
  const token = search.get("token") ?? "";
  if (!SLUG.test(id) || !ENVIRONMENT.test(env) || !TOKEN.test(token)) return null;
  return { id, env, token };
}

export type BlogPreviewFailure = "invalid-link" | "denied" | "not-found" | "unavailable";

export type BlogPreviewData = {
  state: "ok";
  post: BlogArticle;
  /** The draft's raw `publishedDate`, or "" when it has none yet. */
  publishedDate: string;
  categories: BlogCategory[];
};

export type BlogPreviewPayload = BlogPreviewData | { state: BlogPreviewFailure };

export type BlogPreviewOutcome = { status: 200 | 400 | 401 | 404 | 503; payload: BlogPreviewPayload };

const fail = (status: BlogPreviewOutcome["status"], state: BlogPreviewFailure): BlogPreviewOutcome => ({ status, payload: { state } });

class PreviewDenied extends Error {}

/** The draft entry with that slug, null when the preview API has none; PreviewDenied when the token is refused. */
async function readDraft({ id, env, token }: BlogPreviewParams, signal: AbortSignal) {
  const url = new URL(`${CONTENTFUL_PREVIEW_URL}/spaces/${CONTENTFUL_SPACE_ID}/environments/${encodeURIComponent(env)}/entries`);
  url.searchParams.set("content_type", "blog_post");
  url.searchParams.set("fields.id", id);
  url.searchParams.set("limit", "1");
  let response: Response;
  try {
    response = await fetch(url, { signal, cache: "no-store", headers: { accept: "application/json", authorization: `Bearer ${token}` } });
  } catch (cause) {
    throw new BlogUnavailableError({ cause });
  }
  if (!response.ok) {
    await response.body?.cancel().catch(() => {});
    // 401: a wrong or expired token; 403: one without access to this space; 404: an unknown environment.
    if (response.status === 401 || response.status === 403) throw new PreviewDenied();
    if (response.status === 404) return null;
    throw new BlogUnavailableError({ cause: response.status });
  }
  let body: unknown;
  try {
    body = await response.json();
  } catch (cause) {
    throw new BlogUnavailableError({ cause });
  }
  const list = asCmsList(body);
  if (!list) throw new BlogUnavailableError({ cause: "unexpected list shape" });
  return list.items.find((item) => item.fields?.id === id) ?? null;
}

/**
 * The draft as the article view renders a post: its category, author and pictures from the published
 * CMS (BLOG_CMS_URL), as decentraland/sites resolved them; a reference that only exists as a draft
 * shows as the post's fallbacks.
 */
export async function loadBlogPreview(request: Request, env?: BaseEnv): Promise<BlogPreviewOutcome> {
  const params = parsePreviewParams(new URL(request.url).searchParams);
  if (!params) return fail(400, "invalid-link");
  try {
    return await withDeadline(async (signal) => {
      const cms = blogCms(env);
      const entry = await readDraft(params, signal);
      if (!entry) return fail(404, "not-found");
      const [found, categories] = await Promise.all([cms.resolve(entry), cms.categories()]);
      if (!found) return fail(404, "not-found");
      const assets: Record<string, BlogImage> = {};
      for (const [assetId, image] of found.assets) if (image) assets[assetId] = image;
      return {
        status: 200,
        payload: {
          state: "ok",
          post: { ...toCard(found.post), body: found.post.body, assets },
          publishedDate: found.post.publishedDate,
          categories: menu(categories),
        },
      } satisfies BlogPreviewOutcome;
    }, BLOG_PREVIEW_TIMEOUT_MS, request.signal);
  } catch (error) {
    request.signal.throwIfAborted();
    if (error instanceof PreviewDenied) return fail(401, "denied");
    if (error instanceof BlogUnavailableError || (error instanceof DOMException && error.name === "TimeoutError")) return fail(503, "unavailable");
    throw error;
  }
}
