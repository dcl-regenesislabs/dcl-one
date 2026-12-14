#![forbid(unsafe_code)]

pub mod bound_node;
pub mod button;
pub mod color_picker;
pub mod combo_box;
pub mod dui_utils;
pub mod focus;
pub mod interact_sounds;
pub mod interact_style;
pub mod nine_slice;
pub mod scrollable;
pub mod spinner;
pub mod stretch_uvs_image;
pub mod text_entry;
pub mod text_size;
pub mod toggle;
pub mod ui_actions;
pub mod ui_builder;

use std::{any::type_name, marker::PhantomData};

use std::sync::Arc;

use bevy::{
    asset::{DependencyLoadState, LoadState, RecursiveDependencyLoadState},
    ecs::{schedule::ScheduleConfigs, system::ScheduleSystem},
    platform::collections::{HashMap, HashSet},
    prelude::*,
    state::state::FreelyMutableState,
    text::{
        cosmic_text::fontdb::{Database, Source},
        CosmicFontSystem,
    },
};
use bevy_dui::{DuiNodeList, DuiPlugin, DuiRegistry};
use bound_node::BoundedNodePlugin;
use button::{DuiButtonSetTemplate, DuiButtonTemplate, DuiTabGroupTemplate};
use color_picker::ColorPickerPlugin;
use combo_box::ComboBoxPlugin;
use interact_sounds::InteractSoundsPlugin;
use nine_slice::Ui9SlicePlugin;
use once_cell::sync::OnceCell;

use common::{sets::SetupSets, structs::TextStyle};
use spinner::SpinnerPlugin;
use stretch_uvs_image::StretchUvsImagePlugin;
use text_entry::TextEntryPlugin;
use text_size::TextSizePlugin;
use toggle::TogglePlugin;

use self::{
    focus::FocusPlugin, interact_style::InteractStylePlugin, scrollable::ScrollablePlugin,
    ui_actions::UiActionPlugin,
};

pub static TITLE_TEXT_STYLE: OnceCell<TextStyle> = OnceCell::new();
pub static BODY_TEXT_STYLE: OnceCell<TextStyle> = OnceCell::new();
pub static HOVER_TEXT_STYLE: OnceCell<[TextStyle; 10]> = OnceCell::new();

pub static FONTS: OnceCell<HashMap<(FontName, WeightName), Handle<Font>>> = OnceCell::new();

/// The colour emoji font every text falls back to, for text that is emoji alone: laid out in
/// another font, an emoji whose base character that font has (©, ™, ‼) is drawn from it, in
/// one colour. It is made at startup.
#[derive(Resource)]
pub struct EmojiFont(pub Handle<Font>);

#[derive(PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Clone, Copy)]
pub enum FontName {
    Mono,
    /// Noto Sans: the engine's own UI.
    Sans,
    Serif,
    /// The sans-serif family of scene text: Inter at its 24 pt optical size. `Regular` is
    /// Inter SemiBold, a step heavier than its name, and `Bold` is Inter Bold, with their
    /// italics.
    SceneSans,
}

#[derive(PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Clone, Copy)]
pub enum WeightName {
    Regular,
    Bold,
    Italic,
    BoldItalic,
}

/// Scale factor applied to SDK font sizes to match the reference renderer.
pub const FONT_SIZE_SCALE: f32 = 0.95;

pub fn user_font(name: FontName, weight: WeightName) -> Handle<Font> {
    FONTS.get().unwrap().get(&(name, weight)).unwrap().clone()
}

const TEXT_FACES: [((FontName, WeightName), &[u8]); 14] = {
    use FontName::*;
    use WeightName::*;
    [
        (
            (Mono, Regular),
            include_bytes!("fonts/NotoSansMono-Regular.ttf"),
        ),
        ((Mono, Bold), include_bytes!("fonts/NotoSansMono-Bold.ttf")),
        (
            (Sans, Regular),
            include_bytes!("fonts/NotoSans-Regular.ttf"),
        ),
        ((Sans, Bold), include_bytes!("fonts/NotoSans-Bold.ttf")),
        ((Sans, Italic), include_bytes!("fonts/NotoSans-Italic.ttf")),
        (
            (Sans, BoldItalic),
            include_bytes!("fonts/NotoSans-BoldItalic.ttf"),
        ),
        (
            (Serif, Regular),
            include_bytes!("fonts/NotoSerif-Regular.ttf"),
        ),
        ((Serif, Bold), include_bytes!("fonts/NotoSerif-Bold.ttf")),
        (
            (Serif, Italic),
            include_bytes!("fonts/NotoSerif-Italic.ttf"),
        ),
        (
            (Serif, BoldItalic),
            include_bytes!("fonts/NotoSerif-BoldItalic.ttf"),
        ),
        // after the Noto faces. For a glyph a text's own face lacks, cosmic-text tries the faces
        // nearest the asked weight first, and by face id among those: Inter comes after the Noto
        // faces at its weight distance and before every face further off. In bold text of any
        // family, Inter Bold so fills a gap before a regular face or the colour emoji face does
        (
            (SceneSans, Regular),
            include_bytes!("fonts/Inter_24pt-SemiBold.ttf"),
        ),
        (
            (SceneSans, Bold),
            include_bytes!("fonts/Inter_24pt-Bold.ttf"),
        ),
        (
            (SceneSans, Italic),
            include_bytes!("fonts/Inter_24pt-SemiBoldItalic.ttf"),
        ),
        (
            (SceneSans, BoldItalic),
            include_bytes!("fonts/Inter_24pt-BoldItalic.ttf"),
        ),
    ]
};

