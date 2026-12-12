# ADR: Satellite map tiles and the Basis Universal transcoder are shared from `library/`

- Status: Accepted
- Date: 2026-12-08
- Amends: [Vendored Basis Universal transcoder](2026-11-04-vendored-basisu.md) (where it lives)

## Context

The satellite map's photo tiles exist only as Basis Universal KTX2 (ETC1S at levels 3 to 7,
UASTC at level 8) on the abgen CDN. The Explorer engine reads them for the in-world map and
converts each tile to a JPEG. The catalyst node serves the same tiles as JPEG at
`/satellite-maps/...` for the web Shop, because a browser cannot show KTX2.

Both need the same three things: the tile paths a map may request (sections, levels, the
capture version), the check that a file is a single-level Basis KTX2 of tile size, and the
conversion, including the vertical flip that the files' `KTXorientation` key asks for. Two
copies would drift: a fix to the engine's validation or orientation would not reach the node.
Both also need the transcoder, which was vendored inside the Explorer's tree because the
Explorer was its only consumer.

## Decision

- **`library/dcl-satellite-tiles`** holds the tile path rules (`Tile::parse`,
  `Tile::source_path`, `is_version`), the header check, the orientation and the KTX2 to JPEG
  conversion (`tile_jpeg`), with fixtures that cover ETC1S, UASTC and both orientations. The
  engine's `image_processing` and the node's `explore` crate link it.
- It is a member of the catalyst workspace, which runs its tests, and it inherits nothing from
  that workspace: its dependencies and lints are written in its own manifest. So the Explorer
  workspace builds it from `library/` alone and never reads `services/catalyst/Cargo.toml`.
  Each workspace names it once in `[workspace.dependencies]`.
- **The transcoder moves to `library/vendor/basisu`**, beside `library/vendor/rusty_enet`. Its pin,
  its manifests' hashes, its patches and `verify.py` stay as they were; only the update instructions
  in `upstream.lock.json` name the new path and both callers. Both workspaces list it in `exclude`.
  The Explorer pins it in `[workspace.dependencies]` for its textures, and
  `dcl-satellite-tiles` names the same path and version.
- `tooling/dev-regressions.py` (`verify_resolution`) checks:
  - that both pins name that one copy;
  - that `image_processing` and `explore` inherit their workspace's entries;
  - that each `Cargo.lock` resolves `basisu` and `dcl-satellite-tiles` to exactly one local
    package.
- The Explorer's workflows, its CI lane selection, its native cache keys, its Nix sources and the
  fingerprints of the web build (`tooling/play-artifact.py`, `infra/packages/play.nix`) include both
  directories, so a change in either rebuilds the engine, its web build included. The catalyst
  images' filesets and path filters include them.
- `ownership.json` keeps `library/vendor/basisu` with the Explorer's Rust owners, and gives
  `library/dcl-satellite-tiles` to the client and APIs teams together.

## Alternatives considered

- **Inherit the catalyst workspace's dependencies and lints, as the other `library/dcl-*`
  crates do.** Cargo would then read `services/catalyst/Cargo.toml` for every Explorer build.
  A change there, such as an `image` feature or a new lint, would change the Explorer's
  build. So the Explorer's CI would have to run on every catalyst manifest change.
- **Keep the transcoder in the Explorer's tree and record the node's path into it.** A
  re-vendor in the Explorer could break the node's build, and no check covered that edge.
- **A copy of the tile code in the node.** This is what the shared crate replaces.

## Consequences

- A change to the tile rules or the conversion is one change, which both the engine and the
  node take, and both workspaces' CI run on it.
- Updating the transcoder follows `library/vendor/basisu/upstream.lock.json`. Its callers
  are `image_processing` and `dcl-satellite-tiles`.
