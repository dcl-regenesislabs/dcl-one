---
name: engine-review-learn
description: Use when asked to run engine-review-learn, to update the engine review rules from the code owner's recent reviews, or to measure an engine review rule change against the review exam. Collects the engine PRs the code owner reviewed since the last run, proposes rule changes from what the automated review missed, measures them on the exam and opens one pull request.
---

# Learn from the code owner's engine reviews

The automated engine review follows [the review rules](../../../rendering/bevy-explorer/docs/guidelines/review.md), [where things belong](../../../rendering/bevy-explorer/docs/guidelines/placement.md), [reuse examples](../../../rendering/bevy-explorer/docs/guidelines/reuse-examples.md) and the past findings in `tooling/engine-review/history.jsonl`. This skill keeps them in step with what the engine code owner blocks, and measures every rule change before it is proposed.

Run from the repository root, on a fresh branch from `origin/main`: `git fetch origin main && git switch -c docs/engine-review-learn-<YYYY-MM-DD> origin/main`. Keep intermediate files in an ignored folder (`.agent-work/engine-review-learn/` locally, `./tmp/` in a bot's checkout). Check free disk with `df -h` before the exam and during it; stop if it falls by more than 10 GB.

## 1. Collect

```bash
python3 tooling/engine-review/engine_review.py collect > <work>/collected.json
```

It lists the engine PRs reviewed since the exam's `through.date` (or `--since YYYY-MM-DD` when the person gives a date), leaving out PRs already in the history or the exam: each PR the code owner first sent back, with that review, its inline comments, the commit and the automated reviewer's last vote before it, and each PR the code owner approved without changes.

## 2. Summarise

For each PR the code owner sent back, write its blocking findings: requested changes and "before I approve" items, not nits or "not for this PR". One line each, in plain English, without people's names. Mark `duplicate` when the finding is about building something beside an existing path, rule, helper, library facility or another PR's work, and `missed` when the automated reviewer had approved or did not raise it.

- Append one line per blocking finding to `tooling/engine-review/history.jsonl`: `{"pr", "kind", "areas", "finding"}`, `areas` from `collected.json`.
- Add each PR to `exam.json` `cases` with `pr`, `title`, `head`, `base`, `blocking` (`finding`, `duplicate`) and `split`: `held-out` for an odd PR number, `tuning` for an even one; approved PRs get `split: approved` and no `blocking`.
- Set `through.date` to the newest review date collected.

Tell the person how many PRs and findings are new, how many the automated review missed, and the kinds they fall into. When nothing was missed, skip to step 6 and open the pull request with the history and exam additions only.

## 3. Propose

From the missed findings and every `tuning` case, never a `held-out` one, write the smallest change that would have caught them: an entry in `placement.md` (owner, where PRs put it, the signal in a diff), a worked example in `reuse-examples.md`, or a line in `review.md`. Verify every path and item named exists at `origin/main`. Show the proposed diff to the person.

## 4. Ask before the exam

The exam reviews every `held-out` case and up to 10 `approved` cases (the newest) twice with the rules on `main` and twice with the proposal, then judges each case: about 4 reviews and 1 judgment per case. Tell the person that count and that it uses a large share of a model plan's usage, and wait for a yes. With a no, go to step 6 without the rule change.

## 5. Run the exam

Copy `rendering/bevy-explorer/docs/guidelines/` from `origin/main` to `<work>/rules/main/` and the proposed version to `<work>/rules/new/`. For each case, prepare the inputs the [review procedure](../../../rendering/bevy-explorer/docs/guidelines/review-procedure.md) gives a reviewer, as they stood at the case's `head`: the neighbouring PRs, and `python3 tooling/engine-review/engine_review.py history --files <changed files> --exclude-exam`.

Run four reviewers per case, each on its own: two with `rules/main`, two with `rules/new`. Each reads the case's diff (`git diff <base> <head>`, files through `git show <head>:<path>`; never check out), its rules folder and its inputs, and nothing else: no exam file, no history beyond its input, no network. Each returns its verdict and its P0 and P1 findings.

Then one judge per case, who reads the case's `blocking` list and the four reviews labelled A to D in an order that changes from case to case, and returns for each review a mark per blocking finding: `yes` (same problem as P0/P1, and for a duplicate the same or an equivalent existing piece), `partial` or `no`. Write the judgments as `[{"pr", "marks": {"main-1", "main-2", "new-1", "new-2"}, "verdicts": {...}}]`, merge each variant's two reviews (a finding counts when either has it; the verdict blocks when either blocks) into `main` and `new`, and run:

```bash
python3 tooling/engine-review/engine_review.py score <work>/judged.json
```

The proposal passes when `new` finds more duplicates on the held-out cases than `main` and blocks at most one more approved case.

## 6. Open the pull request

Commit the history and exam additions, and the rule change only if it passed. Open one pull request per the repository template with the counts from step 2 and the score table, and request the code owner's review. Never merge it. The `through.date` mark moves only when that pull request merges, so the next run starts where the last merged one ended.
