use std::mem::ManuallyDrop;
use std::sync::mpsc;
use std::time::Duration;

use bevy::{
    platform::time::Instant,
    prelude::*,
    window::{PrimaryWindow, RawHandleWrapper},
    winit::DisplayHandleWrapper,
};
use common::structs::WaylandWindow;
use winit::{event_loop::OwnedDisplayHandle, raw_window_handle::RawDisplayHandle};

/// Maximum time `Drop` waits for clipboard workers to stop before detaching the display handle.
const CLOSE_WAIT: Duration = Duration::from_secs(1);

/// The session clipboard of a window on Wayland, for the engine and for the HUD page.
pub(crate) struct WaylandClipboardPlugin;

impl Plugin for WaylandClipboardPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, register_wayland_clipboard);
        #[cfg(feature = "react-hud-cef")]
        {
            let hud_wayland_ready = any_with_component::<WaylandWindow>
                .and(resource_exists::<crate::react_hud_cef::ReactHudCef>);
            app.add_systems(
                Update,
                (
                    hud::answer_deferred_clipboard_offers,
                    hud::start_paste,
                    hud::deliver_paste,
                )
                    .run_if(hud_wayland_ready),
            );
        }
    }
}

/// Present while the clipboard uses the primary window's Wayland display. It holds winit's handle
/// of that display, which keeps the connection open, and its drop ends the use: bevy's runner
/// clears the world when winit's event loop exits.
#[derive(Resource)]
struct WaylandClipboard {
    display: ManuallyDrop<OwnedDisplayHandle>,
}

/// Runs `close` on a helper thread and waits at most `wait` from entry.
///
/// `copypwasmta::clear_wayland_display` joins smithay-clipboard's worker threads synchronously
/// when dropping its writer and reader handles, so running it on a helper thread guarantees
/// shutdown never blocks past `wait`. Returns `true` only when `close` finished and returned
/// `true` within `wait`.
fn close_within(wait: Duration, close: impl FnOnce(Duration) -> bool + Send + 'static) -> bool {
    let deadline = Instant::now() + wait;
    let (tx, rx) = mpsc::sync_channel(1);
    let spawned = std::thread::Builder::new()
        .name("wayland-clipboard-close".into())
        .spawn(move || {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let _ = tx.send(close(remaining));
        });
    if spawned.is_err() {
        return false;
    }
    let remaining = deadline.saturating_duration_since(Instant::now());
    matches!(rx.recv_timeout(remaining), Ok(true))
}

impl Drop for WaylandClipboard {
    fn drop(&mut self) {
        if close_within(CLOSE_WAIT, copypwasmta::clear_wayland_display) {
            // SAFETY: `self` is being dropped, `display` is never accessed again, and
            // `clear_wayland_display` returned `true` so no worker still uses it.
            unsafe { ManuallyDrop::drop(&mut self.display) };
        } else {
            // A worker thread did not stop in time and may still use the display: keep winit's
            // handle alive for the rest of the process so `wl_display` is never freed under it.
            warn!(
                "[wayland-clipboard] clipboard shutdown did not finish within {}ms: keeping display open",
                CLOSE_WAIT.as_millis()
            );
        }
    }
}

/// Gives the clipboard the primary window's Wayland display once [`WaylandWindow`] is added by
/// `WaylandWindowPlugin`, so chat, text inputs and scene copies use that session's clipboard. A
/// window on X11 never gets [`WaylandWindow`], and the clipboard stays on X11.
fn register_wayland_clipboard(
    mut commands: Commands,
    window: Query<&RawHandleWrapper, (With<PrimaryWindow>, Added<WaylandWindow>)>,
    // absent in a run with no winit event loop
    display: Option<Res<DisplayHandleWrapper>>,
) {
    let (Ok(handle), Some(display)) = (window.single(), display) else {
        return;
    };
    if let RawDisplayHandle::Wayland(handle) = handle.get_display_handle() {
        // SAFETY: the pointer is the display of winit's Wayland connection. `WaylandClipboard`
        // holds winit's handle of that connection, which keeps the display open, and drops it
        // only after `clear_wayland_display` has returned `true` (meaning all workers stopped).
        if unsafe { copypwasmta::set_wayland_display(handle.display.as_ptr()) } {
            commands.insert_resource(WaylandClipboard {
                display: ManuallyDrop::new(display.0.clone()),
            });
        }
    }
}

