// Captures Sites' buy flows: `pnpm exec tsx src/captures/run.ts [--views shop/buy/…] [--viewports …] [--out …]`, with
// the options of library/ui's runner (captures/options.ts), over the Sites target (target.ts). Out: build/captures.
import path from "node:path";
import { fileURLToPath } from "node:url";
import { capture } from "../../../../library/ui/captures/runner.ts";
import { parseCaptureArgs } from "../../../../library/ui/captures/options.ts";
import { sitesTarget } from "./target";

const out = fileURLToPath(new URL("../../build/captures", import.meta.url));
await capture(parseCaptureArgs(process.argv.slice(2), path.resolve(out)), { target: sitesTarget });
