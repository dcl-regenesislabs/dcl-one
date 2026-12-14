# ADR: Scenes follow the stream and Cast through `@dcl/sdk/cast`

- Status: Accepted
- Date: 2026-11-20

## Context

A scene that shows a stream or a Cast presentation reads the room's tracks, the video player state, the presentation's topic messages, the presenters and the stream key. The Admin Toolkit had its own polling, fetch wrappers, presentation detector and stored copies of the key state. Its open panel did not follow a key that was revoked, replaced or expired, and each scene that wanted the same data wrote the same code again.

## Decision

The SDK has one module for this, `@dcl/sdk/cast`.

- The state is one value, changed only by a pure reducer. Signed fetches, runtime reads, topic packets, the player source and the timer are data that the reducer returns; a thin runtime runs them.
- The role of the handle decides what a scene can send: a viewer nothing, an admin the Cast commands, the owner the stream key commands too. The server still decides what the wallet may do, and a refusal arrives as a typed error that says if and when to retry. The handle never sends unsolicited writes on behalf of a scene (promoting a wallet to presenter is an explicit command).
- Slide state is accepted only from packets whose sender matches the active presentation track's exact `presentation-bot:` identity, rejecting packets from room wallets and other participants. Because `POST /cast/presentation-bot-token` mints a `presentation-bot:` identity to any holder of the scene's active streaming key (which already grants publishing authority to the room), anyone with that key can publish as a presentation bot; ordinary room wallets cannot forge slide state.
- Each connection has a budget: the room's tracks once a second and the slide packets four times a second (both local to the Explorer), each server read at most once a minute, one write at a time, and backoff after a failure.

## Consequences

The module is a new public surface of `@dcl/sdk` and ships with an SDK release. A package that imports it, the asset pack included, builds only with an SDK that has it. The Admin Toolkit in `@dcl/asset-packs` reads one handle of this module, which replaces its local polling and presentation detector; the pack declares `@dcl/sdk` as an optional peer, so a package that uses only the pack's definitions and catalog needs no SDK. The scene CLI serves the module from the SDK chunk of a scene that installs an SDK with it. The SDK that the scene CLI vendors does not have the module yet, so its vendored smart-item chunk holds the asset pack from before this change. The presenter's camera for viewers on the web Explorer is not part of this module yet.
