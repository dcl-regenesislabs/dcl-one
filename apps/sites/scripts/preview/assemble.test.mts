import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { describe, expect, it } from "vitest";
import { assemble, COMPATIBILITY_DATE } from "./assemble.mts";
import { previewData } from "./data.mts";

function app(): { dir: string; write: (rel: string, body?: string | Buffer) => void } {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "sites-preview-app-"));
  const write = (rel: string, body: string | Buffer = "x") => {
    fs.mkdirSync(path.dirname(path.join(dir, rel)), { recursive: true });
    fs.writeFileSync(path.join(dir, rel), body);
  };
  write("build/client/assets/app.js");
  write("build/client/favicon.ico");
  write("build/preview-worker/_worker.js", "export default {};");
  return { dir, write };
}

describe("previewData", () => {
  it("lists the client files, the site's /api routes and the docs text without its media", () => {
    const { dir, write } = app();
    write("src/routes/routes/api.site-thing.ts");
    write("content/docs/manifest.json", "{}");
    write("content/docs/creator/page.md", "# Page");
    write("content/docs/creator/image.png");
    const data = previewData(dir, "https://backend.example");
    expect(data.backend).toBe("https://backend.example");
    expect(data.files).toEqual(["/assets/app.js", "/favicon.ico"]);
    expect(data.apiRoutes).toEqual(["/api/site-thing"]);
    expect(data.docs).toEqual({ "creator/page.md": "# Page", "manifest.json": "{}" });
    expect(data.nodePrefixes).toContain("/api/");
  });
});

describe("assemble", () => {
  it("writes the client files, the worker beside them and the Wrangler configuration", () => {
    const { dir } = app();
    const out = path.join(fs.mkdtempSync(path.join(os.tmpdir(), "sites-preview-out-")), "output");
    assemble(dir, out, "a-project");
    expect(fs.readFileSync(path.join(out, "dist/assets/app.js"), "utf8")).toBe("x");
    expect(fs.readFileSync(path.join(out, "dist/_worker.js"), "utf8")).toBe("export default {};");
    const config = fs.readFileSync(path.join(out, "wrangler.toml"), "utf8");
    expect(config).toContain('name = "a-project"');
    expect(config).toContain('pages_build_output_dir = "dist"');
    expect(config).toContain(`compatibility_date = "${COMPATIBILITY_DATE}"`);
    expect(config).toContain('compatibility_flags = ["nodejs_compat"]');
  });

  it("refuses a client file over Cloudflare Pages' size limit", () => {
    const { dir, write } = app();
    write("build/client/assets/video.mp4", Buffer.alloc(25 * 1024 * 1024 + 1));
    expect(() => assemble(dir, path.join(os.tmpdir(), `sites-preview-large-${process.pid}`))).toThrow("assets/video.mp4 is over");
  });
});
