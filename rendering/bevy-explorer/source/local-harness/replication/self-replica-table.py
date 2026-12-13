# /// script
# requires-python = ">=3.10"
# dependencies = ["numpy"]
# ///
"""The self-replica table: what other players see of the player, from `/self_replica` recordings.

  uv run self-replica-table.py <matrix dir> [--before <matrix dir>] [--cells] [--json <file>]
  uv run self-replica-table.py --selftest

A matrix dir holds `<profile>__<scenario>.jsonl` recordings (format `dcl-self-replica/2`,
crates/avatar/src/self_replica/record.rs), as self-replica.mjs writes them. Each recording gets four
numbers; the table gives, per profile, the median of each over the scenarios.
`--before` prints `before → after` for the same rows. `--cells` adds one row per recording.

  L        how far the ghost runs behind the player, ms: the one time shift with the smallest median
           3D distance between the ghost and the player while the player moves (>= 0.5 m/s), searched
           over 0..1.5 s (as the replication rig's best shift, replication_sim/metrics.rs).
  E P95    position error at the ghost's playhead, cm: the horizontal distance between the ghost and
           the player at the time the ghost plays. That time is the playhead the recording carries
           (`ghost.play.tSrc`, when the state reached the server model) less the uplink, fitted per
           network segment inside [one-way delay, one-way delay + jitter] by the smallest median
           distance while the player moves, and one recorded frame earlier when the player's send
           carries the pose of the frame before (`tSent` decides). 95th percentile over the frames
           kept (below).
  Extrap   extrapolating, % of moving frames: the share of frames whose playback is past the newest
           state (`ghost.play.extrapolating`), over the frames where the player moves at the
           playhead or the ghost moves (>= 0.5 m/s). A standing player sends nothing, so on a stand
           the flag is up while nothing moves; those frames are left out.
  Δv P99   change of horizontal velocity over 0.1 s, off the player's own, m/s, as the rig's
           `velocity_jump` (metrics.rs): per ghost frame, the velocities over 0.05 s of the path
           drawn straight between the ghost's frames, their change over 0.1 s, less the same of the
           player at this frame's playhead shift; 99th percentile.

Frames kept: from 0.25 s after the ghost's first frame, less the windows around a teleport (0.1 s
before to 0.3 s after: a `teleport` line, a player step over 2 m in one frame, a ghost frame that
received a teleport, a ghost step over 2 m).
"""
import argparse
import json
import math
import os
import re
import statistics
import subprocess
import sys

try:
    import numpy as np
except ImportError:  # `python self-replica-table.py` without uv reading the script's dependencies
    if os.environ.get("SELF_REPLICA_ANALYZE_REEXEC"):
        raise
    env = dict(os.environ, SELF_REPLICA_ANALYZE_REEXEC="1")
    sys.exit(subprocess.call(
        ["uv", "run", "--no-project", "--with", "numpy", "python", os.path.abspath(__file__), *sys.argv[1:]],
        env=env))

NAN = float("nan")
SETTLE = 0.25            # ghost frames this soon after its first are left out, s (as the rig)
MOVING = 0.5             # the player moves, m/s (MOVING in metrics.rs)
TP_BEFORE, TP_AFTER = 0.1, 0.3   # window left out around a teleport, s
TP_STEP = 2.0            # a step longer than this in one frame is a teleport, m
STAGE_FRAMES = 1         # the sender's stage the fit may choose instead of none, recorded frames
VJ_WINDOW, VJ_SPAN = 0.1, 0.05   # metrics.rs VELOCITY_WINDOW, VELOCITY_SPAN
METRICS = (("L", "L, ms", 0), ("e_p95", "E P95, cm", 1), ("extrap_pct", "Extrapolating, % of moving frames", 1),
           ("dv_p99", "Δv P99, m/s", 2))
CELL = re.compile(r"^(?P<profile>.+?)__(?P<scenario>.+)\.jsonl$")


def hnorm(v):
    return np.hypot(v[..., 0], v[..., 2])


