# Bevy Rust team review

[Project 133](https://github.com/orgs/decentraland/projects/133) uses a three-person review rotation for open `dcl-one` pull requests targeting `main` that touch the `explorer-rust` paths in `ownership.json`. When a PR reaches **Ready for Team Review**, the workflow randomly chooses one person from the rotation, excluding the author. PRs already in a later review stage are eligible when the workflow first runs. The GitHub App records the choice on the PR and requests that person's review. Later status changes and commits retain the choice.

The **Bevy Rust team review** status requires approval on the current revision from the selected developer. It stays pending before assignment and after a push or a dismissed approval. GitHub also applies the existing code-owner protection. PRs outside the project or Rust paths pass the rotation status. PRs sharing a head commit share the status and must each satisfy their applicable requirements.

## Enable the workflow

1. Install a dedicated Decentraland GitHub App on `dcl-one` with **Organization Projects: Read**, **Pull requests: Read and write**, and **Commit statuses: Read and write**. Use a repository Actions variable named `BEVY_REVIEW_APP_CLIENT_ID` for the App's client ID.
2. Create the `bevy-team-review` Actions environment. Restrict deployments to the `main` branch and store the App key as its `BEVY_REVIEW_APP_PRIVATE_KEY` secret.
3. Run **Bevy Explorer / Team review** manually on `main`. Verify that the App publishes a successful status on an unrelated PR and that a qualifying PR stays pending until the selected developer approves. Confirm that a new push requires a fresh approval from the same person.
4. Add **Bevy Rust team review** as a required status check in a branch ruleset targeting `main`. Select the review App as the expected source and leave the ruleset's bypass list empty.

The workflow reconciles every five minutes when GitHub Actions is available and when a PR opens or its revision changes. A submitted, dismissed, or superseded approval affects the merge status on the next successful reconciliation. GitHub can delay scheduled runs. An organization webhook relay can also send a repository dispatch of type `bevy-team-review` for project-item status changes and pull-request review updates. The workflow always reads the project and review state from GitHub.

Run `python3 tooling/bevy-team-review.py --dry-run` with an authenticated GitHub CLI to preview the decisions. Set `BEVY_REVIEW_APP_SLUG` to the installed App's slug to recognize existing selections in the preview.
