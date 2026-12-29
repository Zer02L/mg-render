use anyhow::{Context, Result, bail};
use bytemuck::{Pod, Zeroable};
use naga::{
    AddressSpace, ImageClass, ImageDimension, Scalar, ScalarKind, ShaderStage, TypeInner,
    VectorSize,
};
use serde::Serialize;
use std::path::Path;

use crate::common::SCHEMA_VERSION;

pub const MAX_POSTPROD_SHADER_BYTES: u64 = 512 * 1024;
pub const POST_UNIFORMS_SIZE: u32 = 160;

/// GPU-aligned uniform block matching `POSTPROD_WGSL_PRELUDE`'s `PostUniforms` (160 bytes).
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub struct PostUniforms {
    pub resolution: [f32; 4], // width, height, 1/width, 1/height
    pub time: [f32; 4],       // time_s, frame_idx, fps, duration_s
    pub params: [[f32; 4]; 8],
}

const _: () = assert!(std::mem::size_of::<PostUniforms>() == POST_UNIFORMS_SIZE as usize);

/// Shared fullscreen-triangle vertex shader for `postprod` pipelines.
/// Kept in a separate module so user fragment shaders never collide with entry points.
pub const POSTPROD_VS_WGSL: &str = r#"@vertex
fn vs_post(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let x = select(-1.0, 3.0, i == 2u);
    let y = select(-1.0, 3.0, i == 1u);
    return vec4<f32>(x, y, 0.0, 1.0);
}
"#;

/// Standard prelude prepended to user `postprod` WGSL shaders before `naga` validation.
/// Keep trailing newline so line-number subtraction matches user file lines 1-to-1.
pub const POSTPROD_WGSL_PRELUDE: &str = r#"struct PostUniforms {
    resolution: vec4<f32>,
    time: vec4<f32>,
    params0: vec4<f32>,
    params1: vec4<f32>,
    params2: vec4<f32>,
    params3: vec4<f32>,
    params4: vec4<f32>,
    params5: vec4<f32>,
    params6: vec4<f32>,
    params7: vec4<f32>,
};

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    let clamped = max(c, vec3<f32>(0.0));
    let lo = clamped * 12.92;
    let hi = 1.055 * pow(clamped, vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055);
    return select(hi, lo, clamped <= vec3<f32>(0.0031308));
}

fn luma(rgb: vec3<f32>) -> f32 {
    return dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
}

fn hash21(p: vec2<f32>) -> f32 {
    var q = fract(p * vec2<f32>(123.34, 456.21));
    q = q + dot(q, q + 45.32);
    return fract(q.x * q.y);
}
"#;

#[derive(Clone, Debug, Serialize)]
pub struct ShaderValidationReport {
    pub schema_version: u32,
    pub ok: bool,
    pub shader: String,
    pub entry_point: String,
    pub uniform_bytes: u32,
    pub bindings_checked: usize,
    pub uses_orig_tex: bool,
    pub uses_depth_tex: bool,
    pub uses_normal_tex: bool,
    pub uses_matte_tex: bool,
    pub uses_gbuffer: bool,
    pub uses_prev_tex: bool,
    pub elapsed_ms: f64,
}

fn format_user_wgsl_error(
    path_str: &str,
    prelude_lines: u32,
    loc: Option<naga::SourceLocation>,
    message: &str,
) -> String {
    if let Some(l) = loc {
        if l.line_number > prelude_lines {
            let user_line = l.line_number - prelude_lines;
            return format!("{path_str}:{user_line}:{}: {message}", l.line_position);
        }
        return format!(
            "{path_str}:prelude:{}:{}: {message}",
            l.line_number, l.line_position
        );
    }
    format!("{path_str}: {message}")
}

fn is_sampled_tex_2d_f32(ty: &TypeInner) -> bool {
    matches!(
        ty,
        TypeInner::Image {
            dim: ImageDimension::D2,
            arrayed: false,
            class: ImageClass::Sampled {
                kind: ScalarKind::Float,
                multi: false,
            },
        }
    )
}

