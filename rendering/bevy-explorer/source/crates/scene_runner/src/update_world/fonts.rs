//! Scene-selectable fonts.
//!
//! Text components carry an optional `font_src`. It is resolved, in order, as a file in the
//! scene's content map (a bare url also works via the content-file loader's url fallback),
//! then as a Google Fonts family name looked up through the Fontsource api, which serves
//! static per-weight ttfs from jsdelivr with no api key. If neither works the text renders
//! with the built-in family named by the `font` enum.
//!
//! Only the `latin` subset of a Fontsource family is loaded for now; other characters fall
//! through to the built-in fonts via glyph fallback.
//!
//! Chinese characters and kana are drawn from one more face, Noto Sans SC, which is fetched the
//! first time a text has one ([`SceneFontServer::cjk_face`]).
//!
//! Text is handed reserved handles which are filled once the source arrives, so a text
//! entity never has to be re-evaluated when a font lands or fails: bevy's text systems wait
//! for the handle to load, and on failure the handle is filled with the fallback font's data.
//!
//! Each family also reports [`FamilyMetrics`]: a default line height derived from its regular
//! face's vertical metrics, and the vertical padding a text block needs so glyph ink reaching
//! beyond the line box (deep descenders, tall swashes) is not clipped.

use std::{fmt::Display, path::PathBuf, time::Duration};

use anyhow::anyhow;
use bevy::{
    asset::LoadState,
    ecs::system::SystemParam,
    platform::collections::HashMap,
    prelude::*,
    tasks::{IoTaskPool, Task},
    text::Font,
};
use common::util::TaskCompat;
use dcl_component::proto_components::sdk::components::common::Font as ProtoFont;
use ipfs::{ipfs_path::IpfsPath, IpfsAssetServer};
use serde::Deserialize;
use ui_core::{user_font, EmojiFont, FontName, WeightName};

use crate::{renderer_context::RendererSceneContext, SceneSets};

pub struct SceneFontsPlugin;

impl Plugin for SceneFontsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<SceneFonts>();
        // before scene ui, so text waiting on a family rebuilds in the frame it lands
        app.add_systems(Update, update_scene_fonts.before(SceneSets::PostLoop));
    }
}

/// The font family a text component resolved to; created by [`SceneFontServer::family`] and
/// consumed by [`SceneFontServer::face`].
#[derive(Clone, Debug)]
pub enum TextFontFamily {
    Builtin(FontName),
    Scene {
        key: FamilyKey,
        scene_hash: String,
        fallback: FontName,
    },
}

/// Families are per scene entity, so a reloaded scene (same hash, new entity) starts afresh
/// and a family dies with its scene.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FamilyKey {
    scene: Entity,
    src: String,
}

impl FamilyKey {
    pub fn scene(&self) -> Entity {
        self.scene
    }
}

#[derive(Resource, Default)]
pub struct SceneFonts {
    families: HashMap<FamilyKey, SceneFontFamily>,
    builtin_metrics: HashMap<FontName, FamilyMetrics>,
    cjk: Option<Slot>,
}

/// The version is pinned so the url-hashed cache stays valid.
const CJK_FACE_URL: &str =
    "https://cdn.jsdelivr.net/fontsource/fonts/noto-sans-sc@5.3.2/chinese-simplified-400-normal.ttf";

/// Whether `c` is drawn from the Chinese face where the text's own face lacks it. Only blocks
/// the file has characters of: a text waits for the fetch on any character named here.
pub(crate) fn is_cjk(c: char) -> bool {
    matches!(
        c,
        '\u{3000}'..='\u{30ff}'
            | '\u{4e00}'..='\u{9fff}'
            | '\u{ff00}'..='\u{ff60}'
            | '\u{ffe0}'..='\u{ffe6}'
    )
}

struct SceneFontFamily {
    fallback: FontName,
    stage: Stage,
    slots: HashMap<WeightName, Slot>,
    /// Computed once the regular face has data.
    metrics: Option<FamilyMetrics>,
}

