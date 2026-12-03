# Shop routing in Sites

## Decision

Sites owns the route modules and the frame for both the web Shop and the native Shop mounted by Explorer. Both hosts render the same page for a given Shop path. The web host supplies the first page's data from its server loader. The native host loads the compiled route module in its memory router, keeps navigation inside its mount and accepts the identity and wallet supplied by Explorer.

The frame adapters in `apps/sites/src/routes/shop/frames` connect the shared navigation, footer and balance views to the host router and session. Shared presentation belongs in `library/ui/apps/shop`. Portable route paths and query cache semantics belong in `library/shop`. The server primes that cache and React subscribes to the same entries when the page hydrates.

The web and native Shop route coordinators live in `apps/sites/src/routes/shop`. Their pages live in `apps/sites/src/features/shop`. Marketplace pages use the same route gate in both hosts, and their account, favorites and selling tests exercise the mounted Sites routes. Components reachable from the Explorer HUD keep their own host wiring.
