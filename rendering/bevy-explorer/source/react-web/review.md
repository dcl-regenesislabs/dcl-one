# review.md — how we keep the HUD working

> **Suite availability:** this public tree includes the unit-test sources but omits
> the visual/engine gate specs, screenshot baselines and Playwright gate/visual
> configs described below. Those procedures apply only in an authorized test
> workspace that supplies them. Inspect the files at the target revision before
> running a tier; a package script alone does not prove its suite is present.
> Report unavailable tiers as **not run** and keep their evidence in the task report.

The single place to look before merging anything in `react-web/`. It defines the **test harness**
(what proves "everything still works"), the **per-domain expectations**, and the **pre-merge
checklist**. Keep it current: when you add a domain or a rule, add it here.

---

## 0. TL;DR — run this before you push

```bash
# from react-web/ — Node 24 (`.nvmrc`); on Node 20 vitest reports "no tests" and the SDK build fails
pnpm run typecheck          # tsc, the app and the shared HUD UI (library/ui/apps/hud)
pnpm test                   # tier 1 — the unit tests present at this revision, the shared HUD UI's included
# With the authorized visual suite and configuration present:
pnpm run test:visual        # tier 1.5 — visual regression (headless, no engine)
(cd bridge-scene && pnpm run build && pnpm run lint)   # the SDK's type check + eslint (must be 0 errors)
```

The bridge scene is type-checked by `sdk-commands build`, not bare `tsc` — its tsconfig trips
TypeScript's deprecation errors under the installed compiler.

`test:visual` reuses whatever is already serving `:5173` (and `pnpm run dev` reuses `:8100` and `:8101`), so in a
worktree make sure those aren't another checkout's servers, or run your own on other ports
(`E2E_URL=http://localhost:5174`).

If `test:visual` reports diffs, open the Playwright HTML report (`pnpm exec playwright show-report`) and
look at the **expected vs actual vs diff** images. Either it's a real regression (fix it) or an
intended change (refresh the baseline — see §2).

The real engine + the world-space UI it draws (3D nametags, crosshair) can't be screenshotted
deterministically — they have their own tiers (§3, §4).

---

## 1. The testing tiers (why three)

Connectivity feedback is engine-owned. `library/ui/apps/hud/test/hosted/connectivity.test.tsx` checks the shared
SystemApi stream/retry bridge, subscription cleanup, stable unchanged snapshots, one Connection Lost alert dialog,
pending Retry/Exit controls through bridge acknowledgement, reply timeout and session cleanup,
failed-retry recovery controls, automatic dismissal,
and scoped access messages. Runtime verification reads `/connectivity_state`, uses
`/connectivity_retry`, and locates `alertdialog` named `Connection Lost`, buttons `Retry` and
`Exit Application`, and status `Multiplayer status`. The engine's Connectivity debug section exposes the
same safe snapshot and Retry action. Preview, held-world and terminal access failures must
never become an offline alert. A reachable network with a failed or disconnected room shows its
room status. An initial `connecting` room stays quiet during ordinary scene crossings; one the
engine reports `not_connected` (still connecting after 30 s) shows as "not connected", and so does
the avatar connection (`pulse`, "Avatars"), without blocking. `?mockconnectivity=not-connected`
shows both in the mock HUD.
The same popup carries the loading's failures (`library/ui/apps/hud/test/hosted/loadingFailure.test.tsx`):
Connection Error after the loading screen has gone 2 minutes without moving forward, with
`Exit Application` and, on the web, `Continue` back to the lobby; and Session Ended when the
engine reports `sessionEnded`, with `Exit Application` only, which stays once shown.
`?mockconnectivity=session-ended` opens Session Ended in the mock HUD.

| Tier | Command | What it proves | Engine? | Deterministic? |
|------|---------|----------------|---------|----------------|
| **1 — contract** | `pnpm test` | Every page→scene API call posts the exact wire message, and every scene→page message updates state. Component clicks fire the right action. | no (FakeDriver) | yes |
| **1.5 — visual** | `pnpm run test:visual` | Every DOM **domain renders correctly** — layout, colour, tokens, spacing — diffed against a committed baseline PNG. | no (`?mock=1`) | yes |
| **2 — engine** | `pnpm run test:e2e` | The guest-reachable calls actually **round-trip through the real bevy engine + bridge scene**. | yes (headed, WebGPU) | partly |

Tier 1 is the contract net (every call, including ones a guest can't reach). Tier 1.5 is the
*appearance* net (the thing humans notice). Tier 2 is the *it-actually-talks-to-the-engine* net.
They're complementary; none replaces another.

> **Why visual regression over an "agent drives Chrome and looks" approach?** A committed-baseline
> Playwright suite is repeatable, runs in CI, pins the exact pixels, and needs no human/agent in the
> loop to pass. The agent-driven flow is great for *exploring* a new bug, but it can't be a
> regression gate. So: Playwright for the gate, agent checklist (§4) only for what can't be mocked.

---

## 2. Tier 1.5 — the visual harness (`e2e/visual.spec.ts`)

Renders the HUD in **mock mode** (`?mock=1`: fake bridge, fixed data, no engine/GPU) and screenshots
each domain. Config: `playwright.visual.config.ts` (headless, 1600×900, `maxDiffPixelRatio: 0.01`).

**Determinism is engineered, not hoped for** (`prepare()` in the spec):
- **Frozen clock** (`page.clock.setFixedTime`) → relative times ("2h ago", "Yesterday") are stable.
- **External images stubbed** → every non-localhost avatar/thumbnail becomes a 1×1 transparent PNG,
  so the network can't make a screenshot flake (layout is preserved; only the bitmap is blanked).
- **Animations disabled** at capture time; **fixed viewport + `deviceScaleFactor: 1`**.

**Domains covered** (one baseline each, in `e2e/visual.spec.ts-snapshots/`):
`showcase` · `login-fresh` · `lobby` · `mobile-gate` · `browser-gate` · `gpu-gate` ·
`engine-error` · `realm-error` · `world-hud` · `profile-card` · `passport` · `hover-tooltips` ·
`permission-dialog` · `permissions-popover` · `world-password-dialog` · `community-modal` · `community-create-modal` ·
`panel-friends` · `panel-settings` · `panel-settings-keybindings` · `panel-profile` ·
`panel-notifications` · `panel-emote-wheel` · `panel-communities` · `panel-map` ·
`minimap-settings` · `backpack-wearables` · `backpack-emotes` · `passport-edit` · `name-edit`.

Not yet baselined: the Events page (`library/ui/apps/hud/features/events`: the calendar, a day's
grid, the event detail). Mock mode serves it a week of events around now
(`library/explorer-core/engine/mockEvents.ts`; `?mock=1&mockEvents=error` fails every read), so a
baseline needs the frozen clock. Its contract is tier-1, in `library/ui/apps/hud/test/hosted`:
`events.test.tsx` (the reads sent, the loading, error, empty and loaded states, the day
navigation, the reminder, the detail, share and jump), `eventsStore.test.ts` and
`eventFormat.test.ts`; the bridge's requests are in `src/test/bridgeEvents.test.ts`.

Not yet baselined: the Backpack's failed wearables page (`features/backpack/BackpackPage.tsx`:
`Couldn't load your wearables` with Retry, while a page that loaded empty says the category has no
items). `?mock=1&mockWearables=error` fails every page and `mockWearables=once` only the first, so
Retry then loads the grid. Its contract is tier-1: `backpackStates.test.tsx` and
`wearables.test.tsx` in `library/ui/apps/hud/test/hosted`; the bridge's answer is in
`src/test/bridgeCatalog.test.ts`.

Not yet baselined: the Credits balance (`features/credits`: the lobby's Credits button, which changes the `lobby`
baseline in `?mock=1`, and the amount in the navigation bar's Shop panel). Its contract is tier-1:
`library/ui/apps/hud/test/credits.test.tsx` and `shopPanel.test.tsx`.

Not yet baselined: the loading's Connection Error and Session Ended (`features/error/LoadingFailure.tsx`,
on the shared `ErrorPopup`; `?mockconnectivity=session-ended` opens Session Ended in `?mock=1`, and
Connection Error needs its 2 minutes). Their contract is tier-1, in `library/ui/apps/hud/test/hosted/loadingFailure.test.tsx`.

Not yet baselined: the integrated-GPU guide (`features/gate/IntegratedGpuGuide.tsx`, opened over the
lobby or world when the pre-boot probe sees an Intel adapter on Windows; `?mock=1&gpuGuide=1` forces
it). Its contract is tier-1: `library/ui/apps/hud/test/integratedGpuGuide.test.tsx`, `library/explorer-core/lib/integratedGpu.test.ts`.

Not yet baselined: the Gallery page (`features/gallery/GalleryPage.tsx`: the header's storage meter and
storage-full mark, the grid, the loading and empty states; `?mock=1&mockphotos=<n>` sets the reel's size and
`mockaccount=empty` empties it). Its photos are remote images, which a baseline blanks. Its contract is
tier-1, in `library/ui/apps/hud/test`: `hosted/gallery.page.test.tsx`, `reelGrid.test.tsx`.

**Updating baselines** (only when the change is intentional):
```bash
pnpm run test:visual:update      # regenerates the PNGs
git add e2e/visual.spec.ts-snapshots && git diff --cached --stat   # then EYEBALL the new PNGs
```
Never blind-update. A baseline refresh in a PR must be reviewed image-by-image.

**Caveats / known limits**
- **Baselines are platform-specific** (`*-chromium-darwin.png`). Font hinting differs across OSes, so
  generate/verify on the same platform CI uses (or add a Linux baseline set when CI is wired).
- **Mock data is the ceiling.** A panel can only be as rich as `library/explorer-core/engine/mockBridge.ts` makes it.
  - Enrich mock `getEmotes` with an OWNED collection (some with `slot`, varied `rarity`/`count`) so
    the new owned-grid + assign-to-slot are exercised, not just the 10 base emotes.
- **Captures are viewport-sized, hover-free.** A scrolling panel is pinned only above the fold: the
  `passport` baseline shows About + the first row of Equipped Items; the other rows, Badges, the
  About → Equipped → Badges order, the VIEW and BUY rule and the sale lookup are tier-1
  (`profile.passport.test.tsx`); a card's actions take the place of its rarity and price on hover or
  keyboard focus, neither of which a capture holds, so they are looked at by hand. The equipped items'
  sale state is a request to the catalogue (`/v3/catalog/items?urn=…`), which a capture stubs so that
  a price cannot come and go between runs.

---

## 3. Tier 2 — real engine (`e2e/engine.spec.ts` + `e2e/engine-clicks.spec.ts`)

See `e2e/README.md`. Needs a real GPU + a local engine build (`../deploy/web`). Run before a release
or when touching the bridge protocol.

- **`engine.spec.ts`** — every panel *opens* and *fetches* (the call crosses the bridge).
- **`engine-clicks.spec.ts`** — the controls *inside* panels do something the **engine** sees,
  verified **through the bevy console API** where the engine exposes state, bridge-spy otherwise:

  | Click | Verified by |
  |-------|-------------|
  | move / teleport | `/player_position` lands at the exact coords (`helpers.position`) |
  | equip a wearable | `/get_user_data` profile **`vN` bumps** (`helpers.profileVersion`) + `equip` on the bridge |
  | assign an emote to a slot | `equipEmote` on the bridge |
  | play a wheel emote | `triggerEmote` on the bridge |
  | change a setting (slider) | `setSetting` on the bridge |
  | (sanity) profile + roster reachable | `/get_user_data`, `/connected_players` |

  Console helpers live in `e2e/helpers.ts` (`position`, `getUserData`, `profileVersion`,
  `connectedPlayers`). Available bevy commands: `move_player_to`, `walk_player_to`, `teleport`,
  `player_position`, `get_user_data`, `connected_players`, `live_scenes`, `list_portables`, `emote`,
  plus `/login_*`, `/logout`, `/chat`.

