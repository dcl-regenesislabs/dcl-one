# Comms and multiplayer design (catalyst-comms)

Read `docs/comms/comms-crate.md` before placing a comms, worlds, storage,
scene-host or Pulse responsibility, and `docs/comms/implementation-pipeline.md`
before planning, dispatching or merging work.

## Rules

- Update root `AGENTS.md` "Ownership" and `docs/comms/comms-crate.md` in the change that moves a comms responsibility.
- Write secrets, internal hostnames and personal data as placeholders.
- Security reports and the optional `comms-security-reviewer` definition stay in the private review workspace. Never copy security findings into tracked files.
- Never use Hammurabi as a reference for behaviour, limits or design; the scene runtime source is the Bevy engine.
- Re-verify a pinned `file:line` at the target revision before citing it.
- Return architecture, divergence and CI evidence in the task report per `docs/comms/README.md`; describe deployment-boundary changes using the architecture model schema. Keep ledger exports, run logs, rendered pages and their builders outside this public tree.
- When a change establishes an architectural choice, record its decision in the task report using `docs/comms/agents/architecture/schema.md`; preserve `status_changed_at` on text edits and update it on creation or a real transition.
- A decision without `current_stack` is not ready for a verdict. Only the user's verdict changes acceptance; record `decided_by`.
- The main session reconciles specialist reports, checks their evidence at the target revision and records the user's decisions before claiming completion.
- When what runs where changes, describe the changed deployment boundaries in the report and update the public ownership guidance. Keep accepted, public architectural decisions in root `docs/adr/`.
- Put helpers other crates' tests use behind a `test-support` feature.
- Catalyst code must pass clippy with no warnings, with and without the `ts` feature: `cd services/catalyst && cargo clippy --workspace --all-targets -- -D warnings`, then again with `--features catalyst/ts`. Every `#[allow]`/`#[expect]` carries a `reason`.
- Catalyst code must be formatted with rustfmt: `bash tooling/dev-fmt.sh --check` (`tooling/dev-fmt.sh` to apply). It formats the workspace members, not the vendored `library/vendor/rusty_enet`.
- Catalyst dependencies must pass cargo-deny (`deny.toml`; give every ignored advisory a reason). Run the commands at the top of `deny.toml`; they take cargo-deny from the flake's nixpkgs, as CI does.
- A change to an input of a public surface (the statistics reader and what feeds it, a shared view, a route's data) that claims to leave the surface unchanged carries a "Public surface before/after" table in its PR description, made with `scripts/public-surface-diff.py` as [docs/public-surface-diff.md](docs/public-surface-diff.md) describes.

Comms pipeline agents (`.claude/agents/`, start the session here): `comms-architect`,
`comms-ci-engineer` (`build`, `gate`, `audit`, `release`), `divergence-analyst`.
Their record schemas are in `docs/comms/agents/<area>/schema.md`;
their working reports belong in root `.agent-work/`.

For a service or fleet reliability review, give the coordinating session the
[service-reliability-reviewer](.claude/agents/service-reliability-reviewer.md)
role, the tracking issue and the application revision.
