use std::fmt::Display;

use crate::{
    settings::{
        imposter_settings::ImposterSetting,
        player_settings::{JogSpeedSetting, RunJumpSetting},
        sensitivity::*,
    },
    SystemApi,
};
use ambient_brightness_setting::AmbientSetting;
use anyhow::anyhow;
use avatar_ghosts_setting::AvatarGhostsSetting;
use avatar_outline_setting::AvatarOutlineSetting;
use bevy::{
    app::{Plugin, Update},
    core_pipeline::prepass::{DepthPrepass, NormalPrepass},
    ecs::{
        schedule::ScheduleLabel,
        system::{StaticSystemParam, SystemParam, SystemParamItem},
    },
    pbr::ScreenSpaceAmbientOcclusion,
    platform::collections::HashSet,
    prelude::*,
};
#[cfg(not(target_arch = "wasm32"))]
use cache_size::CacheSizeSetting;
use chat_reactions::ChatReactionsSetting;
use common::structs::DmPrivacy;
#[cfg(not(target_arch = "wasm32"))]
use common::structs::SsaoSetting;
use common::{
    rpc::RpcStreamSender,
    sets::SceneSets,
    structs::{
        AaSetting, AppConfig, BloomSetting, CameraSmoothing, ChatBubbleVisibility, DofSetting,
        FogSetting, GraphicsSettings, ParcelGrassConfig, ParcelGrassSetting, PlayerLanguage,
        PointAtMarkerVisibility, PreviewMode, PrimaryCamera, SessionGraphics, ShadowSetting,
        SkyReflectionSetting, WindowSetting,
    },
};
use constrain_ui::ConstrainUiSetting;
use frame_rate::FpsTargetSetting;
use language_setting::LanguageSetting;
use left_drag_camera::LeftDragCameraSetting;
use load_distance::{LoadDistanceSetting, UnloadDistanceSetting};
use max_avatars::MaxAvatarsSetting;
use max_avatars_unlimited::UnlimitedAvatarsSetting;
use max_downloads::MaxDownloadsSetting;
use max_lods::{MaxFarLodsSetting, MaxNearLodsSetting};
use mute_mic_in_background_setting::MuteMicInBackgroundSetting;
use oob_setting::OobSetting;
use player_settings::{JumpSetting, RunSpeedSetting, WalkSpeedSetting};
use rings::{FarLodRingSetting, LiveSceneRingSetting, NearLodRingSetting};
use scene_threads::SceneThreadsSetting;
use shadow_settings::{LightCountSetting, ShadowCasterCountSetting, ShadowDistanceSetting};
use spring_bones_setting::SpringBonesSetting;
use video_threads::VideoThreadsSetting;
use volume_settings::{
    AvatarVolumeSetting, MasterVolumeSetting, SceneVolumeSetting, StreamingVolumeSetting,
    SystemVolumeSetting, VoiceChatVolumeSetting, VoiceVolumeSetting,
};

pub mod aa_settings;
pub mod ambient_brightness_setting;
pub mod auto_graphics_setting;
pub mod avatar_ghosts_setting;
pub mod avatar_outline_setting;
pub mod bloom_settings;
pub mod cache_size;
pub mod camera_smoothing;
pub mod chat_bubble_visibility;
pub mod chat_reactions;
pub mod constrain_ui;
mod debug_quality;
pub mod dm_privacy;
pub mod dof_setting;
pub mod fog_settings;
pub mod frame_rate;
pub mod imposter_settings;
pub mod language_setting;
mod left_drag_camera;
pub mod lens_flare_setting;
pub mod load_distance;
pub mod max_avatars;
pub mod max_avatars_unlimited;
pub mod max_downloads;
pub mod max_lods;
// only the web host reports microphones
#[cfg(any(target_arch = "wasm32", test))]
mod microphone_setting;
pub mod mute_mic_in_background_setting;
pub mod oob_setting;
pub mod parcel_grass_settings;
pub mod player_settings;
pub mod point_at_marker_visibility;
pub mod render_scale_setting;
mod rings;
mod scene_control_override;
pub mod scene_threads;
pub mod sensitivity;
pub mod shadow_settings;
pub mod sky_reflection_setting;
pub mod spring_bones_setting;
pub mod ssao_setting;
pub mod video_threads;
pub mod volume_settings;
#[cfg(not(target_arch = "wasm32"))]
pub mod vsync_setting;
pub mod window_settings;