/// Line height (in ems) of the built-in fonts, calibrated against the reference renderer.
const REFERENCE_LINE_HEIGHT: f32 = 1.2;

/// Ascent + descent + line gap (in ems) shared by every built-in Noto face; a font with this
/// line metric gets [`REFERENCE_LINE_HEIGHT`]. The built-in Inter faces have a smaller one and
/// take the floor, which is the same line height.
const BUILTIN_LINE_METRIC: f32 = 1.362;

/// Vertical metrics of a family, in ems.
#[derive(Clone, Copy, Debug)]
pub struct FamilyMetrics {
    /// Default line height: the font's ascent + descent + line gap, scaled so the built-in
    /// fonts land on [`REFERENCE_LINE_HEIGHT`], and floored there.
    pub line_height: f32,
    /// Vertical padding a text block needs above and below so ink outside the line box is
    /// not clipped.
    pub padding: f32,
}

/// Vertical metrics of one face, in ems.
#[derive(Clone, Copy)]
struct FaceMetrics {
    ascent: f32,
    descent: f32,
    line_gap: f32,
    /// Ink bounds (the os/2 "win" metrics), never less than the ascent / descent.
    ink_ascent: f32,
    ink_descent: f32,
}

impl FaceMetrics {
    /// Uses the same ascent / descent tables as cosmic-text so the padding matches how the
    /// glyphs are actually placed within the line box.
    fn parse(font: &Font) -> Option<Self> {
        let face = ttf_parser::Face::parse(&font.data, 0).ok()?;
        let em = face.units_per_em() as f32;
        let ascent = face.ascender() as f32 / em;
        let descent = -face.descender() as f32 / em;
        let (ink_ascent, ink_descent) = face
            .tables()
            .os2
            .map(|os2| {
                (
                    os2.windows_ascender() as f32 / em,
                    os2.windows_descender() as f32 / em,
                )
            })
            .unwrap_or((ascent, descent));
        Some(Self {
            ascent,
            descent,
            line_gap: face.line_gap() as f32 / em,
            ink_ascent: ink_ascent.max(ascent),
            ink_descent: ink_descent.max(descent),
        })
    }

    fn line_metric(&self) -> f32 {
        self.ascent + self.descent + self.line_gap
    }
}

impl FamilyMetrics {
    /// Used when a face's metrics can't be read.
    const DEFAULT: Self = Self {
        line_height: REFERENCE_LINE_HEIGHT,
        padding: 0.0,
    };

    fn from_face(face: &FaceMetrics) -> Self {
        let line_height = (face.line_metric() * REFERENCE_LINE_HEIGHT / BUILTIN_LINE_METRIC)
            .max(REFERENCE_LINE_HEIGHT);
        // cosmic-text centres a line's ascent + descent within the line box, so the ink
        // overflow is whatever the win bounds add beyond that, less the box's slack
        let slack = (line_height - (face.ascent + face.descent)) / 2.0;
        let padding = (face.ink_ascent - face.ascent - slack)
            .max(face.ink_descent - face.descent - slack)
            .max(0.0);
        Self {
            line_height,
            padding,
        }
    }
}

enum Stage {
    /// Loading `src` as a scene content file (or bare url).
    ContentFile(Handle<Font>),
    /// One face serves every weight (content file / url).
    Single(Font),
    /// Resolving `src` as a font family through Fontsource.
    Lookup(Task<Result<FontsourceFamily, anyhow::Error>>),
    Fontsource(FontsourceFamily),
    /// Nothing resolved; slots are filled with the built-in fallback.
    Failed,
}

/// The handle handed to text for one weight, and where its data comes from.
struct Slot {
    handle: Handle<Font>,
    source: SlotSource,
}

enum SlotSource {
    /// Waiting for the family stage to settle.
    Pending,
    /// Loading the file chosen for this weight.
    Loading(Handle<Font>),
    /// Uses the built-in fallback family.
    Fallback,
    Done,
}

