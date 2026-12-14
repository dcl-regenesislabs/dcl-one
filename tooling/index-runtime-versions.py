#!/usr/bin/env python3
"""Build a trusted pair of Shop test binaries and exercise their durable handoff."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
SHOP = Path("services/catalyst/shop/src/market/index_tests")
FIXTURE = SHOP / "version_checks.rs"
DRIVER = "market::index_tests::replay::versions::compare_index_versions"


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT, text=True).strip()


def build(tree, dest, debug):
    cmd = ["cargo", "test", "--locked", "-p", "catalyst-shop", "--lib",
           "--no-run", "--message-format=json-render-diagnostics"]
    if not debug:
        cmd.append("--release")
    result = subprocess.run(cmd, cwd=tree / "services/catalyst", check=True,
                            stdout=subprocess.PIPE, text=True)
    executables = [row["executable"] for row in map(json.loads, result.stdout.splitlines())
                   if row.get("executable") and row["target"]["name"] == "catalyst_shop"]
    if len(executables) != 1:
        raise ValueError("expected one Shop test executable")
    shutil.copy2(executables[0], dest)


def build_pair(ref, output, debug):
    if git("status", "--porcelain", "--untracked-files=normal"):
        raise ValueError("use a clean checkout for the candidate build")
    candidate = git("rev-parse", "HEAD")
    base = git("rev-parse", "--verify", "--end-of-options", ref + "^{commit}")
    if base == candidate:
        raise ValueError("baseline and candidate must be different commits")
    if git("diff", "--name-only", base, "HEAD", "--", "schemas"):
        raise ValueError("schema changes require a separate migration rehearsal")
    if output.exists() and any(output.iterdir()):
        raise ValueError("choose an empty build directory")
    output.mkdir(parents=True, exist_ok=True)
    print("baseline", base, "candidate", candidate, flush=True)
    # Keep both binaries even when Cargo uses the same target directory.
    with tempfile.TemporaryDirectory(prefix="index-baseline-") as tmp:
        tree = Path(tmp) / "checkout"
        git("worktree", "add", "--detach", "--quiet", str(tree), base)
        fixture = tree / FIXTURE
        replay = tree / SHOP / "replay.rs"
        try:
            original = replay.read_bytes()
            old_fixture = fixture.read_bytes() if fixture.exists() else None
            try:
                if b'mod versions;' not in original:
                    replay.write_bytes(original + b'\n#[path = "version_checks.rs"]\nmod versions;\n')
                fixture.write_bytes((ROOT / FIXTURE).read_bytes())
                build(tree, output / "baseline", debug)
            finally:
                replay.write_bytes(original)
                if old_fixture is None:
                    fixture.unlink(missing_ok=True)
                else:
                    fixture.write_bytes(old_fixture)
        finally:
            git("worktree", "remove", str(tree))
    build(ROOT, output / "candidate", debug)


def compare(baseline, candidate):
    if not os.environ.get("CATALYST_TEST_DATABASE_URL", "").strip():
        raise ValueError("set CATALYST_TEST_DATABASE_URL to a disposable cluster")
    if baseline.samefile(candidate):
        raise ValueError("supply two different Shop executables")
    env = dict(os.environ, INDEX_BASELINE_TEST_BINARY=str(baseline.resolve()))
    # The worker verifies the default scratch prefix before touching a database.
    env.pop("CATALYST_TEST_RUN_ID", None)
    try:
        result = subprocess.run([candidate.resolve(), "--ignored", "--exact", DRIVER, "--nocapture"],
                                env=env, text=True, stdout=subprocess.PIPE,
                                stderr=subprocess.STDOUT, timeout=600)
    except subprocess.TimeoutExpired as error:
        if error.output:
            output = error.output
            if isinstance(output, bytes):
                output = output.decode(errors="replace")
            print(output, file=sys.stderr)
        raise
    print(result.stdout, end="")
    if result.returncode or "test result: ok. 1 passed; 0 failed; 0 ignored;" not in result.stdout:
        raise ValueError("version comparison failed or did not run")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline-ref", help="trusted revision to build with the current fixture")
    parser.add_argument("--bin-dir", type=Path, required=True,
                        help="directory for the baseline and candidate executables")
    parser.add_argument("--debug", action="store_true", help="use the test profile for a local smoke run")
    args = parser.parse_args()
    output = args.bin_dir.resolve()
    if args.baseline_ref:
        build_pair(args.baseline_ref, output, args.debug)
    compare(output / "baseline", output / "candidate")


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, subprocess.SubprocessError) as error:
        sys.exit(str(error))
