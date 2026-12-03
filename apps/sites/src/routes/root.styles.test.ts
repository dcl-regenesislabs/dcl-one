// @vitest-environment node
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const read = (path: string) => readFileSync(fileURLToPath(new URL(path, import.meta.url)), "utf8");
const root = read("./root.tsx");
const stylesheets = [...root.matchAll(/^import "([^"]+\.css)";$/gm)].map((m) => m[1]);

describe("the Sites document's stylesheets", () => {
  it("loads Inter and its base rules itself, not apps/ui3's global primitives sheet", () => {
    expect(stylesheets).toContain("@dcl/one-ui/apps/sites/inter.css");
    expect(stylesheets).toContain("./app.css");
    expect(stylesheets.filter((path) => path.includes("primitives"))).toEqual([]);
  });

  it("keeps the dark color scheme and the page's face in its base rules", () => {
    const app = read("./app.css");
    expect(app).toMatch(/:root\s*\{\s*color-scheme:\s*dark;/);
    expect(app).toMatch(/font-family:\s*Inter, system-ui, sans-serif;/);
  });
});
