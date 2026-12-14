use bevy::{
    ecs::system::SystemParam,
    prelude::*,
    text::{cosmic_text::Cursor, ComputedTextBlock},
    window::PrimaryWindow,
};
use common::util::TryPushChildrenEx;
use dcl_component::proto_components::{
    sdk::components::{self, PbUiText},
    Color4DclToBevy,
};

use crate::{
    renderer_context::RendererSceneContext,
    update_scene::pointer_results::UiPointerTarget,
    update_world::{
        fonts::{SceneFontServer, TextFontFamily},
        text_shape::make_text_section,
    },
    SceneEntity,
};

use super::{MaybeSize, UiLink, UiTransform};

#[derive(Clone, Debug, PartialEq)]
pub enum VAlign {
    Top,
    Middle,
    Bottom,
}

#[derive(Component, Clone, Debug)]
pub struct UiText {
    pub text: String,
    pub color: Color,
    pub h_align: JustifyText,
    pub v_align: VAlign,
    pub font: components::common::Font,
    pub font_src: Option<String>,
    pub font_size: f32,
    pub wrapping: bool,
}

impl From<PbUiText> for UiText {
    fn from(value: PbUiText) -> Self {
        let text_align = value
            .text_align
            .map(|_| value.text_align())
            .unwrap_or(components::common::TextAlignMode::TamMiddleCenter);

        Self {
            text: value.value.clone(),
            color: value
                .color
                .map(Color4DclToBevy::convert_srgba)
                .unwrap_or(Color::WHITE),
            h_align: match text_align {
                components::common::TextAlignMode::TamTopLeft
                | components::common::TextAlignMode::TamMiddleLeft
                | components::common::TextAlignMode::TamBottomLeft => JustifyText::Left,
                components::common::TextAlignMode::TamTopCenter
                | components::common::TextAlignMode::TamMiddleCenter
                | components::common::TextAlignMode::TamBottomCenter => JustifyText::Center,
                components::common::TextAlignMode::TamTopRight
                | components::common::TextAlignMode::TamMiddleRight
                | components::common::TextAlignMode::TamBottomRight => JustifyText::Right,
            },
            v_align: match text_align {
                components::common::TextAlignMode::TamTopLeft
                | components::common::TextAlignMode::TamTopCenter
                | components::common::TextAlignMode::TamTopRight => VAlign::Top,
                components::common::TextAlignMode::TamMiddleLeft
                | components::common::TextAlignMode::TamMiddleCenter
                | components::common::TextAlignMode::TamMiddleRight => VAlign::Middle,
                components::common::TextAlignMode::TamBottomLeft
                | components::common::TextAlignMode::TamBottomCenter
                | components::common::TextAlignMode::TamBottomRight => VAlign::Bottom,
            },
            font: value.font(),
            font_src: value.font_src.clone(),
            font_size: value.font_size.unwrap_or(10) as f32,
            wrapping: value
                .text_wrap
                .is_none_or(|w| w == components::TextWrap::TwWrap as i32),
        }
    }
}

/// Space outside a scene label's text box, in UI px. Every label carries the same margin and
/// [`LABEL_PADDING`] whichever way it is laid out, so giving a label a size changes where its
/// box sits, never the spacing around its text.
const LABEL_MARGIN: UiRect = UiRect {
    top: Val::Px(4.0),
    right: Val::Px(4.0),
    bottom: Val::Px(2.0),
    left: Val::Px(2.0),
};

/// Space between a scene label's text box and its glyphs, in UI px. See [`LABEL_MARGIN`].
const LABEL_PADDING: UiRect = UiRect {
    top: Val::Px(4.0),
    right: Val::Px(2.0),
    bottom: Val::Px(4.0),
    left: Val::Px(1.0),
};

/// How a label's text lays out against its entity, from the size the entity is given.
#[derive(Clone, Copy, Debug, PartialEq)]
enum LabelLayout {
    /// An axis is auto: the text sizes the entity and flows as its child.
    ContentSized,
    /// Neither axis is given: the text takes no space.
    NoSize,
    /// A px or % axis: the entity is a box the text aligns inside.
    Boxed,
}

