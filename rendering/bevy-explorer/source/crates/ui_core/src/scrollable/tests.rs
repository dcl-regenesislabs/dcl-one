//! In frames where nothing changes, `update_scrollables` must not write `Node`, `Scrollable`,
//! `NodeBounds` or `DataChanged`: a written `Node` makes `bevy_ui` lay the tree out again, and
//! `DataChanged` reaches the scene as a scroll result.

use common::inputs::InputMap;
use input_manager::{CumulativeAxisData, InputPriorities};

use super::*;

/// What `update_scrollables` reads: the input resources, the event queues and the primary window.
fn world() -> World {
    let mut world = World::new();
    world.init_resource::<InputMap>();
    world.init_resource::<ButtonInput<MouseButton>>();
    world.init_resource::<ButtonInput<KeyCode>>();
    world.init_resource::<CumulativeAxisData>();
    world.init_resource::<InputPriorities>();
    world.init_resource::<Events<WindowResized>>();
    world.init_resource::<Events<ScrollTargetEvent>>();
    world.init_resource::<Writes>();
    world.spawn((Window::default(), PrimaryWindow));
    world
}

/// A 300 x 200 wheel scrollable centred on `center`, holding content of `content_size`.
fn spawn_scrollable(world: &mut World, center: Vec2, content_size: Vec2) -> Entity {
    let content = world
        .spawn((
            Node::default(),
            ComputedNode {
                size: content_size,
                ..Default::default()
            },
        ))
        .id();
    world
        .spawn((
            Scrollable::new().with_wheel(true),
            ScrollContent(content),
            ComputedNode {
                size: Vec2::new(300.0, 200.0),
                ..Default::default()
            },
            GlobalTransform::from_translation(center.extend(0.0)),
            Interaction::None,
            ComputedNodeTarget::default(),
        ))
        .id()
}

fn rest_cursor(world: &mut World, position: Vec2) {
    world
        .query_filtered::<&mut Window, With<PrimaryWindow>>()
        .single_mut(world)
        .unwrap()
        .set_cursor_position(Some(position));
}

#[derive(Resource, Default)]
struct Writes(usize);

fn count_writes(
    changed: Query<
        (),
        Or<(
            Changed<Node>,
            Changed<Scrollable>,
            Changed<NodeBounds>,
            Changed<DataChanged>,
        )>,
    >,
    mut writes: ResMut<Writes>,
) {
    writes.0 += changed.iter().count();
}

/// Settles `update_scrollables` over two frames (the first spawns any bars), then returns the
/// writes of the next 100 frames.
fn steady_writes(world: &mut World) -> usize {
    let mut update = IntoSystem::into_system(update_scrollables);
    update.initialize(world);
    let mut count = IntoSystem::into_system(count_writes);
    count.initialize(world);

    for _ in 0..2 {
        update.run((), world);
    }
    count.run((), world);
    world.resource_mut::<Writes>().0 = 0;
    for _ in 0..100 {
        update.run((), world);
        count.run((), world);
    }
    world.resource::<Writes>().0
}

#[test]
fn content_that_fits_is_not_rewritten() {
    let mut world = world();
    for index in 0..20 {
        spawn_scrollable(
            &mut world,
            Vec2::new(150.0 + 320.0 * index as f32, 100.0),
            Vec2::new(300.0, 200.0),
        );
    }
    assert_eq!(steady_writes(&mut world), 0);
}

#[test]
fn resting_cursor_over_overflowing_content_rewrites_nothing() {
    let mut world = world();
    spawn_scrollable(&mut world, Vec2::new(150.0, 100.0), Vec2::new(300.0, 400.0));
    rest_cursor(&mut world, Vec2::new(150.0, 100.0));

    assert_eq!(steady_writes(&mut world), 0);
    assert_eq!(world.query::<&Slider>().iter(&world).count(), 1);
}

#[test]
fn pointer_held_still_on_dragged_content_rewrites_nothing() {
    let mut world = world();
    let scrollable = spawn_scrollable(&mut world, Vec2::new(150.0, 100.0), Vec2::new(300.0, 400.0));
    world.entity_mut(scrollable).insert(Interaction::Pressed);
    world.get_mut::<Scrollable>(scrollable).unwrap().drag = true;
    rest_cursor(&mut world, Vec2::new(150.0, 100.0));
    let mut mouse = world.resource_mut::<ButtonInput<MouseButton>>();
    mouse.press(MouseButton::Left);
    mouse.clear();

    assert_eq!(steady_writes(&mut world), 0);
    assert_eq!(world.query::<&Slider>().iter(&world).count(), 1);
}
