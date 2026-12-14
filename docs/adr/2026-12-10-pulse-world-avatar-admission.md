# ADR: Apply World access policy to Pulse avatar routing

- Status: Proposed
- Date: 2026-12-10

## Context

Gatekeeper evaluates World access for LiveKit. Pulse distributes avatar state through
its own authenticated connection. World access must govern both directions of avatar
routing. Scene content remains available through the Worlds content service.

## Decision

Pulse checks the verified wallet, signing session and destination with Gatekeeper
before placing an avatar in the World. Worlds resolves the destination using the
names it advertises to clients. Gatekeeper applies the current World access rule.
For password access, it accepts a successful World admission for the same wallet
and signing session up to the signing chain's expiry and while the access rule is
current. Password proofs require an ECDSA delegation supported by Pulse.
Signed-fetch chains containing EIP-1654 do not produce a proof. The lease covers
the World. A ban for an individual scene is enforced by scene admission.

Worlds gives deployed canonical names priority over overrides. Settings refuses
a new override already assigned to another World. For legacy duplicates, the
oldest deployed World row keeps the alias, with the canonical World key breaking
ties. The other Worlds advertise a fallback, and Pulse uses the same winner.

Pulse renews World admissions off the simulation loop. An explicit denial removes
the avatar and its view of other avatars. If Gatekeeper is unavailable, the last
permission remains valid until its original deadline, at most ten seconds after
Pulse requested it. After expiry, avatar routing waits for a fresh permission.
Genesis and developer preview realms retain their confirmed public decision for
the connection. Pulse classifies `main`, the configured `REALM_NAME`, and the
developer preview prefix locally. Worlds reserves those realm names. Unknown or
ambiguous World labels remain ineligible. Gatekeeper refreshes its bounded-age
catalogue snapshot outside the admission request.

## Rollout

Run `catalyst schema migrate` to install the table and indexes through the additive
object pass. Deploy the supporting Gatekeeper and Pulse builds before setting
`PULSE_AVATAR_ADMISSION_URL`. Use the same `REALM_NAME` in both processes.
Validate the advertised realms with Explorer web and desktop and measure the
renewal workload before enabling the setting broadly.
