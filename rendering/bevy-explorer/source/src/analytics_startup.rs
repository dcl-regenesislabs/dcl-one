use analytics::{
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
