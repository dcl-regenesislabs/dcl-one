use bevy::{
    ecs::system::{
        lifetimeless::{SQuery, Write},
        SystemParamItem,
    },
    platform::collections::HashSet,
    prelude::*,
    window::{PresentMode, PrimaryWindow},
};
use common::structs::{AppConfig, ConfigField};

use super::{AppSetting, EnumAppSetting, SettingCategory};

/// The browser paces frames to the display and has no user-controlled VSync.
pub const AVAILABLE: bool = !cfg!(target_arch = "wasm32");

#[derive(Debug, PartialEq, Eq)]
pub enum VsyncSetting {
    Off,
    On,
}

impl EnumAppSetting for VsyncSetting {
    fn variants() -> Vec<Self> {
        vec![Self::Off, Self::On]
    }

    fn name(&self) -> String {
        match self {
            VsyncSetting::Off => "Off",
            VsyncSetting::On => "On",
        }
        .to_owned()
    }
}

impl AppSetting for VsyncSetting {
    type Param = SQuery<Write<Window>, With<PrimaryWindow>>;

    fn title() -> String {
        "VSync".to_owned()
    }

    fn description(&self) -> String {
        "Sync frames to the monitor's refresh rate.\n\nOn: no tearing; the frame rate is the Target Frame Rate or the monitor's refresh rate, whichever is lower. Off: frames show as soon as they are ready, at the Target Frame Rate.".to_owned()
    }

    fn category() -> SettingCategory {
        SettingCategory::Graphics
    }

    fn save(&self, config: &mut AppConfig) {
        config.graphics.vsync = matches!(self, VsyncSetting::On);
    }

    /// Rests while a `--vsync` launch flag sets it for this run.
    fn is_disabled(config: &AppConfig) -> bool {
        config.is_overridden(ConfigField::Vsync)
    }

    fn load(config: &AppConfig) -> Self {
        if config.graphics.vsync {
            Self::On
        } else {
            Self::Off
        }
    }

    fn apply(&self, mut window: SystemParamItem<Self::Param>, _: Commands, _: &HashSet<Entity>) {
        let Ok(mut window) = window.single_mut() else {
            return;
        };
        window.present_mode = match self {
            VsyncSetting::Off => PresentMode::AutoNoVsync,
            VsyncSetting::On => PresentMode::AutoVsync,
        };
    }
}
