use std::ops::RangeInclusive;

use bevy::ecs::system::lifetimeless::{SRes, SResMut};
use bevy::prelude::*;
use common::structs::{
    AppConfig, SceneLoadDistance, SceneRing, FAR_LOD_RINGS, IMPOSTER_RINGS, LIVE_SCENE_RINGS,
    NEAR_LOD_RINGS,
};

use super::{AppSetting, IntAppSetting};

fn ring_min(range: RangeInclusive<u16>) -> i32 {
    *range.start() as i32
}

fn ring_max(range: RangeInclusive<u16>) -> i32 {
    *range.end() as i32
}

/// A value clamped to its slider's range, so a hand-edited config or a `SetSetting` outside it
/// shows and saves what the engine uses (`AppConfig::rings` clamps the same way).
fn clamp_ring(value: i32, range: RangeInclusive<u16>) -> i32 {
    value.clamp(ring_min(range.clone()), ring_max(range))
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct LiveSceneRingSetting(i32);

impl IntAppSetting for LiveSceneRingSetting {
    fn from_int(value: i32) -> Self {
        Self(value)
    }

    fn value(&self) -> i32 {
        self.0
    }

    fn min() -> i32 {
        ring_min(LIVE_SCENE_RINGS)
    }

    fn max() -> i32 {
        ring_max(LIVE_SCENE_RINGS)
    }
}

impl AppSetting for LiveSceneRingSetting {
    type Param = (SResMut<SceneLoadDistance>, SRes<AppConfig>);

    fn title() -> String {
        "Live Scene Ring".to_owned()
    }

    fn description(&self) -> String {
        "Live Scene Ring\n\nHow many parcels around you run their scenes in full: scripts, animations and video. 0 runs only the scene you are in.".to_string()
    }

    fn save(&self, config: &mut AppConfig) {
        config.set_scene_ring(SceneRing::Live, clamp_ring(self.0, LIVE_SCENE_RINGS) as u16);
    }

    fn load(config: &AppConfig) -> Self {
        Self(clamp_ring(config.live_scene_ring as i32, LIVE_SCENE_RINGS))
    }

    fn apply(
        &self,
        (mut distance, config): bevy::ecs::system::SystemParamItem<Self::Param>,
        _: Commands,
        _: &bevy::platform::collections::HashSet<Entity>,
    ) {
        distance.set_setting_ranges(&config);
    }

    fn category() -> super::SettingCategory {
        super::SettingCategory::Performance
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct NearLodRingSetting(i32);

impl IntAppSetting for NearLodRingSetting {
    fn from_int(value: i32) -> Self {
        Self(value)
    }

    fn value(&self) -> i32 {
        self.0
    }

    fn min() -> i32 {
        ring_min(NEAR_LOD_RINGS)
    }

    fn max() -> i32 {
        ring_max(NEAR_LOD_RINGS)
    }
}

impl AppSetting for NearLodRingSetting {
    type Param = (SResMut<SceneLoadDistance>, SRes<AppConfig>);

    fn title() -> String {
        "Near LOD Ring".to_owned()
    }

    fn description(&self) -> String {
        "Near LOD Ring\n\nHow many parcels away scenes show their real models without running. You can still walk on them.".to_string()
    }

    fn save(&self, config: &mut AppConfig) {
        config.set_scene_ring(SceneRing::Near, clamp_ring(self.0, NEAR_LOD_RINGS) as u16);
    }

    fn load(config: &AppConfig) -> Self {
        Self(clamp_ring(config.near_lod_ring as i32, NEAR_LOD_RINGS))
    }

    fn apply(
        &self,
        (mut distance, config): bevy::ecs::system::SystemParamItem<Self::Param>,
        _: Commands,
        _: &bevy::platform::collections::HashSet<Entity>,
    ) {
        distance.set_setting_ranges(&config);
    }

    fn category() -> super::SettingCategory {
        super::SettingCategory::Performance
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct FarLodRingSetting(i32);

impl IntAppSetting for FarLodRingSetting {
    fn from_int(value: i32) -> Self {
        Self(value)
    }

    fn value(&self) -> i32 {
        self.0
    }

    fn min() -> i32 {
        ring_min(FAR_LOD_RINGS)
    }

    fn max() -> i32 {
        ring_max(FAR_LOD_RINGS)
    }
}

impl AppSetting for FarLodRingSetting {
    type Param = (SResMut<SceneLoadDistance>, SRes<AppConfig>);

    fn title() -> String {
        "Far LOD Ring".to_owned()
    }

    fn description(&self) -> String {
        "Far LOD Ring\n\nHow many parcels away scenes show a simplified mesh. On Normal, imposters take over at about 18 parcels.\n\nInactive while Distant Scene Rendering is off.".to_string()
    }

    fn save(&self, config: &mut AppConfig) {
        config.set_scene_ring(SceneRing::Far, clamp_ring(self.0, FAR_LOD_RINGS) as u16);
    }

    fn load(config: &AppConfig) -> Self {
        Self(clamp_ring(config.far_lod_ring as i32, FAR_LOD_RINGS))
    }

    fn is_disabled(config: &AppConfig) -> bool {
        config.distant_scenes_off()
    }

    fn apply(
        &self,
        (mut distance, config): bevy::ecs::system::SystemParamItem<Self::Param>,
        _: Commands,
        _: &bevy::platform::collections::HashSet<Entity>,
    ) {
        distance.set_setting_ranges(&config);
    }

    fn category() -> super::SettingCategory {
        super::SettingCategory::Performance
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ImposterRingSetting(i32);

impl IntAppSetting for ImposterRingSetting {
    fn from_int(value: i32) -> Self {
        Self(value)
    }

    fn value(&self) -> i32 {
        self.0
    }

    fn min() -> i32 {
        ring_min(IMPOSTER_RINGS)
    }

    fn max() -> i32 {
        ring_max(IMPOSTER_RINGS)
    }
}

impl AppSetting for ImposterRingSetting {
    type Param = (SResMut<SceneLoadDistance>, SRes<AppConfig>);

    fn title() -> String {
        "Imposter Ring".to_owned()
    }

    fn description(&self) -> String {
        "Imposter Ring\n\nHow far out the flat pictures of distant scenes are drawn. The highest value has no limit.\n\nInactive while Distant Scene Rendering is off, or while a launch option or console command set the imposter distances.".to_string()
    }

    fn save(&self, config: &mut AppConfig) {
        config.set_scene_ring(
            SceneRing::Imposter,
            clamp_ring(self.0, IMPOSTER_RINGS) as u16,
        );
    }

    fn load(config: &AppConfig) -> Self {
        Self(clamp_ring(config.imposter_ring as i32, IMPOSTER_RINGS))
    }

    fn is_disabled(config: &AppConfig) -> bool {
        // a custom distance list is not the ring's to cut
        config.distant_scenes_off() || !config.imposters_from_settings()
    }

    fn apply(
        &self,
        (mut distance, config): bevy::ecs::system::SystemParamItem<Self::Param>,
        _: Commands,
        _: &bevy::platform::collections::HashSet<Entity>,
    ) {
        distance.set_setting_ranges(&config);
    }

    fn category() -> super::SettingCategory {
        super::SettingCategory::Performance
    }
}