**Still tier-1-only** (a fresh guest can't reach them, so they can't round-trip here): accepting a
friend request, leaving a community, marking notifications read, community chat (the tabs come
from the communities the account is a member of; `library/ui/apps/hud/test/hosted/communityChat*.test.tsx`, and
`apps/bevy-explorer/e2e/specs/community-chat.test.ts` with a member account), creating, editing
and deleting a community (it needs an account with a claimed NAME), linking places to it (an account
that owns a LAND or a World with a deployed scene; `library/ui/apps/hud/test/hosted/communities.clicks.test.tsx` covers the
form, the places picker, the card's ADD PLACE and place delete, the content-check screens, the picture checks, the card's Edit and Delete, the member row and menu, and the browse grid's search, paging and card buttons; `library/ui/apps/hud/test/hosted/communities.invites.test.tsx` covers the Invites & Requests section and its counter, accepting and rejecting invites, the card's Banned, Join Requests and Invited sections, the Invite to Community submenu and the notifications that open a card; `library/ui/apps/hud/test/hosted/communities.announcements.test.tsx` covers the Announcements tab's paging, posting, deleting, liking, marks and toasts, `library/ui/apps/hud/test/hosted/communities.photos.test.tsx` covers the card's Places and Photos tabs (a place's creator, a World's access, the empty texts, the photos' paging and the photo viewer), and `src/test/bridgeCommunities.test.ts` the bridge's posts and photos calls and the service's official mark; posting needs an owner or moderator account, and the official mark an author in the explorer feature flags' `alfa-official-wallets` list on a dcl-one node; acting on a member needs a second account in a community the first owns or moderates, an invite or a join request needs a second account too, and finding a community past the first browse page needs a service with more than 20) — these need seeded
data and are covered deterministically in tier 1. **TODO to deepen tier 2** (would need engine query commands or
fixtures): map *UI* teleport by clicking a parcel, a `/mic_state` query to confirm the mic toggle,
logout via the profile chip.

---

## 4. World-space UI — agent / manual checklist (can't be mocked)

The 3D nametags, the pointer-lock crosshair, and projected proximity tips are drawn **in the engine**
(the nametags by `crates/avatar/src/nametag`, the rest by the bridge scene), not the DOM, so `?mock=1`
can't show them and screenshots can't be deterministic. Verify these by hand (or have an agent drive
the Chrome extension against a live world) after any change to `crates/avatar/src/nametag`,
`bridge-scene/src/domains/{pointer,proximity,avatarPointer,passportPreview}.*`,
`apps/bevy-explorer/src/play/shell/shop/purchaseAvatar.*`, `library/ui/apps/hud/features/profile/PassportAvatar.tsx`
or `library/ui/apps/hud/features/shop/ShellPurchasePreview.tsx`. `/nametag_state` reports every shown
tag (name, badges, distance, opacity, scale) and `/nametag_bubble` shows a test bubble:

- [ ] **Nametags** appear above every avatar's head, follow them while walking, and **face the camera**.
- [ ] Name **colour** = a claimed name's custom colour if set, else the hue hashed from the name (the
      colour the HUD shows for it); **claimed** names show the verified seal, **unclaimed** show `#abcd`
      tight to the name, dimmed. The name stays on one line.
      A name written with its own tag (`Ada#ffff`) still shows the address' tag, and a guest
      shows no seal whatever its profile claims.
- [ ] A name colour picked on the passport reaches the tag once the passport closes, on your own
      avatar and, for other players, on theirs, without a rename or a reload.
- [ ] **Constant size on screen.** A tag looks the same size at 3 m and at 39 m, and at any field of
      view; its text is sharp at both. It sits clear of what the avatar wears on its head, and follows
      the head through emotes with no lag.
- [ ] **Exactly one tag per player — no duplicates / orphans / pile-up.** None accumulate over a long
      session, after alt-tabbing away and back, or across a comms/livekit blip's leave→enter churn. A
      player who leaves takes their tag with them at once. `/nametag_state` counts the tags as
      `shown` and `hidden`: together, one per player with a profile.
- [ ] Tags show from 2 m to 40 m from the camera, **fading out** from 20 m, and not behind a wall.
      Your **own** tag shows above your head in third person and is hidden in first person.
- [ ] **Crosshair** shows when the camera is locked (mouse hidden) and hides when the cursor is free.
- [ ] **Hover / proximity prompts** ("Press E…") show on interactables and sit on the right entity.
      An entry whose hover text is empty shows none, under the cursor or in range, and an entity
      with no other entry leaves the reticle in its idle state; one with no hover text reads
      "Interact" (`src/test/bridgePointerPrompts.test.ts`).
- [ ] **`/goto` and `/goto-local`**: `/goto x,y` teleports inside the realm the player is in, Genesis City or a
      world, within that realm's bounds; `/goto world` and `world/x,y` travel; `genesis` and `main` are Genesis City, at Genesis Plaza when no parcel is named;
      `random` and `crowd` are Genesis City places from any realm; `/goto-local x,y` never changes realm. Each answers once in chat when the
      engine does (`🟢 You teleported to x,y.`, `🟢 Welcome to the … world!`, `🟢 Welcome to Genesis
      City!`), a failure in chat alone with no travel notice beside it, a parcel out of bounds or a
      bad destination at once. In a scene preview `/goto x,y` moves inside the preview, and
      `random` and `crowd` answer the engine's refusal to change realm. A `/goto` typed while a
      travel is under way is read against the realm travelled to; a travel it replaces answers
      `🔴 Error: The operation was canceled!`. A place inside the realm travelled to
      (`/goto world/x,y` on the way to that world, `/goto-local x,y`) is that travel asked for
      again, so a travel that fails moves nobody. A `/goto crowd` still reading the busiest scene
      gives way to a `/goto` typed after it. A destination ending in `/name` lands on the scene's
      spawn point of that name (the debug panel's Teleport section shows the name looked for and
      whether the scene had it). Tests: `library/ui/apps/hud/test/hosted/chatGoto.test.tsx` (the
      session), `library/explorer-core/features/chat/chatCommands.test.ts` (the destinations),
      `src/test/bridgeTravel.test.ts` (the bridge).
- [ ] **`/reload` and the minimap's Reload Scene**: away from a scene's spawn point, either one
      answers `Reloading <scene>…` in chat, starts the scene again and, once it has loaded, puts
      the player on the scene's spawn point. In a scene preview the scene starts again and the
      player stays where they are. Tests: `src/test/bridgeTravel.test.ts` (the bridge).
- [ ] **Chat bubbles**: a message opens its author's tag into a bubble with a tail for 5 s (a new
      message restarts it); a long message wraps and is cut at 100 characters with an ellipsis; a message that @-mentions you has a pink-to-purple
      ring. A message said in a **community** chat by a player standing nearby shows the community's
      name on a smaller, dimmer row above their name, cut short with an ellipsis (and over your own
      head for your own); a **DM** shows a green `DM` tag after the name, and your own names who it is
      for when they are around. The Chat bubbles and reactions setting (All / Nearby only / None)
      picks which show.
      A translated message replaces the bubble's text. `<b>` and `<i>` tags are left out of the
      bubble, which shows the words between them unstyled; a tag that styles no text (`<b></b>`, a
      closing tag with nothing open) is shown as typed, in the bubble and in chat, and a link next
      to a tag is coloured as chat links it.
- [ ] **Reactions**: an emoji picked from the chat's Reactions button rises from just over your
      nametag: it pops in small, rises about a metre while it sways, swells once and is gone within
      a second, drawn over the nametag and over whatever stands in front of it. Picks made one after
      another each rise, the bar staying open. Another player's rise over their avatar, a burst of
      them one every 0.2 s. None shows over an avatar a scene hides, over a blocked player, with
      nametags off, over your own head in first person, or, for other players, farther than 25 m
      from the camera; with the Chat bubbles and reactions setting at None none shows over anyone.
      The debug panel's "Situational reactions" section counts them (those with nothing to show
      over as "player not shown") and its buttons play one without the HUD.
- [ ] **Voice badges**: a talking player's tag shows three green bars swinging; your own shows three
      dots while your microphone is open and you are quiet. While a player whose nearby voice you muted
      (profile menu, Hush) is talking, their tag shows the red hushed icon in place of the bars, and
      nothing when they are quiet; Hear brings the bars back. The same player talking in a private call
      or community stream with you, which the mute leaves audible, shows the green bars.
- [ ] **Lobby stage** (`crates/system_ui/src/lobby_stage`, `bridge-scene/src/domains/avatarPreview.tsx`,
      lobby region): after sign-in the page's stand-in (the chosen look's backdrop + snapshot)
      crossfades to the engine's 3D stage: backdrop, floor dissolving into it, podium, props, mist,
      dust and vignette around the live avatar, which waves, plays an idle emote every 8–20 s and
      turns when dragged. Settings → Lobby, in the full page or the lobby's compact Settings, switches
      the look at once. It lists the looks the `alfa-lobby-backgrounds` feature flag offers, the
      flag's default first; without the flag (a local page) Game World, Halloween 2026 and Holidays
      2026, Game World being the default. A stored look that is not on offer shows the default, and
      comes back when it is offered again. Reset shows the default and clears the stored look, so
      a later default is followed. No stage is drawn until the engine has read its flags;
      a first start shows the stand-in without a backdrop picture until then, and Settings → Lobby
      says the backgrounds are loading in place of its list. Holidays 2026: snow
      falls only in the painted window, the hearth and the six candles burn, and their light on the
      props and the avatar flickers.
      On a window wider than about 1.89:1 (a maximised browser) the Holidays props keep their
      places over the backdrop: the fireplace stays clear of the left curtain, and the props stand
      as far below the top of the window, and as large, as in a taller window of the same width.
      The other looks' props and the camera do not change with the window's shape.
      Customize opens the Backpack modal: the lobby around it keeps the stage's last frame, the
      preview stays the Backpack's purple until the engine reports `avatarPreviewReady`, then shows
      the avatar on its podium, with nothing of the lobby stage or the world in between and nothing
      of the preview outside the modal; closing hands the live stage back. Jump In loads the world
      (the hold is released) and a failed trip returns to the lobby.