def q(a, p):
    """Nearest-rank quantile (as metrics.rs), NaN for none."""
    a = np.asarray(a, dtype=float)
    a = a[np.isfinite(a)]
    if a.size == 0:
        return NAN
    return float(np.percentile(a, p, method="inverted_cdf"))


class Path:
    """Positions over time, linear between samples (`source_pos` in metrics.rs)."""

    def __init__(self, t, pos):
        self.t, self.pos = t, pos
        dts = np.diff(t)
        # half-width of the velocity difference: one frame each side is exact on a parabola
        self.hv = float(np.median(dts)) if dts.size else 1 / 60

    def at(self, tau):
        tau = np.asarray(tau, dtype=float)
        return np.stack([np.interp(tau, self.t, self.pos[:, k]) for k in range(3)], axis=-1)

    def vel(self, tau, h=None):
        h = self.hv if h is None else h
        return (self.at(np.asarray(tau) + h) - self.at(np.asarray(tau) - h)) / (2 * h)


def _vec_ok(v):
    return isinstance(v, list) and len(v) == 3 and all(isinstance(x, (int, float)) for x in v)


class Recording:
    def __init__(self, path):
        self.path, self.name = path, os.path.basename(path)
        self.header, self.nets, self.teleports, self.arrivals = {}, [], [], []
        P = {"t": [], "pos": []}
        G = {"t": [], "pos": [], "tsrc": [], "tsent": [], "extrap": []}
        with open(path, encoding="utf-8-sig") as f:
            for line in f:
                line = line.strip()
                if not line:
                    continue
                try:
                    d = json.loads(line)
                except json.JSONDecodeError:
                    continue
                typ = d.get("type")
                if typ == "header":
                    self.header = d
                elif typ == "net":
                    self.nets.append(d)
                elif typ == "teleport":
                    self.teleports.append(d)
                elif typ == "frame":
                    t = d.get("t")
                    if t is None:
                        continue
                    if (d.get("io") or {}).get("teleports"):
                        self.arrivals.append(t)
                    p = d.get("player")
                    if p and _vec_ok(p.get("pos")):
                        P["t"].append(t)
                        P["pos"].append(p["pos"])
                    g = d.get("ghost")
                    play = (g or {}).get("play") or {}
                    if g and _vec_ok(g.get("pos")):
                        G["t"].append(t)
                        G["pos"].append(g["pos"])
                        G["tsrc"].append(NAN if play.get("tSrc") is None else play["tSrc"])
                        G["tsent"].append(NAN if play.get("tSent") is None else play["tSent"])
                        G["extrap"].append(bool(play.get("extrapolating")))
        # only the ghost frames that carry a playhead
        sel = np.isfinite(np.array(G["tsrc"], dtype=float))
        if int(sel.sum()) < 10:
            raise SystemExit(f"{self.name}: fewer than 10 ghost frames with a playhead")
        for k in G:
            G[k] = [v for v, ok in zip(G[k], sel) if ok]
        self.p_t = np.array(P["t"], dtype=float)
        keep = np.concatenate([[True], np.diff(self.p_t) > 0]) if self.p_t.size else np.array([], bool)
        self.p_t = self.p_t[keep]
        self.p_pos = np.array(P["pos"], dtype=float).reshape(-1, 3)[keep]
        self.g_t = np.array(G["t"], dtype=float)
        gkeep = np.concatenate([[True], np.diff(self.g_t) > 0]) if self.g_t.size else np.array([], bool)
        self.g_t = self.g_t[gkeep]
        self.g_pos = np.array(G["pos"], dtype=float).reshape(-1, 3)[gkeep]
        self.g_tsrc = np.array(G["tsrc"], dtype=float)[gkeep]
        self.g_tsent = np.array(G["tsent"], dtype=float)[gkeep]
        self.g_extrap = np.array(G["extrap"], dtype=bool)[gkeep]

    def pulse(self, net=None):
        pulse = ((net or self.header.get("net") or {}).get("pulse") or {})
        return float(pulse.get("oneWayMs") or 0.0), float(pulse.get("jitterMs") or 0.0)


