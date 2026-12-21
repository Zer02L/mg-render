//! Cross-platform headless `wgpu` backend: adapter probing, pipelines, instanced batching, and triple-buffered readback.

mod batch;
mod pipeline;
mod probe;
mod readback;
mod renderer;

pub use probe::{AdapterReport, GpuProbe, probe_gpu, validate_builtin_wgsl};
#[cfg(test)]
pub use readback::padded_bytes_per_row;
pub use readback::{FrameConsumer, FrameTag};
pub use renderer::HeadlessRenderer;
