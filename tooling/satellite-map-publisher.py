#!/usr/bin/env python3
"""Publish complete Bevy satellite sections from one authoritative Genesis City Catalyst.

Requires Python 3.11+ and Pillow. Use --help for the once, watch and rollback commands.
"""
import argparse
import contextlib
import csv
import hashlib
import http.client
import io
import json
import logging
import os
from pathlib import Path
import re
import shutil
import signal
import stat
import subprocess
import tempfile
import time
import uuid
from urllib.error import HTTPError, URLError
from urllib.parse import urlsplit
from urllib.request import Request, urlopen

from PIL import Image

LOG = logging.getLogger("satellite-map")
# HUD parcel (0,0) occupies atlas [-1,0] on both axes. Sample its world square [0,1].
WORLD_WEST, WORLD_NORTH = -152, 153
TILE_PIXELS = {3: 512, **dict.fromkeys(range(4, 9), 1024)}
MAX_RESPONSE = 32 * 1024 * 1024
MAX_JPEG = 8 * 1024 * 1024
# HUD polls once a minute, Shop every five. Start the grace period at retirement,
# including when a long-lived current version is replaced by a rollback.
RETENTION_SECONDS = 24 * 60 * 60
MAX_RETRY_SECONDS = 6 * 60 * 60
VERSION = re.compile(r"bevy-[0-9a-f]{56}")
POINTER = re.compile(r"-?(?:0|[1-9]\d{0,6}),-?(?:0|[1-9]\d{0,6})", re.ASCII)


def encoded(value):
    return json.dumps(value, separators=(",", ":"), sort_keys=True, allow_nan=False).encode()


class Snapshot:
    def __init__(self, rows):
        if not isinstance(rows, list):
            raise ValueError("invalid active scene list")
        self.scenes = {}
        self.parcels = {}
        for row in rows:
            entity = row["id"]
            if not isinstance(entity, str) or not re.fullmatch(r"[a-zA-Z0-9]{1,128}", entity):
                raise ValueError("invalid scene ID")
            pointers = row["pointers"]
            if entity in self.scenes or not isinstance(pointers, list) or not pointers:
                raise ValueError("duplicate scene or missing pointers")
            footprint = []
            for pointer in pointers:
                if not isinstance(pointer, str) or not POINTER.fullmatch(pointer):
                    raise ValueError("invalid parcel pointer")
                parcel = tuple(map(int, pointer.split(",")))
                if parcel in self.parcels:
                    raise ValueError(f"duplicate active owner at {pointer}")
                self.parcels[parcel] = entity
                footprint.append(list(parcel))
            self.scenes[entity] = {"entityId": entity, "parcels": sorted(footprint)}
        self.occupied = sorted(self.parcels)

    def inputs(self, x, north, side, halo):
        return [(px, py) for py in range(north - side - halo, north + halo)
                for px in range(x - halo, x + side + halo) if (px, py) in self.parcels]

    def geometry(self, x, north, side):
        owners = {self.parcels[p] for p in self.inputs(x, north, side, 1)}
        return [self.scenes[key] for key in sorted(owners)]

    def digest(self, scope, x, north, side, realm, content, revision):
        # The fixed Genesis terrain samples the capped nine-parcel chamfer and then
        # bilinearly interpolates it. Scene geometry gets a separate one-parcel margin.
        inputs = ["bevy-jpeg-pyramid-v2", scope, realm, content, revision,
                  self.geometry(x, north, side), self.inputs(x, north, side, 10)]
        return hashlib.sha256(encoded(inputs)).hexdigest()

    def version(self, section, realm, content, revision):
        sx, sy = section
        # The host encodes only the parents. A library upgrade can reuse the renderer's JPEGs.
        encoders = [revision, Image.__version__, Image.core.jpeglib_version]
        digest = self.digest(section, WORLD_WEST + sx * 40, WORLD_NORTH - sy * 40, 40, realm, content, encoders)
        return "bevy-" + digest[:56]

    def batch_digests(self, section, realm, content, revision):
        return {key((bx, by)): self.digest(["L8", bx, by], WORLD_WEST + bx * 5 // 4, WORLD_NORTH - by * 5 // 4,
                                           5, realm, content, revision) for bx, by in batches(section)}


