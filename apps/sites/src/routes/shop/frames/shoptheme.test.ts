// @vitest-environment node
import { readdirSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

// The Shop's stylesheets still read apps/ui3 tokens (atoms/primitives.css names). Sites does not load that sheet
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

const LEGACY = declared(read("apps/ui3/src/atoms/primitives.css"));
const THEME = "apps/sites/src/routes/shop/frames/shoptheme.css";
const theme = read(THEME);
// The Shop's own stylesheets: those still in apps/ui3 and those Sites serves the Shop routes with.
const SHOP_DIRS = ["apps/ui3/src/shop", "apps/sites/src/features/shop", "apps/sites/src/routes/shop"];
const SHOP_CSS = SHOP_DIRS.flatMap((dir) =>
  (readdirSync(`${repo}${dir}`, { recursive: true }) as string[]).map((path) => `${dir}/${path.replace(/\\/g, "/")}`),
).filter((path) => path.endsWith(".css"));
// ui3's Modal, which the Shop's dialogs portal to the body (`.modal__backdrop` in the scope).
const STYLESHEETS = [...SHOP_CSS, "apps/ui3/src/components/modal.css"];

describe("the Shop's legacy token scope", () => {
  it("declares every apps/ui3 token a Shop stylesheet reads without a fallback", () => {
    expect(SHOP_CSS.length).toBeGreaterThan(10);
    const scopes = [declared(theme)];
    const missing = STYLESHEETS.flatMap((path) =>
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
