# analytics

[Unity parity event map, consumer contracts and intentional differences](parity.md)

The explorer's Segment events, one sender: the engine. Its own events (Performance Metrics,
Explorer Error, Explorer Scene Load Times, Explorer Move To Parcel, system_info_report, Chat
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

- `First Move In World`: once per login after a metre of grounded lateral movement in world.
- `time_spent_in_world` (`time_spent` seconds, `realm_name`): the desktop client's event, sent in
  about 30 s chunks and when the realm or the login changes, with the realm and identity of
  the elapsed chunk. `realm_name` uses the resolved name when available and the realm address
  otherwise. Resolved realm names are capped at 100 Unicode code points. A page closed mid-chunk
  loses that chunk.

## Runtime and settings events

| Event | Producer and measurement |
| --- | --- |
| `system_info_report` | Once at client startup. Native can report OS version, available processor count, CPU brand, adapter and total system memory (MiB). Web reports the platform and renderer backend when supplied. Unavailable device and memory readings are omitted. |
| `initial_loading` | The runtime's `started`, `feature_flags_resolved` and first terminal `world_entry` milestones. World entry has `result` of `success` or `failure`. |
| `loading_error` | One delivery per terminal scene landing failure or a current realm change that fails while loading destination or admission data. Access-list refusals, password cancellation, platform bans and superseded requests do not emit it. `type` identifies startup or teleportation. `message` is a bounded reason. |
| `teleport_operation_duration` | Wall-clock seconds from the first permitted teleport or active realm request in an uninterrupted landing through final player placement. Overlapping requests preserve the original source parcel and start time. `source` and `destination` are parcel strings. Initial spawns and instant script movement have no travel measurement. |
| `Explorer Scene Load Times` | Seconds after each content-addressed scene spawns until its last startup tick, halt with an error, or failed load. Inspected and intentionally frozen scenes may end without a timing. |
| `scene_entities_retrieved` | Summary of completed parcel-pointer requests by request outcome (`success`). `count` is the total requested pointers and `failed_count` is the total without usable scene metadata, including empty parcels. Full scene lists and explicit URN loads have separate diagnostic paths. |
| `avatar_attachment_retrieved` | Summary of completed wearable and emote pointer requests by request outcome (`success`). Counts refer to requested and unresolved server pointers. Cached resolutions make no request. |
| `profile_retrieved`, `profile_retrieval_failed` | Completed Catalyst profile resolution for the Explorer's current wallet only, with `tier` and elapsed `duration` in milliseconds. Errors initiating a transparent compact-to-full fallback are excluded from the compact outcomes. The target address is omitted. |
| `avatar_resolved` | Successful assembly of the local player's in-world avatar, including outfit rebuilds. Counts include resolved default and equipped wearable categories before and after hides. The wearable resolution, instantiation and total wall times are in milliseconds. |
| `feature_flags` | `featureFlags` is the enabled runtime flag list, with active variants where available. `Feature Flags Resolved` continues to provide replay overrides and provenance. |
| `chat-bubbles-visibility-changed` | The saved engine value changed to `all`, `nearby` or `none`. The start value generates no change event. |
| `quality_settings_report` | The HUD's received engine settings identify the applied graphics preset and comparable saved properties. Reported on the first snapshot and again when a reported value changes. |
| `media_stream_opened` | The first ready, playing or paused state for each SDK media kind and source category in a loaded scene. Recreating player entities and retrying an open cannot increase that scene's sample count. Only the kind and category are included. LiveKit tracks have a separate path. |

Use the system scene's analytics event stream to observe engine queued measurements, and the
analytics debug panel to inspect consent and delivery. Keep its process inspection and benchmark
data separate from player-session metrics.
Pointer summaries use four pending groups (one per event and outcome) outside the ordinary event
queue. They collect only after consent and discard pending samples on a consent, account, session
or realm change. The timestamp is the first completion in the group. Summaries have realm but
no parcel attribution. A send can include them once every 30 seconds if there is room after
ordinary events. Failed sends of summaries alone are best effort. Requests completed just before
a realm or account change can be undercounted when the pending group is dropped. The debug panel
shows how many groups are pending and the stream sees each summary selected for delivery.

Each summary's `batch_count` is the number of completed requests and `duration` is their mean
elapsed time in whole milliseconds. Count requests by summing `batch_count`, and use it to
weight duration when combining raw Bevy rows. Counting rows or averaging them equally differs
from Unity's per-request measurements. The warehouse endpoint model does not expose
`batch_count`; use the raw Bevy properties for these calculations.

The interactive Explorer's metrics plugin installs the runtime event resource. Shared systems
also run in standalone renderers and tests where that resource is absent.

The app's own startup milestones do not enumerate engine plugins or synthesize desktop hardware
requirements. Preview conversion and synthetic loading benchmarks have their own diagnostics. The
lobby has lifecycle events, with no persistent enable-toggle event. The standard crash paths keep
the `Explorer Error` event. Settings reports carry the available saved values and the HUD preset
that matches them. Platform overrides, unsupported graphics features and custom baselines are
absent from that report.

For a wire capture, use the same test realm and scene on native and web, and include accepted
terms, a realm switch, a failed landing, a completed 15 s performance window and an SDK source
that retries. For endpoint counts distinguish an empty parcel or missing item from a failed
request. Exercise a cached repeat next to a cold request. Confirm playback or loading evidence
at the producer, then check the corresponding Segment delivery and warehouse record. A queued
event alone verifies the trigger and serialization.

## Performance Metrics

With Segment configured, the client queues one event per completed snapshot. Each snapshot
covers about 15 seconds of sampled play.
CPU frame times measure elapsed time between frames. GPU frame times measure render graph
execution for frames with a timestamp reading. The two sample counts can differ. Both use the
same hiccup threshold, the larger of 50 ms and two target frame intervals (50 ms when uncapped).

| Property | Meaning |
| --- | --- |
| `snapshot_duration_seconds` | Wall-time sampling interval, in seconds |
| `cpu_frame_time_sum_ms` | Sum of CPU frame intervals, in milliseconds |
| `entity_count`, `target_fps` | Engine entity count and frame pacing target when available |
| `scene_js_heap`, `engine_memory_used_bytes` | Scene heap samples and the latest engine memory reading when supplied |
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
