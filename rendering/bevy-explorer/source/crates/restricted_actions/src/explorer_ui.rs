//! `openExplorerUi` restricted action + the `ExplorerUiEventsResult` lifecycle events.
//!
//! The panels are the react HUD's fullscreen menu pages (`HudPanel`). A page a `SystemAction`
//! toggles is asked for by synthesizing that action's press/release edge on the system-action
//! stream, so the HUD opens the page exactly as it would for the bound key. The Shop has no
//! such action and opens on a section, so its request goes to the HUD on
//! `SystemApi::GetShopRequestStream`; a HUD that does not show it answers
//! `SystemApi::SetShopRequestRefused`. Either way the HUD reports the page it shows back as
//! `SystemApi::SetUiFocus { menu }`; that report both answers `WAS_ALREADY_OPEN` and drives
//! the `opened` / `closed` events, which go only to the scene whose request opened the page.
//!
//! `EU_ITEM_PURCHASE` is not a menu page: `item_purchase` handles it.

use bevy::prelude::*;
use bevy_console::ConsoleCommand;
use common::{
    inputs::{HudPanel, SystemAction},
    rpc::{OpenExplorerUiResult, RpcCall, RpcCallEvent, RpcOrigin, RpcResultSender},
    sets::SceneSets,
    structs::{PermissionType, PrimaryUser},
};
use console::{AddDebugSection, DebugSection, DoAddConsoleCommand};
use dcl_component::{
    proto_components::sdk::components::{
        common::ExplorerUi,
        pb_explorer_ui_events_result::{Event as UiEvent, UiClosed, UiOpened},
        PbExplorerUiEventsResult,
    },
    CrdtType, SceneComponentId, SceneEntityId,
};
use input_manager::SystemActionStreams;
use scene_runner::{
    permissions::Permission, renderer_context::RendererSceneContext, ContainingScene,
};
use serde_json::{json, Value};
use system_bridge::{SetShopRequestRefused, ShopRefusal, ShopRequest, ShopSection, SystemApi};

use crate::hud_streams::HudStreams;

pub(crate) struct ExplorerUiPlugin;

impl Plugin for ExplorerUiPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ExplorerUiState>()
            // headless has no InputManagerPlugin; open_explorer_ui still needs the (empty) streams
            .init_resource::<SystemActionStreams>()
            .add_systems(
                Update,
                (open_explorer_ui, track_explorer_ui.after(open_explorer_ui))
                    .in_set(SceneSets::RestrictedActions),
            )
            .add_console_command::<ExplorerUiStateCommand, _>(explorer_ui_state)
            .add_debug_section(DebugSection {
                title: "Scene-opened menu pages",
                query: "/explorer_ui_state",
                fields: &[
                    ("Open page", "open"),
                    ("Key action listeners", "keyListeners"),
                    ("Shop request listeners", "shopListeners"),
                    ("Waiting for the HUD", "pending.ui"),
                    ("Waiting scene", "pending.scene"),
                    ("Waiting request id", "pending.requestId"),
                    ("Scene-opened page", "tracked.ui"),
                    ("Its scene", "tracked.scene"),
                    ("Its request id", "tracked.requestId"),
                    ("Last request", "last.ui"),
                    ("Last verdict", "last.verdict"),
                ],
                actions: &[],
                inputs: &[],
            });
    }
}

/// How long an accepted request waits for the HUD to report its page open before it is answered
/// as not opened. The HUD drops action edges while a popup is up or a text field is focused, and
/// never reports for a dropped edge.
const PENDING_TIMEOUT_SECS: f32 = 2.0;

/// How the engine asks the HUD for a page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ask {
    /// the press/release edge of the action that toggles the page
    Key(SystemAction),
    /// a request on the shop stream, for this section
    Shop(ShopSection),
}

