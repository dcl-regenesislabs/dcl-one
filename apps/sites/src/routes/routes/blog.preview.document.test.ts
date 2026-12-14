// @vitest-environment node
import { expect, it } from "vitest";

import { testRequestHandler } from "@/core/lib/server-build.test-helper";
import * as entry from "../entry.server";
import * as root from "../root";
import * as preview from "./blog.preview";

it("keeps draft URLs private when the preview fails during server rendering", async () => {
  const page = {
    ...preview,
    default() {
      throw new Error("Preview render failed");
    },
  };
  const app = testRequestHandler(entry, [
    { id: "root", path: "", module: root },
    { id: "routes/blog.preview", parentId: "root", path: "blog/preview", module: page },
  ]);
  const response = await app(new Request("https://dcl.test/blog/preview?token=example", { headers: { accept: "text/html" } }));
  const html = await response.text();
  expect(response.status).toBe(500);
  expect(response.headers.get("Cache-Control")).toContain("no-store");
  expect(response.headers.get("Referrer-Policy")).toBe("no-referrer");
  expect(response.headers.get("X-Robots-Tag")).toBe("noindex, nofollow");
  expect(html).toContain("The blog is temporarily unavailable");
  expect(html).not.toContain("token=example");
});
