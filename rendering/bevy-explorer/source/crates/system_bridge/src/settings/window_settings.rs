use bevy::{
    ecs::{
        query::Has,
        system::{
            lifetimeless::{SQuery, Write},
            SystemParamItem,
        },
    },
    platform::collections::HashSet,
    prelude::*,
    window::PrimaryWindow,
};
use common::structs::{AppConfig, WaylandWindow, WindowSetting};

use super::{AppSetting, EnumAppSetting};

impl EnumAppSetting for WindowSetting {
    fn variants() -> Vec<Self> {
        vec![
            Self::Windowed,
            #[cfg(not(target_arch = "wasm32"))]
            Self::Fullscreen,
            Self::Borderless,
        ]
    }

    fn name(&self) -> String {
        match self {
            #[cfg(not(target_arch = "wasm32"))]
            WindowSetting::Fullscreen => "Fullscreen",
            WindowSetting::Windowed => "Window",
            WindowSetting::Borderless => "Borderless Fullscreen",
        }
        .to_owned()
    }
}

impl AppSetting for WindowSetting {
    type Param = SQuery<(Write<Window>, Has<WaylandWindow>), With<PrimaryWindow>>;

    fn title() -> String {
        "Window mode".to_owned()
    }

    fn description(&self) -> String {
        format!("Window mode.\n\n{}", 
            match self {
                #[cfg(not(target_arch = "wasm32"))]
                WindowSetting::Fullscreen => "Fullscreen: Native fullscreen mode.",
                WindowSetting::Windowed => "Windowed: Not fullscreen.",
                WindowSetting::Borderless => "Borderless Fullscreen: Use a fullscreen window at native resultion, changing resolution will have no effect.",
            }
        )
    }

    fn save(&self, config: &mut AppConfig) {
        config.graphics.window = *self;
    }

    fn load(config: &AppConfig) -> Self {
        config.graphics.window
    }

    fn category() -> super::SettingCategory {
        super::SettingCategory::Graphics
    }

    fn apply(&self, mut window: SystemParamItem<Self::Param>, _: Commands, _: &HashSet<Entity>) {
        #[allow(
            clippy::unwrap_used,
            reason = "the settings bridge runs only with a PrimaryWindow; a missing window is an engine bug"
        )]
        let (mut window, on_wayland) = window.single_mut().unwrap();
        #[cfg(target_arch = "wasm32")]
        let _ = on_wayland;
        window.mode = match self {
            #[cfg(not(target_arch = "wasm32"))]
            WindowSetting::Fullscreen if on_wayland => {
                bevy::window::WindowMode::BorderlessFullscreen(MonitorSelection::Current)
            }
            #[cfg(not(target_arch = "wasm32"))]
            WindowSetting::Fullscreen => bevy::window::WindowMode::Fullscreen(
                MonitorSelection::Current,
                VideoModeSelection::Current,
            ),
            WindowSetting::Windowed => bevy::window::WindowMode::Windowed,
            WindowSetting::Borderless => {
                bevy::window::WindowMode::BorderlessFullscreen(MonitorSelection::Current)
            }
        };
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use bevy::{ecs::system::SystemState, window::WindowMode};

    fn apply_setting(setting: WindowSetting, on_wayland: bool) -> WindowMode {
        let mut world = World::new();
        let mut entity = world.spawn((Window::default(), PrimaryWindow));
        if on_wayland {
            entity.insert(WaylandWindow);
        }
        let win_entity = entity.id();
        let mut state: SystemState<(<WindowSetting as AppSetting>::Param, Commands)> =
            SystemState::new(&mut world);
        {
            let (param, commands) = state.get_mut(&mut world);
            setting.apply(param, commands, &HashSet::default());
        }
        state.apply(&mut world);
        world.get::<Window>(win_entity).unwrap().mode
    }

    #[test]
    fn fullscreen_uses_borderless_on_wayland_and_exclusive_elsewhere() {
        assert_eq!(
            apply_setting(WindowSetting::Fullscreen, false),
            WindowMode::Fullscreen(MonitorSelection::Current, VideoModeSelection::Current)
        );
        assert_eq!(
            apply_setting(WindowSetting::Fullscreen, true),
            WindowMode::BorderlessFullscreen(MonitorSelection::Current)
        );
        assert_eq!(
            apply_setting(WindowSetting::Windowed, true),
            WindowMode::Windowed
        );
        assert_eq!(
            apply_setting(WindowSetting::Borderless, true),
            WindowMode::BorderlessFullscreen(MonitorSelection::Current)
        );
    }
}

/*

changing resolution while in SizedFullscreen is very buggy
disabled until this is fixed up

#[derive(Resource, Default)]
pub struct MonitorResolutions(Vec<UVec2>);

pub fn set_resolutions(
    winit_windows: NonSend<WinitWindows>,
    window_query: Query<Entity, With<PrimaryWindow>>,
    mut res: ResMut<MonitorResolutions>,
) {
    if winit_windows.is_changed() {
        println!("update resolutions!");
        if let Some(monitor) = window_query
            .single()
            .ok()
            .and_then(|entity| winit_windows.get_window(entity))
            .and_then(|winit_window| winit_window.current_monitor())
        {
            res.0 = monitor
                .video_modes()
                .map(|vm| {
                    let size = vm.size();
                    UVec2::new(size.width, size.height)
                })
                .collect();
            res.0.sort_by(|a, b| (a.x * a.y).cmp(&(b.x * b.y)));
            res.0.dedup();
        }
    }
}

impl EnumAppSetting for FullscreenResSetting {
    type VParam = SRes<MonitorResolutions>;
    fn variants(reses: Res<MonitorResolutions>) -> Vec<Self> {
        reses.0.iter().map(|res| Self(*res)).collect()
    }

    fn name(&self) -> String {
        format!("{} x {}", self.0.x, self.0.y)
    }
}

impl AppSetting for FullscreenResSetting {
    type Param = SQuery<Write<Window>, With<PrimaryWindow>>;

    fn title() -> String {
        "Fullscreen Resolution".to_owned()
    }

    fn description(&self) -> String {
        "Fullscreen Resolution.\n\nThe resolution to use when in native fullscreen mode. The setting has no effect in other modes.".to_string()
    }

    fn save(&self, config: &mut AppConfig) {
        config.graphics.fullscreen_res = *self;
    }

    fn load(config: &AppConfig) -> Self {
        config.graphics.fullscreen_res
    }

    fn spawn_template(commands: &mut Commands, dui: &DuiRegistry, config: &AppConfig) -> Entity {
        spawn_enum_setting_template::<Self>(commands, dui, config)
    }

    fn apply(&self, mut window: SystemParamItem<Self::Param>, _: Commands) {
        let mut window = window.single_mut().unwrap();
        window.resolution = WindowResolution::new(self.0.x as f32, self.0.y as f32);
    }
}
*/
