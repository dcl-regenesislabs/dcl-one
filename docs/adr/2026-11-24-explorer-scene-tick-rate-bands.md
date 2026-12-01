# ADR: The Explorer caps each scene's tick rate by distance band

- Status: Accepted
- Date: 2026-11-24
- Supersedes: [nearest-first priority](2026-11-02-explorer-nearest-first-priority.md), for its
  rejection of a tick-rate table and of a cap behind the camera, and for its behind test, which
  now also needs a near-level camera; its partition, tick key and download ordering remain.

## Context

The scene loop sends the next tick to the eligible scene with the lowest key, squared distance
over time since last sent, four times farther behind the camera, under the scene thread limit.
A far scene still ticks whenever it wins a slot, so every scene in load range costs scene-thread
and main-thread time each frame there is spare time, whether or not the player can see it change.

The nearest-first ADR kept that design on purpose. It rejected a tick-rate table and a cap behind
the camera, and decided that while frame time is spare every eligible scene is sent. Its premise
is that spare frame time is free. It is free for frame time, not for work. At 100,100 on `main`,
every scene within 32 m ticks about 55 to 60 times a second while the player stands still, on
native and on web (measured, below). Each tick runs the scene's script
on a scene thread and returns a reply that the main thread receives and applies. Frame time
does not show that work while frames wait on vsync, but the work is spent all the same. This
ADR revisits the two rejections to bound it; the section "The nearest-first ADR's rejections"
answers each.

## Decision

- **A maximum rate per distance band.** `scene_tick_rate` reads a scene's `Partition`: under
  16 m from the player to its nearest parcel, 40 ticks a second; under 32 m, 30; under 48 m, 15;
  under 64 m, 10; under 80 m, 5 (`SCENE_TICK_RATE_BANDS`); from 80 m on, once every two seconds
  (`FAR_SCENE_TICK_RATE`). Distance is the partition's, from the player to the nearest point of
  the scene's nearest parcel.
- **Behind the camera, at most once a second** (`BEHIND_SCENE_TICK_RATE`), from 16 m on. In
  the nearest band a scene keeps its rate behind the camera: the player can back into its
  colliders, such as doors and moving platforms, and hears its spatial audio, which would
  otherwise move in steps of up to a second.
- **One behind test.** The partition's `is_behind` is the only definition of behind the camera:
  the tick key's fourfold penalty, download order, the order of a scene spawn wave, which scene
  stand-ins may start drawing and which one makes way, and the behind cap all read it. It compares parcels with the camera's forward direction on the
  ground plane, so it holds only while the camera is near level, with the height of its unit
  forward direction under `BEHIND_MAX_FORWARD_Y` (0.5, `behind_test_applies`). A camera pitched
  more steeply up or down shows what lies above or beneath it on every side, and then nothing is
  behind it, for ticks and downloads alike.
