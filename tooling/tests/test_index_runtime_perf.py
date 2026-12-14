"""Exercise the runtime benchmark protocol without a database or Rust compilation."""
import contextlib
import io
import json
import os
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import patch

MODULE = runpy.run_path(str(Path(__file__).resolve().parents[1] / "index-runtime-perf.py"))
parse = MODULE["parse"]
compare = MODULE["compare"]
SUCCESS = "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 2757 filtered out;"
HEADS = ("idle_passes=50 shared_passes=49 post_fold_requests=134 "
         "independent_requests=200 saved=66")


def fixture(kind):
    rows = []
    for sample in range(11 if kind == "replay" else 56):
        for name, (blocks, logs) in MODULE["WORK"].items():
            row = dict(sample=sample, chain=137, indexer="committee", workload=name,
                       blocks=blocks, logs=logs, sql_calls=10, sql_wal_bytes=100,
                       http_requests=6, elapsed_us=999999 if sample == 0 else sample)
            if kind == "supervisor":
                row.update(startup_us=50, warmup=sample < 16)
            else:
                row.update(events_written=logs)
            rows.append(row)
    return rows


def output(kind, rows):
    prefix = "test " + MODULE["TESTS"][kind] + " ... "
    return prefix + "\n".join([json.dumps(row) for row in rows] + ["ok", SUCCESS])


