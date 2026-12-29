use anyhow::{Context, Result, anyhow};
use std::cell::RefCell;
use std::path::PathBuf;

use super::probe::{AdapterReport, adapter_report, create_instance, vulkan_missing_hint};
use crate::sha256::sha256_bytes;

const MAX_REQUESTED_STORAGE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_PIPELINE_CACHE_BYTES: u64 = 32 * 1024 * 1024;

/// Shared headless `wgpu` instance, adapter, device, queue, and storage limits
/// reusable across both `HeadlessRenderer` and the `postprod` pipeline.
pub struct GpuContext {
    #[allow(
        dead_code,
        reason = "retained for diagnostics and future GPU backend introspection"
    )]
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub adapter_info: AdapterReport,
    pub max_storage_binding_size: u64,
    pub pipeline_cache: Option<wgpu::PipelineCache>,
    pipeline_cache_path: Option<PathBuf>,
    saved_cache_digest: RefCell<Option<(usize, String)>>,
}

fn resolve_pipeline_cache_dir() -> Option<PathBuf> {
    if let Ok(val) = std::env::var("MG_RENDER_PIPELINE_CACHE") {
        let trimmed = val.trim();
        if trimmed == "0" || trimmed.eq_ignore_ascii_case("off") {
            return None;
        }
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME")
        && !xdg.is_empty()
    {
        return Some(PathBuf::from(xdg).join("mg-render").join("pipelines"));
    }
    #[cfg(windows)]
    if let Some(local) = std::env::var_os("LOCALAPPDATA")
        && !local.is_empty()
    {
        return Some(PathBuf::from(local).join("mg-render").join("pipelines"));
    }
    std::env::var_os("HOME").filter(|h| !h.is_empty()).map(|h| {
        PathBuf::from(h)
            .join(".cache")
            .join("mg-render")
            .join("pipelines")
    })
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
        Self::init_from_adapter(instance, adapter, is_fallback)
    }

    /// Create a `GpuContext` whose adapter is guaranteed compatible with `surface`
    /// so interactive frontends (`mg-studio`) can render and present on a single device.
    pub fn new_with_surface(
        instance: wgpu::Instance,
        surface: &wgpu::Surface<'_>,
        force_software: bool,
    ) -> Result<Self> {
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: if force_software {
                wgpu::PowerPreference::LowPower
            } else {
                wgpu::PowerPreference::HighPerformance
            },
            compatible_surface: Some(surface),
            force_fallback_adapter: force_software,
            apply_limit_buckets: false,
        }))
        .map_err(|e| anyhow!("no surface-compatible GPU adapter available: {e}"))?;
        let is_fallback =
            force_software || matches!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
        Self::init_from_adapter(instance, adapter, is_fallback)
    }

    fn init_from_adapter(
        instance: wgpu::Instance,
        adapter: wgpu::Adapter,
        is_fallback: bool,
    ) -> Result<Self> {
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

        let supports_cache = adapter.features().contains(wgpu::Features::PIPELINE_CACHE);
        let raw_info = adapter.get_info();
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("mg-render-device"),
            required_features: if supports_cache {
                wgpu::Features::PIPELINE_CACHE
            } else {
                wgpu::Features::empty()
            },
            required_limits,
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
            default_queue: wgpu::QueueDescriptor::default(),
        }))
        .context("failed to request logical wgpu device")?;

        let (pipeline_cache, pipeline_cache_path, initial_digest) =
            if device.features().contains(wgpu::Features::PIPELINE_CACHE)
                && let Some(key) = wgpu::util::pipeline_cache_key(&raw_info)
                && let Some(dir) = resolve_pipeline_cache_dir()
            {
                let cache_path = dir.join(key);
                let initial = std::fs::metadata(&cache_path)
                    .ok()
                    .filter(|m| m.is_file() && m.len() <= MAX_PIPELINE_CACHE_BYTES)
                    .and_then(|_| std::fs::read(&cache_path).ok());
                let digest = initial.as_deref().map(|b| (b.len(), sha256_bytes(b)));
                // SAFETY: `fallback: true` allows wgpu/Vulkan to validate header/UUID and discard corrupt or stale cache data safely.
                let cache = unsafe {
                    device.create_pipeline_cache(&wgpu::PipelineCacheDescriptor {
                        label: Some("mg-render-pipeline-cache"),
                        data: initial.as_deref(),
                        fallback: true,
                    })
                };
                (Some(cache), Some(cache_path), digest)
            } else {
                (None, None, None)
            };

        let max_storage_binding_size = device.limits().max_storage_buffer_binding_size;
        Ok(Self {
            instance,
            adapter,
            device,
            queue,
            adapter_info,
            max_storage_binding_size,
            pipeline_cache,
            pipeline_cache_path,
            saved_cache_digest: RefCell::new(initial_digest),
        })
    }

    /// Persist the optional driver pipeline cache atomically when its contents changed,
    /// silently ignoring I/O errors so read-only containers and CI sandboxes never fail.
    pub fn save_pipeline_cache(&self) {
        let (Some(cache), Some(path)) = (&self.pipeline_cache, &self.pipeline_cache_path) else {
            return;
        };
        let Some(data) = cache.get_data() else {
            return;
        };
        if data.is_empty() || data.len() as u64 > MAX_PIPELINE_CACHE_BYTES {
            return;
        }
        let digest = (data.len(), sha256_bytes(&data));
        if self.saved_cache_digest.borrow().as_ref() == Some(&digest) {
            return;
        }
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
            && std::fs::create_dir_all(parent).is_err()
        {
            return;
        }
        let tmp_path = path.with_extension(format!("tmp-{}", std::process::id()));
        if std::fs::write(&tmp_path, &data).is_ok() {
            if std::fs::rename(&tmp_path, path).is_ok() {
                *self.saved_cache_digest.borrow_mut() = Some(digest);
            } else {
                let _ = std::fs::remove_file(&tmp_path);
            }
        } else {
            let _ = std::fs::remove_file(&tmp_path);
        }
    }
}
