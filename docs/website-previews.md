# Website previews

A pull request that changes the website or the services gets a link to its own copy of the website, connected to dcl.dev ([decision](adr/2026-12-12-website-previews-on-dcl-dev.md)). The link is in a comment the workflow keeps up to date on the pull request, and in its **View deployment** button.

Sign in only with a throwaway wallet. The preview runs the pull request's code, and dcl.dev's data and payments are real.

Only the website is the pull request's: the services and the Explorer are dcl.dev's. A new upload removes the pull request's earlier previews, and closing it removes the rest (`sites-preview-cleanup.yml`).

The workflow runs on `pull_request`, so anyone who can push a branch can change it and read `VERCEL_TOKEN`. A Vercel token reaches its whole team: keep the previews in a team that holds nothing else.

## Enable it

1. Create a Vercel project with no Git connection, no root directory and preview deployments without Vercel authentication, so reviewers open the link without a Vercel account.
2. Set the repository secret `VERCEL_TOKEN`, and `VERCEL_ORG_ID` and `SITES_PREVIEW_VERCEL_PROJECT_ID`, as variables or secrets.
3. Set the repository variable `SITES_PREVIEW_ENABLED` to `true`.

`SITES_PREVIEW_BACKEND` sets another node than `https://dcl.dev`.

## Build one locally

```sh
cd apps/sites
pnpm run build
pnpm exec vite build --config scripts/preview/vite.config.mts
node scripts/preview/assemble.mts build/preview-output
```

`build/preview-output` is the layout `vercel deploy --prebuilt` uploads from `.vercel/output`.