class ActiveScenes:
    """The endpoint returns 503 for incomplete replicas and a strong digest of every complete list."""
    def __init__(self, content):
        self.content = content.rstrip("/") + "/"
        parts = urlsplit(self.content)
        if parts.scheme not in ("https", "http") or not parts.hostname or parts.username is not None or parts.query or parts.fragment:
            raise ValueError("content-server must be a public HTTP(S) base URL")
        self.tag = None
        self.snapshot = None

    def read(self):
        headers = {"Cache-Control": "no-cache", "Accept": "application/json"}
        if self.tag:
            headers["If-None-Match"] = self.tag
        req = Request(self.content + "entities/active/scenes", headers=headers)
        try:
            with urlopen(req, timeout=30) as response:
                if response.status != 200:
                    raise ValueError(f"unexpected active-scene status {response.status}")
                body = response.read(MAX_RESPONSE + 1)
                if len(body) > MAX_RESPONSE:
                    raise ValueError("active scene list exceeds the byte limit")
                tag = '"' + hashlib.sha256(body).hexdigest() + '"'
                if response.headers.get("ETag") != tag:
                    raise ValueError("active scene list does not match Catalyst's strong ETag")
                self.snapshot = Snapshot(json.loads(body))
                self.tag = tag
        except HTTPError as exc:
            with exc:
                if exc.code != 304 or self.tag is None or exc.headers.get("ETag") != self.tag:
                    raise
        return self.snapshot


def sync_directory(path):
    if os.name == "posix":
        fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
        try:
            os.fsync(fd)
        finally:
            os.close(fd)


def atomic_json(path, value):
    path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as file:
        tmp = Path(file.name)
        try:
            file.write(encoded(value))
            file.flush()
            os.fsync(file.fileno())
        except BaseException:
            file.close()
            tmp.unlink(missing_ok=True)
            raise
    try:
        # The web service may read the manifest under a different user.
        tmp.chmod(0o644)
        os.replace(tmp, path)
        sync_directory(path.parent)
    finally:
        tmp.unlink(missing_ok=True)


def read_json(path, default):
    try:
        value = json.loads(path.read_bytes())
    except FileNotFoundError:
        return default
    if isinstance(default, dict) and not isinstance(value, dict):
        raise ValueError(f"expected a JSON object in {path.name}")
    return value


@contextlib.contextmanager
def lock(path, wait=True):
    """Kernel-owned locks release on process death. All writers must share this local filesystem."""
    # All locks live in .publisher, which also contains uncommitted capture work.
    path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    if os.name == "posix":
        path.parent.chmod(0o700)
    with path.open("a+b") as handle:
        if os.name == "nt":
            import msvcrt
            handle.seek(0)
            msvcrt.locking(handle.fileno(), msvcrt.LK_LOCK if wait else msvcrt.LK_NBLCK, 1)
        else:
            import fcntl
            fcntl.flock(handle, fcntl.LOCK_EX | (0 if wait else fcntl.LOCK_NB))
        yield


def key(section):
    return f"{section[0]},{section[1]}"


def read_manifest(root):
    manifest = read_json(root / "manifest.json", {"sections": {}})
    if not isinstance(manifest.get("sections"), dict):
        raise ValueError("invalid native manifest")
    return manifest


def advance(root, section, version):
    manifest = read_manifest(root)
    previous = manifest["sections"].get(key(section))
    if previous and previous != version:
        old = stored_version(root, section, previous)
        if not old.is_symlink() and old.is_dir():
            os.utime(old)
    manifest["sections"][key(section)] = version
    atomic_json(root / "manifest.json", manifest)
    LOG.info("published section %s %s", key(section), version)


def tile_path(root, level, x, y):
    return root / str(level) / f"{x},{y}.jpg"


def checked_jpeg(path, level):
    if path.parent.is_symlink() or path.is_symlink() or not stat.S_ISREG(path.lstat().st_mode):
        raise ValueError(f"expected regular JPEG at {path.name}")
    with path.open("rb") as file:
        data = file.read(MAX_JPEG + 1)
    if len(data) > MAX_JPEG:
        raise ValueError(f"oversized tile {path.name}")
    with Image.open(io.BytesIO(data), formats=["JPEG"]) as image:
        if image.size != (TILE_PIXELS[level],) * 2:
            raise ValueError(f"unexpected dimensions at {path.name}")
        image.load()
    return data


