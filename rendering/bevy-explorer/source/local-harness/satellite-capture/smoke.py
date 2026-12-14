"""Render two adjacent tiles from a local scene. Requires Pillow and the native capture binary.

Run with `python -B smoke.py PATH_TO_SATELLITE_CAPTURE EMPTY_ARTIFACT_DIRECTORY`.
Build the matching dcl_deno_ipc executable alongside satellite_capture.
Use Linux with Landlock ABI 3+ and seccomp. Restrict native egress to the fixture.
"""
import argparse
import json
import math
import os
from pathlib import Path
import subprocess
from threading import Thread
from time import monotonic

from PIL import Image, ImageChops

from satellite_fixture import cid, fixture


def run(binary, root, job, name, *, missing=False):
    path = root / (name + ".json")
    path.write_text(json.dumps(job), encoding="utf-8")
    tiles = root / (name + "-tiles")
    profile = root / (name + "-profile")
    log = root / (name + ".log")
    env = dict(os.environ, DCL_PROFILE_DIR=str(profile), TMPDIR=str(root), TMP=str(root), TEMP=str(root))
    with log.open("wb") as stream:
        start = monotonic()
        result = subprocess.run([binary, "--job", path, "--output", tiles], env=env, cwd=root,
                                stdout=stream, stderr=subprocess.STDOUT, timeout=270)
    print(f"{name}: exit {result.returncode} after {monotonic() - start:.1f}s", flush=True)
    text = log.read_text(encoding="utf-8", errors="replace")
    for marker in ("pulse: configured", "pulse: session created", "nearby mutes:"):
        assert marker not in text, f"{name} started an online service: {marker}"
    assert result.returncode == 0, log
    assert (tiles / "8/.degraded").exists() == (missing or name == "failed-neighbor"), log
    assert sorted(p.name for p in tiles.rglob("*.jpg")) == ["128,120.jpg", "128,121.jpg"]
    if missing:
        assert "missing.glb" in text and job["scenes"][0]["entityId"] in text, log
    return tiles / "8"


def hud_parcel(row, x_pixel, y_pixel):
    # The tile rectangle from satelliteTiles, in parcels, and the full HUD's positionToCoords.
    span = 320 / 256
    return (math.ceil(-153 + (128 + (x_pixel + 0.5) / 1024) * span),
            math.ceil(152 - (row + (y_pixel + 0.5) / 1024) * span))


def pixel_checks(original, repeat, changed):
    for row in (120, 121):
        tile = f"128,{row}.jpg"
        assert (original / tile).read_bytes() == (repeat / tile).read_bytes(), f"nondeterministic {tile}"
        with Image.open(original / tile) as before, Image.open(changed / tile) as after:
            assert before.format == after.format == "JPEG" and before.size == after.size == (1024, 1024)
            box = ImageChops.difference(before, after).getbbox()
            assert box is not None, f"scene change missing on {tile}"
            # The west cuboid spans x=0..4 m. JPEG blocks can expand its boundary by a few pixels.
            assert box[0] < 205 and box[2] <= 230, (tile, box)
            sample_y = 970 if row == 120 else 50
            assert hud_parcel(row, 100, sample_y) == (8, 1)
            r, g, b = before.getpixel((100, sample_y))
            assert r > g + 25 and r > b + 25, ("west cuboid", tile, (r, g, b))
            r, g, b = after.getpixel((100, sample_y))
            assert r > b + 25 and g > b + 25, ("changed cuboid", tile, (r, g, b))
            if row == 121:
                assert hud_parcel(row, 614, 410) == (8, 1)
                r, g, b = before.getpixel((614, 410))
                assert b > r + 25 and b > g + 25, ("east cuboid", tile, (r, g, b))
            print(f"{tile}: changed pixel bounds {box}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("artifacts", type=Path)
    parser.add_argument("--fixture-origin", help="identical fixture running on the isolated capture network")
    args = parser.parse_args()
    binary, root = args.binary.resolve(strict=True), args.artifacts.resolve()
    root.mkdir(exist_ok=True, parents=True)
    if any(root.iterdir()):
        parser.error("artifacts directory must be empty")
    server, job = fixture(origin=args.fixture_origin)
    thread = Thread(target=server.serve_forever)
    thread.start()
    try:
        run(binary, root, job("empty"), "empty")
        original = run(binary, root, job("original"), "original")
        attached = run(binary, root, job("attached"), "attached")
        for row in (120, 121):
            tile = f"128,{row}.jpg"
            assert (attached / tile).read_bytes() == (original / tile).read_bytes(), "viewer attachment visible"
        repeat = run(binary, root, job("original"), "repeat")
        changed = run(binary, root, job("changed"), "changed")
        pixel_checks(original, repeat, changed)
        missing = run(binary, root, job("missing"), "missing", missing=True)
        # A broken model is absent. Both working primitives still reach the map.
        pixel_checks(original, missing, changed)
        assert "unlisted-probe.glb" in (root / "missing.log").read_text(encoding="utf-8")
        assert not server.probe_seen, "capture fetched an unlisted URL"
        mixed = job("changed")
        broken_id = cid(b"withheld neighbor")
        mixed["scenes"].append({"entityId": broken_id, "parcels": [[9, 1]]})
        mixed["occupiedParcels"].append([9, 1])
        healthy = run(binary, root, mixed, "failed-neighbor")
        assert f"scene {broken_id} failed" in (root / "failed-neighbor.log").read_text(encoding="utf-8")
        with Image.open(healthy / "128,121.jpg") as tile:
            red, green, blue = tile.getpixel((100, 50))
            assert min(red, green) > blue + 25, "failed neighbor hid the yellow cuboid"
    finally:
        server.shutdown()
        thread.join()
        server.server_close()


if __name__ == "__main__":
    main()