def fit_shift(gt, go, src, sel):
    """L: the one shift (s) with the smallest median 3D distance to the player while it moves, over the
    ghost frames `sel` (0..1.5 s by 5 ms, then 1 ms around the best; as metrics.rs best_shift)."""
    def cost(shift):
        taus = gt[sel] - shift
        mv = hnorm(src.vel(taus)) >= MOVING
        if mv.sum() < 10:
            return None
        return float(np.median(np.linalg.norm(go[sel][mv] - src.at(taus[mv]), axis=1)))

    best = None
    for s in np.arange(0.0, 1.5 + 1e-9, 0.005):
        c = cost(s)
        if c is not None and (best is None or c < best[1]):
            best = (s, c)
    if best:
        for s in np.arange(best[0] - 0.005, best[0] + 0.0051, 0.001):
            c = cost(s)
            if c is not None and c < best[1]:
                best = (s, c)
    return best


def frame_back(tau, p_t, n):
    """The player's time n recorded frames before `tau` (by frame index, linear between frames)."""
    if n == 0:
        return tau
    k = np.arange(p_t.size, dtype=float)
    return np.interp(np.interp(tau, p_t, k) - n, k, p_t)


def playhead_tau(rec, src, gt, go, settled, src_masked, obs_masked):
    """The player's time the ghost plays at each ghost frame: `tSrc` less the uplink, fitted per network
    segment inside [oneWayMs, oneWayMs + jitterMs], and STAGE_FRAMES recorded frames back when the
    player's send carries the pose of the frame before (`tSent`, which holds no uplink, decides; without
    it, the fit of the segment with the most moving frames)."""
    segs = [(0.0, *rec.pulse())]
    for n in rec.nets:
        segs.append((float(n["t"]), *rec.pulse(n.get("net"))))
    seg_of = np.searchsorted([s[0] for s in segs], gt, side="right") - 1
    u_hat = np.array([(segs[i][1] + segs[i][2] / 2) / 1000 for i in seg_of])
    votes = []

    def moving_frames(idx, ow):
        base = rec.g_tsrc[idx] - ow / 1000
        return (hnorm(src.vel(base)) >= MOVING) & ~src_masked(base) & ~obs_masked(gt[idx])

    def best(o, tsrc, cands, stage):
        costs = [float(np.median(np.linalg.norm(o - src.at(frame_back(tsrc - c / 1000, rec.p_t, stage)), axis=1)))
                 for c in cands]
        i = int(np.argmin(costs))
        return float(cands[i]), costs[i]

    for si, (_, ow, jit) in enumerate(segs):
        idx = np.flatnonzero((seg_of == si) & settled)
        if idx.size == 0:
            continue
        ok = moving_frames(idx, ow)
        o, tsrc = go[idx][ok], rec.g_tsrc[idx][ok]
        if ok.sum() >= 10:
            cands = np.arange(ow, ow + jit + 0.5, 1.0)
            u, cost0 = best(o, tsrc, cands, 0)
            u1, cost1 = best(o, tsrc, cands, STAGE_FRAMES)
            if cost1 < cost0:
                u = u1
            votes.append((int(ok.sum()), STAGE_FRAMES if cost1 < cost0 else 0))
        else:
            u = ow + jit / 2
        u_hat[idx] = u / 1000
        u_hat[(seg_of == si) & ~settled] = u / 1000
    sel = settled & np.isfinite(rec.g_tsent)
    sel[sel] &= (hnorm(src.vel(rec.g_tsent[sel])) >= MOVING) & ~src_masked(rec.g_tsent[sel]) & ~obs_masked(gt[sel])
    if sel.sum() >= 10:
        c0 = float(np.median(np.linalg.norm(go[sel] - src.at(rec.g_tsent[sel]), axis=1)))
        c1 = float(np.median(np.linalg.norm(go[sel] - src.at(frame_back(rec.g_tsent[sel], rec.p_t, STAGE_FRAMES)),
                                            axis=1)))
        stage = STAGE_FRAMES if c1 < c0 else 0
        for si, (_, ow, jit) in enumerate(segs):  # the uplink again, with the stage fixed
            idx = np.flatnonzero((seg_of == si) & settled)
            ok = moving_frames(idx, ow)
            if ok.sum() < 10:
                continue
            u, _ = best(go[idx][ok], rec.g_tsrc[idx][ok], np.arange(ow, ow + jit + 0.5, 1.0), stage)
            u_hat[idx] = u / 1000
            u_hat[(seg_of == si) & ~settled] = u / 1000
    else:
        stage = max(votes)[1] if votes else 0
    return frame_back(rec.g_tsrc - u_hat, rec.p_t, stage)


