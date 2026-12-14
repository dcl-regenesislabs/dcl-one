// The Cloudflare Pages worker of a website preview: the built Sites routes, the client files and the node behind them.
import "./env.mts";
import { createRequestHandler, type ServerBuild } from "react-router";
// @ts-ignore The server build exists only after `pnpm run build`.
import * as built from "../../build/server/index.js";
import data from "./built.mts";
import { previewHandler, type Assets } from "./serve.ts";

const site = createRequestHandler(built as unknown as ServerBuild, "production");
const handle = previewHandler(data, (request) => site(request));

export default {
  fetch: (request: Request, env: { ASSETS: Assets }): Promise<Response> => handle(request, env.ASSETS),
};
