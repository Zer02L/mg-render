use anyhow::{Context, Result, anyhow, bail};
use glam::{Mat3, Mat4, Vec3};
use gltf::buffer::Source as BufferSource;
use gltf::mesh::Mode as PrimMode;
use std::path::Path;

use crate::scene::{MESH_TRI_SMOOTH_NORMAL, MeshTriangle, cofactor_mat3, encode_oct_normal};

use super::primitives::{build_telemetry_points, compute_aabb};
use super::{
    GlbMeta, MAX_GLB_FILE_BYTES, MAX_GLB_TRIANGLES, MAX_GLB_VERTICES, MAX_GLTF_NODE_DEPTH,
};

const DEFAULT_GLB_COLOR_HEX: u32 = 0x00d4_d8dc;

pub(crate) struct ParsedGlb {
    pub(crate) triangles: Vec<MeshTriangle>,
    pub(crate) aabb_min: Vec3,
    pub(crate) aabb_max: Vec3,
    pub(crate) telemetry_points: Vec<Vec3>,
    pub(crate) meta: GlbMeta,
}

#[inline]
fn linear_to_srgb_u8(x: f32) -> u32 {
    let c = x.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round().clamp(0.0, 255.0) as u32
}

#[inline]
fn pack_linear_rgb(rgb: [f32; 3]) -> u32 {
    (linear_to_srgb_u8(rgb[0]) << 16) | (linear_to_srgb_u8(rgb[1]) << 8) | linear_to_srgb_u8(rgb[2])
}

fn decode_data_uri(uri: &str) -> Result<Vec<u8>> {
    let rest = uri
        .strip_prefix("data:")
        .ok_or_else(|| anyhow!("expected data URI"))?;
    let (meta, payload) = rest
        .split_once(',')
        .ok_or_else(|| anyhow!("malformed data URI in glTF buffer"))?;
    if !meta.ends_with(";base64") {
        bail!("unsupported non-base64 data URI in glTF buffer");
    }
    decode_base64(payload)
}

fn decode_base64(input: &str) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf = [0u8; 4];
    let mut len = 0usize;
    let mut pad = 0usize;

    for &b in input.as_bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => {
                pad += 1;
                0
            }
            other => bail!("invalid base64 byte {other:#x} in glTF data URI"),
        };
        buf[len] = val;
        len += 1;
        if len == 4 {
            out.push((buf[0] << 2) | (buf[1] >> 4));
            if pad < 2 {
                out.push((buf[1] << 4) | (buf[2] >> 2));
            }
            if pad < 1 {
                out.push((buf[2] << 6) | buf[3]);
            }
            len = 0;
            if pad > 0 {
                break;
            }
        }
    }
    if len != 0 {
        bail!("truncated base64 payload in glTF data URI");
    }
    Ok(out)
}

fn draco_error(display_path: &str) -> anyhow::Error {
    anyhow!(
        "{display_path}: uses `KHR_draco_mesh_compression`, which is not supported by gltf 1.x; \
         decompress the model first (e.g. `gltf-transform optimize in.glb out.glb --compress false` \
         or re-export from Blender with Draco compression disabled)"
    )
}

struct GlbBuildState {
    triangles: Vec<MeshTriangle>,
    node_count: usize,
    primitive_count: usize,
    vertex_count: usize,
    has_normals: bool,
    generated_flat_normals: bool,
}