impl LabelLayout {
    fn of(size: MaybeSize) -> Self {
        let axes = [size.width, size.height];
        if axes.contains(&Some(Val::Auto)) {
            Self::ContentSized
        } else if axes.iter().all(Option::is_none) {
            Self::NoSize
        } else {
            Self::Boxed
        }
    }

    /// The size of the text's node: content-sized text takes its own size; otherwise the node
    /// takes the entity's size on each given axis.
    fn node_size(self, size: MaybeSize) -> (Val, Val) {
        let axis = |v: Option<Val>| match v {
            Some(Val::Px(px)) if self != Self::ContentSized => Val::Px(px),
            Some(Val::Percent(_)) if self != Self::ContentSized => Val::Percent(100.0),
            _ => Val::Auto,
        };
        (axis(size.width), axis(size.height))
    }
}

/// The node [`set_ui_text`] builds for a label's text, with the layout it was built for.
#[derive(Component)]
pub struct UiTextMarker {
    layout: LabelLayout,
}

/// A text built before its font family was ready; rebuilt once it is, so the text picks up
/// the family's metrics.
#[derive(Component)]
pub struct UiTextFontPending(TextFontFamily);

pub fn retry_ui_text_fonts(
    mut commands: Commands,
    mut texts: Query<(Entity, &mut UiText, &UiTextFontPending)>,
    scene_fonts: SceneFontServer,
) {
    for (ent, mut ui_text, pending) in texts.iter_mut() {
        if scene_fonts.family_ready(&pending.0) {
            ui_text.set_changed();
            commands.entity(ent).remove::<UiTextFontPending>();
        }
    }
}

/// Keeps the node of a label's text the size of its entity when the entity's size changes and
/// its text does not: [`set_ui_text`] builds that node only for a new text. A size that changes
/// how the text lays out has the text built again.
pub fn resize_ui_text(
    mut texts: Query<(&mut UiText, &UiTransform, &UiLink), Changed<UiTransform>>,
    children: Query<&Children>,
    mut text_nodes: Query<(&UiTextMarker, &mut Node)>,
) {
    for (mut ui_text, ui_transform, link) in texts.iter_mut() {
        let Ok(children) = children.get(link.ui_entity) else {
            continue;
        };
        let layout = LabelLayout::of(ui_transform.size);
        let (width, height) = layout.node_size(ui_transform.size);

        for child in children.iter() {
            let Ok((marker, mut node)) = text_nodes.get_mut(child) else {
                continue;
            };
            if marker.layout != layout {
                ui_text.set_changed();
            } else if node.width != width || node.height != height {
                node.width = width;
                node.height = height;
            }
        }
    }
}

