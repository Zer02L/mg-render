//! Shared core library for `mg-render` CLI and `mg-studio` interactive live-preview.

pub mod assets;
#[cfg(feature = "audio-mix")]
pub mod audio_mix;
pub mod cli;
pub mod commands;
pub use mg_core::{common, fs_roots, geom, sha256};
pub mod cpu_raster;
pub mod gpu;
pub mod inspect;
pub mod lua_rt;
#[cfg(feature = "overlay-2d")]
pub mod overlay;
pub mod postprod;
pub mod scene;
pub mod sdk;
pub mod telemetry;
pub mod video;

use serde::Serialize;

#[derive(Serialize)]
struct JsonError<'a> {
    ok: bool,
    schema_version: u32,
    error: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    hint: Option<&'a str>,
}

pub fn run_cli(cli: cli::Cli) -> i32 {
    let wants_json = cli.command.wants_json();
    if let Err(err) = commands::run(cli) {
        eprintln!("error: {err:#}");
        if wants_json {
            let payload = JsonError {
                ok: false,
                schema_version: common::SCHEMA_VERSION,
                error: format!("{err:#}"),
                hint: None,
            };
            if let Ok(s) = serde_json::to_string_pretty(&payload) {
                println!("{s}");
            }
        }
        return 1;
    }
    0
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::Instant;

    use crate::gpu::{padded_bytes_per_row, validate_builtin_wgsl};
    use crate::lua_rt::{SceneRuntime, ValidateConfig};
    use crate::scene::{CameraUniforms, InstanceData, MeshTriangle, Triangle};

    #[test]
    fn gpu_struct_sizes_match_wgsl() {
        assert_eq!(std::mem::size_of::<Triangle>(), 48);
        assert_eq!(std::mem::size_of::<CameraUniforms>(), 160);
        assert_eq!(std::mem::size_of::<MeshTriangle>(), 64);
        assert_eq!(std::mem::size_of::<InstanceData>(), 80);
    }

    #[test]
    fn row_alignment_zero_copy_for_draft_and_hd() {
        assert_eq!(padded_bytes_per_row(960), 960 * 4);
        assert_eq!(padded_bytes_per_row(1920), 1920 * 4);
        assert_eq!(padded_bytes_per_row(854), 3584);
        assert!(960u32.is_multiple_of(4) && 1920u32.is_multiple_of(4));
    }

    #[test]
    fn builtin_wgsl_validates_with_naga() {
        validate_builtin_wgsl().expect("preview.wgsl should pass naga validation");
    }

    #[test]
    fn examples_validate_cleanly() {
        for path in [
            "examples/starter.luau",
            "examples/alpine.luau",
            "examples/courier_run.luau",
            "examples/glb_showcase.luau",
        ] {
            let mut rt = SceneRuntime::load_file(Path::new(path))
                .unwrap_or_else(|e| panic!("failed loading {path}: {e}"));
            let rep = rt
                .validate(ValidateConfig::new(true, false, Instant::now()))
                .unwrap_or_else(|e| panic!("failed validating {path}: {e}"));
            assert!(rep.ok);
            assert!(
                rep.warnings.is_empty(),
                "{path} warnings: {:?}",
                rep.warnings
            );
        }
        for shader in [
            "examples/shaders/grade.wgsl",
            "examples/shaders/blur_h.wgsl",
            "examples/shaders/blur_v.wgsl",
            "examples/shaders/bloom_composite.wgsl",
        ] {
            crate::gpu::validate_postprod_shader(Path::new(shader))
                .unwrap_or_else(|e| panic!("failed validating {shader}: {e}"));
        }
    }
}
