// @vitest-environment node
import { readdirSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

// The Shop's stylesheets still read names from the shared primitives sheet. Sites does not load that sheet
// and the native Shop mounts in the Explorer's document, so shoptheme.css declares each one inside the Shop scope.
const repo = fileURLToPath(new URL("../../../../../../", import.meta.url));
const read = (path: string) => readFileSync(`${repo}${path}`, "utf8");
const stripComments = (css: string) => css.replace(/\/\*[\s\S]*?\*\//g, " ");
const names = (css: string, pattern: RegExp) => [...stripComments(css).matchAll(pattern)].flatMap((m) => (m[1] ? [m[1]] : []));
const declared = (css: string) => new Set(names(css, /(--[\w-]+)\s*:/g));

/** The names a stylesheet reads with no fallback that belong to `legacy` and none of `scopes` declares. */
function undeclaredLegacyReads(css: string, legacy: Set<string>, scopes: Set<string>[]): string[] {
  const reads = names(css, /var\(\s*(--[\w-]+)\s*\)/g);
  return [...new Set(reads)].filter((name) => legacy.has(name) && !scopes.some((scope) => scope.has(name)));
}

const LEGACY = declared(read("library/ui/apps/sites/primitives.css"));
const THEME = "apps/sites/src/routes/shop/frames/shoptheme.css";
const theme = read(THEME);
// Include shared Shop components and the stylesheets Sites serves for its Shop routes.
const SHOP_DIRS = ["library/ui/apps/shop/preview", "apps/sites/src/features/shop", "apps/sites/src/routes/shop"];
const SHOP_CSS = SHOP_DIRS.flatMap((dir) =>
  (readdirSync(`${repo}${dir}`, { recursive: true }) as string[]).map((path) => `${dir}/${path.replace(/\\/g, "/")}`),
).filter((path) => path.endsWith(".css"));

describe("the Shop's legacy token scope", () => {
  it("declares every legacy token a Shop stylesheet reads without a fallback", () => {
    expect(SHOP_CSS.length).toBeGreaterThan(10);
    const scopes = [declared(theme)];
    const missing = SHOP_CSS.flatMap((path) =>
      undeclaredLegacyReads(read(path), LEGACY, [...scopes, declared(read(path))]).map((name) => `${path}: ${name}`),
    );
    expect(missing, `Declare the token in ${THEME}'s Shop scope, or read a foundation token`).toEqual([]);
  });

  it("keeps the tokens off :root, so they end with the Shop", () => {
    expect(stripComments(theme)).not.toMatch(/(^|[\s,}]):root\b/);
  });
});

describe("undeclaredLegacyReads", () => {
  const legacy = new Set(["--panel", "--text", "--line"]);

  it("reports a legacy name no scope declares", () => {
    expect(undeclaredLegacyReads(".a { background: var(--panel); color: var(--text); }", legacy, [new Set(["--text"])])).toEqual([
      "--panel",
    ]);
  });

  it("ignores a read with a fallback, a name outside the legacy set and comments", () => {
    const css = "/* var(--line) */ .a { border-color: var(--line, #fff); color: var(--dcl-neutrals-snow); }";
    expect(undeclaredLegacyReads(css, legacy, [])).toEqual([]);
  });

  it("reports nothing for an empty stylesheet", () => {
    expect(undeclaredLegacyReads("", legacy, [])).toEqual([]);
  });
});
