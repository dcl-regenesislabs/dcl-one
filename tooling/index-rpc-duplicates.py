#!/usr/bin/env python3
"""Estimate repeated Catalyst reads from a bounded export of process logs."""
import argparse
from collections import Counter, defaultdict, deque
import json
import re
import sys


MARKER = "index_rpc_observation "


def records(lines):
    """Read text logs or one observation object per line. Reject corrupt observations."""
    for number, line in enumerate(lines, 1):
        marked = MARKER in line
        if marked:
            line = line.split(MARKER, 1)[1]
        elif not line.lstrip().startswith("{"):
            continue
        try:
            event, _ = json.JSONDecoder().raw_decode(line.strip())
            if not marked and isinstance(event, dict) and event.get("kind") not in ("attempt", "accepted"):
                continue
            if not isinstance(event, dict) or event["kind"] not in ("attempt", "accepted"):
                raise ValueError
            keys = ["seq", "first", "last", "at_ms"]
            if "boot" in event:
                keys.append("boot")
            digests = ["filter"]
            if event["kind"] == "attempt":
                keys += ["ordinal", "elapsed_ms"]
                if event["ordinal"] == 0:
                    raise ValueError
            else:
                digests.append("branch")
                keys += ["chain_id", "logs"]
            if event["logs"] is not None:
                keys.append("logs")
            if any(type(event[k]) is not int or event[k] < 0 for k in keys):
                raise ValueError
            if event["first"] > event["last"]:
                raise ValueError
            if not all(re.fullmatch("[0-9a-f]{64}", event[k]) for k in digests):
                raise ValueError
            if not all(re.fullmatch("[a-zA-Z0-9_-]{1,64}", event[k])
                       for k in ("replica", "network", "scope")):
                raise ValueError
        except (ValueError, KeyError, TypeError) as err:
            raise ValueError(f"Invalid observation at line {number}") from err
        yield event


def process(event):
    # Old exports have no start time and require unique labels per start.
    return event["replica"], event.get("boot", -1)


def summarize(events, ttl_ms):
    groups = defaultdict(list)
    seen = {}
    for event in events:
        identity = (event["scope"], process(event), event["seq"])
        if identity in seen:
            if event != seen[identity]:
                raise ValueError("Conflicting sequence IDs. Check process labels and capture integrity.")
            continue
        if len(seen) >= 250_000:
            raise ValueError("Split the capture into smaller intervals (max 250000 unique events)")
        seen[identity] = event
        groups[(event["scope"], event["network"])].append(event)
    if not groups:
        raise ValueError("No observations found")
    reports = []
    for (scope, network), batch in sorted(groups.items()):
        stats = Counter(attempts=0, retries=0, failed_attempts=0, successful_first_attempts=0,
                        cross_replica_exact=0, cross_replica_overlap_only=0, same_replica_exact=0,
                        accepted_windows=0, cross_replica_same_branch_windows=0)
        history = defaultdict(deque)
        for item in sorted(batch, key=lambda row: (row["at_ms"], process(row), row["seq"])):
            attempt = item["kind"] == "attempt"
            if attempt:
                stats["attempts"] += 1
                retry, failed = item["ordinal"] > 1, item["logs"] is None
                stats["retries"] += retry
                stats["failed_attempts"] += failed
                if retry or failed:
                    continue
                stats["successful_first_attempts"] += 1
            else:
                stats["accepted_windows"] += 1
            key = (item["kind"], item["filter"], item.get("chain_id"), item.get("branch"))
            recent = history[key]
            while recent and item["at_ms"] - recent[0]["at_ms"] > ttl_ms:
                recent.popleft()
            same = overlap = False
            for other in reversed(recent):
                local = process(other) == process(item)
                if (other["first"], other["last"]) == (item["first"], item["last"]):
                    if not local:
                        stats["cross_replica_exact" if attempt else
                              "cross_replica_same_branch_windows"] += 1
                        break
                    same = True
                elif not local and max(other["first"], item["first"]) <= min(other["last"], item["last"]):
                    overlap = True
            else:
                if attempt and overlap:
                    stats["cross_replica_overlap_only"] += 1
                elif attempt and same:
                    stats["same_replica_exact"] += 1
            recent.append(item)
        reports.append(dict(scope=scope, network=network, ttl_ms=ttl_ms,
                            replicas=len({process(r) for r in batch}), **stats))
    return reports


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("capture", nargs="?", type=argparse.FileType("r"), default=sys.stdin)
    parser.add_argument("--ttl-ms", type=int, default=5000)
    args = parser.parse_args()
    if args.ttl_ms < 0:
        parser.error("TTL must be nonnegative")
    try:
        print(json.dumps(summarize(records(args.capture), args.ttl_ms), indent=2))
    except ValueError as err:
        parser.error(str(err))


if __name__ == "__main__":
    main()
