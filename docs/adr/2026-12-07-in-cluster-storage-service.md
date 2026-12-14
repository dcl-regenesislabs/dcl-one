# ADR: Hosted scene servers reach world storage inside the cluster

- Status: Accepted
- Date: 2026-12-07

## Context

Hosted scenes run one per pod, each a headless engine with the scene runtime beside it. Scenes
reach world storage only through the engine (`restricted_actions::scene_storage`):
`~system/SceneStorage`, and on a server a compatibility path for scenes built before it, which
sends their signed fetches to the two hardcoded storage hosts to the configured storage service
instead. The engine signs each request with the scene's storage delegation and sends it with the
client it also sends Credits requests with, built on the scene client's base
(`rendering/bevy-explorer/docs/guidelines/security.md`, "Scene storage"). The storage service
needs an address of its own.

Today world storage is served under a path of the node's public host. A public storage host
would need its own DNS name and certificate, and the gateway's per-client rate limits would see
every scene pod's requests through the same public address. The hop from the load balancer to
the gateway, and from the gateway to the API process, is already plain HTTP inside the cluster
network.

## Decision

Hosted scene servers reach world storage through an internal gateway that serves storage only,
over plain HTTP inside the cluster network. The multiplayer controller gives each scene engine
that gateway's service name as its storage service,
`http://<name>.<namespace>.svc.cluster.local[:port]`.

The engine and the controller accept an http storage service only in that exact form: name and
namespace each one lowercase RFC 1123 label, an optional port from 1 to 65535, and no path,
credentials, query, fragment, IP literal, trailing dot or short name
(`scene_storage::storage_base` in the engine, `services/catalyst/multiplayer/src/config.rs` in
the controller). The engine applies the rule to the URL it parses from `--storage`, so another
spelling of one such origin (case, a zero-padded or default port) is that origin. A server with
any other http storage value runs, answers each of its scenes' storage requests as unavailable
and warns of it once: there is no startup exit. An https storage service is accepted as before.

The engine sends a request for an in-cluster service with a client built from the scene client's
base with the private network allowed (`common::scene_http::scene_client_builder(true)`: user
agent, TLS, no proxy, connect timeout, its resolver refusing link-local and metadata addresses)
and the same settings as its client for https storage and Credits (redirects off, timeout,
response cap). There is no resolver of its own: the host comes only from the operator's
`--storage`, and only that exact in-cluster URL reaches this client. Credits requests and https
storage keep the public-only client. The scene runtime gets no in-cluster client: scene fetches,
signed fetches and WebSockets keep their own address policy, and the storage service's value
does not change it.

This builds on the engine-side storage call of
[#3591](https://github.com/decentraland/dcl-one/pull/3591).

## Consequences

- The storage delegation goes over plain HTTP only inside the cluster network, and only to the
  configured in-cluster service. The hops from the load balancer onward are already plain HTTP
  there, the internal service needs no public host or certificate, and the gateway applies its
  storage limits per pod instead of per shared public address.
- Deployment requirements, which the engine does not check:
  - The internal gateway runs in its scene-storage mode (`GATEWAY_MODE=scene-storage`, rendered
    by `infra/gateway/gateway.py`), added by
    [#3724](https://github.com/decentraland/dcl-one/pull/3724): it serves only the storage paths
    the engine sends (`/values`, `/players`, `/env`), forwards them to the API process, and
    answers 404 to everything else. #3724 merges before or together with this change.
  - The scene pods' network policy allows egress to that gateway's pods on its storage port
    alone, beside the egress the pods already have, so the engine's storage client reaches
    nothing else inside the cluster
    ([decentraland/dcl-one-infra#158](https://github.com/decentraland/dcl-one-infra/pull/158)).
