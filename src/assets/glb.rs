use anyhow::{Context, Result, anyhow, bail};
use glam::{Mat3, Mat4, Quat, Vec3};
use gltf::buffer::Source as BufferSource;
use gltf::mesh::Mode as PrimMode;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use crate::scene::{MESH_TRI_SMOOTH_NORMAL, MeshTriangle, encode_oct_normal, ink, normal_matrix};

use super::primitives::{build_telemetry_points, compute_aabb};
use super::{
    GlbMeta, MAX_GLB_FILE_BYTES, MAX_GLB_TRIANGLES, MAX_GLB_VERTICES, MAX_GLTF_NODE_DEPTH,
    MAX_GLTF_NODE_VISITS,
};

const DEFAULT_GLB_COLOR_HEX: u32 = 0x00d4_d8dc;
const MAX_TEXTURE_DIM: u32 = 4096;
const MAX_TEXTURE_DECODED_BYTES: usize = 16 * 1024 * 1024;

pub(crate) struct ParsedGlb {
    pub(crate) triangles: Vec<MeshTriangle>,
    pub(crate) aabb_min: Vec3,
    pub(crate) aabb_max: Vec3,
    pub(crate) telemetry_points: Vec<Vec3>,
    pub(crate) meta: GlbMeta,
}

#[inline]
fn srgb_u8_to_linear(v: u8) -> f32 {
    let s = v as f32 / 255.0;
    if s <= 0.040_45 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

fn average_png_linear_rgb(bytes: &[u8]) -> Option<[f32; 3]> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let info = reader.info();
    if info.width == 0
        || info.height == 0
        || info.width > MAX_TEXTURE_DIM
        || info.height > MAX_TEXTURE_DIM
    {
        return None;
    }
    let buf_size = reader.output_buffer_size()?;
    if buf_size > MAX_TEXTURE_DECODED_BYTES {
        return None;
    }
    let mut raw = vec![0u8; buf_size];
    let frame_info = reader.next_frame(&mut raw).ok()?;
    raw.truncate(frame_info.buffer_size());

    let mut sum_opaque = [0.0_f64; 3];
    let mut cnt_opaque = 0u64;
    let mut sum_all = [0.0_f64; 3];
    let mut cnt_all = 0u64;

    match frame_info.color_type {
        png::ColorType::Rgba => {
            for px in raw.as_chunks::<4>().0 {
                let r = srgb_u8_to_linear(px[0]) as f64;
                let g = srgb_u8_to_linear(px[1]) as f64;
                let b = srgb_u8_to_linear(px[2]) as f64;
                sum_all[0] += r;
                sum_all[1] += g;
                sum_all[2] += b;
                cnt_all += 1;
                if px[3] > 0 {
                    sum_opaque[0] += r;
                    sum_opaque[1] += g;
                    sum_opaque[2] += b;
                    cnt_opaque += 1;
                }
            }
        }
        png::ColorType::Rgb => {
            for px in raw.as_chunks::<3>().0 {
                let r = srgb_u8_to_linear(px[0]) as f64;
                let g = srgb_u8_to_linear(px[1]) as f64;
                let b = srgb_u8_to_linear(px[2]) as f64;
                sum_all[0] += r;
                sum_all[1] += g;
                sum_all[2] += b;
                cnt_all += 1;
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for px in raw.as_chunks::<2>().0 {
                let g = srgb_u8_to_linear(px[0]) as f64;
                sum_all[0] += g;
                sum_all[1] += g;
                sum_all[2] += g;
                cnt_all += 1;
                if px[1] > 0 {
                    sum_opaque[0] += g;
                    sum_opaque[1] += g;
                    sum_opaque[2] += g;
                    cnt_opaque += 1;
                }
            }
        }
        png::ColorType::Grayscale => {
            for &px in &raw {
                let g = srgb_u8_to_linear(px) as f64;
                sum_all[0] += g;
                sum_all[1] += g;
                sum_all[2] += g;
                cnt_all += 1;
            }
        }
        _ => return None,
    }

    let (sum, cnt) = if cnt_opaque > 0 {
        (sum_opaque, cnt_opaque)
    } else {
        (sum_all, cnt_all)
    };
    if cnt == 0 {
        return None;
    }
    let inv = 1.0 / (cnt as f64);
    Some([
        (sum[0] * inv) as f32,
        (sum[1] * inv) as f32,
        (sum[2] * inv) as f32,
    ])
}

fn image_linear_avg<'s>(
    img: &gltf::Image<'_>,
    get_buffer: &dyn Fn(usize) -> Option<&'s [u8]>,
    cache: &mut HashMap<usize, Option<[f32; 3]>>,
) -> Option<[f32; 3]> {
    let idx = img.index();
    if let Some(&cached) = cache.get(&idx) {
        return cached;
    }
    let computed = match img.source() {
        gltf::image::Source::View { view, mime_type } => {
            let is_png = mime_type.eq_ignore_ascii_case("image/png") || mime_type.is_empty();
            if !is_png {
                None
            } else if let Some(buf) = get_buffer(view.buffer().index()) {
                let start = view.offset();
                let end = start.checked_add(view.length())?;
                buf.get(start..end).and_then(average_png_linear_rgb)
            } else {
                None
            }
        }
        gltf::image::Source::Uri { uri, mime_type } => {
            if uri.starts_with("data:")
                && mime_type.is_none_or(|m| m.eq_ignore_ascii_case("image/png"))
                && uri.starts_with("data:image/png;")
            {
                decode_data_uri(uri)
                    .ok()
                    .and_then(|bytes| average_png_linear_rgb(&bytes))
            } else {
                None
            }
        }
    };
    cache.insert(idx, computed);
    computed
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

#[derive(Clone, Debug)]
struct DecodedPng {
    width: usize,
    height: usize,
    rgb: Vec<[f32; 3]>,
}

impl DecodedPng {
    #[inline]
    fn sample_repeat(&self, u: f32, v: f32) -> [f32; 3] {
        let uu = u.rem_euclid(1.0);
        let vv = v.rem_euclid(1.0);
        let x = ((uu * self.width as f32).floor() as usize).min(self.width - 1);
        let y = ((vv * self.height as f32).floor() as usize).min(self.height - 1);
        self.rgb[y * self.width + x]
    }
}

fn decode_png_linear_rgb(bytes: &[u8]) -> Option<DecodedPng> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let info = reader.info();
    if info.width == 0
        || info.height == 0
        || info.width > MAX_TEXTURE_DIM
        || info.height > MAX_TEXTURE_DIM
    {
        return None;
    }
    let buf_size = reader.output_buffer_size()?;
    if buf_size > MAX_TEXTURE_DECODED_BYTES {
        return None;
    }
    let mut raw = vec![0u8; buf_size];
    let frame_info = reader.next_frame(&mut raw).ok()?;
    raw.truncate(frame_info.buffer_size());

    let w = frame_info.width as usize;
    let h = frame_info.height as usize;
    let mut rgb = Vec::with_capacity(w * h);
    match frame_info.color_type {
        png::ColorType::Rgba => {
            for px in raw.as_chunks::<4>().0 {
                rgb.push([
                    srgb_u8_to_linear(px[0]),
                    srgb_u8_to_linear(px[1]),
                    srgb_u8_to_linear(px[2]),
                ]);
            }
        }
        png::ColorType::Rgb => {
            for px in raw.as_chunks::<3>().0 {
                rgb.push([
                    srgb_u8_to_linear(px[0]),
                    srgb_u8_to_linear(px[1]),
                    srgb_u8_to_linear(px[2]),
                ]);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for px in raw.as_chunks::<2>().0 {
                let g = srgb_u8_to_linear(px[0]);
                rgb.push([g, g, g]);
            }
        }
        png::ColorType::Grayscale => {
            for &px in &raw {
                let g = srgb_u8_to_linear(px);
                rgb.push([g, g, g]);
            }
        }
        _ => return None,
    }
    if rgb.len() != w * h || rgb.is_empty() {
        return None;
    }
    Some(DecodedPng {
        width: w,
        height: h,
        rgb,
    })
}

fn image_decoded_png<'s>(
    img: &gltf::Image<'_>,
    get_buffer: &dyn Fn(usize) -> Option<&'s [u8]>,
    cache: &mut HashMap<usize, Option<Arc<DecodedPng>>>,
) -> Option<Arc<DecodedPng>> {
    let idx = img.index();
    if let Some(cached) = cache.get(&idx) {
        return cached.clone();
    }
    let computed = match img.source() {
        gltf::image::Source::View { view, mime_type } => {
            let is_png = mime_type.eq_ignore_ascii_case("image/png") || mime_type.is_empty();
            if !is_png {
                None
            } else if let Some(buf) = get_buffer(view.buffer().index()) {
                let start = view.offset();
                let end = start.checked_add(view.length())?;
                buf.get(start..end).and_then(decode_png_linear_rgb)
            } else {
                None
            }
        }
        gltf::image::Source::Uri { uri, mime_type } => {
            if uri.starts_with("data:")
                && mime_type.is_none_or(|m| m.eq_ignore_ascii_case("image/png"))
                && uri.starts_with("data:image/png;")
            {
                decode_data_uri(uri)
                    .ok()
                    .and_then(|bytes| decode_png_linear_rgb(&bytes))
            } else {
                None
            }
        }
    }
    .map(Arc::new);
    cache.insert(idx, computed.clone());
    computed
}

