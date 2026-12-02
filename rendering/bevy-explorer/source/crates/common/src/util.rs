use std::{
    collections::VecDeque,
    marker::PhantomData,
    panic::Location,
    path::{Path, PathBuf},
};

use alloy_core::primitives::Address;
use bevy::{
    app::Update,
    asset::{AsAssetId, AssetServer, UntypedAssetId},
    ecs::{
        component::{Component, Mutable},
        schedule::IntoScheduleConfigs,
        system::{
            Commands, EntityCommand, EntityCommands, Query, ResMut, ScheduleSystem, SystemParam,
        },
        world::EntityWorldMut,
    },
    log::error,
    math::Vec3,
    pbr::{MeshMaterial3d, StandardMaterial},
    prelude::{Bundle, Command, Entity, GlobalTransform, Plugin, Res, World},
    render::{
        mesh::Mesh3d,
        view::{Layer, RenderLayers},
    },
    scene::{InstanceId, SceneSpawner},
    tasks::{IoTaskPool, Task},
    transform::components::Transform,
};
use smallvec::SmallVec;

pub struct UtilsPlugin;

impl Plugin for UtilsPlugin {
    fn build(&self, app: &mut bevy::prelude::App) {
        app.add_systems(Update, despawn_with.in_set(SceneSets::RestrictedActions));
    }
}

// get results from a task
pub trait TaskExt {
    type Output;
    fn complete(&mut self) -> Option<Self::Output>;
}

impl<T> TaskExt for Task<T> {
    type Output = T;

    #[cfg(target_arch = "wasm32")]
    fn complete(&mut self) -> Option<Self::Output> {
        use futures_lite::FutureExt;

        // polling is cheap as it is just a oneshot receiver
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        if let std::task::Poll::Ready(res) = self.poll(&mut context) {
            Some(res)
        } else {
            None
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn complete(&mut self) -> Option<Self::Output> {
        match self.is_finished() {
            true => Some(
                futures_lite::future::block_on(futures_lite::future::poll_once(self))
                    .expect("is_finished but !Some?"),
            ),
            false => None,
        }
    }
}

// convert string -> Address
pub trait AsH160 {
    fn as_h160(&self) -> Option<Address>;
}

impl AsH160 for &str {
    fn as_h160(&self) -> Option<Address> {
        if self.starts_with("0x") {
            return (&self[2..]).as_h160();
        }

        let Ok(hex_bytes) = hex::decode(self.as_bytes()) else {
            return None;
        };
        if hex_bytes.len() != Address::len_bytes() {
            return None;
        }

        Some(Address::from_slice(hex_bytes.as_slice()))
    }
}

impl AsH160 for String {
    fn as_h160(&self) -> Option<Address> {
        self.as_str().as_h160()
    }
}

pub fn format_address(address: Address, name: Option<&str>) -> String {
    let str_address = format!("{address:x}");
    let str_address = str_address
        .chars()
        .skip(str_address.len().saturating_sub(4))
        .collect::<String>();
    if let Some(name) = name {
        format!("{name}#{str_address}")
    } else {
        format!(
            "0x{}...{str_address}",
            str_address.chars().take(4).collect::<String>()
        )
    }
}

/// a struct for buffering a certain amount of history and providing a subscription mechanism for updates
#[derive(Debug)]
pub struct RingBuffer<T: Clone + std::fmt::Debug> {
    log_source: tokio::sync::broadcast::Sender<T>,
    _log_sink: tokio::sync::broadcast::Receiver<T>,
    log_back: VecDeque<T>,
    back_capacity: usize,
    missed: usize,
}

impl<T: Clone + std::fmt::Debug> RingBuffer<T> {
    pub fn new(back_capacity: usize, reader_capacity: usize) -> Self {
        let (log_source, _log_sink) = tokio::sync::broadcast::channel(reader_capacity);

        Self {
            log_source,
            _log_sink,
            log_back: Default::default(),
            back_capacity,
            missed: 0,
        }
    }

    pub fn send(&mut self, item: T) {
        let _ = self.log_source.send(item.clone());
        if self.log_back.len() == self.back_capacity {
            self.log_back.pop_front();
            self.missed += 1;
        }
        self.log_back.push_back(item);
    }

    pub fn read(&self) -> (usize, Vec<T>, RingBufferReceiver<T>) {
        (
            self.missed,
            self.log_back.iter().cloned().collect(),
            self.log_source.subscribe(),
        )
    }
}

pub type RingBufferReceiver<T> = tokio::sync::broadcast::Receiver<T>;

// TryPushChildren command helper - add children but don't crash if any entities are already deleted
// if parent is deleted, despawn live children
// else add all live children to the parent
pub struct TryPushChildren {
    parent: Entity,
    children: SmallVec<[Entity; 8]>,
}

impl Command for TryPushChildren {
    fn apply(self, world: &mut World) {
        let live_children: SmallVec<[Entity; 8]> = self
            .children
            .into_iter()
            .filter(|c| world.entities().contains(*c))
            .collect();

        if let Ok(mut entity) = world.get_entity_mut(self.parent) {
            entity.add_children(&live_children);
        } else {
            for child in live_children {
                if let Ok(cmd) = world.get_entity_mut(child) {
                    cmd.despawn();
                }
            }
        }
    }
}

pub struct TryChildBuilder<'a> {
    commands: Commands<'a, 'a>,
    push_children: TryPushChildren,
}

impl TryChildBuilder<'_> {
    /// Spawns an entity with the given bundle and inserts it into the parent entity's [`Children`].
    /// Also adds [`Parent`] component to the created entity.
    pub fn spawn(&mut self, bundle: impl Bundle) -> EntityCommands<'_> {
        let e = self.commands.spawn(bundle);
        self.push_children.children.push(e.id());
        e
    }

    /// Spawns an [`Entity`] with no components and inserts it into the parent entity's [`Children`].
    /// Also adds [`Parent`] component to the created entity.
    pub fn spawn_empty(&mut self) -> EntityCommands<'_> {
        let e = self.commands.spawn_empty();
        self.push_children.children.push(e.id());
        e
    }

    /// Returns the parent entity of this [`ChildBuilder`].
    pub fn parent_entity(&self) -> Entity {
        self.push_children.parent
    }

    /// Adds a command to be executed, like [`Commands::add`].
    pub fn add_command<C: Command>(&mut self, command: C) -> &mut Self {
        self.commands.queue(command);
        self
    }
}
pub trait TryPushChildrenEx {
    fn try_with_children(&mut self, spawn_children: impl FnOnce(&mut TryChildBuilder))
        -> &mut Self;
    fn try_push_children(&mut self, children: &[Entity]) -> &mut Self;
}

