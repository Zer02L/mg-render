use anyhow::{Result, anyhow};
use serde::Serialize;

pub const PREVIEW_WGSL: &str = include_str!("../shader/preview.wgsl");
pub const EDGE_WGSL: &str = include_str!("../shader/edge.wgsl");
pub const NV12_WGSL: &str = include_str!("../shader/nv12.wgsl");
pub const NV12_PACK_WGSL: &str = include_str!("../shader/nv12_pack.wgsl");

#[derive(Clone, Debug, Serialize)]
pub struct AdapterReport {
    pub name: String,
    pub backend: String,
    pub device_type: String,
    pub driver: String,
    pub driver_info: String,
    pub is_fallback: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct GpuProbe {
    pub available: bool,
    pub selected: Option<AdapterReport>,
    pub adapters: Vec<AdapterReport>,
    pub error: Option<String>,
    pub hint: Option<String>,
}

/// Validate the built-in WGSL shaders on CPU via `naga` (no GPU required).
pub fn validate_builtin_wgsl() -> Result<()> {
    for (name, src) in [
        ("preview.wgsl", PREVIEW_WGSL),
        ("edge.wgsl", EDGE_WGSL),
        ("nv12.wgsl", NV12_WGSL),
        ("nv12_pack.wgsl", NV12_PACK_WGSL),
    ] {
        let module = naga::front::wgsl::parse_str(src)
            .map_err(|e| anyhow!("{name} parse error: {}", e.emit_to_string(src)))?;
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::default(),
        );
        validator
            .validate(&module)
            .map_err(|e| anyhow!("{name} validation error: {}", e.emit_to_string(src)))?;
    }
    Ok(())
}

pub(crate) fn create_instance() -> wgpu::Instance {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::PRIMARY;
    wgpu::Instance::new(desc)
}

pub(crate) fn adapter_report(adapter: &wgpu::Adapter, is_fallback: bool) -> AdapterReport {
    let info = adapter.get_info();
    AdapterReport {
        name: info.name,
        backend: format!("{:?}", info.backend),
        device_type: format!("{:?}", info.device_type),
        driver: info.driver,
        driver_info: info.driver_info,
        is_fallback,
    }
}

#[cfg(target_os = "linux")]
fn find_nix_vulkan_loader_lib() -> Option<String> {
    let entries = std::fs::read_dir("/nix/store").ok()?;
    let mut candidates: Vec<(String, std::path::PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if !name_str.contains("-vulkan-loader-") || name_str.ends_with("-dev") {
            continue;
        }
        let lib_dir = entry.path().join("lib");
        if lib_dir.join("libvulkan.so.1").is_file() {
            let sort_key = name_str
                .split_once("-vulkan-loader-")
                .map(|(_, rest)| rest.to_string())
                .unwrap_or_else(|| name_str.to_string());
            candidates.push((sort_key, lib_dir));
        }
    }
    candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    candidates.pop().map(|(_, p)| p.display().to_string())
}

#[cfg(target_os = "linux")]
pub(crate) fn vulkan_missing_hint() -> String {
    let has_system_loader = std::path::Path::new("/lib/libvulkan.so.1").exists()
        || std::path::Path::new("/usr/lib/libvulkan.so.1").exists();
    if !has_system_loader && let Some(vk_lib) = find_nix_vulkan_loader_lib() {
        return format!(
            "No Vulkan adapter found. On NixOS, run with `export LD_LIBRARY_PATH=\"{vk_lib}:/run/opengl-driver/lib:$LD_LIBRARY_PATH\"`, \
             or pass `--cpu-raster` (built-in pure-Rust fallback)."
        );
    }
    if std::path::Path::new("/etc/NIXOS").exists() || std::path::Path::new("/nix/store").is_dir() {
        "No Vulkan adapter found. Ensure libvulkan.so.1 and mesa/GPU ICDs are visible \
         (on NixOS: `nix-shell -p vulkan-loader mesa` or add vulkan-loader/lib and /run/opengl-driver/lib to LD_LIBRARY_PATH), \
         or pass `--cpu-raster` (built-in pure-Rust fallback)."
            .to_string()
    } else {
        "No Vulkan adapter found. Ensure libvulkan.so.1 and mesa-vulkan-drivers (lavapipe) or GPU ICDs are installed, \
         or pass `--cpu-raster` (built-in pure-Rust fallback)."
            .to_string()
    }
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn vulkan_missing_hint() -> String {
    "No supported GPU adapter found for this platform. Pass `--cpu-raster` to use the built-in pure-Rust fallback."
        .to_string()
}

pub fn probe_gpu() -> GpuProbe {
    let instance = create_instance();
    let enumerated = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::PRIMARY));
    let adapters: Vec<AdapterReport> = enumerated
        .iter()
        .map(|a| {
            let is_cpu = matches!(a.get_info().device_type, wgpu::DeviceType::Cpu);
            adapter_report(a, is_cpu)
        })
        .collect();

    if adapters.is_empty() {
        return GpuProbe {
            available: false,
            selected: None,
            adapters,
            error: Some("no suitable wgpu adapter found".to_string()),
            hint: Some(vulkan_missing_hint()),
        };
    }

    let selected = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        compatible_surface: None,
        apply_limit_buckets: false,
    }))
    .ok()
    .map(|a| {
        let is_cpu = matches!(a.get_info().device_type, wgpu::DeviceType::Cpu);
        adapter_report(&a, is_cpu)
    })
    .or_else(|| adapters.first().cloned());

    GpuProbe {
        available: selected.is_some(),
        selected,
        adapters,
        error: None,
        hint: None,
    }
}