def velocity_jumps(src, gt, go, tau, settled, masked):
    """|dv_ghost - dv_player| per ghost frame, horizontal, as metrics.rs `velocity_jump_*`:
      dv(t) = (P(t+.075) - P(t+.025) - P(t-.025) + P(t-.075)) / 0.05
    on the path drawn straight between the ghost's frames, the player's at this frame's playhead shift
    (t - tau) held over the window. A window that touches a teleport window is left out.
    Returns (values, valid mask)."""
    idx = np.flatnonzero(settled)
    out = np.full(gt.shape, NAN)
    valid = np.zeros(gt.shape, bool)
    if idx.size < 4:
        return out, valid
    times = gt[idx]
    pos = go[idx]
    reach = (VJ_WINDOW + VJ_SPAN) / 2
    sel = (times - reach >= times[0]) & (times + reach <= times[-1])
    offs = np.array([reach, VJ_WINDOW / 2 - VJ_SPAN / 2, -(VJ_WINDOW / 2 - VJ_SPAN / 2), -reach])
    sign = np.array([1.0, -1.0, -1.0, 1.0])
    n = times.size

    def lerp_index(x):
        j = np.clip(np.searchsorted(times, x, side="right") - 1, 0, n - 2)
        f = np.clip((x - times[j]) / (times[j + 1] - times[j]), 0.0, 1.0)
        return j, f

    t_i = times[sel]
    shift = (gt - tau)[idx][sel]
    dvo = np.zeros((t_i.size, 3))
    dvs = np.zeros((t_i.size, 3))
    for o_, sg in zip(offs, sign):
        j, f = lerp_index(t_i + o_)
        dvo += sg * (pos[j] * (1 - f)[:, None] + pos[j + 1] * f[:, None])
        a = src.at(times[j] - shift)
        b = src.at(times[j + 1] - shift)
        dvs += sg * (a * (1 - f)[:, None] + b * f[:, None])
    d = (dvo - dvs) / VJ_SPAN
    vals = np.hypot(d[:, 0], d[:, 2])
    mk_t = gt[masked & settled]
    ok = np.ones(t_i.size, bool)
    if mk_t.size:
        lo = np.searchsorted(mk_t, t_i - reach - 1e-9)
        hi = np.searchsorted(mk_t, t_i + reach + 1e-9, side="right")
        ok = hi == lo
    gi = idx[sel]
    out[gi] = vals
    valid[gi] = ok
    return out, valid