/// The HUD menu page an `ExplorerUi` panel maps onto and how it is asked for. None: no such
/// page in this client.
fn target(ui: ExplorerUi) -> Option<(HudPanel, Ask)> {
    let page = |panel: HudPanel| panel.action().map(|action| (panel, Ask::Key(action)));
    match ui {
        ExplorerUi::EuSettings => page(HudPanel::Settings),
        ExplorerUi::EuMap => page(HudPanel::Map),
        ExplorerUi::EuBackpack => page(HudPanel::Backpack),
        ExplorerUi::EuCameraReel => page(HudPanel::Gallery),
        ExplorerUi::EuCommunities => page(HudPanel::Communities),
        ExplorerUi::EuPlaces => page(HudPanel::Places),
        ExplorerUi::EuEvents => page(HudPanel::Events),
        // a confirmation over the world, not a menu page: see `item_purchase`
        ExplorerUi::EuItemPurchase => None,
        ExplorerUi::EuShop => Some((HudPanel::Shop, Ask::Shop(ShopSection::Overview))),
        ExplorerUi::EuShopNames => Some((HudPanel::Shop, Ask::Shop(ShopSection::Names))),
    }
}

/// How long after a player action a scene may still take an action that needs one: the window
/// the wallet, clipboard and Explorer UI actions share.
const USER_GESTURE_WINDOW_SECS: f64 = 1.0;

/// Whether a player action reached the scene within the window.
pub(crate) fn recent_user_gesture(context: &RendererSceneContext, time: &Time) -> bool {
    // no action at all is not an action at time zero
    context
        .last_action_event
        .is_some_and(|at| at >= time.elapsed_secs_f64() - USER_GESTURE_WINDOW_SECS)
}

/// Spends the player action a scene holds, once what a request admitted on it opened: the scene
/// cannot open something else on that action afterwards. Every action that reached the scene
/// until now goes with it, because the release of a click is an action later than its press and
/// reaches the scene while the HUD is still opening what the press asked for. A signature
/// request and a clipboard copy read the same field, so they need a new action too.
pub(crate) fn spend_user_gesture(context: &mut RendererSceneContext) {
    context.last_action_event = None;
}

pub struct SceneOpen {
    scene: Entity,
    /// raw `ExplorerUi` value, echoed into the events
    ui: i32,
    /// the request's `request_id`, echoed into the events
    request_id: u32,
    panel: HudPanel,
    ask: Ask,
}

/// An accepted request the HUD has been asked for: unanswered until the HUD reports the page,
/// or refuses a Shop request.
pub struct PendingOpen {
    open: SceneOpen,
    response: RpcResultSender<OpenExplorerUiResult>,
    deadline: f32,
    /// the id of the Shop request sent for it, which a refusal names
    shop_id: Option<u32>,
}

#[derive(Resource, Default)]
pub struct ExplorerUiState {
    /// the menu page the HUD last reported open
    open: Option<HudPanel>,
    pending: Option<PendingOpen>,
    /// the scene-opened page currently showing; its `closed` event goes to that scene
    tracked: Option<SceneOpen>,
    /// the HUDs listening for Shop requests
    shop_streams: HudStreams<ShopRequest>,
    last_shop_id: u32,
    /// the last request answered and its verdict, for the debug panel
    last: Option<(i32, OpenExplorerUiResult)>,
}

impl ExplorerUiState {
    fn answer(
        &mut self,
        response: &RpcResultSender<OpenExplorerUiResult>,
        ui: i32,
        verdict: OpenExplorerUiResult,
    ) {
        self.last = Some((ui, verdict));
        response.send(verdict);
    }

    fn has_shop_hud(&self) -> bool {
        self.shop_streams.listening() > 0
    }

    /// Sends a Shop request to every listening HUD and returns its id.
    fn send_shop_request(&mut self, section: ShopSection) -> u32 {
        self.last_shop_id = self.last_shop_id.wrapping_add(1);
        let request = ShopRequest {
            id: self.last_shop_id,
            section,
        };
        self.shop_streams.send(request);
        request.id
    }

    /// Ends the pending request with a verdict that is not `OPENED`.
    fn refuse_pending(&mut self, verdict: OpenExplorerUiResult) {
        if let Some(pending) = self.pending.take() {
            self.answer(&pending.response, pending.open.ui, verdict);
        }
    }