impl TryPushChildrenEx for EntityCommands<'_> {
    fn try_push_children(&mut self, children: &[Entity]) -> &mut Self {
        let parent = self.id();
        self.commands().queue(TryPushChildren {
            children: SmallVec::from(children),
            parent,
        });
        self
    }

    fn try_with_children(
        &mut self,
        spawn_children: impl FnOnce(&mut TryChildBuilder),
    ) -> &mut Self {
        let parent = self.id();
        let mut builder = TryChildBuilder {
            commands: self.commands(),
            push_children: TryPushChildren {
                children: SmallVec::default(),
                parent,
            },
        };

        spawn_children(&mut builder);
        let children = builder.push_children;
        if children.children.contains(&parent) {
            panic!("Entity cannot be a child of itself.");
        }
        self.commands().queue(children);
        self
    }
}

// add a console command. trait is here as we want to mock it when testing
pub trait DoAddConsoleCommand {
    fn add_console_command<T: Command, U>(
        &mut self,
        system: impl IntoScheduleConfigs<ScheduleSystem, U>,
    ) -> &mut Self;
}

// macro for assertions
// by default, enabled in debug builds and disabled in release builds
// can be enabled for release with `cargo run --release --features="dcl-assert"`
#[cfg(any(debug_assertions, feature = "dcl-assert"))]
#[macro_export]
macro_rules! dcl_assert {
    ($($arg:tt)*) => ( assert!($($arg)*); )
}
#[cfg(not(any(debug_assertions, feature = "dcl-assert")))]
#[macro_export]
macro_rules! dcl_assert {
    ($($arg:tt)*) => {};
}

pub use dcl_assert;

use crate::sets::SceneSets;

// quaternion normalization
pub trait QuatNormalizeExt {
    fn normalize_or_identity(&self) -> Self;
}

impl QuatNormalizeExt for bevy::prelude::Quat {
    fn normalize_or_identity(&self) -> Self {
        let norm = self.normalize();
        if norm.is_finite() {
            norm
        } else {
            bevy::prelude::Quat::IDENTITY
        }
    }
}

#[derive(Component)]
pub struct DespawnWith(pub Entity);

fn despawn_with(mut commands: Commands, q: Query<(Entity, &DespawnWith)>) {
    for (ent, with) in q.iter() {
        if commands.get_entity(with.0).is_err() {
            commands.entity(ent).try_despawn();
        }
    }
}

// commands to modify components

pub struct ModifyComponent<C: Component, F: FnOnce(&mut C) + Send + Sync + 'static> {
    func: F,
    _p: PhantomData<fn() -> C>,
}

impl<C: Component<Mutability = Mutable>, F: FnOnce(&mut C) + Send + Sync + 'static> EntityCommand
    for ModifyComponent<C, F>
{
    fn apply(self, mut entity: EntityWorldMut) {
        if let Some(mut c) = entity.get_mut::<C>() {
            (self.func)(&mut *c)
        }
    }
}

impl<C: Component, F: FnOnce(&mut C) + Send + Sync + 'static> ModifyComponent<C, F> {
    fn new(func: F) -> Self {
        Self {
            func,
            _p: PhantomData,
        }
    }
}

pub trait ModifyComponentExt {
    fn modify_component<
        C: Component<Mutability = Mutable>,
        F: FnOnce(&mut C) + Send + Sync + 'static,
    >(
        &mut self,
        func: F,
    ) -> &mut Self;
}

