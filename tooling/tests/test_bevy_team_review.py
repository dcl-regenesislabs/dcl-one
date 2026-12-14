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
            "headRefOid": "current",
            "changedFiles": 1,
            "isDraft": False,
            "author": {"login": "mikhail-dcl"},
        }
        self.project = {42: "47fc9ee4"}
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

    def record(self, login, app=None):
        self.comments.append({
            "body": f"<!-- bevy-team-review: {login} -->",
            "performed_via_github_app": {"slug": app or self.app},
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
        with patch.object(review.secrets, "choice", return_value="dalkia") as choose:
            status, writes = self.evaluate()
        choose.assert_called_once_with(["alejandro-jimenez-dcl", "dalkia"])
        self.assertEqual(status.state, "pending")
        self.assertEqual(writes[0][0], "issues/42/comments")
        self.assertIn("<!-- bevy-team-review: dalkia -->", writes[0][2])
        self.assertEqual(writes[1], ("pulls/42/requested_reviewers", "-f", "reviewers[]=dalkia"))

        self.record("dalkia")
        self.requested.append({"login": "dalkia"})
        self.project[42] = "98236657"
        with patch.object(review.secrets, "choice") as choose:
            status, writes = self.evaluate()
        choose.assert_not_called()
        self.assertIn("dalkia", status.description)
        self.assertEqual(writes, [])

    def test_requires_selected_person_on_current_revision(self):
        self.record("dalkia")
        self.decision("robtfm")
        self.decision("alejandro-jimenez-dcl")
        self.decision("dalkia", sha="previous")
        self.assertEqual(self.evaluate()[0].state, "pending")
        self.decision("dalkia")
        self.decision("dalkia", state="COMMENTED")
        self.assertEqual(self.evaluate(), (review.Status("success", "Approved by dalkia"), []))
        self.decision("dalkia", state="DISMISSED")
        status, writes = self.evaluate()
        self.assertEqual(status.state, "pending")
        self.assertEqual(writes, [("pulls/42/requested_reviewers", "-f", "reviewers[]=dalkia")])

    def test_waits_until_project_stage_and_retains_existing_assignment(self):
        self.project[42] = "f75ad846"
        self.assertEqual(self.evaluate(), (review.Status("pending", "Waiting for Ready for Team Review"), []))
        self.record("dalkia")
        self.decision("dalkia")
        self.assertEqual(self.evaluate()[0].state, "success")

    def test_outside_project_or_paths_passes_without_assigning(self):
        self.project.clear()
        self.assertEqual(self.evaluate(), (review.OUTSIDE, []))
        self.project[42] = "47fc9ee4"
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


if __name__ == "__main__":
    unittest.main()
