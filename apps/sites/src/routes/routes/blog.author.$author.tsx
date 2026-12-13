import { BlogIndexView } from "@/pages/blog/BlogIndexView";
import { loadBlogAuthor } from "@/data/lib/blog/pages";
import "@dcl/one-ui/foundations/foundations.css";

import type { AgentMarkdownHandle } from "@/data/lib/agent/markdown";
import { publicBase } from "../lib/social-meta";
import { blogHeaders, blogListMeta, blogResponse } from "../lib/blog";

import type { Route } from "./+types/blog.author.$author";

export const handle = { agentMarkdown: "blogIndex" } satisfies AgentMarkdownHandle;

export const headers = blogHeaders;

export function loader({ request, context, params }: Route.LoaderArgs) {
  return blogResponse(request, context, loadBlogAuthor(request, params.author));
}

export function meta({ loaderData, matches }: Route.MetaArgs) {
  return blogListMeta(loaderData, publicBase(matches));
}

export default function BlogAuthorRoute({ loaderData }: Route.ComponentProps) {
  return <BlogIndexView {...loaderData} />;
}