class NativeCapture:
    def __init__(self, command, timeout):
        self.command = command
        self.timeout = timeout

    def __call__(self, job, output):
        # The executable can be an OS-isolating launcher. Scenes receive a fresh home
        # and temp space, with no inherited DB, cloud, token or publisher settings.
        with tempfile.TemporaryDirectory(dir=output.parent) as temp:
            home = Path(temp)
            job_file = home / "job.json"
            job_file.write_bytes(encoded(job))
            env = {k: os.environ[k] for k in ("PATH", "SystemRoot", "WINDIR", "COMSPEC",
                                               "LANG", "LC_ALL", "VK_ICD_FILENAMES", "WGPU_BACKEND", "LD_LIBRARY_PATH")
                   if k in os.environ}
            for var in ("HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "TMP", "TEMP",
                        "TMPDIR", "XDG_CACHE_HOME", "XDG_CONFIG_HOME", "XDG_RUNTIME_DIR", "DCL_PROFILE_DIR",
                        "__GL_SHADER_DISK_CACHE_PATH", "MESA_SHADER_CACHE_DIR", "CUDA_CACHE_PATH"):
                env[var] = str(home)
            if os.name == "nt":
                # SHGetKnownFolderPath checks that both subdirectories of USERPROFILE exist.
                for var, folder in (("LOCALAPPDATA", "Local"), ("APPDATA", "Roaming")):
                    directory = home / "AppData" / folder
                    directory.mkdir(parents=True)
                    env[var] = str(directory)
            command = [*self.command, "--job", str(job_file), "--output", str(output)]
            with subprocess.Popen(command, env=env, cwd=home, stdin=subprocess.DEVNULL,
                                  start_new_session=os.name == "posix") as process:
                try:
                    status = process.wait(timeout=self.timeout)
                except (subprocess.TimeoutExpired, KeyboardInterrupt, SystemExit):
                    # The Linux launcher and renderer share the new process group.
                    if os.name == "posix":
                        with contextlib.suppress(ProcessLookupError):
                            os.killpg(process.pid, signal.SIGKILL)
                    else:
                        process.kill()
                    raise
                if status:
                    raise subprocess.CalledProcessError(status, command)


class ContainerCapture:
    """A fresh bounded Linux container per batch. Only the job and result directory are mounted."""
    def __init__(self, image, timeout, device, network):
        if not re.fullmatch(r"(?:[a-zA-Z0-9][a-zA-Z0-9._:/-]*@)?sha256:[0-9a-f]{64}", image):
            raise ValueError("capture image must be pinned by SHA-256 digest")
        if not network or not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9_.-]*", network):
            raise ValueError("specify the dedicated capture network")
        # A normal internal bridge still exposes services on the host's bridge address.
        # Pin the inspected ID so removing or replacing the network fails closed.
        [net] = json.loads(subprocess.check_output(
            ["docker", "network", "inspect", network], timeout=15, stdin=subprocess.DEVNULL))
        options = net.get("Options") or {}
        if (net.get("Driver") != "bridge" or net.get("Internal") is not True
                or net.get("EnableIPv6") is not False
                or options.get("com.docker.network.bridge.gateway_mode_ipv4") != "isolated"
                or not re.fullmatch(r"[0-9a-f]{64}", net.get("Id", ""))):
            raise ValueError("capture requires an internal IPv4 bridge with isolated gateway mode")
        self.network = net["Id"]
        self.image = image
        self.timeout = timeout
        self.device = device

    @staticmethod
    def mount(*fields):
        buf = io.StringIO()
        csv.writer(buf, lineterminator="\n").writerow(("type=bind", *fields))
        return buf.getvalue().rstrip("\n")

    def __call__(self, job, output):
        name = "satellite-" + uuid.uuid4().hex
        with tempfile.TemporaryDirectory(dir=output.parent) as temp:
            path = Path(temp) / "job.json"
            path.write_bytes(encoded(job))
            path.chmod(0o644)
            # Own the leaf directory on the host. A rootless daemon may map the
            # container UID differently; the publisher must still be able to unlink its files.
            output.chmod(0o755)
            leaves = output / "8"
            leaves.mkdir()
            leaves.chmod(0o777)
            uid = os.getuid() if hasattr(os, "getuid") else 65534
            gid = os.getgid() if hasattr(os, "getgid") else 65534
            command = ["docker", "run", "--rm", "--init", "--pull=never", "--name", name,
                       "--network", self.network, "--user", f"{uid or 65534}:{gid or 65534}", "--read-only", "--cap-drop=ALL",
                       "--security-opt=no-new-privileges", "--pids-limit", "512",
                       "--memory", "4g", "--cpus", "4", "--tmpfs", "/tmp:rw,size=1g,mode=1777",
                       "--env", "HOME=/tmp", "--env", "DCL_PROFILE_DIR=/tmp/profile",
                       "--mount", self.mount(f"src={path}", "dst=/job.json", "readonly"),
                       "--mount", self.mount(f"src={output}", "dst=/output")]
            if self.device:
                command.extend(["--device", self.device, "--group-add", str(os.stat(self.device).st_gid)])
            command.extend(["--entrypoint", "timeout", self.image, "--kill-after=5", str(self.timeout),
                            "satellite_capture", "--job", "/job.json", "--output", "/output"])
            try:
                subprocess.run(command, timeout=self.timeout + 30, check=True, stdin=subprocess.DEVNULL)
            except (subprocess.TimeoutExpired, KeyboardInterrupt, SystemExit):
                # The timeout inside the container also works if the publisher process dies.
                with contextlib.suppress(OSError, subprocess.SubprocessError):
                    subprocess.run(["docker", "rm", "--force", name], timeout=30, check=False)
                raise