#[cfg(all(test, feature = "react-hud-cef"))]
pub(crate) use hud::ClipboardOfferPending;
#[cfg(feature = "react-hud-cef")]
pub(crate) use hud::{copy_to_clipboard, handle_engine_clipboard, ClipboardThroughEngine};

/// The HUD page's copies and pastes. Its webview draws offscreen, and on Wayland a client with no
/// focused surface can neither set nor read the session's clipboard: the engine does both for it.
/// On X11 the webview's own clipboard works, and nothing here runs.
#[cfg(feature = "react-hud-cef")]
mod hud {
    use std::time::Duration;

    use bevy::{
        platform::{collections::HashSet, time::Instant},
        prelude::*,
        tasks::IoTaskPool,
        winit::RawWinitWindowEvent,
    };
    use cef_offscreen::prelude::HostEmitEvent;
    use common::{
        rpc::{RpcResultReceiver, RpcResultSender},
        structs::{CursorLocks, OutOfWorld, PrimaryUser},
    };
    use copypwasmta::{ClipboardContext, ClipboardProvider};
    use input_manager::{InputPriorities, InputPriority, InputType};
    use winit::{
        event::WindowEvent,
        keyboard::{Key, KeyCode, NamedKey, PhysicalKey},
    };

    use crate::react_hud_cef::ReactHudCef;

    /// A text that the clipboard gives later than this after the key is not typed: the user has
    /// moved on, and it would land in another field.
    const PASTE_TIME_LIMIT: Duration = Duration::from_secs(2);

    /// Upper bound on clipboard text forwarded to the HUD page over CEF IPC.
    const MAX_PASTE_BYTES: usize = 1024 * 1024;

    fn is_empty_clipboard_error(err: &(dyn std::error::Error + 'static)) -> bool {
        err.downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound)
            || err.to_string().to_ascii_lowercase().contains("empty")
    }

    /// Marker set when the designated HUD webview asked for `engineClipboard` before the primary
    /// window had [`WaylandWindow`](common::structs::WaylandWindow); answered once it has.
    #[derive(Component)]
    pub(crate) struct ClipboardOfferPending;

    /// On the designated HUD webview whose page asked to copy and paste through the engine.
    #[derive(Component, Default)]
    pub(crate) struct ClipboardThroughEngine {
        next_paste_id: u64,
        /// The paste under way: its correlation id, when its key was pressed, and the clipboard's
        /// text to come. One at a time.
        paste: Option<(u64, Instant, RpcResultReceiver<String>)>,
    }

    #[cfg(test)]
    impl ClipboardThroughEngine {
        pub(crate) fn with_pending_paste_for_test(id: u64, rx: RpcResultReceiver<String>) -> Self {
            Self {
                next_paste_id: id,
                paste: Some((id, Instant::now(), rx)),
            }
        }

        pub(crate) fn has_pending_paste_for_test(&self) -> bool {
            self.paste.is_some()
        }
    }

    fn emit_engine_clipboard(commands: &mut Commands, page: Entity, has_route: bool) {
        if !has_route {
            commands
                .entity(page)
                .insert(ClipboardThroughEngine::default());
        }
        commands.entity(page).remove::<ClipboardOfferPending>();
        commands.trigger_targets(
            HostEmitEvent {
                id: "engineClipboard".to_string(),
                payload: String::new(),
            },
            page,
        );
    }

    /// Handles the HUD's `engineClipboard` capability handshake from `react_hud_cef::on_page_envelope`.
    pub(crate) fn handle_engine_clipboard(
        page: Entity,
        wayland_active: bool,
        has_route: bool,
        commands: &mut Commands,
    ) {
        if wayland_active {
            // Preserve an existing `ClipboardThroughEngine` (and any in-flight paste) on
            // duplicate handshakes from the same HUD document.
            emit_engine_clipboard(commands, page, has_route);
        } else {
            // The page booted before the primary window had `WaylandWindow`: remember the
            // request. `answer_deferred_clipboard_offers` replies once the marker exists, and
            // never on X11.
            commands.entity(page).insert(ClipboardOfferPending);
        }
    }