impl Slot {
    /// Fills the handle once the source has landed: with its data, or `fallback`'s where it
    /// failed or the slot has no source of its own.
    fn settle(
        &mut self,
        name: impl Display,
        fallback: &Handle<Font>,
        assets: &mut Assets<Font>,
        ipfas: &IpfsAssetServer,
    ) {
        let font = match &self.source {
            SlotSource::Loading(source) => match ipfas.load_state(source.id()) {
                LoadState::Loaded => {
                    debug!("font {name} loaded");
                    assets.get(source.id()).cloned()
                }
                LoadState::Failed(e) => {
                    warn!("font {name} failed to load: {e}");
                    assets.get(fallback.id()).cloned()
                }
                _ => None,
            },
            SlotSource::Fallback => assets.get(fallback.id()).cloned(),
            SlotSource::Pending | SlotSource::Done => None,
        };
        if let Some(font) = font {
            assets.insert(self.handle.id(), font);
            self.source = SlotSource::Done;
        }
    }
}

/// The built-in family a scene's `font` is drawn in, and falls back to when its `font_src`
/// gives no face. The sans-serif one is scene text's own; the engine's UI has another.
fn builtin_family(font: ProtoFont) -> FontName {
    match font {
        ProtoFont::FSansSerif => FontName::SceneSans,
        ProtoFont::FSerif => FontName::Serif,
        ProtoFont::FMonospace => FontName::Mono,
    }
}

#[derive(SystemParam)]
pub struct SceneFontServer<'w, 's> {
    families: ResMut<'w, SceneFonts>,
    assets: ResMut<'w, Assets<Font>>,
    ipfas: IpfsAssetServer<'w, 's>,
    emoji: Res<'w, EmojiFont>,
}

impl SceneFontServer<'_, '_> {
    /// The colour emoji font, which `ui_core` makes at startup.
    pub(crate) fn emoji_face(&self) -> Handle<Font> {
        self.emoji.0.clone()
    }

    /// Whether `face` has a glyph of its own for `c`. A face whose file has not arrived has none.
    pub(crate) fn has_glyph(&self, face: &Handle<Font>, c: char) -> bool {
        let font = self.assets.get(face.id());
        font.and_then(|font| ttf_parser::Face::parse(&font.data, 0).ok())
            .is_some_and(|face| face.glyph_index(c).is_some())
    }

    pub fn assets(&self) -> &Assets<Font> {
        &self.assets
    }

    pub(crate) fn requested_cjk_face(&self) -> Option<AssetId<Font>> {
        self.families.cjk.as_ref().map(|slot| slot.handle.id())
    }

    /// The Chinese face. The first call starts its fetch; the handle has data once that ends,
    /// the sans-serif scene face's if it failed.
    pub(crate) fn cjk_face(&mut self) -> Handle<Font> {
        if let Some(slot) = &self.families.cjk {
            return slot.handle.clone();
        }
        let path = IpfsPath::new_from_url(CJK_FACE_URL, "ttf");
        let source = self.ipfas.asset_server().load::<Font>(PathBuf::from(&path));
        let handle = self.assets.reserve_handle();
        self.families.cjk = Some(Slot {
            handle: handle.clone(),
            source: SlotSource::Loading(source),
        });
        handle
    }

    pub fn family(
        &self,
        scene: Entity,
        scene_hash: &str,
        font: ProtoFont,
        font_src: Option<&str>,
    ) -> TextFontFamily {
        let fallback = builtin_family(font);
        match font_src.map(str::trim).filter(|src| !src.is_empty()) {
            None => TextFontFamily::Builtin(fallback),
            Some(src) => TextFontFamily::Scene {
                key: FamilyKey {
                    scene,
                    src: src.to_owned(),
                },
                scene_hash: scene_hash.to_owned(),
                fallback,
            },
        }
    }

    /// Whether every requested face of the family has data (real or fallback). A family no
    /// face has been requested from yet is not ready.
    pub fn family_ready(&self, family: &TextFontFamily) -> bool {
        let TextFontFamily::Scene { key, .. } = family else {
            return true;
        };
        self.families.families.get(key).is_some_and(|family| {
            family
                .slots
                .values()
                .all(|slot| self.assets.contains(slot.handle.id()))
        })
    }