/// Inserts both prepasses while the avatar outline (edge detection) is on or the camera has SSAO
/// (native only), and removes them otherwise, keeping the primary camera's depth prepass, which
/// the jump marker reads. Nothing else needs them: DoF, stars and the fork's focus target use the
/// main-pass depth, and the hover glow follows whatever prepasses the view has.
///
/// SSAO is read from the camera when the command applies, so the outline and SSAO settings reach
/// the same result in either order.
pub fn sync_prepasses(cmds: &mut EntityCommands, graphics: &GraphicsSettings) {
    if graphics.avatar_outline {
        cmds.try_insert((DepthPrepass, NormalPrepass));
    } else {
        cmds.queue(|mut camera: EntityWorldMut| {
            if camera.contains::<ScreenSpaceAmbientOcclusion>() {
                camera.insert((DepthPrepass, NormalPrepass));
            } else if camera.contains::<PrimaryCamera>() {
                camera.remove::<NormalPrepass>();
            } else {
                camera.remove::<(DepthPrepass, NormalPrepass)>();
            }
        });
    }
}

pub struct SettingBridgePlugin;

#[derive(Event)]
pub struct NewCameraEvent(pub Entity);

impl Plugin for SettingBridgePlugin {
    fn build(&self, app: &mut App) {
        let is_preview = app.world().resource::<PreviewMode>().is_preview;

        fn apply_to_camera<S: AppSetting>(
            mut commands: Commands,
            config: Res<AppConfig>,
            session: Res<SessionGraphics>,
            mut new_camera_events: EventReader<NewCameraEvent>,
            param: StaticSystemParam<S::Param>,
        ) {
            let param = param.into_inner();
            for ev in new_camera_events.read() {
                let setting = S::effective(&config, &session);
                setting.apply_to_camera(&param, commands.reborrow(), ev.0);
            }
        }

        fn add_int_setting<T: IntAppSetting>(
            app: &mut App,
            settings: &mut Settings,
            schedule: &mut Schedule,
            config: &AppConfig,
        ) {
            settings.add_int_setting::<T>(config);
            schedule.add_systems(apply_setting::<T>);
            app.add_systems(
                Update,
                apply_to_camera::<T>.in_set(SceneSets::RestrictedActions),
            );
        }

        fn add_enum_setting<T: EnumAppSetting>(
            app: &mut App,
            settings: &mut Settings,
            schedule: &mut Schedule,
            config: &AppConfig,
        ) {
            settings.add_enum_setting::<T>(config);
            schedule.add_systems(apply_setting::<T>);
            app.add_systems(
                Update,
                apply_to_camera::<T>.in_set(SceneSets::RestrictedActions),
            );
        }

        let mut settings = Settings {
            settings: Vec::default(),
        };
        app.add_event::<NewCameraEvent>();
        add_settings_streams(app);

        let mut schedule = Schedule::new(ApplyAppSettingsLabel);
        let config = app.world().resource::<AppConfig>().clone();

        add_int_setting::<ShadowDistanceSetting>(app, &mut settings, &mut schedule, &config);
        add_int_setting::<LightCountSetting>(app, &mut settings, &mut schedule, &config);
        add_int_setting::<ShadowCasterCountSetting>(app, &mut settings, &mut schedule, &config);

        // special case for ordering
        settings.add_enum_setting::<ShadowSetting>(&config);
        schedule.add_systems(
            apply_setting::<ShadowSetting>.after(apply_setting::<ShadowDistanceSetting>),
        );
        app.add_systems(
            Update,
            apply_to_camera::<ShadowSetting>.in_set(SceneSets::RestrictedActions),
        );

        if !is_preview {
            add_enum_setting::<ImposterSetting>(app, &mut settings, &mut schedule, &config);
        }
        add_enum_setting::<ParcelGrassSetting>(app, &mut settings, &mut schedule, &config);
        add_enum_setting::<FogSetting>(app, &mut settings, &mut schedule, &config);
        add_enum_setting::<BloomSetting>(app, &mut settings, &mut schedule, &config);
        add_enum_setting::<DofSetting>(app, &mut settings, &mut schedule, &config);
        #[cfg(not(target_arch = "wasm32"))]
        add_enum_setting::<SsaoSetting>(app, &mut settings, &mut schedule, &config);
        add_enum_setting::<SkyReflectionSetting>(app, &mut settings, &mut schedule, &config);
        add_enum_setting::<lens_flare_setting::LensFlareSetting>(
            app,
            &mut settings,
            &mut schedule,
            &config,
        );
        add_enum_setting::<OobSetting>(app, &mut settings, &mut schedule, &config);
        add_enum_setting::<AvatarOutlineSetting>(app, &mut settings, &mut schedule, &config);
        add_enum_setting::<AvatarGhostsSetting>(app, &mut settings, &mut schedule, &config);
        add_enum_setting::<SpringBonesSetting>(app, &mut settings, &mut schedule, &config);
        add_enum_setting::<AaSetting>(app, &mut settings, &mut schedule, &config);
        add_int_setting::<AmbientSetting>(app, &mut settings, &mut schedule, &config);
        if is_fullscreen_available() {
            add_enum_setting::<WindowSetting>(app, &mut settings, &mut schedule, &config);
        }

        if !is_preview {
            add_int_setting::<LoadDistanceSetting>(app, &mut settings, &mut schedule, &config);
            add_int_setting::<UnloadDistanceSetting>(app, &mut settings, &mut schedule, &config);
            add_int_setting::<MaxNearLodsSetting>(app, &mut settings, &mut schedule, &config);
            add_int_setting::<MaxFarLodsSetting>(app, &mut settings, &mut schedule, &config);
            add_int_setting::<LiveSceneRingSetting>(app, &mut settings, &mut schedule, &config);
            add_int_setting::<NearLodRingSetting>(app, &mut settings, &mut schedule, &config);
            add_int_setting::<FarLodRingSetting>(app, &mut settings, &mut schedule, &config);
        }

        add_enum_setting::<FpsTargetSetting>(app, &mut settings, &mut schedule, &config);
        #[cfg(not(target_arch = "wasm32"))]
        add_enum_setting::<vsync_setting::VsyncSetting>(app, &mut settings, &mut schedule, &config);
        add_int_setting::<render_scale_setting::RenderScaleSetting>(
            app,
            &mut settings,
            &mut schedule,
            &config,
        );
        add_enum_setting::<auto_graphics_setting::AutoGraphicsSetting>(
            app,
            &mut settings,
            &mut schedule,
            &config,
        );
        add_int_setting::<SceneThreadsSetting>(app, &mut settings, &mut schedule, &config);
        // before the slider it overrides, so the panel lists the switch first
        add_enum_setting::<UnlimitedAvatarsSetting>(app, &mut settings, &mut schedule, &config);
        add_int_setting::<MaxAvatarsSetting>(app, &mut settings, &mut schedule, &config);
        add_int_setting::<MasterVolumeSetting>(app, &mut settings, &mut schedule, &config);
        add_int_setting::<SceneVolumeSetting>(app, &mut settings, &mut schedule, &config);
        add_int_setting::<StreamingVolumeSetting>(app, &mut settings, &mut schedule, &config);
        add_int_setting::<VoiceVolumeSetting>(app, &mut settings, &mut schedule, &config);
        add_int_setting::<VoiceChatVolumeSetting>(app, &mut settings, &mut schedule, &config);
        add_int_setting::<SystemVolumeSetting>(app, &mut settings, &mut schedule, &config);
        add_int_setting::<AvatarVolumeSetting>(app, &mut settings, &mut schedule, &config);
        #[cfg(target_arch = "wasm32")]
        microphone_setting::add(app, &mut settings, &config);
        add_enum_setting::<MuteMicInBackgroundSetting>(app, &mut settings, &mut schedule, &config);

        add_enum_setting::<DmPrivacy>(app, &mut settings, &mut schedule, &config);
        app.init_resource::<PlayerLanguage>();
        add_enum_setting::<LanguageSetting>(app, &mut settings, &mut schedule, &config);

        add_enum_setting::<ConstrainUiSetting>(app, &mut settings, &mut schedule, &config);
        add_enum_setting::<LeftDragCameraSetting>(app, &mut settings, &mut schedule, &config);
        add_enum_setting::<scene_control_override::SceneControlOverrideSetting>(
            app,
            &mut settings,
            &mut schedule,
            &config,
        );
        add_int_setting::<WalkSpeedSetting>(app, &mut settings, &mut schedule, &config);
        add_int_setting::<JogSpeedSetting>(app, &mut settings, &mut schedule, &config);
        add_int_setting::<RunSpeedSetting>(app, &mut settings, &mut schedule, &config);
        add_int_setting::<JumpSetting>(app, &mut settings, &mut schedule, &config);
        add_int_setting::<RunJumpSetting>(app, &mut settings, &mut schedule, &config);

        add_int_setting::<PointerSensitivitySetting>(app, &mut settings, &mut schedule, &config);
        add_int_setting::<CameraZoomSensitivitySetting>(app, &mut settings, &mut schedule, &config);
        add_int_setting::<ScrollSensitivitySetting>(app, &mut settings, &mut schedule, &config);
        add_int_setting::<MovementSensitivitySetting>(app, &mut settings, &mut schedule, &config);
        add_int_setting::<CameraSensitivitySetting>(app, &mut settings, &mut schedule, &config);
        add_enum_setting::<CameraSmoothing>(app, &mut settings, &mut schedule, &config);

        add_int_setting::<VideoThreadsSetting>(app, &mut settings, &mut schedule, &config);
        add_int_setting::<MaxDownloadsSetting>(app, &mut settings, &mut schedule, &config);
        // Only the native IPFS disk cache is trimmed against this setting.
        #[cfg(not(target_arch = "wasm32"))]
        add_enum_setting::<CacheSizeSetting>(app, &mut settings, &mut schedule, &config);
        add_enum_setting::<PointAtMarkerVisibility>(app, &mut settings, &mut schedule, &config);
        add_enum_setting::<ChatBubbleVisibility>(app, &mut settings, &mut schedule, &config);
        add_enum_setting::<ChatReactionsSetting>(app, &mut settings, &mut schedule, &config);

        app.insert_resource(settings);
        app.add_plugins(debug_quality::DebugQualityPlugin);
        app.insert_resource(ApplyAppSettingsSchedule(schedule));
        app.init_resource::<ActiveCameras>();
        app.init_resource::<SessionGraphics>();
        app.add_systems(
            Update,
            (
                record_cameras,
                // the session's lowered settings (Auto Graphics) apply like the player's own
                apply_settings
                    .run_if(resource_changed::<AppConfig>.or(resource_changed::<SessionGraphics>)),
                // only the player's settings are saved, not the session's lowered ones
                save_config.run_if(resource_changed::<AppConfig>),
                refresh_settings.run_if(resource_changed::<AppConfig>),
                apply_session_grass,
            )
                .chain(),
        );
    }
}

