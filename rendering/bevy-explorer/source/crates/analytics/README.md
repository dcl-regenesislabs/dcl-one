# analytics

The explorer's Segment events, one sender: the engine. Its own events (Performance Metrics,
Explorer Error, Explorer Scene Load Times, Explorer Move To Parcel, System Info Report, Chat
Message Sent, First Move In World, time_spent_in_world, Feature Flags Resolved, Settings
Snapshot; `data_definition.rs`) and, on the web, the page's screens and clicks, which reach it
through the `/track` console command (`page_events.rs`: a base64 JSON array of
`{event, properties, timestamp, messageId}`, queued as sent). The sender posts batches through
Decentraland's Segment domain (`api.e.decentraland.org`) because browser ad blockers and DNS
filters can block the default Segment host.

Every event carries the common fields (`dcl_eth_address`, `dcl_is_guest`, `realm`, `position`,
`dcl_renderer_type`, `session_id`, `renderer_version`, `environment`, `is_local_scene`) as they
were when it was queued (a sign-out puts the wallet back to `unauthenticated`), and a `messageId`
minted then (by the page for its own events, so a `/track` batch it has to send again keeps
them), so a resent batch is deduplicated. `environment` is `prod` or `dev`; every
environment shares one write key and the data stack filters on it (`apps/bevy-explorer/README.md`). Two fields
the host page hands over at launch as host-only web params:

- `session_id`: the page mints one per load, so a session's engine and page events join on it;
  a page event keeps the session of the load that created it. Natively the engine mints one per
  run and hands it to the HUD page as the same `analyticsSession` param (`react_hud_cef.rs`).
- `campaign_anon_user_id`: the landing page's Segment anonymous id (the `ajs_anonymous_id` cookie
  the web shell reads, or `anon_user_id` on the link), as the launcher passes it to the desktop
  client. The warehouse joins the session to the web visit on it. On the web the page also
  reports the link's own campaign as `Install Attribution` (`react-web/review.md`, "Boot"), for
  a visit that lands on the explorer without a landing page before it.

Nothing leaves before the user has accepted the terms (`AppConfig::terms_accepted()`, set on the
welcome page). Events queue meanwhile (2000, the oldest dropped) and go out on the first tick
after, a batch at a time; each carries the time it was queued, so a held event keeps its place. A
run that never shows the terms (a throwaway `--guest` on a fresh install) never sends. A send has
15 s to answer. A batch whose send failed (transport, timeout, 408, 429, 5xx) goes out again as it
was, after 10 s, then twice as long each time up to 10 min, until all of it is older than 36 h;
one Segment refused (another 4xx) is dropped and the start of Segment's answer logged, for the
first and then every 30th. An event held longer than 36 h, past what the warehouse reads, is
dropped rather than sent late, when its batch is built.

Once the terms are accepted, the queue and the batch in flight are also saved to
`analytics-queue.json` (`platform::write_state_file`), at most once a second while they change, so
what a crash or a quit leaves unsent goes out on the next run. Each write replaces the file whole:
natively in the config directory by an atomic rename; on the web in the origin's private file
system, which has no atomic replace, as two framed slots written in turn, the newest whole one read
back, so a write cut short by a closing tab leaves the previous one. Natively a quit waits for the
pending write and writes what is left, for 2 s at most; the web has no last frame to rely on, so
there the latest write is what the next run reads. A run reads the file, off the frame, before it
sends or saves anything; its events go ahead of the run's own, under the same 2000 cap, without
those already older than 36 h, and a batch that was in flight goes out again under its `messageId`s.
A file left with nothing younger than 36 h is removed on that read, terms accepted or not, so
nothing outlives the horizon on disk; before the terms are accepted nothing new is saved. A read
that fails three times, or has not answered in 5 s, turns saving off for that run rather than
overwriting the file; a file cut short, damaged or not text is read as empty and overwritten. The
debug panel's Analytics section shows the events restored, whether saving is `on`, `waiting` (for
the read or the terms) or `off`, and the failed writes. Client events keep their
`context.auth_chain` in the file: the public delegation, no key, so the node still accepts them on
the next run while it is valid. A sign-out leaves the file alone: saved events keep the identity
they were queued under, whoever signs in next. Two instances running at once each save their own
queue over the other's; with two web tabs, the file read back can be either tab's, not necessarily
the latest write. Segment drops a resent `messageId` only within its deduplication window (about a
day), so an event resent later than that, within the 36 h, can count twice.