- [ ] **Passport avatar** (`bridge-scene/src/domains/passportPreview.tsx`,
      `library/ui/apps/hud/features/profile/PassportAvatar.tsx`): a passport, yours or another
      player's, shows a spinner in its left column, then the live avatar fading in and waving once,
      on the panel's own background with no edge where the column meets the rest of the panel, at
      any window size. A left drag turns it with the rotate cursor in the pointer's place and it
      coasts to a stop; the wheel and a right drag do nothing here (the stage zooms only for the
      purchase dialog's avatar, below). Badges hides it; back on another tab it faces front and does
      not wave again. A click on an equipped emote's tile plays that emote. Nothing under the passport
      shows in the column or takes its clicks: open it over the world's chat, the Backpack, the Shop,
      the lobby and another passport (the Photos tab's people), and close it: what was under it draws
      again. With no engine (`?mock=1`) the column shows the profile's picture at once.
- [ ] **Purchase dialog avatar** (`apps/bevy-explorer/src/play/shell/shop/purchaseAvatar.tsx`,
      `library/ui/apps/hud/features/shop/ShellPurchasePreview.tsx`, on the passport's stage): BUY on
      one wearable or emote in the in-world Shop opens the dialog with a spinner in the avatar's
      window, then the buyer wearing the item, on the dialog's own colour, with no edge at the
      window's rounded corners; a cart or a NAME shows no window. "Drag to rotate · Scroll to zoom"
      sits at the avatar's feet until the first drag or wheel. A left drag turns the avatar (a press
      on the hint too) and the wheel zooms toward the pointer, both only inside the window; outside
      it the dialog scrolls as before. An emote plays at once, with STOP (then PLAY) at the window's
      foot and the hint just above it, each on its own rounded see-through pill with the avatar showing
      right around it (no dark box behind either). In a dialog taller than the screen, its scroll area
      cuts the window as it cuts the card: only the part in view is opened and painted (the pills
      too), with a straight edge where it is cut, its own corners still round, and the avatar still
      framed in the whole window. Past that edge the window is the scrim's: STOP shows no hover and no
      hand there, and a fresh press there, or one on STOP let go there, is not STOP's (a press there
      is outside the card); a drag that started in view keeps turning the avatar past the edge.
      A passport opened over the dialog takes the avatar and the window
      closes, empty; once the passport closes the avatar is drawn anew at the whole body and the
      wheel starts over. A passport open under the dialog shows its picture until the dialog closes,
      then gets its avatar back, its spinner up until the engine draws it anew. STOP / PLAY shows a
      ring inside its own box when Tab reaches it; with the keyboard on it when the avatar goes (a
      passport takes the stage), the focus moves to CANCEL, where Tab and Escape keep working, and STOP
      back does not take it. An avatar that can't be drawn, or no answer from
      the engine within 15 seconds (the app's deadline; the shell gives up after 20 if the app itself
      never answers, its frame reloaded), leaves the window closed and empty; the purchase still
      works. Covered by `apps/bevy-explorer/src/play/test/purchaseAvatar.test.tsx` and
      `apps/bevy-explorer/src/play/test/browser/purchaseAvatar.browser.test.ts` (the cut, the scroll
      cut, real presses, drags, the wheel, STOP's focus ring, Enter and its focus handed to CANCEL in Chrome), and by `library/ui/apps/hud/test/hosted/shellPurchasePreview.test.tsx`
      and `passportAvatar.test.tsx` (the stage shared with the passport). No visual baseline: the dialog
      is drawn by the `/play` shell, not by `?mock=1`; the browser test checks its paint instead (what is
      under the window shows at the corners of STOP's and the hint's boxes, at HUD scales 1 and 0.75).
- [ ] **Minimap Camera style** (`bridge-scene/src/domains/minimap.tsx`, map region): picking Camera in
      Minimap settings, expanding the minimap in that style and entering a World each show the map
      square black until the engine reports `minimapReady`, then the top-down view, with nothing of
      the player's own view in the square in between. Switching back to Satellite or Parcel atlas
      shows the tiles at once.
- [ ] **Lobby page** (`features/lobby`): the widgets sit on the four corner grids as the stored layout
      says; edit mode (the pencil) frames them, drags them with the others making room, lists the
      ones off the grids in Customize Lobby, and Save keeps the layout across a reload while Cancel,
      Back and Escape drop the changes. From the startup lobby, Map, Places, Events and Go to pick
      where the world starts. VIEW ALL opens Places, Events, Communities and Gallery compact in the
      lobby's section modal: Communities four cards a row, Gallery five columns of 292x219, and a
      photo opened there covers the whole screen, its Jump In closing the photo and the modal. The
      profile menu's Settings opens there too: the full page's tabs and fields under its own header,
      on the tab last picked in either.
      A place card opens its detail: Set as Home presses at once and the landing card follows; a
      Genesis City place offers start navigation, which turns to exit navigation, and the route
      shows on the map once in the world; a World offers no navigation.
- [ ] **Places grid actions**: in Discover → Places, hover a public place or tab to its title. Verify that the title opens details and Jump In travels directly from the card. With a signed-in account, toggle Like, Dislike and Favorite and check the pressed states. Open Share and, where available, use Set as Home and check the Lobby landing card.
- [ ] **World entry from the grid**: with an invited account, Jump In opens the World. With an uninvited account, the same restricted card displays Invited only. For a password-protected World, Enter Password opens the prompt and cancelling keeps the grid open. In the destination picker, selecting a card chooses the destination without showing the voting controls.
- [ ] **Sign-in stage** (`avatarPreview.tsx`, signin region): a new account's look and name screens
      show its avatar on the golden podium at the right, over the sign-in background (vignette and
      drifting logo pattern) drawn by the engine across the whole screen. The page's background fades
      out only once the engine reports `signinStageReady`, and comes back at once on Back. Picking a
      look or body type changes the avatar in place. Check a 16:9 window and a much wider or taller one.
      Mock has no engine, so the page's background stays.
- [ ] **Shop NAMEs framing** (`avatarPreview.tsx`, `previewView.ts`): on the Shop's NAMEs pages the
      avatar is drawn smaller and lower than on the catalogue pages, with room over its head for the
      nametag, as the design's NAMEs frames draw it. Switching between a catalogue page and NAMEs eases
      the camera from one framing to the other; resizing the window midway neither snaps nor restarts
      it. Closing the Shop gives the Backpack its own framing back. Mock has no engine, so nothing moves.
- [ ] **Shop NAMEs nametag** (`avatarPreview.tsx`, the engine's `SetAvatarShapeNametag` and nametag
      shader): on the Shop's NAMEs pages the Explorer's own nametag stands over the avatar's head
      and what it wears, at the design's size: the typed NAME (claimed, its badge), or the silver
      "YourName" while nothing is typed; on RESALE NAME the player's own name until a NAME is
      picked, then the picked NAME (claimed), back to their own once its panel closes or the tab,
      page or section changes. A picked NAME the registrar wouldn't take as listed (other than 2-15
      letters or digits, or padded) keeps the player's own name. Put on a tall hat:
      the tag rises over it. Turn the avatar, zoom and resize the window: the tag stays over the
      head, the same size on screen. Leaving NAMEs, or closing the Shop, takes it away. It never
      shows in the world view. Mock has no engine, so there is no tag.
- [ ] **Shop Lands without the avatar** (`avatarPreview.tsx`, the Shop's `EngineViewport`): with the
      Marketplace's rollout on and a self-custody wallet, the Shop's Lands page draws no avatar and
      no cutout in the backdrop, and its LAND grid takes the avatar's column. Going back to Wearables
      or Emotes brings the avatar back at the catalogue's framing, and to NAMEs at the NAMEs framing,
      not the Backpack's, also after a round trip through the lobby. Mock has no engine, so there is
      no avatar either way.
- [ ] **Full-screen view entrance** (`features/menu/MainMenuShell`): opening Map, Backpack or any other
      menu page from the world darkens the world to black, then reveals the page, in 0.2 s; the
      Backpack's engine-drawn avatar appears only after the black frame. Switching between menu pages
      plays no black frame, nor does a first open of Create from another page when its code loads
      within 0.2 s; a menu closed and reopened within 0.2 s appears with no entrance. With reduced motion
      on, the page fades in without it.

---

## 5. Pre-merge review checklist

Run through this on every diff (it encodes `AGENTS.md`):

- [ ] **Design system** — no new hardcoded brand/status hex, `rgba()`, radius, or type size in a
      component (`grep` your diff for `#` and `rgba(`); each must be a `tokens.css` var or justified.
      No bespoke `<button>`/control where a `@hud/design` primitive exists.
- [ ] **No dead code** — no unused exports/CSS classes/imports; no commented-out blocks; comments are
      sparse and explain *why*, not *what*.
- [ ] **Structure** — one concern per file; reuse a primitive or *create* one rather than inlining a
      recurring pattern; bridge logic in one `domains/*` file.
- [ ] **Perf** — catalyst fetches cached (per address); per-frame engine systems are change-gated /
      throttled, not doing work every frame for free.
- [ ] **Tests** — tier 1 still green; **a new/changed domain has a tier-1.5 baseline**; world-space
      changes ran the §4 checklist.
- [ ] **Both projects typecheck** (`pnpm run typecheck` + `cd bridge-scene && pnpm run build`), and the
      bridge scene lints clean (`pnpm run lint` there).
- [ ] **No secrets / `.env` or working reports** staged; review the staged paths under the
      repository-root `AGENTS.md` rules. Use an imperative commit subject without AI attribution.

- [ ] **Input routing** — follows the §7 contracts (no hand-rolled Escape/hotkey handlers).
- [ ] **No native popups** — no `<select>`, no `<input type="date|time|color">`, no
      `alert`/`confirm`/`prompt`. On native the HUD is rendered offscreen and CEF paints popup
      widgets as a separate surface the engine never composites (`update_hud_texture` takes whatever
      paint arrives), so opening one replaces the whole HUD with the widget's bitmap. Use `Select`,
      `ColorPicker` and `showConfirm`/`showDialog` from `@hud/design`, and `DateField` from
      `@dcl/one-ui`.

---

## 6. Adding a domain

1. Build it (token-driven, reusing `@hud/design` primitives).
2. Add the mock data in `library/explorer-core/engine/mockBridge.ts` so `?mock=1` renders it richly.
3. Add a tier-1 test for its API contract + clicks beside the shared code: `library/explorer-core/test/`
   for core code, `library/ui/apps/hud/test/hosted/` for UI and session code (`src/test/` only for this
   host's own files).
4. Add a screenshot to `e2e/visual.spec.ts` and run `pnpm run test:visual:update`.
5. If it's world-space (engine-drawn), add a line to the §4 checklist instead of a screenshot.
6. List its expectations here.

---

## 7. Input routing contracts

The ENGINE resolves input to actions; the HUD reacts to the action stream and declares its
focus back (`uiFocus`). Keep it that way — the AZERTY bug and the CEF double-fire both came
from HUD-side key matching. The rules:

- **Never add a DOM hotkey or Escape handler.** Panel/menu keys arrive as `systemAction`
  messages (dispatcher in `useEngineSession`); add a `case` there. Cancel/close behaviour
  for leaf UI (a lightbox, an open dropdown) = register on the **cancel-layer stack**
  (`library/explorer-core/lib/cancelLayers.ts`) while open — the dispatcher peels popup → layer → panels, one
  per press, keyboard and gamepad alike. One exception, owned by the session: the cancel key on
  a focused slider (stated in `library/ui/apps/hud/lib/bindingLabels.ts`). Do not add another.
- **The only DOM key handling allowed is inside a focused text field** (chat, map search),
  where the engine deliberately resolves nothing (`UiText`). There: match with
  `isCancelKey`, and `stopPropagation()` anything you consumed so the blur rule doesn't
  also fire on the same press. The blur rule's one addition is the slider exception above.
- **One exception: moving the focus inside an open menu** (`role="menu"`, the shared
  `ContextMenu` and its `Submenu`, `AnchoredMenu` and the chat's `useAnchoredMenu`). Up and Down,
  Home and End move between rows, Right opens a row's list or page and Left closes it, Space and
  Enter toggle a switch row, and Tab closes the menu from its button. These are focus moves inside
  a widget, not hotkeys: they match layout-independent `event.key` names (never a letter, so no
  AZERTY case), resolve no action (nothing the system-action stream also delivers, so no double
  fire), and every key the menu takes stops propagating, its keyup included, so the web engine page
  forwards neither half to the canvas (`boot.js`). Escape is still the engine's Cancel on the
  cancel-layer stack. On native, the engine reads every key itself and CEF also forwards it to
  the page (`crates/cef_offscreen/src/keyboard.rs` and `src/core/browser_process/browsers/keyboard.rs`), so propagation withholds nothing there: an arrow in a
  menu the HUD does not declare as `ui` focus (the chat's) also reaches the camera bindings, as an
  arrow in the HUD's other arrow-key widgets (`lib/arrowKeys.ts`: the lobby's profile menu, radio
  groups) already does; it still resolves no HUD action twice. Menu code adds no
  other key, and a host with cancel layers never handles Escape in the DOM.
- **A pointer press keeps no focus; a keyboard press keeps it** (`library/ui/apps/hud/lib/pressedWith.ts`).
  The HUD sits over the game, so the key after a click is the game's: a tab, a menu button or a
  switch row the pointer pressed lets the focus go (`releasePointerFocus`), or Chrome would ring it
  and Space or Enter would press it again. A keyboard press, or a screen reader's (a click with no
  click count, `detail` 0), keeps the focus and moves it into what it opens: a menu's first row,
  which gives it back to its button when the menu closes with the focus inside. Tell the two apart
  with `pressedWith`, never a `detail` check of your own. A new tab, menu or popover follows this
  rule: the HUD's `Tabs`, `KebabMenu` and `ContextMenu` (with its `Submenu` and switch rows) already
  do, as do the Gallery's and the passport's photo options (§ Gallery) and the map's Share menu
  (§ Map), which take the focus only when the keyboard opened them. A focus that falls to the page
  this way inside a popup is still the popup's: Tab from there enters the top popup
  (`lib/useFocusTrap.ts`).
- **What counts as a text field is one rule in two places**: `isEditableTarget` (the HUD's
  `text` focus, stated in `library/ui/apps/hud/lib/bindingLabels.ts`) and the engine page's key
  forwarding (`isTextField` in `../deploy/web/engine/boot.js`). A slider (a range input) keeps
  its keys like one, so its arrows, Home, End and Page keys never move the avatar; it types
  nothing, so its cancel key closes the top layer on the first press (the exception above).
  A checkbox (every switch) or a radio is not one: Escape and movement still reach the engine
  from it, and Space and Enter press it. Change both together;
  `src/test/bootKeyForwarding.test.ts` fails when they disagree.
- **A new panel/popup/overlay must be visible to `uiFocus`** — panels via the session's
  `anyPanelOpen`, dialogs via the popup stack (`openPopup`), full-screen input freezes via
  `inputLock`. If the engine can't see that your surface is active, scenes keep receiving
  input behind it.
- **The scene editor stands the HUD down through `session.editor.setMode`** (Create or `?editor`,
  `library/ui/apps/hud/features/editorHost`): in `edit` the dispatcher acts on `Cancel` only and App unmounts the
  sidebar, minimap, chat and pointer; `play` adds the reticle and the emote wheel. Not through
  `inputLock`: that declares `ui` focus, which would take the viewport's input from the editor's
  own scene. A new hotkey or persistent surface must respect the mode (`hudActsOn`).
- **Scrollable HUD content** just needs real `overflow: auto` — hover detection, the
  engine-side reservation and gamepad scrolling all key off that.
- Key **labels** come from `bindingLabels` (`keyHintFor`/`labelForInput`), never hardcoded
  letters — they follow the user's rebinds and keyboard layout.

## Scene ban

A scene or world that refuses the signed-in player as banned leaves its parcel empty and turns
nearby voice off. The engine says which ban refuses the scene the player stands in
(`bridge-scene/src/domains/sceneBan.ts`); a platform ban is not one and keeps its own notice.
Expectations:

- **Stream**: the engine's `sceneBan` message (`getSceneBanStream`), sent on subscribe and on every
  change, with `scope` `scene`, `world` or null. The bridge sends the last one again on `hello`.
- **Minimap**: the header shows an image named `Banned from this scene` (or `world`) while the
  scope is set, beside the `Scene restrictions` image when the scene also turns something off. Its
  tooltip is the notice below. A scene that only turns nearby voice off shows no ban mark.
- **Notice**: once the world shows, a toast says why for 10 s, whether or not the minimap is
  shown: each time the mark appears, not again while it stands (scenes loading nearby raise the
  loader). An admission, a move to another scene or a sign-out takes the mark and the notice
  down.
- Tests: `library/ui/apps/hud/test/hosted/sceneBan.test.tsx`,
  `library/ui/apps/hud/test/hosted/minimap.render.test.tsx`, `src/test/bridgeSceneBan.test.ts`.

## Portables

A portable experience runs beside the scene the player stands in: a smart wearable's scene
while it is worn, or a portable another scene spawned. The engine decides and lists them; the HUD
shows them and stops or restarts them (`bridge-scene/src/domains/portables.ts`). Expectations:

- **List**: the engine's `portables` message (`getPortablesStream`), sent on subscribe and on every
  change, never the HUD's own scene or a startup portable. No polling and no prompt of its own: a
  portable's permissions are asked on use through the scene permission dialog.
- **Rail**: the `Portable experiences` button shows while the list is non-empty; its tooltip reads
  `N running`, plus `, M paused in this scene` while the scene the player stands in disables
  portable experiences. Its popover lists one row per portable: name, kind (`Smart wearable` /
  `Portable experience`) and state (`Loading`, `Running`, `Failed: <reason>`, `Paused in this
  scene`, `Stopped`). `Stop <name>` on every row with a scene hash runs the console's
  `/stop_portable <hash>`; a stopped smart wearable (still worn) shows `Restart <name>` instead,
  `/smart_wearable restart <urn>`. The HUD's own command replies stay out of chat; a failed one is
  toasted.
- **Toasts**: entering running, paused, stopped or failed is toasted, from the list the player
  arrived with (no burst at login).
- Mock: `?mock=1&mockportables=1`. Tests: `library/ui/apps/hud/test/portables.test.tsx`.

## Reactions

A situational reaction is an emoji the player picks from the chat's Reactions button. The engine
shows it over their avatar and tells the players around them (`crates/avatar/src/reaction`); the
HUD offers the pick and shows each reaction the engine plays on screen
(`bridge-scene/src/domains/reactions.ts`). Expectations:

- **Button**: the heart in the chat's strip, named `Reactions`, pressed while its bar is open. It
  shows while the chat is open and not showing the nearby list, in every conversation, a blocked
  DM included. It types nothing into the message.
- **Bar**: the bar a message's React button opens (the fixed emoji, up to three recent ones, `+`
  for the full picker), named `Reactions`, over the button. A pick sends `sendReaction` and the
  bar stays for the next. The bar's picks leave the recent emoji alone; the full picker's become
  recent, and the picker stays open too. A press outside, the button again, another conversation,
  the nearby list, or the chat closing or giving way to a panel closes it; Cancel closes the
  picker, then the bar. It and a message's bar are never both open.
- **Chat Reactions switch**: in the bar, bound to the engine's `Chat Reactions` setting (off until
  the player turns it on; the Settings page lists it too). Absent on an engine with no such
  setting.
- **On screen**: while the setting is on the engine passes each reaction it plays (`reaction`),
  the player's own included, and each rises from beside the button for about two seconds
  (`features/chat/ReactionLane.tsx`, its numbers in `reactionMotion.ts`). It starts at the same
  place while the chat is collapsed and the button is not drawn, at every HUD scale. At most 30
  fly at once; more are not shown. The lane is part of the chat: while the chat gives way to a
  panel (Friends) or the HUD is hidden (a full-screen page, the camera, the scene editor, Hide
  UI) none is shown, the ones in flight go with it and none is shown later. A panel opened over
  the chat (Notifications) is over its reactions too. An emoji the wire has no index for (a
  flag) plays nowhere, so the HUD shows none of its own accord. With reduced motion a reaction
  fades in place.
- Mock: `?mock=1&mockreactions=1` (the setting on and the nearby players reacting). Tests:
  `library/ui/apps/hud/test/hosted/chatReactions.test.tsx`, `chatReactions.clicks.test.tsx` and
  `chatReactionLane.test.tsx`, `library/ui/apps/hud/features/chat/reactionMotion.test.ts`,
  `src/test/bridgeReactions.test.ts`.
- No visual baseline yet: the bar (its row of emoji and the `Chat Reactions` row under it) needs
  a capture of the open chat with the bar up. The lane has none to take: it is motion only, the
  harness stops animations at capture, and a flight that is over draws nothing. Where a reaction
  starts and its scale are tier-1 (`chatReactionLane.test.tsx`); its look is checked by eye in
  the mock above.

## Analytics

The page reports the screens and clicks mobile does, with mobile's names and property shapes
(`lib/analytics.ts`). Nothing is sent from the page: each event is stamped when it happens, waits
in prefs (`PREF.analyticsQueue`, newest 200) and goes to the engine's `/track` console command once
the engine is up (`EngineDriver.launch` attaches the console); a send the console rejected is kept
for the next one. The engine batches the Segment posts, with its own events, and adds the common fields
as it does for those (`crates/analytics/README.md`), including `campaign_anon_user_id`, the
landing page's Segment anonymous id that the shell reads from the `ajs_anonymous_id` cookie and
hands the app as `anon_user_id` (`shell/main.ts`). The session id goes to the engine at launch (`EngineDriver.launch`), and the
return from the sign-in redirect continues it (the shell keeps it in sessionStorage and hands it
back as `analyticsSession`). Expectations:

- **Boot** (`bootAnalytics`, `main.tsx`): `App Opened` then `Screen Viewed` START, except on the
  return from the sign-in redirect. Between them, when the link carries a campaign (`utm_*`,
  `gad_*`, ad click ids; GA's cross-domain `_gl` alone does not count), `Install Attribution` in
  mobile's install-referrer shape, told apart from mobile's by `platform` `web` and
  `attribution_source` `url` (one per page load with a campaign, not per install): `referrer` the
  raw campaign params, the `utm_*`, `gclid`, `gbraid` and `wbraid` columns, and `page_session_id`,
  this load's session (mobile's column). Every page event carries `session_id`, the session of the
  load that created it: the queue outlives a load that bounces before the engine is up, and the
  engine keeps the page's value over its own, and drops an event held over 36 h by its own time
  (`crates/analytics/README.md`).
- **Sign-in link** (`authLoginUrl`): the entry's `utm_*` params ride along, so the auth site's
  own Segment calls carry the campaign and tie it to the address it signs in. Once read, the
  shell and the app take the attribution params (`utm_*`, `gad_*`, ad click ids such as `gclid`,
  the landing page's anonymous id) off the address bar (`dropAttributionParams`), so a copied link
  or a reload does not attribute again; the Google tag gets them from what the shell kept at load.
- **Sign-in** (`useEngineSession`): with no session the first screen (`features/startup`) is
  ACCOUNT_HOME, its PLAY AS GUEST a PLAY_GUEST click and LOGIN
  OR SIGNUP a SIGN_IN click; the guest account is created only on that click. After any sign-in,
  Verifying shows until the account's welcome answer (an existing account's terms are accepted for
  it); a new account (AVATAR_NAMING) picks a starting look and a name, deploys on JUMP IN and goes
  straight in, AUTH_DEPLOY_SUCCESS. LOGIN OR SIGNUP opens the methods screen: Google,
  MetaMask and More options leave for the sign-in page with `?loginMethod=` (SIGN_IN, AUTH_BROWSER_OPEN
  {method}). Where the shell's origin has no sign-in page (its `/auth/login` answers 404: a build
  on the package CDN, as a pull request's preview is; Decentraland's own sites are not asked), the
  shell signs in with the browser wallet on its own page instead
  (`@explorer-core/shell/walletLogin`): MetaMask and Coinbase ask that extension, and no other
  wallet in its place, to sign a new key for a day. The shell checks the signature is the connected
  account's, keeps the identity in `sessionStorage` (that origin's `localStorage` is read by every
  page it serves) and loads the page again as a return from sign-in, so the sign-in holds for that
  tab and no other. There SIGN_IN and AUTH_BROWSER_OPEN {method} mark the request though no browser
  opens. The other methods, the email code's hand-over to the sign-in page, a wallet that is not
  there, a declined or failed request and one the wallet leaves unanswered for 3 minutes leave the
  methods screen up with a toast saying which, AUTH_ERROR {error: `wallet sign-in: <code>`}. An
  email code is sent and checked in the HUD (the web shell or the bridge scene makes
  the thirdweb calls) and its account signs in as fully_registered. COMEBACK (after a failed stored
  sign-in), ACCOUNT_GUEST_CREATE, AUTH_BROWSER_OPEN, AUTH_SUCCESS {login_type}, AUTH_ERROR
  {error}. `Guest Wallet Creation` wraps the
  thirdweb guest step (`features/auth/guestWalletEvent.ts`). A stored sign-in with a day or less
  left is forgotten at startup (`getStoredLogin`), so the player gets the first screen and the auth
  site asks for a new sign-in; a run already going keeps its sign-in until it expires. Verify that
  fresh and cached sign-ins take their respective Unity analytics paths once per welcome answer,
  and that Explorer OTP events carry no email, verification code or authentication proof. A code
  Thirdweb accepts counts as verified when wallet signing falls back to the browser. The browser
  continues the same login request, and login success waits for engine acceptance.