    /// Applies the HUD's report of the menu page it shows.
    fn report(&mut self, open: Option<HudPanel>, scenes: &mut Query<&mut RendererSceneContext>) {
        if open == self.open {
            return;
        }
        // the scene-opened page went away (closed, or replaced by another page)
        if let Some(closed) = self.tracked.take_if(|tracked| open != Some(tracked.panel)) {
            closed.closed(scenes);
        }
        // a pending request is OPENED only if the HUD shows the page it asked for; any other
        // page means the request was superseded (the user opened something first, and that page
        // is what is open now); nothing showing means the HUD has not acted on it, keep waiting
        if let Some(pending) = self.pending.take() {
            if open == Some(pending.open.panel) {
                pending.open.opened(scenes);
                self.answer(
                    &pending.response,
                    pending.open.ui,
                    OpenExplorerUiResult::Opened,
                );
                self.tracked = Some(pending.open);
            } else if open.is_some() {
                self.answer(
                    &pending.response,
                    pending.open.ui,
                    OpenExplorerUiResult::WasAlreadyOpen,
                );
            } else {
                self.pending = Some(pending);
            }
        }
        self.open = open;
    }

    fn snapshot(&self, key_listeners: usize, scene_hash: impl Fn(Entity) -> Value) -> Value {
        let request = |open: &SceneOpen| {
            json!({
                "ui": ui_name(open.ui),
                "scene": scene_hash(open.scene),
                "requestId": open.request_id,
            })
        };
        let mut unavailable = serde_json::Map::new();
        let mut or_reason = |key: &str, value: Option<Value>, reason: &str| {
            value.unwrap_or_else(|| {
                unavailable.insert(key.to_owned(), json!(reason));
                Value::Null
            })
        };
        let open = or_reason(
            "open",
            self.open.map(|panel| json!(format!("{panel:?}"))),
            "The HUD reports no menu page open",
        );
        let pending = or_reason(
            "pending",
            self.pending.as_ref().map(|pending| request(&pending.open)),
            "No request is waiting for the HUD",
        );
        let tracked = or_reason(
            "tracked",
            self.tracked.as_ref().map(request),
            "No page a scene opened is showing",
        );
        let last = or_reason(
            "last",
            self.last.map(
                |(ui, verdict)| json!({ "ui": ui_name(ui), "verdict": format!("{verdict:?}") }),
            ),
            "No scene has asked for a menu page this session",
        );
        json!({
            "open": open,
            "keyListeners": key_listeners,
            "shopListeners": self.shop_streams.listening(),
            "pending": pending,
            "tracked": tracked,
            "last": last,
            "unavailable": unavailable,
        })
    }
}

/// The protocol name of an `ExplorerUi` value, or the number of one this client does not know.
fn ui_name(ui: i32) -> String {
    ExplorerUi::from_i32(ui).map_or_else(|| ui.to_string(), |ui| ui.as_str_name().to_owned())
}

pub type OpenRequest = (SceneOpen, RpcResultSender<OpenExplorerUiResult>);