impl ModifyComponentExt for EntityCommands<'_> {
    fn modify_component<
        C: Component<Mutability = Mutable>,
        F: FnOnce(&mut C) + Send + Sync + 'static,
    >(
        &mut self,
        func: F,
    ) -> &mut Self {
        self.queue(ModifyComponent::new(func))
    }
}

pub struct ModifyDefaultComponent<
    C: Component<Mutability = Mutable> + Default,
    F: FnOnce(&mut C) + Send + Sync + 'static,
> {
    func: F,
    _p: PhantomData<fn() -> C>,
}

impl<C: Component<Mutability = Mutable> + Default, F: FnOnce(&mut C) + Send + Sync + 'static>
    EntityCommand for ModifyDefaultComponent<C, F>
{
    fn apply(self, mut entity: EntityWorldMut) {
        if let Some(mut c) = entity.get_mut::<C>() {
            (self.func)(&mut *c)
        } else {
            let mut v = C::default();
            (self.func)(&mut v);
            entity.insert(v);
        }
    }
}

impl<C: Component<Mutability = Mutable> + Default, F: FnOnce(&mut C) + Send + Sync + 'static>
    ModifyDefaultComponent<C, F>
{
    fn new(func: F) -> Self {
        Self {
            func,
            _p: PhantomData,
        }
    }
}

pub trait ModifyDefaultComponentExt {
    fn default_and_modify_component<
        C: Component<Mutability = Mutable> + Default,
        F: FnOnce(&mut C) + Send + Sync + 'static,
    >(
        &mut self,
        func: F,
    ) -> &mut Self;
}

impl ModifyDefaultComponentExt for EntityCommands<'_> {
    fn default_and_modify_component<
        C: Component<Mutability = Mutable> + Default,
        F: FnOnce(&mut C) + Send + Sync + 'static,
    >(
        &mut self,
        func: F,
    ) -> &mut Self {
        self.queue(ModifyDefaultComponent::new(func))
    }
}

#[macro_export]
macro_rules! anim_last_system {
    () => {
        bevy::prelude::expire_completed_transitions
    };
}

#[derive(Component, Default)]
pub struct AudioReceiver {
    pub layers: RenderLayers,
}

#[derive(SystemParam)]
pub struct VolumePanning<'w, 's> {
    receivers: Query<'w, 's, (&'static GlobalTransform, &'static AudioReceiver)>,
}

impl VolumePanning<'_, '_> {
    pub fn volume_and_panning(
        &self,
        translation: Vec3,
        layers: Option<&RenderLayers>,
    ) -> (f32, f32) {
        let (mut left, mut right): (f32, f32) = (0.0, 0.0);

        for (transform, _) in self
            .receivers
            .iter()
            .filter(|(_, receiver)| layers.unwrap_or_default().intersects(&receiver.layers))
        {
            let sound_path = translation - transform.translation();
            let volume = (1. - sound_path.length() / 75.0).clamp(0., 1.).powi(2);
            let panning = if sound_path.length() > f32::EPSILON {
                let right_ear_angle = transform.right().angle_between(sound_path);
                (right_ear_angle.cos() + 1.) / 2.
            } else {
                0.5
            };

            left += volume * (1.0 - panning);
            right += volume * panning;
        }

        let volume = left + right;
        let panning = right / (left + right).max(f32::EPSILON);

        (volume, panning)
    }
}

pub fn camera_to_render_layers<'a>(
    base: u32,
    camera_layers: impl Iterator<Item = &'a u32>,
) -> RenderLayers {
    camera_layers.fold(RenderLayers::none(), |result, camera_layer| {
        if *camera_layer == 0 {
            result.with(0 as Layer)
        } else {
            result.with((camera_layer - 1 + base) as Layer)
        }
    })
}

// convenient non-pooled client use for infrequent requests
#[cfg(not(target_arch = "wasm32"))]
pub fn reqwest_client() -> reqwest::Client {
    platform::http_client_builder()
        .timeout(std::time::Duration::from_secs(5))
        .use_native_tls()
        .user_agent("DCLExplorer/0.1")
        .build()
        .unwrap()
}

#[cfg(target_arch = "wasm32")]
pub fn reqwest_client() -> reqwest::Client {
    platform::http_client_builder()
        .user_agent("DCLExplorer/0.1")
        .build()
        .unwrap()
}

/// System param for systems that call page functions: on the web it keeps the system on the
/// engine worker. Every worker has the relays, but a compute worker never returns to its event
/// loop, so a call from one would never have its result delivered or its pending entry freed.
/// The web entry inserts the `()` non-send resource behind it.
#[cfg(target_arch = "wasm32")]
pub type JsThread<'w> = bevy::prelude::NonSend<'w, ()>;

#[cfg(not(target_arch = "wasm32"))]
pub type JsThread<'w> = ();

