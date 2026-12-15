---
name: engine-review-learn
description: Use when asked to run engine-review-learn, to record the engine code owner's recent reviews for the automated engine review, or to measure a change to the engine review rules. Adds the blocking findings of engine PRs reviewed since the last run to tooling/engine-review/, proposes changes to the placement map and reuse examples, measures them on the review exam and opens one pull request.
---

# Learn from the code owner's engine reviews

The automated engine review follows [the review rules](../../../rendering/bevy-explorer/docs/guidelines/review.md), [reuse examples](../../../rendering/bevy-explorer/docs/guidelines/reuse-examples.md) and [the review procedure](../../../rendering/bevy-explorer/docs/guidelines/review-procedure.md). This skill records what the engine code owner blocks in `tooling/engine-review/` (`history.jsonl`, the past findings; `exam.json`, the review exam) and measures every rule change on the exam before proposing it. Only PRs that change `rendering/bevy-explorer/source/` count; a PR already recorded is never read again.

`tooling/engine-review/placement.md` (a map of which part of the engine owns each kind of decision) and the past-findings lookup (`engine_review.py history`) are candidates: reviewers do not get them, because on the exam they found no more duplicates. A change may improve one and propose to give it to reviewers; it is measured like any other.

Run from the repository root on a fresh branch: `git fetch origin main && git switch -c docs/engine-review-learn-<YYYY-MM-DD> origin/main`. Keep intermediate files in an ignored folder (`.agent-work/engine-review-learn/` locally, `./tmp/` in a bot's checkout).

## 1. Collect

```bash
python3 tooling/engine-review/engine_review.py collect > <work>/collected.json
```

It lists the engine PRs reviewed since `through.date` in `tooling/engine-review/exam.json` (or `--since YYYY-MM-DD` when the person gives a date), leaving out PRs already recorded: each PR the code owner first sent back, with that review, its inline comments, the commit and the automated reviewer's last vote before it, and each PR the code owner approved without changes.

## 2. Record

For each PR the code owner sent back, write its blocking findings: requested changes and "before I approve" items, not nits or "not for this PR". One line each, in plain English, without people's names.

- Append one line per finding to `history.jsonl`: `{"pr", "kind", "areas", "finding"}`, with `areas` from `collected.json`.
- Add each PR to `exam.json` `cases` with `pr`, `title`, `head`, `base`, `areas`, `blocking` (`finding`, and `duplicate` when it is about building something beside an existing piece) and `split`: `held-out` for an odd PR number, `tuning` for an even one; an approved PR gets `split: approved` and no `blocking`.
- Set `through.date` to the newest review date collected.

## 3. Propose

For the findings the automated reviewer missed (it had approved, or did not raise them), first ask whether a script could catch the kind: when the code owner has blocked it on two or more PRs and it shows in the added lines (a constant defined twice, a forbidden call, a test-only feature), propose an offline check in `tooling/` wired into the engine CI, looking only at added lines, in its own pull request, instead of a rule line. Otherwise write the smallest change that would have caught them: a worked example in `reuse-examples.md`, a line in `review.md`, or an entry in the candidate `placement.md` together with giving it to reviewers. Verify every path and item named exists at `origin/main`, and never write one from a `held-out` case. When nothing was missed, there is nothing to measure: go to step 5.

## 4. Measure on the exam

Every rule change is measured before it is proposed. The exam re-reviews old engine PRs whose code owner review is known, with the rules on `main` and with the change, and compares both with what the code owner blocked.

```bash
python3 tooling/engine-review/engine_review.py baseline --model <reviewer model> --areas <engine areas the change is about> --step 1
```

`--areas` takes the areas as `history.jsonl` writes them (such as `source/crates/avatar`), from the placement entries or examples the change adds. It plans the run in two steps: the `held-out` cases that touch those areas, filled up to 10 with the newest others, at most 25; step 1 is 10 of them picked at random among those where a stored review of the current rules missed a duplicate, and step 2 (`--step 2 --seed <the seed step 1 printed>`) is the rest plus the newest 5 `approved` ones, which run for every change because a rule can block too much anywhere. It reuses the stored reviews of the rules on `main` while those rules and the reviewer model are unchanged, and gives the count of reviews and judgments with an estimate of the usage. Tell the person and wait for a yes before each step. With a no, go to step 5 without the rule change. Run step 2 only when step 1 passes.

For each planned case, give each reviewer the case's diff (`git diff <base> <head>`, files through `git show <head>:<path>`; never check out), one rules folder (the proposed `rendering/bevy-explorer/docs/guidelines/`, or `origin/main`'s for a case the plan lists under `main_reviews_needed_for`), and the neighbouring PRs the [review procedure](../../../rendering/bevy-explorer/docs/guidelines/review-procedure.md) describes as they stood at the case's `head`; nothing else, no network. When the change gives reviewers a candidate input, give it to the reviewers of the proposed rules only: `placement.md` in their rules folder, or `engine_review.py history --files <changed files> --exclude-exam` limited to PRs numbered below the case's. Two reviewers per rules folder per case, each on its own, each returning its verdict and its P0 and P1 findings, one short paragraph each with the file, the mechanism and, for a duplicate, the existing piece it names. Then one judge per case who reads the case's `blocking` list and only those finding paragraphs of that case's reviews, labelled with letters in an order that changes from case to case, and marks each review `yes` (same problem as P0/P1; for a duplicate, the same or an equivalent existing piece), `partial` or `no` against each blocking finding.

Write each review's marks on its own, `[{"pr", "marks": {"new.1", "new.2", "main.1", "main.2"}, "verdicts": {...}}]`, leaving out `main` where the stored reviews are reused, to `<work>/judged.json` and run:

```bash
python3 tooling/engine-review/engine_review.py score <work>/judged.json
```

`score` merges each variant's two reviews (a finding counts when either has it) and prints whether the change passes: more duplicates found on the held-out cases than the best pair of stored reviews of the current rules, or 5 more when only one pair exists, and at most 1 more approved case blocked. Four runs of the same rules on 23 held-out PRs differed by up to 4 duplicates between pairs, so a smaller gain is chance.

## 5. Open the pull request

Commit the history and exam additions, and the rule change only if it passed. When it passed, store its reviews for the next run: `engine_review.py baseline --model <reviewer model> --save <work>/judged.json --variant new --ref HEAD`, then commit `exam.json`; when it did not and `main` was reviewed live, store those with `--model <reviewer model> --save <work>/judged.json`. Open one pull request per the repository template with how many PRs and findings were added, which the automated reviewer missed, the score table, and 10 judged findings picked at random, each with the code owner's finding, the review's paragraph and the judge's mark, as a checklist the code owner ticks when they agree with the mark; request the code owner's review. When they disagree with two or more marks, fix the judge's instructions before the next run. Never merge it. The next run starts from `through.date` once it merges.
