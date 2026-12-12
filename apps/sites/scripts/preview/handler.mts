// The Vercel function of a website preview: the built Sites routes, while Vercel serves the static files.
import { fileURLToPath } from "node:url";
import { createRequestListener } from "@react-router/node";
import type { ServerBuild } from "react-router";
// @ts-ignore The server build exists only after `pnpm run build`.
import * as built from "../../build/server/index.js";

process.env.DOCS_CONTENT_DIR ??= fileURLToPath(new URL("./content/docs", import.meta.url));

export default createRequestListener({ build: built as unknown as ServerBuild, mode: "production" });
