#!/usr/bin/env python3
"""Reconcile the Bevy project review rotation and its required commit status."""

import argparse
from collections import defaultdict
from dataclasses import dataclass
import json
import os
from pathlib import Path
from random import Random
import re
import subprocess
import time

REPOSITORY = "decentraland/dcl-one"
REVIEWERS = ("alejandro-jimenez-dcl", "mikhail-dcl", "dalkia")
STATUS_CONTEXT = "Bevy Rust team review"
TEAM_REVIEW_OR_LATER = {"Ready for Team Review", "Ready for Final Signoff", "Ready to Merge"}
ASSIGNMENT = re.compile(r"<!-- bevy-team-review: ([a-zA-Z0-9-]+) -->")
APPROVAL_STATES = {"APPROVED", "CHANGES_REQUESTED", "DISMISSED"}
PROJECT_QUERY = """
query($endCursor: String) {
  organization(login: "decentraland") {
    projectV2(number: 133) {
      items(first: 100, after: $endCursor) {
        pageInfo { hasNextPage endCursor }
        nodes {
          isArchived
          fieldValueByName(name: "Status") {
            ... on ProjectV2ItemFieldSingleSelectValue { name }
          }
          content {
            ... on PullRequest { number repository { nameWithOwner } }
          }
        }
      }
    }
  }
}
"""
PULLS_QUERY = """
query($endCursor: String, $context: String!) {
  repository(owner: "decentraland", name: "dcl-one") {
    pullRequests(states: OPEN, baseRefName: "main", first: 100, after: $endCursor) {
      pageInfo { hasNextPage endCursor }
      nodes {
        id number headRefOid isDraft changedFiles
        author { login }
        commits(last: 1) {
          nodes {
            commit {
              oid
              status {
                context(name: $context) { state description creator { __typename login } }
              }
            }
          }
        }
      }
    }
  }
}
"""


def api(endpoint, *arguments):
    result = subprocess.run(
        ["gh", "api", endpoint, *arguments],
        check=True,
        capture_output=True,
        encoding="utf-8",
        timeout=60,
    )
    return json.loads(result.stdout) if result.stdout.strip() else None


def pages(endpoint):
    for page in api(f"repos/{REPOSITORY}/{endpoint}", "--paginate", "--slurp", "--method", "GET",
                    "-F", "per_page=100"):
        yield from page


def post(endpoint, *fields):
    # Space writes to stay below GitHub's secondary limit during the initial rollout.
    try:
        return api(f"repos/{REPOSITORY}/{endpoint}", "--method", "POST", *fields)
    finally:
        time.sleep(1)


def project_statuses():
    responses = api("graphql", "--paginate", "--slurp", "-f", f"query={PROJECT_QUERY}")
    statuses = {}
    for response in responses:
        project = response["data"]["organization"]["projectV2"]
        if project is None:
            raise ValueError("Project 133 is unavailable to the integration.")
        for item in project["items"]["nodes"]:
            pr = item["content"] or {}
            if not item["isArchived"] and pr.get("repository", {}).get("nameWithOwner") == REPOSITORY:
                statuses[pr["number"]] = (item["fieldValueByName"] or {}).get("name")
    return statuses


def open_pulls():
    responses = api(
        "graphql", "--paginate", "--slurp", "-f", f"query={PULLS_QUERY}",
        "-f", f"context={STATUS_CONTEXT}",
    )
    for response in responses:
        yield from response["data"]["repository"]["pullRequests"]["nodes"]


def rust_paths():
    root = Path(__file__).resolve().parents[1]
    data = json.loads((root / "ownership.json").read_text(encoding="utf-8"))
    return [path.removeprefix("/") for area in data["areas"] if area["id"] == "explorer-rust"
            for path in area["paths"]]


def touches_rust(files, paths):
    for file in files:
        for name in (file["filename"], file.get("previous_filename", "")):
            if any(name.startswith(path) if path.endswith("/") else name == path for path in paths):
                return True
    return False


def assigned_reviewer(comments, app_slug):
    reviewers = set()
    for comment in comments:
        if (comment.get("performed_via_github_app") or {}).get("slug") != app_slug:
            continue
        if match := ASSIGNMENT.search(comment["body"]):
            if not comment.get("created_at") or comment["created_at"] != comment.get("updated_at"):
                raise ValueError("The App's reviewer selection was edited.")
            login = match[1].lower()
            if login not in REVIEWERS:
                raise ValueError(f"Recorded reviewer {login} is outside the rotation.")
            reviewers.add(login)
    if len(reviewers) > 1:
        raise ValueError("The App recorded conflicting reviewer selections.")
    return next(iter(reviewers), None)


def latest_decision(reviews, reviewer):
    return next(
        (review for review in reversed(reviews)
         if (review.get("user") or {}).get("login", "").lower() == reviewer.lower()
         and review["state"] in APPROVAL_STATES),
        {},
    )