type FaceData = Arc<Vec<u8>>;

/// Registers the built-in faces and returns the bytes of those that are `Font` assets: the
/// colour emoji font and each text face.
///
/// Load order is fallback priority: for a character the text's own face lacks, cosmic-text
/// ends by trying the faces of the text's style, nearest weight first and then in face id
/// order, which is load order. So the emoji font keeps what it shares with a text face (☑),
/// a text face falls back to another text face (→ in Noto Sans comes from Noto Sans Mono), and
/// Noto Sans Symbols 2 draws only what none of them has (☐). On Linux cosmic-text's own list
/// comes first: Noto Sans, Noto Sans Mono, then Noto Color Emoji.
///
/// The Symbols 2 file is a subset of U+2190-21FF, U+2300-23FF, U+25A0-27BF and U+2B00-2BFF
/// without the 17 characters Inter has (⇧ ⇪ ⌘ ⌥ ⌦ ⌧ ⌫ ⏎ ★ ☆ ♡ ✓ ✗ ❖ ⬒ ⬓ ⬤): in regular
/// text Symbols 2 is nearer in weight than Inter SemiBold and would take them from it.
/// `pyftsubset --layout-features='*' --unicodes=U+2190-21E6,U+21E8-21E9,U+21EB-21FF,
/// U+2300-2317,U+2319-2324,U+2328-232A,U+232C-23CD,U+23CF-23FF,U+25A0-2604,U+2607-2660,
/// U+2662-2712,U+2714-2716,U+2718-2755,U+2757-27BF,U+2B00-2B11,U+2B14-2B23,U+2B25-2BFF`.
fn register_faces(db: &mut Database) -> (FaceData, Vec<((FontName, WeightName), FaceData)>) {
    let mut load = |bytes: &[u8]| {
        let data = Arc::new(bytes.to_vec());
        db.load_font_source(Source::Binary(data.clone()));
        data
    };
    let emoji = load(include_bytes!("NotoColorEmoji.ttf"));
    let text = TEXT_FACES
        .iter()
        .map(|(key, bytes)| (*key, load(bytes)))
        .collect();
    db.load_font_source(Source::Binary(Arc::new(include_bytes!(
        "fonts/NotoSansSymbols2-Regular.ttf"
    ))));
    (emoji, text)
}

/// Create the SDK font assets from the embedded font files and register them with the
/// cosmic font system, synchronously, so they exist for any text from the first frame.
/// Returns the colour emoji font.
///
/// Fonts otherwise enter the font db only when a span first uses them, and cosmic-text
/// caches a text's glyph fallback until the text changes, so text shaped before its
/// fallback faces exist keeps the wrong glyphs (e.g. U+25BC ▼ resolving to the emoji face).
/// Registering every built-in first also gives them the lowest face ids, which cosmic-text
/// prefers among equal fallback matches, ahead of any scene font. (bevy registers the asset
/// again when text first uses it, sharing the same bytes; the copy registered here wins.)
pub fn init_fonts(fonts: &mut Assets<Font>, font_system: &mut CosmicFontSystem) -> Handle<Font> {
    use FontName::*;
    use WeightName::*;
    let (emoji, text) = register_faces(font_system.db_mut());
    let mut handles: HashMap<_, _> = text
        .into_iter()
        .map(|(key, data)| (key, fonts.add(Font { data })))
        .collect();
    // Noto Sans Mono has no italic faces
    handles.insert((Mono, Italic), handles[&(Mono, Regular)].clone());
    handles.insert((Mono, BoldItalic), handles[&(Mono, Bold)].clone());
    let _ = FONTS.set(handles);
    fonts.add(Font { data: emoji })
}

pub struct UiCorePlugin;