/// Read, validate, and return `(combined_wgsl_with_prelude, report)` for a user `postprod` shader.
pub fn load_and_validate_postprod_shader(path: &Path) -> Result<(String, ShaderValidationReport)> {
    let started = std::time::Instant::now();
    let path_str = path.display().to_string();
    let meta = std::fs::metadata(path)
        .with_context(|| format!("failed to stat shader file {path_str}"))?;
    if !meta.is_file() {
        bail!("{path_str}: shader path is not a regular file");
    }
    if meta.len() > MAX_POSTPROD_SHADER_BYTES {
        bail!(
            "{path_str}: shader size ({} B) exceeds MAX_POSTPROD_SHADER_BYTES ({MAX_POSTPROD_SHADER_BYTES})",
            meta.len()
        );
    }
    let user_src = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read shader file {path_str}"))?;
    let report = validate_postprod_shader_source(&path_str, &user_src, started)?;
    let combined = format!("{POSTPROD_WGSL_PRELUDE}{user_src}");
    Ok((combined, report))
}

/// Validate and prepend `POSTPROD_WGSL_PRELUDE` to an in-memory `postprod` WGSL shader source.
pub fn prepare_postprod_shader_source(
    label: &str,
    user_src: &str,
) -> Result<(String, ShaderValidationReport)> {
    let started = std::time::Instant::now();
    let report = validate_postprod_shader_source(label, user_src, started)?;
    let combined = format!("{POSTPROD_WGSL_PRELUDE}{user_src}");
    Ok((combined, report))
}

/// Validate a user `postprod` WGSL shader file against syntax, types, safety rules, and ABI.
pub fn validate_postprod_shader(path: &Path) -> Result<ShaderValidationReport> {
    load_and_validate_postprod_shader(path).map(|(_, rep)| rep)
}

