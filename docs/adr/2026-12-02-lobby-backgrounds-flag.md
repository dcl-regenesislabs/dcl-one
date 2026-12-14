# ADR: A feature flag names the lobby backgrounds on offer

- Status: Accepted
- Date: 2026-12-02

## Context

The Explorer engine draws the lobby's stage from looks it holds as data
([engine lobby stage](2026-11-13-engine-lobby-stage.md)). The player picks one in
Settings → Lobby and the HUD stores the choice.

The `explorer` application of Decentraland's feature-flags service carries
`alfa-lobby-backgrounds`, which the Unity Explorer also reads. Its `config` variant has a
JSON payload that names looks by their display name:

```json
{ "default": "Holidays 2026", "available": ["Holidays 2026", "Game World"] }
```

Both fields are optional. A seasonal look can then be made the default, and retired, without
a release of either client.

## Decision

- **The system scene resolves the offer.** The engine reads the flag with its other flags
  (`common::feature_flags`) and hands it to the system scene through `getFeatureFlags`, the
  call every flag the HUD needs goes through, after the `ff` launch overrides. The scene
  resolves the ids of the looks on offer, the default one first (`offeredStagePresets` in
  `library/explorer-core/engine/lobbyStage.ts`). The answer waits for the flag read to settle
  and is fixed for the session.
- **The rule:**
  - The payload counts when the flag's variant is named `config` and is enabled, its type is
    `json` and it parses, as the engine reads any flag's payload (`FeatureFlags::payload`).
    The flag being on is not asked for.
  - `available` keeps the looks it names, in the client's own order (`LOBBY_STAGE_PRESETS`).
    Without it, when it is empty, or when it names no look, every look is offered.
  - `default` moves that look to the front. Without it, or when it is not on offer, the
    order stays.
  - Names match exactly, case and spaces included.
  - Without a payload (no flag, another variant, a read that failed, `?ff=-*`) every look is
    offered in the client's order, whose first is Game World.
- **The stored choice is kept.** The look on show is the stored choice while it is on
  offer, else the first look offered. Only an explicit pick writes the stored choice, so a
  look that is offered again later is shown again. Reset on the Lobby tab clears it, so the
  player follows the default again. Settings → Lobby lists the looks on
  offer in the resolved order.
- **No stage before the answer.** The system scene draws no stage until the engine has
  answered with the flag, and tells the HUD page the offer (`lobbyStagePresets`), again
  whenever the page says it has started listening. The HUD remembers the last
  offer (`lobby.stageOffered`) and draws its stand-in from it at the next start; with
  nothing remembered the stand-in has no backdrop picture.

## Consequences

- A look hidden by the flag is never drawn. The one exception is the HUD's stand-in at the
  start of the first session after the flag changed, which shows the look remembered from
  the session before until the engine answers.
- The first frame of the stage waits for the flag read, which has a 5 second timeout.
- The client's order differs from the Unity Explorer's, which lists Halloween 2026 first.
  The two clients therefore show different defaults while the flag gives none and both
  looks are on offer.
- The Unity Explorer reads the `config` variant's payload whether or not the variant is
  enabled. A `config` variant served as not enabled would narrow its looks and not this
  client's.
- A look's display name (`LOBBY_STAGE_PRESETS`) is a wire value: renaming one without the
  flag hides it from a payload that names it. The engine knows the looks by id alone.
- A system scene running on an engine without `getFeatureFlags`, or whose call fails,
  offers every look.

## Rejected options

- **An engine call for this flag alone.** The engine would resolve the offer and answer it
  through a call of its own, though it never uses the answer: it draws the look it is asked
  for by id. Each further flag the HUD needs would add another such call, and the rule would
  read the payload apart from `FeatureFlags::payload`.
- **The HUD fetches the flags document itself.** It would add a second read of the document
  and bypass the engine's `ff` launch override, and the desktop HUD has no flag reader.
- **Show the stored look at once and switch when the flag answers.** A player whose stored
  look is no longer offered, and every new player while a seasonal default is set, would
  see one look replaced by another during the first seconds.
