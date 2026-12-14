use crate::{
    data_definition::{SegmentEvent, SegmentEventSystemInfoReport},
    segment_system::{SegmentConfig, SegmentMetricsEvents},
};
use bevy::{prelude::*, render::renderer::RenderAdapterInfo};

pub(super) fn report_startup(
    config: Res<SegmentConfig>,
    mut metrics: ResMut<SegmentMetricsEvents>,
    adapter: Option<Res<RenderAdapterInfo>>,
) {
    let adapter = adapter.as_deref();
    metrics.add_event(
        SegmentEvent::InitialLoading {
            state: "started",
            result: None,
        },
        config.common(),
    );
    metrics.add_event(
        SegmentEvent::SystemInfoReport(system_info(adapter)),
        config.common(),
    );
}

#[cfg(target_arch = "wasm32")]
fn system_info(adapter: Option<&RenderAdapterInfo>) -> SegmentEventSystemInfoReport {
    SegmentEventSystemInfoReport {
        platform: "web",
        graphics_device_type: adapter.map(|adapter| format!("{:?}", adapter.backend)),
        ..Default::default()
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn system_info(adapter: Option<&RenderAdapterInfo>) -> SegmentEventSystemInfoReport {
    use sysinfo::{CpuRefreshKind, MemoryRefreshKind, RefreshKind, System};

    let system = System::new_with_specifics(
        RefreshKind::nothing()
            .with_cpu(CpuRefreshKind::nothing())
            .with_memory(MemoryRefreshKind::nothing().with_ram()),
    );
    let memory_bytes = system.total_memory();
    let non_empty = |s: &str| (!s.is_empty()).then(|| s.to_owned());
    SegmentEventSystemInfoReport {
        platform: std::env::consts::OS,
        operating_system: System::long_os_version(),
        processor_type: system.cpus().first().and_then(|cpu| non_empty(cpu.brand())),
        processor_count: std::thread::available_parallelism().ok().map(usize::from),
        graphics_device_name: adapter.and_then(|adapter| non_empty(&adapter.name)),
        graphics_device_type: adapter.map(|adapter| format!("{:?}", adapter.backend)),
        graphics_device_version: adapter.and_then(|adapter| non_empty(&adapter.driver_info)),
        system_memory_size: (memory_bytes > 0).then_some(memory_bytes / (1024 * 1024)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_reports_the_lifecycle_and_platform_once() {
        let mut app = App::new();
        app.insert_resource(SegmentConfig::new(
            "user".into(),
            "session".into(),
            "1.0".into(),
            None,
            false,
        ))
        .init_resource::<SegmentMetricsEvents>()
        .add_systems(Startup, report_startup);

        app.update();
        app.update();
        let events: Vec<serde_json::Value> = app
            .world_mut()
            .resource_mut::<SegmentMetricsEvents>()
            .next_batch("user", chrono::Utc::now())
            .iter()
            .map(|wire| serde_json::from_str(wire).unwrap())
            .collect();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["event"], "initial_loading");
        assert_eq!(events[0]["properties"]["state"], "started");
        assert_eq!(events[1]["event"], "system_info_report");
        assert!(events[1]["properties"]["platform"].is_string());
    }
}