pub(crate) fn parse_glb_file(canon_path: &Path, display_path: &str) -> Result<ParsedGlb> {
    let file_meta = std::fs::metadata(canon_path)
        .with_context(|| format!("failed to stat GLB file {display_path}"))?;
    let file_size_bytes = file_meta.len();
    if file_size_bytes > MAX_GLB_FILE_BYTES {
        bail!(
            "{display_path}: file size ({file_size_bytes} bytes) exceeds MAX_GLB_FILE_BYTES ({MAX_GLB_FILE_BYTES})"
        );
    }

    let bytes = std::fs::read(canon_path)
        .with_context(|| format!("failed to read GLB file {display_path}"))?;
    let gltf = gltf::Gltf::from_slice(&bytes)
        .with_context(|| format!("{display_path}: invalid glTF/GLB container"))?;
    let doc = &gltf.document;

    if doc
        .extensions_required()
        .any(|e| e == "KHR_draco_mesh_compression")
        || doc
            .extensions_used()
            .any(|e| e == "KHR_draco_mesh_compression")
    {
        return Err(draco_error(display_path));
    }
    for mesh in doc.meshes() {
        for prim in mesh.primitives() {
            if prim.extension_value("KHR_draco_mesh_compression").is_some() {
                return Err(draco_error(display_path));
            }
        }
    }

    let mut decoded_data_uris: Vec<Vec<u8>> = Vec::new();
    let mut buffer_slices: Vec<Option<usize>> = Vec::with_capacity(doc.buffers().len());
    // None => use `gltf.blob`, Some(idx) => use `decoded_data_uris[idx]`.
    for buffer in doc.buffers() {
        match buffer.source() {
            BufferSource::Bin => {
                if gltf.blob.is_none() {
                    bail!("{display_path}: GLB references BIN chunk but no binary blob is present");
                }
                buffer_slices.push(None);
            }
            BufferSource::Uri(uri) => {
                if uri.starts_with("data:") {
                    let data = decode_data_uri(uri)
                        .with_context(|| format!("{display_path}: failed decoding data URI"))?;
                    let idx = decoded_data_uris.len();
                    decoded_data_uris.push(data);
                    buffer_slices.push(Some(idx));
                } else {
                    bail!(
                        "{display_path}: external buffer URI {uri:?} is not supported; export as a self-contained `.glb`"
                    );
                }
            }
        }
    }
    let blob_ref = gltf.blob.as_deref();
    let get_buffer = |buf_idx: usize| -> Option<&[u8]> {
        match buffer_slices.get(buf_idx)? {
            None => blob_ref,
            Some(idx) => decoded_data_uris.get(*idx).map(Vec::as_slice),
        }
    };

    let mut state = GlbBuildState {
        triangles: Vec::new(),
        node_count: 0,
        primitive_count: 0,
        vertex_count: 0,
        has_normals: false,
        generated_flat_normals: false,
    };

    if let Some(scene) = doc.default_scene().or_else(|| doc.scenes().next()) {
        for node in scene.nodes() {
            visit_node(
                &node,
                Mat4::IDENTITY,
                0,
                display_path,
                &get_buffer,
                &mut state,
            )?;
        }
    } else if doc.nodes().len() > 0 {
        let mut is_child = vec![false; doc.nodes().len()];
        for node in doc.nodes() {
            for child in node.children() {
                if let Some(flag) = is_child.get_mut(child.index()) {
                    *flag = true;
                }
            }
        }
        for node in doc.nodes() {
            if !is_child[node.index()] {
                visit_node(
                    &node,
                    Mat4::IDENTITY,
                    0,
                    display_path,
                    &get_buffer,
                    &mut state,
                )?;
            }
        }
    } else {
        for mesh in doc.meshes() {
            extract_mesh(&mesh, Mat4::IDENTITY, display_path, &get_buffer, &mut state)?;
        }
    }

    if state.triangles.is_empty() {
        bail!("{display_path}: contains no valid renderable triangles");
    }

    let (aabb_min, aabb_max) = compute_aabb(&state.triangles);
    let dimensions = aabb_max - aabb_min;
    let center = (aabb_min + aabb_max) * 0.5;
    let telemetry_points = build_telemetry_points(&state.triangles, aabb_min, aabb_max);
    let mesh_names: Vec<String> = doc
        .meshes()
        .map(|m| {
            m.name()
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("mesh_{}", m.index()))
        })
        .collect();

    let meta = GlbMeta {
        path: display_path.to_string(),
        file_size_bytes,
        mesh_count: doc.meshes().len(),
        node_count: state.node_count,
        primitive_count: state.primitive_count,
        material_count: doc.materials().len(),
        vertex_count: state.vertex_count,
        triangle_count: state.triangles.len(),
        has_normals: state.has_normals,
        generated_flat_normals: state.generated_flat_normals,
        aabb_min: aabb_min.to_array(),
        aabb_max: aabb_max.to_array(),
        dimensions: dimensions.to_array(),
        center: center.to_array(),
        mesh_names,
    };

    Ok(ParsedGlb {
        triangles: state.triangles,
        aabb_min,
        aabb_max,
        telemetry_points,
        meta,
    })
}

