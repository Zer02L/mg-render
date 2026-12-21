//! Cross-platform headless `wgpu` backend: adapter probing, pipelines, instanced batching, and triple-buffered readback.

mod batch;
mod context;
mod pipeline;
mod postprod;
mod probe;
mod readback;
mod renderer;
mod shader_abi;

#[allow(unused_imports)]
pub use context::GpuContext;
pub use postprod::{MAX_POSTPROD_PASSES, PostprodRenderer};
pub use probe::{AdapterReport, GpuProbe, probe_gpu, validate_builtin_wgsl};
#[cfg(test)]
pub use readback::padded_bytes_per_row;
pub use readback::{FrameConsumer, FrameTag};
pub use renderer::HeadlessRenderer;
pub use shader_abi::{
    PostUniforms, ShaderValidationReport, load_and_validate_postprod_shader,
    validate_postprod_shader,
};
