//! Shared post-production preset, WGSL shader graph, and parameter loading helpers
//! used by both `render` (inline VRAM postprod) and standalone `postprod`.

use anyhow::{Result, bail};
use std::path::{Path, PathBuf};

use crate::gpu::{
    MAX_POSTPROD_PASSES, PostPassSpec, load_and_validate_postprod_shader,
    prepare_postprod_shader_source,
};
use crate::postprod::{PostParams, PostPreset, all_presets, find_preset};
use crate::sha256::{sha256_bytes, sha256_file};

pub(crate) struct LoadedPostGraph {
    pub(crate) specs: Vec<PostPassSpec>,
    pub(crate) shader_paths: Vec<String>,
    pub(crate) shader_sha256s: Vec<String>,
}

pub(crate) struct PostGraphPolicy<'a> {
    pub(crate) flag_prefix: &'a str,
    pub(crate) allow_gbuffer: bool,
    pub(crate) allow_history: bool,
}

pub(crate) fn resolve_preset(
    name: Option<&str>,
    flag_name: &str,
) -> Result<Option<&'static PostPreset>> {
    let Some(name) = name else {
        return Ok(None);
    };
    let preset = find_preset(name).ok_or_else(|| {
        let available: Vec<&str> = all_presets().iter().map(|it| it.name).collect();
        anyhow::anyhow!(
            "unknown {flag_name} {name:?} (available: {})",
            available.join(", ")
        )
    })?;
    Ok(Some(preset))
}

pub(crate) fn load_post_graph(
    preset_opt: Option<&PostPreset>,
    shader_files: &[PathBuf],
    policy: &PostGraphPolicy<'_>,
) -> Result<LoadedPostGraph> {
    let total_passes = preset_opt.map_or(0, |p| p.passes.len()) + shader_files.len();
    if total_passes > MAX_POSTPROD_PASSES {
        bail!(
            "{} allows at most {MAX_POSTPROD_PASSES} shader passes (got {total_passes})",
            policy.flag_prefix
        );
    }

    let mut specs = Vec::with_capacity(total_passes);
    let mut shader_paths = Vec::with_capacity(total_passes);
    let mut shader_sha256s = Vec::with_capacity(total_passes);

    if let Some(preset) = preset_opt {
        for pass in preset.passes {
            let label = format!("preset:{}:{}", preset.name, pass.file_name);
            let (wgsl, rep) = prepare_postprod_shader_source(&label, pass.wgsl)?;
            if !policy.allow_history && rep.uses_prev_tex {
                bail!(
                    "{} {} uses temporal history binding (@binding(7): prev_tex), which is only available in `mg-render postprod`",
                    policy.flag_prefix,
                    preset.name
                );
            }
            specs.push(PostPassSpec {
                wgsl,
                uses_orig_tex: rep.uses_orig_tex,
                uses_depth_tex: policy.allow_gbuffer && rep.uses_depth_tex,
                uses_normal_tex: policy.allow_gbuffer && rep.uses_normal_tex,
                uses_matte_tex: policy.allow_gbuffer && rep.uses_matte_tex,
                uses_prev_tex: policy.allow_history && rep.uses_prev_tex,
                scale_div: pass.scale_div,
            });
            shader_paths.push(label);
            shader_sha256s.push(sha256_bytes(pass.wgsl.as_bytes()));
        }
    }

    for sp in shader_files {
        let (wgsl, rep) = load_and_validate_postprod_shader(sp)?;
        if !policy.allow_history && rep.uses_prev_tex {
            bail!(
                "{}: shader uses temporal history binding (@binding(7): prev_tex), which is only available in `mg-render postprod`",
                sp.display()
            );
        }
        if !policy.allow_gbuffer && rep.uses_gbuffer {
            bail!(
                "{}: shader uses G-buffer bindings (@binding 4..=6: depth_tex/normal_tex/matte_tex) which are only available in `mg-render render <scene.luau> --post-shader {}` (direct VRAM handoff)",
                sp.display(),
                sp.display()
            );
        }
        specs.push(PostPassSpec {
            wgsl,
            uses_orig_tex: rep.uses_orig_tex,
            uses_depth_tex: policy.allow_gbuffer && rep.uses_depth_tex,
            uses_normal_tex: policy.allow_gbuffer && rep.uses_normal_tex,
            uses_matte_tex: policy.allow_gbuffer && rep.uses_matte_tex,
            uses_prev_tex: policy.allow_history && rep.uses_prev_tex,
            scale_div: 1,
        });
        shader_paths.push(sp.display().to_string());
        shader_sha256s.push(sha256_file(sp)?);
    }

    Ok(LoadedPostGraph {
        specs,
        shader_paths,
        shader_sha256s,
    })
}

pub(crate) fn load_post_params(
    preset_opt: Option<&PostPreset>,
    params_path: Option<&Path>,
) -> Result<PostParams> {
    match (preset_opt, params_path) {
        (Some(preset), Some(p)) => {
            let mut base = PostParams::parse_json(
                preset.default_params_json,
                &format!("preset:{}:params.json", preset.name),
            )?;
            base.merge_file(p)?;
            Ok(base)
        }
        (Some(preset), None) => PostParams::parse_json(
            preset.default_params_json,
            &format!("preset:{}:params.json", preset.name),
        ),
        (None, Some(p)) => PostParams::load_file(p),
        (None, None) => Ok(PostParams::default()),
    }
}