fn visit_node<'s>(
    node: &gltf::Node<'_>,
    parent_world: Mat4,
    depth: usize,
    display_path: &str,
    get_buffer: &dyn Fn(usize) -> Option<&'s [u8]>,
    state: &mut GlbBuildState,
) -> Result<()> {
    if depth > MAX_GLTF_NODE_DEPTH {
        bail!(
            "{display_path}: glTF node hierarchy exceeds MAX_GLTF_NODE_DEPTH ({MAX_GLTF_NODE_DEPTH})"
        );
    }
    state.node_count += 1;
    let local = Mat4::from_cols_array_2d(&node.transform().matrix());
    if !local.is_finite() {
        bail!(
            "{display_path}: node {} has non-finite transform matrix",
            node.index()
        );
    }
    let world = parent_world * local;
    if !world.is_finite() {
        bail!(
            "{display_path}: node {} produced non-finite world transform",
            node.index()
        );
    }
    if let Some(mesh) = node.mesh() {
        extract_mesh(&mesh, world, display_path, get_buffer, state)?;
    }
    for child in node.children() {
        visit_node(&child, world, depth + 1, display_path, get_buffer, state)?;
    }
    Ok(())
}

struct PrimAttributes {
    positions: Vec<Vec3>,
    normals: Option<Vec<Vec3>>,
    vert_colors: Option<Vec<[f32; 3]>>,
    base_linear: [f32; 3],
    prim_color: u32,
    indices: Vec<u32>,
}

struct TriEmitContext<'a> {
    attrs: &'a PrimAttributes,
    world: Mat4,
    normal_mat: Mat3,
    flip_winding: bool,
    display_path: &'a str,
}

fn read_prim_attributes<'s>(
    prim: &gltf::Primitive<'_>,
    display_path: &str,
    get_buffer: &dyn Fn(usize) -> Option<&'s [u8]>,
    state: &mut GlbBuildState,
) -> Result<Option<PrimAttributes>> {
    let reader = prim.reader(|b| get_buffer(b.index()));
    let Some(pos_iter) = reader.read_positions() else {
        return Ok(None);
    };
    let mut positions: Vec<Vec3> = Vec::with_capacity(pos_iter.size_hint().0);
    for p in pos_iter {
        let v = Vec3::from_array(p);
        if !v.is_finite() {
            bail!("{display_path}: vertex position contains NaN/Inf");
        }
        if state.vertex_count + positions.len() >= MAX_GLB_VERTICES {
            bail!("{display_path}: vertex count exceeds MAX_GLB_VERTICES ({MAX_GLB_VERTICES})");
        }
        positions.push(v);
    }
    if positions.is_empty() {
        return Ok(None);
    }
    state.vertex_count += positions.len();

    let normals: Option<Vec<Vec3>> = reader.read_normals().and_then(|iter| {
        let mut ns = Vec::with_capacity(positions.len());
        for n in iter {
            let v = Vec3::from_array(n);
            ns.push(if v.is_finite() { v } else { Vec3::Y });
        }
        (ns.len() == positions.len()).then_some(ns)
    });
    if normals.is_some() {
        state.has_normals = true;
    } else {
        state.generated_flat_normals = true;
    }

    let vert_colors: Option<Vec<[f32; 3]>> = reader.read_colors(0).and_then(|c| {
        let cs: Vec<[f32; 3]> = c.into_rgb_f32().collect();
        (cs.len() == positions.len()).then_some(cs)
    });

    let mat = prim.material();
    let has_mat = mat.index().is_some();
    let base_factor = mat.pbr_metallic_roughness().base_color_factor();
    let base_linear = [base_factor[0], base_factor[1], base_factor[2]];
    let prim_color = if !has_mat && vert_colors.is_none() {
        DEFAULT_GLB_COLOR_HEX
    } else {
        pack_linear_rgb(base_linear)
    };

    let indices: Vec<u32> = if let Some(ind) = reader.read_indices() {
        ind.into_u32().collect()
    } else {
        (0..positions.len() as u32).collect()
    };

    Ok(Some(PrimAttributes {
        positions,
        normals,
        vert_colors,
        base_linear,
        prim_color,
        indices,
    }))
}

