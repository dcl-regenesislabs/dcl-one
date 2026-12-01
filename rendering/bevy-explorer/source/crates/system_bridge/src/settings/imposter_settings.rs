use super::SettingCategory;
use bevy::{
    ecs::system::lifetimeless::{SRes, SResMut},
    prelude::*,
};
use common::structs::{
    AppConfig, SceneLoadDistance, IMPOSTER_DISTANCES_NORMAL, IMPOSTER_DISTANCES_ULTRA,
};

use super::{AppSetting, EnumAppSetting};

#[derive(Debug, PartialEq, Eq)]
pub enum ImposterSetting {
    Off,
    Low,
    High,
}

impl EnumAppSetting for ImposterSetting {
    fn variants() -> Vec<Self> {
        vec![Self::Off, Self::Low, Self::High]
    }

    fn name(&self) -> String {
        match self {
            ImposterSetting::Off => "Off",
            ImposterSetting::Low => "Normal",
            ImposterSetting::High => "Ultra",
        }
        .to_owned()
    }
}

impl AppSetting for ImposterSetting {
    type Param = (SResMut<SceneLoadDistance>, SRes<AppConfig>);

    fn title() -> String {
        "Distant Scene Rendering".to_owned()
    }

    fn category() -> SettingCategory {
        SettingCategory::Performance
    }

    fn description(&self) -> String {
        format!(
            "Distant Scene Rendering\n\nWhat is drawn past the scenes around you.\n\n{}",
            match self {
                ImposterSetting::Off => "Off: no simplified meshes and no flat pictures.",
                ImposterSetting::Low => "Normal: Simplified meshes, then flat pictures.",
                ImposterSetting::High =>
                    "Ultra: The same, with sharper flat pictures. Uses more video memory.",
            }
        )
    }

    fn save(&self, config: &mut AppConfig) {
        // a preset sets this to the level it already has: only a change of level resets the
        // multisampling a launch flag or the console set
        let level_changes = Self::load(config) != *self;
        config.set_imposters(match self {
            ImposterSetting::Off => &[],
            ImposterSetting::Low => &IMPOSTER_DISTANCES_NORMAL,
            ImposterSetting::High => &IMPOSTER_DISTANCES_ULTRA,
        });
        if level_changes {
            config.scene_imposter_multisample = false;
            config.scene_imposter_multisample_amount = 0.0;
        }
    }

    fn load(config: &AppConfig) -> Self {
        match config.imposter_level() {
            [] => Self::Off,
            level if level == IMPOSTER_DISTANCES_ULTRA => Self::High,
            _ => Self::Low,
        }
    }

    fn apply(
        &self,
        (mut distance, config): bevy::ecs::system::SystemParamItem<Self::Param>,
        _commands: Commands,
        _cameras: &bevy::platform::collections::HashSet<Entity>,
    ) {
        // the ring settings write them too, from the same config
        distance.set_setting_ranges(&config);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{
        rings::{FarLodRingSetting, ImposterRingSetting},
        IntAppSetting,
    };

    #[test]
    fn off_turns_far_lods_off_and_keeps_the_rings() {
        let mut config = AppConfig::default();
        assert_eq!(ImposterSetting::load(&config), ImposterSetting::Low);
        assert!(!FarLodRingSetting::is_disabled(&config));
        assert!(!ImposterRingSetting::is_disabled(&config));

        ImposterRingSetting::from_int(50).save(&mut config);
        ImposterSetting::Off.save(&mut config);
        assert_eq!(ImposterSetting::load(&config), ImposterSetting::Off);
        assert_eq!(config.far_lods_cap(), 0);
        assert_eq!(config.imposter_range(), 0.0);
        assert!(FarLodRingSetting::is_disabled(&config));
        assert!(ImposterRingSetting::is_disabled(&config));
        assert_eq!(config.far_lod_ring, AppConfig::default().far_lod_ring);
        assert_eq!(config.imposter_ring, 50);

        for setting in [ImposterSetting::Low, ImposterSetting::High] {
            setting.save(&mut config);
            assert_eq!(ImposterSetting::load(&config), setting);
            assert!(config.far_lods_cap() > 0);
            // the ring still ends the tiles, at 50 parcels
            assert_eq!(config.scene_imposter_distances.last(), Some(&800.0));
            assert!(!FarLodRingSetting::is_disabled(&config));
        }
    }

    #[test]
    fn only_a_change_of_level_resets_multisampling() {
        let mut config = AppConfig {
            scene_imposter_multisample: true,
            scene_imposter_multisample_amount: 0.5,
            ..Default::default()
        };
        ImposterSetting::Low.save(&mut config);
        assert!(config.scene_imposter_multisample);
        assert_eq!(config.scene_imposter_multisample_amount, 0.5);
        ImposterSetting::High.save(&mut config);
        assert!(!config.scene_imposter_multisample);
        assert_eq!(config.scene_imposter_multisample_amount, 0.0);
    }

    #[test]
    fn the_imposter_ring_keeps_the_level() {
        let mut config = AppConfig::default();
        ImposterSetting::High.save(&mut config);
        for ring in [ImposterRingSetting::min(), 50, ImposterRingSetting::max()] {
            ImposterRingSetting::from_int(ring).save(&mut config);
            assert_eq!(ImposterSetting::load(&config), ImposterSetting::High);
        }
        assert_eq!(config.scene_imposter_distances, IMPOSTER_DISTANCES_ULTRA);

        // a list no setting wrote makes the ring inactive until the level is set again
        config.scene_imposter_distances = vec![150.0, 300.0, 5000.0];
        assert!(ImposterRingSetting::is_disabled(&config));
        ImposterSetting::High.save(&mut config);
        assert!(!ImposterRingSetting::is_disabled(&config));

        // while off, the ring is kept and no tiles come back
        ImposterSetting::Off.save(&mut config);
        ImposterRingSetting::from_int(30).save(&mut config);
        assert!(config.distant_scenes_off());
        assert_eq!(config.imposter_ring, 30);
    }
}