pub enum SettingCategory {
    Gameplay,
    Graphics,
    Audio,
    Chat,
    Performance,
    Controls,
}

impl Display for SettingCategory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            SettingCategory::Gameplay => "Gameplay",
            SettingCategory::Graphics => "Graphics",
            SettingCategory::Audio => "Audio",
            SettingCategory::Chat => "Chat",
            SettingCategory::Performance => "Performance",
            SettingCategory::Controls => "Controls",
        })
    }
}

pub trait AppSetting: Eq + Send + Sync + 'static {
    type Param: SystemParam + 'static;
    fn title() -> String;
    fn description(&self) -> String;
    fn category() -> SettingCategory;
    fn load(config: &AppConfig) -> Self;
    /// The value in effect: the player's, unless the session lowered it (`SessionGraphics`).
    fn effective(config: &AppConfig, _session: &SessionGraphics) -> Self
    where
        Self: Sized,
    {
        Self::load(config)
    }
    fn save(&self, config: &mut AppConfig);
    /// True while another setting's value overrides this one.
    fn is_disabled(_config: &AppConfig) -> bool {
        false
    }
    fn apply(
        &self,
        param: SystemParamItem<Self::Param>,
        mut commands: Commands,
        cameras: &HashSet<Entity>,
    ) {
        for &cam in cameras {
            self.apply_to_camera(&param, commands.reborrow(), cam)
        }
    }
    fn apply_to_camera(
        &self,
        _param: &SystemParamItem<Self::Param>,
        _commands: Commands,
        _camera_entity: Entity,
    ) {
    }
}

