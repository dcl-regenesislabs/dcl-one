# Pulse replay state

Pulse admits each signed handshake `(wallet, timestamp)` at most once. The
signature check accepts a timestamp up to 60 s on either side of the server's
clock (the freshness window). The consumed-handshake journal records every pair
before Pulse answers it. On startup the journal and a floor at the process's
start time refuse every pair Pulse used before. The floor covers pairs signed
before the start. The journal covers pairs signed ahead of the clock, and pairs
whose signing time is still fresh on a replacement host with a slower clock.

The [proposed node volume layout](https://github.com/decentraland/dcl-one/blob/dda8c6a0b1b25798f0e6a0fb9740a89a5ddf979b/docs/adr/2026-11-24-node-volume-layout.md)
places the journal on a retained single-writer volume at
`/local/state/pulse-replay/journal.tsv`. This page describes how Pulse binds and
recovers that journal.

## Placement

| Setting | Journal | When the journal is absent |
| --- | --- | --- |
| `PULSE_REPLAY_STATE_PATH`, or neither setting | The named file (default `data/pulse-replay.tsv`). | Pulse creates the file and its directory. This is the standalone layout. |
| `PULSE_REPLAY_STATE_DIR` | `journal.tsv` in the named absolute directory. Its lock (`journal.replay-journal.lock`) and compaction file (`journal.replay-journal.tmp`) are siblings. | Startup fails and Pulse admits nothing (see [Recovery](#recovery)). |

Pulse refuses to start when both settings are set. For the retained directory,
startup also fails when:

- the directory is missing (Pulse never creates it, so a missing mount cannot
  fall back to a directory on the pod's own disk);
- `journal.tsv` is missing;
- the journal has no floor record. Every journal Pulse writes starts with one,
  so an empty or truncated file is not trusted;
- a complete line of the journal is malformed, or it holds more entries than
  the configured capacity. A last line without its newline is a write a crash
  interrupted before its sync, which no handshake waited on: Pulse ignores it,
  and its startup compaction rewrites the journal without it;
- another process holds the journal's lock.

These checks show that a journal Pulse wrote is present. They do not show that
it is the latest journal of the logical owner. A restored older copy of the
volume, or the volume of another owner, passes them. The [recovery](#recovery)
procedure covers both cases.

The retained directory needs the same filesystem operations as the standalone
file: an exclusive advisory lock on the lock file, append with data sync, and
whole-file compaction by writing, syncing and renaming the temporary sibling,
followed by a sync of the directory.

## Single writer

The exclusive lock refuses a second Pulse process that opens the same journal
while the first holds it. The lock works only between processes that share the
same mounted volume. Deployment must also make sure that only one instance runs
at a time: stop the previous instance, or fence it through its deployment
generation, before its successor opens the journal. A single-zone retained
volume covers pod replacement. A journal that can move between zones, or more
than one Pulse instance accepting handshakes for the same identities, needs a
separate design.

## Recovery

`PULSE_REPLAY_STATE_INITIALIZE=true` creates a missing `journal.tsv` with a
single floor record two freshness windows past the wall clock. Pulse refuses
every handshake signed at or before that floor. Clients therefore cannot
connect for about two minutes after the initialized start, until they sign
handshakes after the floor.

This floor covers everything the previous writer could have admitted, given
these conditions:

1. The previous writer has stopped, or its generation is fenced, before
   initialization. It admitted nothing signed later than its own clock plus one
   window.
2. The replacement host's clock lags the previous writer's clock by less than
   one window (60 s). The second window covers that lag.

An existing journal is opened unchanged, even when initialization is set.
Initialization never creates the retained directory and never replaces a journal
that lacks its floor record.

### First start on a retained volume

1. Mount the retained volume at the directory `PULSE_REPLAY_STATE_DIR` names, and
   unset `PULSE_REPLAY_STATE_PATH`.
2. To keep the journal of a standalone installation, stop that Pulse and copy
   its journal file to `journal.tsv` in the retained directory. Pulse opens the
   copy as it is. If you do not copy it, continue with step 3.
3. Without a copied journal, start once with `PULSE_REPLAY_STATE_INITIALIZE=true`
   after the previous instance has stopped. Then remove the setting, so that a
   later start on a missing or empty mount fails instead of initializing a
   new journal.

### Continuity in doubt

When the journal is missing, its floor record is missing, it is malformed, or
it may be older than the latest one the owner wrote:

1. Make sure no other Pulse instance for this node is running, and that its
   generation is fenced.
2. Move the journal and its siblings out of the directory and keep them for
   investigation. Do not edit the journal in place.
3. Start once with `PULSE_REPLAY_STATE_INITIALIZE=true`, then remove the setting.

Reinitializing never admits a handshake the previous writer admitted, provided
the conditions above hold. Its cost is a short window in which no handshake is
admitted. If a host's clock may be off by more than one window, correct the
clock before initializing.

## Not covered

- Whether the mounted volume is the logical owner's latest volume. Pulse checks
  that a journal it wrote is present, not where the volume came from.
- Fleet acceptance: replacing a pod on a mounted volume while a previously
  accepted handshake is still fresh, and starting with the volume missing. Unit
  tests cover the journal and startup checks; the deployment's volume claim,
  fencing and mount configuration must be checked where they are defined.
