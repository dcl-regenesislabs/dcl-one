---
name: engine-pr-ready
description: Use before asking the engine's code owner to review a pull request that changes the Explorer engine (rendering/bevy-explorer/source, its patches or vendored crates), and before marking such a draft ready. Checks the change against the engine review bar the way the code owner does - existing paths it duplicates, scope, unanswered bot findings, the description, measurements and platform runs - and fixes what it finds.
---

# Make an engine pull request ready for its code owner

The code owner reviews engine changes against [the review bar](../../../rendering/bevy-explorer/docs/guidelines/review.md). This skill applies that bar first, so the code owner's time goes to design and engine behaviour. Work from the pull request's head merged with `main`, and read the guidelines from `main`.

Each step ends with the change fixed or a written reason in the description. Do not request the code owner's review while a step is open.

## 1. Existing paths (R3)

The most frequent blocker on engine pull requests is a new piece beside one the engine already has.

1. List every item the diff adds: types, fields, resources, systems, console commands, launch options, page params, HUD bridge messages, constants, predicates, HTTP routes and clients.
2. For each, search the merge base as R3 describes: `git grep` its name, the words of its job and the data it reads or writes, across `source/` and `source/react-web/`.
3. Read the existing readers and writers of that data, and the kinds of piece in [reuse examples](../../../rendering/bevy-explorer/docs/guidelines/reuse-examples.md).
4. Where an existing path fits, move the change onto it and delete the new one. Where none fits, add one line per new item to the description: what it is and why the closest existing path does not serve.

## 2. One problem (R1, R2)

The diff answers the problem as the description states it. Move independently useful diagnostics, tooling, console commands, unrelated fixes and restyling into their own pull requests. Remove edits left from an abandoned approach.

## 3. Earlier findings

List the review threads and reviews: `gh pr view <n> --json reviews,comments` and `gh api repos/{owner}/{repo}/pulls/<n>/comments`. Every finding from the review bot or a person is fixed in a commit or answered with a reason on its thread. A finding left without either comes back from the code owner at its original severity.

## 4. Cost and platforms (R15, R19)

- Work that runs every frame or per entity is filtered by change detection, or measured at the head against `main` with the method in [profiling](../../../rendering/bevy-explorer/docs/guidelines/profiling.md), and the figures are in the description.
- The change ran on native and on web, and on headless where it reaches the server build. The description says which ran and which did not.
- A rendering change has screenshots before and after.

## 5. The description (R21)

The description is the record that survives the squash merge. Read it against the head:

- every claim is true of the final code, including the behaviour changes a player or scene would notice;
- no stacking notes, "pending" or "to be measured" lines, or unfilled template sections;
- a dataflow, ordering or lifetime change has a diagram.

## 6. Structure and prose (R17, R23)

- Name every `Cargo.lock` change, new feature, dependency and public item, with its reason; make public items with no outside caller private.
- Search the added lines for implementation provenance: `git diff origin/main... -U0 | grep -i -n unity`. Remove what [public prose](../../../rendering/bevy-explorer/docs/guidelines/contributing.md#public-prose) does not allow.

## 7. Request the review

Mark the pull request ready and request the code owner's review only when steps 1 to 6 are closed.