    /// Writes text from the HUD's `copyToClipboard` message to the Wayland clipboard on `IoTaskPool`.
    pub(crate) fn copy_to_clipboard(text: &str) {
        let text = text.to_owned();
        IoTaskPool::get()
            .spawn(async move {
                let copied = match ClipboardContext::new() {
                    Ok(mut ctx) => ctx.set_contents(text).await.map_err(|e| e.to_string()),
                    Err(e) => Err(e.to_string()),
                };
                if let Err(e) = copied {
                    warn!("[wayland-clipboard] could not copy the HUD's text: {e}");
                }
            })
            .detach();
    }

    /// Completes any `engineClipboard` handshake that arrived before the primary window had
    /// `WaylandWindow`. Never runs on X11 because no window has that marker there.
    pub(super) fn answer_deferred_clipboard_offers(
        hud: Res<ReactHudCef>,
        pending: Query<Has<ClipboardThroughEngine>, With<ClipboardOfferPending>>,
        mut commands: Commands,
    ) {
        let page = hud.hud();
        if let Ok(has_route) = pending.get(page) {
            emit_engine_clipboard(&mut commands, page, has_route);
        }
    }

    fn is_paste_key(
        physical: Option<KeyCode>,
        logical: &Key,
        ctrl: bool,
        shift: bool,
        alt: bool,
    ) -> bool {
        if alt {
            return false;
        }
        match logical {
            Key::Character(ch) if ch.eq_ignore_ascii_case("v") || ch == "\u{16}" => ctrl,
            // ASCII characters other than 'v'/'V' (for example '.' at physical KeyV on Dvorak)
            // belong to that layout's logical key, not paste. Non-ASCII layouts (Cyrillic, Greek,
            // etc.) fall back to physical KeyV, matching Blink.
            Key::Character(ch) if ch.is_ascii() => false,
            Key::Character(_) => ctrl && physical == Some(KeyCode::KeyV),
            Key::Named(NamedKey::Insert) => shift && !ctrl,
            Key::Unidentified(_) => match physical {
                Some(KeyCode::KeyV) => ctrl,
                Some(KeyCode::Insert) => shift && !ctrl,
                _ => false,
            },
            _ => false,
        }
    }

    /// Whether these keys, each with whether it went down, hold a paste in their order. Blink's
    /// paste keys on Linux are Ctrl+V (matched by logical key, with non-ASCII physical KeyV
    /// fallback), with Shift too (paste as plain text), and Shift+Insert. `held` keeps the
    /// modifier keys that are down from one call to the next. `ButtonInput` does not serve here:
    /// it holds the state at the end of a frame, and a chord inside one slow frame is gone from it.
    fn holds_paste<'a>(
        events: impl IntoIterator<Item = (Option<KeyCode>, &'a Key, bool)>,
        held: &mut HashSet<KeyCode>,
    ) -> bool {
        use KeyCode::{AltLeft, AltRight, ControlLeft, ControlRight, ShiftLeft, ShiftRight};
        let mut paste = false;
        for (physical, logical, pressed) in events {
            if let Some(
                code @ (ControlLeft | ControlRight | ShiftLeft | ShiftRight | AltLeft | AltRight),
            ) = physical
            {
                if pressed {
                    held.insert(code);
                } else {
                    held.remove(&code);
                }
                continue;
            }
            if pressed {
                let down = |left, right| held.contains(&left) || held.contains(&right);
                let ctrl = down(ControlLeft, ControlRight);
                let shift = down(ShiftLeft, ShiftRight);
                let alt = down(AltLeft, AltRight);
                paste |= is_paste_key(physical, logical, ctrl, shift, alt);
            }
        }
        paste
    }