def analyze(rec):
    """The four numbers of one recording (see the module's docstring)."""
    if rec.p_t.size < 10 or rec.g_t.size < 10:
        raise SystemExit(f"{rec.name}: too few frames (player {rec.p_t.size}, ghost {rec.g_t.size})")
    src = Path(rec.p_t, rec.p_pos)
    obs = Path(rec.g_t, rec.g_pos)
    gt, go = rec.g_t, rec.g_pos

    tps = [float(tp["t"]) for tp in rec.teleports]
    steps = np.linalg.norm(np.diff(rec.p_pos, axis=0), axis=1)
    unmarked = [float(rec.p_t[i + 1]) for i in np.flatnonzero(steps > TP_STEP)
                if all(abs(rec.p_t[i + 1] - x) > TP_AFTER for x in tps)]
    all_tps = sorted(tps + unmarked)
    gsteps = np.linalg.norm(np.diff(go, axis=0), axis=1)
    ghost_jumps = [(float(gt[i]), float(gt[i + 1])) for i in np.flatnonzero(gsteps > TP_STEP)
                   if all(abs(gt[i + 1] - x) > TP_AFTER + 0.1 for x in rec.arrivals)]
    obs_windows = [(x - TP_BEFORE, x + TP_AFTER) for x in rec.arrivals] + \
                  [(a - TP_BEFORE, b + TP_AFTER) for a, b in ghost_jumps]

    def src_masked(tau):
        tau = np.asarray(tau)
        mk = np.zeros(tau.shape, bool)
        for x in all_tps:
            mk |= (tau >= x - TP_BEFORE) & (tau <= x + TP_AFTER)
        return mk

    def obs_masked(t):
        t = np.asarray(t)
        mk = np.zeros(t.shape, bool)
        for lo, hi in obs_windows:
            mk |= (t >= lo) & (t <= hi)
        return mk

    settled = gt >= gt[0] + SETTLE
    tau = playhead_tau(rec, src, gt, go, settled, src_masked, obs_masked)
    masked = src_masked(tau) | obs_masked(gt)
    use = settled & ~masked
    m = {}
    drive = use & ((hnorm(src.vel(tau)) >= MOVING) | (hnorm(obs.vel(gt)) >= MOVING))
    m["extrap_pct"] = 100.0 * float(rec.g_extrap[drive].mean()) if drive.any() else NAN
    best = fit_shift(gt, go, src, use)
    m["L"] = best[0] * 1000 if best else NAN
    m["e_p95"] = q(hnorm(go - src.at(tau))[use] * 100, 95)
    dv, valid = velocity_jumps(src, gt, go, tau, settled, masked)
    m["dv_p99"] = q(dv[valid], 99)
    return m


# ----------------------------------------------------------------------------------------- the table

def matrix(directory):
    """{profile: {scenario: metrics}} of a matrix dir's recordings."""
    out = {}
    for name in sorted(os.listdir(directory)):
        c = CELL.match(name)
        if not c:
            continue
        path = os.path.join(directory, name)
        if os.path.getsize(path) == 0:
            continue
        m = analyze(Recording(path))
        out.setdefault(c["profile"], {})[c["scenario"]] = m
    if not out:
        raise SystemExit(f"{directory}: no <profile>__<scenario>.jsonl recordings")
    return out


def median(values):
    xs = [v for v in values if v is not None and math.isfinite(v)]
    return statistics.median(xs) if xs else NAN


def rows(cells):
    return {key: {k: median([m[k] for m in by.values()]) for k, _, _ in METRICS} | {"n": len(by)}
            for key, by in cells.items()}


def fmt(v, dec):
    return "-" if v is None or not math.isfinite(v) else f"{v:.{dec}f}"


def order(profile):
    return (profile != "clean", profile)


def table(after, before=None):
    head = "| Network | Scenarios | " + " | ".join(label for _, label, _ in METRICS) + " |"
    out = [head, "|" + "---|" * (2 + len(METRICS))]
    for key in sorted(after, key=order):
        a, b = after[key], (before or {}).get(key)
        cells = [f"{fmt(b[k], d)} → {fmt(a[k], d)}" if b else fmt(a[k], d) for k, _, d in METRICS]
        out.append(f"| {key} | {a['n']} | " + " | ".join(cells) + " |")
    return "\n".join(out)


def cell_table(cells):
    out = ["| Network | Scenario | " + " | ".join(label for _, label, _ in METRICS) + " |",
           "|" + "---|" * (2 + len(METRICS))]
    for key in sorted(cells, key=order):
        for scenario, m in sorted(cells[key].items()):
            out.append(f"| {key} | {scenario} | " + " | ".join(fmt(m[k], d) for k, _, d in METRICS) + " |")
    return "\n".join(out)