pub fn open_explorer_ui(
    mut events: EventReader<RpcCallEvent>,
    mut perms: Permission<OpenRequest>,
    containing_scene: ContainingScene,
    player: Query<Entity, With<PrimaryUser>>,
    scenes: Query<&RendererSceneContext>,
    streams: Res<SystemActionStreams>,
    mut state: ResMut<ExplorerUiState>,
    time: Res<Time>,
) {
    for (scene, ui, request_id, response) in
        events.read().filter_map(|ev| match (&ev.origin, &ev.call) {
            (
                RpcOrigin::Scene { entity: scene, .. },
                RpcCall::OpenExplorerUi {
                    ui,
                    request_id,
                    response,
                    ..
                },
            ) if *ui != ExplorerUi::EuItemPurchase as i32 => {
                Some((*scene, *ui, *request_id, response.clone()))
            }
            _ => None,
        })
    {
        let in_scene = player
            .single()
            .is_ok_and(|p| containing_scene.get(p).contains(&scene));
        if !in_scene {
            state.answer(&response, ui, OpenExplorerUiResult::RejectedNotCurrentScene);
            continue;
        }
        if !scenes
            .get(scene)
            .is_ok_and(|context| recent_user_gesture(context, &time))
        {
            state.answer(&response, ui, OpenExplorerUiResult::RejectedNoUserGesture);
            continue;
        }
        let Some((panel, ask)) = ExplorerUi::from_i32(ui).and_then(target) else {
            state.answer(&response, ui, OpenExplorerUiResult::RejectedFeatureDisabled);
            continue;
        };
        // nothing would receive the request (native ui, headless): no page can open
        let listening = match ask {
            Ask::Key(_) => !streams.is_empty(),
            Ask::Shop(_) => state.has_shop_hud(),
        };
        if !listening {
            state.answer(&response, ui, OpenExplorerUiResult::RejectedFeatureDisabled);
            continue;
        }
        perms.check(
            PermissionType::OpenExplorerUi,
            scene,
            (
                SceneOpen {
                    scene,
                    ui,
                    request_id,
                    panel,
                    ask,
                },
                response,
            ),
            None,
            // the current-scene gate above already applied
            true,
        );
    }

    for (open, response) in perms.drain_success(PermissionType::OpenExplorerUi) {
        // a page is showing, or another request is with the HUD (a second edge would toggle
        // that page straight back off)
        if state.open.is_some() || state.pending.is_some() {
            state.answer(&response, open.ui, OpenExplorerUiResult::WasAlreadyOpen);
            continue;
        }
        // answered by track_explorer_ui once the HUD reports the page (or not)
        let shop_id = match open.ask {
            Ask::Key(action) => {
                streams.send_edge(action);
                None
            }
            Ask::Shop(section) => {
                // the HUD may have gone while the permission prompt was up
                if !state.has_shop_hud() {
                    state.answer(
                        &response,
                        open.ui,
                        OpenExplorerUiResult::RejectedFeatureDisabled,
                    );
                    continue;
                }
                Some(state.send_shop_request(section))
            }
        };
        state.pending = Some(PendingOpen {
            open,
            response,
            deadline: time.elapsed_secs() + PENDING_TIMEOUT_SECS,
            shop_id,
        });
    }

    for (open, response) in perms.drain_fail(PermissionType::OpenExplorerUi) {
        state.answer(
            &response,
            open.ui,
            OpenExplorerUiResult::RejectedFeatureDisabled,
        );
    }
}

pub fn track_explorer_ui(
    mut events: EventReader<SystemApi>,
    mut state: ResMut<ExplorerUiState>,
    mut scenes: Query<&mut RendererSceneContext>,
    time: Res<Time>,
) {
    for ev in events.read() {
        match ev {
            SystemApi::SetUiFocus { menu, .. } => state.report(*menu, &mut scenes),
            SystemApi::GetShopRequestStream(stream) => state.shop_streams.add(stream.clone()),
            // a refusal of a request that is no longer waiting is ignored
            SystemApi::SetShopRequestRefused(SetShopRequestRefused { id, reason })
                if state
                    .pending
                    .as_ref()
                    .is_some_and(|pending| pending.shop_id == Some(*id)) =>
            {
                state.refuse_pending(match reason {
                    ShopRefusal::Unavailable => OpenExplorerUiResult::RejectedFeatureDisabled,
                    ShopRefusal::Busy => OpenExplorerUiResult::WasAlreadyOpen,
                });
            }
            _ => (),
        }
    }

    let Some(pending) = &state.pending else {
        return;
    };
    let (asked_shop, deadline) = (pending.shop_id.is_some(), pending.deadline);
    if asked_shop && !state.has_shop_hud() {
        // no HUD is left to open the Shop or refuse
        state.refuse_pending(OpenExplorerUiResult::RejectedFeatureDisabled);
    } else if time.elapsed_secs() > deadline {
        // the HUD never reported the page: it dropped the edge (a popup was up or a text field
        // focused) or did not act on the request, so some HUD surface was in the way — the
        // nearest verdict the protocol offers
        state.refuse_pending(OpenExplorerUiResult::WasAlreadyOpen);
    }
}

impl SceneOpen {
    /// The page opened: the scene is told, and the player action the request was admitted on is
    /// spent, so the scene cannot open another page on it once this one closes.
    fn opened(&self, scenes: &mut Query<&mut RendererSceneContext>) {
        if let Ok(mut context) = scenes.get_mut(self.scene) {
            spend_user_gesture(&mut context);
            write_event(
                &mut context,
                self.ui,
                self.request_id,
                UiEvent::Opened(UiOpened {}),
            );
        }
    }