    /// Whether a paste shortcut on the window should read the clipboard for the HUD webview.
    ///
    /// Rejects pastes when the cursor is locked to the 3D scene, when an engine text input
    /// (console / Bevy UI) or key-bind capture owns the keyboard, or when the player is in-world
    /// without a focused HUD text field or active HUD overlay.
    fn hud_accepts_paste(
        priorities: &InputPriorities,
        cursor_locks: &CursorLocks,
        in_world: bool,
    ) -> bool {
        if !cursor_locks.0.is_empty() {
            return false;
        }
        // `UiText > TextEntry`, so check `TextEntry` membership directly rather than `get()`.
        // Also reject `CancelFocus` / `BindInput` on either `InputType::All` or `Keyboard`.
        if priorities.has(InputType::Keyboard, InputPriority::TextEntry)
            || priorities.has(InputType::All, InputPriority::TextEntry)
            || priorities.get(InputType::Keyboard) >= InputPriority::CancelFocus
            || priorities.get(InputType::All) >= InputPriority::CancelFocus
        {
            return false;
        }
        if priorities.has(InputType::Keyboard, InputPriority::UiText) {
            return true;
        }
        // Pre-world (login screen, before the bridge scene drives `uiFocus`): the fullscreen HUD
        // owns the window. In-world, a HUD text field (`UiText`) or active HUD surface (`Ui`)
        // must hold focus.
        !in_world || priorities.has(InputType::All, InputPriority::Ui)
    }

    /// Returns `true` when `start_paste` should allocate an id and spawn a clipboard read.
    /// The page anchors pastes on `pasteStart(id)` alone, so rejected or overlapping keys emit
    /// nothing and cannot stall subsequent pastes.
    fn should_start_paste(
        page: &ClipboardThroughEngine,
        priorities: &InputPriorities,
        cursor_locks: &CursorLocks,
        in_world: bool,
    ) -> bool {
        if !hud_accepts_paste(priorities, cursor_locks, in_world) {
            return false;
        }
        if page.paste.is_some() {
            debug!("[wayland-clipboard] a paste is under way: this one is dropped");
            return false;
        }
        true
    }

    /// Reads the clipboard for the HUD page when the user presses a paste key while the HUD has
    /// focus. It reads the keys of winit's window, not bevy's key events: the console writes those
    /// too (`/press_key`), and the page can run a console command, so a key event is not proof of
    /// the user's key. The webview gets the same key (`cef_offscreen` forwards every key), and the
    /// page's bridge stops Blink's own paste, which has no clipboard to read here.
    pub(super) fn start_paste(
        mut window_events: EventReader<RawWinitWindowEvent>,
        mut held: Local<HashSet<KeyCode>>,
        hud: Res<ReactHudCef>,
        priorities: Res<InputPriorities>,
        cursor_locks: Res<CursorLocks>,
        in_world_players: Query<(), (With<PrimaryUser>, Without<OutOfWorld>)>,
        mut pages: Query<&mut ClipboardThroughEngine>,
        mut commands: Commands,
    ) {
        let mut pasted = false;
        for event in window_events.read() {
            match &event.event {
                // key releases can go missing with the focus
                WindowEvent::Focused(false) => held.clear(),
                WindowEvent::KeyboardInput { event: key, .. } => {
                    let physical = match key.physical_key {
                        PhysicalKey::Code(code) => Some(code),
                        PhysicalKey::Unidentified(_) => None,
                    };
                    pasted |= holds_paste(
                        [(physical, &key.logical_key, key.state.is_pressed())],
                        &mut held,
                    );
                }
                _ => {}
            }
        }
        if !pasted {
            return;
        }
        let page_entity = hud.hud();
        let Ok(mut page) = pages.get_mut(page_entity) else {
            return;
        };
        let in_world = !in_world_players.is_empty();
        if !should_start_paste(&page, &priorities, &cursor_locks, in_world) {
            return;
        }
        page.next_paste_id += 1;
        let id = page.next_paste_id;
        commands.trigger_targets(
            HostEmitEvent {
                id: "pasteStart".to_string(),
                payload: id.to_string(),
            },
            page_entity,
        );
        let (sx, rx) = RpcResultSender::channel();
        IoTaskPool::get()
            .spawn(async move {
                let mut ctx = match ClipboardContext::new() {
                    Ok(ctx) => ctx,
                    Err(e) => {
                        warn!("[wayland-clipboard] could not read the clipboard: {e}");
                        return;
                    }
                };
                match ctx.get_contents().await {
                    Ok(text) => sx.send(text),
                    Err(e) if is_empty_clipboard_error(e.as_ref()) => {
                        debug!("[wayland-clipboard] clipboard is empty: {e}");
                    }
                    Err(e) => warn!("[wayland-clipboard] could not read the clipboard: {e}"),
                }
            })
            .detach();
        page.paste = Some((id, Instant::now(), rx));
    }