    /// Metrics of a family, from its regular face; the fallback family's until that face has
    /// data.
    pub fn metrics(&mut self, family: &TextFontFamily) -> FamilyMetrics {
        let (key, fallback) = match family {
            TextFontFamily::Builtin(name) => return self.builtin_metrics(*name),
            TextFontFamily::Scene { key, fallback, .. } => (key, *fallback),
        };
        if let Some(metrics) = self.families.families.get(key).and_then(|f| f.metrics) {
            return metrics;
        }
        // request the regular face even if no span uses it, so the family waits for it
        let regular = self.face(family, WeightName::Regular);
        let Some(face) = self.assets.get(regular.id()).and_then(FaceMetrics::parse) else {
            return self.builtin_metrics(fallback);
        };
        let metrics = FamilyMetrics::from_face(&face);
        if let Some(family) = self.families.families.get_mut(key) {
            family.metrics = Some(metrics);
        }
        metrics
    }

    fn builtin_metrics(&mut self, name: FontName) -> FamilyMetrics {
        if let Some(metrics) = self.families.builtin_metrics.get(&name) {
            return *metrics;
        }
        let metrics = self
            .assets
            .get(user_font(name, WeightName::Regular).id())
            .and_then(FaceMetrics::parse)
            .map_or(FamilyMetrics::DEFAULT, |face| {
                FamilyMetrics::from_face(&face)
            });
        self.families.builtin_metrics.insert(name, metrics);
        metrics
    }

    pub fn face(&mut self, family: &TextFontFamily, weight: WeightName) -> Handle<Font> {
        let (key, scene_hash, fallback) = match family {
            TextFontFamily::Builtin(name) => return user_font(*name, weight),
            TextFontFamily::Scene {
                key,
                scene_hash,
                fallback,
            } => (key, scene_hash, *fallback),
        };

        if !self.families.families.contains_key(key) {
            let stage = match self.ipfas.load_content_file::<Font>(&key.src, scene_hash) {
                Ok(handle) => Stage::ContentFile(handle),
                Err(e) => {
                    warn!("font `{}` failed to load: {e}", key.src);
                    Stage::Failed
                }
            };
            self.families.families.insert(
                key.clone(),
                SceneFontFamily {
                    fallback,
                    stage,
                    slots: HashMap::default(),
                    metrics: None,
                },
            );
        }

        let family = self.families.families.get_mut(key).unwrap();
        if let Some(slot) = family.slots.get(&weight) {
            return slot.handle.clone();
        }

        let handle = self.assets.reserve_handle();
        family.slots.insert(
            weight,
            Slot {
                handle: handle.clone(),
                source: SlotSource::Pending,
            },
        );
        handle
    }
}

/// The parts of a Fontsource family record (`api.fontsource.org/v1/fonts/{id}`) we use.
#[derive(Deserialize)]
pub struct FontsourceFamily {
    subsets: Vec<String>,
    #[serde(rename = "npmVersion")]
    npm_version: String,
    /// weight ("400") -> style ("normal" / "italic") -> subset ("latin") -> files
    variants: HashMap<String, HashMap<String, HashMap<String, Variant>>>,
}

#[derive(Deserialize)]
struct Variant {
    url: VariantUrls,
}

#[derive(Deserialize)]
struct VariantUrls {
    ttf: Option<String>,
}

impl FontsourceFamily {
    /// The ttf url of the latin subset (or the family's first subset) of a variant, pinned
    /// to the record's package version so the url-hashed cache stays valid.
    fn ttf(&self, weight: &str, style: &str) -> Option<String> {
        let subsets = self.variants.get(weight)?.get(style)?;
        let subset = subsets
            .get("latin")
            .or_else(|| self.subsets.iter().find_map(|subset| subsets.get(subset)))?;
        let url = subset.url.ttf.as_ref()?;
        Some(url.replace("@latest/", &format!("@{}/", self.npm_version)))
    }
}