pub trait EnumAppSetting: AppSetting + Sized + std::fmt::Debug {
    fn variants() -> Vec<Self>;
    fn name(&self) -> String;
    /// True while the value is not yet known (reported as -1, which the panel shows disabled).
    fn is_unset(_config: &AppConfig) -> bool {
        false
    }
}

pub trait IntAppSetting: AppSetting + Sized + std::fmt::Debug {
    fn from_int(value: i32) -> Self;
    fn value(&self) -> i32;
    fn min() -> i32;
    fn max() -> i32;
    fn scale() -> f32 {
        1.0
    }
    fn display(&self) -> String {
        format!("{}", self.value())
    }
}

pub use system_api_types::{NamedVariant, SettingInfo};

pub struct Setting {
    pub info: SettingInfo,
    apply: Option<
        Box<dyn Fn(&mut AppConfig, f32) -> Result<(), anyhow::Error> + Send + Sync + 'static>,
    >,
    /// The displayed value for the current config, for settings changed outside `set_value`.
    load: Box<dyn Fn(&AppConfig) -> f32 + Send + Sync + 'static>,
    /// The named choices change at runtime, so a list taken once goes stale.
    runtime_choices: bool,
    is_disabled: fn(&AppConfig) -> bool,
}

impl Setting {
    /// True when the named choices change at runtime: they are the device's, not the engine's.
    pub fn runtime_choices(&self) -> bool {
        self.runtime_choices
    }
}