#[cfg(target_arch = "wasm32")]
pub trait TaskCompat {
    fn spawn_compat<T>(&self, future: impl core::future::Future<Output = T> + 'static) -> Task<T>
    where
        T: Send + 'static;
}

#[cfg(not(target_arch = "wasm32"))]
pub trait TaskCompat {
    fn spawn_compat<T>(
        &self,
        future: impl core::future::Future<Output = T> + Send + 'static,
    ) -> Task<T>
    where
        T: Send + 'static;
}

impl TaskCompat for IoTaskPool {
    #[cfg(target_arch = "wasm32")]
    fn spawn_compat<T>(&self, future: impl core::future::Future<Output = T> + 'static) -> Task<T>
    where
        T: Send + 'static,
    {
        self.spawn(future)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn spawn_compat<T>(
        &self,
        future: impl core::future::Future<Output = T> + Send + 'static,
    ) -> Task<T>
    where
        T: Send + 'static,
    {
        self.spawn(async_compat::Compat::new(future))
    }
}

#[derive(SystemParam)]
pub struct SceneSpawnerPlus<'w, 's> {
    scene_spawner: ResMut<'w, SceneSpawner>,
    asset_server: Res<'w, AssetServer>,
    query: Query<
        'w,
        's,
        (
            Option<&'static Mesh3d>,
            Option<&'static MeshMaterial3d<StandardMaterial>>,
        ),
    >,
}

impl std::ops::Deref for SceneSpawnerPlus<'_, '_> {
    type Target = SceneSpawner;

    fn deref(&self) -> &Self::Target {
        &self.scene_spawner
    }
}

impl std::ops::DerefMut for SceneSpawnerPlus<'_, '_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.scene_spawner
    }
}

impl SceneSpawnerPlus<'_, '_> {
    pub fn instance_is_really_ready(&self, instance: InstanceId) -> bool {
        if !self.scene_spawner.instance_is_ready(instance) {
            return false;
        }

        fn check_handle(asset_server: &AssetServer, id: impl Into<UntypedAssetId>) -> bool {
            let id = id.into();
            if asset_server.load_state(id).is_loading() {
                return false;
            }

            if asset_server
                .recursive_dependency_load_state(id)
                .is_loading()
            {
                return false;
            }

            true
        }

        for scene_ent in self.scene_spawner.iter_instance_entities(instance) {
            // an entity of the instance may be gone: glTF processing despawns directional lights
            let Ok((maybe_h_mat, maybe_h_mesh)) = self.query.get(scene_ent) else {
                continue;
            };
            if maybe_h_mat.is_some_and(|h| !check_handle(&self.asset_server, h.as_asset_id())) {
                return false;
            }
            if maybe_h_mesh.is_some_and(|h| !check_handle(&self.asset_server, h.as_asset_id())) {
                return false;
            }
        }

        true
    }
}

pub trait ReportErr {
    fn report(self)
    where
        Self: Sized,
    {
    }
}

impl<T, E: std::fmt::Debug> ReportErr for Result<T, E> {
    #[track_caller]
    fn report(self)
    where
        Self: Sized,
    {
        if let Err(e) = self {
            let caller = Location::caller();
            error!("Unexpected application error : {e:?} @ {caller}")
        }
    }
}

pub trait InvertedScaleExt {
    /// Test wether the scale has 1 or 3 negative axis
    fn is_inverted(&self) -> bool;
}

impl InvertedScaleExt for GlobalTransform {
    fn is_inverted(&self) -> bool {
        self.scale().is_inverted()
    }
}

impl InvertedScaleExt for Transform {
    fn is_inverted(&self) -> bool {
        self.scale.is_inverted()
    }
}

impl InvertedScaleExt for Vec3 {
    fn is_inverted(&self) -> bool {
        (self.x < 0.) ^ (self.y < 0.) ^ (self.z < 0.)
    }
}

pub trait UrlLoopbackExt {
    fn is_loopback(&self) -> bool;
}

impl UrlLoopbackExt for url::Url {
    fn is_loopback(&self) -> bool {
        match self.host() {
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            Some(url::Host::Domain(domain)) => domain == "localhost",
            _ => false,
        }
    }
}

/// [`UrlLoopbackExt::is_loopback`] for a url still held as a string; one that does not parse is
/// not loopback.
pub fn is_loopback_url(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|url| url.is_loopback())
}

