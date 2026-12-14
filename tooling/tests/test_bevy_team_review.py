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
        self.files = [{"filename": "rendering/bevy-explorer/source/crates/example/src/lib.rs"}]
        self.comments = []
        self.reviews = []
        self.requested = []
        self.paths = review.rust_paths()
        self.routes = {
            "pulls/42/files": self.files,
            "issues/42/comments": self.comments,
            "pulls/42/reviews": self.reviews,
        }

    def record(self, login, app=None, edited=False):
        self.comments.append({
            "body": f"<!-- bevy-team-review: {login} -->",
            "performed_via_github_app": {"slug": app or self.app},
            "created_at": "2026-12-14T00:00:00Z",
            "updated_at": "2026-12-14T00:01:00Z" if edited else "2026-12-14T00:00:00Z",
        })

    def decision(self, login, state="APPROVED", sha="current"):
        self.reviews.append({"user": {"login": login}, "state": state, "commit_id": sha})

    def evaluate(self, dry_run=False):
        with (
            patch.object(review, "pages", side_effect=lambda path: iter(self.routes[path])),
            patch.object(review, "api", return_value={"users": self.requested}),
            patch.object(review, "post") as writes,
        ):
            status = review.evaluate(self.pr, self.project, self.paths, self.app, dry_run)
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

    def test_edited_or_mismatched_app_assignment_blocks_approval(self):
        for name, edited in (("dalkia", True), ("unrelated-developer", False), ("alejandro-jimenez-dcl", False)):
            with self.subTest(name=name, edited=edited):
                self.comments.clear()
                self.record(name, edited=edited)
                self.decision(name)
                with self.assertRaises(ValueError):
                    self.evaluate()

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

    def test_outside_project_or_paths_passes_without_assigning(self):
        self.project.clear()
        self.assertEqual(self.evaluate(), (review.OUTSIDE, []))
        self.project[42] = "Ready for Team Review"
        self.files[:] = [{"filename": "rendering/bevy-explorer/source/Cargo.toml.bak"}]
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
        self.project.clear()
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
            review.reconcile(self.app, dry_run=False)
            writes.assert_not_called()
            creator["__typename"] = "User"
            review.reconcile(self.app, dry_run=False)
        self.assertEqual(writes.call_count, 1)

    def test_truncated_file_list_does_not_clear_required_review(self):
        self.pr["changedFiles"] = 3001
        self.files[:] = [{"filename": "outside-the-rust-area"}]
        self.assertEqual(self.evaluate()[0].state, "error")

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
