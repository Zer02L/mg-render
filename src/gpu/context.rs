use anyhow::{Context, Result, anyhow};

use super::probe::{AdapterReport, adapter_report, create_instance, vulkan_missing_hint};

const MAX_REQUESTED_STORAGE_BYTES: u64 = 512 * 1024 * 1024;

/// Shared headless `wgpu` instance, adapter, device, queue, and storage limits
/// reusable across both `HeadlessRenderer` and the upcoming `postprod` pipeline.
pub struct GpuContext {
    #[allow(dead_code)]
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub adapter_info: AdapterReport,
    pub max_storage_binding_size: u64,
}

fn request_adapter(
    instance: &wgpu::Instance,
    power_preference: wgpu::PowerPreference,
    force_fallback_adapter: bool,
) -> std::result::Result<wgpu::Adapter, wgpu::RequestAdapterError> {
    pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference,
        force_fallback_adapter,
        compatible_surface: None,
        apply_limit_buckets: false,
    }))
}

fn select_adapter(
    instance: &wgpu::Instance,
    force_software: bool,
) -> Result<(wgpu::Adapter, bool)> {
    if force_software {
        let a = request_adapter(instance, wgpu::PowerPreference::LowPower, true)
            .map_err(|e| anyhow!("no software/fallback Vulkan adapter available: {e}"))?;
        return Ok((a, true));
    }
    match request_adapter(instance, wgpu::PowerPreference::HighPerformance, false) {
        Ok(a) => {
            let is_cpu = matches!(a.get_info().device_type, wgpu::DeviceType::Cpu);
            Ok((a, is_cpu))
        }
        Err(primary_err) => {
            eprintln!(
                "warning: no hardware GPU adapter found ({primary_err}); trying software fallback adapter"
            );
            let a =
                request_adapter(instance, wgpu::PowerPreference::LowPower, true).map_err(|e| {
                    anyhow!(
                        "failed to find any GPU or fallback adapter ({e}). {}",
                        vulkan_missing_hint()
                    )
                })?;
            Ok((a, true))
        }
    }
}

impl GpuContext {
    pub fn new(force_software: bool) -> Result<Self> {
        let instance = create_instance();
        let (adapter, is_fallback) = select_adapter(&instance, force_software)?;
        let adapter_info = adapter_report(&adapter, is_fallback);

        let adapter_limits = adapter.limits();
        let required_limits = wgpu::Limits {
            max_storage_buffer_binding_size: adapter_limits
                .max_storage_buffer_binding_size
                .min(MAX_REQUESTED_STORAGE_BYTES),
            max_buffer_size: adapter_limits
                .max_buffer_size
                .min(MAX_REQUESTED_STORAGE_BYTES),
            ..wgpu::Limits::default()
        };

        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("mg-render-device"),
            required_features: wgpu::Features::empty(),
            required_limits,
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
            default_queue: wgpu::QueueDescriptor::default(),
        }))
        .context("failed to request logical wgpu device")?;

        let max_storage_binding_size = device.limits().max_storage_buffer_binding_size;
        Ok(Self {
            instance,
            adapter,
            device,
            queue,
            adapter_info,
            max_storage_binding_size,
        })
    }
}