def batches(section):
    sx, sy = section
    for by in range(sy * 32, (sy + 1) * 32, 4):
        for bx in range(sx * 32, (sx + 1) * 32, 4):
            yield bx, by


def write_jpeg_bytes(path, data):
    # A previous interrupted attempt may have linked this path to an immutable version.
    path.unlink(missing_ok=True)
    with path.open("xb") as file:
        file.write(data)
        file.flush()
        os.fsync(file.fileno())


def reuse_batch(previous, leaves, tiles):
    try:
        for tile in tiles:
            source = tile_path(previous, 8, tile["x"], tile["y"])
            data = checked_jpeg(source, 8)
            destination = leaves / source.name
            destination.unlink(missing_ok=True)
            try:
                os.link(source, destination)
            except OSError:
                write_jpeg_bytes(destination, data)
        return True
    except (OSError, ValueError, Image.DecompressionBombError) as exc:
        LOG.warning("capture will replace an unreadable batch from %s: %s", previous.name, exc)
        return False


def record_retry(path, digest, previous, *, failed):
    delay = min(MAX_RETRY_SECONDS, 2 * previous.get("delay", 150))
    retry = {"digest": digest, "delay": delay, "after": time.time() + delay, "failed": failed}
    atomic_json(path, retry)
    LOG.warning("%s %s, retry in %ds", path.parent.name, path.name, delay)
    return retry


def retry_pending(path, retry):
    now = time.time()
    if retry["after"] > now + retry["delay"]:
        # A backwards wall clock step must not postpone recovery indefinitely.
        retry["after"] = now + retry["delay"]
        atomic_json(path, retry)
    return retry["after"] > now


