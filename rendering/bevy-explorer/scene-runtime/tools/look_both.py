#!/usr/bin/env python3
"""What a case of `ui-compare` sends the engine from the guest and from V8, side by side.

    look_both.py <case> [ticks] [canvas]

Runs `look_at_a_scene` on `ui-compare` twice, once in each engine, and prints every tick in
which the two sent different things: the lines only one of them sent. With `canvas` the engine
says how big the canvas is, as the UI tests' does. For a case that is not in the tests
(`differences.tsx`), where the two are known to differ; a case that is in them prints nothing.
`DCL_TIMING_GUEST` picks another build of the guest.
"""
import os
import re
import subprocess
import sys

here = os.path.dirname(os.path.abspath(__file__))
source = os.path.normpath(os.path.join(here, "..", "..", "source"))
case = sys.argv[1]
ticks = sys.argv[2] if len(sys.argv) > 2 else "20"
canvas = len(sys.argv) > 3


def look(engine):
    env = dict(os.environ, DCL_LOOK_AT=os.path.join(here, "..", "scenes", "ui-compare"), DCL_LOOK_CASE=case)
    env.update(DCL_LOOK_TICKS=ticks, DCL_LOOK_SENT="1")
    if engine == "v8":
        env["DCL_LOOK_IN"] = "v8"
    if canvas:
        env["DCL_LOOK_CANVAS"] = "1"
    command = "cargo test -p dcl_wasmtime look_at_a_scene -- --ignored --nocapture".split()
    ran = subprocess.run(command, cwd=source, env=env, capture_output=True, text=True)
    if ran.returncode:
        sys.exit(ran.stdout[-3000:] + ran.stderr[-3000:])
    sent, logs = {}, []
    for line in ran.stdout.splitlines():
        match = re.match(r"tick (\d+): (.*)", line)
        if match:
            sent.setdefault(int(match.group(1)), []).append(match.group(2))
        elif line and not line.startswith(("running ", "test ", "a tick,")):
            logs.append(line)
    return sent, logs


guest, guest_logs = look("guest")
v8, v8_logs = look("v8")
different = 0
for tick in sorted(set(guest) | set(v8)):
    ours, theirs = guest.get(tick, []), v8.get(tick, [])
    if ours == theirs:
        continue
    different += 1
    print(f"tick {tick}")
    for line in ours:
        if line not in theirs:
            print(f"  guest: {line}")
    for line in theirs:
        if line not in ours:
            print(f"     v8: {line}")
if guest_logs != v8_logs:
    print("logged by the guest:", *guest_logs, sep="\n  ")
    print("logged by v8:", *v8_logs, sep="\n  ")
print(f"{different} of {max(len(guest), len(v8))} ticks differ")