/// Replace every `access_token` query value with `REDACTED`, keeping the rest of the text: a
/// LiveKit room url carries its credential there, and neither scenes nor logs may see it. A value
/// ends at `&` or at anything that closes it in `Debug` output (a quote, bracket or whitespace), so
/// this works on a formatted value as well as on a bare url.
pub fn redact_access_token(text: &str) -> String {
    const KEY: &str = "access_token=";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(KEY) {
        let (head, tail) = rest.split_at(at + KEY.len());
        out.push_str(head);
        out.push_str("REDACTED");
        let end = tail
            .find(|c: char| {
                matches!(c, '&' | '"' | '\'' | ')' | ']' | '}' | ',') || c.is_whitespace()
            })
            .unwrap_or(tail.len());
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

/// Formats the host and effective port shown in a scene network permission prompt.
pub fn prompt_origin(url: &url::Url) -> Option<String> {
    let host = url.host_str().filter(|host| !host.is_empty())?;
    let port = url.port_or_known_default().filter(|port| *port != 0)?;
    Some(format!("{}://{host}:{port}", url.scheme()))
}

/// True if an IP must never be reachable from scene-controlled requests (SSRF guard):
/// loopback, private RFC1918, CGNAT, link-local (incl. cloud metadata 169.254.169.254),
/// IETF protocol assignments, reserved, multicast, unique-local/link-local/site-local v6,
/// Teredo, benchmarking and documentation ranges, unspecified, and IPv6 addresses that carry a
/// forbidden IPv4 address (see [`embedded_ipv4`]).
pub fn is_forbidden_ip(ip: &std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_documentation()
                || v4.is_multicast()
                || o[0] == 0
                // reserved 240.0.0.0/4, broadcast included
                || o[0] >= 240
                // carrier-grade NAT 100.64.0.0/10
                || (o[0] == 100 && (o[1] & 0xc0) == 64)
                // IETF protocol assignments 192.0.0.0/24, DS-Lite AFTR/B4 included
                || o[..3] == [192, 0, 0]
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = embedded_ipv4(v6) {
                return is_forbidden_ip(&IpAddr::V4(v4));
            }
            let seg = v6.segments();
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                // unique local fc00::/7
                || (seg[0] & 0xfe00) == 0xfc00
                // link local fe80::/10
                || (seg[0] & 0xffc0) == 0xfe80
                // local-use NAT64 64:ff9b:1::/48; where the IPv4 address sits is site-chosen
                || seg[..3] == [0x64, 0xff9b, 1]
                // Teredo 2001::/32, whatever client address it carries
                || seg[..2] == [0x2001, 0]
                // benchmarking 2001:2::/48
                || seg[..3] == [0x2001, 2, 0]
                // documentation 2001:db8::/32 and 3fff::/20
                || seg[..2] == [0x2001, 0xdb8]
                || (seg[0] == 0x3fff && seg[1] < 0x1000)
                // deprecated site-local fec0::/10
                || (seg[0] & 0xffc0) == 0xfec0
        }
    }
}

/// The IPv4 address an IPv6 address carries to a translator or tunnel: v4-mapped
/// `::ffff:0:0/96`, SIIT `::ffff:0:0:0/96`, v4-compatible `::/96`, NAT64 `64:ff9b::/96`
/// and 6to4 `2002::/16`.
fn embedded_ipv4(v6: &std::net::Ipv6Addr) -> Option<std::net::Ipv4Addr> {
    let seg = v6.segments();
    let o = v6.octets();
    let low = || std::net::Ipv4Addr::new(o[12], o[13], o[14], o[15]);
    match seg {
        [0, 0, 0, 0, 0, 0xffff, ..]
        | [0, 0, 0, 0, 0xffff, 0, ..]
        | [0, 0, 0, 0, 0, 0, ..]
        | [0x64, 0xff9b, 0, 0, 0, 0, ..] => Some(low()),
        [0x2002, ..] => Some(std::net::Ipv4Addr::new(o[2], o[3], o[4], o[5])),
        _ => None,
    }
}

/// SSRF guard for scene-controlled URLs (fetch / signedFetch / readFile). Enforces an
/// http(s)/ws(s) scheme and resolves the host, rejecting if ANY resolved address is
/// non-public (defeats a literal private IP and static-DNS pointers to internal hosts).
/// `allow_private` permits the local network for preview and trusted native system scenes,
/// while excluding link-local and cloud metadata addresses.
/// Native-only: it is invoked exclusively from the native request-executing ops; the
/// wasm/web client relies on the browser's own network sandbox.
#[cfg(not(target_arch = "wasm32"))]
pub async fn assert_public_url(url_str: &str, allow_private: bool) -> Result<(), anyhow::Error> {
    let url = url::Url::parse(url_str)?;
    match url.scheme() {
        "https" | "http" | "wss" | "ws" => {}
        other => anyhow::bail!("scheme `{other}` is not allowed"),
    }
    if allow_private && url.is_loopback() {
        return Ok(());
    }
    let host = url
        .host_str()
        .ok_or_else(|| anyhow::anyhow!("request URL has no host"))?
        .to_owned();
    let port = url.port_or_known_default().unwrap_or(443);
    resolve_public_addrs(&host, port, allow_private).await?;
    Ok(())
}

/// True for addresses on this machine or its local network: loopback and RFC1918 / IPv6
/// unique-local. Deliberately EXCLUDES link-local (`169.254/16`, `fe80::/10`) so cloud
/// metadata (`169.254.169.254` and `fd00:ec2::254`) stays unreachable even where local
/// network access is permitted. This is the set that `allow_private` opens up.
/// Embedded IPv4 forms are not decoded: preview refuses them, and DNS64 never synthesizes
/// the well-known prefix for private IPv4 (RFC 6052 Â§3.1).
#[cfg(not(target_arch = "wasm32"))]
pub fn is_private_lan(ip: &std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private(),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_private_lan(&IpAddr::V4(mapped));
            }
            // EC2 metadata has a unique-local IPv6 address.
            let metadata = [0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x254];
            v6.is_loopback() || ((v6.segments()[0] & 0xfe00) == 0xfc00 && v6.segments() != metadata)
        }
    }
}

