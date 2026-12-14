"""The profile picture parity check: PNG decoding, the silhouette fit, edge figures, tolerances, payloads."""
import argparse
import contextlib
import http.client
import http.server
import importlib.util
import io
import json
from pathlib import Path
import struct
import tempfile
import threading
import unittest
from unittest import mock
import zlib

SPEC = importlib.util.spec_from_file_location(
    "profile_image_parity", Path(__file__).parents[2] / "apps/bevy-explorer/profile-image-parity.py")
parity = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(parity)

FACE = (256, 256)


def shape(x, y):
    """A lopsided figure in a 256 px frame: a head, shoulders and one raised hand."""
    head = ((x - 120) / 40) ** 2 + ((y - 90) / 50) ** 2 <= 1
    shoulders = 60 <= x <= 190 and 130 <= y <= 200
    hand = 190 <= x <= 215 and 90 <= y <= 150
    return head or shoulders or hand


def figure(size, factor, scale=1.0, dx=0.0, dy=0.0, colour=(200, 120, 40)):
    """RGBA of `shape` drawn at `factor` pixels per unit, enlarged by `scale` and moved by (dx, dy) units."""
    width, height = size[0] * factor, size[1] * factor
    out = bytearray()
    for py in range(height):
        for px in range(width):
            x = ((px + 0.5) / factor - dx) / scale
            y = ((py + 0.5) / factor - dy) / scale
            out += bytes(colour) + b"\xff" if shape(x, y) else b"\x00\x00\x00\x00"
    return width, height, bytes(out)


def filtered_png(width, height, rgba, kinds):
    """A PNG whose scanline i uses filter kinds[i % len(kinds)], encoded here independently of the module."""
    stride, bpp, raw, prior = width * 4, 4, b"", bytes(width * 4)
    for y in range(height):
        row = rgba[y * stride:(y + 1) * stride]
        kind = kinds[y % len(kinds)]
        out = bytearray()
        for i, value in enumerate(row):
            a = row[i - bpp] if i >= bpp else 0
            b = prior[i]
            c = prior[i - bpp] if i >= bpp else 0
            p = a + b - c
            pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
            paeth = a if pa <= pb and pa <= pc else b if pb <= pc else c
            guess = (0, a, b, (a + b) // 2, paeth)[kind]
            out.append((value - guess) & 255)
        raw += bytes([kind]) + bytes(out)
        prior = row

    def chunk(name, body):
        return struct.pack(">I", len(body)) + name + body + struct.pack(">I", zlib.crc32(name + body))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b""))


def square(premultiplied, size=40):
    """An opaque grey square with a one pixel ring of alpha 128 around it, RGB as the encoding says."""
    rgba = bytearray(size * size * 4)
    for y in range(size):
        for x in range(size):
            inside = 10 <= x < 30 and 10 <= y < 30
            ring = 9 <= x < 31 and 9 <= y < 31 and not inside
            if inside:
                rgba[(y * size + x) * 4:(y * size + x) * 4 + 4] = bytes((200, 200, 200, 255))
            elif ring:
                grey = 100 if premultiplied else 200
                rgba[(y * size + x) * 4:(y * size + x) * 4 + 4] = bytes((grey, grey, grey, 128))
    return parity.Picture(size, size, rgba)


