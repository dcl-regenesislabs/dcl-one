"""The replication rig's table reads the `cell` lines of the cargo test output it documents."""
import importlib.util
from pathlib import Path
import tempfile
import unittest

SPEC = importlib.util.spec_from_file_location(
    'rig_table',
    Path(__file__).parents[2] / 'rendering/bevy-explorer/source/local-harness/replication/rig-table.py')
rig_table = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(rig_table)

# With --test-threads=1, libtest prints `test <name> ... ` and the test's first output on one line.
OUTPUT = '''running 3 tests
test replication_sim::cells::glide_n2 ... cell glide_n2 | S12 glide | N2 80±40 ms | misses [] | on the bar [] | latency 305 ms (145 ms past the network), pos p50/p95/max 8.1/20.3/55.6 cm, pos p95 at the latency 40.1 cm, peak 7.1 cm, jerks 3
ok
test replication_sim::cells::jog_n4 ... cell jog_n4 | S2/S5 jog | N4 500 ms stall | misses [] | on the bar [] | latency 230 ms (150 ms past the network), pos p50/p95/max 4.4/175.0/230.9 cm, pos p95 at the latency 167.6 cm, peak 0.0 cm, jerks 1
ok
test replication_sim::bad_network::jog_n7 ... bad network cell jog_n7 | S2/S5 jog | N7 bufferbloat | frame jump 0.00 m
ok
cell stand_clean | S21 stand 10 s | N0 clean | misses [] | on the bar [] | latency 10 ms (- past the network), pos p50/p95/max 0.0/0.0/0.0 cm, peak 0.0 cm, jerks 0
test result: ok. 3 passed; 0 failed
'''


class RigTableTest(unittest.TestCase):
    def test_reads_cell_lines_after_the_libtest_prefix(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / 'rig-after.txt'
            path.write_text(OUTPUT, encoding='utf-8')
            cells = rig_table.parse(path)
        self.assertEqual(sorted(cells), ['glide_n2', 'jog_n4', 'stand_clean'])
        self.assertEqual(cells['glide_n2'], {'past': 145.0, 'pos': 40.1, 'peak': 7.1, 'jerks': 3.0})
        self.assertEqual(cells['jog_n4'], {'past': 150.0, 'pos': 167.6, 'peak': 0.0, 'jerks': 1.0})
        self.assertEqual(cells['stand_clean']['pos'], 0.0)


if __name__ == '__main__':
    unittest.main()