fn emit_triangle(
    ctx: &TriEmitContext<'_>,
    i0: u32,
    mut i1: u32,
    mut i2: u32,
    triangles: &mut Vec<MeshTriangle>,
) -> Result<()> {
    if ctx.flip_winding {
        std::mem::swap(&mut i1, &mut i2);
    }
    let attrs = ctx.attrs;
    let (Some(&p0), Some(&p1), Some(&p2)) = (
        attrs.positions.get(i0 as usize),
        attrs.positions.get(i1 as usize),
        attrs.positions.get(i2 as usize),
    ) else {
        return Ok(());
    };
    let wa = ctx.world.transform_point3(p0);
    let wb = ctx.world.transform_point3(p1);
    let wc = ctx.world.transform_point3(p2);
    let raw_n = (wb - wa).cross(wc - wa);
    let n_len = raw_n.length();
    if !n_len.is_finite() || n_len < 1e-12 {
        return Ok(());
    }
    if triangles.len() >= MAX_GLB_TRIANGLES {
        bail!(
            "{}: triangle count exceeds MAX_GLB_TRIANGLES ({MAX_GLB_TRIANGLES})",
            ctx.display_path
        );
    }
    let tri_color = if let Some(ref vc) = attrs.vert_colors {
        let c0 = vc[i0 as usize];
        let c1 = vc[i1 as usize];
        let c2 = vc[i2 as usize];
        let avg = [
            (c0[0] + c1[0] + c2[0]) / 3.0 * attrs.base_linear[0],
            (c0[1] + c1[1] + c2[1]) / 3.0 * attrs.base_linear[1],
            (c0[2] + c1[2] + c2[2]) / 3.0 * attrs.base_linear[2],
        ];
        pack_linear_rgb(avg)
    } else {
        attrs.prim_color
    };

    let (na, nb, nc, flags) = if let Some(ref ns) = attrs.normals {
        let fallback = raw_n / n_len;
        let tx = |v: Vec3| {
            let t = ctx.normal_mat * v;
            if t.is_finite() && t.length_squared() > 1e-12 {
                t.normalize()
            } else {
                fallback
            }
        };
        (
            encode_oct_normal(tx(ns[i0 as usize])),
            encode_oct_normal(tx(ns[i1 as usize])),
            encode_oct_normal(tx(ns[i2 as usize])),
            MESH_TRI_SMOOTH_NORMAL,
        )
    } else {
        let p = encode_oct_normal(raw_n / n_len);
        (p, p, p, 0)
    };

    triangles.push(MeshTriangle {
        a: wa.to_array(),
        color: tri_color,
        b: wb.to_array(),
        na,
        c: wc.to_array(),
        nb,
        nc,
        flags,
        _pad: [0; 2],
    });
    Ok(())
}

fn triangulate_primitive(
    mode: PrimMode,
    ctx: &TriEmitContext<'_>,
    triangles: &mut Vec<MeshTriangle>,
) -> Result<()> {
    let indices = &ctx.attrs.indices;
    let est_tris = match mode {
        PrimMode::Triangles => indices.len() / 3,
        PrimMode::TriangleStrip | PrimMode::TriangleFan => indices.len().saturating_sub(2),
        _ => 0,
    };
    triangles.reserve(est_tris);

    match mode {
        PrimMode::Triangles => {
            for chunk in indices.as_chunks::<3>().0 {
                emit_triangle(ctx, chunk[0], chunk[1], chunk[2], triangles)?;
            }
        }
        PrimMode::TriangleStrip => {
            for i in 0..indices.len().saturating_sub(2) {
                let (a, b, c) = if i % 2 == 0 {
                    (indices[i], indices[i + 1], indices[i + 2])
                } else {
                    (indices[i + 1], indices[i], indices[i + 2])
                };
                if a != b && b != c && a != c {
                    emit_triangle(ctx, a, b, c, triangles)?;
                }
            }
        }
        PrimMode::TriangleFan if indices.len() >= 3 => {
            let center = indices[0];
            for i in 1..indices.len() - 1 {
                emit_triangle(ctx, center, indices[i], indices[i + 1], triangles)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn extract_mesh<'s>(
    mesh: &gltf::Mesh<'_>,
    world: Mat4,
    display_path: &str,
    get_buffer: &dyn Fn(usize) -> Option<&'s [u8]>,
    state: &mut GlbBuildState,
) -> Result<()> {
    let normal_mat = cofactor_mat3(Mat3::from_mat4(world));
    let flip_winding = world.determinant() < 0.0;

    for prim in mesh.primitives() {
        let mode = prim.mode();
        if !matches!(
            mode,
            PrimMode::Triangles | PrimMode::TriangleStrip | PrimMode::TriangleFan
        ) {
            continue;
        }
        state.primitive_count += 1;

        let Some(attrs) = read_prim_attributes(&prim, display_path, get_buffer, state)? else {
            continue;
        };
        let ctx = TriEmitContext {
            attrs: &attrs,
            world,
            normal_mat,
            flip_winding,
            display_path,
        };
        triangulate_primitive(mode, &ctx, &mut state.triangles)?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "glb_tests.rs"]
mod tests;