impl Plugin for UiCorePlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(DuiPlugin);
        app.add_plugins(BoundedNodePlugin);
        app.add_plugins(UiActionPlugin);
        app.add_plugins(FocusPlugin);
        app.add_plugins(InteractStylePlugin);
        app.add_plugins(InteractSoundsPlugin);
        app.add_plugins(ScrollablePlugin);
        app.add_plugins(Ui9SlicePlugin);
        app.add_plugins(StretchUvsImagePlugin);
        app.add_plugins(TogglePlugin);
        app.add_plugins(TextSizePlugin);
        app.add_plugins(ComboBoxPlugin);
        app.add_plugins(TextEntryPlugin);
        app.add_plugins(SpinnerPlugin);
        app.add_plugins(ColorPickerPlugin);
        app.init_state::<State>();
        app.init_resource::<StateTracker<State>>();
        app.add_systems(Startup, setup.in_set(SetupSets::Init));
        app.add_systems(
            Update,
            StateTracker::<State>::transition_when_finished(State::Ready)
                .run_if(in_state(State::Loading)),
        );
    }
}

fn setup(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    mut tracker: ResMut<StateTracker<State>>,
    mut dui: ResMut<DuiRegistry>,
    mut font_system: ResMut<CosmicFontSystem>,
    mut fonts: ResMut<Assets<Font>>,
) {
    commands.insert_resource(EmojiFont(init_fonts(&mut fonts, &mut font_system)));

    // tracker.load_asset(asset_server.load_folder("ui"));
    tracker.load_asset(asset_server.load::<DuiNodeList>("embedded://ui/avatar.dui"));
    tracker.load_asset(asset_server.load::<DuiNodeList>("embedded://ui/button.dui"));
    tracker.load_asset(asset_server.load::<DuiNodeList>("embedded://ui/change-realm.dui"));
    tracker.load_asset(asset_server.load::<DuiNodeList>("embedded://ui/chat.dui"));
    tracker.load_asset(asset_server.load::<DuiNodeList>("embedded://ui/combo.dui"));
    tracker.load_asset(asset_server.load::<DuiNodeList>("embedded://ui/dialog.dui"));
    tracker.load_asset(asset_server.load::<DuiNodeList>("embedded://ui/fullscreen-block.dui"));
    tracker.load_asset(asset_server.load::<DuiNodeList>("embedded://ui/login.dui"));
    tracker.load_asset(asset_server.load::<DuiNodeList>("embedded://ui/minimap.dui"));
    tracker.load_asset(asset_server.load::<DuiNodeList>("embedded://ui/motd.dui"));
    tracker.load_asset(asset_server.load::<DuiNodeList>("embedded://ui/nft-dialog.dui"));
    tracker.load_asset(asset_server.load::<DuiNodeList>("embedded://ui/oow.dui"));
    tracker.load_asset(asset_server.load::<DuiNodeList>("embedded://ui/spinner.dui"));
    tracker.load_asset(asset_server.load::<DuiNodeList>("embedded://ui/tracker.dui"));
    tracker.load_asset(asset_server.load::<DuiNodeList>("embedded://ui/utils.dui"));

    // tracker.load_asset(asset_server.load_folder("embedded://images"));

    dui.register_template("button", DuiButtonTemplate);
    dui.register_template("button-set", DuiButtonSetTemplate);
    dui.register_template("tab-group", DuiTabGroupTemplate);

    TITLE_TEXT_STYLE
        .set((
            TextFont {
                font: user_font(FontName::Sans, WeightName::Bold),
                font_size: 35.0 / 1.3,
                ..Default::default()
            },
            TextColor(Color::BLACK),
        ))
        .unwrap();
    BODY_TEXT_STYLE
        .set((
            TextFont {
                font: user_font(FontName::Sans, WeightName::Regular),
                font_size: 25.0 / 1.3,
                ..Default::default()
            },
            TextColor(Color::BLACK),
        ))
        .unwrap();
    HOVER_TEXT_STYLE
        .set(
            (0..10)
                .map(|i| {
                    (
                        TextFont {
                            font: user_font(FontName::Sans, WeightName::Bold),
                            font_size: 25.0 / 1.3,
                            ..Default::default()
                        },
                        TextColor(Color::srgba(1.0, 1.0, 1.0, i as f32 / 9.0)),
                    )
                })
                .collect::<Vec<_>>()
                .try_into()
                .unwrap(),
        )
        .unwrap();
}

#[derive(States, Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum State {
    #[default]
    Loading,
    Ready,
}

// state tracker, allows running several systems until completed, then switching to a new state
#[derive(Resource, Default)]
pub struct StateTracker<S: States + FreelyMutableState> {
    assets: HashSet<UntypedHandle>,
    systems: HashMap<&'static str, bool>,
    _p: PhantomData<fn() -> S>,
}

