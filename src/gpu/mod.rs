//! Cross-platform headless `wgpu` backend: adapter probing, pipelines, instanced batching, and triple-buffered readback.

mod batch;
mod context;
mod nv12;
mod overlay_comp;
mod pathtrace;
mod pipeline;
mod postprod;
mod probe;
mod readback;
mod renderer;
mod shader_abi;
mod shutter_accum;
mod targets;
mod transition;

#[allow(
    unused_imports,
    reason = "re-export surface shared across feature combinations"
)]
pub use context::GpuContext;
pub use nv12::nv12_to_rgba;
pub use pathtrace::{PathtraceConfig, render_pathtrace_still};
pub use postprod::{
    InlinePostConfig, LutPassConfig, MAX_POSTPROD_PASSES, MaskCompositeConfig, MaskMode,
    PostPassSpec, PostprodExtras, PostprodRenderer, WipeMode,
};
pub use probe::{AdapterReport, GpuProbe, probe_gpu, validate_builtin_wgsl};
#[cfg(test)]
pub use readback::padded_bytes_per_row;
pub use readback::{FrameConsumer, FrameTag, SingleFrameConsumer};
pub use renderer::HeadlessRenderer;
#[cfg(test)]
pub use shader_abi::validate_postprod_shader_source;
pub use shader_abi::{
    PostUniforms, ShaderValidationReport, load_and_validate_postprod_shader,
    prepare_postprod_shader_source, validate_postprod_shader,
};
pub use transition::{GpuTransitionRunner, TransitionBlendCtx, blend_transition_frame};
