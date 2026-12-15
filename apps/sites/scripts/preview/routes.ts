// Where a preview sends a path: a client file, the node behind it, or the site's own routes.
export type RouteTable = {
  backend: string;
  files: string[];
  // Client files copied from public/ under their own names, which can change without a new name.
  copied: string[];
  apiRoutes: string[];
  nodePrefixes: string[];
  playWebEntries: string[];
};

export type Target = "file" | "node" | "site";

// Docs media, which a preview does not carry; the docs text and the page data stay on the site.
const DOCS_MEDIA = /^\/docs\/.+\.(?!md$|json$|data$)[A-Za-z0-9]+$/;

function decoded(pathname: string): string {
  try {
    return decodeURIComponent(pathname);
  } catch {
    return pathname;
  }
}

/** A key that starts with "^" is a regular expression; any other key is a path prefix (node-routes.ts). */
function matcher(key: string): (pathname: string) => boolean {
  if (!key.startsWith("^")) return (pathname) => pathname.startsWith(key);
  const pattern = new RegExp(key);
  return (pathname) => pattern.test(pathname);
}

export function router(table: RouteTable): (pathname: string) => Target {
  const files = new Set(table.files);
  const playWeb = new Set(table.playWebEntries);
  const node = table.nodePrefixes.map(matcher);
  return (pathname) => {
    if (files.has(pathname) || files.has(decoded(pathname))) return "file";
    const [, first, second] = pathname.split("/");
    // The web Explorer build, the avatar preview and the UI gallery are the node's.
    if (first === "play" && second !== undefined && playWeb.has(second)) return "node";
    if (first === "avatar-preview" || first === "ui-gallery") return "node";
    if (pathname.startsWith("/assets/avatar-preview/")) return "node";
    if (DOCS_MEDIA.test(pathname)) return "node";
    if (table.apiRoutes.some((route) => pathname.startsWith(route))) return "site";
    return node.some((matches) => matches(pathname)) ? "node" : "site";
  };
}
