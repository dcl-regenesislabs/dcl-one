# Reserve World capacity when issuing player tokens

Status: proposed

## Context

Several Catalyst processes can observe the same vacant place before a player
connects to LiveKit. World players can request tokens through the World comms
routes, their legacy adapter alias, or the scene adapter.

## Decision

After checking access, the gatekeeper serializes player grants in PostgreSQL
for each World capacity budget. The lobby has one budget. All scene rooms of
the same World share a second budget. All issuing replicas must use the same
`MAX_USERS_PER_WORLD` setting and signing secret so that source budgets agree.

Admission combines a recent LiveKit observation with unexpired player grants.
Each physical room and participant identity counts once. The same wallet in
two scene rooms takes two places. Observed Cast participants count toward the
budget. The authoritative scene server is exempt. A full LiveKit observation
retains the existing refusal even for a player requesting a replacement token.

The gatekeeper commits a grant ID before returning it in the signed token.
Until first use, a wallet may hold one pending grant per budget. Four may
share a request source in that budget. A retry for the same room and wallet
reuses its pending grant. The source comes from the socket peer or the
configured trusted proxy. IPv6 clients share a /64, and requests whose peer
cannot identify a client share one fallback bucket. This bounds the places a
single source can reserve without connecting. Behind a shared address, a new
player can retry as soon as another pending grant is redeemed.

A qualifying provider observation matches the room, wallet and grant ID and
places the start of that player session after grant creation. Players can
edit their own attributes, so the provider join time matters.
The gatekeeper then counts the player through LiveKit occupancy. A grant
briefly remains chargeable to a replica whose occupancy observation predates
redemption. Once a newer observation shows the player has left scene A, A
stops consuming a place as the player moves into scene B. A lost response or
a connection that no replica ever observes leaves the grant pending until
expiry. A retry for a pending grant retains its original token expiry while
that token is usable. After nominal token expiry, another grant for that
same room and wallet can occupy the same place.

The relay accepts at most 3,072 bytes of encoded JWT header and payload. If
the grant ID would exceed that budget, the gatekeeper preserves the original
claims and leaves the seat pending. Confirmation then requires a later
correlated grant for that seat, or the pending reservation expires.

Replicas share unchanged participant records between the complete and scoped
occupancy snapshots. A scoped refresh stores the membership differences and
drops expired scoped entries. Together the cached views stay within the decoded record and byte bounds.

Reservation expiry covers the original token lifetime, provider verification
leeway and the age of the occupancy observation. This expiry calculation
assumes synchronized PostgreSQL and LiveKit clocks. A lagging provider clock
extends the period in which it accepts the original token.

## Consequences

Apply the additive schema before starting updated issuers. During a rolling
upgrade, an older issuer can still return a token without a reservation. For a
cutover that accounts for all original player grants, stop old issuance and
allow its last token lifetime, verification leeway, final second and occupancy
sample age to elapse. With five-minute tokens and synchronized clocks this is
six minutes and six seconds. If either the reservation store or occupancy
observation is unavailable, admission returns a retryable refusal.
Public presence continues to report observed participants.

A current ban refuses reissuance. A kick ends a session. LiveKit can still accept an unexpired JWT, so a
moderation action alone cannot release an unobserved grant safely. Retiring
a World from the catalogue also leaves pending grants to expire. If the same
name is published again, its player tokens still address the same rooms.

LiveKit can refresh a connected participant's credentials and authorize a
reconnection directly. Cast and ingress also create media participants outside
the player-token paths. A hard limit on simultaneous media participants across
multiple rooms would require enforcement at those joins as well.