#[derive(Resource)]
pub struct Settings {
    pub settings: Vec<Setting>,
}

impl Settings {
    pub fn get(&self) -> Vec<SettingInfo> {
        self.settings.iter().map(|s| s.info.clone()).collect()
    }

    pub fn set_value(
        &mut self,
        config: &mut AppConfig,
        name: &str,
        value: f32,
    ) -> Result<(), anyhow::Error> {
        let apply = self
            .settings
            .iter_mut()
            .find(|s| s.info.name == name)
            .ok_or(anyhow!(format!("{name} not found")))?
            .apply
            .take()
            .unwrap();
        let applied = (apply)(config, value);
        let setting = self
            .settings
            .iter_mut()
            .find(|s| s.info.name == name)
            .unwrap();

        // restored before a failure returns, so the next change can still apply
        setting.apply = Some(apply);
        applied?;
        // a value can change any setting's `disabled` flag: re-read them all now
        self.refresh(config);
        Ok(())
    }

    /// Re-reads every displayed value and `disabled` flag from `config`.
    pub fn refresh(&mut self, config: &AppConfig) {
        for setting in self.settings.iter_mut() {
            setting.info.value = (setting.load)(config);
            setting.info.disabled = (setting.is_disabled)(config);
        }
    }

    pub fn add_int_setting<S: IntAppSetting>(&mut self, config: &AppConfig) {
        let value = S::load(config);
        self.settings.push(Setting {
            info: SettingInfo {
                name: S::title(),
                category: S::category().to_string(),
                description: S::description(&value),
                min_value: (S::min() as f32 * S::scale()).min(S::max() as f32 * S::scale()),
                max_value: (S::min() as f32 * S::scale()).max(S::max() as f32 * S::scale()),
                named_variants: Default::default(),
                value: value.value() as f32 * S::scale(),
                default: S::load(&AppConfig::default()).value() as f32 * S::scale(),
                step_size: S::scale().abs(),
                disabled: S::is_disabled(config),
            },
            apply: Some(Box::new(
                |config: &mut AppConfig, value: f32| -> Result<(), anyhow::Error> {
                    S::from_int((value / S::scale()).round() as i32).save(config);
                    Ok(())
                },
            )),
            load: Box::new(|config: &AppConfig| S::load(config).value() as f32 * S::scale()),
            is_disabled: S::is_disabled,
            runtime_choices: false,
        });
    }

    pub fn add_enum_setting<S: EnumAppSetting>(&mut self, config: &AppConfig) {
        fn index_of<S: EnumAppSetting>(value: &S) -> usize {
            S::variants().iter().position(|s| s == value).unwrap_or(0)
        }
        fn displayed<S: EnumAppSetting>(config: &AppConfig) -> f32 {
            if S::is_unset(config) {
                -1.0
            } else {
                index_of(&S::load(config)) as f32
            }
        }
        let value = S::load(config);
        let default_index = index_of(&S::load(&AppConfig::default()));
        self.settings.push(Setting {
            info: SettingInfo {
                name: S::title(),
                category: S::category().to_string(),
                description: S::description(&value),
                min_value: 0.0,
                max_value: S::variants().len() as f32,
                named_variants: S::variants()
                    .into_iter()
                    .map(|v| NamedVariant {
                        name: v.name(),
                        description: v.description(),
                    })
                    .collect(),
                value: displayed::<S>(config),
                default: default_index as f32,
                step_size: 1.0,
                disabled: S::is_disabled(config),
            },
            apply: Some(Box::new(
                |config: &mut AppConfig, value: f32| -> Result<(), anyhow::Error> {
                    S::variants()
                        .get(value as usize)
                        .ok_or(anyhow::anyhow!("invalid variant index"))?
                        .save(config);
                    Ok(())
                },
            )),
            load: Box::new(|config: &AppConfig| displayed::<S>(config)),
            is_disabled: S::is_disabled,
            runtime_choices: false,
        });
    }
}

