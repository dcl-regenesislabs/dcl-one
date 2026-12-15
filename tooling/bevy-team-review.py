#!/usr/bin/env python3
"""Reconcile the Bevy project review rotation and its required commit status."""

import argparse
from collections import defaultdict
from dataclasses import dataclass
import hmac
import json
import os
from pathlib import Path
from random import Random
import re
import subprocess
import sys
import time

REPOSITORY = "decentraland/dcl-one"
REVIEWERS = ("alejandro-jimenez-dcl", "mikhail-dcl", "dalkia")
STATUS_CONTEXT = "Bevy Rust team review"
TEAM_REVIEW_OR_LATER = {"Ready for Team Review", "Ready for Final Signoff", "Ready to Merge"}
ASSIGNMENT = re.compile(r"<!-- bevy-team-review: ([a-z0-9-]+) ([a-f0-9]{64}) -->")
APPROVAL_STATES = {"APPROVED", "CHANGES_REQUESTED", "DISMISSED"}
SUBMITTED_STATES = APPROVAL_STATES | {"COMMENTED"}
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
        files(first: 25) {
          pageInfo { hasNextPage }
          nodes { path changeType }
        }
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


def pages(endpoint, *fields):
    for page in api(f"repos/{REPOSITORY}/{endpoint}", "--paginate", "--slurp", "--method", "GET",
                    "-F", "per_page=100", *fields):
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
    paths = [path.removeprefix("/") for area in data["areas"] if area["id"] == "explorer-rust"
             for path in area["paths"]]
    if any(any(char in path for char in "*?[") for path in paths):
        raise ValueError("The explorer-rust area must use exact paths or directory prefixes.")
    return paths


def touches_rust(files, paths):
    for file in files:
        for name in (file["filename"], file.get("previous_filename", "")):
            if any(name.startswith(path) if path.endswith("/") else name == path for path in paths):
                return True
    return False


def rust_scope(pr, paths):
    files = pr.get("files")
    if files is not None:
        if touches_rust(({"filename": file["path"]} for file in files["nodes"]), paths):
            return True
        # GraphQL provides the new path only. REST supplies previous_filename for renames.
        if (not files["pageInfo"]["hasNextPage"]
                and len(files["nodes"]) == pr["changedFiles"]
                and all(file["changeType"] not in {"RENAMED", "COPIED"} for file in files["nodes"])):
            return False
    endpoint = f"pulls/{pr['number']}"
    rest_files = list(pages(f"{endpoint}/files"))
    if api(f"repos/{REPOSITORY}/{endpoint}")["head"]["sha"] != pr["headRefOid"]:
        raise ValueError("The pull request head changed while reading its changed files.")
    if touches_rust(rest_files, paths):
        return True
    if pr["changedFiles"] > 3000:
        return None
    return False


def draw_reviewer(pr_id, author, key):
    eligible = sorted(login for login in REVIEWERS if login != author)
    seed = hmac.digest(key, f"review-draw:{pr_id}".encode(), "sha256")
    return Random(seed).choice(eligible)


def assignment_signature(pr_id, login, key):
    return hmac.digest(key, f"review-assignment:{pr_id}:{login}".encode(), "sha256").hex()


def assigned_reviewer(comments, app_slug, pr_id, key):
    reviewers = set()
    for comment in comments:
        user = comment.get("user") or {}
        if (user.get("type") != "Bot" or user.get("login") != f"{app_slug}[bot]"
                or (comment.get("performed_via_github_app") or {}).get("slug") != app_slug):
            continue
        body = comment["body"]
        if "<!-- bevy-team-review:" not in body:
            continue
        match = ASSIGNMENT.search(body)
        if not match or not hmac.compare_digest(match[2], assignment_signature(pr_id, match[1], key)):
            raise ValueError("The App's reviewer selection has an invalid signature.")
        reviewers.add(match[1])
    if len(reviewers) > 1:
        raise ValueError("The App recorded conflicting reviewer selections.")
    return next(iter(reviewers), None)


@dataclass(frozen=True)
class Status:
    state: str
    description: str


OUTSIDE = Status("success", "No Bevy Rust team review required")
PROJECT_UNAVAILABLE = Status("error", "Could not read Project 133")
PULLS_UNAVAILABLE = Status("error", "Could not refresh pull request data")


