# Website previews run against dcl.dev

Status: Accepted

Date: 2026-12-12

A pull request from a branch of this repository that changes the website (`apps/sites`, `library/` outside the Explorer HUD and `library/explorer-core`) or the services (`services/`, `schemas/`) gets its own copy of the website on a Cloudflare Worker. The workflow is `.github/workflows/sites-preview.yml`. A pull request that changes only the Explorer gets the Explorer preview alone, as before.

The preview carries the website only. Its server and every request the browser sends to the node go to dcl.dev: the same paths the development server forwards (`apps/sites/scripts/node-routes.ts`), plus the web Explorer build under `/play/` and the docs media, which a preview does not carry. The preview therefore shows the website of the pull request with the data and services dcl.dev runs. A change to the services is shown with the services dcl.dev runs, not the ones in the pull request.

## How it is built

The build job runs the pull request's code without any secret: it builds the website, bundles its server, the docs text and the routes into one worker (`apps/sites/scripts/preview/vite.config.mts`), writes the folder Wrangler uploads (`apps/sites/scripts/preview/assemble.mts`: the client files, that worker and its configuration) and runs it in Cloudflare's runtime (`apps/sites/scripts/preview/smoke.mts`). The deploy job holds the Cloudflare token, runs none of the pull request's build scripts or dependencies and uploads that folder as the Worker's preview `pr-<number>`, so a pull request keeps one address. The token is limited to that one Worker. A GitHub deployment in the `website-preview` environment links the preview on the pull request. Closing the pull request removes its preview from the Worker.

The worker has no disk: the docs text travels inside it and the server reads it through `apps/sites/scripts/preview/docs-fs.mts`.

## Limits

- Writes reach dcl.dev's shared data, and dcl.dev settles on Ethereum mainnet and Polygon: a purchase in a preview spends real MANA.
- The server of a page needs the Workers Paid plan: the free plan allows 10 ms of processor time for each request.
- The blog needs `BLOG_CMS_URL`, which a preview does not set.
- Pull requests from forks get no preview.

## Not chosen

A copy of the node, its database and the website for each pull request ([#4465](https://github.com/decentraland/dcl-one/pull/4465)) shows service changes, at a fixed monthly cost and a few dollars a day for each preview. It is kept for previews with their own data.

Cloudflare Pages runs the same worker, but its token reaches every Pages project of the account. A Worker's token can be limited to that Worker.
