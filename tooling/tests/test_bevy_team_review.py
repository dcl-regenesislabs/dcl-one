import importlib.util
from pathlib import Path
import sys
import unittest
from unittest.mock import patch


SCRIPT = Path(__file__).resolve().parents[1] / "bevy-team-review.py"
SPEC = importlib.util.spec_from_file_location("bevy_team_review", SCRIPT)
review = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = review
SPEC.loader.exec_module(review)


class TeamReviewTests(unittest.TestCase):
    def setUp(self):
        self.pr = {
            "number": 42,
            "id": "PR_test_review",
            "headRefOid": "current",
            "changedFiles": 1,
            "isDraft": False,
            "author": {"login": "mikhail-dcl"},
        }
        self.project = {42: "Ready for Team Review"}
        self.app = "bevy-review"
        self.key = b"R" * 32
        self.files = [{"filename": "rendering/bevy-explorer/source/crates/example/src/lib.rs"}]
        self.comments = []
        self.reviews = []
        self.requested = []
        self.rest_head = self.pr["headRefOid"]
        self.paths = review.rust_paths()
        self.routes = {
            "pulls/42/files": self.files,
            "issues/42/comments": self.comments,
            "pulls/42/reviews": self.reviews,
        }

    def record(self, login, app=None, signed_for=None, signed_login=None):
        signature = review.assignment_signature(signed_for or self.pr["id"], signed_login or login, self.key)
        self.comments.append({
            "body": f"<!-- bevy-team-review: {login} {signature} -->",
            "performed_via_github_app": {"slug": app or self.app},
            "user": {"type": "Bot", "login": f"{app or self.app}[bot]"},
        })

    def decision(self, login, state="APPROVED", sha="current"):
        self.reviews.append({"user": {"login": login}, "state": state, "commit_id": sha})

    def evaluate(self, dry_run=False):
        def api_response(endpoint):
            if endpoint.endswith("/requested_reviewers"):
                return {"users": self.requested}
            return {"head": {"sha": self.rest_head}}

        with (
            patch.object(review, "pages", side_effect=lambda path: iter(self.routes[path])),
            patch.object(review, "api", side_effect=api_response),
            patch.object(review, "post") as writes,
        ):
            status = review.evaluate(self.pr, self.project, self.paths, self.app, self.key, dry_run)
        return status, [call.args for call in writes.call_args_list]

    def test_selects_from_pool_once_excluding_author(self):
        self.record("mikhail-dcl", app="untrusted-app")
        status, writes = self.evaluate()
        self.assertEqual(status.state, "pending")
        self.assertEqual(writes[0][0], "issues/42/comments")
        chosen = review.ASSIGNMENT.search(writes[0][2])[1]
        self.assertIn(chosen, {"alejandro-jimenez-dcl", "dalkia"})
        self.assertEqual(writes[1], ("pulls/42/requested_reviewers", "-f", f"reviewers[]={chosen}"))
        self.assertEqual(self.evaluate(), (status, writes))

        self.record(chosen)
        self.requested.append({"login": chosen.upper()})
        self.project[42] = "Ready for Final Signoff"
        status, writes = self.evaluate()
        self.assertIn(chosen, status.description)
        self.assertEqual(writes, [])

    def test_invalid_assignment_signature_blocks_approval(self):
        self.record("dalkia", signed_for="PR_other_review")
        self.decision("dalkia")
        with self.assertRaisesRegex(ValueError, "invalid signature"):
            self.evaluate()
        self.comments.clear()
        self.record("alejandro-jimenez-dcl", signed_login="dalkia")
        self.decision("alejandro-jimenez-dcl")
        with self.assertRaisesRegex(ValueError, "invalid signature"):
            self.evaluate()

    def test_user_comment_posted_through_app_cannot_block_assignment(self):
        self.record("alejandro-jimenez-dcl", signed_for="PR_other_review")
        self.comments[0]["user"] = {"type": "User", "login": "someone"}
        self.record("dalkia")
        self.decision("dalkia")
        self.assertEqual(self.evaluate(), (review.Status("success", "Approved by dalkia"), []))

    def test_existing_assignment_survives_roster_changes_and_cosmetic_comment_edits(self):
        self.record("dalkia")
        self.comments[0]["body"] += "\nCorrected the visible text."
        self.decision("dalkia")
        with patch.object(review, "REVIEWERS", ("alejandro-jimenez-dcl", "mikhail-dcl")):
            self.assertEqual(self.evaluate(), (review.Status("success", "Approved by dalkia"), []))

    def test_author_excluded_across_draws(self):
        for author in review.REVIEWERS:
            for number in range(30):
                with self.subTest(author=author, number=number):
                    self.assertNotEqual(review.draw_reviewer(f"PR_{number}", author, self.key), author)

    def test_requires_selected_person_on_current_revision(self):
        self.record("dalkia")
        self.decision("robtfm")
        self.decision("alejandro-jimenez-dcl")
        self.decision("dalkia", sha="previous")
        self.assertEqual(self.evaluate()[0].state, "pending")
        self.decision("Dalkia")
        self.decision("dalkia", state="COMMENTED")
        self.assertEqual(self.evaluate(), (review.Status("success", "Approved by dalkia"), []))
        self.decision("dalkia", state="CHANGES_REQUESTED")
        self.assertEqual(self.evaluate()[0].state, "pending")
        self.decision("dalkia", state="DISMISSED")
        status, writes = self.evaluate()
        self.assertEqual(status.state, "pending")
        self.assertEqual(writes, [("pulls/42/requested_reviewers", "-f", "reviewers[]=dalkia")])

    def test_waits_until_project_stage_and_retains_existing_assignment(self):
        self.project[42] = "Work In Progress"
        self.assertEqual(self.evaluate(), (review.Status("pending", "Waiting for Ready for Team Review"), []))
        self.record("dalkia")
        self.decision("dalkia")
        self.assertEqual(self.evaluate()[0].state, "success")

    def test_comment_only_review_stays_pending_without_another_review_request(self):
        self.record("dalkia")
        self.decision("dalkia", state="COMMENTED")
        status, writes = self.evaluate()
        self.assertEqual(status.state, "pending")
        self.assertEqual(writes, [])

    def test_rust_pull_request_requires_project_membership(self):
        self.project.clear()
        self.assertEqual(self.evaluate(), (review.Status("pending", "Add or restore this pull request in Project 133"), []))

    def test_outside_paths_pass_without_assigning_and_renames_stay_in_scope(self):
        self.project.clear()
        self.files[:] = [{"filename": "rendering/bevy-explorer/source/Cargo.toml.bak"}]
        self.assertEqual(self.evaluate(), (review.OUTSIDE, []))
        self.project[42] = "Ready for Team Review"
        self.pr["files"] = {
            "pageInfo": {"hasNextPage": False},
            "nodes": [{"path": self.files[0]["filename"], "changeType": "RENAMED"}],
        }
        self.files[0]["previous_filename"] = "rendering/bevy-explorer/README.md"
        self.assertEqual(self.evaluate(), (review.OUTSIDE, []))
        self.files[0]["previous_filename"] = "rendering/bevy-explorer/source/Cargo.toml"
        self.assertEqual(self.evaluate(dry_run=True)[0].state, "pending")

    def test_draft_and_dry_run_do_not_request_reviews(self):
        self.pr["isDraft"] = True
        self.assertEqual([call[0] for call in self.evaluate()[1]], ["issues/42/comments"])
        self.pr["isDraft"] = False
        self.assertEqual(self.evaluate(dry_run=True)[1], [])

    def test_shared_commit_stays_blocked_if_either_pr_needs_approval(self):
        status = review.combined_status([review.OUTSIDE, review.Status("pending", "Waiting")])
        self.assertEqual(status.state, "pending")

    def test_reconcile_deduplicates_status_from_graphql_bot(self):
        self.pr["changedFiles"] = 0
        creator = {"__typename": "Bot", "login": self.app}
        self.pr["commits"] = {"nodes": [{"commit": {
            "oid": self.pr["headRefOid"],
            "status": {"context": {
                "state": "SUCCESS", "description": review.OUTSIDE.description, "creator": creator,
            }},
        }}]}
        with (
            patch.object(review, "open_pulls", return_value=[self.pr]),
            patch.object(review, "project_statuses", return_value=self.project),
            patch.object(review, "post") as writes,
        ):
            review.reconcile(self.app, self.key, dry_run=False)
            writes.assert_not_called()
            creator["__typename"] = "User"
            review.reconcile(self.app, self.key, dry_run=False)
        self.assertEqual(writes.call_count, 1)

    def test_truncated_file_list_does_not_clear_required_review(self):
        self.pr["changedFiles"] = 3001
        self.files[:] = [{"filename": "outside-the-rust-area"}]
        self.assertEqual(self.evaluate()[0].state, "error")

    def test_rest_file_fallback_rejects_a_diff_from_a_newer_head(self):
        self.files[:] = [{"filename": "outside-the-rust-area"}]
        self.rest_head = "new-head"
        with self.assertRaisesRegex(ValueError, "head changed"):
            self.evaluate()

    def test_rejects_unsupported_codeowner_path_glob(self):
        data = {"areas": [{"id": "explorer-rust", "paths": ["/rendering/bevy-explorer/*.rs"]}]}
        with patch.object(review.json, "loads", return_value=data):
            with self.assertRaisesRegex(ValueError, "exact paths or directory prefixes"):
                review.rust_paths()

    def test_project_outage_blocks_rust_prs_and_reports_failed_run(self):
        with (
            patch.object(review, "open_pulls", return_value=[self.pr]),
            patch.object(review, "pages", return_value=iter(self.files)),
            patch.object(review, "api", return_value={"head": {"sha": self.rest_head}}),
            patch.object(review, "project_statuses", side_effect=ValueError("project unavailable")),
            patch.object(review, "current_status", return_value=review.Status("success", "Approved by dalkia")),
            patch.object(review, "publish") as publish,
        ):
            with self.assertRaisesRegex(SystemExit, "Could not read Project 133"):
                review.reconcile(self.app, self.key, dry_run=False)
        publish.assert_called_once_with("current", review.PROJECT_UNAVAILABLE)

    def test_unexpected_pr_error_preserves_other_pr_statuses(self):
        other = dict(self.pr, number=43, headRefOid="other", changedFiles=0)
        with (
            patch.object(review, "open_pulls", return_value=[self.pr, other]),
            patch.object(review, "pages", side_effect=KeyError("malformed response")),
            patch.object(review, "project_statuses", return_value=self.project),
            patch.object(review, "current_status", return_value=None),
            patch.object(review, "publish") as publish,
        ):
            review.reconcile(self.app, self.key, dry_run=False)
        self.assertEqual([call.args for call in publish.call_args_list], [
            ("current", review.Status("error", "Could not verify the Bevy Rust reviewer")),
            ("other", review.OUTSIDE),
        ])

    def test_pull_snapshot_failure_invalidates_a_previously_passing_review(self):
        pulls = [{"head": {"sha": sha}} for sha in ("approved", "outside", "invalidated")]
        creator = {"type": "Bot", "login": f"{self.app}[bot]"}
        success = {"context": review.STATUS_CONTEXT, "state": "success", "creator": creator,
                   "description": "Approved by dalkia"}

        responses = {
            "pulls": pulls,
            "commits/approved/statuses": [dict(success, creator={"type": "User", "login": "other"}), success],
            "commits/outside/statuses": [dict(success, description=review.OUTSIDE.description)],
            "commits/invalidated/statuses": [dict(success, state="error"), success],
        }

        with (
            patch.object(review, "open_pulls", side_effect=ValueError("pull snapshot unavailable")),
            patch.object(review, "pages", side_effect=lambda route, *fields: responses[route]),
            patch.object(review, "publish") as publish,
        ):
            with self.assertRaisesRegex(SystemExit, "Could not read pull requests"):
                review.reconcile(self.app, self.key, dry_run=False)
        publish.assert_called_once_with("approved", review.PULLS_UNAVAILABLE)

    def test_project_parser_keeps_only_active_items_in_this_repository(self):
        def item(number, repo, archived=False):
            return {
                "isArchived": archived,
                "fieldValueByName": {"name": "Ready for Team Review"},
                "content": {"number": number, "repository": {"nameWithOwner": repo}},
            }

        items = [item(42, review.REPOSITORY), item(43, review.REPOSITORY, archived=True),
                 item(44, "decentraland/other")]
        response = {"data": {"organization": {"projectV2": {"items": {"nodes": items}}}}}
        with patch.object(review, "api", return_value=[response]):
            self.assertEqual(review.project_statuses(), self.project)


if __name__ == "__main__":
    unittest.main()