@dataclass(frozen=True)
class Status:
    state: str
    description: str


OUTSIDE = Status("success", "No Bevy Rust team review required")


def evaluate(pr, project, paths, app_slug, dry_run):
    number = pr["number"]
    if number not in project or not pr["changedFiles"]:
        return OUTSIDE
    if not touches_rust(pages(f"pulls/{number}/files"), paths):
        if pr["changedFiles"] > 3000:
            return Status("error", "Changed file list exceeds GitHub's 3,000-file limit")
        return OUTSIDE

    reviewer = assigned_reviewer(pages(f"issues/{number}/comments"), app_slug)
    author = ((pr["author"] or {}).get("login") or "").lower()
    eligible = [name for name in REVIEWERS if name != author]
    # Seed the draw with the immutable PR ID so an edited or deleted comment cannot change it.
    selected = Random(pr["id"]).choice(eligible)
    if reviewer is not None and reviewer != selected:
        raise ValueError("The recorded reviewer does not match the pull request's selection.")
    if reviewer is None:
        if project[number] not in TEAM_REVIEW_OR_LATER:
            return Status("pending", "Waiting for Ready for Team Review")
        reviewer = selected
        if not dry_run:
            body = (f"<!-- bevy-team-review: {reviewer} -->\n"
                    f"The Bevy Rust team review for this pull request is assigned to `{reviewer}`.")
            post(f"issues/{number}/comments", "-f", f"body={body}")

    decision = latest_decision(list(pages(f"pulls/{number}/reviews")), reviewer)
    reviewed_head = decision.get("commit_id") == pr["headRefOid"]
    if reviewed_head and decision["state"] == "APPROVED":
        return Status("success", f"Approved by {reviewer}")
    if not dry_run and not pr["isDraft"] and (not reviewed_head or decision["state"] == "DISMISSED"):
        requested = api(f"repos/{REPOSITORY}/pulls/{number}/requested_reviewers")
        if all(user["login"].lower() != reviewer.lower() for user in requested["users"]):
            post(f"pulls/{number}/requested_reviewers", "-f", f"reviewers[]={reviewer}")
    return Status("pending", f"Waiting for {reviewer} to approve this revision")


def current_status(pr, app_slug):
    commits = pr["commits"]["nodes"]
    if not commits or commits[0]["commit"]["oid"] != pr["headRefOid"]:
        return None
    context = (commits[0]["commit"]["status"] or {}).get("context")
    if not context:
        return None
    creator = context["creator"] or {}
    if creator.get("__typename") == "Bot" and creator["login"].removesuffix("[bot]") == app_slug:
        return Status(context["state"].lower(), context["description"])
    return None


def combined_status(statuses):
    # GitHub applies a commit status to every PR at that SHA.
    if len(statuses) == 1:
        return statuses[0]
    for state in ("error", "pending"):
        if any(status.state == state for status in statuses):
            return Status(state, "Waiting for Bevy Rust review checks on PRs sharing this revision")
    return Status("success", "All PRs sharing this revision satisfy the team review check")


def reconcile(app_slug, dry_run):
    project = project_statuses()
    paths = rust_paths()
    if not paths:
        raise ValueError("The explorer-rust area has no ownership paths.")
    by_head = defaultdict(list)
    errors = []
    for pr in open_pulls():
        try:
            status = evaluate(pr, project, paths, app_slug, dry_run)
        except (subprocess.SubprocessError, ValueError) as error:
            errors.append(f"PR #{pr['number']}: {getattr(error, 'stderr', None) or error}")
            status = Status("error", "Could not verify the Bevy Rust reviewer")
        by_head[pr["headRefOid"]].append((pr, status))

    for sha, entries in by_head.items():
        pr, _ = entries[0]
        status = combined_status([item for _, item in entries])
        if dry_run:
            if any(item != OUTSIDE for _, item in entries):
                print(f"PR {', '.join(str(p['number']) for p, _ in entries)}: {status.description}")
        elif status != current_status(pr, app_slug):
            try:
                post(f"statuses/{sha}", "-f", f"context={STATUS_CONTEXT}", "-f",
                     f"state={status.state}", "-f", f"description={status.description}")
            except subprocess.SubprocessError as error:
                errors.append(f"Status for PR #{pr['number']}: {getattr(error, 'stderr', None) or error}")
    print(f"Evaluated {sum(map(len, by_head.values()))} open pull requests.")
    if errors:
        raise SystemExit("\n".join(errors))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--dry-run", action="store_true", help="Read GitHub without changing any PRs.")
    options = parser.parse_args()
    app_slug = os.environ.get("BEVY_REVIEW_APP_SLUG")
    if not app_slug and not options.dry_run:
        parser.error("BEVY_REVIEW_APP_SLUG must identify the App creating the statuses.")
    reconcile(app_slug or "dry-run", options.dry_run)


if __name__ == "__main__":
    main()