    /// Sends the text of a paste to the HUD page's main frame, where the bridge types it into the
    /// field that asked. A paste with no text (empty clipboard, error, or time limit reached)
    /// notifies the bridge via `pasteEnd` with the same correlation id so the pending gesture
    /// clears immediately without affecting any later gesture.
    pub(super) fn deliver_paste(
        hud: Res<ReactHudCef>,
        mut pages: Query<&mut ClipboardThroughEngine>,
        mut commands: Commands,
    ) {
        let page_entity = hud.hud();
        let Ok(mut page) = pages.get_mut(page_entity) else {
            return;
        };
        let Some((id, started, text)) = &mut page.paste else {
            return;
        };
        let id = *id;
        let in_time = started.elapsed() <= PASTE_TIME_LIMIT;
        let text = match text.poll_once() {
            Ok(None) if in_time => return,
            Ok(Some(text)) if in_time && text.len() <= MAX_PASTE_BYTES => Some(text),
            Ok(Some(text)) if in_time => {
                warn!(
                    "[wayland-clipboard] clipboard text ({} bytes) exceeds {} byte limit: dropping HUD paste",
                    text.len(),
                    MAX_PASTE_BYTES
                );
                None
            }
            Ok(None) => {
                warn!(
                    "[wayland-clipboard] clipboard read did not finish within {}ms: dropping HUD paste",
                    PASTE_TIME_LIMIT.as_millis()
                );
                None
            }
            Ok(Some(_)) => {
                debug!("[wayland-clipboard] the clipboard gave text too late to paste");
                None
            }
            Err(()) => None,
        };
        page.paste = None;
        let event = match text {
            Some(text) => HostEmitEvent {
                id: "paste".to_string(),
                payload: serde_json::json!({ "id": id, "text": text }).to_string(),
            },
            None => HostEmitEvent {
                id: "pasteEnd".to_string(),
                payload: id.to_string(),
            },
        };
        commands.trigger_targets(event, page_entity);
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        use bevy::input::{
            keyboard::{Key as BevyKey, KeyboardInput},
            ButtonState,
        };
        use KeyCode::{AltLeft, ControlLeft, ControlRight, Insert, KeyC, KeyV, Period, ShiftLeft};

        const PRESSED: bool = true;
        const RELEASED: bool = false;

        fn logical_for(code: KeyCode) -> Key {
            match code {
                ControlLeft | ControlRight => Key::Named(NamedKey::Control),
                ShiftLeft => Key::Named(NamedKey::Shift),
                AltLeft => Key::Named(NamedKey::Alt),
                KeyV => Key::Character("v".into()),
                KeyC => Key::Character("c".into()),
                Insert => Key::Named(NamedKey::Insert),
                Period => Key::Character(".".into()),
                _ => Key::Named(NamedKey::Space),
            }
        }

        fn paste(events: &[(KeyCode, bool)]) -> bool {
            let owned: Vec<(Option<KeyCode>, Key, bool)> = events
                .iter()
                .map(|&(code, pressed)| (Some(code), logical_for(code), pressed))
                .collect();
            holds_paste(
                owned.iter().map(|(c, k, p)| (*c, k, *p)),
                &mut HashSet::default(),
            )
        }

        #[derive(Resource, Default)]
        struct Answers(Vec<(String, String)>);

        /// The plugin as the app has it, on a window that is on Wayland or not, with one HUD webview.
        fn app(on_wayland: bool) -> (App, Entity) {
            let mut app = App::new();
            app.add_plugins(super::super::WaylandClipboardPlugin)
                .add_event::<RawWinitWindowEvent>()
                .init_resource::<InputPriorities>()
                .init_resource::<CursorLocks>()
                .init_resource::<Answers>()
                .add_observer(
                    |answer: Trigger<HostEmitEvent>, mut answers: ResMut<Answers>| {
                        answers
                            .0
                            .push((answer.event().id.clone(), answer.event().payload.clone()));
                    },
                );
            if on_wayland {
                app.world_mut().spawn(common::structs::WaylandWindow);
            }
            let page = app.world_mut().spawn_empty().id();
            app.insert_resource(ReactHudCef::for_test(page));
            (app, page)
        }

        #[test]
        fn rejected_or_overlapping_paste_does_not_start_a_new_read() {
            let empty_locks = CursorLocks::default();
            let mut locked = CursorLocks::default();
            locked.0.insert("camera");
            let mut hud_text = InputPriorities::default();
            hud_text.reserve(InputType::Keyboard, InputPriority::UiText);

            let idle = ClipboardThroughEngine::default();
            assert!(!should_start_paste(&idle, &hud_text, &locked, true));
            assert!(should_start_paste(&idle, &hud_text, &empty_locks, true));

            let (_tx, rx) = RpcResultSender::<String>::channel();
            let in_flight = ClipboardThroughEngine {
                next_paste_id: 1,
                paste: Some((1, Instant::now(), rx)),
            };
            assert!(!should_start_paste(
                &in_flight,
                &hud_text,
                &empty_locks,
                true
            ));
        }

        #[test]
        fn a_key_that_the_console_plays_starts_no_paste() {
            let (mut app, page) = app(true);
            app.add_event::<KeyboardInput>();
            app.world_mut()
                .entity_mut(page)
                .insert(ClipboardThroughEngine::default());
            for (key_code, logical_key) in [
                (
                    bevy::input::keyboard::KeyCode::ControlLeft,
                    BevyKey::Control,
                ),
                (
                    bevy::input::keyboard::KeyCode::KeyV,
                    BevyKey::Character("v".into()),
                ),
            ] {
                app.world_mut().send_event(KeyboardInput {
                    key_code,
                    logical_key,
                    state: ButtonState::Pressed,
                    text: None,
                    repeat: false,
                    window: page,
                });
            }
            app.update();
            let routed = app.world().get::<ClipboardThroughEngine>(page).unwrap();
            assert!(routed.paste.is_none());
            assert!(app.world().resource::<Answers>().0.is_empty());
        }

        #[test]
        fn a_completed_paste_delivers_correlated_json_payload() {
            let (mut app, page) = app(true);
            let (tx, rx) = RpcResultSender::<String>::channel();
            tx.send("hello".to_string());
            app.world_mut()
                .entity_mut(page)
                .insert(ClipboardThroughEngine {
                    next_paste_id: 7,
                    paste: Some((7, Instant::now(), rx)),
                });
            app.update();
            let routed = app.world().get::<ClipboardThroughEngine>(page).unwrap();
            assert!(routed.paste.is_none());
            let answers = &app.world().resource::<Answers>().0;
            assert_eq!(answers.len(), 1);
            assert_eq!(answers[0].0, "paste");
            let parsed: serde_json::Value = serde_json::from_str(&answers[0].1).unwrap();
            assert_eq!(parsed, serde_json::json!({ "id": 7, "text": "hello" }));
        }

        #[test]
        fn an_oversized_paste_is_dropped_and_notifies_bridge_with_id() {
            let (mut app, page) = app(true);
            let (tx, rx) = RpcResultSender::<String>::channel();
            tx.send("x".repeat(MAX_PASTE_BYTES + 1));
            app.world_mut()
                .entity_mut(page)
                .insert(ClipboardThroughEngine {
                    next_paste_id: 9,
                    paste: Some((9, Instant::now(), rx)),
                });
            app.update();
            let routed = app.world().get::<ClipboardThroughEngine>(page).unwrap();
            assert!(routed.paste.is_none());
            assert_eq!(
                app.world().resource::<Answers>().0,
                [("pasteEnd".to_string(), "9".to_string())]
            );
        }

        #[test]
        fn a_paste_with_no_text_at_the_time_limit_ends_and_notifies_bridge_with_id() {
            let (mut app, page) = app(true);
            // the read is still in progress: its sender lives
            let (_read, text) = RpcResultSender::<String>::channel();
            let started = Instant::now().checked_sub(PASTE_TIME_LIMIT * 2).unwrap();
            app.world_mut()
                .entity_mut(page)
                .insert(ClipboardThroughEngine {
                    next_paste_id: 3,
                    paste: Some((3, started, text)),
                });
            app.update();
            let routed = app.world().get::<ClipboardThroughEngine>(page).unwrap();
            assert!(routed.paste.is_none());
            assert_eq!(
                app.world().resource::<Answers>().0,
                [("pasteEnd".to_string(), "3".to_string())]
            );
        }

        #[test]
        fn hud_paste_focus_gate_checks_scene_engine_text_and_hud_focus() {
            let empty_locks = CursorLocks::default();
            let mut locked = CursorLocks::default();
            locked.0.insert("camera");

            let none = InputPriorities::default();
            let mut engine_text = InputPriorities::default();
            engine_text.reserve(InputType::Keyboard, InputPriority::TextEntry);
            let mut hud_text = InputPriorities::default();
            hud_text.reserve(InputType::Keyboard, InputPriority::UiText);
            let mut hud_panel = InputPriorities::default();
            hud_panel.reserve(InputType::All, InputPriority::Ui);

            // Pre-world login screen: allowed unless cursor locked or engine text entry active
            assert!(hud_accepts_paste(&none, &empty_locks, false));
            assert!(!hud_accepts_paste(&none, &locked, false));
            assert!(!hud_accepts_paste(&engine_text, &empty_locks, false));

            // In-world: blocked in 3D scene, cursor lock, or engine text entry; allowed for HUD
            assert!(!hud_accepts_paste(&none, &empty_locks, true));
            assert!(!hud_accepts_paste(&engine_text, &empty_locks, true));
            assert!(hud_accepts_paste(&hud_text, &empty_locks, true));
            assert!(hud_accepts_paste(&hud_panel, &empty_locks, true));
            assert!(!hud_accepts_paste(&hud_text, &locked, true));

            // Simultaneous TextEntry + UiText: engine text input wins even though UiText > TextEntry.
            let mut both_text = hud_text.clone();
            both_text.reserve(InputType::Keyboard, InputPriority::TextEntry);
            assert!(!hud_accepts_paste(&both_text, &empty_locks, true));
            assert!(!hud_accepts_paste(&both_text, &empty_locks, false));

            // TextEntry on InputType::All also wins over UiText.
            let mut all_text = hud_text.clone();
            all_text.reserve(InputType::All, InputPriority::TextEntry);
            assert!(!hud_accepts_paste(&all_text, &empty_locks, true));
            assert!(!hud_accepts_paste(&all_text, &empty_locks, false));

            // BindInput on InputType::All or Keyboard blocks HUD paste both pre-world and in-world.
            let mut bind_all = hud_text.clone();
            bind_all.reserve(InputType::All, InputPriority::BindInput);
            assert!(!hud_accepts_paste(&bind_all, &empty_locks, true));
            assert!(!hud_accepts_paste(&bind_all, &empty_locks, false));

            let mut bind_kbd = hud_text;
            bind_kbd.reserve(InputType::Keyboard, InputPriority::BindInput);
            assert!(!hud_accepts_paste(&bind_kbd, &empty_locks, true));
            assert!(!hud_accepts_paste(&bind_kbd, &empty_locks, false));
        }

        #[test]
        fn a_paste_is_ctrl_v_or_shift_insert() {
            assert!(paste(&[(ControlLeft, PRESSED), (KeyV, PRESSED)]));
            assert!(paste(&[
                (ControlRight, PRESSED),
                (ShiftLeft, PRESSED),
                (KeyV, PRESSED)
            ]));
            assert!(paste(&[(ShiftLeft, PRESSED), (Insert, PRESSED)]));

            assert!(!paste(&[(KeyV, PRESSED)]));
            assert!(!paste(&[(Insert, PRESSED)]));
            assert!(!paste(&[(ControlLeft, PRESSED), (KeyC, PRESSED)]));
            assert!(!paste(&[(ControlLeft, PRESSED), (KeyV, RELEASED)]));
            assert!(!paste(&[
                (ControlLeft, PRESSED),
                (AltLeft, PRESSED),
                (KeyV, PRESSED)
            ]));
            assert!(!paste(&[
                (ControlLeft, PRESSED),
                (ShiftLeft, PRESSED),
                (Insert, PRESSED)
            ]));
        }

        #[test]
        fn paste_matches_logical_v_for_dvorak_and_falls_back_to_physical_for_non_latin() {
            let ctrl = Key::Named(NamedKey::Control);
            let logical_v = Key::Character("v".into());
            let logical_dot = Key::Character(".".into());
            let cyrillic_m = Key::Character("м".into());

            // Dvorak: V sits on physical Period -> accepted.
            assert!(holds_paste(
                [
                    (Some(ControlLeft), &ctrl, PRESSED),
                    (Some(Period), &logical_v, PRESSED),
                ],
                &mut HashSet::default(),
            ));

            // Dvorak: physical KeyV is '.' -> rejected.
            assert!(!holds_paste(
                [
                    (Some(ControlLeft), &ctrl, PRESSED),
                    (Some(KeyV), &logical_dot, PRESSED),
                ],
                &mut HashSet::default(),
            ));

            // Non-Latin (Cyrillic): physical KeyV with non-ASCII logical char -> accepted.
            assert!(holds_paste(
                [
                    (Some(ControlLeft), &ctrl, PRESSED),
                    (Some(KeyV), &cyrillic_m, PRESSED),
                ],
                &mut HashSet::default(),
            ));
        }

        #[test]
        fn a_chord_inside_one_frame_is_a_paste_and_the_keys_keep_their_order() {
            assert!(paste(&[
                (ControlLeft, PRESSED),
                (KeyV, PRESSED),
                (KeyV, RELEASED),
                (ControlLeft, RELEASED),
            ]));
            assert!(!paste(&[
                (ControlLeft, PRESSED),
                (ControlLeft, RELEASED),
                (KeyV, PRESSED)
            ]));
            assert!(!paste(&[(KeyV, PRESSED), (ControlLeft, PRESSED)]));
        }

        #[test]
        fn a_modifier_stays_down_from_one_frame_to_the_next() {
            let ctrl = logical_for(ControlLeft);
            let v = logical_for(KeyV);
            let mut held = HashSet::default();
            assert!(!holds_paste(
                [(Some(ControlLeft), &ctrl, PRESSED)],
                &mut held
            ));
            assert!(holds_paste([(Some(KeyV), &v, PRESSED)], &mut held));
            assert!(!holds_paste(
                [(Some(ControlLeft), &ctrl, RELEASED)],
                &mut held
            ));
            assert!(!holds_paste([(Some(KeyV), &v, PRESSED)], &mut held));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_within_reports_a_clean_close_and_returns_while_a_close_hangs() {
        // Long enough that a stalled machine does not end the two closes that return at once.
        let wait = Duration::from_secs(60);
        assert!(close_within(wait, move |remaining| remaining <= wait));
        assert!(!close_within(wait, |_| false));

        // This close ends only when the test lets it, after `close_within` has returned.
        let (release, held) = mpsc::channel::<()>();
        let (ended, end) = mpsc::channel::<()>();
        let closed = close_within(Duration::from_millis(10), move |_| {
            let _ended = ended;
            let _ = held.recv();
            true
        });
        assert!(!closed);
        drop(release);
        // The helper thread drops its sender when the close returns: no thread is left waiting.
        assert_eq!(
            end.recv_timeout(wait),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }
}