A scene being developed still reports, flagged `is_local_scene` on every event as the desktop
client does, so the warehouse filters previews out of visits while keeping their crashes and
usage. The flag is `preview=true` / `--preview` (the sdk's `--bevy-web` opens one on
decentraland.org, where play's accepted terms already apply), or a local realm: a loopback
address, or a dev server listing its parcels in `about` (`CurrentRealm::is_local`, so an editor
host that omits the flag is covered). Until the realm resolves the requested one decides (a
preview, the editor or a loopback realm, the runs that show out-of-bounds geometry); re-evaluated
when the realm or the preview mode changes.

The page side is `library/explorer-core/lib/analytics.ts` (events and sequences in
`react-web/review.md`, "Analytics"). The web's Google Ads conversion (`bevy_first_move_in_world`, a GA4 event
the shell page sends when the engine's First Move In World fires, seen through the system scene's
`getAnalyticsEventStream`, the engine's events as `segment_system.rs` queues them) is not a Segment
event: `library/explorer-core/shell/googleTag.ts`.
It carries the Segment session as `dcl_session_id`, and the page sends GA4's ids back to Segment as
`Google Tag Linked` (`ga_client_id`, the export's `user_pseudo_id`; `ga_session_id`). Both are
taken at the conversion, once per tab session: `ga_session_id` is GA4's session at that moment (GA4
starts a new one after 30 minutes idle), and a reload's new Segment session is not linked again.

An engine crash on the web is reported by the page (`crash.rs`): the engine keeps a snapshot of
what an Explorer Error batch needs (user id, write key, consent, the common fields) in a static,
and boot.js's crash watchdog calls `engine_crash_event` on the page thread, which shares the
wasm memory, to build the request and post it with `keepalive`. Nothing before the terms are
accepted. Natively the next run reports the previous one's log (`crash_report.rs`).

The engine reads the session's rollout flags (`common::feature_flags`: Unleash's `explorer.json`
under the `--ff` / `?ff=` overrides) and reports them once the read settles as `Feature Flags
Resolved`: `feature_flags`, the flags that are on as an `ff` value that runs a session with the same
flags; `feature_flags_override`, the launch option's own; `feature_flags_source`, `service`,
`unavailable` (the read failed) or `ignored` (`ff` has `-*`). The service resolves like every
other backend (`--feature-flags`, `--gateway`, a node's mirror, else `feature-flags.<base domain>`);
the anonymous machine id and, natively, the `Referer` go only to a Decentraland host. Other events
join to it on `session_id`. The
web crash report carries `feature_flags`, `feature_flags_override` and `settings_changed` (the
`Settings Snapshot` map) itself (`crash.rs`).
`/feature_flags` and the debug panel's "Feature flags" section show the session's flags.

The engine sends `Settings Snapshot` (`settings_snapshot.rs`) at startup (`reason: startup`) and
again 5 s after the settings stop changing, when they differ from the last one sent
(`reason: changed`). Adoption counts use the one `startup` event per session; the latest event is
the session's state, except that a change made within 5 s of quitting is not sent. `changed` holds
the settings whose value differs from their default, keyed by the setting's name, and
`changed_count` the number of entries in it (0 and an empty `changed` when nothing differs, so
adoption has a denominator). The key is the title the Settings menu shows, so rewording a title
renames the key. Every registered setting is reported, a new one included, except the ones
`EXCLUDED` in that file names (the server's DM privacy, machine tuning and the window mode) and any
whose choices are filled in at runtime (the microphone, whose choices are the device's own
labels). The default is this build's: a setting whose default changes needs a migration in
`AppConfig::reset_outdated_settings`, or every saved config still on the old default is reported
as changed. A setting with named variants reports the variant's name, any other the number; a
setting still unset (negative) is left out. It reads the player's saved settings, not the host
page's session overrides. The startup event is queued before sign-in, so it carries no wallet;
analysis joins on `session_id`. `/settings_snapshot` and the debug panel's "Settings snapshot"
section show the same result live.

The loading screen is reported as mobile's funnel names it (`loading.rs`): `Screen Viewed`
LOADING_START {position, realm, when: on_explorer_ready | on_changerealm | on_moveto} when it
shows, LOADING_END {position, status} when it hides (Failed, with `error`, when the player was let
in because the scene broke or never loaded: `ReturnedToWorld`), LOADING_TIMEOUT once it has been
up 90 s. The page reports every other screen.

Two events answer the funnel's in-world questions (`in_world.rs`):

- `First Move In World`: once per login, the first frame in world with the player moving.
- `time_spent_in_world` (`time_spent` seconds, `realm_name`): the desktop client's event, sent in
  chunks of up to 30 s and when the realm or the login changes, so the sum per session is the
  playtime. A page closed mid-chunk loses that chunk.

## Performance Metrics

With Segment configured, the client queues one event per completed snapshot. Each snapshot
covers about 15 seconds of sampled play.
CPU frame times measure elapsed time between frames. GPU frame times measure render graph
execution for frames with a timestamp reading. The two sample counts can differ. Both use the
same hiccup threshold, the larger of 50 ms and two target frame intervals (50 ms when uncapped).

| Property | Meaning |
| --- | --- |
| `hiccup_count`, `gpu_hiccup_count` | Number of frame times strictly above the shared threshold |
| `hiccup_sample_count`, `gpu_hiccup_sample_count` | Number of CPU frames or GPU readings in the snapshot |
| `hiccup_threshold_ms`, `gpu_hiccup_threshold_ms` | Shared CPU and GPU threshold in milliseconds |
| `hiccup_time_ms`, `gpu_hiccup_time_ms` | Sum of the full durations of frames over threshold, in milliseconds |
| `hiccup_excess_time_ms`, `gpu_hiccup_excess_time_ms` | Sum of the time above threshold for those frames, in milliseconds |

The CPU and GPU distributions report minimum, maximum, mean and percentiles 1, 5, 10, 20,
50, 75, 80, 90, 95 and 99 in milliseconds (for example, `min_frame_time`, `p95_frame_time`,
`gpu_min_frame_time` and `gpu_p95_frame_time`). The event omits all `gpu_` properties when
the snapshot has no GPU readings. A measured sample with no hiccups reports zero counts and
durations for hiccups. A non-finite frame timing serializes as `null`.

`samples` counts CPU frames, `total_time` is their total duration in milliseconds, and
`median_frame_time` equals `p50_frame_time`. `hiccups_in_thousand_frames` is the CPU
hiccup count scaled to 1,000 frames and rounded down. `hiccups_time` reports the full
duration of CPU frames over threshold in **seconds**. The legacy fields `player_count`,
`used_jsheap_size` and `memory_usage` report `-1`.