- **Welcome / lobby**: WELCOME or AVATAR_NAMING, AUTH_DEPLOY_SUCCESS; click LETS_GO (JUMP IN on the
  name screen); LOBBY, PLACES_PICKER; clicks JUMP_IN {kind, place_id|event_id}, CUSTOMIZE,
  NOTIFICATIONS, SHOP, CLOSE (`LobbyHome.tsx`). The lobby's own events, named as the Unity explorer
  reports them so both clients' lobby data reads alike (`features/lobby/lobbyAnalytics.ts`):
  `lobby_opened` and `lobby_closed` {source,
  is_startup, duration_sec}; `event_card_clicked` and `event_jumped_in` {event_id,
  event_name, event_coords, highlighted, from_section}; `jump_to_friend_clicked` {receiver_id,
  friend_position}; `places_section_opened`, `events_section_opened`. The SHOP click counts both the
  external store and the in-world Shop. `shop_section_opened` with `source=lobby` counts only
  the in-world panel opening from the lobby.
- **Places analytics** covers the lobby rails and the full and compact Places browser.
  `place_card_clicked` and `place_jumped_in` carry `place_id`, `place_name`, `place_coords`,
  `highlighted`, `source`, `from_section` and `is_startup`. The lobby's recent visits rail uses
  `from_section='recent'`, and the compact Places Recent pill uses `from_section='places_recent'`.
  The full Places page uses `source='explore'`.