pub fn validate_postprod_shader_source(
    path_str: &str,
    user_src: &str,
    started: std::time::Instant,
) -> Result<ShaderValidationReport> {
    let prelude_lines = POSTPROD_WGSL_PRELUDE.matches('\n').count() as u32;
    let combined = format!("{POSTPROD_WGSL_PRELUDE}{user_src}");

    let module = naga::front::wgsl::parse_str(&combined).map_err(|e| {
        let loc = e.location(&combined);
        let msg = format_user_wgsl_error(path_str, prelude_lines, loc, e.message());
        anyhow::anyhow!("{msg}")
    })?;

    let mut validator = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::default(),
    );
    validator.validate(&module).map_err(|e| {
        let loc = e.location(&combined);
        let msg = format_user_wgsl_error(path_str, prelude_lines, loc, &e.as_inner().to_string());
        anyhow::anyhow!("{msg}")
    })?;

    // Reject storage textures and atomics to reduce GPU TDR risk on LLM-authored shaders.
    for (_, ty) in module.types.iter() {
        match ty.inner {
            TypeInner::Image {
                class: ImageClass::Storage { .. },
                ..
            } => {
                bail!("{path_str}: storage textures are disallowed in postprod shaders");
            }
            TypeInner::Atomic(_) => {
                bail!("{path_str}: atomic types are disallowed in postprod shaders");
            }
            _ => {}
        }
    }

    let ep = module
        .entry_points
        .iter()
        .find(|ep| ep.stage == ShaderStage::Fragment && ep.name == "fs_main")
        .ok_or_else(|| {
            anyhow::anyhow!("{path_str}: missing required `@fragment fn fs_main(...)` entry point")
        })?;

    let valid_return = match ep.function.result.as_ref() {
        Some(res) => matches!(
            module.types[res.ty].inner,
            TypeInner::Vector {
                size: VectorSize::Quad,
                scalar: Scalar::F32,
            }
        ),
        None => false,
    };
    if !valid_return {
        bail!(
            "{path_str}: `@fragment fn fs_main(...)` must return `vec4<f32>` (with `@location(0)`)"
        );
    }

    let mut found_uniform: Option<u32> = None;
    let mut found_tex = false;
    let mut found_sampler = false;
    let mut found_orig_tex = false;
    let mut found_depth_tex = false;
    let mut found_normal_tex = false;
    let mut found_matte_tex = false;
    let mut found_prev_tex = false;

    for (_, gv) in module.global_variables.iter() {
        let Some(ref binding) = gv.binding else {
            continue;
        };
        if binding.group != 0 {
            bail!(
                "{path_str}: only `@group(0)` bindings are allowed in postprod shaders (found `@group({}) @binding({})`)",
                binding.group,
                binding.binding
            );
        }
        let ty = &module.types[gv.ty];
        match binding.binding {
            0 => {
                if gv.space != AddressSpace::Uniform {
                    bail!("{path_str}: `@group(0) @binding(0)` must be `var<uniform>`");
                }
                let span = match ty.inner {
                    TypeInner::Struct { span, .. } => span,
                    _ => {
                        bail!(
                            "{path_str}: `@group(0) @binding(0)` must be struct `PostUniforms` ({POST_UNIFORMS_SIZE} B)"
                        );
                    }
                };
                if span != POST_UNIFORMS_SIZE {
                    bail!(
                        "{path_str}: `@group(0) @binding(0)` uniform size mismatch (got {span} B, expected {POST_UNIFORMS_SIZE} B `PostUniforms`)"
                    );
                }
                found_uniform = Some(span);
            }
            1 => {
                if !is_sampled_tex_2d_f32(&ty.inner) {
                    bail!("{path_str}: `@group(0) @binding(1)` must be `texture_2d<f32>`");
                }
                found_tex = true;
            }
            2 => {
                let ok = matches!(ty.inner, TypeInner::Sampler { comparison: false });
                if !ok {
                    bail!("{path_str}: `@group(0) @binding(2)` must be non-comparison `sampler`");
                }
                found_sampler = true;
            }
            3 => {
                if !is_sampled_tex_2d_f32(&ty.inner) {
                    bail!(
                        "{path_str}: optional `@group(0) @binding(3)` (`orig_tex`) must be `texture_2d<f32>`"
                    );
                }
                found_orig_tex = true;
            }
            4 => {
                if !is_sampled_tex_2d_f32(&ty.inner) {
                    bail!(
                        "{path_str}: optional `@group(0) @binding(4)` (`depth_tex`: r=metres, g=norm, b=hit) must be `texture_2d<f32>`"
                    );
                }
                found_depth_tex = true;
            }
            5 => {
                if !is_sampled_tex_2d_f32(&ty.inner) {
                    bail!(
                        "{path_str}: optional `@group(0) @binding(5)` (`normal_tex`) must be `texture_2d<f32>`"
                    );
                }
                found_normal_tex = true;
            }
            6 => {
                if !is_sampled_tex_2d_f32(&ty.inner) {
                    bail!(
                        "{path_str}: optional `@group(0) @binding(6)` (`matte_tex`) must be `texture_2d<f32>`"
                    );
                }
                found_matte_tex = true;
            }
            7 => {
                if !is_sampled_tex_2d_f32(&ty.inner) {
                    bail!(
                        "{path_str}: optional `@group(0) @binding(7)` (`prev_tex`) must be `texture_2d<f32>`"
                    );
                }
                found_prev_tex = true;
            }
            other => {
                bail!(
                    "{path_str}: unsupported `@group(0) @binding({other})` in postprod shader (allowed: 0=PostUniforms, 1=src_tex, 2=sampler, optional 3=orig_tex, optional G-buffer for `render --post-shader`: 4=depth_tex, 5=normal_tex, 6=matte_tex, optional temporal history for `postprod`: 7=prev_tex)"
                );
            }
        }
    }

    let uniform_bytes = found_uniform.ok_or_else(|| {
        anyhow::anyhow!(
            "{path_str}: missing required `@group(0) @binding(0) var<uniform> ...: PostUniforms`"
        )
    })?;
    if !found_tex {
        bail!("{path_str}: missing required `@group(0) @binding(1) var ...: texture_2d<f32>`");
    }
    if !found_sampler {
        bail!("{path_str}: missing required `@group(0) @binding(2) var ...: sampler`");
    }
    let uses_gbuffer = found_depth_tex || found_normal_tex || found_matte_tex;
    let bindings_checked = 3
        + usize::from(found_orig_tex)
        + usize::from(found_depth_tex)
        + usize::from(found_normal_tex)
        + usize::from(found_matte_tex)
        + usize::from(found_prev_tex);

    Ok(ShaderValidationReport {
        schema_version: SCHEMA_VERSION,
        ok: true,
        shader: path_str.to_string(),
        entry_point: "fs_main".to_string(),
        uniform_bytes,
        bindings_checked,
        uses_orig_tex: found_orig_tex,
        uses_depth_tex: found_depth_tex,
        uses_normal_tex: found_normal_tex,
        uses_matte_tex: found_matte_tex,
        uses_gbuffer,
        uses_prev_tex: found_prev_tex,
        elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_FX: &str = r#"@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    let c = textureSample(src_tex, src_samp, uv);
    let g = luma(srgb_to_linear(c.rgb));
    return vec4<f32>(linear_to_srgb(vec3<f32>(g)), c.a);
}
"#;

    #[test]
    fn validates_good_postprod_shader_and_optional_orig_tex() {
        let rep = validate_postprod_shader_source("fx.wgsl", VALID_FX, std::time::Instant::now())
            .unwrap();
        assert!(rep.ok);
        assert_eq!(rep.uniform_bytes, 160);
        assert_eq!(rep.entry_point, "fs_main");
        assert_eq!(rep.bindings_checked, 3);
        assert!(!rep.uses_orig_tex);

        let composite = r#"@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;
@group(0) @binding(3) var orig_tex: texture_2d<f32>;

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    return textureSample(orig_tex, src_samp, uv) + textureSample(src_tex, src_samp, uv) * u.params0.x;
}
"#;
        let rep2 =
            validate_postprod_shader_source("comp.wgsl", composite, std::time::Instant::now())
                .unwrap();
        assert!(rep2.uses_orig_tex);
        assert_eq!(rep2.bindings_checked, 4);
    }

    #[test]
    fn reports_user_line_number_on_parse_error() {
        let bad = "const x = 1;\n\nbroken syntax here\n";
        let err = validate_postprod_shader_source("fx.wgsl", bad, std::time::Instant::now())
            .unwrap_err()
            .to_string();
        assert!(
            err.starts_with("fx.wgsl:3:"),
            "expected user-relative line 3 error, got: {err}"
        );
    }

    #[test]
    fn rejects_missing_abi_bad_bindings_return_type_and_unsafe_features() {
        let no_entry = r#"@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;
"#;
        assert!(
            validate_postprod_shader_source("fx.wgsl", no_entry, std::time::Instant::now())
                .unwrap_err()
                .to_string()
                .contains("fs_main")
        );

        let bad_ret = r#"@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;
@fragment fn fs_main() -> @location(0) vec3<f32> { return u.resolution.xyz; }
"#;
        assert!(
            validate_postprod_shader_source("fx.wgsl", bad_ret, std::time::Instant::now())
                .unwrap_err()
                .to_string()
                .contains("vec4<f32>")
        );

        let bad_group =
            format!("{VALID_FX}\n@group(1) @binding(0) var extra_tex: texture_2d<f32>;\n");
        assert!(
            validate_postprod_shader_source("fx.wgsl", &bad_group, std::time::Instant::now())
                .unwrap_err()
                .to_string()
                .contains("@group(0)")
        );

        let bad_binding =
            format!("{VALID_FX}\n@group(0) @binding(8) var extra_tex: texture_2d<f32>;\n");
        assert!(
            validate_postprod_shader_source("fx.wgsl", &bad_binding, std::time::Instant::now())
                .unwrap_err()
                .to_string()
                .contains("@binding(8)")
        );

        let prev_fx = format!("{VALID_FX}\n@group(0) @binding(7) var prev_tex: texture_2d<f32>;\n");
        let prep =
            validate_postprod_shader_source("temp.wgsl", &prev_fx, std::time::Instant::now())
                .unwrap();
        assert!(prep.uses_prev_tex);
        assert!(!prep.uses_gbuffer);
        assert_eq!(prep.bindings_checked, 4);

        let gbuf_fx = format!(
            "{VALID_FX}\n@group(0) @binding(4) var depth_tex: texture_2d<f32>;\n@group(0) @binding(5) var normal_tex: texture_2d<f32>;\n@group(0) @binding(6) var matte_tex: texture_2d<f32>;\n"
        );
        let grep =
            validate_postprod_shader_source("gbuf.wgsl", &gbuf_fx, std::time::Instant::now())
                .unwrap();
        assert!(
            grep.uses_gbuffer && grep.uses_depth_tex && grep.uses_normal_tex && grep.uses_matte_tex
        );
        assert_eq!(grep.bindings_checked, 6);

        let storage_tex = format!(
            "{VALID_FX}\n@group(0) @binding(3) var out_tex: texture_storage_2d<rgba8unorm, write>;\n"
        );
        assert!(
            validate_postprod_shader_source("fx.wgsl", &storage_tex, std::time::Instant::now())
                .unwrap_err()
                .to_string()
                .contains("storage texture")
        );

        let atomic_var = format!(
            "{VALID_FX}\n@group(0) @binding(3) var<storage, read_write> cnt: atomic<u32>;\n"
        );
        assert!(
            validate_postprod_shader_source("fx.wgsl", &atomic_var, std::time::Instant::now())
                .unwrap_err()
                .to_string()
                .contains("atomic")
        );

        let bad_uniform = r#"@group(0) @binding(0) var<uniform> u: vec4<f32>;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;
@fragment fn fs_main() -> @location(0) vec4<f32> { return u; }
"#;
        assert!(
            validate_postprod_shader_source("fx.wgsl", bad_uniform, std::time::Instant::now())
                .unwrap_err()
                .to_string()
                .contains("PostUniforms")
        );
    }
}