class PngTest(unittest.TestCase):
    def test_every_filter_decodes_to_the_original(self):
        width, height, rgba = figure((32, 16), 1)
        for kinds in ((0,), (1,), (2,), (3,), (4,), (0, 1, 2, 3, 4)):
            with self.subTest(kinds=kinds):
                picture = parity.decode_png(filtered_png(width, height, rgba, kinds))
                self.assertEqual(picture, (width, height, rgba))
                self.assertEqual(parity.decode_png(filtered_png(width, height, rgba, kinds), alpha_only=True),
                                 (width, height, rgba[3::4]))

    def test_encoder_round_trips(self):
        width, height, rgba = figure((20, 20), 1)
        self.assertEqual(parity.decode_png(parity.encode_png(width, height, rgba)), (width, height, rgba))

    def test_rgb_grey_and_palette_pictures(self):
        def png(kind, depth_bytes, rows, extra=b""):
            def chunk(name, body):
                return struct.pack(">I", len(body)) + name + body + struct.pack(">I", zlib.crc32(name + body))
            width = len(rows[0]) // depth_bytes
            raw = b"".join(b"\x00" + r for r in rows)
            return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, len(rows), 8, kind, 0, 0, 0))
                    + extra + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b""))

        self.assertEqual(parity.decode_png(png(2, 3, [bytes((1, 2, 3, 4, 5, 6))])), (2, 1, bytes((1, 2, 3, 255, 4, 5, 6, 255))))
        self.assertEqual(parity.decode_png(png(0, 1, [bytes((7, 9))]))[2], bytes((7, 7, 7, 255, 9, 9, 9, 255)))
        self.assertEqual(parity.decode_png(png(4, 2, [bytes((7, 80))]))[2], bytes((7, 7, 7, 80)))
        palette = struct.pack(">I", 6) + b"PLTE" + bytes((9, 8, 7, 1, 2, 3)) + struct.pack(">I", zlib.crc32(b"PLTE" + bytes((9, 8, 7, 1, 2, 3))))
        self.assertEqual(parity.decode_png(png(3, 1, [bytes((1, 0))], palette))[2], bytes((1, 2, 3, 255, 9, 8, 7, 255)))

    def test_malformed_pictures_raise_value_error(self):
        def chunk(name, body):
            return struct.pack(">I", len(body)) + name + body + struct.pack(">I", zlib.crc32(name + body))

        def png(header, data=b"\x00\x00", palette=b""):
            return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + (chunk(b"PLTE", palette) if palette else b"")
                    + chunk(b"IDAT", zlib.compress(data)) + chunk(b"IEND", b""))

        def header(kind):
            return struct.pack(">IIBBBBB", 1, 1, 8, kind, 0, 0, 0)

        cases = {"colour type 1": png(header(1)), "colour type 5": png(header(5)), "colour type 7": png(header(7)),
                 "palette index": png(header(3), b"\x00\x05", bytes((1, 2, 3))), "short header": png(b"\x00\x00\x00\x01"),
                 "bad data": png(header(6), b"\x00")[:-30], "not zlib": b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header(6))
                 + chunk(b"IDAT", b"garbage")}
        for name, data in cases.items():
            for alpha_only in (False, True):
                with self.subTest(case=name, alpha_only=alpha_only), self.assertRaises(ValueError):
                    parity.decode_png(data, alpha_only)

    def test_a_palette_that_is_not_whole_entries_is_malformed(self):
        for alpha_only in (False, True):
            with self.subTest(alpha_only=alpha_only), self.assertRaises(ValueError) as raised:
                parity.decode_png(self.png(3, b"\x00\x00\x01", extra=self.chunk(b"PLTE", bytes((1, 2, 3, 4)))), alpha_only)
            self.assertIn("palette", str(raised.exception))

    def test_a_colour_key_on_a_grey_or_rgb_picture_is_refused_but_a_palette_alpha_is_read(self):
        rgb = self.png(2, b"\x00" + bytes((9, 9, 9, 1, 2, 3)), extra=self.chunk(b"tRNS", struct.pack(">HHH", 9, 9, 9)))
        grey = self.png(0, b"\x00\x05\x06", extra=self.chunk(b"tRNS", struct.pack(">H", 5)))
        for name, data in (("rgb", rgb), ("grey", grey)):
            for alpha_only in (False, True):
                with self.subTest(case=name, alpha_only=alpha_only), self.assertRaises(ValueError) as raised:
                    parity.decode_png(data, alpha_only)
                self.assertIn("transparent colour", str(raised.exception))
        palette = self.chunk(b"PLTE", bytes((9, 8, 7, 1, 2, 3))) + self.chunk(b"tRNS", bytes((0, 128)))
        self.assertEqual(parity.decode_png(self.png(3, b"\x00\x00\x01", extra=palette))[2],
                         bytes((9, 8, 7, 0, 1, 2, 3, 128)))

    @staticmethod
    def chunk(name, body):
        return struct.pack(">I", len(body)) + name + body + struct.pack(">I", zlib.crc32(name + body))

    def png(self, kind, raw, extra=b""):
        return (b"\x89PNG\r\n\x1a\n" + self.chunk(b"IHDR", struct.pack(">IIBBBBB", 2, 1, 8, kind, 0, 0, 0)) + extra
                + self.chunk(b"IDAT", zlib.compress(raw)) + self.chunk(b"IEND", b""))

    def test_what_is_not_supported_is_refused(self):
        with self.assertRaises(ValueError):
            parity.decode_png(b"not a png at all")
        with self.assertRaises(ValueError):
            parity.decode_png(b"\x89PNG\r\n\x1a\n" + struct.pack(">I", 13) + b"IHDR" + struct.pack(">IIBBBBB", 1, 1, 16, 6, 0, 0, 0) + bytes(4))