/// The error [`validate_public_addrs`] returns, so callers can tell a policy refusal from a
/// network failure.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
pub struct NonPublicAddress;

#[cfg(not(target_arch = "wasm32"))]
impl std::fmt::Display for NonPublicAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("request to a non-public address is not allowed")
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl std::error::Error for NonPublicAddress {}

/// Reject the set unless EVERY address is public (or, under `allow_private`, on the local
/// network) with [`NonPublicAddress`]. Whole-set rejection is deliberate â€” see
/// [`resolve_public_addrs`]. This is the pure validation step, shared by the fetch resolver
/// and the scene WebSocket, which re-validates its resolver's answer before dialling it.
#[cfg(not(target_arch = "wasm32"))]
pub fn validate_public_addrs(
    addrs: &[std::net::SocketAddr],
    allow_private: bool,
) -> Result<(), anyhow::Error> {
    for addr in addrs {
        if allow_private && is_private_lan(&addr.ip()) {
            continue;
        }
        if is_forbidden_ip(&addr.ip()) {
            return Err(NonPublicAddress.into());
        }
    }
    Ok(())
}

/// Resolve `host:port` and reject the answer unless EVERY address is public.
///
/// Rejecting the whole answer rather than filtering out the bad records is deliberate: a
/// host that replies with a mix of public and private addresses is doing so on purpose,
/// and silently dropping the private ones would let the request proceed looking legitimate.
///
/// This is the shared primitive behind [`assert_public_url`] (pre-flight, by URL) and the
/// connect-time resolver used by every scene http client, so both reach the same verdict
/// from the same code. `allow_private` (preview, or a non-server super-user scene) permits
/// [`is_private_lan`] addresses but never link-local, so metadata stays blocked in every mode.
#[cfg(not(target_arch = "wasm32"))]
pub async fn resolve_public_addrs(
    host: &str,
    port: u16,
    allow_private: bool,
) -> Result<Vec<std::net::SocketAddr>, anyhow::Error> {
    use std::net::ToSocketAddrs;
    // std resolver on the blocking pool (avoids pulling tokio's `net` feature into the
    // wasm-shared workspace dependency)
    let hostport = format!("{host}:{port}");
    let addrs = tokio::task::spawn_blocking(move || {
        hostport.to_socket_addrs().map(|it| it.collect::<Vec<_>>())
    })
    .await?
    .map_err(|e| anyhow::anyhow!("could not resolve host `{host}`: {e}"))?;
    if addrs.is_empty() {
        anyhow::bail!("host `{host}` did not resolve to any address");
    }
    validate_public_addrs(&addrs, allow_private)?;
    Ok(addrs)
}