pub fn set_ui_text(
    mut commands: Commands,
    texts: Query<
        (Entity, &SceneEntity, &UiText, &UiTransform, &UiLink),
        Or<(Changed<UiText>, Changed<UiLink>)>,
    >,
    mut removed: RemovedComponents<UiText>,
    links: Query<&UiLink>,
    children: Query<&Children>,
    prev_texts: Query<&UiTextMarker>,
    mut node_style: Query<&mut Node>,
    mut scene_fonts: SceneFontServer,
    scenes: Query<&RendererSceneContext>,
) {
    for ent in removed.read() {
        let Ok(link) = links.get(ent) else {
            continue;
        };

        if let Ok(children) = children.get(link.ui_entity) {
            for child in children.iter().filter(|c| prev_texts.get(*c).is_ok()) {
                if let Ok(mut commands) = commands.get_entity(child) {
                    commands.despawn();
                }
            }
        }
    }

    for (ent, scene_ent, ui_text, ui_transform, link) in texts.iter() {
        debug!("{} added text {:?}", scene_ent.id, ui_text);

        // remove old text
        if let Ok(children) = children.get(link.ui_entity) {
            for child in children.iter().filter(|c| prev_texts.get(*c).is_ok()) {
                if let Ok(mut commands) = commands.get_entity(child) {
                    commands.despawn();
                }
            }
        }
        commands.entity(ent).try_remove::<UiTextFontPending>();

        if ui_text.text.is_empty() || ui_text.font_size <= 0.0 {
            continue;
        }

        let Ok(mut ent_cmds) = commands.get_entity(link.ui_entity) else {
            continue;
        };
        let Ok(scene) = scenes.get(scene_ent.root) else {
            continue;
        };
        let family = scene_fonts.family(
            scene_ent.root,
            &scene.hash,
            ui_text.font,
            ui_text.font_src.as_deref(),
        );

        let (text, links) = make_text_section(
            ui_text.text.as_str(),
            ui_text.font_size,
            ui_text
                .color
                .with_alpha(ui_text.color.alpha() * link.opacity.0),
            &family,
            &mut scene_fonts,
            ui_text.h_align,
            ui_text.wrapping,
        );
        if !scene_fonts.family_ready(&family) {
            ent_cmds
                .commands()
                .entity(ent)
                .try_insert(UiTextFontPending(family));
        }

        // text lays out in one of three ways:
        // a) an axis is auto (react-ecs sends every node's width as auto): the text sizes the entity
        //    and flows as an ordinary child, placed by the entity's own justify-content and
        //    align-items, so a label in a start-aligned column starts at the left edge; the text
        //    alignment acts only inside the text's box.
        // b) neither axis is given: the text takes no space; an absolute node holds it, aligned
        //    about the entity's centre by the text alignment.
        // c) otherwise (px or % on an axis, the other px, % or unset): the entity is a box the
        //    text aligns inside, by justify-content and align-items; an unset axis follows the
        //    content.
        // all three give the text's own box the same margin and padding.
        let layout = LabelLayout::of(ui_transform.size);
        let content_sized = layout == LabelLayout::ContentSized;
        let no_size = layout == LabelLayout::NoSize;

        let inner_style = if content_sized {
            Node {
                position_type: PositionType::Relative,
                margin: LABEL_MARGIN,
                padding: LABEL_PADDING,
                ..Default::default()
            }
        } else if no_size {
            let half_if = |edge: bool| if edge { Val::Percent(50.0) } else { Val::Auto };
            Node {
                position_type: PositionType::Absolute,
                left: half_if(ui_text.h_align == JustifyText::Left),
                right: half_if(ui_text.h_align == JustifyText::Right),
                top: half_if(ui_text.v_align == VAlign::Top),
                bottom: half_if(ui_text.v_align == VAlign::Bottom),
                margin: LABEL_MARGIN,
                padding: LABEL_PADDING,
                ..Default::default()
            }
        } else {
            Node {
                position_type: PositionType::Relative,
                margin: LABEL_MARGIN,
                padding: LABEL_PADDING,
                ..Default::default()
            }
        };

        // `resize_ui_text` keeps this size when the entity's size changes under the same text
        let (width, height) = layout.node_size(ui_transform.size);

        let text_element = ent_cmds
            .commands()
            .spawn((
                Node {
                    flex_direction: FlexDirection::Row,
                    justify_content: match ui_text.h_align {
                        JustifyText::Left => JustifyContent::FlexStart,
                        JustifyText::Center => JustifyContent::Center,
                        JustifyText::Right => JustifyContent::FlexEnd,
                        JustifyText::Justified => unreachable!(),
                    },
                    align_items: match ui_text.v_align {
                        VAlign::Top => AlignItems::FlexStart,
                        VAlign::Middle => AlignItems::Center,
                        VAlign::Bottom => AlignItems::FlexEnd,
                    },
                    width,
                    height,
                    // content-sized text follows the entity's own flex layout (a above);
                    // otherwise the text's node is horizontally centred in its entity
                    align_self: if content_sized {
                        AlignSelf::Auto
                    } else {
                        AlignSelf::FlexStart
                    },
                    margin: if content_sized {
                        UiRect::ZERO
                    } else {
                        UiRect::horizontal(Val::Auto)
                    },
                    ..Default::default()
                },
                UiTextMarker { layout },
            ))
            .try_with_children(|c| {
                c.spawn(inner_style).try_with_children(|c| {
                    let mut inner_child = c.spawn((text, ZIndex(1)));
                    if !links.is_empty() {
                        inner_child.try_insert((
                            Interaction::default(),
                            TextLinks {
                                links,
                                source_entity: ent,
                            },
                        ));
                    }
                });
            })
            .id();

        // first among the node's children, so behind the scene's child nodes: those are only
        // ever appended, both when spawned and when `layout_scene_ui` re-inserts their
        // `ChildOf`, which moves them to the end. the only other child inserted at 0 is the
        // background, and its `ZIndex` keeps it behind the text whichever of them comes first
        ent_cmds.insert_children(0, &[text_element]);

        // try and enforce wrapping ? not sure if this is a good idea but
        // without this we are not wrapping in some cases where foundation client does
        if ui_text.wrapping && ui_transform.max_size.width == Val::Auto {
            if let Ok(mut style) = node_style.get_mut(link.ui_entity) {
                style.max_width = Val::Percent(100.0);
            }
        }
    }
}

