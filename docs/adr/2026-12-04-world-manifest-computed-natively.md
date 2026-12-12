# A node computes the Genesis City manifest from its own rows

- Status: Accepted
- Date: 2026-12-04

## Context

The Genesis City manifest is one JSON document of three parcel lists, `roads`,
`occupied` and `empty`. An explorer that reads it treats `occupied` as the
whole city: it decides the terrain and which parcels wait for a scene. Places
(`decentraland/places`) computes it after every deployment and uploads it to
a storage bucket.

A node served `GET /world-manifest.json` as a copy of that upload, fetched
once a day. So a newly occupied parcel could take a day to appear, the route
depended on Places, and a node that names no upstream (the island and journey
postures) answered unavailable for good.

## Decision

A node computes the manifest from its own rows, in a leased job
(`explorer-world-manifest`) that runs every 15 seconds on one snapshot of the
database. A pass recomputes when a digest of its inputs changed, after a pass
that did not end current, empty or compared, and at least every 5 minutes;
otherwise it repeats the previous pass's report:

| List | Source |
| --- | --- |
| `occupied` | every parcel an active scene of the node's content points at (`content.active_pointers`, the scene pointers) |
| `roads` | `explore.road_positions` |
| `empty` | the city's fixed 92,598 parcels, less both |

The lists follow Places: a road scene's parcels are in both `roads` and
`occupied`, an occupied parcel outside the city is still listed, and no
denylist is read. Each list is sorted, which Places does not do, so equal
sets give equal bytes and the document's validator changes only when a
parcel does.

**Why the active pointers and not the place catalogue.** The catalogue
(`explore.place`) holds every Genesis place only while the places mirror is
on, or once the node derives every place itself (#1606). The active pointers
hold every active scene parcel in every posture: sync and local deployments
maintain them and an unpublish clears them.

**One owner of the row.** `explore.world_manifest` is one row naming the
document every process serves. `WORLD_MANIFEST_UPSTREAM_URL` alone decides
who writes it:

- Set (the mirror posture): the copy owns the row and is served as before.
  The computed manifest is not written. The job compares it with the held
  copy, list by list, and reports how many parcels only one side has.
- Unset: the computed manifest is written and served.

**A partial city is not published.** A list that is too short hides scenes,
so the job holds back:

- A node that syncs content computes nothing until its sync reports scenes
  ready.
- A node that reads content through from its peers on demand, with no sync,
  computes nothing: it holds only the scenes someone read.
- A manifest with under half the held one's occupied parcels is kept back
  for one hour of unbroken computation, then accepted. A pass that waits for
  content or fails breaks the hour, and it starts again.
- No occupied parcel is no manifest: nothing is written, a held one is
  removed after the same hour, and the route answers unavailable.

A node with no sync and no read-through publishes what it holds, since
nothing more is coming.

**Cache policy.** The copy is served `max-age=86400`: it changes once a day.
The computed manifest is served `no-cache` with its blob id as the `ETag`: a
client asks before each use and an unchanged manifest costs a 304. Any
`max-age` would hide a newly occupied parcel for as long as it lasted.

### Scope: who reads the manifest

| Reader | Reads it from | In this decision | Consequence | Approved by |
| --- | --- | --- | --- | --- |
| A client that resolves the manifest through the node | `GET /world-manifest.json` | Covered | The computed manifest where no upstream is named, the copy elsewhere | |
| Decentraland's desktop explorer client, in its two Decentraland environments | A fixed storage location for each environment, which Places uploads to | Excluded: the node uploads nothing there | These clients keep the manifest Places computes. That part of Places cannot be retired, and #1605 stays open | Repository owner, 2026-12-04: the Places upload keeps running for now |
| The same client on a custom base domain | Nowhere: it skips the Genesis manifest | Not applicable | Unchanged: it asks for the scenes of every parcel in range and draws no terrain from a manifest | |
| This repository's explorer (`rendering/bevy-explorer`) | Nowhere: it only asks a world for its spawn parcel | Not applicable | None | |

The exclusion ends in two later steps, in this order: the node uploads its
computed manifest to the storage location, then the desktop client reads the
node.

## Consequences

- A node with no upstream serves a manifest that depends on no other
  service. A deployment, an overwrite or an unpublish reaches it at the next
  pass, or a minute after the previous change when that is later.
- A node in the mirror posture serves the same bytes as before. Its
  comparison is the evidence for removing the copy, which is a later change:
  the two documents agree when every count is 0.
- The lists are in a different order from Places' document. A reader that
  depends on the order would differ; none is known.
- The shrink hold is counted in the memory of the process that holds the
  job's lease. A restart, a lease change, a pass that waits for content or a
  pass that fails starts the hour again. That includes a failure of the
  write that would accept the smaller manifest.
- The sync guard reads the configuration of the process that runs the job. In
  a fleet where that process does not sync while another one does, the job
  can publish before the sync finishes.
- A process's cache headers follow its own configuration, not the row. A copy
  left on a node whose upstream was cleared is served `no-cache` until the
  job replaces it.
- A node whose upstream is named while its mirrors are off has no writer: the
  held copy stays as it is.

The workload, invariants and operator view are in `DATABASE.md`, "World
manifest workload", and `services/catalyst/docs/places.md`, "Genesis City
world manifest".
