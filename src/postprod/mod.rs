//! Post-production helpers: color math, `.cube` 3D LUTs, audio-reactive keyframes, uniform params, and WGSL presets.

mod audio;
mod color;
mod lut;
mod params;
mod presets;

pub use audio::{
    AudioBand, AudioKeysConfig, analyze_pcm_stream, build_params_json, simplify_keyframes_rdp,
};
pub use color::{SampleBox, SampleReport, sample_rgba_region, srgb_u8_to_luma_u8};
pub use lut::{CubeLut, LutSpace};
pub use params::PostParams;
pub use presets::{PostPreset, all_presets, find_preset, search_presets};
