# Bevy Rust team review

[Project 133](https://github.com/orgs/decentraland/projects/133) uses a three-person review rotation for open `dcl-one` pull requests targeting `main` that touch the `explorer-rust` paths in `ownership.json`. Add or restore a matching PR to the project before it can pass the team review check. When it reaches **Ready for Team Review**, the workflow draws one reviewer using the PR ID and a private key, excluding the author. PRs already in a later review stage are eligible on the first run.

The GitHub App signs and records the choice on the PR and requests that person's review. Changes to the roster affect new assignments. Existing signed assignments survive status moves, pushes, and edits to the visible comment text. If a marker is damaged or its reviewer is unavailable, a maintainer can delete the App comment to draw again from the current roster. With the same key and roster, the PR gets the same reviewer. A replacement PR gets its own draw.

The **Bevy Rust team review** status requires approval on the current revision from the selected developer. GitHub also applies the existing code-owner protection. A PR that leaves the active project stays pending until it returns. PRs outside the Rust paths pass the rotation status. PRs sharing a head commit share the status and must each satisfy their applicable requirements.

## Enable the workflow

1. Install a dedicated Decentraland GitHub App on `dcl-one` with **Organization Projects: Read**, **Pull requests: Read and write**, and **Commit statuses: Read and write**. Use a repository Actions variable named `BEVY_REVIEW_APP_CLIENT_ID` for the App's client ID.
2. Use the `bevy-team-review` Actions environment restricted to `main`. Store the App key as `BEVY_REVIEW_APP_PRIVATE_KEY`. Keep a separate stable, randomly generated 32-byte hex key in `BEVY_REVIEW_ASSIGNMENT_KEY` for the draw and marker signatures. Replacing the assignment key invalidates existing markers, which then need to be re-created.
3. Run **Bevy Explorer / Team review** manually on `main`. Verify that the App publishes a successful status on an unrelated PR and that a qualifying PR stays pending until the selected developer approves. Confirm that a new push requires a fresh approval from the same person.
4. Add **Bevy Rust team review** as a required status check in a branch ruleset targeting `main`. Select the review App as the expected source and leave the ruleset's bypass list empty.

The workflow reconciles when a PR opens or its revision changes. Reviews submitted, edited, or dismissed on PRs from `dcl-one` also trigger it. The five-minute schedule reconciles fork reviews and project status changes. An organization webhook relay can send a repository dispatch of type `bevy-team-review` for faster project status updates. The workflow reads state directly from GitHub.

An unreadable project puts matching PRs in an error state. If the main PR query fails, the workflow uses GitHub's REST API to invalidate prior passing review statuses where possible. If GitHub cannot accept any updates, it retains the last status until reconciliation resumes.

Run `python3 tooling/bevy-team-review.py --dry-run` with an authenticated GitHub CLI to preview project and path eligibility. With the App slug in `BEVY_REVIEW_APP_SLUG` and the assignment key available as `BEVY_REVIEW_ASSIGNMENT_KEY`, the preview also verifies assignments and approvals.
