# ADR: Serve mirrored assets on paths of the node's public origin

- Status: Accepted
- Date: 2026-11-18

## Context

An asset URL on a per-bucket subdomain requires a DNS record and a TLS certificate for that hostname on each deployment. The node already serves event posters, parcel and world thumbnails, and map images at paths on its public origin.

## Decision

The Explore API projects recognised mirrored asset URLs onto the full `PUBLIC_URL` base at read time. The configured scheme, port and deployment path prefix carry through to the published URLs. Event posters use `/events-assets-099ac00/poster/` and `/events-assets-099ac00/poster-vertical/`. Parcel thumbnails use `/content/contents/`, world thumbnails use `/worlds-content-server/contents/`, and grid map images use `/api/v1/map.png` or `/api/v2/map.png`. Valid query parameters keep their original order and spelling. The dedicated parcel and estate map URLs used by generated land-event posters remain catalogue values.

Production event jump links on `decentraland.org` use the node's public origin with their original path and query. Rewriting applies when the node has a public domain outside `decentraland.org`. Decentraland domains, IP addresses, single-label hosts and absent public URLs retain the upstream addresses.

For a recognised world thumbnail, Explore reads the catalogue key with a join on the world name after selecting the place page. Both canonical CIDs and legacy lowercase SHA-256 keys follow the worlds content route's validation. Keys for the same raw CIDv1 stay as projected. Canonical world-scene rows already read the catalogue key with their deployment and project it on the worlds content path when a rewrite domain is set.

## Alternatives

A per-bucket hostname preserves the production URL layout but needs additional deployment DNS and certificates. Keeping upstream URLs leaves the deployment's image availability tied to upstream services. Mounted paths reuse the node's existing handlers and public certificate.

## Consequences

The catalogue accepts upstream asset URLs and router-local poster keys. New events store indexed poster keys in router-local form. Reads of local keys and upload responses use the same mounted path under the configured `PUBLIC_URL` in every mode. When `PUBLIC_URL` is unset, they return root-relative paths for same-origin clients. Authoring recognizes the mounted path and retains the existing stored value when a caller echoes the read projection. The root `/poster` and `/poster-vertical` routes continue to serve operators that configure a dedicated `events-assets-099ac00.<domain>` vhost.

Clients can submit the upload response URL as given. A configured listener also accepts its own absolute mounted URLs. The node's existing asset handlers determine whether each asset is available. The path mapping does not copy world thumbnails into storage.

Sites pages that use the Explore API receive this projection. Sites resolves place detail through the Explore API. Creator Hub database reads still carry stored image URLs. The `/places` listing uses the destinations API.