- **Loading**: the engine's, not the page's. LOADING_START {position, realm, when}, LOADING_END
  {position, status} and LOADING_TIMEOUT after 90 s follow its own loading screen
  (`crates/analytics/src/loading.rs`), the one `sceneLoading` mirrors here.
- **Social**: Friend Request, Friend Accept, Unfriend, Block User on the action. The corresponding
  snake-case friend and block events report confirmed operations once per local request and omit
  the target wallet.
- **Nearby voice**: `nearby_voice_user_mute` {wallet_id, is_muted} on the profile menu's Hush or
  Hear; not for the mutes read from the saved list, nor for a Hush or Hear the list already has.
- **Ban notifications**: clicking a ban warning in the panel or toast opens Support and emits
  `open_support` once. Rechecking an active ban or reading a restored-access notice emits none.
- **In world**: the engine's First Move In World (an `analytics` message over the bridge, which
  relays the engine's own Segment events by name; a metre walked since logging in), once per page load, with the terms accepted (the welcome
  flow's answer, or the engine's persisted config), posts `bevy-shell:in-world` {login_type,
  session_id} to the shell, the one message that leaves the page for anyone but the engine. On decentraland.org
  only, never for a `preview=true` page, once per tab session, the shell then loads the Google
  tag for the Explorer GA4 stream and sends `bevy_first_move_in_world`, the Google Ads conversion,
  with the user property `login_type` `guest` or `web3`, the event param `dcl_session_id` (the
  Segment session), and as its page the url the tab arrived
  with, keeping only its `utm_*` and ad click ids (`shell/googleTag.ts`). Nothing of Google's loads before that moment.
  Once gtag.js is up the shell posts GA4's ids back (`bevy-shell:google-tag` {client_id, session_id}),
  and the app sends them as `Google Tag Linked` {ga_client_id, ga_session_id (null when GA4 gives
  none)}: the GA4 export's `user_pseudo_id` / `ga_session_id` on the Segment session, taken at the
  conversion (`shell/googleTag.ts` `onInWorld`, `listenForGoogleTag` over `lib/shell.ts`
  `onShellMessage`).
- The page marks events restored from its saved queue with `restored: true`, including after a
  sign-in redirect that keeps the engine session. Those events omit the dcl.dev deployment label.
- Tests: `library/explorer-core/test/analytics.test.ts` (stamping, the handoff, restored events,
  the rejected send, `Google Tag Linked`),
  `library/explorer-core/test/analytics.boot.test.ts` (the boot events, `Install Attribution`),
  `library/ui/apps/hud/test/hosted/analytics.session.test.tsx` (the sequences above), `engineDriver.test.ts` (the session
  id at launch), `entryParams.test.ts` (campaign params).

## Photo mode

The camera reel's in-world camera (`features/photoMode`, bridge `domains/photoMode.ts`). The engine
owns the camera, the capture and the upload and reports them on the `photoMode` stream; the HUD
owns the mode as a surface. Expectations:

