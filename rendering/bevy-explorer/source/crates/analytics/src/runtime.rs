use bevy::{platform::time::Instant, prelude::*};
use common::{
    runtime_analytics::{AvatarLoadReport, AvatarLoadStage, MediaSourceType, RuntimeAnalytics},
    sets::SceneSets,
    structs::{home_account, AppConfig, PinnedHome, PrimaryUser},
};
use serde_json::{json, Value};
use wallet::Wallet;

use crate::{
    data_definition::SegmentEvent,
    segment_system::{SegmentConfig, SegmentMetricsEvents},
};

pub(super) fn add_runtime_reader(app: &mut App) {
    app.add_event::<RuntimeAnalytics>()
        .add_systems(Update, report.in_set(SceneSets::PostLoop));
}

fn report(
    mut events: EventReader<RuntimeAnalytics>,
    config: Res<SegmentConfig>,
    app_config: Res<AppConfig>,
    mut metrics: ResMut<SegmentMetricsEvents>,
    mut commands: Commands,
) {
    metrics.update_pointer_scope(app_config.terms_accepted().then_some(config.common()));
    for event in events.read() {
        if matches!(event, RuntimeAnalytics::SceneLoadFinished { scene_hash, .. } if !reportable_scene_hash(scene_hash))
        {
            continue;
        }
        let wire = SegmentEvent::Runtime(event.clone());
        if let RuntimeAnalytics::MediaStreamOpened {
            scene,
            video,
            source_type,
        } = *event
        {
            let common = config.common().clone();
            commands.queue(move |world: &mut World| {
                let Ok(mut root) = world.get_entity_mut(scene) else {
                    return;
                };
                let mut samples = root.entry::<MediaOpenSamples>().or_default().into_mut();
                if samples.record(video, source_type) {
                    world
                        .resource_mut::<SegmentMetricsEvents>()
                        .add_event(wire, &common);
                }
            });
        } else {
            metrics.add_event(wire, config.common());
        }
    }
}

pub(crate) fn report_home(
    app_config: Res<AppConfig>,
    wallet: Option<Res<Wallet>>,
    config: Res<SegmentConfig>,
    mut metrics: ResMut<SegmentMetricsEvents>,
    mut last: Local<Option<(String, Option<PinnedHome>)>>,
) {
    let Some(wallet) = wallet.as_ref().filter(|wallet| !wallet.is_guest()) else {
        *last = None;
        return;
    };
    let Some(address) = wallet.address() else {
        *last = None;
        return;
    };
    if !app_config.is_changed() && !wallet.is_changed() {
        return;
    }
    let account = home_account(&address);
    let home = app_config.pinned_home(Some(&account));
    let changed = last.as_ref().is_some_and(|(previous_account, previous)| {
        *previous_account == account && *previous != home
    });
    if changed {
        metrics.add_event(SegmentEvent::HomePositionSet(home.clone()), config.common());
    }
    *last = Some((account, home));
}

