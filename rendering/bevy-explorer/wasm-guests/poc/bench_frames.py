#!/usr/bin/env python3
"""Count the frames a scene missed at each load size, for the wasm scene proof of concept.

The scene is `poc/js-bench`: the js-scene bundle with a `bench` entry in its scene.json, which
steps through load sizes and logs `load: N moving entities from tick T` at each. The engine's
`/scene_frames` console command answers `{tick, frames, missed}` for the scene the player
stands in, where `missed` counts the frames that began while the scene was still running its
previous tick.

    bench_frames.py native <seconds>     poll a native client's console, then print the table
    bench_frames.py table <file.json>    print the table for {"samples": [[ms, tick, frames,
                                         missed], ...], "logs": "..."} collected elsewhere
"""
import json
import re
import sys
import time
import urllib.request

URL = "http://127.0.0.1:15702"
TOKEN = "wasmpoc"


def rpc(method, params):
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).encode()
    request = urllib.request.Request(URL, body, {"content-type": "application/json"})
    return json.load(urllib.request.urlopen(request, timeout=10))


def console(command):
    id = rpc("dcl/console", {"command": command, "token": TOKEN})["result"]["id"]
    for _ in range(100):
        result = rpc("dcl/console_result", {"id": id, "token": TOKEN})["result"]
        if result.get("done"):
            return result.get("output", "")
        time.sleep(0.05)
    raise SystemExit(f"{command} did not answer")


def table(samples, logs, profiles=()):
    stages = [(int(n), int(t)) for n, t in re.findall(r"load: (\d+) moving entities from tick (\d+)", logs)]
    print(f"{'entities':>8} {'seconds':>8} {'frames':>7} {'fps':>6} {'ticks':>6} {'ticks/s':>8} {'missed':>7} {'missed %':>9}")
    for index, (entities, first_tick) in enumerate(stages):
        last_tick = stages[index + 1][1] if index + 1 < len(stages) else float("inf")
        # leave the stage's first second out: the entities are being created
        inside = [s for s in samples if first_tick < s[1] < last_tick]
        inside = [s for s in inside if s[0] >= inside[0][0] + 1000]
        if len(inside) < 2:
            print(f"{entities:>8}  too few samples")
            continue
        (t0, tick0, frames0, missed0), (t1, tick1, frames1, missed1) = inside[0], inside[-1]
        seconds = (t1 - t0) / 1000
        frames, ticks, missed = frames1 - frames0, tick1 - tick0, missed1 - missed0
        print(
            f"{entities:>8} {seconds:>8.1f} {frames:>7} {frames / seconds:>6.1f} {ticks:>6} "
            f"{ticks / seconds:>8.1f} {missed:>7} {100 * missed / max(frames, 1):>8.1f}%"
        )
        # the last timing line of each kind the scene logged during the stage
        latest = {}
        for tick, line in profiles:
            if first_tick < tick < last_tick:
                latest[line.split(":")[0]] = line
        for line in latest.values():
            print(f"{'':>8} {line}")


def main():
    if sys.argv[1] == "table":
        with open(sys.argv[2]) as file:
            data = json.load(file)
        return table(data["samples"], data["logs"], data.get("profiles", ()))
    samples = []
    # `/scene_logs` answers with the latest lines only, so the stage lines are kept as they pass
    stages = {}
    end = time.time() + float(sys.argv[2])
    while time.time() < end:
        try:
            frames = json.loads(console("/scene_frames"))
            samples.append([time.time() * 1000, frames["tick"], frames["frames"], frames["missed"]])
            if len(samples) % 5 == 1:
                for line in re.findall(r"load: \d+ moving entities from tick \d+", console("/scene_logs")):
                    stages[line] = None
        except (ValueError, KeyError):
            pass
        time.sleep(1)
    logs = "\n".join(stages)
    if len(sys.argv) > 3:
        with open(sys.argv[3], "w") as file:
            json.dump({"samples": samples, "logs": logs}, file)
    table(samples, logs)


if __name__ == "__main__":
    main()
