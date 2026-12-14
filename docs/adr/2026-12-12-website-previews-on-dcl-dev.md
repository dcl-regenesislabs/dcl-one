# Website previews run against dcl.dev

Status: Accepted

Date: 2026-12-12

A pull request from a branch of this repository that changes the website (`apps/sites`, `library/` outside the Explorer HUD and `library/explorer-core`) or the services (`services/`, `schemas/`) gets its own copy of the website on Vercel. The workflow is `.github/workflows/sites-preview.yml`. A pull request that changes only the Explorer gets the Explorer preview alone, as before.

The preview carries the website only. Its server and every request the browser sends to the node go to dcl.dev: the same paths the development server forwards (`apps/sites/scripts/node-routes.ts`), plus the web Explorer build under `/play/` and the docs media, which a preview does not carry. The preview therefore shows the website of the pull request with the data and services dcl.dev runs. A change to the services is shown with the services dcl.dev runs, not the ones in the pull request.

## How it is built

The build job runs the pull request's code without any secret: it builds the website, bundles its server into one file (`apps/sites/scripts/preview/vite.config.mts`) and writes Vercel's prebuilt layout (`apps/sites/scripts/preview/assemble.mts`): the client files, one function holding the server and the docs text, and the routes. The deploy job holds the Vercel token, runs none of the pull request's build scripts or dependencies and uploads that layout. A GitHub deployment in the `website-preview` environment links the preview on the pull request. Closing the pull request removes its previews from Vercel.

## Limits

- Writes reach dcl.dev's shared data, and dcl.dev settles on Ethereum mainnet and Polygon: a purchase in a preview spends real MANA.
- Vercel does not forward WebSockets, so `/rpc` and `/social-rpc` do not connect from a preview.
- The blog needs `BLOG_CMS_URL`, which a preview does not set.
- Pull requests from forks get no preview.

## Not chosen

A copy of the node, its database and the website for each pull request ([#4465](https://github.com/decentraland/dcl-one/pull/4465)) shows service changes, at a fixed monthly cost and a few dollars a day for each preview. It is kept for previews with their own data.