fn reportable_scene_hash(hash: &str) -> bool {
    (hash.starts_with("baf") || hash.starts_with("Qm"))
        && (32..=128).contains(&hash.len())
        && hash.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

#[derive(Default)]
pub(crate) struct AvatarTiming {
    owner: Option<Entity>,
    first_report: usize,
    last_reported_outfit: Option<u64>,
    resolving: Option<Instant>,
    assembling: Option<AvatarAssembly>,
}

struct AvatarAssembly {
    build: Entity,
    outfit_key: u64,
    started: Instant,
    resolution: std::time::Duration,
    wearables_count: usize,
    visible_wearables_count: usize,
}

impl AvatarTiming {
    fn select_scope(&mut self, owner: Option<Entity>, first_report: usize) {
        if self.owner != owner || self.first_report != first_report {
            *self = Self {
                owner,
                first_report,
                ..Default::default()
            };
        }
    }

    fn observe(&mut self, report: &AvatarLoadReport) -> Option<SegmentEvent> {
        if self.owner != Some(report.owner) {
            return None;
        }
        match report.stage {
            AvatarLoadStage::Resolving => self.resolving = Some(report.at),
            AvatarLoadStage::Unchanged => self.resolving = None,
            AvatarLoadStage::Cancelled | AvatarLoadStage::Failed { .. } => {
                self.resolving = None;
                self.assembling = None;
            }
            AvatarLoadStage::Retry { build } => {
                if self
                    .assembling
                    .as_ref()
                    .is_some_and(|assembly| assembly.build == build)
                {
                    self.assembling = None;
                    self.resolving.get_or_insert(report.at);
                }
            }
            AvatarLoadStage::Loading {
                build,
                outfit_key,
                wearables_count,
                visible_wearables_count,
                ..
            } => {
                // Removing a scene override can rebuild the same profile repeatedly.
                let unreported = outfit_key.filter(|key| Some(*key) != self.last_reported_outfit);
                self.assembling =
                    self.resolving
                        .take()
                        .zip(unreported)
                        .map(|(started, outfit_key)| AvatarAssembly {
                            build,
                            outfit_key,
                            started: report.at,
                            resolution: report.at.saturating_duration_since(started),
                            wearables_count,
                            visible_wearables_count,
                        });
            }
            AvatarLoadStage::Finished { build, .. } => {
                if self
                    .assembling
                    .as_ref()
                    .is_some_and(|assembly| assembly.build == build)
                {
                    let assembly = self.assembling.take().unwrap();
                    self.last_reported_outfit = Some(assembly.outfit_key);
                    return Some(SegmentEvent::AvatarResolved {
                        wearables_count: assembly.wearables_count,
                        visible_wearables_count: assembly.visible_wearables_count,
                        wearables_resolved: assembly.resolution,
                        instantiated: report.at.saturating_duration_since(assembly.started),
                    });
                }
            }
        }
        None
    }
}

pub(crate) fn report_avatar(
    mut reports: EventReader<AvatarLoadReport>,
    player: Query<Entity, With<PrimaryUser>>,
    mut timing: Local<AvatarTiming>,
    config: Res<SegmentConfig>,
    mut metrics: ResMut<SegmentMetricsEvents>,
) {
    timing.select_scope(player.single().ok(), config.first_avatar_report);
    for (report, id) in reports.read_with_id() {
        if id.id < config.first_avatar_report {
            continue;
        }
        if let Some(event) = timing.observe(report) {
            metrics.add_event(event, config.common());
        }
    }
}

/// Attached on the first observation. Unloading the scene also clears its eight sample slots.
#[derive(Component, Default)]
struct MediaOpenSamples([[bool; 4]; 2]);

impl MediaOpenSamples {
    fn record(&mut self, video: bool, source: MediaSourceType) -> bool {
        let category = match source {
            MediaSourceType::Http => 0,
            MediaSourceType::Https => 1,
            MediaSourceType::SceneContent => 2,
            MediaSourceType::Other => 3,
        };
        !std::mem::replace(&mut self.0[usize::from(video)][category], true)
    }
}

pub(crate) fn name_and_properties(event: &RuntimeAnalytics) -> Option<(&'static str, Value)> {
    Some(match event {
        RuntimeAnalytics::NearbyVoicePtt => ("nearby_voice_speak_ptt", json!({})),
        RuntimeAnalytics::MediaStreamOpened {
            video, source_type, ..
        } => (
            "media_stream_opened",
            json!({
                "media_kind": if *video { "video" } else { "audio" },
                "source_type": match source_type {
                    MediaSourceType::Http => "http",
                    MediaSourceType::Https => "https",
                    MediaSourceType::SceneContent => "scene_content",
                    MediaSourceType::Other => "other",
                },
            }),
        ),
        RuntimeAnalytics::SceneLoadFinished {
            scene_hash,
            elapsed,
            success,
        } => {
            if !reportable_scene_hash(scene_hash) {
                return None;
            }
            (
                "Explorer Scene Load Times",
                json!({ "scene_hash": scene_hash, "elapsed": elapsed.as_secs_f64(), "success": success }),
            )
        }
        RuntimeAnalytics::ProfileFetched {
            compact,
            elapsed,
            found,
        } => (
            if *found {
                "profile_retrieved"
            } else {
                "profile_retrieval_failed"
            },
            json!({
                "tier": if *compact { "compact" } else { "full" },
                "duration": elapsed.as_millis(),
            }),
        ),
        // The analytics queue folds pointer requests into bounded summaries.
        RuntimeAnalytics::SceneEntitiesRetrieved { .. }
        | RuntimeAnalytics::AvatarAttachmentRetrieved { .. } => return None,
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn avatar_timing_uses_the_local_current_build_and_restarts_on_retry() {
        let mut world = World::new();
        let [local, remote, failed, ready] = std::array::from_fn(|_| world.spawn_empty().id());
        let mut state = AvatarTiming::default();
        state.select_scope(Some(local), 0);
        let start = Instant::now();
        let mut observe = |owner, stage, ms| {
            state.observe(&AvatarLoadReport {
                owner,
                stage,
                at: start + Duration::from_millis(ms),
            })
        };
        let loading = |build| AvatarLoadStage::Loading {
            build,
            outfit_key: Some(1),
            body_shape: "body".into(),
            wearables_count: 7,
            visible_wearables_count: 5,
        };
        let finished = |build| AvatarLoadStage::Finished {
            build,
            body_shape: "body".into(),
        };
        assert!(observe(local, AvatarLoadStage::Resolving, 0).is_none());
        assert!(observe(remote, AvatarLoadStage::Resolving, 5).is_none());
        assert!(observe(local, loading(failed), 10).is_none());
        assert!(observe(local, AvatarLoadStage::Retry { build: failed }, 40).is_none());
        assert!(observe(local, loading(ready), 60).is_none());
        assert!(observe(local, finished(failed), 70).is_none());
        assert!(observe(remote, finished(ready), 80).is_none());
        assert_eq!(
            observe(local, finished(ready), 110)
                .unwrap()
                .name_and_properties(),
            Some((
                "avatar_resolved".to_owned(),
                json!({
                    "wearables_count": 7,
                    "visible_wearables_count": 5,
                    "wearables_resolution_duration": 20,
                    "instantiation_duration": 50,
                    "total_duration": 70,
                }),
            ))
        );
        assert!(observe(local, finished(ready), 120).is_none());
    }

    #[test]
    fn scene_overrides_and_restoring_the_same_profile_do_not_repeat_avatar_resolved() {
        let mut world = World::new();
        let player = world.spawn_empty().id();
        let mut timing = AvatarTiming::default();
        timing.select_scope(Some(player), 0);
        let mut complete = |outfit_key| {
            let build = world.spawn_empty().id();
            for stage in [
                AvatarLoadStage::Resolving,
                AvatarLoadStage::Loading {
                    build,
                    outfit_key,
                    body_shape: "body".into(),
                    wearables_count: 7,
                    visible_wearables_count: 5,
                },
            ] {
                assert!(timing
                    .observe(&AvatarLoadReport::now(player, stage))
                    .is_none());
            }
            timing
                .observe(&AvatarLoadReport::now(
                    player,
                    AvatarLoadStage::Finished {
                        build,
                        body_shape: "body".into(),
                    },
                ))
                .is_some()
        };
        assert!(complete(Some(1)));
        for _ in 0..3 {
            assert!(!complete(None)); // scene supplies the player's shape
            assert!(!complete(None)); // scene changes its override
            assert!(!complete(Some(1))); // scene removes its override
        }
        assert!(complete(Some(2))); // a new player profile finishes assembling
    }

    struct AvatarReportsApp {
        app: App,
        player: Entity,
        listener: common::rpc::RpcStreamReceiver<system_bridge::AnalyticsEvent>,
    }

    impl AvatarReportsApp {
        fn new() -> Self {
            let (mut app, listener) = runtime_app();
            app.add_event::<AvatarLoadReport>()
                .add_systems(Update, report_avatar);
            let player = app.world_mut().spawn(PrimaryUser::default()).id();
            Self {
                app,
                player,
                listener,
            }
        }

        fn identify(&mut self, account: Option<(&str, bool)>) {
            self.app
                .world_mut()
                .resource_scope(|world, mut config: Mut<SegmentConfig>| {
                    let reports = world.resource::<Events<AvatarLoadReport>>();
                    if let Some((address, guest)) = account {
                        config.update_identity(address.into(), guest, reports);
                    } else {
                        config.reset_identity(reports);
                    }
                });
        }

        fn stage(&mut self, stage: AvatarLoadStage) {
            self.app
                .world_mut()
                .send_event(AvatarLoadReport::now(self.player, stage));
        }

        fn start_build(&mut self, key: u64) -> Entity {
            let build = self.app.world_mut().spawn_empty().id();
            self.stage(AvatarLoadStage::Resolving);
            self.stage(AvatarLoadStage::Loading {
                build,
                outfit_key: Some(key),
                body_shape: "body".into(),
                wearables_count: 7,
                visible_wearables_count: 5,
            });
            build
        }

        fn finish(&mut self, build: Entity) {
            self.stage(AvatarLoadStage::Finished {
                build,
                body_shape: "body".into(),
            });
        }

        fn events(&mut self) -> Vec<String> {
            self.app.update();
            std::iter::from_fn(|| self.listener.try_recv().ok().map(|event| event.event)).collect()
        }
    }

    #[test]
    fn account_switch_discards_in_flight_and_buffered_avatar_builds() {
        let mut reports = AvatarReportsApp::new();
        reports.identify(Some(("0xa", false)));
        let pending = reports.start_build(1);
        assert!(reports.events().is_empty());
        reports.identify(None);
        reports.identify(Some(("0xb", false)));
        reports.finish(pending);
        assert!(
            reports.events().is_empty(),
            "previous account's in-flight build"
        );

        let buffered = reports.start_build(2);
        reports.finish(buffered);
        reports.identify(Some(("0xc", false)));
        assert!(
            reports.events().is_empty(),
            "previous account's buffered build"
        );
    }

    #[test]
    fn account_switch_samples_a_new_build_and_leaves_a_reused_avatar_unreported() {
        let mut reports = AvatarReportsApp::new();
        reports.identify(Some(("0xa", false)));
        let first = reports.start_build(1);
        reports.finish(first);
        assert_eq!(reports.events(), ["avatar_resolved"]);

        // Switch wallets, log back into the same wallet, then change its guest status.
        for (logout, guest) in [(true, false), (true, false), (false, true)] {
            if logout {
                reports.identify(None);
            }
            reports.identify(Some(("0xb", guest)));
            reports.stage(AvatarLoadStage::Resolving);
            reports.stage(AvatarLoadStage::Unchanged);
            assert!(reports.events().is_empty());

            // Changing the outline rebuilds the same outfit on a new render entity.
            let rebuilt = reports.start_build(1);
            reports.finish(rebuilt);
            assert_eq!(reports.events(), ["avatar_resolved"]);
            reports.identify(Some(("0xB", guest)));
            let rebuilt_again = reports.start_build(1);
            reports.finish(rebuilt_again);
            assert!(reports.events().is_empty());
        }
    }

    #[test]
    fn home_diff_reports_the_current_account_and_hides_non_world_realms() {
        use crate::segment_system::tests::signed_in;

        let mut app = App::new();
        let (wallet, config) = signed_in(chrono::Utc::now().timestamp_millis(), false);
        let account = home_account(&wallet.address().unwrap());
        let (sender, mut listener) = common::rpc::RpcStreamSender::channel();
        let mut metrics = SegmentMetricsEvents::default();
        metrics.add_listener(sender);
        app.insert_resource(wallet)
            .insert_resource(config)
            .insert_resource(metrics)
            .init_resource::<AppConfig>()
            .add_systems(Update, report_home);
        app.update();
        assert!(listener.try_recv().is_err());

        let home = PinnedHome {
            realm: "private-server?credential.eth".into(),
            location: IVec2::ONE,
        };
        app.world_mut()
            .resource_mut::<AppConfig>()
            .homes
            .insert("another".into(), home.clone());
        app.update();
        assert!(listener.try_recv().is_err());
        for expected in [Some(home), None] {
            let mut config = app.world_mut().resource_mut::<AppConfig>();
            if let Some(home) = expected.as_ref() {
                config.homes.insert(account.clone(), home.clone());
            } else {
                config.homes.remove(&account);
            }
            app.update();
            let sent = listener.try_recv().unwrap();
            assert_eq!(sent.event, "home_position_set");
            assert_eq!(sent.properties["world_name"], "");
            assert_eq!(sent.properties["is_home_set"], expected.is_some());
            app.update();
            assert!(listener.try_recv().is_err());
        }
    }

    fn runtime_app() -> (
        App,
        common::rpc::RpcStreamReceiver<system_bridge::AnalyticsEvent>,
    ) {
        let mut app = App::new();
        let (sender, listener) = common::rpc::RpcStreamSender::channel();
        let mut metrics = SegmentMetricsEvents::default();
        metrics.add_listener(sender);
        app.insert_resource(metrics)
            .insert_resource(SegmentConfig::new(
                "user".into(),
                "session".into(),
                "1".into(),
                None,
                false,
            ))
            .init_resource::<AppConfig>();
        add_runtime_reader(&mut app);
        (app, listener)
    }

    #[test]
    fn media_open_on_the_last_scene_update_is_counted_once() {
        use bevy::ecs::schedule::{LogLevel, ScheduleBuildSettings};

        let (mut app, mut listener) = runtime_app();
        let scene = app.world_mut().spawn_empty().id();
        let publish = move |mut writer: EventWriter<RuntimeAnalytics>| {
            for _ in 0..2 {
                writer.write(RuntimeAnalytics::MediaStreamOpened {
                    scene,
                    video: true,
                    source_type: MediaSourceType::Https,
                });
            }
        };
        app.configure_sets(
            Update,
            (SceneSets::Input, SceneSets::RunLoop, SceneSets::PostLoop).chain(),
        )
        .add_systems(Update, publish.in_set(SceneSets::Input))
        .add_systems(PostUpdate, move |mut commands: Commands| {
            commands.entity(scene).try_despawn();
        })
        .edit_schedule(Update, |schedule| {
            schedule.set_build_settings(ScheduleBuildSettings {
                ambiguity_detection: LogLevel::Error,
                ..default()
            });
        });
        app.update();
        assert_eq!(listener.try_recv().unwrap().event, "media_stream_opened");
        assert!(listener.try_recv().is_err());
        assert!(app.world().get_entity(scene).is_err());
        app.update();
        assert!(listener.try_recv().is_err());
    }

    #[test]
    fn media_opens_are_sampled_once_per_kind_and_source_in_each_loaded_scene() {
        let (mut app, mut listener) = runtime_app();
        let open = |app: &mut App, scene, video, source_type| {
            app.world_mut()
                .send_event(RuntimeAnalytics::MediaStreamOpened {
                    scene,
                    video,
                    source_type,
                });
        };
        let first = app.world_mut().spawn_empty().id();
        for _ in 0..2 {
            for video in [true, false] {
                for kind in [
                    MediaSourceType::Http,
                    MediaSourceType::Https,
                    MediaSourceType::SceneContent,
                    MediaSourceType::Other,
                ] {
                    open(&mut app, first, video, kind);
                }
            }
        }
        app.update();
        let mut received = || std::iter::from_fn(|| listener.try_recv().ok()).count();
        assert_eq!(received(), 8);
        open(&mut app, first, true, MediaSourceType::Https);
        app.update();
        assert_eq!(received(), 0);

        app.world_mut().despawn(first);
        let reloaded = app.world_mut().spawn_empty().id();
        open(&mut app, first, true, MediaSourceType::Https);
        open(&mut app, reloaded, true, MediaSourceType::Https);
        app.update();
        assert_eq!(received(), 1);
    }

    #[test]
    fn engine_measurements_keep_units_and_omit_sensitive_fields() {
        assert_eq!(
            name_and_properties(&RuntimeAnalytics::MediaStreamOpened {
                scene: Entity::PLACEHOLDER,
                video: false,
                source_type: MediaSourceType::Https,
            }),
            Some((
                "media_stream_opened",
                json!({ "media_kind": "audio", "source_type": "https" })
            ))
        );
        assert_eq!(
            name_and_properties(&RuntimeAnalytics::ProfileFetched {
                compact: true,
                elapsed: Duration::from_millis(17),
                found: false,
            }),
            Some((
                "profile_retrieval_failed",
                json!({ "tier": "compact", "duration": 17 })
            ))
        );
        let hash = "bafkreiaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        assert_eq!(
            name_and_properties(&RuntimeAnalytics::SceneLoadFinished {
                scene_hash: hash.into(),
                elapsed: Duration::from_millis(250),
                success: true,
            }),
            Some((
                "Explorer Scene Load Times",
                json!({ "scene_hash": hash, "elapsed": 0.25, "success": true })
            ))
        );
        assert_eq!(
            name_and_properties(&RuntimeAnalytics::SceneLoadFinished {
                scene_hash: "https://example.net/private".into(),
                elapsed: Duration::from_millis(250),
                success: true,
            }),
            None
        );
        assert_eq!(
            name_and_properties(&RuntimeAnalytics::SceneEntitiesRetrieved {
                count: 10,
                failed_count: 2,
                elapsed: Duration::from_millis(123),
                success: true,
            }),
            None
        );
        assert_eq!(
            SegmentEvent::TeleportFinished {
                source: IVec2::new(-1, 2),
                destination: IVec2::new(3, -4),
                elapsed: Duration::from_millis(1250),
            }
            .name_and_properties(),
            Some((
                "teleport_operation_duration".to_owned(),
                json!({ "source": "(-1, 2)", "destination": "(3, -4)", "loading_time": 1.25 })
            ))
        );
    }
}