# ----------------------------------------------------------------------------------------- self-test

def synthetic(path, delay, extrap_from=None):
    """A recording whose ghost plays the player exactly, `delay` s behind: stand 1 s, run 4 m/s along x
    for 3 s, stand. The playhead is the player's time plus a 40 ms uplink."""
    fps, ow = 60, 40.0

    def x(t):
        return 4.0 * min(max(t - 1.0, 0.0), 3.0)

    lines = [{"type": "header", "format": "dcl-self-replica/2", "net": {"profile": "custom", "pulse": {"oneWayMs": ow,
                                                                                                         "jitterMs": 0.0}}}]
    for i in range(int(6 * fps)):
        t = i / fps
        frame = {"type": "frame", "i": i, "t": t, "player": {"pos": [x(t), 0.0, 0.0]}, "ghost": None, "io": {}}
        tau = t - delay
        if tau >= 0:
            frame["ghost"] = {"pos": [x(tau), 0.0, 0.0],
                              "play": {"tSrc": tau + ow / 1000, "tSent": tau,
                                       "extrapolating": extrap_from is not None and t >= extrap_from}}
        lines.append(frame)
    lines.append({"type": "footer", "frames": int(6 * fps), "dropped": 0})
    with open(path, "w", encoding="utf-8") as f:
        f.write("\n".join(json.dumps(line) for line in lines) + "\n")


def selftest():
    import tempfile
    ok = True
    with tempfile.TemporaryDirectory() as d:
        checks = []
        for delay in (0.15, 0.2):
            p = os.path.join(d, f"custom__d{int(delay * 1000)}.jsonl")
            synthetic(p, delay)
            m = analyze(Recording(p))
            checks += [(f"L = {delay * 1000:.0f} ms", abs(m["L"] - delay * 1000) <= 2, m["L"]),
                       ("E P95 under 1 cm", m["e_p95"] < 1, m["e_p95"]),
                       ("no extrapolation", m["extrap_pct"] == 0, m["extrap_pct"]),
                       ("Δv P99 under 0.05 m/s", m["dv_p99"] < 0.05, m["dv_p99"])]
        p = os.path.join(d, "custom__extrap.jsonl")
        synthetic(p, 0.15, extrap_from=2.0)
        m = analyze(Recording(p))
        checks.append(("extrapolating from 2 s: a share of the moving frames", 30 < m["extrap_pct"] < 100, m["extrap_pct"]))
        for what, passed, value in checks:
            print(f"{'ok  ' if passed else 'FAIL'} {what}: {value:.3f}")
            ok &= bool(passed)
    return ok


def jsonable(v):
    if isinstance(v, dict):
        return {k: jsonable(x) for k, x in v.items()}
    if isinstance(v, float):
        return v if math.isfinite(v) else None
    return v


def main():
    sys.stdout.reconfigure(encoding="utf-8")  # Δ and → on a Windows console
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("matrix", nargs="?", help="a matrix dir of <profile>__<scenario>.jsonl recordings")
    ap.add_argument("--before", help="a matrix dir to print as `before → after`")
    ap.add_argument("--cells", action="store_true", help="also one row per recording")
    ap.add_argument("--json", help="write every recording's numbers and the rows as JSON to this file")
    ap.add_argument("--selftest", action="store_true", help="check the metrics on synthetic recordings")
    a = ap.parse_args()
    if a.selftest:
        return 0 if selftest() else 1
    if not a.matrix:
        ap.error("give a matrix dir")
    after = matrix(a.matrix)
    before = matrix(a.before) if a.before else None
    print(table(rows(after), rows(before) if before else None))
    if a.cells:
        print()
        print(cell_table(after))
    if a.json:
        with open(a.json, "w", encoding="utf-8") as f:
            json.dump(jsonable({
                "rows": rows(after),
                "cells": {f"{p}__{s}": v for p, by in after.items() for s, v in by.items()},
            }), f, indent=1)
    return 0


if __name__ == "__main__":
    sys.exit(main())