class SilhouetteTest(unittest.TestCase):
    def test_rows_and_runs_follow_the_alpha(self):
        rows = parity.threshold_rows(bytes((0, 255, 255, 0, 200, 0, 0, 255)), 4, 2)
        self.assertEqual(rows, [0b0110, 0b1001])
        self.assertEqual(parity.runs_of(0b1011), [(0, 2), (3, 4)])

    def test_closing_joins_a_gap_and_keeps_a_cut_edge(self):
        width = 12
        rows = [0] * 5 + [0b000111100111, 0b000111100111] + [0] * 5
        closed = parity.close_rows(rows, width, 2)
        self.assertEqual(closed[5], 0b000111111111)
        cut = [0b111111111111] * 6
        self.assertEqual(parity.close_rows(cut, width, 2), cut)


class FitTest(unittest.TestCase):
    def silhouettes(self, scale, dx, dy, factor=4):
        _, _, reference = figure(FACE, 1, scale, dx, dy)
        w, h, source = figure(FACE, factor)
        prod = parity.Silhouette.from_alpha(reference[3::4], *FACE)
        return prod, parity.Silhouette.from_alpha(source[3::4], w, h, k=factor)

    def test_a_known_scale_and_shift_are_recovered(self):
        for scale, dx, dy in ((1.0, 0.0, 0.0), (1.2, -10.0, 6.0), (0.85, 20.0, -4.5)):
            with self.subTest(scale=scale, dx=dx, dy=dy):
                prod, bevy = self.silhouettes(scale, dx, dy)
                fit = parity.best_fit(prod, bevy, FACE)
                self.assertAlmostEqual(fit["scale"], scale, delta=0.01)
                self.assertAlmostEqual(fit["dx"], dx, delta=1.0)
                self.assertAlmostEqual(fit["dy"], dy, delta=1.0)
                self.assertAlmostEqual(fit["centre_dx"], (scale - 1) * 128 + dx, delta=1.0)
                self.assertAlmostEqual(fit["centre_dy"], (scale - 1) * 128 + dy, delta=1.0)
                self.assertGreater(fit["overlap_after"], 0.97)

    def test_a_centred_render_that_is_small_has_no_centre_offset(self):
        small = 1 / 1.04
        _, _, reference = figure(FACE, 1)
        w, h, source = figure(FACE, 4, small, (1 - small) * 128, (1 - small) * 128)
        prod = parity.Silhouette.from_alpha(reference[3::4], *FACE)
        fit = parity.best_fit(prod, parity.Silhouette.from_alpha(source[3::4], w, h, k=4), FACE)
        self.assertAlmostEqual(fit["scale"], 1.04, delta=0.01)
        self.assertLess(abs(fit["centre_dx"]), 1.0)
        self.assertLess(abs(fit["centre_dy"]), 1.0)
        self.assertGreater(abs(fit["dx"]), 4.0)  # the corner-anchored shift is what made this read as a shift

    def test_a_source_at_one_pixel_per_pixel_fits_too(self):
        prod, bevy = self.silhouettes(1.1, 5.0, 3.0, factor=1)
        fit = parity.best_fit(prod, bevy, FACE)
        self.assertAlmostEqual(fit["scale"], 1.1, delta=0.02)

    def test_overlap_of_identical_and_disjoint_masks(self):
        self.assertEqual(parity.overlap([0b1111], [0b1111]), 1.0)
        self.assertEqual(parity.overlap([0b0011], [0b1100]), 0.0)
        self.assertAlmostEqual(parity.overlap([0b0111], [0b1110]), 0.5)

    def test_an_empty_silhouette_is_an_error(self):
        empty = parity.Silhouette([0] * 8, 8)
        full = parity.Silhouette([255] * 8, 8)
        with self.assertRaises(ValueError):
            parity.best_fit(empty, full, (8, 8))


