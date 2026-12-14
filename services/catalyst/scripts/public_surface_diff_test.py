"""Offline checks of the pure parts of public-surface-diff.py: python -I services/catalyst/scripts/public_surface_diff_test.py"""
import importlib.util
import json
import struct
import unittest
import uuid
from pathlib import Path

spec = importlib.util.spec_from_file_location("psd", Path(__file__).with_name("public-surface-diff.py"))
psd = importlib.util.module_from_spec(spec)
spec.loader.exec_module(psd)


class Wire(unittest.TestCase):
    def test_frame_header_matches_the_statistics_wire(self):
        producer = uuid.UUID("00000000-0000-4000-8000-0000000000f1")
        update = {"Snapshot": {"revision": 7, "state": psd.snapshot_state(1)}}
        frames = list(psd.frames(update, producer, 7))
        self.assertTrue(frames)
        joined = b""
        for index, frame in enumerate(frames):
            self.assertEqual(frame[:4], b"STS2")
            self.assertEqual(frame[4:20], producer.bytes)
            self.assertEqual(struct.unpack_from("<QQQ", frame, 20), (7, index, len(frames)))
            self.assertLessEqual(len(frame), psd.FRAME_LIMIT)
            joined += frame[psd.HEADER_BYTES:]
        self.assertEqual(json.loads(joined), update)

    def test_varint_and_protobuf(self):
        self.assertEqual(psd.varint(300), b"\xac\x02")
        self.assertEqual(psd.field_len(1, b"ab"), b"\x0a\x02ab")
        self.assertTrue(psd.island_status().startswith(b"\x0a"))

    def test_the_fixture_members_are_well_formed(self):
        for member in psd.snapshot_state(1)["members"]:
            self.assertRegex(member["wallet"], r"^0x[0-9a-f]{40}$")


class Normalization(unittest.TestCase):
    def test_only_listed_fields_are_replaced(self):
        used = set()
        value = psd.scrub_json({"uptime": 5, "peers": [{"timestamp": 1, "address": "0xa"}]}, used)
        self.assertEqual(value, {"uptime": "<volatile>", "peers": [{"timestamp": "<volatile>", "address": "0xa"}]})
        self.assertEqual(used, {"body field `uptime`", "body field `timestamp`"})

    def test_ports_and_headers(self):
        used = set()
        capture = {"status": 200, "headers": [("date", "x"), ("content-type", "t")],
                   "body": b'{"url":"http://127.0.0.1:4242/x"}'}
        headers, body = psd.normalize(capture, [4242], used)
        self.assertEqual(headers, ["date: <volatile>", "content-type: t"])
        self.assertIn("127.0.0.1:<port>", body)

    def test_metrics_series_drops_values(self):
        text = "# HELP a b\na_total 3\nb{x=\"1\"} 2.5\n"
        self.assertEqual(psd.metrics_series(text), {"a_total": "3", 'b{x="1"}': "2.5"})


if __name__ == "__main__":
    unittest.main()