/// A colour ramp keyed by a normalized parameter in `[0, 1)` (e.g. time of day).
/// Stops are sorted ascending; sampling wraps across the ends (last -> first).
pub struct Gradient(pub &'static [(f32, Vec3)]);

impl Gradient {
    pub fn sample(&self, t: f32) -> Vec3 {
        let stops = self.0;
        let t = t.rem_euclid(1.0);
        let first = stops.first().unwrap();
        let last = stops.last().unwrap();
        if t <= first.0 {
            // wrap: blend from last stop to first
            let span = first.0 + (1.0 - last.0);
            let f = if span > 0.0 {
                (t + (1.0 - last.0)) / span
            } else {
                0.0
            };
            return last.1.lerp(first.1, f);
        }
        if t >= last.0 {
            let span = first.0 + (1.0 - last.0);
            let f = if span > 0.0 { (t - last.0) / span } else { 0.0 };
            return last.1.lerp(first.1, f);
        }
        for pair in stops.windows(2) {
            let (t0, c0) = pair[0];
            let (t1, c1) = pair[1];
            if t >= t0 && t <= t1 {
                return c0.lerp(c1, (t - t0) / (t1 - t0));
            }
        }
        last.1
    }
}

/// A scalar ramp, sampled the same way as [`Gradient`] (wraps across the ends).
pub struct Curve(pub &'static [(f32, f32)]);

impl Curve {
    pub fn sample(&self, t: f32) -> f32 {
        let stops = self.0;
        let t = t.rem_euclid(1.0);
        let first = stops.first().unwrap();
        let last = stops.last().unwrap();
        if t <= first.0 {
            let span = first.0 + (1.0 - last.0);
            let f = if span > 0.0 {
                (t + (1.0 - last.0)) / span
            } else {
                0.0
            };
            return last.1 + (first.1 - last.1) * f;
        }
        if t >= last.0 {
            let span = first.0 + (1.0 - last.0);
            let f = if span > 0.0 { (t - last.0) / span } else { 0.0 };
            return last.1 + (first.1 - last.1) * f;
        }
        for pair in stops.windows(2) {
            let (t0, c0) = pair[0];
            let (t1, c1) = pair[1];
            if t >= t0 && t <= t1 {
                return c0 + (c1 - c0) * (t - t0) / (t1 - t0);
            }
        }
        last.1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_only_the_access_token() {
        assert_eq!(
            redact_access_token("livekit:wss://x/room?access_token=secret&x=1"),
            "livekit:wss://x/room?access_token=REDACTED&x=1"
        );
        assert_eq!(
            redact_access_token("livekit:wss://x?access_token=secret"),
            "livekit:wss://x?access_token=REDACTED"
        );
        assert_eq!(redact_access_token("livekit:wss://x"), "livekit:wss://x");
        assert_eq!(
            redact_access_token(
                r#"SpawnRoom("livekit:wss://x?access_token=a.b-c") and Some("y?access_token=d")"#
            ),
            r#"SpawnRoom("livekit:wss://x?access_token=REDACTED") and Some("y?access_token=REDACTED")"#
        );
    }

    /// The egress policy hinges on this split: `allow_private` opens loopback and
    /// the local network, but link-local â€” including cloud metadata `169.254.169.254` â€” is
    /// NOT `is_private_lan`, so it stays `is_forbidden_ip` and is refused in every mode.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn private_lan_excludes_link_local_metadata() {
        use std::net::IpAddr;
        let lan: &[&str] = &["127.0.0.1", "10.0.0.1", "192.168.1.1", "172.16.5.4", "::1"];
        for s in lan {
            let ip: IpAddr = s.parse().unwrap();
            assert!(is_private_lan(&ip), "{s} should count as local network");
        }
        // fc00::/7 unique-local is local network; fe80::/10 link-local is not
        assert!(is_private_lan(&"fc00::1".parse().unwrap()));
        assert!(!is_private_lan(&"fe80::1".parse().unwrap()));

        // the metadata endpoint: never local network, always forbidden â€” so a preview
        // `allow_private` skip never reaches it.
        for address in ["169.254.169.254", "::ffff:169.254.169.254", "fd00:ec2::254"] {
            let meta: IpAddr = address.parse().unwrap();
            assert!(
                !is_private_lan(&meta),
                "{address} must not be local network"
            );
            assert!(is_forbidden_ip(&meta), "{address} must stay forbidden");
        }

        // ordinary public address is neither
        let pubip: IpAddr = "8.8.8.8".parse().unwrap();
        assert!(!is_private_lan(&pubip));
        assert!(!is_forbidden_ip(&pubip));
    }

    #[test]
    fn permission_prompt_requires_a_host_and_a_usable_port() {
        for raw in ["https://example.org:0/", "wss://example.org:0/", "file:///"] {
            assert_eq!(prompt_origin(&url::Url::parse(raw).unwrap()), None);
        }
    }

    #[test]
    fn special_purpose_ranges_are_forbidden() {
        for address in [
            // IETF protocol assignments, reserved, broadcast, multicast
            "192.0.0.1",
            "192.0.0.255",
            "240.0.0.1",
            "255.255.255.255",
            "224.0.0.1",
            "239.255.255.250",
            "ff02::1",
            "ff0e::1",
            // NAT64 64:ff9b::/96 to private, loopback and metadata
            "64:ff9b::a00:5",
            "64:ff9b::7f00:1",
            "64:ff9b::a9fe:a9fe",
            // local-use NAT64, whatever the embedding
            "64:ff9b:1::a00:5",
            "64:ff9b:1:808:808::",
            // SIIT
            "::ffff:0:a00:5",
            "::ffff:0:7f00:1",
            "::ffff:0:a9fe:a9fe",
            // v4-compatible
            "::a00:5",
            "::7f00:1",
            "::a9fe:a9fe",
            // 6to4 to private and metadata
            "2002:a00:5::1",
            "2002:a9fe:a9fe::",
            "2002:c0a8:101::1",
            // Teredo, here with an obfuscated loopback client
            "2001:0:4136:e378:8000:63bf:80ff:fffe",
            "2001::1",
            // benchmarking, documentation, site-local
            "2001:2::1",
            "2001:db8::1",
            "3fff::1",
            "3fff:fff::1",
            "fec0::1",
            "feff::1",
        ] {
            let ip: std::net::IpAddr = address.parse().unwrap();
            assert!(is_forbidden_ip(&ip), "{address} must be forbidden");
        }
        for address in [
            "8.8.8.8",
            // fake-IP proxies (Clash, sing-box, Surge) resolve every hostname here
            "198.18.0.1",
            "198.19.255.255",
            "192.0.1.1",
            "223.255.255.255",
            "64:ff9b::808:808",
            "::ffff:0:808:808",
            "::808:808",
            "2002:808:808::1",
            "2001:4860:4860::8888",
            "2001:1::1",
            "2001:2:1::1",
            "2001:db9::1",
            "3ffe::1",
            "3fff:1000::1",
            "4000::1",
            "2a00:1450::1",
        ] {
            let ip: std::net::IpAddr = address.parse().unwrap();
            assert!(!is_forbidden_ip(&ip), "{address} is public");
        }
    }

    /// End-to-end on the shared primitive both the fetch resolver and the scene WebSocket
    /// depend on: literal private/loopback is refused normally and allowed only under
    /// `allow_private`, while cloud metadata stays refused even then. Uses literal IPs so no
    /// network lookup happens.
    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn resolve_public_addrs_enforces_egress_policy() {
        assert!(resolve_public_addrs("127.0.0.1", 80, false).await.is_err());
        assert!(resolve_public_addrs("127.0.0.1", 80, true).await.is_ok());
        assert!(resolve_public_addrs("192.168.1.1", 80, false)
            .await
            .is_err());
        assert!(resolve_public_addrs("192.168.1.1", 80, true).await.is_ok());
        // link-local / metadata: refused in every mode, preview included
        assert!(resolve_public_addrs("169.254.169.254", 80, true)
            .await
            .is_err());
        assert!(resolve_public_addrs("[fd00:ec2::254]", 80, true)
            .await
            .is_err());
    }

    #[test]
    fn inverted_scale() {
        macro_rules! make_test {
            ($vec:expr, true) => {
                assert!($vec.is_inverted());
            };
            ($vec:expr, false) => {
                assert!(!$vec.is_inverted());
            };
        }

        make_test!(Vec3::ZERO, false);
        make_test!(Vec3::new(1., 0., 0.), false);
        make_test!(Vec3::new(0., 1., 0.), false);
        make_test!(Vec3::new(0., 0., 1.), false);
        make_test!(Vec3::new(1., 1., 0.), false);
        make_test!(Vec3::new(1., 0., 1.), false);
        make_test!(Vec3::new(0., 1., 1.), false);
        make_test!(Vec3::new(1., 1., 1.), false);
        make_test!(Vec3::new(-1., 1., 1.), true);
        make_test!(Vec3::new(1., -1., 1.), true);
        make_test!(Vec3::new(1., 1., -1.), true);
        make_test!(Vec3::new(-1., -1., 1.), false);
        make_test!(Vec3::new(-1., 1., -1.), false);
        make_test!(Vec3::new(1., -1., -1.), false);
        make_test!(Vec3::new(-1., -1., -1.), true);
    }
}

/// Join a path fragment that came from outside, keeping the result under the base.
pub trait JoinRelativeExt {
    /// `self.join(rhs)`, or `None` if `rhs` would escape `self`.
    ///
    /// [`Path::join`] and [`PathBuf::push`] discard the base entirely when the right side is
    /// absolute, so any fragment whose contents we do not control has to be checked first.
    ///
    /// Tests the components rather than [`Path::is_absolute`], which on windows demands both a
    /// prefix and a root and so answers `false` for `C:x` and `\\windows\\x` - both of which still
    /// replace all or part of the base. Ordinary separators are fine; only escapes are rejected.
    fn join_relative(&self, rhs: impl AsRef<Path>) -> Option<PathBuf>;
}

impl JoinRelativeExt for Path {
    fn join_relative(&self, rhs: impl AsRef<Path>) -> Option<PathBuf> {
        let rhs = rhs.as_ref();
        use std::path::Component;
        let escapes = rhs.components().any(|c| {
            matches!(
                c,
                Component::Prefix(_) | Component::RootDir | Component::ParentDir
            )
        });
        (!escapes).then(|| self.join(rhs))
    }
}

pub fn watch_send_if_modified<T: PartialEq>(
    watch: &tokio::sync::watch::Sender<T>,
    value: T,
) -> bool {
    watch.send_if_modified(|old_value| {
        let diff = old_value != &value;
        *old_value = value;
        diff
    })
}

#[cfg(test)]
mod join_relative_tests {
    use super::*;

    #[test]
    fn only_escapes_are_rejected() {
        let base = Path::new("/cache");
        for ok in ["abc", "b64-aGVsbG8/d29ybGQ", "a/b", "./a"] {
            assert!(base.join_relative(ok).is_some(), "{ok} should be allowed");
        }
        // a `b64-` id is standard base64, so `/` is expected and must stay allowed
        assert_eq!(
            base.join_relative("b64-aGVsbG8/d29ybGQ"),
            Some(PathBuf::from("/cache/b64-aGVsbG8/d29ybGQ"))
        );
        for bad in ["/etc/x", "../x", "a/../../x"] {
            assert!(
                base.join_relative(bad).is_none(),
                "{bad} should be rejected"
            );
        }
        // these are only prefix/root components on windows; elsewhere they are ordinary names,
        // which is the correct platform answer - `Component` decides, not a hand-rolled rule
        #[cfg(windows)]
        for bad in [r"\\host\share", r"C:\x", "C:x", r"\windows\x"] {
            assert!(
                base.join_relative(bad).is_none(),
                "{bad} should be rejected"
            );
        }
    }
}
