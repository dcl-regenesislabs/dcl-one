use bevy::{ecs::system::lifetimeless::SResMut, platform::collections::HashSet, prelude::*};
use common::structs::{AppConfig, AudioSettings};

use super::{AppSetting, EnumAppSetting};

#[derive(Debug, PartialEq, Eq)]
pub enum HearNearbyVoiceSetting {
    Off,
    On,
}

impl EnumAppSetting for HearNearbyVoiceSetting {
    fn variants() -> Vec<Self> {
        vec![Self::Off, Self::On]
    }

    fn name(&self) -> String {
        match self {
            Self::Off => "Off",
            Self::On => "On",
        }
        .to_owned()
    }
}

impl AppSetting for HearNearbyVoiceSetting {
    type Param = SResMut<AudioSettings>;

    fn title() -> String {
        "Hear Nearby Voice".to_owned()
    }

    fn description(&self) -> String {
        "Hear Nearby Voice\n\nOn: you hear nearby players and can speak to them. Off: nearby voice is off; you hear nobody nearby and your microphone stays closed. Calls are unaffected.".to_owned()
    }

    fn category() -> super::SettingCategory {
        super::SettingCategory::Audio
    }

    fn apply(&self, mut settings: ResMut<AudioSettings>, _: Commands, _: &HashSet<Entity>) {
        settings.hear_nearby_voice = matches!(self, Self::On);
    }

    fn save(&self, config: &mut AppConfig) {
        config.audio.hear_nearby_voice = matches!(self, Self::On);
    }

    fn load(config: &AppConfig) -> Self {
        if config.audio.hear_nearby_voice {
            Self::On
        } else {
            Self::Off
        }
    }
}
