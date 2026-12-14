import fs from "node:fs";
import { text } from "node:stream/consumers";
import { describe, expect, it, vi } from "vitest";

// built.mts imports the preview build's data, which a unit test does not have.
vi.mock("./built.mts", () => ({ DOCS_DIR: "/preview-docs", default: { docs: {} } }));
const { memoryFs } = await import("./docs-fs.mts");

const DOCS: Record<string, string> = { "/preview-docs/manifest.json": '{"pages":[]}', "/preview-docs/creator/page.md": "# Página" };
const disk = memoryFs(fs, (file) => DOCS[String(file)]);

describe("memoryFs", () => {
  it("reads a docs file from memory as text or bytes", () => {
    expect(disk.readFileSync("/preview-docs/manifest.json", "utf8")).toBe('{"pages":[]}');
    expect(disk.readFileSync("/preview-docs/creator/page.md", { encoding: "utf8" })).toBe("# Página");
    expect(Buffer.isBuffer(disk.readFileSync("/preview-docs/creator/page.md"))).toBe(true);
  });

  it("describes a docs file as a file of its size in bytes", () => {
    const stat = disk.statSync("/preview-docs/creator/page.md");
    expect(stat.isFile()).toBe(true);
    expect(stat.size).toBe(Buffer.byteLength("# Página"));
    expect(stat.mtimeMs).toBe(0);
  });

  it("streams a docs file", async () => {
    expect(await text(disk.createReadStream("/preview-docs/creator/page.md"))).toBe("# Página");
  });

  it("leaves every other path to the host's disk", () => {
    expect(() => disk.statSync("/preview-docs/missing.md")).toThrow(/ENOENT/);
    expect(disk.readFileSync(new URL(import.meta.url), "utf8")).toContain("memoryFs");
    expect(disk.existsSync).toBe(fs.existsSync);
  });
});
