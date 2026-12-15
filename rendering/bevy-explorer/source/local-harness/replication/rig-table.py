# /// script
# requires-python = ">=3.10"
# dependencies = []
# ///
"""The replication rig's summary table, from the `cell` lines its tests print.

  cargo test -p avatar --lib replication_sim -- --nocapture --test-threads=1 > after.txt
  uv run rig-table.py after.txt [--before before.txt]

Each `cell <name> | ...` line is one cell, the worst of its three runs (60, 30 and 144 fps). Over
the cells both logs have (or every cell of one log), it prints:

  latency past the network   median over the cells, ms
  jerks                      sum
  jump apex error            sum of `peak`, cm (a cell without a jump adds nothing)
  glide_n2, jog_n4           position P95 of those two cells, cm

Positions are taken at the cell's one best shift (`pos p95 at the latency`; a rig that prints no
such field reports `pos p50/p95/max` at that shift), so two receivers compare on the same measure.
`peak` is what the rig prints: at its best shift before the rig measured peaks at the observer's
playhead, at the playhead since.
"""
import argparse
import re
import statistics
import sys

PAST = re.compile(r"\((?P<v>[-\d.]+|-) ?(?:ms )?past the network\)")
POS = re.compile(r"pos p50/p95/max [-\d.NaN]+/(?P<v>[-\d.NaN]+)/[-\d.NaN]+ cm")
POS_AT_L = re.compile(r"pos p95 at the latency (?P<v>[-\d.NaN]+) cm")
PEAK = re.compile(r"peak (?P<v>[-\d.NaN]+) cm")
JERKS = re.compile(r"jerks (?P<v>\d+)")
# With --test-threads=1, libtest prints `test <name> ... ` and the test's first output on one line.
LIBTEST = re.compile(r"^test \S+ \.\.\. (?=cell )")
CELLS = ("glide_n2", "jog_n4")


def number(m):
    try:
        v = float(m["v"]) if m else float("nan")
    except ValueError:
        return float("nan")
    return v


def parse(path):
    out = {}
    with open(path, encoding="utf-8", errors="replace") as f:
        for line in f:
            line = LIBTEST.sub("", line, count=1)
            if not line.startswith("cell "):
                continue
            name = line[5:].split(" | ", 1)[0].strip()
            report = line.rsplit(" | ", 1)[-1]
            pos = POS_AT_L.search(report) or POS.search(report)
            out[name] = {"past": number(PAST.search(report)), "pos": number(pos),
                         "peak": number(PEAK.search(report)), "jerks": number(JERKS.search(report))}
    if not out:
        raise SystemExit(f"{path}: no `cell` lines (run the tests with --nocapture)")
    return out


def finite(xs):
    return [x for x in xs if x == x]


def summary(cells, names):
    rows = {
        "Latency past the network, median per cell, ms": statistics.median(finite(cells[n]["past"] for n in names)),
        "Jerks, sum": sum(finite(cells[n]["jerks"] for n in names)),
        "Jump apex error, sum, cm": sum(finite(cells[n]["peak"] for n in names)),
    }
    for c in CELLS:
        rows[f"{c}: position P95, cm"] = cells[c]["pos"] if c in cells else float("nan")
    return rows


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("after", help="the cargo test output of the build measured")
    ap.add_argument("--before", help="the cargo test output to compare with")
    a = ap.parse_args()
    after = parse(a.after)
    before = parse(a.before) if a.before else None
    names = sorted(set(after) & set(before)) if before else sorted(after)
    fmt = lambda v: "-" if v != v else f"{v:.1f}".removesuffix(".0")
    moving = sum(1 for n in names if after[n]["past"] == after[n]["past"])
    print(f"| {len(names)} cells ({moving} with movement), worst of 3 runs | " + ("Before | After |" if before else "Value |"))
    print("|---|---|" + ("---|" if before else ""))
    rows_after = summary(after, names)
    rows_before = summary(before, names) if before else None
    for label, v in rows_after.items():
        print(f"| {label} | " + (f"{fmt(rows_before[label])} | " if before else "") + f"{fmt(v)} |")


if __name__ == "__main__":
    main()