type AnimTrsOverride = (Option<Vec3>, Option<Quat>, Option<Vec3>);

fn eval_animation_trs<'s>(
    doc: &gltf::Document,
    anim_name: Option<&str>,
    time_sec: f64,
    get_buffer: &dyn Fn(usize) -> Option<&'s [u8]>,
) -> HashMap<usize, AnimTrsOverride> {
    let mut out: HashMap<usize, AnimTrsOverride> = HashMap::new();
    let anim = match anim_name {
        Some(name) => doc
            .animations()
            .find(|a| a.name().is_some_and(|n| n.eq_ignore_ascii_case(name))),
        None => doc.animations().next(),
    };
    let Some(anim) = anim else {
        return out;
    };

    // Determine clip duration across all channels for stateless looping (`O(1)` seek).
    let mut max_t = 0.0_f32;
    for ch in anim.channels() {
        let reader = ch.reader(|b| get_buffer(b.index()));
        if let Some(inputs) = reader.read_inputs()
            && let Some(last) = inputs.last()
            && last.is_finite()
        {
            max_t = max_t.max(last);
        }
    }
    let t = if max_t > 1e-6 {
        (time_sec as f32).rem_euclid(max_t)
    } else {
        0.0
    };

    for ch in anim.channels() {
        let node_idx = ch.target().node().index();
        let reader = ch.reader(|b| get_buffer(b.index()));
        let Some(inputs_iter) = reader.read_inputs() else {
            continue;
        };
        let keys: Vec<f32> = inputs_iter.collect();
        if keys.is_empty() {
            continue;
        }
        let Some(outputs) = reader.read_outputs() else {
            continue;
        };
        let interp = ch.sampler().interpolation();
        let is_cubic = interp == gltf::animation::Interpolation::CubicSpline;
        let is_step = interp == gltf::animation::Interpolation::Step;

        let idx1 = keys.partition_point(|&k| k <= t);
        let (i0, i1, alpha) = if idx1 == 0 {
            (0, 0, 0.0)
        } else if idx1 >= keys.len() {
            (keys.len() - 1, keys.len() - 1, 0.0)
        } else {
            let k0 = keys[idx1 - 1];
            let k1 = keys[idx1];
            let a = if is_step || (k1 - k0).abs() < 1e-6 {
                0.0
            } else {
                ((t - k0) / (k1 - k0)).clamp(0.0, 1.0)
            };
            (idx1 - 1, idx1, a)
        };
        let stride = if is_cubic { 3 } else { 1 };
        let off = if is_cubic { 1 } else { 0 };
        let entry = out.entry(node_idx).or_insert((None, None, None));
        match outputs {
            gltf::animation::util::ReadOutputs::Translations(it) => {
                let vals: Vec<[f32; 3]> = it.collect();
                if let (Some(&a), Some(&b)) =
                    (vals.get(i0 * stride + off), vals.get(i1 * stride + off))
                {
                    entry.0 = Some(Vec3::from_array(a).lerp(Vec3::from_array(b), alpha));
                }
            }
            gltf::animation::util::ReadOutputs::Rotations(it) => {
                let vals: Vec<[f32; 4]> = it.into_f32().collect();
                if let (Some(&a), Some(&b)) =
                    (vals.get(i0 * stride + off), vals.get(i1 * stride + off))
                {
                    let qa = Quat::from_xyzw(a[0], a[1], a[2], a[3]).normalize();
                    let qb = Quat::from_xyzw(b[0], b[1], b[2], b[3]).normalize();
                    entry.1 = Some(qa.slerp(qb, alpha));
                }
            }
            gltf::animation::util::ReadOutputs::Scales(it) => {
                let vals: Vec<[f32; 3]> = it.collect();
                if let (Some(&a), Some(&b)) =
                    (vals.get(i0 * stride + off), vals.get(i1 * stride + off))
                {
                    entry.2 = Some(Vec3::from_array(a).lerp(Vec3::from_array(b), alpha));
                }
            }
            gltf::animation::util::ReadOutputs::MorphTargetWeights(_) => {}
        }
    }
    out
}

