# ADR: The server keeps what an admin puts on a scene's screens

- Status: Proposed
- Date: 2026-12-09

## Context

The Admin Tools let an admin choose what a video screen of a scene shows: a video URL, the place's stream or a Cast. The choice lives in the scene of each client. A client that starts later asks the others for it over the scene's comms, once a second for ten seconds, and takes the answer only from an admin's wallet. Until an answer arrives, the screen shows the URL the scene deployed.

That request has an answer only while an admin's client is running the scene. It has none when the admins have left, and none when the admin's client is a browser tab that is hidden: the browser stops the tab's frames, so its scene does not run. A presenter who shares slides and moves to another tab is that case. The viewers who enter meanwhile see the deployed URL, not the Cast, until the presenter returns to the tab. The Cast's tracks reach them the whole time; what is missing is which source the screen shows.

## Decision

The gatekeeper keeps a copy of each screen's state for the scene's place (`social.scene_screens`, `/scene-screens`).

- `PUT /scene-screens` stores one screen: its entity, source, playing, volume, loop and the panel section that chose a room source. The request is scene signed and the signer must be an owner or admin of the scene, the rule of the other Admin Tools writes. The client of the admin who makes a change sends it, once the change has settled for half a second.
- `GET /scene-screens` returns the screens of the signed scene's deployment to any wallet. A client reads it when the Admin Tools start and applies each screen that no admin message has set since. It reads again after a read with no answer, five times in all.
- A screen's entity number belongs to one deployment. A row is read only by the deployment that wrote it, and the first write of another deployment of the place deletes the old rows.
- The exchange between clients stays as it is. It carries the changes to the clients that are in the scene, the text announcements, and the state of a screen whose write has not reached the server yet.

## Alternatives

- **Ask for longer.** More attempts still need an admin's client that is running the scene.
- **The late client shows the Cast whenever the room has one.** It needs no server state, but it covers only Casts, and it overrides an admin who left a video URL on the screen while a Cast is live.
- **Run a hidden tab's scenes in the web Explorer.** It covers the hidden tab and not the admins who left.
- **Keep the state in the LiveKit room's metadata.** The state would end with the room, as it does today when the last client leaves, but a scene cannot read the metadata, and the room's metadata is a projection of the gatekeeper's tables.

## Consequences

- A screen keeps what an admin set after every client has left: it no longer returns to the deployed URL when the scene empties. A screen left on a Cast or a stream shows nothing while no one streams, until an admin changes it or the scene is deployed again.
- Scenes must be rebuilt with the updated Admin Tools. A deployed scene keeps the exchange between clients alone.
- On a realm whose gatekeeper lacks the route, the read and the writes fail and the Admin Tools behave as before.
- The Unity client runs the same Admin Tools code, so a rebuilt scene reads and writes the server's copy there too.
- Text announcements are not stored.