#[derive(Component)]
pub struct TextLinks {
    links: Vec<(usize, String)>,
    source_entity: Entity,
}

/// TextPositionFinder
#[derive(SystemParam)]
pub struct TextPositionFinder<'w, 's> {
    q: Query<'w, 's, (&'static ComputedNode, &'static ComputedTextBlock)>,
    reader: TextUiReader<'w, 's>,
    helper: TransformHelper<'w, 's>,
}

impl TextPositionFinder<'_, '_> {
    /// TextPositionFinder
    pub fn cursor_hit(&self, entity: Entity, position: Vec2) -> Option<Cursor> {
        let (node, block) = self.q.get(entity).ok()?;
        let buffer = block.buffer();

        let top_left = self
            .helper
            .compute_global_transform(entity)
            .ok()?
            .translation()
            .xy()
            - node.size() * 0.5;
        let relative_position = position - top_left;

        buffer.hit(relative_position.x, relative_position.y)
    }

    /// TextPositionFinder
    pub fn cursor_entity(
        &mut self,
        entity: Entity,
        position: Vec2,
    ) -> Option<(Entity, usize, usize)> {
        let Cursor {
            mut line,
            mut index,
            ..
        } = self.cursor_hit(entity, position)?;

        for (span_index, (entity, _, text, _, _)) in self.reader.iter(entity).enumerate() {
            let mut parts = text.split('\n');
            let line_breaks = parts.clone().count() - 1;
            if line_breaks < line {
                line -= line_breaks;
                continue;
            }

            let entity_line_offset: usize = parts.by_ref().take(line).map(|text| text.len()).sum();
            line = 0;

            let len = parts.next().unwrap().len();
            if len > index || parts.next().is_some() {
                return Some((entity, span_index, entity_line_offset + index.min(len)));
            } else {
                index -= len;
            }
        }

        None
    }
}

pub fn check_text_links(
    q: Query<(Entity, &TextLinks, &Interaction)>,
    mut ui_target: ResMut<UiPointerTarget>,
    mut finder: TextPositionFinder,
    window: Query<&Window, With<PrimaryWindow>>,
) {
    let Some(pointer_entity) = ui_target.0.entity() else {
        return;
    };

    let Ok(window) = window.single() else {
        return;
    };
    let maybe_pos = if window.cursor_options.grab_mode == bevy::window::CursorGrabMode::Locked {
        None
    } else {
        window.cursor_position()
    };

    for (entity, links, interaction) in q.iter() {
        if links.source_entity == pointer_entity {
            let label = match interaction {
                Interaction::None => None,
                _ => maybe_pos
                    .and_then(|pos| finder.cursor_entity(entity, pos))
                    .and_then(|(_, index, _)| {
                        // skip the blank parent text item
                        let index = index - 1;
                        links
                            .links
                            .iter()
                            .find(|(ix, _)| *ix == index)
                            .map(|(_, label)| label)
                            .cloned()
                    }),
            };

            ui_target.0.set_label(label);
        }
    }
}

