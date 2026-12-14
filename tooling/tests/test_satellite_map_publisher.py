"""Publisher tests use Catalyst's active-scenes wire format and the on-disk JPEG contract."""
import contextlib
import hashlib
import http.client
import http.server
import importlib.util
import json
import os
import subprocess
import sys
from pathlib import Path
import tempfile
import threading
import unittest
from unittest.mock import patch

from PIL import Image

TOOL = Path(__file__).resolve().parents[1] / "satellite-map-publisher.py"
A, B, C = ["bafy" + c * 55 for c in "abc"]


def scene(entity, *pointers):
    return {"id": entity, "pointers": pointers, "base": pointers[0], "timestamp": 1}


@contextlib.contextmanager
def authority():
    state = {"rows": [], "status": 200}

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            if self.path != "/content/entities/active/scenes":
                self.send_error(404)
                return
            body = json.dumps(state["rows"]).encode()
            tag = '"' + hashlib.sha256(body).hexdigest() + '"'
            status = state["status"]
            if status == 200 and self.headers.get("If-None-Match") == tag:
                status = 304
            self.send_response(status)
            self.send_header("ETag", tag)
            self.end_headers()
            if status != 304:
                self.wfile.write(body)

        def log_message(self, *_):
            pass

    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield f"http://127.0.0.1:{server.server_port}/content/", state
        finally:
            server.shutdown()
            thread.join()


