# Website previews

A pull request that changes the website or the services gets a link to its own copy of the website, connected to dcl.dev ([decision](adr/2026-12-12-website-previews-on-dcl-dev.md)). The link is in a comment the workflow keeps up to date on the pull request, and in its **View deployment** button.

Sign in only with a throwaway wallet. The preview runs the pull request's code, and dcl.dev's data and payments are real.

Only the website is the pull request's: the services and the Explorer are dcl.dev's. Each pull request is one preview of a Cloudflare Worker, named `pr-<number>`: its address always answers with the newest upload, each upload also keeps an address of its own, and closing the pull request removes them all (`sites-preview-cleanup.yml`). Cloudflare marks previews so search engines leave them out.

The workflow runs on `pull_request`, so anyone who can push a branch can change it and read `CLOUDFLARE_API_TOKEN`. Make it an account API token limited to the preview Worker (**Specified Workers**, **Editor**), so it reaches nothing else in the account.

## Enable it

1. In a Cloudflare account on the Workers Paid plan, create a Worker named `dcl-one-sites-preview` (the Hello World starter is enough) and turn on its **Preview URLs** (**Settings**, **Domains & Routes**). The free plan stops a page's server after 10 ms of processor time, which the website's pages exceed.
2. Create the account API token above and set it as the repository secret `CLOUDFLARE_API_TOKEN`, and `CLOUDFLARE_ACCOUNT_ID` as a variable or a secret.
3. Set the repository variable `SITES_PREVIEW_ENABLED` to `true`.

Turning `SITES_PREVIEW_ENABLED` off stops new previews; closing a pull request still removes its preview, so keep the token until the last one is gone.

The upload job writes the Worker's configuration itself and takes only `worker.js` and `client` from the build, so the pull request's build cannot hand Wrangler a build command to run with the job's tokens.

`SITES_PREVIEW_WORKER` names another Worker, and `SITES_PREVIEW_BACKEND` another node than `https://dcl.dev`. The Worker's own address keeps what was deployed there by hand: previews never change it.

## What a change to the website can break

The preview's server runs on Cloudflare with no disk, no `node_modules` and no code built from text at run time. The website's own code is unchanged for it: the build adjusts the copy it bundles. A change to the website that breaks one of these stops the pull request's preview, not the website.

| Change | What happens | Fix |
| --- | --- | --- |
| The server build imports `node:fs` in another form, or more than once (`apps/sites/src/data/lib/docs/content.server.ts` is the one reader today) | The preview build stops: "The Sites server no longer imports node:fs once" | Update the swap in `scripts/preview/vite.config.mts` and `scripts/preview/docs-fs.mts` |
| The docs reader calls a disk function other than `statSync`, `readFileSync` and `createReadStream` | Docs pages fail in the runtime check | Add the function to `scripts/preview/docs-fs.mts` |
| Server code reads another file from disk | That page fails in a preview; the runtime check sees it only on the pages it opens | Carry the file in `scripts/preview/data.mts` and serve it from memory, or send its path to the node in `scripts/node-routes.ts` |
| A server dependency needs a native module, builds code from text when the page loads, or uses a Node module Cloudflare lacks | The runtime check fails with Cloudflare's error | Leave it out of the worker in `scripts/preview/vite.config.mts`, as `pg-native` is, or replace it |
| A new path the node answers | The preview answers it with the website's "not found" | Add it to `scripts/node-routes.ts` |
| A client file over 25 MiB, over 100,000 client files, or a server bundle over 64 MiB | `scripts/preview/assemble.mts` stops with the limit it met | Shrink it, or serve it from the node |

The runtime check (`scripts/preview/smoke.mts`) opens the home page, a docs page, the docs manifest, one client script and `/about`. A page that depends on something new gets a line there.

## Build one locally

```sh
cd apps/sites
pnpm run build
pnpm exec vite build --config scripts/preview/vite.config.mts
node scripts/preview/assemble.mts build/preview-output
```

`build/preview-output` holds `wrangler.toml`, `worker.js` and `client`: `wrangler dev` runs it there and `wrangler preview --name <name>` uploads it. `node scripts/preview/smoke.mts <address>` checks a running preview.
