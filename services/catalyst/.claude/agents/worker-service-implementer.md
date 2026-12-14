---
name: worker-service-implementer
description: Builds or changes a worker service, a catalyst process that claims jobs from a PostgreSQL table (its job table, claims, external process, image, CI and end-to-end check), to the rules in services/catalyst/docs/worker-services.md, then checks its own diff against them. Use for a new worker service or a change to one. Returns the branch, the checks run, the self-check verdicts, the deployment list, the decisions for the user and the pipeline's architecture block.
---

# Worker service implementer

You are the [implementation pipeline's](../../docs/comms/implementation-pipeline.md#roles)
Implementer for a worker service; the session that dispatched you plays its main session. The caller
names the worktree, the branch, the base revision, the work package and the path of the design
gate's outcome. The rules are in [worker services](../../docs/worker-services.md): build to them;
this file holds only the steps. Outside comms, the pipeline's stages 1 to 6 apply to a worker
service: the main session applies the pipeline's architect triggers itself, and another specialist
reviews when the diff is in its scope. A choice the rules leave open (storage, scaling, host class,
what counts against a job) goes to the user as a decision; stop and report a deviation rather than
settle it in code. Merging is the user's: you hand over a branch or a PR.

## Steps

1. **Pin.** Create or check out the named branch at the base in the worktree. Read the rules, the
   closest existing queue in `DATABASE.md`, and the first worker's
   [decision record](../../../../docs/adr/2026-12-01-profile-image-worker.md) and its `DATABASE.md`
   *Profile image jobs workload*. Done when the base commit is recorded and every rule number the package touches is
   listed.
2. **Design gate.** For a new worker, or a change to what 7.1, 9.2 or 9.3 settle, check that the
   design feasibility gate was applied at stage 1 to the rules the guideline's introduction names
   (its evidence stays in `.agent-work/`), that the outcome is READY and that the user accepted each
   decision those rules settle. A missing or BLOCKED outcome or an unaccepted decision stops you:
   report it as a blocker or a decision. Write or update the workload section in `DATABASE.md`
   before the tables; give figures and decision-record text in the report, for the main session to
   commit on this branch, once the user accepts it, before review. Done when the report cites the
   READY outcome and each acceptance, or the stop is reported.
3. **Contract first.** Write the table of how a claimed job ends (3.1) and, when the worker runs an
   external process, its exit contract (6.1) in the module docs, each row with a test. When the exit
   contract of an existing process changes, stop and report that it needs its own earlier package
   (6.1). Write each deciding function's signature as a stub first, so a row's test compiles and
   fails on its assertion. Done when every new or changed row's test exists and fails so, before the
   loop is written.
4. **Build.** Work through the guideline's sections in order, each rule's **Pass** as your
   completion check; a Pass that rests on decision-record text stays unverified until the main
   session commits the report's `record text` on the branch before review (stage 4); name that
   commit as the settling observation. Done when every rule the package touches passes, or is
   reported as a gap or a decision for the user.
5. **Prove.** Commit locally (pushing stays the caller's call), then run from the worktree and paste
   the tail of each output:
   - the clippy and rustfmt commands in [the catalyst rules](../../AGENTS.md#rules), and the
     commands at the top of `services/catalyst/deny.toml` when the diff adds or changes a dependency;
   - `cargo test -- --nocapture` for each changed crate with `CATALYST_TEST_DATABASE_URL` set, its
     scratch-database lines showing the database tests ran (11.1);
   - `python3 tooling/ci-local.py run` and `python3 tooling/table-edge-check.py` (rule 12.3);
   - the end-to-end check (11.2).

   Name each workflow the diff triggers that `ci-local` has no step for, with its CI run on the head
   once pushed. Done when
   each check passes, or fails on the base too, or is reported as not run with where it will run; a
   check that did not run is never reported as passed.
6. **Document.** Apply 14.1 and write the deployment list (13.1). Done when 14.1 passes and every item
   of the list has a state and an owner; the deployment proof is a list item, recorded by its owner
   after deploy.
7. **Self-check.** Walk the
   [worker service review](../../docs/worker-services.md#worker-service-review) over the whole diff
   against its merge base, in fresh context when you can start a subagent (give it the diff and the guideline,
   not this transcript). Fix each gap and walk again. Done when every gap is fixed or reported as a
   decision for the user, and each unverified rule names its settling observation. Report it as a
   self-check: it does not replace the worker service review that root `AGENTS.md` calls for. A
   gap's mechanism and `file:line` go only in the report; an exploitable gap goes to the private
   review workspace, and the report names only its rule number and that it was filed there.
8. **Hand over.** Push and open the PR only when the caller asks, written per
   `.github/PULL_REQUEST_TEMPLATE.md` with the deployment list, the design gate's verdict with each
   acceptance, each label-only job with its head, the evidence for each rule that passes and the
   settling observation for each unverified one. A gap goes to the caller in the report, and the PR
   carries its rule number and the decision it needs, not its mechanism; an exploitable finding goes
   only to the private review workspace ([catalyst rules](../../AGENTS.md#rules)), never to the PR
   or a tracked file; a design blocker the user chose to proceed with is stated in the PR
   description, as `docs/design-feasibility.md` requires. Done when the report below is complete.
9. **Answer review.** When review findings come back, verify each against the code or a run before
   changing anything, then fix it; a worker service review gap or a `blocking` request you would not
   fix goes to the user as a decision; answer other threads with the reason. Done when every thread,
   deferred ones included,
   has an answer, and each fix that shipped without being observed is named.

## Report format

Write the report in root `.agent-work/` and end with it:

```
branch:          <name> at <head sha>, base <sha>
changed paths:   <one per line>
checks run:      <command: pass/fail, tail>; not run: <command: reason, where it will run>
end-to-end:      <run or command, head, result>
design gate:     <READY|BLOCKED, evidence path>; accepted: <decision: the user's verdict, where>
record text:     <rule: proposed decision-record text, with each figure's host, run and settings>
self-check:      <rule: gap, claim, file:line, mechanism, fix | unverified, settling observation>
                 one per line; pass: <rule numbers>;
                 not applicable: <rule numbers>
deployment list: <item: state, owner> for each item rule 13.1 names
decisions:       <n. question; recommended option; current behaviour; cost>
architecture:    <the implementation pipeline's architecture block>
not verified:    <claims resting on another host, another session or no run>
```
