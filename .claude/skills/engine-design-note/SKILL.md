---
name: engine-design-note
description: Use before writing code for a new Explorer engine feature, a new mechanism (state, queue, console command, launch option, HUD bridge message, background task) or a change that spans more than one engine plugin or the engine and the HUD. Produces a half-page design note for the engine's code owner to accept before implementation, so the design is settled before the code is written.
---

# Write an engine design note

Rework at review usually comes from a design question settled after the code exists: a fix placed in the wrong layer, a parallel mechanism, a product behaviour nobody decided, or more scope than the problem needs. A half-page note answered first costs the code owner minutes instead of a full review.

Skip the note for a bug fix inside one plugin that adds no new item, and for changes covered by an accepted ADR.

## 1. Gather

- The problem as a player, scene or operator sees it, with the evidence.
- The existing paths the change could build on: search as [R3](../../../rendering/bevy-explorer/docs/guidelines/review.md) describes, and read [reuse examples](../../../rendering/bevy-explorer/docs/guidelines/reuse-examples.md), [decisions](../../../rendering/bevy-explorer/docs/guidelines/decisions.md) and [oddities](../../../rendering/bevy-explorer/docs/guidelines/oddities.md).
- When the change depends on a platform capability, an external service or another subsystem's ownership, the [design feasibility gate](../../../docs/design-feasibility.md).

## 2. Write the note

At most half a page, under these headings:

- **Problem.** One or two sentences and the evidence.
- **Built on.** The existing paths this uses, by name and file. Each new item, with why the closest existing path does not serve.
- **Behaviour.** What changes for the player or the scene, on native, web and headless. Any choice that is a product decision, stated as a question.
- **Cost.** What runs every frame or per entity, and how it is filtered or will be measured.
- **Out of scope.** What this change will not do, each item a separate pull request.

## 3. Get it accepted

Put the note in the tracking issue or the draft pull request's description and ask the code owner to accept it. Start the implementation after acceptance; a design change found while implementing updates the note first. Then follow [engine-pr-ready](../engine-pr-ready/SKILL.md) before asking for review.
