import { data, type HeadersArgs } from "react-router";
import { BlogArticlePage, BlogNotFound, BlogPreviewRefused, BlogRoutingProvider, BlogUnavailable } from "@dcl/one-ui";
import "@dcl/one-ui/foundations/foundations.css";

import SitesLayout from "@/features/components/chrome/SitesLayout";
import { blogRouting } from "@/features/blog/routing";
import { loadBlogPreview, PREVIEW_HEADERS } from "@/data/lib/blog/preview";

import type { Route } from "./+types/blog.preview";

export async function loader({ request }: Route.LoaderArgs) {
  try {
    const { status, payload } = await loadBlogPreview(request);
    return data(payload, { status, headers: PREVIEW_HEADERS });
  } catch (error) {
    request.signal.throwIfAborted();
    console.error("blog preview failed", error instanceof Error ? error.name : typeof error);
    return data({ state: "unavailable" } as const, { status: 503, headers: PREVIEW_HEADERS });
  }
}

/** Every answer, a refusal included, carries the preview headers: no shared cache, index or referrer keeps a draft. */
export function headers({ parentHeaders }: HeadersArgs): Headers {
  const headers = new Headers(parentHeaders);
  for (const [name, value] of Object.entries(PREVIEW_HEADERS)) headers.set(name, value);
  return headers;
}

export function meta({ loaderData }: Route.MetaArgs) {
  const title = loaderData?.state === "ok" ? `Preview: ${loaderData.post.title}` : "Blog preview";
  return [{ title: `${title} | Decentraland` }, { name: "robots", content: "noindex, nofollow" }];
}

// Keep render failures on this route. The root boundary reports the full URL, including the preview token.
export function ErrorBoundary() {
  return <BlogUnavailable />;
}

export default function BlogPreviewRoute({ loaderData }: Route.ComponentProps) {
  return (
    <SitesLayout active="learn">
      <BlogRoutingProvider routing={blogRouting}>
        {loaderData.state === "ok" ? (
          <BlogArticlePage preview post={loaderData.post} categories={loaderData.categories} />
        ) : loaderData.state === "invalid-link" || loaderData.state === "denied" ? (
          <BlogPreviewRefused reason={loaderData.state} />
        ) : loaderData.state === "not-found" ? (
          <BlogNotFound kind="post" />
        ) : (
          <BlogUnavailable />
        )}
      </BlogRoutingProvider>
    </SitesLayout>
  );
}