#[cfg(test)]
mod resize_tests {
    use super::*;
    use dcl_component::proto_components::sdk::components::{PbUiTransform, YgUnit};

    #[derive(Resource, Default)]
    struct Builds(usize);

    /// Counts what `set_ui_text` would build: it runs for a changed text.
    fn count_builds(texts: Query<(), Changed<UiText>>, mut builds: ResMut<Builds>) {
        builds.0 += texts.iter().count();
    }

    fn sized(width: (YgUnit, f32), height: (YgUnit, f32)) -> UiTransform {
        UiTransform::from(PbUiTransform {
            width_unit: width.0 as i32,
            width: width.1,
            height_unit: height.0 as i32,
            height: height.1,
            ..Default::default()
        })
    }

    /// A label as `set_ui_text` leaves it: the scene's entity, and the node of its text under
    /// the entity's ui node.
    fn label(transform: UiTransform) -> (App, Entity, Entity) {
        let mut app = App::new();
        app.init_resource::<Builds>();
        app.add_systems(Update, (resize_ui_text, count_builds).chain());

        let layout = LabelLayout::of(transform.size);
        let (width, height) = layout.node_size(transform.size);
        let world = app.world_mut();
        let ui_entity = world.spawn(Node::default()).id();
        let text_node = world
            .spawn((
                Node {
                    width,
                    height,
                    ..Default::default()
                },
                UiTextMarker { layout },
                ChildOf(ui_entity),
            ))
            .id();
        let label = world
            .spawn((
                UiText {
                    text: "CONTINUE".to_owned(),
                    color: Color::WHITE,
                    h_align: JustifyText::Left,
                    v_align: VAlign::Middle,
                    font: Default::default(),
                    font_src: None,
                    font_size: 40.0,
                    wrapping: false,
                },
                transform,
                UiLink {
                    ui_entity,
                    ..Default::default()
                },
            ))
            .id();
        app.update();
        (app, label, text_node)
    }

    fn node_size(app: &App, text_node: Entity) -> (Val, Val) {
        let node = app.world().get::<Node>(text_node).unwrap();
        (node.width, node.height)
    }

    fn resize(app: &mut App, label: Entity, transform: UiTransform) {
        app.world_mut().entity_mut(label).insert(transform);
        app.update();
    }

    #[test]
    fn a_resized_label_resizes_the_node_of_its_text() {
        let px = |v| (YgUnit::YguPoint, v);
        let (mut app, label, text_node) = label(sized(px(400.0), px(80.0)));
        assert_eq!(node_size(&app, text_node), (Val::Px(400.0), Val::Px(80.0)));

        resize(&mut app, label, sized(px(600.0), px(84.0)));
        assert_eq!(node_size(&app, text_node), (Val::Px(600.0), Val::Px(84.0)));

        // a % axis fills the entity, an axis left out follows the content
        resize(
            &mut app,
            label,
            sized((YgUnit::YguPercent, 50.0), (YgUnit::YguUndefined, 0.0)),
        );
        assert_eq!(node_size(&app, text_node), (Val::Percent(100.0), Val::Auto));

        // the text was built once, for the new label
        assert_eq!(app.world().resource::<Builds>().0, 1);
    }

    #[test]
    fn a_size_that_changes_the_layout_builds_the_text_again() {
        let px = |v| (YgUnit::YguPoint, v);
        let (mut app, label, text_node) = label(sized(px(400.0), px(80.0)));

        // an auto axis: the text sizes the entity
        resize(&mut app, label, sized((YgUnit::YguAuto, 0.0), px(80.0)));
        assert_eq!(app.world().resource::<Builds>().0, 2);
        // the node is left for the new build to replace
        assert_eq!(node_size(&app, text_node), (Val::Px(400.0), Val::Px(80.0)));

        // neither axis: the text takes no space
        let (mut app, label, _) = self::label(sized(px(400.0), px(80.0)));
        resize(
            &mut app,
            label,
            sized((YgUnit::YguUndefined, 0.0), (YgUnit::YguUndefined, 0.0)),
        );
        assert_eq!(app.world().resource::<Builds>().0, 2);
    }
}
