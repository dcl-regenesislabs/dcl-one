# Running an automated engine review

How an automated reviewer runs [the review rules](review.md) on a pull request that changes
`source/`. The rules say what to check; these steps say how to run them.

## 1. Gather the neighbouring pull requests

Before reviewing, list the other pull requests that share files with this one, ignoring lockfiles, `Cargo.toml`, `README.md`, `AGENTS.md`, `DATABASE.md` and `.github/`:

- open ones created in the last 30 days, and ones merged in the last 21 days;
- at most 15, those with the most shared files first;
- for each: number, open or merged (with its merge commit), title, the shared files, and the first 300 characters of its description.

Give the list to the reviewer as a file, with the instruction: "Other pull requests on the same files. Read it. For a merged one you may read its commit with `git show <commit>`." The rule R3 in [the review rules](review.md) says what to do with it.

## 2. Gather past findings on the same areas

Stage the code owner's earlier blocking findings on the engine areas this PR touches, and give the file to the reviewer with the instruction: "Past code owner findings on the same parts of the engine. Check whether this PR repeats one."

```bash
python3 tooling/engine-review/engine_review.py history --files <file listing the changed paths>
```

## 3. Review twice

Run two independent reviews of the same commit, with the same rules, neighbour list and past findings. Neither sees the other.

## 4. Merge the two into one review

- Keep every P0 and P1 finding from either review, and one copy of a finding both raised.
- Keep the higher severity when the two disagree.
- Merge the two "Existing paths checked" tables: one row per new item, keeping the row that names an existing piece.
- The verdict is REQUEST_CHANGES if the merged review has any P0 or P1 finding.
- Publish one review.

## 5. After a code owner review

When a code owner blocks a duplicate that the automated review passed, add the case to [reuse examples](reuse-examples.md) in the PR that fixes it, under its kind: the new piece, the existing one with its path, and the search that finds it.

[engine-review-learn](../../../../.claude/skills/engine-review-learn/SKILL.md) adds the code owner's new findings to the past findings and the review exam, and measures rule changes on that exam before proposing them.