/// Pick the source for `weight` from a resolved Fontsource family: the nearest variant the
/// family has, falling back from bold / italic towards regular. Weights that resolve to the
/// same file share one asset load.
fn fontsource_source(
    family: &FontsourceFamily,
    weight: WeightName,
    ipfas: &IpfsAssetServer,
) -> SlotSource {
    const REGULAR: &[&str] = &["400", "500", "300", "600"];
    const BOLD: &[&str] = &["700", "600", "800", "500", "900"];
    let candidates: &[(&[&str], &str)] = match weight {
        WeightName::Regular => &[(REGULAR, "normal")],
        WeightName::Bold => &[(BOLD, "normal"), (REGULAR, "normal")],
        WeightName::Italic => &[(REGULAR, "italic"), (REGULAR, "normal")],
        WeightName::BoldItalic => &[(BOLD, "italic"), (BOLD, "normal"), (REGULAR, "normal")],
    };
    let url = candidates
        .iter()
        .find_map(|(weights, style)| weights.iter().find_map(|w| family.ttf(w, style)));
    match url {
        Some(url) => {
            let path = IpfsPath::new_from_url(&url, "ttf");
            SlotSource::Loading(ipfas.asset_server().load::<Font>(PathBuf::from(&path)))
        }
        None => SlotSource::Fallback,
    }
}

