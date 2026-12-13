# Measuring remote avatar playback

How another player's movement looks on this client, measured three ways: the replication rig
(headless, in `cargo test`), the self replica (the local player against its ghost in a running
web client) and two live sessions through a deployed Pulse server.

| File | What it does |
| --- | --- |
| `rig-table.py` | Sums the rig's `cell` lines into its summary table |
| `self-replica.mjs` | Plays scripted movements under `/net_impair` conditions in the web client, recording each with `/self_replica` |
| `self-replica-table.py` | Turns those recordings into the self-replica table |

Both Python scripts run with [uv](https://docs.astral.sh/uv/) (`uv run <script>`), which installs
numpy for the table on first use. The recorder needs Node 24 and Chrome; it drives the page through
`../web-driver/driver.mjs`. Commands below run from `rendering/bevy-explorer/source`.

## Reproducing the measurements

### The replication rig

```sh
cargo test -p avatar --lib replication_sim -- --nocapture --test-threads=1 > rig-after.txt
uv run local-harness/replication/rig-table.py rig-after.txt [--before rig-before.txt]
```

Each `cell` line is one scenario under one network condition, the worst of three runs at 60, 30
and 144 fps (`crates/avatar/src/replication_sim/cells.rs`). The table gives the latency past the
network (median over the cells), the jerks and the jump apex errors (sums over the cells), and
the position P95 of `glide_n2` and `jog_n4`. To compare two receivers, run the same command on each
checkout and pass the earlier output as `--before`: only the cells both have are counted, and
positions are taken at each cell's single best shift, so both receivers are measured the same way.

Each cell's scenario lasts a few seconds, so a cell is mostly the start of a session, and a
network's rarer events (a burst of loss every 15 s) may not fall in it. For a long session, the
ignored tests under `looped` print the same `cell` lines with each scenario's script played ten
times over, and hold them to nothing:

```sh
cargo test -p avatar --lib replication_sim::cells::looped -- --ignored --nocapture --test-threads=1 > rig-looped.txt
```

### The self replica

The self replica plays what this client sends other players back through a model of the network
and the remote-avatar receive path, drawn as a ghost (`/self_replica`, `/net_impair`: the Explorer
readme, "Agents and tests"). Player and ghost share one clock, so no clock offset is estimated.

`/self_replica` and `/net_impair` are preview-only commands, as `/noclip` is, and the debug
panel's "Self replica" section shows in preview alone. Preview is the engine's `PreviewMode`: the
`--preview` launch option natively, the `preview` entry-url parameter on the web
(`http://localhost:5173/?preview&...`), or the editor. The engine registers the commands only when
it starts in preview, and runs them only while the player is in the realm it started in: preview
holds that realm. Preview also keeps failed assets from backing off, asks for no asset manifests,
keeps scenes' geometry and colliders past their parcels, and opens the realm's preview socket,
which a deployed world does not answer (the engine retries it every 5 s); none of that changes
the sender or the playback. The recorder below opens the page with `?preview`.

1. Build and serve the web client: `just wasm` (the Explorer readme, "Web client"). It serves
   `http://localhost:5173/` with the movement scene's preview on :8101, which the page runs as its
   default portable.
2. Record and tabulate:

   ```sh
   node local-harness/replication/self-replica.mjs --out sr-after
   ```

   It opens the page in preview (`?preview`) and signs in a guest (`?guest=1`) on the
   Locomotion Track (world `sdk7testscenes.dcl.eth` on
   `decentraland.zone`, parcel 20,40: open, flat ground) and plays every cell, 4 conditions × 6
   scenarios. It writes one `<profile>__<scenario>.jsonl`
   recording and a `.meta.json` per cell, then `table.md`. `--dry-run` prints the cells and each
   scenario's timeline without a browser; `--headed` shows the window (keep it in front: a
   hidden page stops drawing). Two builds compare with
   `uv run local-harness/replication/self-replica-table.py sr-after --before sr-before`.

Scenarios (`--scenarios`), each plain key input relative to the camera, with a stand at both ends:

