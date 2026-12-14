"""Keep missing binaries and filtered tests from passing the handoff gate."""
import contextlib
import io
import os
from pathlib import Path
import runpy
import subprocess
import tempfile
import unittest
from unittest.mock import patch

MODULE = runpy.run_path(str(Path(__file__).resolve().parents[1] / "index-runtime-versions.py"))
compare = MODULE["compare"]


class Versions(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.old = Path(directory.name) / "baseline"
        self.new = Path(directory.name) / "candidate"
        self.old.touch()
        self.new.touch()
        env = patch.dict(os.environ, CATALYST_TEST_DATABASE_URL="postgres://localhost/postgres",
                         CATALYST_TEST_RUN_ID="inherited")
        env.start()
        self.addCleanup(env.stop)

    def test_requires_cluster(self):
        del os.environ["CATALYST_TEST_DATABASE_URL"]
        with self.assertRaisesRegex(ValueError, "disposable"):
            compare(self.old, self.new)

    def test_rejects_alias_of_same_build(self):
        self.new.unlink()
        self.new.symlink_to(self.old)
        with self.assertRaisesRegex(ValueError, "different"):
            compare(self.old, self.new)

    @patch("subprocess.run")
    def test_no_match_or_failure(self, run):
        with contextlib.redirect_stdout(io.StringIO()):
            for status, count in [(0, 0), (1, 1)]:
                run.return_value = subprocess.CompletedProcess([], status,
                    f"test result: ok. {count} passed; 0 failed; 0 ignored;")
                with self.assertRaisesRegex(ValueError, "did not run"):
                    compare(self.old, self.new)

    @patch("subprocess.run")
    def test_passes_baseline_to_exact_candidate_driver(self, run):
        run.return_value = subprocess.CompletedProcess([], 0,
            "test result: ok. 1 passed; 0 failed; 0 ignored;")
        with contextlib.redirect_stdout(io.StringIO()):
            compare(self.old, self.new)
        self.assertEqual(run.call_args.args[0][:4],
                         [self.new.resolve(), "--ignored", "--exact", MODULE["DRIVER"]])
        env = run.call_args.kwargs["env"]
        self.assertEqual(env["INDEX_BASELINE_TEST_BINARY"], str(self.old.resolve()))
        self.assertNotIn("CATALYST_TEST_RUN_ID", env)

    @patch("subprocess.run")
    def test_timeout_keeps_partial_output(self, run):
        for output in (b"partial trace", "partial trace"):
            run.side_effect = subprocess.TimeoutExpired([], 1, output=output)
            with contextlib.redirect_stderr(io.StringIO()) as log:
                with self.assertRaises(subprocess.TimeoutExpired):
                    compare(self.old, self.new)
            self.assertIn("partial trace", log.getvalue())

    @patch("subprocess.check_output")
    def test_build_pair_rejects_untrustworthy_inputs_before_building(self, git):
        for replies, reason in [(["?? untracked"], "clean checkout"),
                                (["", "same", "same"], "different commits"),
                                (["", "new", "old", "schemas/x"], "schema changes")]:
            git.side_effect = replies
            with self.assertRaisesRegex(ValueError, reason):
                MODULE["build_pair"]("base", self.old.parent, True)