- **The farthest band keeps a slow tick, and unread global updates make a scene due.** The
  engine sends every global update (player joins, leaves, identities, avatars, movement) to each
  scene's host as it happens: the IPC forwarder on native, the relay pump on the web. The host
  holds them for the scene in a channel of 1,000 entries (`SCENE_GLOBAL_UPDATE_CAPACITY`, 1,024
  after tokio's rounding), which the scene drains only at a tick, and past which the oldest are
  dropped with no resynchronization: a lost join or leave shows a missing or ghost player when
  the player returns. A busy island can send more than that in two seconds, so a rate alone
  does not bound the loss. `GlobalCrdtState::sent` counts the updates sent to the context's
  hosts. Each dispatch records the count of the context the scene subscribed to at spawn
  (`RendererSceneContext::crdt_context`) on the scene (`global_updates_read`), and a capped
  scene with `GLOBAL_UPDATE_BACKLOG_DUE` (250) or more delivered since is due whatever its band.
  Only that scene is released. An update is lost only after more than 1,024 arrive before the
  scene ticks, 774 more than the 250 that make it due. The scene is due
  once 250 are unread, but it is then ordered by the queue's key like any other, so under
  scene-thread pressure it can wait frames while more arrive; the margin holds while it is sent
  within those 774. The count is taken when an update enters the broadcast, not when the host
  receives it: the native forwarder interleaves ticks and queued updates in either order, so a
  tick can reach the host before updates already counted as read, which stay unseen by the
  check until the next dispatch. The margin absorbs that unless the forwarder is far behind.
- **A scene subscribes to global updates at spawn.** Its initial store is seeded with the global
  state when it starts loading, and its receiver is taken when it spawns, after its script has
  downloaded, with the store brought to the global state of that moment: the players who left
  meanwhile removed, newer components taken (`refresh_global_state`). The time of day and the
  camera FOV travel only as updates, not in the global state, so after a frame's spawns the
  current ones (`TimeOfDay`, the primary camera's projection) are sent once to each context a
  scene subscribed to (`GlobalCrdtState::send_time_and_fov`): the new scenes start with both, and
  the scenes already live receive the same values again, two updates on the count above however
  many scenes spawned. The native forwarder, which swaps one receiver per context and forwards
  what the replaced one holds to every scene of the context, then has only the updates sent
  between the subscription and its swap to forward again, two for each scene spawned, which the
  scenes apply idempotently. Sending them at each spawn instead would leave each replaced receiver
  holding the pushes of every later spawn of the frame, about N² copies for N spawns. As before,
  the time of day is sent every second and the FOV when it changes and at least every two seconds,
  so a host that dropped updates has both again within two seconds. Subscribing at load start
  would hold every update sent while the script downloads, up to 1,024, and send them to every
  live scene a second time, past the count above.
- **Unread peer messages make a scene due too.** A scene's inbound message queues, the string
  and binary buses (1,024 each) and the topic inbox (630, `TOPIC_INBOX_CAPACITY`), also drain
  only at a tick, and drop new messages when full. Each queue's sender is a component on the
  scene root (`SceneStringBus`, `SceneBinaryBus`, `SceneTopicInbox`), and
  `SceneMessagesDelivered`, beside them, counts the peer messages handed to any of the three;
  each dispatch records it
  (`scene_messages_read`), and a capped scene with `SCENE_MESSAGE_BACKLOG_DUE` (157, a quarter of
  the topic inbox) or more since is due whatever its band. The count is summed over the three
  queues, so the release comes no later than any one queue's quarter.
- **A rate is a minimum interval.** `update_scene_priority` leaves a capped scene out of the
  frame's queue until `1 / rate` seconds have passed since it was last sent. A scene that is due
  is ordered by the existing key, with its age taken from when its interval passed, at least a
  frame (`queue_age`): holding a scene back does not rank it as starved, so a scene behind the
  camera still yields first. A scene released on an unread backlog keeps its age since it
  was last sent. Age grows a frame at a time, so
  the interval counts as passed within a quarter of a frame of it: jitter cannot miss an
  interval of whole frames, and one of a frame and a half always waits for the second frame. A
  rate is therefore rounded to whole frames and can be passed by up to a quarter of a frame: at
  60 fps the 40 and 30 bands both tick every other frame; above 40 and up to 50 fps the 40 band
  ticks every frame, up to 50 times a second, and above 30 and up to 37.5 fps the 30 band does,
  up to 37.5 times a second.
- **Full rate.** The player's scenes, the scenes at the player's position while out of world,
  portable and global scenes, the named priority scenes, the system scene, a scene under the
  inspector, the scene being baked into an imposter, and every scene before
  `SCENE_LOADED_TICK` (so loading, which waits on a scene's first ticks, never stalls on a slow
  band).
- **Only where a camera renders around the player.** Without a `PrimaryCamera` that has a
  `Camera`, as on the headless authoritative server, no scene is capped. Neither is one while the
  photo camera frames a shot (`PhotoMode`), which can sit up to 50 m from the player, or while a
  scene's cinematic camera (`CameraOverride::Cinematic`) does, which has no distance limit:
  bands measured from the player would cap the scenes they frame.
- **Inspectable.** Each scene's context holds its current cap (`tick_rate_cap`), and
  `SceneUpdates::skipped_rate_capped` counts the scene-frames the cap skipped and
  `released_by_backlog` the ticks sent before their band allowed on unread global updates or
  peer messages; the runtime debug
  panel's "Scene Tick Rates" section (`/scene_tick_rate_state`) shows them, whether anything is
  behind the camera at its pitch, and why nothing is capped when that is so
  (`tick_rate_caps_lifted`). `/scene_tick_rate_caps false` lifts every cap, so one build
  compares frame time with and without them.

## Consequences

- Scenes from 80 m on change at most every two seconds; their SDK systems and tweens driven
  from script step in large intervals until the player comes nearer.
- A scene 16 m or more behind the camera delivers up to a second of changes in one reply. No
  hitch attributable to it was measured, and none was ruled out by a trace (see "Evidence").
- Walking through a busy area, the global-update release can take back part of the saving. At
  Genesis Plaza and at 100,100 it released no tick.
- On the client every scene shares one crdt context, so the global-update release follows the
  island's update rate: at about 500 updates a second every capped scene is due about every half
  second, and the 1/s and 0.5/s caps act as about 2/s where the island is busiest. A scene
  receiving peer messages is likewise due at least every 157 of them. A frame that spawns scenes
  sends the time and the FOV once to their context, so a teleport counts two updates toward every
  capped scene for each frame that spawns, not for each scene. The panel's `released` next to
  `skipped` shows how much of the cap a spot keeps. The count is shared by the context, so one
  peer sending fast brings every capped scene to 250 unread in the same frame: the released ticks
  come together, as many as `main` sends at most.
- A capped scene loses peer messages only when more than the remaining room in a queue (at
  least 473 topic messages, or 867 bus messages) arrive between its release and its dispatch.
- The photo and cinematic exemptions lift every cap, not just the scenes the camera frames. A
  scene that keeps a cinematic camera or camera-mode area active while the player is inside it
  ticks the whole world at the full rate for that time. Measuring the bands from the rendering
  camera while it is away from the player would keep the caps there.
- A scene's imposter or LOD stand-in goes once it passes tick 5, before the cap starts at
  `SCENE_LOADED_TICK`. A far scene that builds its content over many ticks shows it built at one
  tick every two seconds.
- A pointer result reaches a capped scene at its next tick: a click on a scene 80 m or more away,
  or on one behind the camera inside a wide field of view, answers up to two seconds later.
- A scene sends at most `MAX_SEND_MESSAGES_PER_TICK` (512) messages a tick, so a capped scene
  that sends from timers between ticks is limited to 512 a second behind the camera and 256 past
  80 m; the excess fails in the op.
- The behind test compares parcels with the camera's direction on the ground plane only, so a
  scene 16 m or more behind a level camera can cast shadows into view that move once a second.
- A steeply pitched camera puts no scene behind it, so while the player looks steeply up or
  down, behind scenes lose the fourfold tick penalty, their download and spawn rank behind those
  in front, and the cap; their stand-ins may start drawing into free places and are no longer
  the first to make way.
- Bands and rates are code constants, not settings; the switch only turns them all off.

## The nearest-first ADR's rejections

- **Distance buckets and a tick-rate table.** It gave four reasons.
  - *Download admission already groups by parcel ring; a metric bucket adds a separate grouping
    policy.* The bands do not enter `LoadPriority` or download order, which still rank by tier,
    parcel ring, facing and raw distance. They only bound how often a scene ticks.
  - *The aging scheduler already shares ticks by distance.* It shares them only while frame time
    runs short. While time is spare it sends every eligible scene, which at 100,100 is about 55
    to 60 ticks a second for every scene within 32 m (measured, below).
  - *The table freezes scenes from 80 m on.* This one does not: 0.5 ticks a second there, and
    unread global updates or peer messages make a scene due whatever its band.
  - *It adds a second tuning policy.* Accepted: the rates are constants beside the tick key, the
    debug panel shows the scenes at each, and one switch lifts them all.
- **A once-a-second cap behind the camera.** Its reason: a second of changes in one frame is
  lumpy engine work that hitches, and the fourfold penalty degrades smoothly instead.
  - The penalty removes no tick while frame time is spare, which is where the work above is
    spent.
  - The measured runs show no hitch caused by the cap. In 15 native runs of the change (10
    with capped scenes), with scenes 16 to 32 m behind the camera held at about 1 tick a second
    while turning, no frame took over 100 ms, as in the 15 of `main`. On web, frames over 100 ms
    came at the same rate on `main` and with the change, and each traced one was a long call in
    the engine, with no scene worker busy (measured, below).
  - The cap keeps the nearest band at its rate behind the camera, applies only while the camera
    is near level, and gives way to unread global updates and peer messages, which bound how
    much a scene can deliver in one reply.
  - Not measured: the behind cap on its own. Every comparison below has the bands and the cap
    together.

## Evidence

The change's value is the work it removes: ticks, scene-thread time and the main thread's
receive and apply time. That holds whether or not the frame rate changes; while frames wait on
vsync, removed work shows as headroom, not as faster frames. Using that headroom for busier
spots or slower machines, and saving power, are expected but not measured.

- **Measured against `main` at 100,100, 10,10 and Genesis Plaza** (2026-12-01), the comparison
  this decision rests on: release builds of `main` (797f9e8a3) and of the change at 8bd691322,
  on a Windows laptop, native and web (Chrome, WebGPU), default load distance and live ring,
  vsync off at a 60 fps target. Five measured native runs and at least five web runs per build
  and spot, alternating, each 60 s standing, 15 s turning at about 90°/s and 15 s walking.
  Medians of the runs, `main` against the change:
  - ticks a second over all scenes, standing: 587 against 351 native and 605 against 406 web at
    100,100; 472 against 295 native and 515 against 345 web at 10,10. Scenes within 32 m tick
    about 30 a second instead of 55 to 60, and scenes 16 to 32 m behind the camera about 1 a
    second instead of 46 to 60 while turning;
  - scene-thread CPU on native at 100,100: 181 against 133 ms a second standing, 184 against 136
    turning, 363 against 296 walking; at 10,10, 160 against 107, 185 against 113 and 244 against
    177. Not measured on web, where the scene workers run inside the browser's process;
  - the scene loop per frame at 100,100: 1.9 against 1.4 ms native, 6.6 against 4.7 ms web; the
    main world's own time per frame, 5.7 against 5.1 ms native and 11.9 against 10.0 ms web;
  - frame time: native mean 16.7 ms and p99 within 0.6 ms on both builds at every spot; web mean
    the same on both, web p99 at 100,100 0.7 to 1.9 ms higher with the change in every phase (the
    run ranges do not overlap standing and walking), and within 1 ms either way at 10,10 and
    Genesis Plaza;
  - frames over 100 ms: none on native in 30 runs. On web 1.6 a run on both builds, most in
    the first seconds while scenes load; traced ones were long calls in the engine's wasm with
    no scene worker task overlapping, on `main` as well as with the change;
  - Genesis Plaza, with 4 to 9 other players on web: standing, only the plaza and two exempt
    scenes run and nothing is capped, and both builds measure the same; the walk caps one
    neighbour;
  - `released` stayed 0 in every run.
- **Not shown:**
  - the cause of the web frame p99 rise at 100,100;
  - the backlog release, which never fired: where peers move, it can make capped scenes due
    about twice a second, so the saving on a busy island is unknown;
  - the steep-camera behind test: the measured runs turned with the turn key only, without
    pitching the camera;
  - the commits after the measured build (8bd691322), which were not measured: the behind test
    moved into the partition with its near-level condition, which a level camera, as in the
    runs, does not reach; one delivery function for the message buses and topic inbox, with the
    same deliveries; the time and FOV sent once per context after a frame's spawns rather than
    at each spawn, which sends fewer updates; and the FOV push back to `main`'s, on change and at
    least every two seconds, where the measured build sent it on change only.

## Rejected

- **Keeping only the aging key.** It shares spare frame time by distance but never removes far
  ticks, so far scenes still take scene threads and main-thread receive and apply time.
- **Capping the player's scene or portables.** They are what the player interacts with, and
  their tick rate is the input latency the player feels.
- **The bands without the behind cap.** A scene 16 to 32 m away would then tick at its band's
  30 a second while the camera faces away from it, though none of those ticks is on screen; the
  behind cap holds it to once a second, and the backlog release bounds what it skips. The cap's
  saving on its own is not measured: every comparison has the bands and the cap together.
