use anyhow::{Context, Result, bail};
use naga::{AddressSpace, ImageClass, ImageDimension, ScalarKind, ShaderStage, TypeInner};
use serde::Serialize;
use std::path::Path;

use crate::cli::SCHEMA_VERSION;

pub const MAX_POSTPROD_SHADER_BYTES: u64 = 512 * 1024;
pub const POST_UNIFORMS_SIZE: u32 = 160;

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

/// Validate a user `postprod` WGSL shader file against syntax, types, safety rules, and ABI.
pub fn validate_postprod_shader(path: &Path) -> Result<ShaderValidationReport> {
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
    validate_postprod_shader_source(&path_str, &user_src, started)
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

    let has_fs_main = module
        .entry_points
        .iter()
        .any(|ep| ep.stage == ShaderStage::Fragment && ep.name == "fs_main");
    if !has_fs_main {
        bail!("{path_str}: missing required `@fragment fn fs_main(...)` entry point");
    }

    let mut found_uniform: Option<u32> = None;
    let mut found_tex = false;
    let mut found_sampler = false;

    for (_, gv) in module.global_variables.iter() {
        let Some(ref binding) = gv.binding else {
            continue;
        };
        if binding.group != 0 {
            continue;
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
                let ok = matches!(
                    ty.inner,
                    TypeInner::Image {
                        dim: ImageDimension::D2,
                        arrayed: false,
                        class: ImageClass::Sampled {
                            kind: ScalarKind::Float,
                            multi: false,
                        },
                    }
                );
                if !ok {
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
            _ => {}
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

    Ok(ShaderValidationReport {
        schema_version: SCHEMA_VERSION,
        ok: true,
        shader: path_str.to_string(),
        entry_point: "fs_main".to_string(),
        uniform_bytes,
        bindings_checked: 3,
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
    fn validates_good_postprod_shader() {
        let rep = validate_postprod_shader_source("fx.wgsl", VALID_FX, std::time::Instant::now())
            .unwrap();
        assert!(rep.ok);
        assert_eq!(rep.uniform_bytes, 160);
        assert_eq!(rep.entry_point, "fs_main");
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
    fn rejects_missing_abi_and_unsafe_features() {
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