    fn closed(&self, scenes: &mut Query<&mut RendererSceneContext>) {
        // the scene may have unloaded while its page was showing
        if let Ok(mut context) = scenes.get_mut(self.scene) {
            write_event(
                &mut context,
                self.ui,
                self.request_id,
                UiEvent::Closed(UiClosed {}),
            );
        }
    }
}

pub(crate) fn write_event(
    context: &mut RendererSceneContext,
    ui: i32,
    request_id: u32,
    event: UiEvent,
) {
    let timestamp = context.tick_number;
    context.update_crdt(
        SceneComponentId::EXPLORER_UI_EVENTS_RESULT,
        CrdtType::GO_ENT,
        SceneEntityId::ROOT,
        &PbExplorerUiEventsResult {
            ui,
            timestamp,
            request_id,
            event: Some(event),
        },
    );
}

/// The menu page the HUD reports, the request waiting for it and the page a scene opened, as
/// JSON.
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/explorer_ui_state")]
struct ExplorerUiStateCommand;

fn explorer_ui_state(
    mut input: ConsoleCommand<ExplorerUiStateCommand>,
    state: Res<ExplorerUiState>,
    streams: Res<SystemActionStreams>,
    scenes: Query<&RendererSceneContext>,
) {
    if let Some(Ok(_)) = input.take() {
        let scene_hash = |scene: Entity| match scenes.get(scene) {
            Ok(context) => json!(context.hash.to_string()),
            Err(_) => json!("unloaded"),
        };
        input.reply_ok(state.snapshot(streams.len(), scene_hash).to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::platform::collections::HashSet;
    use common::{
        rpc::{RpcResultReceiver, RpcStreamReceiver, RpcStreamSender},
        structs::{AppConfig, CurrentRealm, PermissionUsed, PermissionValue, PrimaryPlayerRes},
    };
    use dcl_types::SceneId;
    use scene_runner::{
        initialize_scene::{
            LiveScenes, PortableKind, PortableScenes, PortableSource, ScenePointers,
        },
        permissions::PermissionManager,
    };
    use std::time::Duration;

    const HASH: &str = "hash";

    #[test]
    fn events_opens_the_events_page() {
        assert_eq!(
            target(ExplorerUi::EuEvents),
            Some((HudPanel::Events, Ask::Key(SystemAction::Events)))
        );
        assert_eq!(target(ExplorerUi::EuItemPurchase), None);
    }

    #[test]
    fn the_shop_panels_ask_for_the_shop_page_on_their_section() {
        assert_eq!(
            target(ExplorerUi::EuShop),
            Some((HudPanel::Shop, Ask::Shop(ShopSection::Overview)))
        );
        assert_eq!(
            target(ExplorerUi::EuShopNames),
            Some((HudPanel::Shop, Ask::Shop(ShopSection::Names)))
        );
    }

    /// An app with a player standing in one scene that has just had a player action. No HUD
    /// listens yet.
    fn app() -> (App, Entity) {
        let mut app = App::new();
        app.add_event::<RpcCallEvent>()
            .add_event::<SystemApi>()
            .add_event::<PermissionUsed>()
            .init_resource::<PermissionManager>()
            .init_resource::<AppConfig>()
            .init_resource::<CurrentRealm>()
            .init_resource::<ScenePointers>()
            .init_resource::<LiveScenes>()
            .init_resource::<PortableScenes>()
            .init_resource::<Time>()
            // what the plugin's console command reads
            .init_resource::<bevy_console::ConsoleConfiguration>()
            .add_event::<bevy_console::ConsoleCommandEntered>()
            .add_event::<bevy_console::PrintConsoleLine>()
            // the plugin itself, so its systems run in the order and set it gives them
            .add_plugins(ExplorerUiPlugin);
        let player = app
            .world_mut()
            .spawn((PrimaryUser::default(), GlobalTransform::default()))
            .id();
        app.insert_resource(PrimaryPlayerRes(player));

        let scene = app.world_mut().spawn_empty().id();
        let mut context = RendererSceneContext::new(
            SceneId::DUMMY,
            HASH.to_owned(),
            "storage_root".to_owned(),
            false,
            0,
            "title".to_owned(),
            IVec2::ZERO,
            HashSet::from_iter([IVec2::ZERO]),
            vec![],
            Default::default(),
            vec![],
            scene,
            0.0,
            false,
            "sdk_version",
            false,
            false,
        );
        context.last_action_event = Some(0.0);
        app.world_mut().entity_mut(scene).insert(context);

        // the containment lookup answers a live scene that follows the player, which needs no
        // parcel grid
        app.world_mut()
            .resource_mut::<LiveScenes>()
            .scenes
            .insert(HASH.to_owned(), scene);
        app.world_mut().resource_mut::<PortableScenes>().insert(
            HASH.to_owned(),
            PortableSource {
                pid: HASH.to_owned(),
                parent_scene: None,
                ens: None,
                super_user: false,
                kind: PortableKind::Startup,
                realm_name: None,
            },
        );
        app.update();
        (app, scene)
    }

    /// A HUD that starts listening for Shop requests.
    fn listen(app: &mut App) -> RpcStreamReceiver<ShopRequest> {
        let (sender, hud) = RpcStreamSender::channel();
        app.world_mut()
            .send_event(SystemApi::GetShopRequestStream(sender));
        app.update();
        hud
    }

    fn ask(
        app: &mut App,
        scene: Entity,
        ui: ExplorerUi,
        request_id: u32,
    ) -> RpcResultReceiver<OpenExplorerUiResult> {
        let (response, receiver) = RpcResultSender::channel();
        app.world_mut().send_event(RpcCallEvent {
            origin: RpcOrigin::Scene {
                entity: scene,
                hash: HASH.into(),
            },
            call: RpcCall::OpenExplorerUi {
                ui: ui as i32,
                request_id,
                item_urn: None,
                response,
            },
        });
        app.update();
        receiver
    }

    /// The HUD reports the menu page it shows.
    fn shows(app: &mut App, menu: Option<HudPanel>) {
        app.world_mut().send_event(SystemApi::SetUiFocus {
            ui: menu.is_some(),
            text: false,
            scroll: false,
            covered: menu.is_some(),
            menu,
        });
        app.update();
    }

    fn refuse(app: &mut App, id: u32, reason: ShopRefusal) {
        app.world_mut()
            .send_event(SystemApi::SetShopRequestRefused(SetShopRequestRefused {
                id,
                reason,
            }));
        app.update();
    }

    /// The `ExplorerUiEventsResult` entries written to the scene.
    fn ui_events(app: &mut App, scene: Entity) -> usize {
        app.world_mut()
            .get_mut::<RendererSceneContext>(scene)
            .unwrap()
            .crdt_store
            .go
            .get(&SceneComponentId::EXPLORER_UI_EVENTS_RESULT)
            .and_then(|state| state.0.get(&SceneEntityId::ROOT))
            .map_or(0, |entries| entries.len())
    }

    #[test]
    fn a_shop_request_reaches_the_hud_with_its_section_and_opens_when_the_hud_shows_the_shop() {
        let (mut app, scene) = app();
        let mut hud = listen(&mut app);

        let mut response = ask(&mut app, scene, ExplorerUi::EuShopNames, 7);
        assert_eq!(hud.try_recv().unwrap().section, ShopSection::Names);
        assert!(response.try_recv().is_err());
        assert_eq!(ui_events(&mut app, scene), 0);

        shows(&mut app, Some(HudPanel::Shop));
        assert_eq!(response.try_recv(), Ok(OpenExplorerUiResult::Opened));
        assert_eq!(ui_events(&mut app, scene), 1);

        shows(&mut app, None);
        assert_eq!(ui_events(&mut app, scene), 2);
    }

    #[test]
    fn opening_spends_the_player_action() {
        let (mut app, scene) = app();
        let mut hud = listen(&mut app);
        let mut response = ask(&mut app, scene, ExplorerUi::EuShop, 1);
        let last_action = |app: &mut App| {
            app.world()
                .get::<RendererSceneContext>(scene)
                .unwrap()
                .last_action_event
        };
        assert!(last_action(&mut app).is_some());

        shows(&mut app, Some(HudPanel::Shop));
        assert_eq!(response.try_recv(), Ok(OpenExplorerUiResult::Opened));
        assert!(last_action(&mut app).is_none());

        // so once the player closes it, the same click cannot open it again
        shows(&mut app, None);
        let mut again = ask(&mut app, scene, ExplorerUi::EuShop, 2);
        assert_eq!(
            again.try_recv(),
            Ok(OpenExplorerUiResult::RejectedNoUserGesture)
        );
        assert!(hud.try_recv().is_ok());
        assert!(hud.try_recv().is_err());
    }

    #[test]
    fn the_release_of_the_click_is_spent_with_its_press() {
        let (mut app, scene) = app();
        let mut hud = listen(&mut app);
        // the scene asks on the press
        let mut response = ask(&mut app, scene, ExplorerUi::EuShop, 1);
        assert!(hud.try_recv().is_ok());

        // the release reaches the scene while the HUD is opening the page
        app.world_mut()
            .get_mut::<RendererSceneContext>(scene)
            .unwrap()
            .last_action_event = Some(0.05);
        shows(&mut app, Some(HudPanel::Shop));
        assert_eq!(response.try_recv(), Ok(OpenExplorerUiResult::Opened));

        // so the scene cannot ask again on that click, while the page shows or once it closes
        let mut while_open = ask(&mut app, scene, ExplorerUi::EuShop, 2);
        assert_eq!(
            while_open.try_recv(),
            Ok(OpenExplorerUiResult::RejectedNoUserGesture)
        );
        shows(&mut app, None);
        let mut after = ask(&mut app, scene, ExplorerUi::EuShop, 3);
        assert_eq!(
            after.try_recv(),
            Ok(OpenExplorerUiResult::RejectedNoUserGesture)
        );
        assert!(hud.try_recv().is_err());
    }

    #[test]
    fn a_refused_request_keeps_the_player_action() {
        let (mut app, scene) = app();
        let mut hud = listen(&mut app);
        let _first = ask(&mut app, scene, ExplorerUi::EuShop, 1);
        let id = hud.try_recv().unwrap().id;
        refuse(&mut app, id, ShopRefusal::Busy);

        let _second = ask(&mut app, scene, ExplorerUi::EuShop, 2);
        assert!(hud.try_recv().is_ok());
    }

    #[test]
    fn the_overview_request_names_the_overview() {
        let (mut app, scene) = app();
        let mut hud = listen(&mut app);
        let _response = ask(&mut app, scene, ExplorerUi::EuShop, 1);
        assert_eq!(hud.try_recv().unwrap().section, ShopSection::Overview);
    }

    #[test]
    fn without_a_hud_listening_the_shop_is_a_feature_this_client_lacks() {
        let (mut app, scene) = app();
        let mut response = ask(&mut app, scene, ExplorerUi::EuShop, 1);
        assert_eq!(
            response.try_recv(),
            Ok(OpenExplorerUiResult::RejectedFeatureDisabled)
        );
    }

    #[test]
    fn a_hud_without_the_shop_refuses_as_a_disabled_feature() {
        let (mut app, scene) = app();
        let mut hud = listen(&mut app);
        let mut response = ask(&mut app, scene, ExplorerUi::EuShop, 1);
        let id = hud.try_recv().unwrap().id;

        refuse(&mut app, id, ShopRefusal::Unavailable);
        assert_eq!(
            response.try_recv(),
            Ok(OpenExplorerUiResult::RejectedFeatureDisabled)
        );
        assert_eq!(ui_events(&mut app, scene), 0);
    }

    #[test]
    fn a_busy_hud_refuses_as_already_open_and_the_next_request_is_sent() {
        let (mut app, scene) = app();
        let mut hud = listen(&mut app);
        let mut response = ask(&mut app, scene, ExplorerUi::EuShop, 1);
        let id = hud.try_recv().unwrap().id;

        refuse(&mut app, id, ShopRefusal::Busy);
        assert_eq!(
            response.try_recv(),
            Ok(OpenExplorerUiResult::WasAlreadyOpen)
        );

        let _again = ask(&mut app, scene, ExplorerUi::EuShop, 2);
        assert_ne!(hud.try_recv().unwrap().id, id);
    }

    #[test]
    fn a_refusal_of_another_request_is_ignored() {
        let (mut app, scene) = app();
        let mut hud = listen(&mut app);
        let mut response = ask(&mut app, scene, ExplorerUi::EuShop, 1);
        let id = hud.try_recv().unwrap().id;

        refuse(&mut app, id.wrapping_add(1), ShopRefusal::Unavailable);
        assert!(response.try_recv().is_err());
    }

    #[test]
    fn the_shop_already_showing_is_already_open_without_asking_the_hud() {
        let (mut app, scene) = app();
        let mut hud = listen(&mut app);
        shows(&mut app, Some(HudPanel::Shop));

        let mut response = ask(&mut app, scene, ExplorerUi::EuShopNames, 1);
        assert_eq!(
            response.try_recv(),
            Ok(OpenExplorerUiResult::WasAlreadyOpen)
        );
        assert!(hud.try_recv().is_err());
    }

    #[test]
    fn a_second_request_while_one_waits_is_already_open() {
        let (mut app, scene) = app();
        let mut hud = listen(&mut app);
        let mut first = ask(&mut app, scene, ExplorerUi::EuShop, 1);
        let mut second = ask(&mut app, scene, ExplorerUi::EuShopNames, 2);

        assert_eq!(second.try_recv(), Ok(OpenExplorerUiResult::WasAlreadyOpen));
        assert!(first.try_recv().is_err());
        assert!(hud.try_recv().is_ok());
        assert!(hud.try_recv().is_err());
    }

    #[test]
    fn a_hud_that_goes_away_ends_the_waiting_shop_request() {
        let (mut app, scene) = app();
        let hud = listen(&mut app);
        let mut response = ask(&mut app, scene, ExplorerUi::EuShop, 1);

        drop(hud);
        app.update();
        assert_eq!(
            response.try_recv(),
            Ok(OpenExplorerUiResult::RejectedFeatureDisabled)
        );
    }

    #[test]
    fn a_hud_that_neither_shows_nor_refuses_is_already_open_after_the_wait() {
        let (mut app, scene) = app();
        let _hud = listen(&mut app);
        let mut response = ask(&mut app, scene, ExplorerUi::EuShop, 1);

        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(PENDING_TIMEOUT_SECS + 1.0));
        app.update();
        assert_eq!(
            response.try_recv(),
            Ok(OpenExplorerUiResult::WasAlreadyOpen)
        );
    }

    #[test]
    fn a_prompt_allowed_after_the_hud_went_away_is_a_disabled_feature() {
        let (mut app, scene) = app();
        let hud = listen(&mut app);
        app.world_mut()
            .resource_mut::<AppConfig>()
            .default_permissions
            .insert(PermissionType::OpenExplorerUi, PermissionValue::Ask);
        let mut response = ask(&mut app, scene, ExplorerUi::EuShop, 1);
        assert!(response.try_recv().is_err());

        drop(hud);
        let prompt = app
            .world_mut()
            .resource_mut::<PermissionManager>()
            .pending
            .pop_front()
            .unwrap();
        prompt.sender.send(true);
        app.update();
        assert_eq!(
            response.try_recv(),
            Ok(OpenExplorerUiResult::RejectedFeatureDisabled)
        );
    }

    #[test]
    fn the_state_names_the_waiting_request_and_the_last_verdict() {
        let (mut app, scene) = app();
        let mut hud = listen(&mut app);
        let _response = ask(&mut app, scene, ExplorerUi::EuShopNames, 7);
        let id = hud.try_recv().unwrap().id;

        let hash = |_| json!(HASH);
        let waiting = app
            .world_mut()
            .resource_mut::<ExplorerUiState>()
            .snapshot(0, hash);
        assert_eq!(
            (&waiting["keyListeners"], &waiting["shopListeners"]),
            (&json!(0), &json!(1))
        );
        assert_eq!(
            waiting["pending"],
            json!({ "ui": "EU_SHOP_NAMES", "scene": HASH, "requestId": 7 })
        );
        assert!(waiting["open"].is_null());
        assert!(waiting["unavailable"]["open"].is_string());

        refuse(&mut app, id, ShopRefusal::Unavailable);
        let refused = app
            .world_mut()
            .resource_mut::<ExplorerUiState>()
            .snapshot(0, hash);
        assert!(refused["pending"].is_null());
        assert_eq!(
            refused["last"],
            json!({ "ui": "EU_SHOP_NAMES", "verdict": "RejectedFeatureDisabled" })
        );
    }
}