class EdgeTest(unittest.TestCase):
    def test_ring_figures_and_encoding(self):
        for premultiplied, name, ratio in ((True, "premultiplied", 0.5), (False, "straight", 1.0)):
            with self.subTest(name=name):
                stats = parity.edge_stats(square(premultiplied))
                self.assertEqual(stats["partial_pixels"], 84)
                self.assertEqual(stats["edge_pixels"], 84)
                self.assertEqual(stats["partial_per_edge"], 1.0)
                self.assertEqual(stats["transparent_rgb_nonzero"], 0.0)
                self.assertAlmostEqual(stats["colour_ratio"]["86-170"]["colour_ratio"], ratio, places=2)
                self.assertEqual(parity.encoding_of(stats["colour_ratio"]), name)

    def test_neither_encoding_is_called_other(self):
        ratios = {"86-170": {"pixels": 50, "mean_alpha": 0.5, "colour_ratio": 0.8}}
        self.assertEqual(parity.encoding_of(ratios), "other")
        self.assertIsNone(parity.encoding_of({}))

    def test_a_hard_edge_has_no_partial_pixels(self):
        picture = square(False)
        rgba = bytearray(picture.rgba)
        for i in range(3, len(rgba), 4):
            rgba[i] = 255 if rgba[i] == 128 else rgba[i]
        stats = parity.edge_stats(parity.Picture(40, 40, rgba))
        self.assertEqual(stats["partial_pixels"], 0)
        self.assertEqual(stats["partial_per_edge"], 0.0)


class ToleranceTest(unittest.TestCase):
    def limits(self, **given):
        values = dict(max_scale_error=None, max_offset=None, min_overlap_before=None, min_overlap_after=None,
                      max_edge_delta=None, expect_encoding=None, max_encoding_error=0.03)
        values.update(given)
        return argparse.Namespace(**values)

    def entry(self):
        edges = {"partial_per_edge": 0.8, "colour_ratio": {"a": {"pixels": 30, "mean_alpha": 0.5, "colour_ratio": 0.8}}}
        return {"fit": {"scale": 1.04, "dx": 1.0, "dy": -4.0, "centre_dx": 1.0, "centre_dy": -4.0,
                        "overlap_before": 0.9, "overlap_after": 0.95},
                "edges": {"prod": {"partial_per_edge": 2.9, "colour_ratio": {}}, "bevy": edges, "bevy_encoding": "other"}}

    def test_nothing_is_checked_unless_stated(self):
        self.assertEqual(parity.violations(self.entry(), self.limits()), [])

    def test_each_tolerance_trips_alone(self):
        for option, value in (("max_scale_error", 0.02), ("max_offset", 3), ("min_overlap_before", 0.95),
                              ("min_overlap_after", 0.99), ("max_edge_delta", 1.0), ("expect_encoding", "premultiplied")):
            with self.subTest(option=option):
                self.assertEqual(len(parity.violations(self.entry(), self.limits(**{option: value}))), 1)

    def test_the_offset_gate_reads_the_centre_offset(self):
        entry = self.entry()
        entry["fit"].update(dx=-9.0, dy=-9.0, centre_dx=0.5, centre_dy=-1.0)
        self.assertEqual(parity.violations(entry, self.limits(max_offset=3)), [])
        entry["fit"].update(centre_dx=5.0)
        self.assertEqual(len(parity.violations(entry, self.limits(max_offset=3))), 1)

    def test_an_edge_gate_cannot_pass_without_edge_pixels(self):
        entry = self.entry()
        entry["edges"]["bevy"]["partial_per_edge"] = None
        found = parity.violations(entry, self.limits(max_edge_delta=100))
        self.assertEqual(len(found), 1)
        self.assertIn("not measured", found[0])
        self.assertEqual(parity.violations(entry, self.limits()), [])

    def test_values_inside_the_tolerance_pass(self):
        self.assertEqual(parity.violations(self.entry(), self.limits(max_scale_error=0.05, max_offset=4, min_overlap_after=0.95,
                                                                    max_edge_delta=2.2)), [])


