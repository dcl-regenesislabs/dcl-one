# Website previews

A pull request that changes the website or the services gets a link to its own copy of the website, connected to dcl.dev ([decision](adr/2026-12-12-website-previews-on-dcl-dev.md)). The link is in a comment the workflow keeps up to date on the pull request, and in its **View deployment** button.

Sign in only with a throwaway wallet. The preview runs the pull request's code, and dcl.dev's data and payments are real.

Only the website is the pull request's: the services and the Explorer are dcl.dev's. Every upload of a pull request answers at one address, a new upload removes the earlier ones, and closing the pull request removes the rest (`sites-preview-cleanup.yml`).

The workflow runs on `pull_request`, so anyone who can push a branch can change it and read `CLOUDFLARE_API_TOKEN`. Give the token the Cloudflare Pages edit permission alone, in an account that holds nothing but the preview project.

## Enable it

1. In a Cloudflare account on the Workers Paid plan, create a Pages project by direct upload, named `dcl-one-sites-preview`, with production branch `main`. The free plan stops a page's server after 10 ms of processor time, which the website's pages exceed.
2. Set the repository secret `CLOUDFLARE_API_TOKEN`, and `CLOUDFLARE_ACCOUNT_ID` as a variable or a secret.
3. Set the repository variable `SITES_PREVIEW_ENABLED` to `true`.

`SITES_PREVIEW_PAGES_PROJECT` names another project, and `SITES_PREVIEW_BACKEND` another node than `https://dcl.dev`.

## Build one locally

```sh
cd apps/sites
pnpm run build
pnpm exec vite build --config scripts/preview/vite.config.mts
node scripts/preview/assemble.mts build/preview-output
```

`build/preview-output` holds `wrangler.toml` and `dist`, the folder `wrangler pages dev` serves and `wrangler pages deploy` uploads when run there. `node scripts/preview/smoke.mts <address>` checks a running preview.
