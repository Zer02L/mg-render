use anyhow::{Result, bail};
use glam::Vec3;
use serde::Serialize;
use std::sync::Arc;
use std::time::Instant;

use crate::assets::{AssetRegistry, GlbMeta, MeshHandle, ModelAnchor, ModelOpts};
use crate::cli::InspectGlbArgs;
use crate::gpu::AdapterReport;
use crate::inspect::{write_png_rgba, write_quad_view_png};
use crate::scene::{Frame, RenderPass, SceneData, group};
use crate::sha256::sha256_file;

use super::render::backend::FrameRenderer;
use super::{check_no_overwrite, validate_msaa, validate_resolution};

#[derive(Serialize)]
struct InspectGlbReport {
    schema_version: u32,
    ok: bool,
    sha256: String,
    #[serde(flatten)]
    meta: GlbMeta,
    preview_path: Option<String>,
    quad_view: bool,
    adapter: Option<AdapterReport>,
    elapsed_seconds: f64,
}

pub(crate) fn cmd_inspect_glb(args: InspectGlbArgs) -> Result<()> {
    let started = Instant::now();
    validate_msaa(args.msaa)?;
    validate_resolution(args.width, args.height, false)?;
    if args.quad_view && args.preview.is_none() {
        bail!("--quad-view requires --preview <path.png>");
    }
    if let Some(ref preview) = args.preview {
        check_no_overwrite(&[preview.as_path()], args.force)?;
    }

    let registry = Arc::new(AssetRegistry::for_inspect());
    let mesh = registry.load_glb_direct(&args.model)?;
    let sha256 = sha256_file(&args.model)?;
    let meta = mesh
        .meta
        .clone()
        .ok_or_else(|| anyhow::anyhow!("missing GLB metadata"))?;

    let mut adapter_used = None;
    let preview_path_str = if let Some(ref preview) = args.preview {
        let dims = Vec3::from_array(meta.dimensions);
        let max_dim = dims.x.max(dims.y).max(dims.z).max(1e-4);
        let scale = 2.0 / max_dim;
        let preview_h = (dims.y * scale).max(0.2);

        let mut sd = SceneData::default();
        sd.set_sky(
            0xe8e1ce,
            0x758596,
            Some(Vec3::new(0.65, 0.83, 0.42)),
            Some(60.0),
        );
        sd.ground(24.0, 0x8d959b, 0.0, Some(0.5))?;
        let model_group = if args.quad_view {
            group::LEAD
        } else {
            group::PROP
        };
        let opts = ModelOpts {
            scale: Vec3::splat(scale),
            anchor: ModelAnchor::BottomCenter,
            group: Some(model_group),
            shadows: Some(true),
            ..Default::default()
        };
        sd.push_mesh_instance(
            MeshHandle::from(mesh.as_ref()),
            &meta.path,
            Frame::default(),
            Vec3::ZERO,
            &opts,
        )?;
        sd.set_camera(
            Vec3::new(3.4, 2.1, 3.8),
            Vec3::new(0.0, preview_h * 0.48, 0.0),
            40.0,
            0.0,
        );
        let base_u =
            sd.build_uniforms_ext(args.width, args.height, RenderPass::Guide, false, None)?;
        let mut renderer = FrameRenderer::open(
            args.width,
            args.height,
            args.software,
            args.cpu_raster,
            args.msaa,
        );
        adapter_used = Some(renderer.adapter_info().clone());
        if args.quad_view {
            let quad_passes = [
                RenderPass::Guide,
                RenderPass::Depth,
                RenderPass::Matte,
                RenderPass::Wire,
            ];
            let bufs = renderer.render_passes_one(
                &base_u,
                &sd.triangles,
                &sd.instances,
                &registry,
                &quad_passes,
                false,
                None,
            )?;
            write_quad_view_png(
                preview,
                args.width,
                args.height,
                &[
                    ("GUIDE", &bufs[0]),
                    ("DEPTH", &bufs[1]),
                    ("MATTE", &bufs[2]),
                    ("WIRE", &bufs[3]),
                ],
            )?;
        } else {
            let bufs = renderer.render_passes_one(
                &base_u,
                &sd.triangles,
                &sd.instances,
                &registry,
                &[RenderPass::Guide],
                false,
                None,
            )?;
            write_png_rgba(preview, args.width, args.height, &bufs[0])?;
        }
        Some(preview.display().to_string())
    } else {
        None
    };

    let report = InspectGlbReport {
        schema_version: crate::cli::SCHEMA_VERSION,
        ok: true,
        sha256,
        meta,
        preview_path: preview_path_str,
        quad_view: args.quad_view,
        adapter: adapter_used,
        elapsed_seconds: started.elapsed().as_secs_f64(),
    };
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "{}  ({} B) | {} mesh(es), {} node(s), {} prim(s), {} mat(s)",
            report.meta.path,
            report.meta.file_size_bytes,
            report.meta.mesh_count,
            report.meta.node_count,
            report.meta.primitive_count,
            report.meta.material_count
        );
        println!(
            "  geometry: {} vertices, {} triangles | normals: {}{}",
            report.meta.vertex_count,
            report.meta.triangle_count,
            if report.meta.has_normals {
                "embedded"
            } else {
                "none"
            },
            if report.meta.generated_flat_normals {
                " (flat-generated where missing)"
            } else {
                ""
            }
        );
        println!(
            "  aabb:     min=[{:.3}, {:.3}, {:.3}] max=[{:.3}, {:.3}, {:.3}] dims=[{:.3}, {:.3}, {:.3}]",
            report.meta.aabb_min[0],
            report.meta.aabb_min[1],
            report.meta.aabb_min[2],
            report.meta.aabb_max[0],
            report.meta.aabb_max[1],
            report.meta.aabb_max[2],
            report.meta.dimensions[0],
            report.meta.dimensions[1],
            report.meta.dimensions[2],
        );
        if let Some(ref p) = report.preview_path {
            println!("  preview:  {p}");
        }
    }
    Ok(())
}