class MapPublisherTests(unittest.TestCase):
    def setUp(self):
        spec = importlib.util.spec_from_file_location("satellite_map", TOOL)
        self.pub = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.pub)
        self.temp = self.enterContext(tempfile.TemporaryDirectory())
        self.root = Path(self.temp) / "public"
        self.origin, self.state = self.enterContext(authority())
        self.source = self.pub.ActiveScenes(self.origin)
        self.jobs = []
        self.enterContext(patch.object(self.pub, 'TILE_PIXELS', {3: 8, **dict.fromkeys(range(4, 9), 16)}))
        self.enterContext(patch.object(os, 'fsync'))

    def fixture_capture(self, job, output):
        self.jobs.append(job)
        color = sum(ord(item["entityId"][-1]) * 63 for item in job["scenes"]) % 256
        for tile in job["tiles"]:
            path = output / str(tile["level"]) / f"{tile['x']},{tile['y']}.jpg"
            path.parent.mkdir(exist_ok=True)
            with Image.new("RGB", (16, 16), (tile["x"] % 4 * 60, tile["y"] % 4 * 60, color)) as image:
                image.save(path, quality=95)

    def publish(self, sections=((0, 0),), capture=None):
        return self.pub.reconcile(self.root, self.source, "test-realm", "rev1", sections,
                                  capture or self.fixture_capture)

    def manifest(self):
        return json.loads((self.root / "manifest.json").read_text())["sections"]

    def test_api_coalesces_local_synced_shrink_removal_and_restart(self):
        # x=-113 is the last parcel in column 0. x=-112 is the first in column 1.
        sections = [(0, 0), (1, 0), (2, 0)]
        self.state["rows"] = [scene(A, "-113,141", "-112,141"), scene(C, "-64,141")]
        self.assertTrue(self.publish(sections))
        first = self.manifest()
        self.assertRegex(first["0,0"], r"^bevy-[0-9a-f]{56}$")
        self.assertEqual(len(self.jobs), 3 * 64)
        self.assertEqual(len(self.jobs[0]["tiles"]), 16)
        self.assertEqual(self.jobs[0]["tiles"][0], {"level": 8, "x": 0, "y": 0})
        self.assertTrue(any(j["scenes"] == [{"entityId": A, "parcels": [[-113, 141], [-112, 141]]}]
                            for j in self.jobs))
        self.assertTrue(any(not j["scenes"] for j in self.jobs))
        # A restarted worker sees only the durable publication and the authority's new state.
        self.source = self.pub.ActiveScenes(self.origin)
        self.jobs.clear()
        self.assertTrue(self.publish(sections))
        self.assertFalse(self.jobs)
        self.state["rows"] = [scene(B, "-110,141"), scene(C, "-64,141")]
        self.assertTrue(self.publish(sections))
        second = self.manifest()
        self.assertNotEqual(first["0,0"], second["0,0"])
        self.assertNotEqual(first["1,0"], second["1,0"])
        self.assertEqual(first["2,0"], second["2,0"])
        self.assertEqual(len(self.jobs), 30)  # six 5-parcel columns × five rows intersect the terrain change
        changed = Path("8/32,9.jpg")
        base = self.root / "sections/1,0"
        self.assertNotEqual((base / first["1,0"] / changed).read_bytes(),
                            (base / second["1,0"] / changed).read_bytes())
        self.state["rows"] = [scene(C, "-64,141")]
        self.assertTrue(self.publish(sections))
        final = self.manifest()
        self.assertNotEqual(final["0,0"], second["0,0"])  # vacated parcel was in its terrain halo
        self.assertNotEqual(final["1,0"], second["1,0"])
        self.assertEqual(final["2,0"], first["2,0"])
        for versions in (first, second, final):
            self.assertTrue((self.root / "sections/1,0" / versions["1,0"] / "8/32,0.jpg").is_file())

    def test_one_parcel_redeploy_reuses_only_independent_batches(self):
        self.state["rows"] = [scene(A, "-149,150")]
        self.assertTrue(self.publish())
        first = self.root / "sections/0,0" / self.manifest()["0,0"]
        old_changed = (first / "8/0,0.jpg").read_bytes()
        old_reused = (first / "8/4,0.jpg").read_bytes()
        self.state["rows"] = [scene(B, "-149,150")]
        self.jobs.clear()
        self.source = self.pub.ActiveScenes(self.origin)
        self.assertTrue(self.publish())
        second = self.root / "sections/0,0" / self.manifest()["0,0"]
        self.assertEqual(len(self.jobs), 1)
        self.assertEqual(self.jobs[0]["tiles"][0], {"level": 8, "x": 0, "y": 0})
        self.assertNotEqual(old_changed, (second / "8/0,0.jpg").read_bytes())
        self.assertEqual(old_reused, (second / "8/4,0.jpg").read_bytes())
        self.assertEqual(old_changed, (first / "8/0,0.jpg").read_bytes())
        self.assertEqual(old_reused, (first / "8/4,0.jpg").read_bytes())

    def test_hard_failures_back_off_across_restarts_until_inputs_change(self):
        self.state["rows"] = [scene(A, "-149,150")]
        clock = self.enterContext(patch.object(self.pub.time, "time", return_value=self.pub.time.time()))
        failures = []

        def fail(job, output):
            failures.append(job["scenes"][0]["entityId"])
            raise subprocess.CalledProcessError(1, "renderer")

        self.assertFalse(self.publish(capture=fail))
        self.source = self.pub.ActiveScenes(self.origin)
        clock.return_value += 299
        self.assertFalse(self.publish(capture=fail))
        self.assertEqual(failures, [A])
        clock.return_value += 1
        self.assertFalse(self.publish(capture=fail))
        clock.return_value += 599
        self.assertFalse(self.publish(capture=fail))
        self.assertEqual(failures, [A, A])
        self.state["rows"] = [scene(B, "-149,150")]
        self.assertFalse(self.publish(capture=fail))
        self.assertEqual(failures, [A, A, B])
        self.assertFalse((self.root / "manifest.json").exists())

    def test_interrupted_retry_preserves_delay_until_capture_completes(self):
        clock = self.enterContext(patch.object(self.pub.time, "time", return_value=self.pub.time.time()))

        def fail(*_):
            raise subprocess.TimeoutExpired("renderer", 1)

        self.assertFalse(self.publish(capture=fail))
        clock.return_value += 301
        self.assertFalse(self.publish(capture=fail))
        clock.return_value += 601

        def stop(*_):
            raise SystemExit(143)

        with self.assertRaises(SystemExit):
            self.publish(capture=stop)
        self.source = self.pub.ActiveScenes(self.origin)
        clock.return_value += 599
        self.assertFalse(self.publish(capture=lambda *_: self.fail("interruption reset the delay")))
        clock.return_value += 1
        self.assertFalse(self.publish(capture=fail))
        clock.return_value += 1199
        self.assertFalse(self.publish(capture=lambda *_: self.fail("retry did not double")))

    def test_incomplete_run_remembers_degraded_and_timed_out_batches(self):
        clock = self.enterContext(patch.object(self.pub.time, "time", return_value=self.pub.time.time()))
        self.state["rows"] = [scene(A, "-149,150")]

        def interrupted(job, output):
            if not job["scenes"]:
                raise subprocess.TimeoutExpired("renderer", 1)
            self.fixture_capture(job, output)
            (output / "8/.degraded").touch()

        self.assertFalse(self.publish(capture=interrupted))
        self.assertFalse(self.publish(capture=lambda *_: self.fail("early retry")))
        self.assertFalse((self.root / "manifest.json").exists())
        self.jobs.clear()
        clock.return_value += 301
        self.assertTrue(self.publish())
        self.assertEqual(len(self.jobs), 64)

    def test_degraded_capture_retries_only_the_failed_batch_without_a_deployment(self):
        self.state["rows"] = [scene(A, "-149,150")]
        clock = self.enterContext(patch.object(self.pub.time, "time", return_value=self.pub.time.time()))
        vary = False

        def partial(job, output):
            self.fixture_capture(job if vary else {**job, "scenes": []}, output)
            if job["scenes"]:
                (output / "8/.degraded").touch()

        self.assertTrue(self.publish(capture=partial))
        degraded = self.manifest()["0,0"]
        tiles = self.root / "sections/0,0" / degraded
        before = (tiles / "8/0,0.jpg").read_bytes()
        self.assertFalse((tiles / "8/.degraded").exists())
        self.jobs.clear()
        self.source = self.pub.ActiveScenes(self.origin)
        self.assertTrue(self.publish(capture=partial))
        self.assertFalse(self.jobs, "a restart must not bypass backoff")
        clock.return_value += 300
        vary = True
        self.assertTrue(self.publish(capture=partial))
        self.assertEqual(len(self.jobs), 1)
        self.assertEqual(self.manifest()["0,0"], degraded)
        self.jobs.clear()
        clock.return_value += 599
        self.assertTrue(self.publish())
        self.assertFalse(self.jobs)
        clock.return_value += 1
        self.assertTrue(self.publish())
        clean = self.manifest()["0,0"]
        self.assertEqual(len(self.jobs), 1)
        self.assertNotEqual(clean, degraded)
        self.assertNotEqual((self.root / "sections/0,0" / clean / "8/0,0.jpg").read_bytes(), before)
        self.assertEqual((tiles / "8/0,0.jpg").read_bytes(), before)
        self.assertTrue(self.publish(capture=lambda *_: self.fail("clean version retried")))

    def test_redeployment_bypasses_a_degraded_batch_delay(self):
        self.state["rows"] = [scene(A, "-149,150")]

        def partial(job, output):
            self.fixture_capture(job, output)
            if job["scenes"]:
                (output / "8/.degraded").touch()

        self.assertTrue(self.publish(capture=partial))
        self.jobs.clear()
        self.state["rows"].append(scene(B, "-125,150"))
        self.assertTrue(self.publish(capture=partial))
        self.assertEqual([s["entityId"] for j in self.jobs for s in j["scenes"]], [B])
        self.jobs.clear()
        self.state["rows"][0] = scene(C, "-149,150")
        self.assertTrue(self.publish())
        self.assertEqual([s["entityId"] for j in self.jobs for s in j["scenes"]], [C])

    def test_encoder_upgrade_changes_parents_without_recapturing_leaves(self):
        snapshot = self.source.read()
        args = ((0, 0), "realm", self.origin, "capture")
        before = snapshot.version(*args)
        leaves = snapshot.batch_digests(*args)
        with patch.object(Image, "__version__", "upgraded"):
            self.assertNotEqual(snapshot.version(*args), before)
            self.assertEqual(snapshot.batch_digests(*args), leaves)

    def test_incomplete_or_deep_authority_json_does_not_stop_the_watcher(self):
        for error in (RecursionError(), http.client.IncompleteRead(b"[")):
            with patch.object(self.source, "read", side_effect=error):
                self.assertFalse(self.publish())
        self.assertFalse((self.root / "manifest.json").exists())

    def test_non_object_manifest_does_not_stop_the_watcher(self):
        self.root.mkdir()
        (self.root / "manifest.json").write_text("[]")
        self.assertFalse(self.publish())

    def test_batch_selects_world_parcels_covered_by_the_hud_atlas(self):
        # Atlas (-153, 152) corresponds to world (-152, 153), since parcel (0,0)
        # is displayed on [-1,0] in each HUD axis. This parcel touches the NE halo.
        self.state["rows"] = [scene(A, "-147,153")]
        self.assertTrue(self.publish())
        self.assertEqual(self.jobs[0]["scenes"], [{"entityId": A, "parcels": [[-147, 153]]}])

    def test_pyramid_uses_north_west_north_east_south_west_south_east(self):
        self.assertTrue(self.publish())
        base = self.root / "sections/0,0" / self.manifest()["0,0"]
        self.assertEqual(len(list(base.rglob("*.jpg"))), 1365)
        if os.name == "posix":
            self.assertEqual((self.root / ".publisher").stat().st_mode & 0o777, 0o700)
            self.assertEqual((self.root / "manifest.json").stat().st_mode & 0o777, 0o644)
        with Image.open(base / "7/0,0.jpg") as parent:
            for xy, expected in [((3, 3), (0, 0)), ((12, 3), (60, 0)),
                                 ((3, 12), (0, 60)), ((12, 12), (60, 60))]:
                self.assertTrue(all(abs(a - b) < 6 for a, b in zip(parent.getpixel(xy), expected)))
        with Image.open(base / "3/0,0.jpg") as overview:
            self.assertEqual(overview.size, (8, 8))

    def test_stale_partial_and_unavailable_never_advance_manifest(self):
        self.assertTrue(self.publish())
        original = self.manifest()
        self.state["rows"] = [scene(A, "-140,140")]

        def stale(job, output):
            self.fixture_capture(job, output)
            self.state["rows"] = [scene(B, "-140,140")]

        self.assertFalse(self.publish(capture=stale))
        self.assertEqual(self.manifest(), original)
        self.assertFalse(self.publish(capture=lambda job, output: None))
        self.assertEqual(self.manifest(), original)
        self.state["status"] = 503
        self.assertFalse(self.publish())
        self.assertEqual(self.manifest(), original)
        self.state["status"] = 200
        with patch.object(self.pub.time, "time", return_value=self.pub.time.time() + 301):
            self.assertTrue(self.publish())
        self.assertNotEqual(self.manifest(), original)

    def test_failed_authority_reread_resumes_without_recapture(self):
        self.state["rows"] = [scene(A, "-149,150")]
        self.assertTrue(self.publish())
        original = self.manifest()
        self.state["rows"] = [scene(B, "-149,150")]
        self.jobs.clear()

        def authority_unavailable(job, output):
            self.fixture_capture(job, output)
            self.state["status"] = 503

        self.assertFalse(self.publish(capture=authority_unavailable))
        self.assertEqual(self.manifest(), original)
        self.assertEqual(len(self.jobs), 1)
        self.state["status"] = 200
        self.jobs.clear()
        self.source = self.pub.ActiveScenes(self.origin)
        self.assertTrue(self.publish())
        self.assertNotEqual(self.manifest(), original)
        self.assertFalse(self.jobs)

    def test_first_publication_keeps_unaffected_checkpoints_after_a_redeploy(self):
        self.state["rows"] = [scene(A, "-149,150")]

        def redeploy(job, output):
            self.fixture_capture(job, output)
            self.state["rows"] = [scene(B, "-149,150")]

        self.assertFalse(self.publish(capture=redeploy))
        self.assertEqual(len(self.jobs), 64)
        self.assertFalse((self.root / "manifest.json").exists())
        self.jobs.clear()
        self.assertTrue(self.publish())
        self.assertEqual(len(self.jobs), 1)
        self.assertEqual(self.jobs[0]["scenes"][0]["entityId"], B)

    def test_pruning_rejects_a_directory_outside_the_private_retirement_tree(self):
        elsewhere = self.root / "sections/0,0"
        version = elsewhere / ("bevy-" + "a" * 56)
        version.mkdir(parents=True)
        with self.assertRaises(ValueError):
            self.pub.remove_expired(self.root, (0, 0), elsewhere)
        self.assertTrue(version.is_dir())

    def test_pruning_protects_recent_retirements_and_removes_expired_receipts(self):
        self.assertTrue(self.publish())
        first = self.manifest()["0,0"]
        directory = self.root / "sections/0,0"
        receipt = self.root / ".publisher/receipts/0,0" / (first + ".json")
        # A long-lived current version was still advertised immediately before the switch.
        os.utime(directory / first, (1, 1))
        self.state["rows"] = [scene(A, "-149,150")]
        self.assertTrue(self.publish())
        second = self.manifest()["0,0"]
        self.assertTrue(receipt.is_file())
        self.assertTrue((directory / first).is_dir())
        os.utime(directory / first, (1, 1))
        self.state["rows"] = [scene(B, "-149,150")]
        self.assertTrue(self.publish())
        self.assertFalse((directory / first).exists())
        self.assertFalse(receipt.exists())
        self.assertTrue((directory / second).is_dir())
        self.pub.rollback(self.root, (0, 0), second)
        self.assertEqual(self.manifest()["0,0"], second)
        self.state["rows"] = [scene(C, "-149,150")]
        for path in directory.iterdir():
            os.utime(path, (1, 1))
        self.assertTrue(self.publish())
        self.assertEqual(list(directory.iterdir()), [directory / second])

    def test_hold_set_during_capture_wins_the_manifest_switch(self):
        self.assertTrue(self.publish())
        original = self.manifest()["0,0"]
        self.state["rows"] = [scene(A, "-149,150")]

        def hold(job, output):
            self.pub.rollback(self.root, (0, 0), original)
            self.fixture_capture(job, output)

        self.assertTrue(self.publish(capture=hold))
        self.assertEqual(self.manifest()["0,0"], original)
        self.pub.resume(self.root, (0, 0))
        self.jobs.clear()
        self.assertTrue(self.publish())
        self.assertNotEqual(self.manifest()["0,0"], original)
        self.assertFalse(self.jobs)

    def test_conflicting_parcel_owners_fail_closed(self):
        self.state["rows"] = [scene(A, "0,0"), scene(B, "0,0")]
        self.assertFalse(self.publish())
        self.assertFalse((self.root / "manifest.json").exists())

    def test_rollback_persists_until_resume(self):
        self.assertTrue(self.publish())
        old = self.manifest()["0,0"]
        self.state["rows"] = [scene(B, "-140,140")]
        self.assertTrue(self.publish())
        newer = self.manifest()["0,0"]
        self.pub.rollback(self.root, (0, 0), old)
        self.assertTrue(self.publish())
        self.assertEqual(self.manifest()["0,0"], old)
        os.utime(self.root / "sections/0,0" / newer, (1, 1))
        self.pub.resume(self.root, (0, 0))
        self.jobs.clear()
        self.assertTrue(self.publish())
        self.assertEqual(self.manifest()["0,0"], newer)
        self.assertFalse(self.jobs)

    def test_interrupted_batch_resumes_without_rerendering_completed_batches(self):
        def interrupt(job, output):
            if len(self.jobs) == 1:
                raise RuntimeError("interrupted worker")
            self.fixture_capture(job, output)

        with self.assertRaises(RuntimeError):
            self.publish(capture=interrupt)
        self.assertFalse((self.root / "manifest.json").exists())
        self.jobs.clear()
        self.source = self.pub.ActiveScenes(self.origin)
        self.assertTrue(self.publish())
        self.assertEqual(len(self.jobs), 63)
        self.assertEqual(self.jobs[0]["tiles"][0], {"level": 8, "x": 4, "y": 0})

    def test_restart_recaptures_a_damaged_checkpoint(self):
        def interrupt(job, output):
            if self.jobs:
                raise RuntimeError("interrupted worker")
            self.fixture_capture(job, output)

        with self.assertRaises(RuntimeError):
            self.publish(capture=interrupt)
        checkpoint = self.root / ".publisher/staging/0,0/tiles/8/0,0.jpg"
        checkpoint.write_bytes(b"partial")
        self.jobs.clear()
        self.assertTrue(self.publish())
        self.assertEqual(len(self.jobs), 64)
        version = self.manifest()["0,0"]
        with Image.open(self.root / "sections/0,0" / version / "8/0,0.jpg") as tile:
            tile.load()

    def test_terrain_occupancy_and_scene_hashes_use_separate_halos(self):
        self.state["rows"] = [scene(A, "-104,141")]
        first = self.source.read()
        def version(snapshot):
            return snapshot.version((0, 0), "realm", self.origin, "capture")
        self.state["rows"] = [scene(B, "-104,141")]
        self.assertEqual(version(self.source.read()), version(first))
        self.state["rows"] = []
        self.assertNotEqual(version(self.source.read()), version(first))

    def test_second_worker_cannot_replace_the_active_render(self):
        busy = []
        def compete(job, output):
            if not busy:
                busy.append(self.publish(capture=lambda *_: self.fail("overlapping capture")))
            self.fixture_capture(job, output)
        self.assertTrue(self.publish(capture=compete))
        self.assertEqual(busy, [False])

    def test_cannot_restore_an_incomplete_existing_version(self):
        old = "bevy-" + "0" * 56
        (self.root / "sections/0,0" / old).mkdir(parents=True)
        with self.assertRaises((ValueError, OSError)):
            self.pub.rollback(self.root, (0, 0), old)
        self.assertFalse((self.root / "manifest.json").exists())

    def isolated_capture(self, image, timeout=15):
        network = {"Driver": "bridge", "Internal": True, "EnableIPv6": False, "Id": "c" * 64,
                   "Options": {"com.docker.network.bridge.gateway_mode_ipv4": "isolated"}}
        with patch.object(self.pub.subprocess, "check_output", return_value=json.dumps([network]).encode()):
            return self.pub.ContainerCapture(image, timeout, None, "satellite-assets")

    def test_container_refuses_unrestricted_networks(self):
        image = "sha256:" + "a" * 64
        for change in ({"Driver": "host"}, {"Internal": False}, {"EnableIPv6": True},
                       {"Options": {}}, {"Options": None}, {"Id": "bridge"}):
            network = {"Driver": "bridge", "Internal": True, "EnableIPv6": False, "Id": "c" * 64,
                       "Options": {"com.docker.network.bridge.gateway_mode_ipv4": "isolated"}, **change}
            with self.subTest(change=change), patch.object(
                    self.pub.subprocess, "check_output", return_value=json.dumps([network]).encode()):
                with self.assertRaises(ValueError):
                    self.pub.ContainerCapture(image, 15, None, "satellite-assets")

    def test_container_receives_only_job_and_result_mounts(self):
        self.isolated_capture("sha256:" + "f" * 64)
        with self.assertRaises(ValueError):
            self.isolated_capture("satellite-capture:latest")
        # Record the launch boundary without requiring a GPU or Docker daemon.
        capture = self.isolated_capture("fixture@sha256:" + "a" * 64)
        output = Path(self.temp) / "output"
        output.mkdir()
        with (patch.object(self.pub.subprocess, "run") as run,
              patch.object(os, "getuid", return_value=1001, create=True),
              patch.object(os, "getgid", return_value=1002, create=True)):
            capture({"tiles": []}, output)
        command = run.call_args_list[0].args[0]
        self.assertEqual(command[command.index("--network") + 1], "c" * 64)
        self.assertIn("--read-only", command)
        self.assertIn("--cap-drop=ALL", command)
        self.assertIn("--security-opt=no-new-privileges", command)
        self.assertEqual(command[command.index("--user") + 1], "1001:1002")
        if os.name == "posix":
            self.assertEqual(output.stat().st_mode & 0o777, 0o755)
            self.assertEqual((output / "8").stat().st_mode & 0o777, 0o777)
        self.assertIn("--memory", command)
        self.assertIn("--pids-limit", command)
        mounts = [command[i+1] for i, flag in enumerate(command) if flag == "--mount"]
        self.assertEqual(len(mounts), 2)
        self.assertTrue(any("dst=/job.json,readonly" in mount for mount in mounts))
        self.assertTrue(any(f"src={output},dst=/output" in mount for mount in mounts))
        self.assertFalse(any("manifest" in mount or "docker.sock" in mount for mount in mounts))

    def test_container_is_removed_on_publisher_shutdown(self):
        capture = self.isolated_capture("sha256:" + "a" * 64)
        output = Path(self.temp) / "output"
        output.mkdir()
        with patch.object(self.pub.subprocess, "run", side_effect=[SystemExit(143), None]) as run:
            with self.assertRaises(SystemExit):
                capture({"tiles": []}, output)
        command = run.call_args_list[0].args[0]
        self.assertEqual(run.call_args.args[0], ["docker", "rm", "--force", command[command.index("--name") + 1]])

    def test_once_cli_publishes_all_production_size_tiles_from_a_subprocess(self):
        # A deterministic stand-in for the external Bevy capture binary.
        fixture = Path(self.temp) / "fixture.py"
        for name, blue in (("vacant", 0), ("occupied", 200)):
            with Image.new("RGB", (1024, 1024), (0, 0, blue)) as pixels:
                pixels.save(fixture.with_name(name + ".jpg"))
        fixture.write_text(
            "#!" + sys.executable + "\n"
            "import json, os, shutil, sys\nfrom pathlib import Path\n"
            "assert not set(os.environ) & {'PGPASSWORD','DATABASE_URL','AWS_SECRET_ACCESS_KEY'}\n"
            "job=json.loads(Path(sys.argv[2]).read_bytes()); out=Path(sys.argv[4])\n"
            "assert sys.argv[1]=='--job' and sys.argv[3]=='--output' and len(job['tiles'])==16\n"
            "assert job['occupiedParcels']==[[-150,148]]\n(out/'8').mkdir()\n"
            "for t in job['tiles']:\n"
            "    p=out/'8'/f\"{t['x']},{t['y']}.jpg\"\n"
            "    shutil.copyfile(Path(__file__).with_name(('occupied' if job['scenes'] else 'vacant')+'.jpg'), p)\n"
        )
        if os.name == "nt":
            executable = fixture.with_suffix(".cmd")
            executable.write_text(f'@"{sys.executable}" -B "{fixture}" %*\n')
        else:
            executable = fixture
            executable.chmod(0o755)
        self.state["rows"] = [scene(A, "-150,148")]
        args = [sys.executable, "-B", str(TOOL), "--root", str(self.root),
                "--realm", self.origin.removesuffix("/content/"), "--content-server", self.origin,
                "--section", "0,0", "--capture", str(executable), "--renderer-revision", "test", "once"]
        env = dict(os.environ, PGPASSWORD="fixture", DATABASE_URL="fixture", AWS_SECRET_ACCESS_KEY="fixture")
        subprocess.run(args, check=True, env=env, timeout=600)
        version = self.manifest()["0,0"]
        section = self.root / "sections/0,0" / version
        self.assertEqual(len(list(section.rglob("*.jpg"))), 1365)
        for level in range(3, 9):
            with Image.open(section / str(level) / "0,0.jpg") as tile:
                tile.load()
                self.assertEqual(tile.format, "JPEG")
                self.assertEqual(tile.size, (512, 512) if level == 3 else (1024, 1024))
        with Image.open(section / "8/0,0.jpg") as tile:
            self.assertGreater(tile.getpixel((512, 512))[2], 190)
        subprocess.run(args, check=True, env=env, timeout=30)
        self.assertEqual(self.manifest()["0,0"], version)

    @unittest.skipUnless(os.name == "posix", "POSIX process groups")
    def test_timed_out_launcher_stops_its_renderer(self):
        output = Path(self.temp) / "output"
        output.mkdir()
        launcher = Path(self.temp) / "launcher.py"
        launcher.write_text(
            "import subprocess, sys, time\n"
            "subprocess.Popen([sys.executable, '-c', "
            "\"import sys,time; from pathlib import Path; out=Path(sys.argv[1]); "
            "(out/'started').touch(); time.sleep(2); (out/'survived').touch()\", sys.argv[-1]])\n"
            "time.sleep(10)\n"
        )
        with self.assertRaises(subprocess.TimeoutExpired):
            self.pub.NativeCapture([sys.executable, str(launcher)], 1)({}, output)
        self.assertTrue((output / "started").exists())
        self.pub.time.sleep(2)
        self.assertFalse((output / "survived").exists())

    def test_render_process_gets_no_publisher_credentials(self):
        script = Path(self.temp) / "capture.py"
        script.write_text(
            "import json, os, sys\nfrom pathlib import Path\n"
            "out=Path(sys.argv[sys.argv.index('--output')+1])\n"
            "job=json.loads(Path(sys.argv[sys.argv.index('--job')+1]).read_text())\n"
            "if os.name == 'nt':\n"
            "    assert all(Path(os.environ[k]).is_dir() for k in ('APPDATA', 'LOCALAPPDATA'))\n"
            "    assert Path(os.environ['LOCALAPPDATA']) == Path(os.environ['USERPROFILE'])/'AppData/Local'\n"
            "(out/'result').write_text(json.dumps([job, dict(os.environ), os.path.expanduser('~'), os.getenv('DCL_PROFILE_DIR')]))\n"
        )
        output = Path(self.temp) / "out"
        output.mkdir()
        with patch.dict(os.environ, {"PGPASSWORD": "test", "DATABASE_URL": "test",
                                     "AWS_SECRET_ACCESS_KEY": "test", "WGPU_BACKEND": "vulkan"}):
            self.pub.NativeCapture([sys.executable, str(script)], 30)({"tiles": []}, output)
        job, env, home, profile = json.loads((output / "result").read_text())
        self.assertEqual(job, {"tiles": []})
        self.assertFalse(set(env) & {"PGPASSWORD", "DATABASE_URL", "AWS_SECRET_ACCESS_KEY"})
        self.assertTrue(Path(home).is_relative_to(self.temp))
        self.assertEqual(home, profile)
        self.assertEqual(env["WGPU_BACKEND"], "vulkan")
        for var in ("__GL_SHADER_DISK_CACHE_PATH", "MESA_SHADER_CACHE_DIR", "CUDA_CACHE_PATH"):
            self.assertEqual(env[var], home)


if __name__ == "__main__":
    unittest.main()
