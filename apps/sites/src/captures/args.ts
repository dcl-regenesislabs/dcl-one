// The Sites capture CLI's arguments (run.ts): library/ui's runner options (captures/options.ts) plus `--kit`, which
// captures the checkout kit's views (kit.tsx) in place of the buy flows.
import { parseCaptureArgs, type CaptureOptions } from "../../../../library/ui/captures/options.ts";

const KIT = "--kit";
const KIT_VIEWS = "shop/kit";

/**
 * The runner's options and the capture page's query. `--kit` may come before, between or after complete options. Every
 * runner option takes one value and refuses one that starts with `--`, so a `--kit` right after an option stands where
 * that option's value belongs: it is left there, for the runner's parser to report the missing value.
 */
export function sitesCaptureArgs(argv: readonly string[], defaultOut: string): { options: CaptureOptions; search: string } {
  const isKit = (arg: string, at: number) => arg === KIT && (at === 0 || !argv[at - 1]!.startsWith("--"));
  const kit = argv.some(isKit);
  const options = parseCaptureArgs(
    argv.filter((arg, at) => !isKit(arg, at)),
    defaultOut,
  );
  const kitViews = options.views.filter((prefix) => prefix === KIT_VIEWS || prefix.startsWith(`${KIT_VIEWS}/`));
  if (!kit && kitViews.length) throw new Error(`${kitViews.join(", ")}: the checkout kit's views are captured with ${KIT}`);
  return { options, search: kit ? "kit" : "" };
}
