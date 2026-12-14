// Checks a running website preview: a page, the docs, a client file and a path of the node.
// Usage: node scripts/preview/smoke.mts <preview url>; it waits up to two minutes for the preview to answer.
const base = (process.argv[2] ?? "").replace(/\/$/, "");
if (!base) {
  console.error("Usage: node scripts/preview/smoke.mts <preview url>");
  process.exit(1);
}

async function ready(): Promise<void> {
  for (let attempt = 0; attempt < 60; attempt++) {
    try {
      await fetch(`${base}/favicon.ico`, { signal: AbortSignal.timeout(5000) });
      return;
    } catch {
      await new Promise((resolve) => setTimeout(resolve, 2000));
    }
  }
  throw new Error(`${base} did not answer`);
}

async function get(path: string, type: string): Promise<{ body: string; response: Response }> {
  const response = await fetch(`${base}${path}`, { redirect: "manual", signal: AbortSignal.timeout(60_000) });
  const body = await response.text();
  if (response.status !== 200) throw new Error(`${path}: ${response.status} ${body.slice(0, 300)}`);
  if (!response.headers.get("content-type")?.includes(type)) throw new Error(`${path}: ${response.headers.get("content-type")}, not ${type}`);
  console.log(`200 ${path}`);
  return { body, response };
}

await ready();
const home = await get("/", "text/html");
await get("/docs/", "text/html");
await get("/docs/manifest.json", "application/json");
const script = /\/assets\/[^"']+\.js/.exec(home.body)?.[0];
if (!script) throw new Error("The home page names no client script");
const file = await get(script, "javascript");
if (!file.response.headers.get("cache-control")?.includes("immutable")) throw new Error(`${script} is not immutable`);
await get("/about", "application/json");