def build_leaves(work, snapshot, realm, content, section, capture, digests, previous, prior_digests):
    leaves = work / "tiles" / "8"
    leaves.mkdir(parents=True, exist_ok=True)
    degraded = {}
    for bx, by in batches(section):
        marker = work / f"complete-{bx},{by}"
        tiles = [{"level": 8, "x": x, "y": y} for y in range(by, by + 4)
                 for x in range(bx, bx + 4)]
        batch = key((bx, by))
        retry_path = work / f"retry-{batch}"
        staged = read_json(retry_path, {})
        retry = staged if staged.get("digest") == digests[batch] else {}
        pending = retry and retry_pending(retry_path, retry)
        complete = read_json(marker, None) == digests[batch]
        if not complete and pending and retry.get("failed"):
            raise ValueError(f"batch {batch} waiting to retry a failed capture")
        if complete or pending:
            try:
                for tile in tiles:
                    checked_jpeg(tile_path(work / "tiles", 8, tile["x"], tile["y"]), 8)
                if not complete:
                    degraded[batch] = retry
                continue
            except (OSError, ValueError, Image.DecompressionBombError):
                LOG.warning("recapturing damaged checkpoint %s", batch)
        # A partial rewrite must never become reusable if the authority later reverts.
        marker.unlink(missing_ok=True)
        if staged and not retry:
            retry_path.unlink(missing_ok=True)
        sync_directory(work)
        if prior_digests.get(batch) == digests[batch] and reuse_batch(previous, leaves, tiles):
            sync_directory(leaves)
            atomic_json(marker, digests[batch])
            continue
        retry = retry or prior_digests.get("_retries", {}).get(batch, {})
        if retry.get("digest") != digests[batch]:
            retry = {}
        if retry and retry_pending(retry_path, retry) and previous and reuse_batch(previous, leaves, tiles):
            degraded[batch] = retry
            continue
        job = {"realm": realm, "contentServer": content, "tiles": tiles,
               "occupiedParcels": snapshot.occupied,
               "scenes": snapshot.geometry(WORLD_WEST + bx * 5 // 4, WORLD_NORTH - by * 5 // 4, 5)}
        with tempfile.TemporaryDirectory(dir=work) as temp:
            output = Path(temp) / "output"
            output.mkdir()
            if retry:
                # Persist the existing delay before launching. A kill during the retry
                # must neither reset backoff nor certify partially rewritten leaves.
                atomic_json(retry_path, dict(retry, failed=True, after=time.time() + retry["delay"]))
            try:
                capture(job, output)
                if output.is_symlink() or output.resolve().parent != Path(temp).resolve():
                    raise ValueError("renderer replaced its output directory")
                partial = (output / "8/.degraded").exists()
                for tile in tiles:
                    leaf = tile_path(output, 8, tile["x"], tile["y"])
                    data = checked_jpeg(leaf, 8)
                    write_jpeg_bytes(leaves / leaf.name, data)
            except FAILURES:
                record_retry(retry_path, digests[batch], retry, failed=True)
                raise
        sync_directory(leaves)
        if partial:
            degraded[batch] = record_retry(retry_path, digests[batch], retry, failed=False)
        else:
            atomic_json(marker, digests[batch])
            retry_path.unlink(missing_ok=True)
    return degraded


def build_parents(tiles, section):
    sx, sy = section
    for level in range(7, 2, -1):
        (tiles / str(level)).mkdir(exist_ok=True)
        side = 1 << (level - 3)
        px = TILE_PIXELS[level]
        for y in range(sy * side, (sy + 1) * side):
            for x in range(sx * side, (sx + 1) * side):
                with Image.new("RGB", (px, px)) as parent:
                    for dy in (0, 1):
                        for dx in (0, 1):
                            child = tile_path(tiles, level + 1, 2*x + dx, 2*y + dy)
                            with Image.open(child) as image:
                                quadrant = image.convert("RGB").resize((px//2, px//2), Image.Resampling.LANCZOS)
                                parent.paste(quadrant, (dx * px//2, dy * px//2))
                                quadrant.close()
                    path = tile_path(tiles, level, x, y)
                    with path.open("wb") as file:
                        parent.save(file, format="JPEG", quality=90, subsampling=0)
                        file.flush()
                        os.fsync(file.fileno())
                    checked_jpeg(path, level)
        sync_directory(tiles / str(level))
    sync_directory(tiles)


def reset_work(work, parent):
    if work.is_symlink() or work.resolve().parent != parent.resolve():
        raise ValueError("invalid satellite staging directory")
    if work.exists():
        shutil.rmtree(work)
    work.mkdir(parents=True)


def holds_path(root):
    return root / ".publisher" / "holds.json"


def stored_version(root, section, version):
    if not VERSION.fullmatch(version):
        raise ValueError("invalid native version")
    return root / "sections" / key(section) / version


def retire_versions(root, section, current, trash, desired):
    """Move expired versions out of the public tree while holding the manifest lock."""
    name = key(section)
    held = read_json(holds_path(root), {}).get(name)
    directory = root / "sections" / name
    if directory.resolve() != root.resolve() / "sections" / name:
        raise ValueError("invalid satellite section directory")
    if not directory.is_dir():
        return
    cutoff = time.time() - RETENTION_SECONDS
    for path in directory.iterdir():
        if path.name in (current, held, desired) or not VERSION.fullmatch(path.name):
            continue
        if path.is_symlink() or not path.is_dir() or path.stat().st_mtime >= cutoff:
            continue
        trash.mkdir(parents=True, exist_ok=True)
        os.rename(path, trash / path.name)
        sync_directory(directory)


def remove_expired(root, section, trash):
    # Only the section writer does this. A crash leaves a private directory for its next pass.
    if trash.resolve() != root.resolve() / ".publisher" / "expired" / key(section):
        raise ValueError("invalid satellite retirement directory")
    if trash.is_dir():
        for path in trash.iterdir():
            if VERSION.fullmatch(path.name) and path.is_dir() and path.resolve() == trash.resolve() / path.name:
                receipt = root / ".publisher" / "receipts" / key(section) / (path.name + ".json")
                receipt.unlink(missing_ok=True)
                shutil.rmtree(path)


def validate_version(path, section):
    sx, sy = section
    for level in range(3, 9):
        side = 1 << (level - 3)
        for y in range(sy * side, (sy + 1) * side):
            for x in range(sx * side, (sx + 1) * side):
                checked_jpeg(tile_path(path, level, x, y), level)


def rollback(root, section, version):
    target = stored_version(root, section, version)
    validate_version(target, section)
    with lock(root / ".publisher" / "manifest.lock"):
        if not target.is_dir():
            raise ValueError("the requested version expired")
        path = holds_path(root)
        holds = read_json(path, {})
        holds[key(section)] = version
        atomic_json(path, holds)
        advance(root, section, version)


def resume(root, section):
    with lock(root / ".publisher" / "manifest.lock"):
        path = holds_path(root)
        holds = read_json(path, {})
        holds.pop(key(section), None)
        atomic_json(path, holds)


def publish_section(root, source, snapshot, realm, revision, section, capture):
    private = root / ".publisher"
    name = key(section)
    manifest_lock = private / "manifest.lock"
    trash = private / "expired" / name
    with lock(private / f"{name}.lock", wait=False):
        desired = snapshot.version(section, realm, source.content, revision)
        remove_expired(root, section, trash)
        with lock(manifest_lock):
            current = read_manifest(root)["sections"].get(name)
            held = read_json(holds_path(root), {}).get(name)
            if held:
                # A crash may have persisted the hold just before its manifest switch.
                if current != held:
                    if not stored_version(root, section, held).is_dir():
                        raise ValueError("missing held version")
                    advance(root, section, held)
            retire_versions(root, section, held or current, trash, desired)
        remove_expired(root, section, trash)
        if held:
            return True
        target = stored_version(root, section, desired)
        if current == desired and target.is_dir():
            return True
        work = private / "staging" / name
        receipts = private / "receipts" / name
        digests = snapshot.batch_digests(section, realm, source.content, revision)
        if not target.is_dir():
            previous = None
            prior_digests = {}
            if isinstance(current, str) and VERSION.fullmatch(current):
                previous = stored_version(root, section, current)
                prior_digests = read_json(receipts / (current + ".json"), {})
                retries = prior_digests.get("_retries")
                if prior_digests.get("_desired") == desired and previous.is_dir() and retries:
                    receipt = receipts / (current + ".json")
                    now = time.time()
                    if any(r["after"] > now + r["delay"] for r in retries.values()):
                        for retry in retries.values():
                            retry["after"] = min(retry["after"], now + retry["delay"])
                        atomic_json(receipt, prior_digests)
                    if all(r["after"] > now for r in retries.values()):
                        return True
            degraded = build_leaves(work, snapshot, realm, source.content, section, capture,
                                    digests, previous, prior_digests)
            if degraded:
                # Varying pixels from the same failed batches must not churn immutable URLs.
                partial = "bevy-" + hashlib.sha256(encoded([desired, sorted(degraded)])).hexdigest()[:56]
                target = stored_version(root, section, partial)
                digests = {k: v for k, v in digests.items() if k not in degraded}
                digests.update(_desired=desired, _retries=degraded)
                if current == partial and target.is_dir():
                    atomic_json(receipts / (partial + ".json"), digests)
                    return True
        if not target.is_dir():
            build_parents(work / "tiles", section)
        else:
            validate_version(target, section)
        latest = source.read()
        with lock(manifest_lock):
            if name in read_json(holds_path(root), {}):
                return True
            if latest.version(section, realm, source.content, revision) != desired:
                LOG.info("retaining checkpoints for superseded section %s %s", name, desired)
                return False
            if not target.is_dir():
                target.parent.mkdir(parents=True, exist_ok=True)
                os.rename(work / "tiles", target)
                sync_directory(target.parent)
                sync_directory(target.parent.parent)
                sync_directory(root)
            atomic_json(receipts / (target.name + ".json"), digests)
            advance(root, section, target.name)
            retire_versions(root, section, target.name, trash, desired)
        remove_expired(root, section, trash)
        if work.is_dir():
            reset_work(work, private / "staging")
        return True


FAILURES = (OSError, ValueError, TypeError, KeyError, RecursionError, URLError, http.client.HTTPException,
            Image.DecompressionBombError, subprocess.SubprocessError)


def reconcile(root, source, realm, revision, sections, capture):
    try:
        snapshot = source.read()
    except FAILURES as exc:
        LOG.error("active-scene reconciliation failed: %s", exc)
        return False
    ok = True
    for section in sections:
        try:
            if not publish_section(root, source, snapshot, realm, revision, section, capture):
                ok = False
            snapshot = source.snapshot
        except FAILURES as exc:
            LOG.error("section %s: %s", key(section), exc)
            ok = False
    return ok


def parse_section(value):
    if not re.fullmatch(r"[0-7],[0-7]", value):
        raise argparse.ArgumentTypeError("expected a Genesis City section from 0,0 to 7,7")
    return tuple(map(int, value.split(",")))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, required=True, help="dedicated native publication volume")
    parser.add_argument("--realm", help="public Genesis realm base URL")
    parser.add_argument("--content-server", help="public content base URL of one complete authoritative node")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--capture", type=Path, help="trusted capture executable or isolated launcher")
    mode.add_argument("--capture-image", help="local sha256 image ID or repository image pinned as name@sha256:digest")
    parser.add_argument("--capture-network", help="isolated Docker network with only read-only realm and content endpoints")
    parser.add_argument("--render-device", help="optional Linux render node for --capture-image")
    parser.add_argument("--renderer-revision", help="pinned identifier of renderer, assets and render settings")
    parser.add_argument("--section", type=parse_section, action="append", help="restrict to section (repeatable)")
    parser.add_argument("--timeout", type=int, default=600, help="seconds allowed per 16-tile capture")
    parser.add_argument("--interval", type=int, default=60, help="seconds between reconciliations")
    sub = parser.add_subparsers(dest="action", required=True)
    sub.add_parser("watch")
    sub.add_parser("once")
    undo = sub.add_parser("rollback", help="hold an already published immutable version")
    undo.add_argument("section_id", type=parse_section)
    undo.add_argument("version")
    go = sub.add_parser("resume", help="release a rollback hold")
    go.add_argument("section_id", type=parse_section)
    args = parser.parse_args()
    root = args.root.resolve()
    logging.basicConfig(level=logging.INFO, format="%(asctime)s %(levelname)s %(message)s")
    if args.action == "rollback":
        rollback(root, args.section_id, args.version)
        return 0
    if args.action == "resume":
        resume(root, args.section_id)
        return 0
    if not all((args.realm, args.content_server, args.capture or args.capture_image)):
        parser.error("watch/once require --realm, --content-server and a capture executable or image")
    if args.capture and not args.renderer_revision:
        parser.error("native capture requires --renderer-revision")
    if bool(args.capture_image) != bool(args.capture_network):
        parser.error("--capture-image and --capture-network must be supplied together")
    if args.render_device and (not args.capture_image or not re.fullmatch(r"/dev/dri/renderD[0-9]+", args.render_device)):
        parser.error("--render-device requires --capture-image and a /dev/dri/renderD* node")
    parts = urlsplit(args.realm)
    if parts.scheme not in ("http", "https") or not parts.hostname or parts.username or parts.query or parts.fragment:
        parser.error("realm must be a public HTTP(S) URL")
    if args.timeout <= 0 or args.interval <= 0:
        parser.error("timeout and interval must be positive")
    source = ActiveScenes(args.content_server)
    sections = args.section or [(x, y) for y in range(8) for x in range(8)]
    revision = [args.renderer_revision, args.capture_image]
    if args.capture_image:
        capture = ContainerCapture(args.capture_image, args.timeout, args.render_device, args.capture_network)
    else:
        capture = NativeCapture([str(args.capture.resolve(strict=True))], args.timeout)
    while True:
        ok = reconcile(root, source, args.realm, revision, sections, capture)
        if args.action == "once":
            return 0 if ok else 1
        time.sleep(args.interval)


def terminate(signum, _frame):
    raise SystemExit(128 + signum)


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, terminate)
    raise SystemExit(main())