| Scenario | Movement |
| --- | --- |
| `startstop` | jog bursts of 1.2 s with pauses of 0.15, 0.3, 0.6, 1.5, 0.15 and 0.3 s, then walk bursts with pauses of 0.3 and 0.6 s |
| `reverse` | W 2 s, S 2 s, W 2 s (180° turns on the move); stop; W 1.5 s, S 0.6 s, W 1.5 s |
| `turn90` | W 2 s, D 2 s, W 1.5 s (90° turns on the run); stop; W 1.5 s, A 1.5 s |
| `zigzag` | W held with A and D swapped every 0.7 s for 5 s; stop; every 0.35 s for 3 s |
| `turn-stop` | a stop right after a 90° turn, right after a reversal and right after a diagonal |
| `cold-start` | stand 8 s with the ghost joined, jog 3 s, stand 6 s, jog 3 s |

Conditions (`--profiles`, any `/net_impair` name); the default four:

| Profile | Network on each hop |
| --- | --- |
| `clean` | no delay, jitter or loss |
| `n1-nr` | 40 ms, jitter σ 5.8 ms that never reorders |
| `n2-nr` | 80 ms, jitter σ 23 ms that never reorders, 5 % reordered, 2 % lost in bursts of 3 |
| `n4-nr` | `n1-nr` with the ghost's downlink stalled for 500 ms, 2.0 s after the conditions are set; the recorder sets them again at the first sustained motion, so the stall lands in motion |

`n7` to `n10` (bufferbloat, congested Wi-Fi, mobile handovers, all of them) and `weak-sender` (a
sender at 10 to 20 frames a second) are the bad networks; the receiver should degrade gracefully
there rather than meet the table's numbers.

Each cell starts the ghost with every playback setting at its default, after
`/remote_playback reset`.

The table gives, per condition, the median over the scenarios of:

- **L**, how far the ghost runs behind the player, ms: the single time shift that lines the ghost
  up with the player best (smallest median distance while the player moves).
- **E P95**, the position error at the ghost's playhead, cm: the horizontal distance between the
  ghost and where the player was at the time the ghost plays.
- **Extrapolating**, % of moving frames: frames played past the newest received state, over the
  frames where the player or the ghost moves (a standing player sends nothing).
- **Δv P99**, m/s: the change of horizontal velocity over 0.1 s, less the player's own, as the rig's
  `velocity_jump`.

`self-replica-table.py --help` gives the exact definitions and the frames left out around
teleports; `--cells` adds one row per recording.

To judge a change, record the same matrix on the build before it and print both with
`--before`. The profiles with loss vary from run to run, so compare their rows over several runs.

By hand, in a page opened with `?preview` (natively, `--preview`): `/net_impair n2-nr`, then
`/self_replica start --offset 1` (`/remote_playback reset` brings the playback defaults back),
and walk, jog, turn, stop and jump; the ghost, a metre east, follows without stepping back,
popping or running past a stop. `/self_replica drain` until empty gives the same
recording.

### Two live sessions

Two players through the deployed Pulse server, one watching the other. This is done by hand:

1. Serve the web client as above and open
   `http://localhost:5173/?guest=1&baseDomain=decentraland.zone&realm=sdk7testscenes.dcl.eth&position=20,40`
   in two browser profiles (or a normal and a private window), so the guests are two players: A
   moves, B watches. Keep both windows visible side by side: a hidden page stops drawing.
2. Stand A within 32 m of B for the near band. For the far band, start A 73–83 m from B.
3. In B, select A with `/movement_profile <A's name or wallet>` (without one it reads the first
   remote player), then read `/foreign_movement` while A moves: `timeline.delay_target_ms` is the
   delay B's receiver holds for A, `timeline.extrapolating` whether it is playing past the newest
   state, `timeline.far_tier` whether A is in the far band.
4. Play the scenarios above with A's keys and watch A in B's window: starts, stops and reversals
   without stepping back, popping or running past a stop.

Live latency includes the uplink, the server and the downlink, and varies by session more than by
run.

## Checks

```sh
uv run local-harness/replication/self-replica-table.py --selftest
node local-harness/replication/self-replica.mjs --dry-run
```

The self-test checks the four metrics on synthetic recordings (a ghost that plays the player
exactly reads L at its delay and no error); the dry run checks the options and the timelines.