class IndexRuntimePerfTests(unittest.TestCase):
    def test_preflight_rejects_missing_benchmarks_and_changed_measurement_code(self):
        index = """struct ScratchDb {}
fn state_over() {
    count_requests();
}
mod supervisor {
    async fn benchmark_shared_idle_heads() {}
    async fn benchmark_committee_supervisor() {}
    async fn measure_committee_supervisor() {
        start_timer();
    }
}
"""
        replay = """struct Replay {}
async fn events() {
}
async fn sql_cost() {
    count_calls();
}
async fn benchmark_committee_replay() {}
async fn measure_committee() {
}
"""
        for old_index, old_replay, problem in [
                (index.replace("benchmark_shared_idle_heads", "other"), replay, "lacks"),
                (index.replace("count_requests", "ignore_requests"), replay, "loopback RPC"),
                (index.replace("start_timer", "ignore_timer"), replay, "supervisor"),
                (index, replay.replace("count_calls", "ignore_calls"), "SQL and replay")]:
            with (self.subTest(problem=problem),
                  patch("subprocess.check_output", side_effect=[old_index, old_replay, index, replay]),
                  self.assertRaisesRegex(ValueError, problem)):
                MODULE["check_harness"]("baseline")
        with patch("subprocess.check_output", side_effect=[index, replay] * 2):
            MODULE["check_harness"]("baseline")

    def test_zero_requests_and_wal_have_finite_json_and_directional_limits(self):
        rows = fixture("replay")
        for row in rows:
            if row["workload"] == "idle":
                row.update(http_requests=0, sql_wal_bytes=0)
        zero = parse("replay", output("replay", rows))["replay/idle"]
        for metric in ("http_requests", "wal_bytes"):
            self.assertEqual(zero[metric], 0)
            for old, new, change, failed in [(4, 0, -100, False), (0, 0, 0, False),
                                               (0, 1, None, True)]:
                result = compare([{"idle": {metric: old}}], [{"idle": {metric: new}}], {metric: 15})
                self.assertEqual(result["comparisons"][0]["change_pct"], change)
                self.assertEqual(bool(result["regressions"]), failed)
                json.dumps(result, allow_nan=False)

    def test_separates_cold_and_warm_samples(self):
        direct = parse("replay", output("replay", fixture("replay")))
        self.assertEqual(direct["replay/advance"]["p50_us"], 5.5)
        self.assertEqual(direct["replay/advance"]["p95_us"], 10)
        self.assertNotIn("blocks_per_s", direct["replay/empty_idle"])
        leased = parse("supervisor", output("supervisor", fixture("supervisor")))
        self.assertEqual(leased["supervisor/idle"]["p50_us"], 35.5)
        self.assertEqual(leased["supervisor/idle"]["p95_us"], 53)
        self.assertEqual(leased["supervisor/advance"]["blocks_per_s"], 4096e6 / 35.5)
        self.assertEqual(leased["supervisor/advance"]["startup_us"], 50)

    def test_rejects_missing_duplicate_and_changed_fixture(self):
        rows = fixture("supervisor")
        for replacement in ([], [rows[1]], [dict(rows[0], warmup=False)],
                            [dict(rows[0], logs=0)], [dict(rows[0], chain=80002)],
                            [dict(rows[0], sql_calls=-1)], [dict(rows[0], elapsed_us=0)],
                            [dict(rows[0], http_requests=True)], [dict(rows[0], sample=80)]):
            with self.subTest(replacement=replacement), self.assertRaises(ValueError):
                parse("supervisor", output("supervisor", replacement + rows[1:]))
        del rows[-1]["sql_wal_bytes"]
        with self.assertRaises(ValueError):
            parse("supervisor", output("supervisor", rows))

    def test_rejects_missing_test_and_invalid_shared_sends(self):
        expected = {"heads": {"post_fold_requests_per_pair": 2.68}}
        self.assertEqual(parse("heads", "test x ... " + HEADS + "\n" + SUCCESS), expected)
        for text in ("", HEADS, SUCCESS, HEADS + "\nskipping: db\n" + SUCCESS,
                     HEADS.replace("saved=66", "saved=2") + "\n" + SUCCESS,
                     HEADS.replace("passes=49", "passes=1") + "\n" + SUCCESS,
                     HEADS + "\n" + HEADS + "\n" + SUCCESS):
            with self.subTest(text=text), self.assertRaises(ValueError):
                parse("heads", text)

    def test_limits_are_directional_and_use_round_medians(self):
        def sample(rpc, speed):
            return {"advance": {"http_requests": rpc, "blocks_per_s": speed}}

        before = [sample(5, 100)] * 3
        after = [sample(5, 90), sample(6, 80), sample(5, 110)]
        limits = {"http_requests": 0, "blocks_per_s": 10}
        self.assertEqual(compare(before, after, limits)["regressions"], [])
        limits["blocks_per_s"] = 9
        self.assertEqual(compare(before, after, limits)["regressions"], ["advance/blocks_per_s"])
        after[0] = sample(6, 120)
        self.assertEqual(compare(before, after, MODULE["LIMITS"])["regressions"],
                         ["advance/http_requests"])

    def test_cli_rejects_missing_database_and_bad_limits(self):
        argv = ["perf", "--baseline", "a", "--candidate", "b"]
        for database, limits in [("", []), ("fixture", ["--limit", "p95_us=nan"]),
                                 ("fixture", ["--limit", "sql_calls=-1"]),
                                 ("fixture", ["--limit", "unknown=5"]),
                                 ("fixture", ["--rounds", "0"])]:
            with (patch.dict(os.environ, CATALYST_TEST_DATABASE_URL=database),
                  patch("sys.argv", argv + limits), contextlib.redirect_stderr(io.StringIO()),
                  self.assertRaises(SystemExit) as error):
                MODULE["main"]()
            self.assertEqual(error.exception.code, 2)

    def test_cli_executes_each_binary_and_returns_regression_exit(self):
        with tempfile.TemporaryDirectory() as tmp:
            binaries = []
            for side, calls in (("old", 10), ("new", 11)):
                path = Path(tmp) / side
                with path.open("w") as script:
                    script.write('#!/bin/sh\ncase "$1" in\n')
                    for kind, name in MODULE["TESTS"].items():
                        if kind == "heads":
                            data = HEADS + "\n" + SUCCESS
                        else:
                            data = output(kind, [dict(row, sql_calls=calls) for row in fixture(kind)])
                        script.write(f"{name}) cat <<'END'\n{data}\nEND\n;;\n")
                    script.write("*) exit 1 ;;\nesac\n")
                path.chmod(0o700)
                binaries.append(str(path))
            argv = ["perf", "--baseline", binaries[0], "--candidate", binaries[1], "--rounds", "1"]
            report = io.StringIO()
            with (patch.dict(os.environ, CATALYST_TEST_DATABASE_URL="fixture"),
                  patch("sys.argv", argv), contextlib.redirect_stdout(report),
                  contextlib.redirect_stderr(io.StringIO())):
                self.assertEqual(MODULE["main"](), 1)
            result = json.loads(report.getvalue())
            self.assertEqual(len(result["regressions"]), 8)
            self.assertGreater(result["samples"]["candidate"][0]["heads"]["peak_rss_bytes"], 0)


if __name__ == "__main__":
    unittest.main()
