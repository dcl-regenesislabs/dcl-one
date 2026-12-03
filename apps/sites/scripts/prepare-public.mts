// Write the generated part of public/: the shared fonts (library/ui) into public/fonts and the nginx
// error pages Sites renders itself (scripts/gen-error-pages.mts) into public/errors. Every other file
// under public/ is tracked. Runs as predev/prebuild and inside the Nix sites package, so neither
// generated folder is committed.
import { execFileSync } from "node:child_process";
import { cpSync, rmSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const fonts = fileURLToPath(new URL("../../../library/ui/apps/sites/assets/fonts", import.meta.url));
const dst = fileURLToPath(new URL("../public", import.meta.url));

rmSync(join(dst, "fonts"), { recursive: true, force: true });
cpSync(fonts, join(dst, "fonts"), { recursive: true });
execFileSync(process.execPath, [fileURLToPath(new URL("./gen-error-pages.mts", import.meta.url))], {
  cwd: fileURLToPath(new URL("..", import.meta.url)),
  stdio: "inherit",
});