fn add_settings_streams(app: &mut App) {
    app.init_resource::<SettingsStreams>().add_systems(
        Update,
        (
            handle_settings,
            publish_settings.run_if(resource_changed::<Settings>),
        )
            .chain(),
    );
}

/// The open settings streams and the list they last got.
#[derive(Resource, Default)]
struct SettingsStreams {
    open: Vec<RpcStreamSender<Vec<SettingInfo>>>,
    sent: Option<Vec<SettingInfo>>,
}

impl SettingsStreams {
    /// Sends `list` to the open streams unless it is the list they last got.
    fn publish(&mut self, list: Vec<SettingInfo>) {
        self.open.retain(|stream| !stream.is_closed());
        if self.sent.as_ref() == Some(&list) {
            return;
        }
        for stream in &self.open {
            let _ = stream.send(list.clone());
        }
        self.sent = Some(list);
    }
}

fn publish_settings(settings: Res<Settings>, mut streams: ResMut<SettingsStreams>) {
    streams.publish(settings.get());
}

// Gets and sets must be handled in arrival order: the scene->engine channel is FIFO, so a
// GetSettings queued after SetSettings is only guaranteed to reflect them if a single system
// processes both event kinds in sequence.
fn handle_settings(
    mut ev: EventReader<SystemApi>,
    mut config: ResMut<AppConfig>,
    mut settings: ResMut<Settings>,
    mut streams: ResMut<SettingsStreams>,
) {
    for ev in ev.read() {
        match ev {
            SystemApi::GetSettings(sender) => {
                sender.send(settings.settings.iter().map(|s| s.info.clone()).collect());
            }
            SystemApi::GetSettingsStream(sender) => {
                // the open streams take a pending change first, so the new one starts level
                streams.publish(settings.get());
                let _ = sender.send(settings.get());
                streams.open.push(sender.clone());
            }
            SystemApi::SetSetting(name, val) => {
                if let Err(e) = settings.set_value(&mut config, name, *val) {
                    error!("Error setting {name}: {e}");
                }
            }
            _ => (),
        }
    }
}

// after the settings schedule, which writes the player's own grass when it changes; like
// `apply_setting`, only a changed value is written, since every write rebuilds the grass
fn apply_session_grass(
    session: Res<SessionGraphics>,
    config: Res<AppConfig>,
    mut grass: ResMut<ParcelGrassConfig>,
    mut applied: Local<Option<ParcelGrassSetting>>,
) {
    let setting = session.parcel_grass(&config);
    if *applied != Some(setting) {
        *applied = Some(setting);
        *grass = *setting;
    }
}

fn refresh_settings(mut settings: ResMut<Settings>, config: Res<AppConfig>) {
    settings.refresh(&config);
}

#[derive(Resource)]
pub struct ApplyAppSettingsSchedule(Schedule);

#[derive(ScheduleLabel, Hash, PartialEq, Eq, Clone, Copy, Debug)]
pub struct ApplyAppSettingsLabel;

fn apply_settings(world: &mut World) {
    world.resource_scope(
        |world: &mut World, mut schedule: Mut<ApplyAppSettingsSchedule>| {
            schedule.0.run(world);
        },
    );
}

fn save_config(config: Res<AppConfig>) {
    platform::write_config_file(&*config);
}

#[derive(Resource, Default)]
pub struct ActiveCameras(HashSet<Entity>);

impl ActiveCameras {
    pub fn get<'a>(&'a mut self, commands: &mut Commands) -> &'a HashSet<Entity> {
        self.0.retain(|c| commands.get_entity(*c).is_ok());
        &self.0
    }
}

// Only a changed value is applied: the config also changes for reasons that are no setting
// (terms, home scene), and re-applying touches every camera and light.
fn apply_setting<S: AppSetting>(
    params: StaticSystemParam<S::Param>,
    config: Res<AppConfig>,
    session: Res<SessionGraphics>,
    mut commands: Commands,
    mut cameras: ResMut<ActiveCameras>,
    mut applied: Local<Option<S>>,
) {
    let setting = S::effective(&config, &session);
    if applied.as_ref() == Some(&setting) {
        return;
    }
    let cameras = cameras.get(&mut commands);
    setting.apply(params.into_inner(), commands, cameras);
    *applied = Some(setting);
}

