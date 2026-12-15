// Captures Sites' buy flows, or with `--kit` the checkout kit's views (kit.tsx):
// `pnpm exec tsx src/captures/run.ts [--kit] [--views shop/buy/…] [--viewports …] [--out …]`, with the options of
// library/ui's runner (captures/options.ts), over the Sites target (target.ts). `--kit` may come before, between or after
// the other options (args.ts). Out: build/captures.
import path from "node:path";
import { fileURLToPath } from "node:url";
import { capture } from "../../../../library/ui/captures/runner.ts";
import { sitesCaptureArgs } from "./args";
import { sitesTarget } from "./target";

const out = fileURLToPath(new URL("../../build/captures", import.meta.url));
const { options, search } = sitesCaptureArgs(process.argv.slice(2), path.resolve(out));
await capture(options, { target: sitesTarget, search });