/// Fontsource id of a family name: "Playfair Display" -> "playfair-display". `None` if the
/// source can't be a family name (e.g. a path or url).
fn fontsource_id(src: &str) -> Option<String> {
    let id = src
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .join("-");
    (!id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')).then_some(id)
}

async fn fetch_fontsource_family(
    client: reqwest::Client,
    id: String,
) -> Result<FontsourceFamily, anyhow::Error> {
    let url = format!("https://api.fontsource.org/v1/fonts/{id}");
    let response = platform::fetch(
        client.get(url),
        Duration::from_secs(30),
        Duration::from_secs(10),
    )
    .await
    .map_err(|e| match e {
        platform::FetchError::Headers => anyhow!("timed out awaiting headers"),
        platform::FetchError::Send(e) => anyhow!(e),
        platform::FetchError::Status(status, _) if status.as_u16() == 404 => {
            anyhow!("unknown family")
        }
        platform::FetchError::Status(status, _) => anyhow!("status {status}"),
        platform::FetchError::Stalled => anyhow!("body transfer stalled"),
        platform::FetchError::Body(e) => anyhow!(e),
    })?;
    Ok(serde_json::from_slice(&response.body)?)
}

/// Advances every family's resolution and fills the handles text is waiting on.
fn update_scene_fonts(mut fonts: SceneFontServer, scenes: Query<(), With<RendererSceneContext>>) {
    let SceneFontServer {
        families,
        assets,
        ipfas,
        ..
    } = &mut fonts;
    families
        .families
        .retain(|key, _| scenes.contains(key.scene));

    if let Some(slot) = families.cjk.as_mut() {
        let fallback = user_font(FontName::SceneSans, WeightName::Regular);
        slot.settle("for Chinese text", &fallback, assets, ipfas);
    }

    for (key, family) in families.families.iter_mut() {
        // stage transitions
        match &mut family.stage {
            Stage::ContentFile(handle) => match ipfas.load_state(handle.id()) {
                LoadState::Loaded => {
                    debug!("font `{}` loaded as a scene file", key.src);
                    let font = assets.get(handle.id()).unwrap().clone();
                    family.stage = Stage::Single(font);
                }
                LoadState::Failed(_) => match fontsource_id(&key.src) {
                    Some(id) => {
                        let client = ipfas.ipfs().client();
                        family.stage = Stage::Lookup(
                            IoTaskPool::get().spawn_compat(fetch_fontsource_family(client, id)),
                        );
                    }
                    None => {
                        warn!(
                            "font `{}` is neither a scene file nor a family name",
                            key.src
                        );
                        family.stage = Stage::Failed;
                    }
                },
                _ => (),
            },
            Stage::Lookup(task) => {
                if let Some(result) =
                    futures_lite::future::block_on(futures_lite::future::poll_once(task))
                {
                    match result {
                        Ok(record) => {
                            debug!(
                                "font `{}` resolved via fontsource with weights {:?}",
                                key.src,
                                record.variants.keys().collect::<Vec<_>>()
                            );
                            family.stage = Stage::Fontsource(record);
                        }
                        Err(e) => {
                            warn!("font `{}`: fontsource lookup failed: {e}", key.src);
                            family.stage = Stage::Failed;
                        }
                    }
                }
            }
            _ => (),
        }

        // assign pending slots once the stage has settled
        if !matches!(family.stage, Stage::ContentFile(_) | Stage::Lookup(_)) {
            for (weight, slot) in family.slots.iter_mut() {
                if !matches!(slot.source, SlotSource::Pending) {
                    continue;
                }
                slot.source = match &family.stage {
                    Stage::Single(font) => {
                        assets.insert(slot.handle.id(), font.clone());
                        SlotSource::Done
                    }
                    Stage::Fontsource(record) => fontsource_source(record, *weight, ipfas),
                    _ => SlotSource::Fallback,
                };
            }
        }

        // fill handles whose sources have landed
        for (weight, slot) in family.slots.iter_mut() {
            let name = format_args!("`{}` ({weight:?})", key.src);
            let fallback = user_font(family.fallback, *weight);
            slot.settle(name, &fallback, assets, ipfas);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::OnceLock;

    use bevy::text::CosmicFontSystem;
    use ui_core::init_fonts;

    use super::*;

    /// The built-in fonts' assets. `init_fonts` fills a process-wide table once, so every test
    /// that reads a built-in face shares this one set.
    pub(crate) fn builtin_fonts() -> &'static Assets<Font> {
        static FONTS: OnceLock<Assets<Font>> = OnceLock::new();
        FONTS.get_or_init(|| {
            let mut fonts = Assets::default();
            init_fonts(&mut fonts, &mut CosmicFontSystem::default());
            fonts
        })
    }

    /// The file of a built-in face.
    fn face(name: FontName, weight: WeightName) -> &'static Font {
        let font = builtin_fonts().get(user_font(name, weight).id());
        font.expect("a built-in face")
    }

    /// The weight class and the italic flag of a built-in face.
    fn style(name: FontName, weight: WeightName) -> (u16, bool) {
        let face = ttf_parser::Face::parse(&face(name, weight).data, 0).expect("a font file");
        (face.weight().to_number(), face.is_italic())
    }

    #[test]
    fn scene_text_in_the_sans_serif_font_is_semi_bold_and_bold_in_bold() {
        let sans = builtin_family(ProtoFont::FSansSerif);

        assert_eq!(style(sans, WeightName::Regular), (600, false));
        assert_eq!(style(sans, WeightName::Bold), (700, false));
        assert_eq!(style(sans, WeightName::Italic), (600, true));
        assert_eq!(style(sans, WeightName::BoldItalic), (700, true));
    }

    #[test]
    fn the_other_scene_fonts_and_the_engine_ui_keep_their_regular_weight() {
        for name in [
            builtin_family(ProtoFont::FSerif),
            builtin_family(ProtoFont::FMonospace),
            FontName::Sans,
        ] {
            assert_eq!(style(name, WeightName::Regular), (400, false), "{name:?}");
            assert_eq!(style(name, WeightName::Bold).0, 700, "{name:?}");
        }
    }

    #[test]
    fn the_sans_serif_font_takes_the_reference_line_height() {
        let face = FaceMetrics::parse(face(FontName::SceneSans, WeightName::Regular));
        let face = face.expect("a font file");

        assert_eq!(
            FamilyMetrics::from_face(&face).line_height,
            REFERENCE_LINE_HEIGHT
        );
    }
}