- **Opening and closing** go through the session: the `PhotoMode` key (a `systemAction`, so the
  dispatcher's popup, editor and lobby gates apply), the rail's Camera button and the overlay's
  Close and Gallery send `setPhotoMode` with its source (`shortcut` or `button`, the engine's
  analytics). The gallery key and button close photo mode on the way to the gallery; Escape is the
  overlay's cancel layer. Opening closes every page and panel.
- **Focus**: photo mode is part of `uiFocus`, so scenes get no input while it is on and the engine
  reads only the camera's own keys above that. A popup opening on top of it closes it; a scene
  permission prompt waits until it ends (`App.tsx`).
- **The overlay** replaces the chrome (no rail, minimap or chat): the frame at 0.87 of the tighter
  screen dimension in 16:9, the thirds grid, Gallery / Shoot / camera controls under it, the camera
  controls panel whose keys follow the bindings (scene movement actions included), and the
  storage-full notice in Shoot's place. Shoot is disabled while a photo is in flight, the storage
  is unknown or the capture effect plays; a capture plays the flash once per event seq and the
  photo flies into the Gallery button.
- Tests: `library/ui/apps/hud/test/hosted/photoMode.test.tsx` (the session contract above), `library/ui/apps/hud/test/hosted/photoModeOverlay.test.tsx`
  (the overlay's buttons, bindings, notice and effect); the e2e camera scenarios
  (`apps/bevy-explorer/e2e/specs/camera.test.ts`) drive the real engine.

## Scene item purchase

A scene's request to open the purchase confirmation for one item (`openExplorerUi` with
`EU_ITEM_PURCHASE`; bridge `domains/itemPurchase.ts`, `features/itemPurchase`). The engine applies
the gates and parses the item; the HUD draws nothing of its own. Expectations:

- **Answered on receipt.** The engine holds the scene's call, and every other scene's request,
  until the HUD says `accepted` or `unavailable`, with no deadline. The session answers in its
  message handler (`useEngineSession.ts`), never after a read, a render or an effect.
- **A page that connects settles the request in flight** (`domains/itemPurchase.ts`): the bridge
  sends a request no page answered again on `hello`, and reports one a previous page accepted
  `dismissed`. The session answers a repeated request id once.
- **Availability is the host's.** A host that can buy passes `purchaseSceneItem` to `HudApp`
  (`/play` in the web shell, with the in-world Shop on), which hands it to the session; without
  it every request is `unavailable`. This host passes none.
- **One outcome.** An accepted request is reported once more: `purchased`, `dismissed` or
  `failed`. A request with no item is `accepted` then `failed` with nothing opened. A purchase
  that rejects, or throws before returning a promise, is `failed`.
- **The confirmation is the shell's** purchase dialog, over the HUD frame; there is no HUD page,
  popup or screenshot for this domain.
- Tests: `library/ui/apps/hud/test/hosted/itemPurchase.test.tsx` (the session contract and the
  answers above); `src/test/bridgeItemPurchase.test.ts` (the relay and what `hello` settles); `apps/bevy-explorer/src/play/test/scenePurchase.test.ts` (what the shell is asked and how
  its operation's states map to the outcome); the engine's gates and request lifecycle in
  `crates/restricted_actions/src/item_purchase.rs`.

## Scene-opened Shop

A scene's request to open the Shop on a section (`openExplorerUi` with `EU_SHOP` or
`EU_SHOP_NAMES`; bridge `domains/shopRequest.ts`, the session's `shopRequest` case). The engine
applies the gates. Expectations:

- **The Shop is a reported menu page.** `uiFocus`'s `menu` is `'Shop'` while it is open, opened by
  a scene or by hand: the engine answers `OPENED`, `WAS_ALREADY_OPEN` and the `opened` / `closed`
  events from it, as for the pages a key toggles.
- **Decided on the next render, with nothing awaited.** The session keeps the request as received
  and decides it in a layout effect, so the decision sees every panel opened before it, one a key
  press opened in the same tick included, and no later event comes between. It opens the Shop
  outright (`showShop`), never as a toggle: `unavailable` where the host has no in-world Shop
  (`IN_WORLD_SHOP`; this host) or the scene editor holds the HUD, `busy` where a panel key would be
  dropped (not in the world, input locked, a popup, photo mode, a text field holding the focus) or
  a panel is up. A request never closes a panel. A repeated request id is decided once. The engine
  waits two seconds, so the decision takes no read or timer.
- **The section travels with the Shop's state** (`session.shop.request`) and is cleared when the
  Shop closes. The Shop takes it while rendering, so its first frame is that section (`overview`
  is its home, `names` its Names section), and the player moves freely afterwards.
- **An engine that predates the stream is told no page is open** while the Shop is
  (`menuTheEngineKnows` in `domains/shopRequest.ts`, which the uiFocus relay calls): it would fail
  on the page name.
- **Mock:** `?mock=1&mockshop=names` (or `=overview`) raises a request three seconds in. The Shop
  opens on the section where the host has the in-world Shop; this host refuses it.
- Tests: `library/ui/apps/hud/test/hosted/shopRequest.test.tsx` (the session contract);
  `src/test/bridgeShopRequest.test.ts` (the relay and the `uiFocus` guard);
  `apps/bevy-explorer/src/play/test/inWorldShopNames.test.tsx` (the Shop opening on the section); the
  engine's gates and verdicts in `crates/restricted_actions/src/explorer_ui.rs`.

## Passport-opened Shop

The passport's VIEW (an equipped item's, a creation's) opens the in-world Shop on that item
(`session.shop.openItem`, offered only where the host has the in-world Shop and the scene editor does not hold the
HUD); its BUY opens the purchase dialog over the passport (`session.shop.buyItem`), and the Shop on the item only
where that dialog won't open. Expectations:

- **BUY or VIEW by sale state.** An item on primary sale shows its Credits price (when it has one) under its rarity,
  and on hover or keyboard focus BUY and a square link to its web page take their place inside the card; any other
  listed item shows VIEW there. A creation's state comes with the catalogue row; the equipped items' comes from one
  catalogue request for the listed urns (`fetchCatalogItemsByUrn`), and while it loads or when it fails every card
  stays on VIEW. An item with no listing has no action and does not answer the pointer.

- **The item travels with the Shop's state** (`session.shop.item`, a new object per ask, so the same item asked again
  is a new ask) and is cleared when the Shop closes. `openItem` opens the Shop outright (`showShop`), never as a toggle.
- **The passport goes first.** Unsaved profile edits ask "Discard changes?" before the Shop opens; Keep editing opens
  nothing.
- **BUY buys over the passport**, which stays until the purchase's Go to backpack (asked first with unsaved edits,
  as the Shop is), and the Backpack opens. Another purchase holding the dialog opens nothing. An earlier purchase
  holding the item (alone, or as one of a cart's lines) and still settling opens nothing new: the shell shows its
  dialog again over the passport, and the passport follows the operation the shell answered with, so its Go to
  backpack goes where BUY's would, while the Shop's page, if mounted, still lets go of what the cart bought. A
  checkout of several parts says Go to backpack once, on its last part, naming all its parts: the passport takes it
  whichever part holds the item, with the Shop open or not. The host refusing the purchase opens the Shop on the item, as VIEW does,
  unless the passport closed or another popup opened over it while the shell answered. A purchase started again from
  the dialog (TRY AGAIN, a changed price) is followed on to its Go to backpack; one cancelled or failed, or a passport
  closed, is no longer followed, and its Go to backpack, if any, is the Shop's. A TRY AGAIN the browser can't start
  (its locks refuse the fresh purchase) says it can't run here, with only CLOSE, and the next BUY opens as usual.
- **Only Polygon collection items** (`inWorldShopItem`: a collections-v2 urn with a 20-byte contract) open in the
  in-world Shop; any other listed item's BUY or VIEW is its web link.
- **The Shop takes it while rendering**, on its catalogue (Wearables, or Emotes for an emote), reads the urn's own
  catalogue row (`fetchCatalogItemByUrn`), and opens its panel tried on: an emote at once, a wearable once the look is
  known, or without the try-on after `ASKED_LOOK_WAIT_MS`. An item it cannot find says so in a toast. The player's own
  choice (a pick, a try-on, an outfit, a section, a typed search) or closing the Shop drops an ask not opened yet.
- Tests: `library/ui/apps/hud/test/hosted/shopRequest.test.tsx` (the session contract);
  `library/ui/apps/hud/test/hosted/passport.container.test.tsx` (the discard confirm, BUY over the passport and its
  fallback); `profile.passport` and `profile.passportCreations` (the tiles' action);
  `apps/bevy-explorer/src/play/test/inWorldShop.test.tsx` ("opened on an item");
  `apps/bevy-explorer/src/play/test/scenePurchase.test.ts` (what BUY opens and follows);
  `apps/bevy-explorer/src/play/test/inWorldShopCart.test.tsx` (a cart purchase BUY showed again, with the Shop
  mounted).

## Preview texture optimization

A scene preview served by `dcl-scene-cli start` reports its background texture import on the
preview socket; the engine relays it (`textureOptimization`, from `getTextureOptimizationStream`,
`bridge-scene/src/domains/textureOptimization.ts`) and the shared HUD's
`library/ui/apps/hud/features/preview/textureOptimizationToast.ts` shows it as one toast per scene, under its own key. Expectations:

- With the project's setting on: `running` updates one busy progress toast in place, with no
  Dismiss (the next update would bring it back), until 60 s pass with no update (the CLI stopped,
  the socket dropped or the player left the realm), when it goes and the scene's progress is
  forgotten; `ready` shows
  the size saved and **Reload** (accessible name "Reload scene to see optimized textures"), which
  posts `reloadScene` with the status's scene id; `failed` says how many textures stay PNG, or that
  the import failed, with Dismiss and no action. With it off, nothing shows.
- A `ready` marked `replay` (the preview server's last status, sent again as the socket connects)
  offers **Reload** only when the HUD showed that scene's progress, since the run ended while the
  socket was down. Otherwise it leaves the toast as it is: the scene was loaded from those files.
- `?mock=1&textures=1` plays a run and the Reload offer.
- Tests: `library/ui/apps/hud/test/textureOptimization.test.tsx` (the Toast primitive's keyed, persistent and action
  toasts; each state; the replay rule; the stale progress timeout; one toast per scene; Reload
  through the session),
  `src/test/bridgeTextureOptimization.test.ts` (the relay).

## Auto Graphics message

When Auto Graphics starts lowering graphics for the session, and when it stops, the engine relays what it lowered
(`autoGraphics`, from `getAutoGraphicsStream`, `bridge-scene/src/domains/autoGraphics.ts`) and the shared
HUD's `library/ui/apps/hud/features/autoGraphics/autoGraphicsToast.tsx` shows it as one toast under the key
`autoGraphics`. Expectations:

- The toast names "Graphics lowered to keep things smooth", what changed ("Shadows off · Resolution 70% ·
  Bloom off": only the parts that apply) and that the saved settings did not change. It has a Dismiss and a
  **Settings** button (accessible name "Open graphics settings") and goes after 15 s; a later message
  replaces it in place.
- While the engine is still lowering (`lowering`), the toast says "Lowering graphics to keep things
  smooth…" with the same reassurance and buttons and no list of what changed; the message that follows
  when it stops replaces it and names what changed.
- It shows only while the session is in the world and the HUD's chrome is up (no menu page, editor, photo mode,
  hidden HUD or popup over the HUD, and not the embedded mode). A message arriving at any other time is dropped, not held, and the
  toast goes when the chrome goes.
- **Settings** opens the Settings page on the Performance tab, where Auto Graphics lives, not on the tab last
  used. Sign-out clears the pending message.
- `?mock=1&mockautographics=1` raises a sample message 4 s after the mock reports the world shown (drop it with a page open to see the gating).
- Tests: `library/ui/apps/hud/test/hosted/autoGraphicsHud.test.tsx` (the real HUD: shown in the world with the chrome up, dropped before the world or with photo mode, hidden HUD or a page open);
  `library/ui/apps/hud/test/hosted/autoGraphics.test.tsx` (the session's message and `settings.openOn`;
  the toast's content, gating, Settings and Dismiss, expiry and replacement); the relay's
  `src/test/bridgeAutoGraphics.test.ts` (each notice forwarded as the page message; a runtime without the
  stream); the end-to-end `apps/bevy-explorer/e2e/specs/auto-graphics.test.ts`.

Not yet baselined: the Auto Graphics toast (tier-1.5 visual baseline). Its contract is tier-1:
`library/ui/apps/hud/test/hosted/autoGraphics.test.tsx` and `autoGraphicsHud.test.tsx`. The tier-1.5
`panel-settings` baseline also needs refreshing for the mock's new Performance tab (its Auto Graphics row).

## Rewards

A reward's two notifications, on every host. Expectations:

- **`reward_in_progress`** opens the reward popup as it arrives (`features/rewards/RewardPopup.tsx`); its row
  and its toast lead nowhere else.
- **`reward_assignment`** (the reward reached the account): its row in the notifications panel, by click or
  Enter, and its toast open the Backpack on Wearables (`notifications/summary.ts` `rewardTarget`). The toast
  does not open the notifications panel. The Backpack is opened through `features/backpack/backpackOpener.ts`,
  which the app sets once and the gift-received popup's GO TO BACKPACK uses too.
- Tests: `library/ui/apps/hud/test/hosted/notifications.clicks.test.tsx`, `notifications.toast.test.tsx`,
  `rewardPopup*.test.tsx`. `?mock=1` delivers one of each a few seconds after the notifications are first read.

## Gallery (camera reel)

The Gallery page and the passport's Photos tab (`library/ui/apps/hud/features/gallery`, bridge `domains/gallery.ts`).
Expectations:

- **Paging**: a reel is read 100 photos a page, the next page when fewer than 12 loaded photos remain
  past the last one on screen, and paging stops once the reel's total is loaded or the service sends
  a short page (counted before url-less images are dropped) (`useReelList`). Every Gallery open reads
  again from the top. Your own reel goes through the bridge, signed (private photos included), its
  replies matched by `requestId` (`bridgeCall`). The passport reads the PUBLIC reel from the HUD
  itself, unsigned (`publicReels.ts`), since every bridge request is signed; `?mock=1` swaps in the
  mock bridge's reels.
- **Failures**: a failed first page shows an error with RETRY, never the empty reel; a failed later
  page ends the grid with a RETRY row, and paging waits for it instead of asking on every scroll.
- **The header** is a 68px band of 50% black, darker than the other menu pages' band. The storage
  meter is there from the first frame: `Storage -/- photos taken` over an empty bar until the reel
  answers with a limit, then the counts over the shared `ProgressBar` (240x10, named `Storage`, with
  `N of M photos` as its value text). At the limit a warning mark shows right of the bar; the
  pointer on it shows why (the shared HUD `Tooltip`), and the mark is an image named by the same
  sentence. The first read shows the 60px `chase` `Spinner`. An empty reel shows the shared
  `EmptyState` with the picture on the page's centre and the title and the line under it.
- **The grid** (`ReelGrid`) mounts only the rows near the viewport; it reports what is on screen only
  once it has measured it. Gallery: 6 x 306x230 with month headers; passport: 4 columns at 272:201,
  no headers. A thumbnail is disabled until its image has loaded. Each is the shared `Photo` with
  `appearance="hud"`: the photo fills its cell, so photos are 4px apart, and hover, keyboard focus or
  an open menu draw a 4px orange outline over the cell's edge and show the 16x41 options button; keyboard
  focus adds a white ring inside the outline. In
  selection mode a picked tile keeps that outline. The Gallery, full page and compact, fades the
  scroller's top and bottom 50px and draws the shared `ScrollThumb` 8px from the right edge in place
  of the browser's scrollbar (`edgeFade`, `scrollThumb` of the grid's layout); the passport does
  neither.
- **The options menu** (`design/AnchoredMenu` around `ContextMenu`): Set as Public, Share on X, Copy
  Link, Download, Delete, in that order (`reelActions.ts`, `useOwnReelActions.ts`), 186 wide with 20px
  icons. The passport offers
  it only on your own passport, and making a photo private there drops it at once (back in place if
  the write fails). It is portaled with `--ui-scale`, opens below-right of the ⋮ and flips or clamps
  at the screen edges: check it visually near the edges. From the keyboard (Enter or Space on the ⋮,
  or a screen reader's press), the focus moves to Set as Public; Up, Down, Home and End move between
  rows, Space toggles Set as Public, Cancel gives the focus back to the ⋮ and Tab closes the menu and
  moves on from it (§7). A pointer click leaves no focus. On native, Download needs the engine's CEF
  download handler (`crates/cef_offscreen`): it saves to `Downloads` under the home folder and
  reports how each save ended, and the toast waits for that report. That toast shows the folder,
  which opens in the file manager on a click (once per toast); web has no such link. Share on X on native asks the
  bridge scene to open the post in the user's browser (`openExternalUrl`, `https:` only); on web
  it opens a tab.
- **Selecting** (your own Gallery, the full page and the lobby's compact one; never the passport):
  SELECT in the header turns each thumbnail into a checkbox (the whole tile is its target, a photo
  whose thumbnail failed to load can still be picked, and a picked tile keeps the grid's accent
  outline, on a dark plate so it reads on a bright photo); the header then shows the count,
  SELECT ALL, DOWNLOAD, DELETE (both disabled at 0) and CANCEL, and the `Gallery` heading and
  storage meter stay. SELECT ALL reads DESELECT ALL once every photo is picked and none is left to
  load, and then clears the picks. The picks are photo ids, so they survive scrolling and new pages. Escape still closes the page; leaving the Gallery clears the selection.
  SELECT ALL first reads every remaining page (`useReelList.loadAll`); if a page fails nothing is
  selected and the grid's RETRY row shows. Leaving the Gallery (or the lobby's unmounting) during it
  ends the read quietly, with no failure message; it is disabled while a batch runs, and a page
  that holds only photos a batch is deleting waits for the batch rather than being asked again. DELETE asks once (`N photos`), then the photos leave the
  grid and the storage meter at once (`removeMany`) while up to 4 deletes run through the bridge
  (`reelBatch.ts`), with a "Deleting n of N" toast. The batch runs on after the Gallery closes. The
  photos whose delete failed come back where they were, selected, with a toast offering Try again
  (which reruns only those, with no second question; the toast goes when the Gallery closes, and a batch
  that ends after that reports its failures with no Try again); the storage meter shows the lowest
  count the service answered, and, while a batch is out, the reel's total less the photos being
  deleted, also after the Gallery is reopened. DOWNLOAD of one photo is the single download; of 2 or more it reads the full
  images 4 at a time into one store-only zip, `decentraland-photos-YYYY-MM-DD.zip` (`zipStore.ts`,
  no library), each entry ending in an extension (the image's type, else `.jpg`) even when its
  link has none, leaving out photos it cannot read ("n photos downloaded, m skipped") and asking
  first over 300 photos. The zip goes through the same download path as one photo, so on native the CEF
  handler saves it to `Downloads` and the toast names the folder; `download_photo` is sent once
  for each photo in a saved zip. Download and Delete wait while a batch runs. A photo already
  deleted on another device shows as a failed delete until the Gallery is reopened. `?mock=1`
  accepts `mockreel=flaky` (every fifth photo's delete is refused) and `mockphotos=<n>` (the reel's
  size, up to 1000).
- **Notices** (`reelToast`, and the batch's own delete and download notices): each replaced in place.
  While the full Gallery page is open a notice's centre sits on the middle of the header band (104px
  down); while a photo is open, 44px under the top of the photo and on the photo's middle, which is
  240px left of the screen's while the info panel is shown. The surface on top says where
  (`placeReelToasts`, read against the popup order when the notice shows): the lobby's compact Gallery
  and the passport's Photos tab name none, and a passport or a dialog over the Gallery or over an
  opened photo hides the place under it, so those notices join the stack at the top of the screen
  (`ToastOptions.at`, `design/Toast.tsx`). Notices placed on one row stack under its first, 8px apart,
  as the stack at the top does. A notice already up stays where it was shown, and one that changes
  place keeps its element, so it is not announced again.
- **The opened photo's info panel** opens as it was last left, shown or hidden, until the page
  reloads (`photoInfoPanel.ts`).
- Tests: in `library/ui/apps/hud/test/`, `hosted/gallery.test.tsx` (the session calls),
  `hosted/gallery.page.test.tsx` (paging, failures, the menu and its actions, selecting),
  `photoDetail.test.tsx` (the opened photo), `toastHost.test.tsx` (placed notices and their rows),
  `reelActions.test.ts` (whose place a notice takes),
  `profile.passport.test.tsx` (passport photos), `reelGrid.test.tsx` (rows, virtualization, menu
  placement, selection mode), `reelList.test.tsx` (batch removal and Select all), `reelBatch.test.ts`
  (the batch delete and zip download) and `zipStore.test.ts` (the zip writer);
  here, `src/test/bridgeGallery.test.ts` (the bridge's requests and replies).

## Chat menus

The conversation options (⋮ in the chat's title bar: Notification Ping, Auto-Translate, the
conversation's own rows) and the community title menu (`features/chat/ConversationMenu.tsx`), on the
shared `ContextMenu`. The ⋮ stays in the Tab order while the chat is idle: its title bar is
transparent, and focusing it makes the chat active. From the keyboard or a screen reader's press the
focus moves to the first row; Up, Down, Home and End move between rows, Right turns to the
Notification Ping page and Left back, Space toggles Auto-Translate, Cancel gives the focus back to
the ⋮ and Tab closes the menu and moves on from it (§7). A pointer click leaves no focus, and a press
inside a menu never focuses the chat input. Tests: `library/ui/test/hud-menus.browser.build.test.ts`
(real browser) and `library/ui/apps/hud/test/hosted/communityChat.render.test.tsx`.

Every message (another user's, the local user's, a system line) has its options
(`features/chat/MessageMenu.tsx`): the dots in the bubble's top right corner, shown while the
message is hovered, the dots hold the keyboard's focus or their menu is open. The menu is Copy, which
takes the words the bubble shows (the translation while it is shown) and says nothing, and then
Translate, or See Original on a message showing its translation; a message with nothing to translate
(emoji, numbers or punctuation alone) has Copy only, and no icon by its time. It opens beside the
bubble with its top at the bubble's, on the bubble's other side when it would pass the window's
right edge, follows the message while the list scrolls and closes once the message leaves the list's
view. The keyboard and focus rules are the conversation options'. The icon by a message's time is also the one-click
Translate on a message of another user or a system line with no translation; it and the icon of a
translation set aside show only while the message is hovered or the icon is focused, as does every
state but a waiting one on the local user's message and in a conversation that translates by itself.
Tests: `library/ui/apps/hud/test/hosted/chatTranslation.test.tsx` ("message options"). The menu's
placement needs a look in `?mock=1`.

## User menu

The menu on another player: the profile card (`features/chat/ProfileCardPresentation.tsx`, opened by
`openProfileCard` from chat names and mentions, the chat's member list, nametags and the Friends
panel's rows), the community member menu (`features/communities/MemberMenu.tsx`) and the passport's
options (`features/profile/ProfilePassport.tsx`). Each is the shared `ContextMenu` on its `user`
surface with the `profile` header: the picture (none in the member menu), the name and the wallet,
each a row that copies itself, and the friendship button, the shared `FriendCTA` built by
`features/profileCard/userMenu.tsx` (none in the passport's options, whose header row has its own).
The card stays a `dialog` named "Profile" around a `menu` named "Options for <name>"; its rows are
`menuitem`s, the friendship button a `button`.

- The card's rows keep this order: Mention, View Profile, Chat, Call, Hush or Hear, Gift, Jump to
  Location, Invite to Community, a separator, Report, Block. A request's menu is View Profile, a
  separator, Block, Report; a blocked user's is View Profile; the user's own card is the header alone.
- The friendship button reads Add Friend, Accept Friend, Request Sent (Cancel Request under the
  pointer or the focus) or Friend (Remove Friend), and a blocked user gets none. Pressing it closes
  the card.
- Up, Down, Home and End move between the rows and the header's copy rows; Right opens the Invite to
  Community list; Cancel closes that list first, then the card. The engine hears none of these keys.
- A change to a row's icon uses the shared `Menus*` set at `USER_MENU_ICON` (22px).

Tests: `library/ui/apps/hud/test/profileCard.test.tsx` (order, friendship, keys),
`hosted/profileCardContainer.test.tsx`, `hosted/communities.memberMenu.test.tsx`,
`hosted/communities.requestMenu.test.tsx`, `profile.passport.test.tsx`, and the shared
`library/ui/components/ContextMenu/*.test.tsx`. jsdom has no layout: after a change to the surface or
the header, open each of the three in `?mock=1` at two window sizes, near the right and bottom edges,
and check the Invite to Community list beside its row.

## UI sounds

The HUD's controls and surfaces sound through one place each, and the page only names a sound
(`UiSound`): the bridge scene plays its clip (`bridge-scene/src/domains/uiSound.ts`, the clips in
`bridge-scene/sounds/`), at the engine's System volume.

- **Controls** (`library/ui/apps/hud/features/sound/uiSounds.ts`, on `UiSoundRoot` around the HUD
  in `App.tsx`, popups and toasts included): a button, a `role="button"`, a tab, an option, a
  menu's toggle row or a checkbox highlights (`buttonHover`) as the pointer comes onto it and
  presses (`buttonPress`) on a click. A button named "Close…" or "Dismiss…" presses softer
  (`buttonClose`); a tab plays `tabSelect`, and nothing while it is the selected one; a switch or
  checkbox plays `toggleOn` or `toggleOff` and has no highlight; a button with
  `aria-haspopup="menu"` plays `contextMenuOpen`; a dropdown's field and options press without a
  highlight; a slider plays `sliderStep` as it moves. A disabled control is silent.
- **A control that needs another sound** says so with `data-ui-sound`: `soft`, `press` (no
  highlight, for a dense grid, and for the emotes wheel's centre, which the pointer crosses between
  slots), `tab` (a button that selects a page, as the menu's page list),
  `menu` (a button that opens a menu and has no `aria-haspopup`), `equip` or `unequip` (a button
  that puts an item on or takes it off: `backpackEquip` and `backpackUnequip`, on the item card's
  EQUIP and UNEQUIP, a slot's unequip and an outfit's EQUIP), `map` (the map's markers and the
  minimap: `mapHover` and `mapClick`), `hover` (a highlight alone, where the feature plays the
  press: the map's zoom buttons), or `off`, which silences it and everything under it (the debug
  panel's controls, the scene editor's home, an empty emote slot). A new control needs nothing
  unless one of these applies; a new close button needs an accessible name that begins with
  "Close" or "Dismiss", or `soft`. No other sound is read from a name, which may be a player's or
  a creator's text.
- **Search fields** carry `data-ui-sound="typing"` (`design/SearchField.tsx` and the map's search
  bar) and play `searchInput` as their text changes. A new search field built on `SearchField`
  has it already.
- **The backpack** (`features/backpack/BackpackPage.tsx`) plays `backpackEquip` itself where no
  button does: a double click on an item or an emote that puts it on, and an emote put in a slot
  by its number key (once for a held key, and not for an emote that slot already holds).
- **The map** plays `mapClick` for a click that picks a parcel (`features/map/MapCanvas.tsx`) and
  `mapZoomIn` or `mapZoomOut` as a zoom step starts (`useMapCamera`'s `onZoom`), from the buttons
  or the wheel; a zoom refused at either end, or while a step runs, is silent.
- **Toasts**: a notification's toast plays its sound once as it shows
  (`toastSound` in `features/notifications/NotificationToast.tsx`): a friend request
  `toastFriendRequest`, an accepted one `toastFriendAccepted`, a badge or a completed Credits goal
  `toastReward`, a gift `toastGift`; the others are silent. A friend coming online plays
  `toastFriendOnline` with their pill (`features/friends/FriendOnlineToasts.tsx`), which sits at the
  screen's bottom right: 10 units from both edges, growing to the left and, for several friends,
  upward, 5 s each; a name too long for the screen ends in an ellipsis and a
  stack too tall is cut at the top (`test/friendOnlineToasts.test.tsx`; the position is checked in
  `?mock=1`).
- **Surfaces** (`features/sound/usePanelSounds.ts`): the full-screen pages play `menuOpen` as the
  first opens and `menuClose` as the last closes, the emotes wheel `emoteWheelOpen` and
  `emoteWheelClose`, the friends panel `friendsOpen` and `friendsClose`. They follow the
  session's state, so a key sounds as the button does.
- **The session** (`playUiSound` in `useEngineSession.ts`) drops a sound from before the bridge
  scene answers, and lets `sliderStep`, `chatInput` and `searchInput` repeat at most every
  100 ms; `toastFriendOnline`, which the session plays itself, has the same floor. A highlight
  has no such floor: the pointer crossing the rail sounds every button. What a control shows
  changing under a still pointer (a selected page's icon) is not a second highlight.
- Not sounded: a toggle row or a dropdown option taken from the keyboard (no click reaches the
  page's root), links, and the mock bridge (`?mock=1` drops `playUiSound`), so hearing a sound
  needs the engine.
- Tests: `library/ui/apps/hud/features/sound/*.test.ts*`,
  `library/ui/apps/hud/test/hosted/uiSoundRoot.test.tsx`, `chat.clicks.test.tsx`,
  `backpack.clicks.test.tsx`, `map.page.test.tsx`, `notifications.toast.test.tsx`;
  `src/test/bridgeUiSound.test.ts` (every sound has its clip in the scene's content).
- By ear, with the engine: cross and click the rail's buttons, open a page and change page from
  its list, close it, switch a tab and a toggle in Settings, drag a volume slider, open the emotes
  wheel and the friends panel, open a friend's ⋮ menu, close a popup. In the backpack equip and
  unequip an item from its card, by a double click and from its slot, and type in the search
  field. On the map cross and click a marker, click a parcel, zoom with the buttons and the wheel
  to both ends. Receive a friend request, a gift and a badge, and have a friend come online. Each
  sounds once.

## Credits

The account's Credits, where the host can read the balance as the signed-in account (`@hud-host`'s `credits`: the
Sites `/play` web shell; null here outside `?mock=1`, whose fake host answers a fixed 1250). Expectations:

- **Where the balance shows:** the navigation bar's Shop panel, beside BUY CREDITS, and the lobby's top bar, as
  a button before Notifications (`features/credits/useCredits.ts`). Whole Credits with no thousands separator.
  Nothing shows for a guest, for nobody, on a failed read, or until the first answer.
- **When it is read:** as its surface shows (the panel opening, the lobby mounting), and again when the host says
  it may have changed: on `/play`, a purchase in the in-world Shop succeeding (once for each, and not for a NAME's
  rehearsal), a pack order's Credits being granted (`bevy-shell:credits`), and the page becoming visible again
  (Credits bought on the site's page in another tab). One read at a time: changes while one is on its way come to
  one more read after it. An amount already shown stays while it is read again and when that read answers none (the
  host's answer for a read that failed too), and goes with the account it was read for; a change of phase alone
  reads nothing.
- **What the read costs the shell:** the lobby reads at every start, so before the Shop's code is loaded the shell
  answers `shop.balance` without it (`apps/bevy-explorer/src/play/shell/shop/balance.ts`: no purchase code, dialog or wallet),
  and nobody and a guest get their answer with nothing loaded at all (`shell/mount.ts`). Once the Shop is loaded it
  answers, with the same read. The Credits counter, the lobby and the Shop header's Credits ask for the Credits alone
  (`{ mana: false }`), so none of them waits on the chain. The Shop header's MANA is its own read (`{ mana: true }`,
  no Credits read, so neither waits on nor fails with the other), which loads the Shop's code if it isn't yet; a HUD
  from before these params asks with none and gets the Polygon MANA only where MANA pays in the Shop
  (`dapps-shop-mana-in-world`).
- **The Shop header's MANA** (`ManaPill`, beside the Credits): for a self-custody wallet, whether or not MANA pays in
  the Shop, read from the chain on Polygon and on Ethereum. One pill at a time: Ethereum MANA, its mark in
  the text colour like Polygon's, on Names and Lands (what they are priced in); Polygon MANA everywhere else, and on Names and Lands
  too while no Ethereum figure was read (a read that failed or was late). A balance under a hundredth of a MANA shows no
  pill. It is read again with the Credits, and after a NAME registered for real (not a rehearsal).
- **BUY CREDITS** (the Shop panel's button, the lobby's Credits): the host's own dialog where this session can
  buy there (`credits.canBuy`, asked once per account, so the press itself knows), else the credits page of the
  site in a new tab (`useBuyCredits`, `openCreditsPage`). The mock host cannot buy, so `?mock=1` opens the page.
  The hosted dialog emits `credits_topup_opened` with `source='hud'` when it opens from the HUD.
- **The Buy Credits panel** (`features/credits/CreditsTopUpPanel.tsx`) is drawn by the `/play` shell
  (`apps/bevy-explorer/src/play/shell/credits`), which lists the packs, opens the payment page in another tab and watches the
  order. Each pack is the design system's credits-card (explorer, md): its Credits, its picture (the catalogue's, else
  the web Buy Credits page's, the largest pack getting the chest) and its price on the button that buys it; the pack the
  catalogue recommends carries the featured tag "Recommended". A pack is drawn selected while its button has the
  keyboard's focus or is pressed. The price's button answers only `ARM_MS` (500 ms) after the packs appear
  (`design/ArmedButton`). While waiting it links to the payment page; CLOSE takes the panel away and stops nothing.
- Tests: `library/ui/apps/hud/test/credits.test.tsx`, `creditsTopUpPanel.test.tsx`, `shopPanel.test.tsx`; the `/play`
  side in `apps/bevy-explorer/src/play/test/creditsHost.test.ts`, `creditsTopUp.test.ts`, `shellBalance.test.ts`,
  `shellMount.test.ts`, `shellShopMana.test.ts` (the MANA rules per request) and `inWorldShopBuy.test.tsx` (the header's
  pills). Both balance surfaces show in `?mock=1`, whose guest is shown the fixed balance all the
  same; the panel is drawn by the `/play` shell, so it has no visual baseline.

## Map

The full-screen map (`library/ui/apps/hud/features/map`, core in `library/explorer-core/features/map`).
Expectations:

- **Signed reads and writes go through the bridge:** places by parcel, the destinations search, likes,
  favourites and a place's photos in `domains/places.ts`; events at parcels and reminders through the
  events domain's own `getEvents` and `setEventAttending`. Each request kind has its own answer kind
  that echoes `request` (a reminder's names its event), and every request is answered, a failed one
  with `failed`. The points-of-interest list, the connected players and the parcel grid's age
  (`/v2/tiles/info` on `mapApi`) are plain fetches; `?mock=1` answers all three from fixed data
  (`fixMapPublicReads`) and reads none of them.
- **Satellite images** use a separate public manifest. The full map and minimap share a one-minute
  refresh deadline on JPEG hosts and pause polling while the tab is hidden. Classic hosts read
  the manifest once on success and use the engine's KTX2 reader. A temporary manifest error
  preserves decoded imagery, and the atlas covers missing tiles. The `?mock=1` fixtures in
  `fixMapPublicReads` do not supply a satellite manifest. Stub the selected host's manifest and
  tile reads separately when checking the imagery offline.
- **Age label:** the Parcels view shows "Updated N min ago" beside the zoom controls when the map
  API's `checkedAt` is over five minutes old, measured on the server's clock (the answer's `serverNow`,
  else its `Date`, which a cross-origin read may not expose); only the map API's own 503 envelope
  clears it, while any other failed read keeps the last answer;
  nothing without `checkedAt`, on the Satellite view or while the page is hidden. It is read when
  shown and every minute (`features/map/useMapGridAge.ts`; the Shop's LAND map reads the same
  explorer-core `gridAge` through TanStack Query), and drawn in HUD styles matching the Shop LAND
  map's label, since the HUD keeps its own styles until its move to the shared library (its build
  admits only the foundations).
- **Ids:** the map and the Events page both send `getEvents`; their ids come from one sequence
  (`engine/requestIds.ts`), so each takes only the answers to its own requests.
- **Nothing draws per frame:** the camera writes custom properties on the viewport; the sea is one
  image (`assets/map/sea.webp`) placed in the world layer like a satellite tile.
- **Home:** the map and the place detail read the session's home and set it with `setHomeScene`
  (`placeHomeTarget` in `features/map/home.ts` picks what each saves); Set as Home on the place
  that is home clears it with `clearHomeScene`, as the minimap's switch does. The home is the
  signed-in account's: `homeScene` says `pinned: false` for an account with none, which then has
  no pin and starts on 0,0 of the default realm. Until the engine answers, the home is the web
  build's boot copy, its default realm read as Genesis City, so the startup lobby agrees with
  the world; the lobby asks again once it shows, as the account may not be the boot copy's.
- **Arrival** ends a route only in Genesis City: a World's parcels share the numbers, not the place.
- **Quest pins:** the engine streams the map pins of portable experiences (`GetMapPinsStream`, the
  whole list on each change, the last list again on `hello`), and the session drops them when it ends.
  The Quest Mini-Games layer, on by default, draws them on the map and on the Genesis City minimap; a
  pin outside the city is dropped. Every pin draws the default quest pin: the scene's own icon is
  not read. Clicking one selects its parcel, it never teleports. `?mock=1&mockpins=1` shows two pins.
- Tests: `library/explorer-core/test/{navmap,mapCore,gridAge}.test.ts`, `library/ui/apps/hud/test/mapGridAge.test.tsx`,
  `library/ui/apps/hud/test/hosted/map.page.test.tsx`,
  `hosted/home.session.test.tsx`, `hosted/placeDetail.test.tsx`, `mapEventInfo.test.tsx`, `mapPins.test.tsx`; here,
  `src/test/bridgePlaces.test.ts` and `bridgeEvents.test.ts`. Visual baseline: `panel-map`.
- **Share menu** (`features/map/panel/ShareMenu.tsx`, the place panel, its event rows and the event
  panel): Share on X and Copy Link. While open it is a cancel layer, so Cancel closes it wherever the
  focus is, and it handles no DOM key of its own (§7). From the keyboard (Enter or Space on Share,
  also while it is open) the focus moves to Share on X; closing it with the focus inside, by Cancel
  or a row, gives the focus back to Share. A pointer click leaves no focus. Tests:
  `library/ui/apps/hud/test/hosted/map.page.test.tsx`.

## Donate

Tipping a place's creator in MANA, where the host can sign a tip (`@hud-host`'s `donations`: the Sites `/play`
web shell; null here, so this HUD shows no Donate). The shared HUD names a place and nothing else
(`features/donate/useDonate.ts`); the shell resolves the creator, draws the panel and signs (`apps/bevy-explorer/src/play/shell/donate`,
[ADR](../../../../docs/adr/2026-11-12-play-shell-signs-tips.md)). Expectations:

- **Where it shows:** the minimap's header for the scene the player stands in (the session's
  `minimap.donatePlace`: a Genesis City parcel or a World, none in a preview or a local realm), and the
  map's place panel (a World by its name, any other place by the parcel it is based at, none for a parcel
  with no place). Only when the host says the session may tip and the place has a creator; hidden while
  the first answer is pending. Whether the session may tip is asked once per sign-in. The minimap's place
  changes with the scene, not with each parcel crossed (none on a parcel with no scene), and its last answer
  stays while the next scene is asked about; on the map a newly picked place hides it until answered.
- **After a tip** the host's `onSent` plays the `money` base emote; a `tip_received` notification opens the
  tipper's passport (`notifications/summary.ts` `tipTarget`).
- **SEND TIP waits:** the form opens with the first suggestion picked, so it is ready to send at once; SEND TIP
  answers only `ARM_MS` (500 ms) after the form appears (`design/ArmedButton`), so a second click of the press that
  opened it sends nothing.
- **Telling the creator:** once the tip is mined the shell forwards its hash to the catalyst
  (`features/donate/tip.ts` `forwardUntil`). A 429, a 5xx or no answer is asked again with backoff, never sooner than
  the server's Retry-After, until the delivery window ends; a 503 for a lagging index carries a Retry-After and is
  asked again too. A 503 coded `tip-index-unavailable` (the node has no MANA transfer index, its cursor lacks the
  whole history, or nothing has advanced it for hours) and any other 4xx end the forward at once;
  the shell only logs that outcome, and the tip itself stays sent.
- Tests: `library/ui/apps/hud/test/donate.test.tsx` (gating, open, emote, notification),
  `library/ui/apps/hud/test/hosted/donateSend.test.tsx` (SEND TIP's wait),
  `library/ui/apps/hud/test/hosted/map.page.test.tsx` (the map's place panel, a World and a city place),
  `library/explorer-core/test/donatePlace.test.ts`, `library/explorer-core/test/donateTip.test.ts` (the forward's
  retries and stops); the shell's side in `apps/bevy-explorer/src/play/test/donateShell.test.ts`
  and `donateGuard.test.ts`. No visual baseline: the panel is drawn by the `/play` shell, not by `?mock=1`.

## Gifting

Sending an owned wearable or emote to another player, where the host can sign the transfer (`@hud-host`'s
`gifting`: the Sites `/play` web shell; null here outside `?mock=1`, whose fake host sends nothing). The shared HUD
draws the picker and names a token and a recipient (`features/gifting`); the shell checks both, asks the player to
confirm them in its own overlay, draws the transfer and signs (`apps/bevy-explorer/src/play/shell/gift`, [ADR](../../../../docs/adr/2026-11-16-play-shell-signs-gifts.md)).
Expectations:

- **Where it shows:** the profile card of chat names, nametags and the friend row (after Hush or Hear), the
  community card's member menu (after Call; greyed for a blocked member, either way), and another player's
  passport options (before Block). Not in the voice-stream panel's menu, not on your own card, not for a guest sender. A guest recipient is offered it, as in unity-explorer.
  Whether the session may gift is asked as each of those surfaces opens, as Donate's host is asked (`useGiftingAvailable`); nothing is cached.
- **The picker** reads 16 owned on-chain items a page through the bridge's `giftingQuery`, newest first, with the
  search on the server. A pending gift doesn't count as a copy; an equipped single copy is covered and can't be
  picked; SEND GIFT sends the newest-transferred copy neither worn nor pending, and refuses an item that isn't a
  Polygon collection item with a toast.
- **The shell's SEND GIFT waits:** on its confirm step (`GiftTransferPanel`) it answers only `ARM_MS` (500 ms) after
  it appears (`design/ArmedButton`), so a second click of the picker's SEND GIFT sends nothing
  (`test/hosted/giftTransferPanel.test.tsx`).
- **A `transfer_received` notification** shows the gift toast as it arrives (`features/gifting/GiftToast.tsx`), on
  every host, and opens nothing else, so it never covers the world: a pill at the top centre reading
  "<sender> sent you something! It's on its way to your Backpack." with the sender's name in bold in their name
  colour, or their short address until their profile is known. It takes its turn in the new-notification toasts'
  queue (`features/notifications/NotificationToast.tsx`), 5 s like the others, and keeps their accessible name
  ("Gift received. …").
  The toast and the gift's row in the notifications panel open the gift-received popup
  (`features/gifting/GiftReceivedPopup.tsx`), whose item comes from the notification's token URI. It takes its turn
  with the reward popups (`features/notifications/arrivalPopups.ts`), and a gift on screen or waiting is not opened
  again (`test/hosted/giftReceived.session.test.tsx`).
  The toast and the panel row show unity-explorer's fixed gift picture (`assets/gifting/gift-thumbnail.png`,
  unity's default thumbnail for the type), fitted whole and not cropped, never the item's own (`DEFAULT_THUMBNAILS` in
  `features/notifications/summary.ts`).
- **The notifications poll reads from 15 minutes before the newest timestamp it has seen**
  (`bridge-scene/src/domains/notifications.ts` `POLL_LOOKBACK_MS`) and sends each id once: a gift's notification
  carries its block's time and is stored minutes later, after newer ones may have arrived
  (`src/test/bridgeNotifications.test.ts`). The server returns the newest 50, so with 50 or more newer unread ones
  in that window a late-stored one shows only when the panel fetches the list.
- **A backlog opens no popup:** when the list fetch at world entry failed, the first poll's unread notifications may
  be from before the session. The bridge marks that message `backlog`, and the HUD toasts them and opens no reward
  popup, as on a first load.
- **Analytics** (`features/gifting/giftTracking.ts`): the host tells of each transfer by its token (`gifting.onTransfer`:
  `started` as the player confirms it in the shell and again for each TRY AGAIN they confirm, then `sent`, `failed`, or
  `cancelled` when the shell's dialog was closed before the wallet signed), and the HUD reports one event for each:
  `sent_gift`, `successful_gift`, `failed_gift`, `canceled_gift`, with `item` (the item's urn, not the token's), `sender`,
  `receiver` and `item_type` (`wearable` or `emote`, the picker's tab). The picker says what the gift is as it hands the
  token over; a transfer of a token it did not hand over reports nothing. Closing on the confirm step reports nothing.
- **Sound:** the `giftPopup` UI sound (`bridge-scene/src/domains/uiSound.ts`) plays once when a gift is sent and
  once as the gift-received popup shows; the gift toast plays `toastGift` once as it shows.
- Tests: `library/ui/apps/hud/test/hosted/gift*.test.tsx`, `library/explorer-core/test/gift*.test.ts`,
  `src/test/bridgeGifting.test.ts`; the shell's side in `apps/bevy-explorer/src/play/test/giftShell.test.ts`, `giftGuard.test.ts`
  and `giftProtocol.test.ts`. The picker shows in `?mock=1`; the transfer panels are drawn by the `/play` shell.
