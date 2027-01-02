//! Post-production helpers: color math, `.cube` 3D LUTs, audio-reactive keyframes, uniform params, and WGSL presets.

mod audio;
mod beats;
mod color;
mod keyframes;
mod lut;
mod params;
mod presets;
mod track;

pub use audio::{AudioBand, AudioKeysConfig, analyze_pcm_stream, build_params_json};
pub use beats::{BeatDetectConfig, BeatDetectResult, analyze_beats_stream};
pub use color::{SampleBox, SampleReport, sample_rgba_region, srgb_u8_to_luma_u8};
pub use keyframes::simplify_keyframes_rdp;
pub use lut::{CubeLut, LutSpace};
pub use params::{ParamsValidationReport, PostParams, validate_params_file};
pub use presets::{PostPreset, all_presets, find_preset, search_presets};
pub use track::{
    GrayLevel, GrayPyramid, LkScratch, TemplatePatch, TrackConfig, build_track_params_json,
    reacquire_point, track_pair_fb_with_scratch,
};