impl<S: States + FreelyMutableState> StateTracker<S> {
    pub fn load_asset<A: Asset>(&mut self, h: Handle<A>) {
        self.assets.insert(h.untyped());
    }

    // run the system every tick until it returns false
    pub fn run_while<M, F: IntoSystem<(), bool, M>>(f: F) -> ScheduleConfigs<ScheduleSystem> {
        let update_cond = move |In(retain): In<bool>, mut slf: ResMut<Self>| {
            slf.systems.insert(type_name::<F>(), !retain);
        };

        let check_cond = |slf: Res<Self>| {
            !slf.systems
                .get(type_name::<F>())
                .copied()
                .unwrap_or_default()
        };

        f.pipe(update_cond).run_if(check_cond)
    }

    // transition when all assets are loaded and all systems are finished
    pub fn transition_when_finished(next: S) -> ScheduleConfigs<ScheduleSystem> {
        let system = move |slf: Res<StateTracker<S>>,
                           asset_server: Res<AssetServer>,
                           mut next_state: ResMut<NextState<S>>| {
            if slf.assets.iter().all(|a| {
                matches!(
                    asset_server.get_load_states(a.id()),
                    Some((
                        LoadState::Loaded,
                        DependencyLoadState::Loaded,
                        RecursiveDependencyLoadState::Loaded,
                    ))
                )
            }) && slf.systems.values().all(|v| *v)
            {
                next_state.set(next.clone())
            }
        };

        system.into_configs()
    }
}

#[cfg(test)]
mod tests {
    use bevy::text::cosmic_text::{
        fontdb::Database, Attrs, Buffer, Family, FontSystem, Metrics, Shaping, Weight,
    };

    use super::register_faces;

    fn faces_of(text: &str, family: &str, attrs: Attrs) -> Vec<(char, String)> {
        let mut db = Database::new();
        register_faces(&mut db);
        let mut font_system = FontSystem::new_with_locale_and_db("en-US".into(), db);
        let mut buffer = Buffer::new(&mut font_system, Metrics::new(16.0, 20.0));
        buffer.set_text(
            &mut font_system,
            text,
            attrs.family(Family::Name(family)),
            Shaping::Advanced,
        );
        buffer.shape_until_scroll(&mut font_system, false);
        let runs = buffer.layout_runs().collect::<Vec<_>>();
        runs.iter()
            .flat_map(|run| run.glyphs.iter())
            .filter(|glyph| glyph.glyph_id != 0)
            .map(|glyph| {
                let face = font_system.db().face(glyph.font_id).unwrap();
                (
                    text[glyph.start..glyph.end].chars().next().unwrap(),
                    face.families[0].0.clone(),
                )
            })
            .collect()
    }

    fn assert_faces(text: &str, family: &str, weights: [Weight; 2], expected: &[(&str, &str)]) {
        for weight in weights {
            let faces = faces_of(text, family, Attrs::new().weight(weight));
            for (chars, expected) in expected {
                for c in chars.chars() {
                    let face = faces.iter().find(|(f, _)| *f == c).map(|(_, n)| n.as_str());
                    assert_eq!(
                        face,
                        Some(*expected),
                        "{c} in {family} {weight:?}: {faces:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_emoji_font_keeps_what_it_shares_with_the_symbol_font() {
        assert_faces(
            "☐ ☑ ✔ 😀 👍 ⭐ 🆗",
            "Noto Sans",
            [Weight::NORMAL, Weight::BOLD],
            &[
                ("☐", "Noto Sans Symbols 2"),
                ("☑✔😀👍⭐🆗", "Noto Color Emoji"),
            ],
        );
        assert_faces(
            "☐ ☑ 😀",
            "Inter 24pt",
            [Weight::SEMIBOLD, Weight::BOLD],
            &[("☐", "Noto Sans Symbols 2"), ("☑😀", "Noto Color Emoji")],
        );
    }

    #[test]
    fn the_text_faces_keep_what_they_share_with_the_symbol_font() {
        assert_faces(
            "a → ≥ ─ ■ ▲ ◆",
            "Noto Sans",
            [Weight::NORMAL, Weight::BOLD],
            &[("a", "Noto Sans"), ("→≥─■▲◆", "Noto Sans Mono")],
        );
        for family in ["Noto Sans", "Noto Serif", "Noto Sans Mono"] {
            assert_faces(
                "⇧ ⇪ ⌘ ⌥ ⌦ ⌧ ⌫ ⏎ ★ ☆ ♡ ✓ ✗ ❖ ⬒ ⬓ ⬤",
                family,
                [Weight::NORMAL, Weight::BOLD],
                &[("⇧⇪⌘⌥⌦⌧⌫⏎★☆♡✓✗❖⬒⬓⬤", "Inter 24pt")],
            );
        }
    }
}
