// @vitest-environment node
// Sites' production document states the shared cascade layer order before the first stylesheet its head links. The
// browser orders layers by their first mention, and the bundler decides which chunk a page links first: a page whose
// first linked stylesheet opened dcl.components alone would put the components under the foundations' text styles.
// This builds Sites for production (`react-router build`) and renders a Shop route and a route outside the Shop with the
// server build, as the server sends them, with no network. It checks where the statement is, not the order the chunks
// happen to give, so taking the statement out fails even while they agree.
import { execFile, type PromiseWithChild } from "node:child_process";
import { mkdir, mkdtemp, readFile, readdir, rm } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { stylesheetsOf } from "@/features/test-utils/stylesheets";

const SITES = fileURLToPath(new URL("../..", import.meta.url));
const run = promisify(execFile);

/** The order @dcl/one-ui's stylesheets state, lowest first; it changes with them and the capture page's statement. */
const ORDER = "@layer dcl.reset, dcl.foundations, dcl.components;";

/** Renders each route with the server build and prints, as JSON, its mode and each route's status and head. A request
 * out of the process fails. */
const RENDER = `
import path from "node:path";
import { pathToFileURL } from "node:url";
import { createRequestHandler } from "react-router";
globalThis.fetch = async (url) => { throw new Error("no network in this test: " + url); };
const [out, ...routes] = process.argv.slice(1);
const build = await import(pathToFileURL(path.join(out, "server", "index.js")).href);
const handle = createRequestHandler(build, "production");
const heads = {};
for (const route of routes) {
  const response = await handle(new Request("http://localhost" + route));
  const html = await response.text();
  heads[route] = { status: response.status, head: html.slice(0, html.indexOf("</head>")) };
}
process.stdout.write(JSON.stringify({ mode: process.env.NODE_ENV, heads }));
`;

// The build and one render of each route: well under the 10 minutes of CI's Sites browser step.
const TIMEOUT = 240_000;
// Each child is bounded inside that budget, and killed when it runs over. afterAll also kills one still running (the hook
// ran out first) and waits for it to exit, so nothing writes into the build's directory after afterAll removes it.
const BUILD_TIMEOUT = 200_000;
const RENDER_TIMEOUT = 30_000;
// Both children run as production. Vitest sets NODE_ENV=test, which React Router's CLI keeps, so Vite would build in
// development mode and React would load its development build; src/captures/target.ts forces it for the same reason.
const PRODUCTION = { ...process.env, NODE_ENV: "production" };

let running: PromiseWithChild<unknown> | undefined;
function child(args: string[], env: NodeJS.ProcessEnv, timeout: number) {
  const pending = run(process.execPath, args, { cwd: SITES, env, timeout, killSignal: "SIGKILL", maxBuffer: 64 << 20 });
  running = pending;
  return pending;
}

// The build's own directory, which it empties first: never build/, where `pnpm start` and the saved captures
// (src/captures/run.ts) read. It sits under node_modules, so the server build's imports still resolve.
const CACHE = path.join(SITES, "node_modules", ".cache");
let out: string | undefined;

let rendered: { mode: string; heads: Record<string, { status: number; head: string }> };
beforeAll(async () => {
  await mkdir(CACHE, { recursive: true });
  out = await mkdtemp(path.join(CACHE, "root-layers-"));
  await child([path.join(SITES, "node_modules", "@react-router", "dev", "bin.cjs"), "build"], { ...PRODUCTION, SITES_TEST_BUILD_DIRECTORY: out }, BUILD_TIMEOUT);
  const { stdout } = await child(["--input-type=module", "-e", RENDER, out, "/shop/overview", "/"], PRODUCTION, RENDER_TIMEOUT);
  rendered = JSON.parse(stdout) as typeof rendered;
}, TIMEOUT);

afterAll(async () => {
  running?.child.kill("SIGKILL");
  await running?.catch(() => undefined);
  if (out) await rm(out, { recursive: true, force: true });
}, RENDER_TIMEOUT);

describe("the Sites document head", () => {
  it("should come from a production build rendered in production", async () => {
    expect(rendered.mode).toBe("production");
    // A development build ships React's development JSX runtime to the browser.
    const assets = path.join(out!, "client", "assets");
    const scripts = (await readdir(assets)).filter((name) => name.endsWith(".js"));
    expect(scripts.length).toBeGreaterThan(0);
    for (const name of scripts) expect(await readFile(path.join(assets, name), "utf8"), name).not.toContain("jsxDEV");
  });

  it.each(["/shop/overview", "/"])("should state the shared layer order before the first stylesheet it links on %s", (route) => {
    const { status, head } = rendered.heads[route]!;
    // The page itself, not an error page: the Shop overview and the home render without the network.
    expect(status, route).toBe(200);
    // Each <link>'s attributes in any order (stylesheetsOf), so a stylesheet linked ahead of the statement is never missed.
    const sheets = stylesheetsOf(head);
    // The page links stylesheets of its own, after the statement.
    expect(sheets.filter((sheet) => sheet.inline === undefined).length, route).toBeGreaterThan(0);
    // Exactly the three dcl.* layers in this order: adding a shared layer changes this test, the root's statement,
    // the capture page's and @dcl/one-ui's stylesheets together.
    expect(sheets[0]?.inline, route).toBe(ORDER);
  });
});