class PayloadTest(unittest.TestCase):
    def test_payload_has_an_entry_per_profile_and_size(self):
        profiles = [{"label": "a", "entity": "entity-a", "avatar": {"wearables": []}},
                    {"label": "b", "entity": "entity-b", "avatar": {"bodyShape": "x"}}]
        payload = parity.build_payload(profiles, "https://catalyst.example/", {1: Path("one"), 4: Path("four")})
        self.assertEqual(payload["baseUrl"], "https://catalyst.example/content")
        self.assertEqual(len(payload["payload"]), 4)
        big = [e for e in payload["payload"] if e["entity"] == "entity-b" and e["width"] == 1024][0]
        self.assertEqual((big["height"], big["faceWidth"], big["faceHeight"]), (2048, 1024, 1024))
        self.assertEqual(Path(big["destPath"]), Path("four") / "b_body.png")
        self.assertEqual(Path(big["faceDestPath"]), Path("four") / "b_face.png")
        self.assertEqual(big["avatar"], {"bodyShape": "x"})

    def test_a_label_must_be_usable_in_a_file_name(self):
        for label in ("../x", "..", "a/b", "a\\b", ".hidden", "a b", "x:y", 5):
            with self.subTest(label=label), self.assertRaises(ValueError):
                parity.assign_labels([{"label": label}])
        for label in ("p1-user", "p2", "a.b_c-D", "9"):
            self.assertEqual(parity.assign_labels([{"label": label}])[0]["label"], label)

    def test_a_label_in_a_profiles_file_cannot_write_outside_out(self):
        with tempfile.TemporaryDirectory() as folder, mock.patch.object(parity, "http", return_value=parity.encode_png(2, 2, bytes(16))):
            root = Path(folder)
            out = root / "deep" / "out"
            listing = root / "list.json"
            listing.write_text(json.dumps([{"label": "../../escape", "entity": "entityA", "avatar": {}}]))
            with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()) as shown:
                code = parity.main(["--out", str(out), "--profiles", str(listing), "--shots", "face"])
            self.assertEqual(code, 2)
            self.assertIn("label", shown.getvalue())
            self.assertEqual([p for p in root.rglob("*escape*")], [])

    def test_the_avatar_is_the_first_avatars_avatar(self):
        entity = {"id": "id-1", "metadata": {"avatars": [{"avatar": {"a": 1}}, {"avatar": {"a": 2}}]}}
        self.assertEqual(parity.profile_from_entity(entity), ("id-1", {"a": 1}))
        with self.assertRaises(ValueError):
            parity.profile_from_entity({"id": "id-2", "metadata": {"avatars": []}})

    def test_profile_files_and_labels(self):
        with tempfile.TemporaryDirectory() as folder:
            lines = Path(folder) / "list.txt"
            lines.write_text("# comment\n0xAAA\n\n0xBBB # second\n")
            self.assertEqual(parity.read_profile_list(lines), [{"address": "0xAAA"}, {"address": "0xBBB"}])
            data = Path(folder) / "list.json"
            data.write_text(json.dumps([{"entity": "e", "avatar": {}, "label": "x"}]))
            self.assertEqual(parity.read_profile_list(data), [{"label": "x", "entity": "e", "avatar": {}}])
        self.assertEqual([p["label"] for p in parity.assign_labels([{}, {"label": "z"}, {}])], ["p1", "z", "p3"])
        with self.assertRaises(ValueError):
            parity.assign_labels([{"label": "q"}, {"label": "q"}])


