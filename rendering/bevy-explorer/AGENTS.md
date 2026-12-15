# bevy-explorer

- Read `docs/guidelines/README.md` first: the security model, how to contribute,
  scheduling, code style, platforms, the bevy fork, and the things that look like bugs but
  aren't.
- To review an engine change, apply [the review bar](docs/guidelines/review.md).
- To update the review rules from the code owner's recent reviews, or to measure a change to
  them, run [engine-review-learn](../../.claude/skills/engine-review-learn/SKILL.md).
- Before writing a new engine feature or mechanism, write a design note with
  [engine-design-note](../../.claude/skills/engine-design-note/SKILL.md); before requesting the
  code owner's review, apply [engine-pr-ready](../../.claude/skills/engine-pr-ready/SKILL.md).
- For changes to service routing, scene network capabilities or request instrumentation,
  apply the [security rules](docs/guidelines/security.md) and the
  [test requirements](docs/guidelines/contributing.md#tests).
- For changes to scene execution, worker loading, resource limits or host IPC and confinement,
  apply the [scene sandbox review checks](docs/guidelines/security.md#reviewing-the-scene-sandbox).
- When adding or changing a runtime feature, expose the state and controls a tester needs
  in its owning plugin's [debug panel section](docs/guidelines/recipes.md#a-plugin-section-in-the-runtime-debug-panel).
  Verify the readings and actions through the running HUD.
- `source/react-web/`: the web explorer's HUD (React). Read `source/react-web/AGENTS.md`
  before changing it.
- `source/` is the engine's own Cargo workspace; build and run from there. Cargo fetches Bevy
  and the forked crates as pinned commits of this repository; to change one, follow the
  [commands](docs/guidelines/bevy-fork.md#changing-bevy). `README.md` here covers how the rest
  of dcl-one consumes the build.
- Validate a built Explorer through the [E2E driver](../../apps/bevy-explorer/e2e/README.md)
  without requiring user input. For desktop builds, use the authenticated loopback console
  to drive the client, query `/world_state`, and capture a rendered frame with `/screenshot`.