struct GlbBuildState {
    triangles: Vec<MeshTriangle>,
    visited_nodes: Vec<bool>,
    image_avg_cache: HashMap<usize, Option<[f32; 3]>>,
    image_tex_cache: HashMap<usize, Option<Arc<DecodedPng>>>,
    anim_trs: HashMap<usize, AnimTrsOverride>,
    node_count: usize,
    primitive_count: usize,
    vertex_count: usize,
    processed_triangles: usize,
    has_normals: bool,
    generated_flat_normals: bool,
}

pub(crate) fn parse_glb_file(canon_path: &Path, display_path: &str) -> Result<ParsedGlb> {
    parse_glb_file_impl(canon_path, display_path, None, None)
}

pub(crate) fn parse_glb_file_at_time(
    canon_path: &Path,
    display_path: &str,
    anim_name: Option<&str>,
    time_sec: f64,
) -> Result<ParsedGlb> {
    parse_glb_file_impl(canon_path, display_path, anim_name, Some(time_sec))
}

fn parse_glb_file_impl(
    canon_path: &Path,
    display_path: &str,
    anim_name: Option<&str>,
    time_sec: Option<f64>,
) -> Result<ParsedGlb> {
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

    let anim_trs = match time_sec {
        Some(t) => eval_animation_trs(doc, anim_name, t, &get_buffer),
        None => HashMap::new(),
    };

    let mut state = GlbBuildState {
        triangles: Vec::new(),
        visited_nodes: vec![false; doc.nodes().len()],
        image_avg_cache: HashMap::new(),
        image_tex_cache: HashMap::new(),
        anim_trs,
        node_count: 0,
        primitive_count: 0,
        vertex_count: 0,
        processed_triangles: 0,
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
    let animations: Vec<String> = doc
        .animations()
        .map(|a| {
            a.name()
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("anim_{}", a.index()))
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
        animation_count: animations.len(),
        animations,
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
    let idx = node.index();
    if let Some(visited) = state.visited_nodes.get_mut(idx) {
        if *visited {
            bail!(
                "{display_path}: glTF node {idx} referenced multiple times (cyclic or DAG hierarchy is disallowed by glTF 2.0)"
            );
        }
        *visited = true;
    }
    state.node_count += 1;
    if state.node_count > MAX_GLTF_NODE_VISITS {
        bail!(
            "{display_path}: glTF node visit count exceeds MAX_GLTF_NODE_VISITS ({MAX_GLTF_NODE_VISITS})"
        );
    }
    let local = if let Some(&(ot, or, os)) = state.anim_trs.get(&node.index()) {
        let (rt, rr, rs) = node.transform().decomposed();
        let t = ot.unwrap_or_else(|| Vec3::from_array(rt));
        let r = or.unwrap_or_else(|| Quat::from_xyzw(rr[0], rr[1], rr[2], rr[3]));
        let s = os.unwrap_or_else(|| Vec3::from_array(rs));
        Mat4::from_scale_rotation_translation(s, r, t)
    } else {
        Mat4::from_cols_array_2d(&node.transform().matrix())
    };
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
    texcoords: Option<Vec<[f32; 2]>>,
    base_tex: Option<Arc<DecodedPng>>,
    base_factor_rgb: [f32; 3],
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
    mode: PrimMode,
    display_path: &str,
    get_buffer: &dyn Fn(usize) -> Option<&'s [u8]>,
    state: &mut GlbBuildState,
) -> Result<Option<PrimAttributes>> {
    // Reject oversized index buffers in O(1) before decoding/collecting indices.
    let index_count = prim.indices().map(|a| a.count());
    let reader = prim.reader(|b| get_buffer(b.index()));
    let Some(pos_iter) = reader.read_positions() else {
        return Ok(None);
    };
    let pos_count_hint = pos_iter.len();
    let est_index_count = index_count.unwrap_or(pos_count_hint);
    let max_indices = MAX_GLB_TRIANGLES.saturating_mul(3);
    if est_index_count > max_indices {
        bail!(
            "{display_path}: primitive index count ({est_index_count}) exceeds MAX_GLB_TRIANGLES * 3 ({max_indices})"
        );
    }
    let est_tris = match mode {
        PrimMode::Triangles => est_index_count / 3,
        PrimMode::TriangleStrip | PrimMode::TriangleFan => est_index_count.saturating_sub(2),
        _ => 0,
    };
    if state.processed_triangles.saturating_add(est_tris) > MAX_GLB_TRIANGLES {
        bail!(
            "{display_path}: primitive triangle count exceeds MAX_GLB_TRIANGLES ({MAX_GLB_TRIANGLES})"
        );
    }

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
    let texcoords: Option<Vec<[f32; 2]>> = reader.read_tex_coords(0).and_then(|tc| {
        let ts: Vec<[f32; 2]> = tc.into_f32().collect();
        (ts.len() == positions.len()).then_some(ts)
    });

    let mat = prim.material();
    let has_mat = mat.index().is_some();
    let pbr = mat.pbr_metallic_roughness();
    let base_factor = pbr.base_color_factor();
    let base_factor_rgb = [base_factor[0], base_factor[1], base_factor[2]];
    let mut base_linear = base_factor_rgb;
    let is_white_factor = base_factor[0] > 0.99 && base_factor[1] > 0.99 && base_factor[2] > 0.99;
    let base_tex = if let (Some(_), Some(tex_info)) = (&texcoords, pbr.base_color_texture()) {
        image_decoded_png(
            &tex_info.texture().source(),
            get_buffer,
            &mut state.image_tex_cache,
        )
    } else {
        None
    };
    let mut used_tex_avg = false;
    if base_tex.is_none()
        && is_white_factor
        && let Some(tex_info) = pbr.base_color_texture()
        && let Some(avg) = image_linear_avg(
            &tex_info.texture().source(),
            get_buffer,
            &mut state.image_avg_cache,
        )
    {
        base_linear = [
            base_linear[0] * avg[0],
            base_linear[1] * avg[1],
            base_linear[2] * avg[2],
        ];
        used_tex_avg = true;
    }

    let emissive = mat.emissive_factor();
    let max_emissive = emissive[0].max(emissive[1]).max(emissive[2]);
    let prim_color = if max_emissive > 0.5 {
        base_linear = emissive;
        ink(pack_linear_rgb(emissive))
    } else if !has_mat && !used_tex_avg && base_tex.is_none() && vert_colors.is_none() {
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
        texcoords,
        base_tex,
        base_factor_rgb,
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
    processed_triangles: &mut usize,
    triangles: &mut Vec<MeshTriangle>,
) -> Result<()> {
    *processed_triangles = processed_triangles.saturating_add(1);
    if *processed_triangles > MAX_GLB_TRIANGLES {
        bail!(
            "{}: triangle count exceeds MAX_GLB_TRIANGLES ({MAX_GLB_TRIANGLES})",
            ctx.display_path
        );
    }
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
    let tri_color = if let (Some(tex), Some(uvs)) = (&attrs.base_tex, &attrs.texcoords) {
        let u = (uvs[i0 as usize][0] + uvs[i1 as usize][0] + uvs[i2 as usize][0]) / 3.0;
        let v = (uvs[i0 as usize][1] + uvs[i1 as usize][1] + uvs[i2 as usize][1]) / 3.0;
        let tc = tex.sample_repeat(u, v);
        let mut lin = [
            tc[0] * attrs.base_factor_rgb[0],
            tc[1] * attrs.base_factor_rgb[1],
            tc[2] * attrs.base_factor_rgb[2],
        ];
        if let Some(ref vc) = attrs.vert_colors {
            let c0 = vc[i0 as usize];
            let c1 = vc[i1 as usize];
            let c2 = vc[i2 as usize];
            lin[0] *= (c0[0] + c1[0] + c2[0]) / 3.0;
            lin[1] *= (c0[1] + c1[1] + c2[1]) / 3.0;
            lin[2] *= (c0[2] + c1[2] + c2[2]) / 3.0;
        }
        let packed = pack_linear_rgb(lin);
        if attrs.prim_color >= ink(0) {
            ink(packed)
        } else {
            packed
        }
    } else if let Some(ref vc) = attrs.vert_colors {
        let c0 = vc[i0 as usize];
        let c1 = vc[i1 as usize];
        let c2 = vc[i2 as usize];
        let avg = [
            (c0[0] + c1[0] + c2[0]) / 3.0 * attrs.base_linear[0],
            (c0[1] + c1[1] + c2[1]) / 3.0 * attrs.base_linear[1],
            (c0[2] + c1[2] + c2[2]) / 3.0 * attrs.base_linear[2],
        ];
        let packed = pack_linear_rgb(avg);
        if attrs.prim_color >= ink(0) {
            ink(packed)
        } else {
            packed
        }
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
    processed_triangles: &mut usize,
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
                emit_triangle(
                    ctx,
                    chunk[0],
                    chunk[1],
                    chunk[2],
                    processed_triangles,
                    triangles,
                )?;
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
                    emit_triangle(ctx, a, b, c, processed_triangles, triangles)?;
                }
            }
        }
        PrimMode::TriangleFan if indices.len() >= 3 => {
            let center = indices[0];
            for i in 1..indices.len() - 1 {
                emit_triangle(
                    ctx,
                    center,
                    indices[i],
                    indices[i + 1],
                    processed_triangles,
                    triangles,
                )?;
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
    let normal_mat = normal_matrix(Mat3::from_mat4(world));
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

        let Some(attrs) = read_prim_attributes(&prim, mode, display_path, get_buffer, state)?
        else {
            continue;
        };
        let ctx = TriEmitContext {
            attrs: &attrs,
            world,
            normal_mat,
            flip_winding,
            display_path,
        };
        triangulate_primitive(
            mode,
            &ctx,
            &mut state.processed_triangles,
            &mut state.triangles,
        )?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "glb_tests.rs"]
mod tests;