class CommandTest(unittest.TestCase):
    """The whole command on synthetic pictures, no network and no renderer."""

    def folders(self, root, scale):
        for name, factor, size_scale in (("prod", 1, 1.0), ("bevy", 1, 1 / scale), ("bevy-4x", 4, 1 / scale)):
            (root / name).mkdir()
            w, h, rgba = figure(FACE, factor, size_scale, 0.0, 0.0)
            (root / name / "t_face.png").write_bytes(parity.encode_png(w, h, rgba))

    def run_command(self, root, *extra):
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            return self.invoke(root, extra)

    def invoke(self, root, extra):
        return parity.main(["--out", str(root / "out"), "--prod", str(root / "prod"), "--bevy", str(root / "bevy"),
                            "--bevy-4x", str(root / "bevy-4x"), "--shots", "face", *extra])

    def test_a_matching_renderer_passes_and_writes_the_result_and_a_sheet(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            self.folders(root, 1.0)
            self.assertEqual(self.run_command(root, "--max-scale-error", "0.02", "--max-offset", "1"), 0)
            result = json.loads((root / "out/result.json").read_text())
            self.assertAlmostEqual(result["t/face"]["fit"]["scale"], 1.0, delta=0.01)
            self.assertEqual(result["t/face"]["violations"], [])
            width, height, _ = parity.decode_png((root / "out/t.png").read_bytes())
            self.assertEqual((width, height), (3 * 512 + 2 * 6, 512))

    def test_bevy_without_bevy_4x_never_reads_an_earlier_runs_large_pictures(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            self.folders(root, 1.25)
            (root / "out").mkdir()
            (root / "out" / "bevy-4x").mkdir()
            (root / "out" / "bevy-4x" / "t_face.png").write_bytes((root / "bevy-4x" / "t_face.png").read_bytes())
            arguments = ["--out", str(root / "out"), "--prod", str(root / "prod"), "--bevy", str(root / "bevy"), "--shots", "face"]
            with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(parity.main(arguments), 0)
                self.assertEqual(json.loads((root / "out/result.json").read_text())["t/face"]["fit"]["fitted_from"], "1x picture")
                self.assertEqual(parity.main([*arguments, "--bevy-4x", str(root / "bevy-4x")]), 0)
            self.assertEqual(json.loads((root / "out/result.json").read_text())["t/face"]["fit"]["fitted_from"], "4x picture")
            # with neither folder named, the output folder's own large pictures are the source
            (root / "out" / "bevy").mkdir()
            (root / "out" / "bevy" / "t_face.png").write_bytes((root / "bevy" / "t_face.png").read_bytes())
            (root / "out" / "prod").mkdir()
            (root / "out" / "prod" / "t_face.png").write_bytes((root / "prod" / "t_face.png").read_bytes())
            with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(parity.main(["--out", str(root / "out"), "--shots", "face"]), 0)
            self.assertEqual(json.loads((root / "out/result.json").read_text())["t/face"]["fit"]["fitted_from"], "4x picture")

    def test_an_unknown_shot_is_a_usage_error(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            self.folders(root, 1.0)
            with contextlib.redirect_stderr(io.StringIO()) as shown, self.assertRaises(SystemExit) as raised:
                parity.main(["--out", str(root / "out"), "--prod", str(root / "prod"), "--shots", "face,head"])
            self.assertEqual(raised.exception.code, 2)
            self.assertIn("--shots", shown.getvalue())

    def test_a_missing_or_malformed_picture_exits_2_not_1(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            self.folders(root, 1.0)
            self.assertEqual(self.run_command(root, "--max-scale-error", "0.05"), 0)
            (root / "bevy" / "t_face.png").write_bytes(b"\x89PNG\r\n\x1a\n" + bytes(8))
            self.assertEqual(self.run_command(root, "--max-scale-error", "0.05"), 2)
            (root / "bevy" / "t_face.png").unlink()
            self.assertEqual(self.run_command(root), 2)
            self.assertIn("error", json.loads((root / "out/result.json").read_text())["t/face"])

    def test_no_large_ignores_an_earlier_run_large_picture(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            self.folders(root, 1.25)
            self.run_command(root)
            fitted = json.loads((root / "out/result.json").read_text())["t/face"]["fit"]
            self.assertEqual(fitted["fitted_from"], "4x picture")
            self.run_command(root, "--no-large")
            fitted = json.loads((root / "out/result.json").read_text())["t/face"]["fit"]
            self.assertEqual(fitted["fitted_from"], "1x picture")

    def test_a_renderer_that_draws_smaller_fails_a_stated_tolerance_unless_ignored(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            self.folders(root, 1.25)
            self.assertEqual(self.run_command(root), 0)
            self.assertEqual(self.run_command(root, "--max-scale-error", "0.05", "--ignore", "t/face"), 0)
            self.assertEqual(self.run_command(root, "--max-scale-error", "0.05"), 1)


class ReferenceCacheTest(unittest.TestCase):
    """Production pictures belong to an entity, not to the label a profile has in one run."""

    def test_a_label_reused_for_another_entity_gets_that_entity_pictures(self):
        served = []

        def picture(url):
            return parity.encode_png(1, 1, bytes((sum(url.encode()) % 256, 7, 7, 255)))

        def http(url, *args, **kwargs):
            served.append(url)
            return picture(url)

        base = "https://pictures.example/entities/"
        with tempfile.TemporaryDirectory() as folder, mock.patch.object(parity, "http", http):
            cache, prod = Path(folder) / "reference", Path(folder) / "prod"
            prod.mkdir()
            parity.fetch_reference("https://pictures.example/", "entityA", cache, prod, "p1")
            self.assertEqual((prod / "p1_face.png").read_bytes(), picture(base + "entityA/face.png"))
            parity.fetch_reference("https://pictures.example/", "entityB", cache, prod, "p1")
            self.assertEqual((prod / "p1_face.png").read_bytes(), picture(base + "entityB/face.png"))
            self.assertEqual((prod / "p1_body.png").read_bytes(), picture(base + "entityB/body.png"))
            self.assertEqual(len(served), 4)
            parity.fetch_reference("https://pictures.example/", "entityA", cache, prod, "p1")
            self.assertEqual(len(served), 4)  # kept by entity id, not fetched again
            self.assertEqual((prod / "p1_face.png").read_bytes(), picture(base + "entityA/face.png"))

    def test_an_entity_id_cannot_leave_the_cache(self):
        with tempfile.TemporaryDirectory() as folder:
            for entity in ("../x", "a/b", "", "a b"):
                with self.assertRaises(ValueError):
                    parity.fetch_reference("https://pictures.example", entity, Path(folder) / "c", Path(folder), "p1")

    def test_a_second_run_with_another_profile_is_compared_with_its_own_pictures(self):
        pictures = {"entityA": figure(FACE, 1), "entityB": figure(FACE, 1, 1.25)}

        def http(url, *args, **kwargs):
            w, h, rgba = pictures[url.split("/")[-2]] if url.endswith("face.png") else figure((256, 512), 1)
            return parity.encode_png(w, h, rgba)

        with tempfile.TemporaryDirectory() as folder, mock.patch.object(parity, "http", http):
            root = Path(folder)
            (root / "bevy").mkdir()
            w, h, rgba = figure(FACE, 1)
            (root / "bevy" / "p1_face.png").write_bytes(parity.encode_png(w, h, rgba))
            codes = []
            for entity in ("entityA", "entityB"):
                listing = root / f"{entity}.json"
                listing.write_text(json.dumps([{"entity": entity, "avatar": {}}]))
                with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                    codes.append(parity.main(["--out", str(root / "out"), "--profiles", str(listing), "--shots", "face",
                                              "--bevy", str(root / "bevy"), "--no-large", "--max-scale-error", "0.05"]))
            self.assertEqual(codes, [0, 1])  # the second profile picture is 25% larger, not the first one


class ServerTest(unittest.TestCase):
    """The command against a local server whose replies are cut short or wrong: exit 2 with a message, not a traceback."""

    def serve(self, reply):
        """A server answering every GET and POST with `reply(handler)`; returns its root URL."""
        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                reply(self)

            def do_POST(self):
                self.rfile.read(int(self.headers.get("Content-Length", 0)))
                reply(self)

            def log_message(self, *args):
                pass

        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        return f"http://127.0.0.1:{server.server_address[1]}"

    @staticmethod
    def truncated(handler):
        handler.send_response(200)
        handler.send_header("Content-Length", "100")
        handler.end_headers()
        handler.wfile.write(b"[{")
        handler.wfile.flush()
        handler.close_connection = True

    @staticmethod
    def json_reply(value):
        def reply(handler):
            body = json.dumps(value).encode()
            handler.send_response(200)
            handler.send_header("Content-Length", str(len(body)))
            handler.end_headers()
            handler.wfile.write(body)
        return reply

    def command(self, *argv):
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()) as shown, \
                mock.patch.object(parity.time, "sleep"), tempfile.TemporaryDirectory() as folder:
            code = parity.main(["--out", folder, *argv])
        return code, shown.getvalue()

    def test_a_truncated_body_is_retried_and_ends_in_exit_2(self):
        url = self.serve(self.truncated)
        with mock.patch.object(parity.time, "sleep") as slept:
            with self.assertRaises(http.client.IncompleteRead):
                parity.http(url + "/x")
            self.assertEqual(slept.call_count, 2)  # tried three times
        code, message = self.command("--address", "0xexample", "--catalyst", url)
        self.assertEqual(code, 2)
        self.assertIn("IncompleteRead", message)

    def test_an_entity_without_an_id_ends_in_exit_2(self):
        entity = {"type": "profile", "timestamp": 1, "metadata": {"avatars": [{"avatar": {}}]}}
        url = self.serve(self.json_reply([entity]))
        code, message = self.command("--address", "0xexample", "--catalyst", url)
        self.assertEqual(code, 2)
        self.assertIn("no id", message)
        with self.assertRaises(ValueError):
            parity.profile_from_entity(entity)

    def test_an_unexpected_error_is_exit_2_and_never_1(self):
        with tempfile.TemporaryDirectory() as folder:
            listing = Path(folder) / "list.json"
            listing.write_text(json.dumps([{"avatar": {}}]))  # an entry without an entity: a KeyError
            with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()) as shown:
                code = parity.main(["--out", str(Path(folder) / "out"), "--profiles", str(listing)])
        self.assertEqual(code, 2)
        self.assertIn("KeyError", shown.getvalue())

    def test_a_response_that_is_not_a_png_is_not_cached(self):
        url = self.serve(self.json_reply({"error": "not found, but with status 200"}))
        with tempfile.TemporaryDirectory() as folder:
            cache, prod = Path(folder) / "reference", Path(folder) / "prod"
            prod.mkdir()
            with self.assertRaises(ValueError):
                parity.fetch_reference(url, "entityA", cache, prod, "p1")
            self.assertEqual(list(cache.iterdir()), [])
            self.assertEqual(list(prod.iterdir()), [])


class CompletePngCacheTest(unittest.TestCase):
    def test_what_counts_as_a_complete_png(self):
        good = parity.encode_png(2, 2, bytes(16))
        self.assertTrue(parity.complete_png(good))
        self.assertFalse(parity.complete_png(good[:-3]))
        self.assertFalse(parity.complete_png(b"<html>200 OK</html>"))
        self.assertFalse(parity.complete_png(b""))

    def test_a_bad_cached_file_is_fetched_again_and_a_write_leaves_no_part_file(self):
        good = parity.encode_png(2, 2, bytes(16))
        with tempfile.TemporaryDirectory() as folder, mock.patch.object(parity, "http", return_value=good) as fetched:
            cache, prod = Path(folder) / "reference", Path(folder) / "prod"
            prod.mkdir()
            cache.mkdir()
            (cache / "entityA_face.png").write_bytes(b"cut sho")  # what an older run could leave behind
            parity.fetch_reference("https://pictures.example", "entityA", cache, prod, "p1")
            self.assertEqual((cache / "entityA_face.png").read_bytes(), good)
            self.assertEqual((prod / "p1_body.png").read_bytes(), good)
            self.assertEqual(fetched.call_count, 2)  # the bad face, and the body that was not there
            self.assertEqual(sorted(p.name for p in cache.iterdir()), ["entityA_body.png", "entityA_face.png"])
            parity.fetch_reference("https://pictures.example", "entityA", cache, prod, "p1")
            self.assertEqual(fetched.call_count, 2)  # complete files are kept

    def test_a_failed_write_leaves_the_cache_without_the_file(self):
        good = parity.encode_png(2, 2, bytes(16))
        with tempfile.TemporaryDirectory() as folder, mock.patch.object(parity, "http", return_value=good), \
                mock.patch.object(parity.os, "replace", side_effect=OSError("disk full")):
            cache, prod = Path(folder) / "reference", Path(folder) / "prod"
            prod.mkdir()
            with self.assertRaises(OSError):
                parity.fetch_reference("https://pictures.example", "entityA", cache, prod, "p1")
            self.assertEqual(list(cache.iterdir()), [])


class BatchFailureTest(unittest.TestCase):
    def test_the_failed_batch_names_the_profile_the_log_names(self):
        profiles = [{"label": "p1", "entity": "entityA"}, {"label": "p2", "entity": "entityB"}]
        self.assertEqual(parity.blamed_profiles("ERROR avatar entityB failed to load", profiles), ["p2"])
        self.assertEqual(parity.blamed_profiles("nothing useful", profiles), [])

    def failed_batch(self, exit_code):
        """The check's exit and message when the renderer exits `exit_code` with a log naming entityB."""
        def http(url, *args, **kwargs):
            return parity.encode_png(2, 2, bytes(16))

        def render(binary, payload, catalyst, log):
            Path(log).write_text("panic: wearable of entityB did not load\n")
            return exit_code

        with tempfile.TemporaryDirectory() as folder, mock.patch.object(parity, "http", http), \
                mock.patch.object(parity, "render", render):
            listing = Path(folder) / "list.json"
            listing.write_text(json.dumps([{"entity": "entityA", "avatar": {}}, {"entity": "entityB", "avatar": {}}]))
            with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()) as shown:
                code = parity.main(["--out", str(Path(folder) / "out"), "--profiles", str(listing),
                                    "--avatar-render", "renderer"])
        return code, shown.getvalue()

    def test_exit_2_and_a_message_about_the_whole_batch(self):
        code, shown = self.failed_batch(1)
        self.assertEqual(code, 2)
        self.assertIn("batch of 2 profile(s) has no pictures", shown)
        self.assertIn("log names p2", shown)
        self.assertIn("run again without that profile", shown)

    def test_a_failed_download_asks_for_the_same_batch_again(self):
        code, shown = self.failed_batch(4)
        self.assertEqual(code, 2)
        self.assertIn("log names p2", shown)
        self.assertIn("then run again.", shown)
        self.assertNotIn("without that profile", shown)


if __name__ == "__main__":
    unittest.main()
