import json
from pathlib import Path
import runpy
import unittest

tool = runpy.run_path(str(Path(__file__).resolve().parents[1] / "index-rpc-duplicates.py"))


def event(seq, replica="a", **kwargs):
    values = dict(scope="main", replica=replica, seq=seq, at_ms=10 * seq, first=100, last=150,
                  network="matic", kind="attempt", filter="a" * 64, logs=0, elapsed_ms=4, ordinal=1)
    return values | kwargs


def analyze(*items, ttl=100):
    lines = ("INFO index_rpc_observation " + json.dumps(row) for row in items)
    return tool["summarize"](tool["records"](lines), ttl)


class TestDuplicateReads(unittest.TestCase):
    def test_order_retries_failed_attempts_and_duplicate_log_delivery(self):
        row = analyze(event(3, "b"), event(2, "b", ordinal=2), event(1, "b", logs=None),
                      event(0), event(3, "b"))[0]
        self.assertEqual((row["attempts"], row["successful_first_attempts"]), (4, 2))
        self.assertEqual((row["retries"], row["failed_attempts"]), (1, 1))
        self.assertEqual(row["cross_replica_exact"], 1)

    def test_scope_network_filter_and_ttl_isolation(self):
        for changes in [dict(scope="test"), dict(network="ethereum"), dict(filter="b" * 64),
                        dict(at_ms=101), dict(first=151, last=152)]:
            for report in analyze(event(0), event(1, "b", **changes)):
                self.assertEqual(report["cross_replica_exact"], 0)
                self.assertEqual(report["cross_replica_overlap_only"], 0)

    def test_overlap_and_exact_precedence(self):
        row = analyze(event(0), event(1), event(2, "b", first=150), event(3, "b"))[0]
        self.assertEqual(row["cross_replica_overlap_only"], 1)
        self.assertEqual(row["same_replica_exact"], 1)
        self.assertEqual(row["cross_replica_exact"], 1)

    def test_accepted_branches_never_inflate_attempts(self):
        def window(i, replica, branch="b", chain_id=137):
            return event(i, replica, kind="accepted", branch=branch * 64, chain_id=chain_id)
        row = analyze(window(0,"a"), window(1,"b","c"), window(2,"b",chain_id=80002), window(3,"b"))[0]
        self.assertEqual(row["attempts"], 0)
        self.assertEqual(row["accepted_windows"], 4)
        self.assertEqual(row["cross_replica_same_branch_windows"], 1)

    def test_restart_can_reuse_sequence_and_label(self):
        row = analyze(event(0, boot=100), event(0, boot=101, at_ms=1),
                      event(0, boot=101, at_ms=1))[0]
        self.assertEqual((row["replicas"], row["attempts"]), (2, 2))
        self.assertEqual(row["cross_replica_exact"], 1)
        with self.assertRaises(ValueError):
            analyze(event(0, boot=100), event(0, boot=100, logs=4))
        with self.assertRaises(ValueError):
            analyze(event(0, boot=True))

    def test_unrelated_json_is_skipped_but_marked_corruption_fails(self):
        lines = ['{"level":"INFO"}', 'plain text', json.dumps(event(1))]
        self.assertEqual(list(tool["records"](lines)), [event(1)])
        with self.assertRaises(ValueError):
            list(tool["records"](['index_rpc_observation {}']))

    def test_reused_replica_or_missing_capture_fails(self):
        with self.assertRaises(ValueError):
            analyze(event(1), event(1, logs=4))
        with self.assertRaises(ValueError):
            analyze()
        with self.assertRaises(ValueError):
            analyze(event(1, ordinal=0))


if __name__ == "__main__":
    unittest.main()
