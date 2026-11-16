#!/usr/bin/env python3
"""Top functions of a guest profile written with DCL_GUEST_PROFILE (Firefox profiler format).

    profile_top.py <profile.json> [count] [under]

Prints the share of samples each function has on top of the stack ("self") and anywhere in it
("total"). With `under`, only the samples with a function of that name somewhere in the stack:
`dcl_on_update` leaves out a scene's loading.
"""
import json
import sys
from collections import Counter

profile = json.load(open(sys.argv[1]))
count = int(sys.argv[2]) if len(sys.argv) > 2 else 25
under = sys.argv[3] if len(sys.argv) > 3 else None
self_time, total_time, samples = Counter(), Counter(), 0
for thread in profile["threads"]:
    strings = thread.get("stringArray") or profile.get("shared", {}).get("stringArray")
    stacks, frames, funcs = thread["stackTable"], thread["frameTable"], thread["funcTable"]
    name = lambda stack: strings[funcs["name"][frames["func"][stacks["frame"][stack]]]]
    weights = thread["samples"].get("weight") or [1] * len(thread["samples"]["stack"])
    for stack, weight in zip(thread["samples"]["stack"], weights):
        if stack is None:
            continue
        top, seen = name(stack), set()
        while stack is not None:
            seen.add(name(stack))
            stack = stacks["prefix"][stack]
        if under and under not in seen:
            continue
        samples += weight
        self_time[top] += weight
        for function in seen:
            total_time[function] += weight
print(f"{samples} samples")
print(f"{'self %':>7} {'total %':>8}  function")
for function, weight in self_time.most_common(count):
    print(f"{100 * weight / samples:>7.1f} {100 * total_time[function] / samples:>8.1f}  {function[:90]}")
print("largest totals:")
for function, weight in total_time.most_common(count):
    print(f"{100 * weight / samples:>16.1f}  {function[:90]}")
