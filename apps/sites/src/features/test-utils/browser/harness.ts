// The *.browser.test files drive Chrome or Chromium over the DevTools protocol, on a page that Vite serves from an
// entry beside the test: jsdom has no top layer, no focus return and no input that reaches the browser as input.
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { createServer, loadConfigFromFile, type ViteDevServer } from "vite";
import { findBrowser, openSession } from "../../../../../../library/ui/figma/review/scripts/capture-browser.mjs";

export type Point = { x: number; y: number };

export const BROWSERS = [
  process.env.BROWSER_PATH,
  process.env.CHROME_PATH,
  "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  "/opt/homebrew/bin/chromium",
  "/usr/bin/google-chrome",
  "/usr/bin/chromium",
  "/usr/bin/chromium-browser",
  "/run/current-system/sw/bin/chromium",
];
type PageOptions = {
  /** The folder Vite serves the entry from: Sites unless another package runs the test. */
  root?: string;
  /** The Vitest config whose aliases `aliases` applies: Sites' unless `root` names another package. */
  config?: string;
  /** Resolve the aliases of `config` (@shop and the like), as that Vitest config does. */
  aliases?: boolean;
  /** One copy of these packages, also for code under library/, which has no node_modules. */
  dedupe?: string[];
  /** Bundled before the page loads: a dependency found on the first load would reload the page under the test. */
  prebundle?: string[];
};

/**
 * The page of `entry` (a path under `root`, such as `/src/features/shop/discovery/components/assetCard.browser.tsx` in Sites) in a 1024x768
 * browser window. Give `open` to beforeAll and `close` to afterAll.
 */
export function browserPage(
  entry: string,
  {
    root = fileURLToPath(new URL("../../../..", import.meta.url)),
    config = fileURLToPath(new URL("../../../../vitest.config.ts", import.meta.url)),
    aliases = false,
    dedupe = [],
    prebundle = [],
  }: PageOptions = {},
) {
  let cacheDir: string | undefined;
  let server: ViteDevServer | undefined;
  let session: Awaited<ReturnType<typeof openSession>> | undefined;

  async function evaluate<T>(expression: string): Promise<T> {
    const result = (await session!.send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true })) as {
      result: { value: T };
      exceptionDetails?: { text: string; exception?: { description?: string } };
    };
    if (result.exceptionDetails) throw new Error(result.exceptionDetails.exception?.description ?? result.exceptionDetails.text);
    return result.result.value;
  }

  return {
    evaluate,
    get runtimeErrors() {
      return session!.runtimeErrors;
    },
    send: (method: string, params?: Record<string, unknown>) => session!.send(method, params),
    load: () => session!.navigate(server!.resolvedUrls!.local[0]!),
    /** Waits until the expression is true in the page, then for two more frames. */
    until: (expression: string) => evaluate(
      `(async()=>{for(let n=0;n<100&&!(${expression});n++)await new Promise(r=>setTimeout(r,50));if(!(${expression}))throw new Error(${JSON.stringify(expression)});` +
      `for(let n=0;n<2;n++)await new Promise(r=>requestAnimationFrame(r))})()`,
    ),
    center: (selector: string) => evaluate<Point>(
      `(()=>{const r=document.querySelector(${JSON.stringify(selector)}).getBoundingClientRect();return {x:r.x+r.width/2,y:r.y+r.height/2}})()`,
    ),
    async press(point: Point) {
      await session!.send("Input.dispatchMouseEvent", { type: "mouseMoved", ...point });
      await session!.send("Input.dispatchMouseEvent", { type: "mousePressed", button: "left", clickCount: 1, ...point });
      await session!.send("Input.dispatchMouseEvent", { type: "mouseReleased", button: "left", clickCount: 1, ...point });
    },
    async open() {
      const host = aliases
        ? await loadConfigFromFile({ command: "serve", mode: "development" }, config)
        : null;
      // Each fixture starts a Vite server and can prebundle a different dependency set.
      cacheDir = await mkdtemp(join(tmpdir(), "sites-browser-vite-"));
      server = await createServer({
        cacheDir,
        configFile: false,
        root,
        appType: "custom",
        logLevel: "error",
        resolve: { alias: host?.config.resolve?.alias, dedupe: ["react", "react-dom", ...dedupe] },
        optimizeDeps: { noDiscovery: true, include: ["react", "react-dom", "react-dom/client", "react/jsx-dev-runtime", ...prebundle] },
        server: { host: "127.0.0.1", port: 0, fs: host?.config.server?.fs },
      });
      server.middlewares.use(async (request, response, next) => {
        if (request.url !== "/") return next();
        response.setHeader("Content-Type", "text/html");
        response.end(await server!.transformIndexHtml("/", `<!doctype html><div id="root"></div><script type="module" src="${entry}"></script>`));
      });
      await server.listen();
      session = await openSession(await findBrowser());
      await session.send("Emulation.setDeviceMetricsOverride", { width: 1024, height: 768, deviceScaleFactor: 1, mobile: false });
    },
    async close() {
      try {
        await session?.close();
      } finally {
        try {
          await server?.close();
        } finally {
          if (cacheDir) await rm(cacheDir, { recursive: true, force: true });
        }
      }
    },
  };
}