pub fn record_cameras(
    mut cameras: ResMut<ActiveCameras>,
    mut new_cams: EventReader<NewCameraEvent>,
) {
    for ev in new_cams.read() {
        cameras.0.insert(ev.0);
    }
}

/// A setting's value as an f64, from its whole step count. Settings use whole steps (including
/// tens, tenths and twentieths), so this converts the step count to a JSON or HTML number without
/// widening a binary f32 approximation of e.g. 0.05 or 1/10.
pub fn step_number(value: f32, step: f32) -> f64 {
    let steps = f64::from((value / step).round());
    if step >= 1.0 {
        steps * f64::from(step)
    } else {
        steps / f64::from(step.recip())
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[inline(always)]
fn is_fullscreen_available() -> bool {
    true
}

// On the web the engine runs on a worker with no document; fullscreen is driven by the page.
#[cfg(target_arch = "wasm32")]
#[inline(always)]
fn is_fullscreen_available() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    // MSAA variants exist only on native
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn msaa_disables_depth_of_field() {
        let mut config = AppConfig::default();
        let mut settings = Settings {
            settings: Vec::default(),
        };
        settings.add_enum_setting::<AaSetting>(&config);
        settings.add_enum_setting::<DofSetting>(&config);
        let index =
            |names: Vec<String>, name: &str| names.iter().position(|n| n == name).unwrap() as f32;
        let aa = |name: &str| {
            index(
                AaSetting::variants().iter().map(|v| v.name()).collect(),
                name,
            )
        };
        let high = index(
            DofSetting::variants().iter().map(|v| v.name()).collect(),
            "High",
        );
        let dof = |settings: &Settings| {
            settings
                .get()
                .into_iter()
                .find(|s| s.name == DofSetting::title())
                .unwrap()
        };

        settings
            .set_value(&mut config, &AaSetting::title(), aa("FXAA (High)"))
            .unwrap();
        settings
            .set_value(&mut config, &DofSetting::title(), high)
            .unwrap();
        assert!(!dof(&settings).disabled);

        settings
            .set_value(&mut config, &AaSetting::title(), aa("MSAA 4x"))
            .unwrap();
        let info = dof(&settings);
        assert!(info.disabled);
        // the stored value is kept
        assert_eq!(info.value, high);

        settings
            .set_value(&mut config, &AaSetting::title(), aa("FXAA (High)"))
            .unwrap();
        let info = dof(&settings);
        assert!(!info.disabled);
        assert_eq!(info.value, high);
        assert_eq!(config.graphics.dof, DofSetting::High);
    }

    #[test]
    fn chat_reactions_start_off_and_follow_the_setting() {
        let mut config = AppConfig::default();
        let mut settings = Settings {
            settings: Vec::default(),
        };
        settings.add_enum_setting::<ChatReactionsSetting>(&config);
        let title = ChatReactionsSetting::title();
        let value = |settings: &Settings| {
            settings
                .get()
                .into_iter()
                .find(|s| s.name == title)
                .unwrap()
                .value
        };
        assert_eq!(value(&settings), 0.0);
        assert!(!config.chat_reactions);

        settings.set_value(&mut config, &title, 1.0).unwrap();
        assert_eq!(value(&settings), 1.0);
        assert!(config.chat_reactions);
    }

    #[test]
    fn chat_bubbles_are_listed_with_the_chat_settings() {
        let config = AppConfig::default();
        let mut settings = Settings {
            settings: Vec::default(),
        };
        settings.add_enum_setting::<ChatBubbleVisibility>(&config);
        let categories: Vec<_> = settings.get().into_iter().map(|s| s.category).collect();
        assert_eq!(categories, ["Chat"]);
    }

    #[test]
    fn prepasses_follow_the_avatar_outline() {
        let mut world = World::new();
        let primary = world
            .spawn((PrimaryCamera::default(), DepthPrepass, NormalPrepass))
            .id();
        let texture = world.spawn((DepthPrepass, NormalPrepass)).id();
        let off = GraphicsSettings {
            avatar_outline: false,
            ..Default::default()
        };
        let on = GraphicsSettings {
            avatar_outline: true,
            ..Default::default()
        };
        let mut commands = world.commands();
        sync_prepasses(&mut commands.entity(primary), &off);
        sync_prepasses(&mut commands.entity(texture), &off);
        world.flush();
        assert!(world.entity(primary).contains::<DepthPrepass>());
        assert!(!world.entity(primary).contains::<NormalPrepass>());
        assert!(!world.entity(texture).contains::<DepthPrepass>());
        assert!(!world.entity(texture).contains::<NormalPrepass>());

        let mut commands = world.commands();
        sync_prepasses(&mut commands.entity(primary), &on);
        sync_prepasses(&mut commands.entity(texture), &on);
        world.flush();
        for camera in [primary, texture] {
            assert!(world.entity(camera).contains::<DepthPrepass>());
            assert!(world.entity(camera).contains::<NormalPrepass>());
        }
    }

    #[test]
    fn ssao_keeps_both_prepasses_with_the_outline_off() {
        let mut world = World::new();
        let primary = world.spawn((PrimaryCamera::default(), DepthPrepass)).id();
        let texture = world.spawn_empty().id();
        let off = GraphicsSettings {
            avatar_outline: false,
            ..Default::default()
        };

        // the outline setting applies after SSAO reached the cameras
        for camera in [primary, texture] {
            world
                .entity_mut(camera)
                .insert(ScreenSpaceAmbientOcclusion::default());
        }
        let mut commands = world.commands();
        sync_prepasses(&mut commands.entity(primary), &off);
        sync_prepasses(&mut commands.entity(texture), &off);
        world.flush();
        for camera in [primary, texture] {
            assert!(world.entity(camera).contains::<DepthPrepass>());
            assert!(world.entity(camera).contains::<NormalPrepass>());
        }

        // the outline setting applies first and strips them, then SSAO arrives
        for camera in [primary, texture] {
            world
                .entity_mut(camera)
                .remove::<ScreenSpaceAmbientOcclusion>();
        }
        let mut commands = world.commands();
        sync_prepasses(&mut commands.entity(primary), &off);
        sync_prepasses(&mut commands.entity(texture), &off);
        world.flush();
        assert!(!world.entity(primary).contains::<NormalPrepass>());
        assert!(!world.entity(texture).contains::<DepthPrepass>());
        let mut commands = world.commands();
        for camera in [primary, texture] {
            let mut cmds = commands.entity(camera);
            cmds.try_insert(ScreenSpaceAmbientOcclusion::default());
            sync_prepasses(&mut cmds, &off);
        }
        world.flush();
        for camera in [primary, texture] {
            assert!(world.entity(camera).contains::<DepthPrepass>());
            assert!(world.entity(camera).contains::<NormalPrepass>());
        }

        // SSAO off again: back to the outline-off layout
        let mut commands = world.commands();
        for camera in [primary, texture] {
            let mut cmds = commands.entity(camera);
            cmds.remove::<ScreenSpaceAmbientOcclusion>();
            sync_prepasses(&mut cmds, &off);
        }
        world.flush();
        assert!(world.entity(primary).contains::<DepthPrepass>());
        assert!(!world.entity(primary).contains::<NormalPrepass>());
        assert!(!world.entity(texture).contains::<DepthPrepass>());
        assert!(!world.entity(texture).contains::<NormalPrepass>());
    }

    #[test]
    fn gameplay_numbers_use_the_player_settings_decimal_steps() {
        let mut config = AppConfig::default();
        config.player_settings.walk_speed = 1.3;
        let mut settings = Settings {
            settings: Vec::new(),
        };
        settings.add_int_setting::<WalkSpeedSetting>(&config);
        let info = &settings.settings[0].info;
        assert_eq!(step_number(info.value, info.step_size), 1.3);
        assert_eq!(step_number(info.min_value, info.step_size), 0.1);
        assert_eq!(step_number(1.9, 0.05), 1.9);
        assert_eq!(step_number(0.05, 0.05), 0.05);
    }

    #[test]
    fn render_resolution_numbers_use_whole_ten_percent_steps() {
        let mut settings = Settings {
            settings: Vec::new(),
        };
        settings.add_int_setting::<render_scale_setting::RenderScaleSetting>(&AppConfig::default());
        let info = &settings.settings[0].info;
        assert_eq!(step_number(info.min_value, info.step_size), 50.0);
        assert_eq!(step_number(info.max_value, info.step_size), 100.0);
        assert_eq!(step_number(info.step_size, info.step_size), 10.0);
        assert_eq!(step_number(70.0, info.step_size), 70.0);
    }
}
