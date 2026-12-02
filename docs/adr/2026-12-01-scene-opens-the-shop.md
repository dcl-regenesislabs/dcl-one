# ADR: a scene opens the Shop through a request the HUD can refuse

- Status: Accepted
- Date: 2026-12-01

## Context

The protocol lets a scene open the Shop: `RestrictedActions.openExplorerUi` with `EU_SHOP` (the
Shop on its overview) or `EU_SHOP_NAMES` (on its Names section, where a NAME is claimed). Both
are fullscreen panels with no parameters, answered by `OpenExplorerUiResult` and followed by
`opened` and `closed` events in `PBExplorerUiEventsResult`.

The engine opens the other fullscreen panels by sending the HUD the press of the key that
toggles the page (a `SystemAction` edge) and reading the page the HUD reports back
(`SystemApi::SetUiFocus { menu }`). The Shop does not fit that route:

- It has no key and no `SystemAction`, and a key press carries no section.
- Only the `/play` host runs the Shop that has these sections (`IN_WORLD_SHOP`, the in-world
  Shop). The `react-web` host, which desktop also uses, shows a catalogue with no overview
  and no Names. The engine cannot tell the hosts apart, and a key press the HUD ignores ends
  as `WAS_ALREADY_OPEN` after a wait, where the protocol's answer for a client without the
  panel is `REJECTED_FEATURE_DISABLED`.

## Decision

The engine owns admission and the HUD owns availability, as for a scene's
[item purchase](2026-11-19-scene-item-purchase.md).

- **The engine applies the same gates as for every menu page**
  (`crates/restricted_actions/src/explorer_ui.rs`), in order: the player stands in the calling
  scene; a player action reached the scene within the last second; a HUD is listening for Shop
  requests; the `OpenExplorerUi` permission allows it; no menu page is open and no other
  request is waiting. It then sends `{ id, section }` on `SystemApi::GetShopRequestStream`.
- **The HUD opens the Shop on that section, or refuses** with
  `SystemApi::SetShopRequestRefused`: `unavailable` where the host has no in-world Shop or the
  scene editor holds the HUD, `busy` where a panel key would be dropped (not in the world,
  input locked, a popup, photo mode, a text field holding the focus) or another panel is up,
  which a request never closes. The session decides on the render that follows the request's
  receipt (`useEngineSession.ts`), so a panel a key press opened in the same tick counts, and
  opens the Shop outright, never as a toggle.
- **The open page has one source.** The HUD reports the Shop in `menu` like any page, whether
  a scene or the player opened it. `OPENED`, the `opened` and `closed` events and
  `WAS_ALREADY_OPEN` for a page already showing come from that report for all panels;
  `HudPanel::Shop` is a reported page with no key action.

| Where | Verdict |
| --- | --- |
| `/play` with the in-world Shop | `OPENED`; the Shop shows its home or Names |
| `/play` with `?shop=old`, the `react-web` host, desktop | `REJECTED_FEATURE_DISABLED` |
| No HUD listening (native UI, a headless server) | `REJECTED_FEATURE_DISABLED` |
| A menu page, a popup or photo mode is up, or the world is not showing | `WAS_ALREADY_OPEN` |

## Consequences

- The Shop takes the fullscreen slot: while it is open, by a scene or by hand, a scene's
  request for any menu page is `WAS_ALREADY_OPEN`, and a scene that opened it gets `closed`
  when the player leaves it.
- A HUD that neither shows the Shop nor refuses within two seconds (no page connected, a page
  loading) is `WAS_ALREADY_OPEN`, as a dropped key press is. A page that connects later opens
  nothing for that request. A request is `REJECTED_FEATURE_DISABLED` as soon as no HUD is
  listening any more.
- The player action a request was admitted on is spent when its page opens, for the Shop and
  for the pages a key toggles alike, by the one rule the item purchase's confirmation follows
  (`spend_user_gesture`): the scene needs a new one to open another, so it cannot reopen a
  page the player just closed on the same click. Every action that reached the scene before
  the page opened is spent with it: the release of a click is an action later than its press,
  and it reaches the scene while the HUD is opening the page. Signature requests and clipboard
  copies are admitted on the same action, so after a page opened the scene needs a new action
  for those too. A refused request leaves the action as it was.
- The scene is told the Shop opened and closed, never what the player browsed or bought.
- The section is where the Shop opens; the player moves between sections freely afterwards and
  the Shop stays the one page for the engine. A real NAME claim continues on the web Shop
  where the shell does not rehearse it, as from the Names section opened by hand.
- A HUD may run against an engine that predates this: the bridge scene then reports no menu
  page while the Shop is open (`bridge-scene/src/domains/bindings.ts`), because that engine
  fails on a page name it does not know. HUD and engine otherwise ship the `Shop` page name
  together.
- The Shop shares the `OpenExplorerUi` permission with the other pages.
- `/explorer_ui_state` and the "Scene-opened menu pages" debug section show the page the HUD
  reports, the request waiting for it, the page a scene opened and the last verdict.