def evaluate(pr, project, paths, app_slug, key, dry_run):
    number = pr["number"]
    if not pr["changedFiles"]:
        return OUTSIDE
    scope = rust_scope(pr, paths)
    if scope is None:
        return Status("error", "Changed file list exceeds GitHub's 3,000-file limit")
    if not scope:
        return OUTSIDE
    if project is None:
        return PROJECT_UNAVAILABLE
    if number not in project:
        return Status("pending", "Add or restore this pull request in Project 133")
    if key is None:
        if project[number] not in TEAM_REVIEW_OR_LATER:
            return Status("pending", "Waiting for Ready for Team Review or an existing assignment")
        return Status("pending", "Assignment key required to preview the reviewer")

    pr_id = pr["id"]
    reviewer = assigned_reviewer(pages(f"issues/{number}/comments"), app_slug, pr_id, key)
    author = ((pr["author"] or {}).get("login") or "").lower()
    if reviewer is not None and reviewer == author:
        raise ValueError("The recorded reviewer is the pull request author.")
    if reviewer is None:
        if project[number] not in TEAM_REVIEW_OR_LATER:
            return Status("pending", "Waiting for Ready for Team Review")
        reviewer = draw_reviewer(pr_id, author, key)
        if not dry_run:
            signature = assignment_signature(pr_id, reviewer, key)
            body = (f"<!-- bevy-team-review: {reviewer} {signature} -->\n"
                    f"The Bevy Rust team review for this pull request is assigned to `{reviewer}`.")
            post(f"issues/{number}/comments", "-f", f"body={body}")

    reviews = [
        review for review in pages(f"pulls/{number}/reviews")
        if (review.get("user") or {}).get("login", "").lower() == reviewer
        and review["state"] in SUBMITTED_STATES
    ]
    decision = next((review for review in reversed(reviews) if review["state"] in APPROVAL_STATES), {})
    head = pr["headRefOid"]
    if decision.get("commit_id") == head and decision["state"] == "APPROVED":
        return Status("success", f"Approved by {reviewer}")
    response = next((review for review in reversed(reviews) if review.get("commit_id") == head), {})
    if not dry_run and not pr["isDraft"] and response.get("state") in (None, "DISMISSED"):
        requested = api(f"repos/{REPOSITORY}/pulls/{number}/requested_reviewers")
        if all(user["login"].lower() != reviewer.lower() for user in requested["users"]):
            post(f"pulls/{number}/requested_reviewers", "-f", f"reviewers[]={reviewer}")
    return Status("pending", f"Waiting for {reviewer} to approve this revision")


def current_status(pr, app_slug):
    commits = (pr.get("commits") or {}).get("nodes") or []
    if not commits:
        return None
    commit = (commits[0] or {}).get("commit") or {}
    if commit.get("oid") != pr["headRefOid"]:
        return None
    context = (commit.get("status") or {}).get("context")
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


def publish(sha, status):
    post(f"statuses/{sha}", "-f", f"context={STATUS_CONTEXT}", "-f",
         f"state={status.state}", "-f", f"description={status.description}")


def invalidate_prior_approvals(app_slug):
    # The REST listing is independent of the GraphQL PR snapshot. Only invalidate statuses
    # that could have granted a merge based on an approval we can no longer verify.
    heads = {pr["head"]["sha"] for pr in pages("pulls", "-f", "state=open", "-f", "base=main")}
    for sha in sorted(heads):
        try:
            # The combined REST status omits creator information. The status history
            # includes it and orders the latest status first.
            for status in pages(f"commits/{sha}/statuses"):
                creator = status.get("creator") or {}
                if (status["context"] == STATUS_CONTEXT and creator.get("type") == "Bot"
                        and creator["login"].removesuffix("[bot]") == app_slug):
                    if status["state"] == "success" and status["description"] != OUTSIDE.description:
                        publish(sha, PULLS_UNAVAILABLE)
                    break
        except Exception as error:
            print(f"Could not invalidate status on {sha}: {getattr(error, 'stderr', None) or error}",
                  file=sys.stderr)


def reconcile(app_slug, key, dry_run):
    paths = rust_paths()
    if not paths:
        raise ValueError("The explorer-rust area has no ownership paths.")
    try:
        prs = list(open_pulls())
        if any(not pr or not pr.get("headRefOid") or not pr.get("number") for pr in prs):
            raise ValueError("The pull request snapshot is missing PR identities.")
    except Exception as error:
        if not dry_run:
            try:
                invalidate_prior_approvals(app_slug)
            except Exception as fallback_error:
                print(f"REST fallback failed: {getattr(fallback_error, 'stderr', None) or fallback_error}",
                      file=sys.stderr)
        raise SystemExit(f"Could not read pull requests: {getattr(error, 'stderr', None) or error}") from error

    failures = []
    try:
        project = project_statuses()
    except Exception as error:
        project = None
        failures.append(f"Could not read Project 133: {getattr(error, 'stderr', None) or error}")

    by_head = defaultdict(list)
    for pr in prs:
        try:
            status = evaluate(pr, project, paths, app_slug, key, dry_run)
        except Exception as error:
            print(f"PR #{pr['number']}: {getattr(error, 'stderr', None) or error}", file=sys.stderr)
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
                publish(sha, status)
            except Exception as error:
                failures.append(f"Status for PR #{pr['number']}: {getattr(error, 'stderr', None) or error}")
    print(f"Evaluated {sum(map(len, by_head.values()))} open pull requests.")
    if failures:
        raise SystemExit("\n".join(failures))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--dry-run", action="store_true", help="Read GitHub without changing any PRs.")
    options = parser.parse_args()
    app_slug = os.environ.get("BEVY_REVIEW_APP_SLUG")
    secret = os.environ.pop("BEVY_REVIEW_ASSIGNMENT_KEY", "").strip()
    if not options.dry_run and (not app_slug or not secret):
        parser.error("Set BEVY_REVIEW_APP_SLUG and BEVY_REVIEW_ASSIGNMENT_KEY.")
    if secret and not re.fullmatch(r"[0-9a-fA-F]{64}", secret):
        parser.error("BEVY_REVIEW_ASSIGNMENT_KEY must be a 32-byte hex secret.")
    key = bytes.fromhex(secret) if secret and app_slug else None
    reconcile(app_slug or "dry-run", key, options.dry_run)


if __name__ == "__main__":
    main()
