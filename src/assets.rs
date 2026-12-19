use anyhow::{Context, Result, anyhow, bail};
use glam::{Mat3, Mat4, Vec3};
use gltf::buffer::Source as BufferSource;
use gltf::mesh::Mode as PrimMode;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, RwLock, RwLockReadGuard};

use crate::scene::{
    MESH_TRI_SMOOTH_NORMAL, MeshId, MeshTriangle, cofactor_mat3, encode_oct_normal,
};

pub const MAX_GLB_FILE_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_GLB_VERTICES: usize = 500_000;
pub const MAX_GLB_TRIANGLES: usize = 500_000;
pub const MAX_RETAINED_TRIANGLES: usize = 1_500_000;
pub const MAX_GLTF_NODE_DEPTH: usize = 64;
const MAX_TELEMETRY_POINTS: usize = 256;
const DEFAULT_GLB_COLOR_HEX: u32 = 0x00d4_d8dc;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum PrimitiveKey {
    Box,
    Sphere(u8),
    Cylinder(u8),
    Cone(u8),
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum ModelAnchor {
    #[default]
    BottomCenter,
    Center,
    TopCenter,
    Origin,
}

impl ModelAnchor {
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "bottom_center" => Ok(Self::BottomCenter),
            "center" => Ok(Self::Center),
            "top_center" => Ok(Self::TopCenter),
            "origin" => Ok(Self::Origin),
            other => bail!(
                "invalid model anchor {other:?}; expected \"bottom_center\", \"center\", \"top_center\", or \"origin\""
            ),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ModelOpts {
    pub height: Option<f32>,
    pub width: Option<f32>,
    pub depth: Option<f32>,
    pub scale: Vec3,
    pub anchor: ModelAnchor,
    pub rot: Mat3,
    pub group: Option<u32>,
    pub tint: Option<u32>,
    pub color: Option<u32>,
    pub shadows: Option<bool>,
}

impl Default for ModelOpts {
    fn default() -> Self {
        Self {
            height: None,
            width: None,
            depth: None,
            scale: Vec3::ONE,
            anchor: ModelAnchor::BottomCenter,
            rot: Mat3::IDENTITY,
            group: None,
            tint: None,
            color: None,
            shadows: None,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct GlbMeta {
    pub path: String,
    pub file_size_bytes: u64,
    pub mesh_count: usize,
    pub node_count: usize,
    pub primitive_count: usize,
    pub material_count: usize,
    pub vertex_count: usize,
    pub triangle_count: usize,
    pub has_normals: bool,
    pub generated_flat_normals: bool,
    pub aabb_min: [f32; 3],
    pub aabb_max: [f32; 3],
    pub dimensions: [f32; 3],
    pub center: [f32; 3],
    pub mesh_names: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct RetainedMesh {
    pub id: MeshId,
    pub tri_offset: u32,
    pub tri_count: u32,
    pub aabb_min: Vec3,
    pub aabb_max: Vec3,
    pub telemetry_points: Vec<Vec3>,
    pub meta: Option<GlbMeta>,
}

pub struct RegistryInner {
    pub meshes: Vec<Arc<RetainedMesh>>,
    pub all_triangles: Vec<MeshTriangle>,
    by_primitive: HashMap<PrimitiveKey, MeshId>,
    by_path: HashMap<PathBuf, MeshId>,
    rel_path_cache: HashMap<String, MeshId>,
    loaded_model_paths: Vec<String>,
}

pub struct AssetRegistry {
    scene_root: PathBuf,
    assets_root: Option<PathBuf>,
    inner: RwLock<RegistryInner>,
}

impl AssetRegistry {
    pub fn new(scene_root: PathBuf, assets_root: Option<PathBuf>) -> Self {
        let canon_scene = std::fs::canonicalize(&scene_root).unwrap_or(scene_root);
        let canon_assets = assets_root.map(|p| std::fs::canonicalize(&p).unwrap_or(p));
        Self {
            scene_root: canon_scene,
            assets_root: canon_assets,
            inner: RwLock::new(RegistryInner {
                meshes: Vec::new(),
                all_triangles: Vec::new(),
                by_primitive: HashMap::new(),
                by_path: HashMap::new(),
                rel_path_cache: HashMap::new(),
                loaded_model_paths: Vec::new(),
            }),
        }
    }

    pub fn for_inspect() -> Self {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        Self::new(cwd, None)
    }

    pub fn read(&self) -> RwLockReadGuard<'_, RegistryInner> {
        self.inner.read().unwrap_or_else(|e| e.into_inner())
    }

    pub fn retained_summary(&self) -> (usize, Vec<String>) {
        let inner = self.read();
        let mut paths = inner.loaded_model_paths.clone();
        paths.sort();
        (inner.meshes.len(), paths)
    }

    pub fn get_or_create_primitive(&self, key: PrimitiveKey) -> Result<Arc<RetainedMesh>> {
        {
            let inner = self.read();
            if let Some(&id) = inner.by_primitive.get(&key) {
                return Ok(Arc::clone(&inner.meshes[id.0 as usize]));
            }
        }
        let (tris, aabb_min, aabb_max) = build_primitive_mesh(key);
        let telemetry_points = build_telemetry_points(&tris, aabb_min, aabb_max);
        let mut inner = self.inner.write().unwrap_or_else(|e| e.into_inner());
        if let Some(&id) = inner.by_primitive.get(&key) {
            return Ok(Arc::clone(&inner.meshes[id.0 as usize]));
        }
        let mesh =
            register_mesh_locked(&mut inner, tris, aabb_min, aabb_max, telemetry_points, None)?;
        inner.by_primitive.insert(key, mesh.id);
        Ok(mesh)
    }

    pub fn get_or_load_glb(&self, rel_path: &str) -> Result<Arc<RetainedMesh>> {
        {
            let inner = self.read();
            if let Some(&id) = inner.rel_path_cache.get(rel_path) {
                return Ok(Arc::clone(&inner.meshes[id.0 as usize]));
            }
        }
        let canon = self.resolve_sandboxed_glb_path(rel_path)?;
        {
            let inner = self.read();
            if let Some(&id) = inner.by_path.get(&canon) {
                drop(inner);
                let mut w = self.inner.write().unwrap_or_else(|e| e.into_inner());
                w.rel_path_cache.insert(rel_path.to_string(), id);
                return Ok(Arc::clone(&w.meshes[id.0 as usize]));
            }
        }

        let parsed = parse_glb_file(&canon, rel_path)?;
        let mut inner = self.inner.write().unwrap_or_else(|e| e.into_inner());
        if let Some(&id) = inner.by_path.get(&canon) {
            inner.rel_path_cache.insert(rel_path.to_string(), id);
            return Ok(Arc::clone(&inner.meshes[id.0 as usize]));
        }
        let mesh = register_mesh_locked(
            &mut inner,
            parsed.triangles,
            parsed.aabb_min,
            parsed.aabb_max,
            parsed.telemetry_points,
            Some(parsed.meta),
        )?;
        inner.by_path.insert(canon, mesh.id);
        inner.rel_path_cache.insert(rel_path.to_string(), mesh.id);
        inner.loaded_model_paths.push(rel_path.to_string());
        Ok(mesh)
    }

    pub fn load_glb_direct(&self, path: &Path) -> Result<Arc<RetainedMesh>> {
        if !path.is_file() {
            bail!("GLB file not found: {}", path.display());
        }
        let canon = std::fs::canonicalize(path)
            .with_context(|| format!("failed to resolve GLB path {}", path.display()))?;
        let display = path.display().to_string();
        let parsed = parse_glb_file(&canon, &display)?;
        let mut inner = self.inner.write().unwrap_or_else(|e| e.into_inner());
        if let Some(&id) = inner.by_path.get(&canon) {
            return Ok(Arc::clone(&inner.meshes[id.0 as usize]));
        }
        let mesh = register_mesh_locked(
            &mut inner,
            parsed.triangles,
            parsed.aabb_min,
            parsed.aabb_max,
            parsed.telemetry_points,
            Some(parsed.meta),
        )?;
        inner.by_path.insert(canon, mesh.id);
        inner.loaded_model_paths.push(display);
        Ok(mesh)
    }

    fn resolve_sandboxed_glb_path(&self, rel_path: &str) -> Result<PathBuf> {
        if rel_path.is_empty() {
            bail!("scene:model path cannot be empty");
        }
        if rel_path.chars().any(|c| c.is_control() || c == '\0') {
            bail!("scene:model path contains invalid control characters");
        }
        let has_win_drive = {
            let b = rel_path.as_bytes();
            b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
        };
        if rel_path.starts_with('/') || rel_path.starts_with('\\') || has_win_drive {
            bail!(
                "scene:model path traversal blocked: absolute path {rel_path:?} is not allowed; use a relative .glb path inside the scene directory or --assets-dir"
            );
        }
        let rel = Path::new(rel_path);
        if rel.is_absolute() {
            bail!("scene:model path traversal blocked: absolute path {rel_path:?} is not allowed");
        }
        for comp in rel.components() {
            match comp {
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    bail!(
                        "scene:model path traversal blocked: {rel_path:?} must stay inside the scene directory or --assets-dir"
                    );
                }
                Component::CurDir | Component::Normal(_) => {}
            }
        }
        let is_glb = rel
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("glb"));
        if !is_glb {
            bail!("scene:model only supports binary `.glb` files (got {rel_path:?})");
        }

        let mut roots: Vec<&Path> = vec![&self.scene_root];
        if let Some(ref extra) = self.assets_root
            && extra != &self.scene_root
        {
            roots.push(extra);
        }

        for root in &roots {
            let candidate = root.join(rel);
            if std::fs::symlink_metadata(&candidate).is_err() {
                continue;
            }
            let canon = std::fs::canonicalize(&candidate).with_context(|| {
                format!(
                    "scene:model failed to resolve {rel_path:?} under {} (broken symlink?)",
                    root.display()
                )
            })?;
            if !canon.starts_with(root) {
                bail!(
                    "scene:model path traversal blocked: {rel_path:?} resolves outside allowed directory {}",
                    root.display()
                );
            }
            if !canon.is_file() {
                bail!("scene:model target is not a regular file: {rel_path:?}");
            }
            return Ok(canon);
        }

        let searched: Vec<String> = roots.iter().map(|p| p.display().to_string()).collect();
        let hint = if self.assets_root.is_none() {
            " (pass --assets-dir <dir> to allow a separate asset root)"
        } else {
            ""
        };
        bail!(
            "scene:model could not find {rel_path:?} inside [{}]{hint}",
            searched.join(", ")
        );
    }
}

fn register_mesh_locked(
    inner: &mut RegistryInner,
    tris: Vec<MeshTriangle>,
    aabb_min: Vec3,
    aabb_max: Vec3,
    telemetry_points: Vec<Vec3>,
    meta: Option<GlbMeta>,
) -> Result<Arc<RetainedMesh>> {
    let next_total = inner.all_triangles.len().saturating_add(tris.len());
    if next_total > MAX_RETAINED_TRIANGLES {
        bail!(
            "retained mesh triangle limit exceeded ({next_total} > MAX_RETAINED_TRIANGLES={MAX_RETAINED_TRIANGLES})"
        );
    }
    let id = MeshId(inner.meshes.len() as u32);
    let tri_offset = inner.all_triangles.len() as u32;
    let tri_count = tris.len() as u32;
    inner.all_triangles.extend(tris);
    let mesh = Arc::new(RetainedMesh {
        id,
        tri_offset,
        tri_count,
        aabb_min,
        aabb_max,
        telemetry_points,
        meta,
    });
    inner.meshes.push(Arc::clone(&mesh));
    Ok(mesh)
}

fn push_flat_tri(out: &mut Vec<MeshTriangle>, a: Vec3, b: Vec3, c: Vec3, color: u32) {
    let n = (b - a).cross(c - a);
    let len = n.length();
    if len < 1e-12 {
        return;
    }
    let packed = encode_oct_normal(n / len);
    out.push(MeshTriangle {
        a: a.to_array(),
        color,
        b: b.to_array(),
        na: packed,
        c: c.to_array(),
        nb: packed,
        nc: packed,
        flags: 0,
        _pad: [0; 2],
    });
}

fn push_flat_quad(out: &mut Vec<MeshTriangle>, a: Vec3, b: Vec3, c: Vec3, d: Vec3, color: u32) {
    push_flat_tri(out, a, b, c, color);
    push_flat_tri(out, a, c, d, color);
}

fn build_primitive_mesh(key: PrimitiveKey) -> (Vec<MeshTriangle>, Vec3, Vec3) {
    let white = 0x00ff_ffff_u32;
    let mut tris = Vec::new();
    match key {
        PrimitiveKey::Box => {
            let mut pts = [Vec3::ZERO; 8];
            for (i, pt) in pts.iter_mut().enumerate() {
                *pt = Vec3::new(
                    if (i & 1) != 0 { 0.5 } else { -0.5 },
                    if (i & 2) != 0 { 0.5 } else { -0.5 },
                    if (i & 4) != 0 { 0.5 } else { -0.5 },
                );
            }
            const FACES: [[usize; 4]; 6] = [
                [0, 1, 3, 2],
                [4, 6, 7, 5],
                [0, 4, 5, 1],
                [2, 3, 7, 6],
                [0, 2, 6, 4],
                [1, 5, 7, 3],
            ];
            tris.reserve(12);
            for f in FACES {
                push_flat_quad(&mut tris, pts[f[0]], pts[f[1]], pts[f[2]], pts[f[3]], white);
            }
        }
        PrimitiveKey::Sphere(segments) => {
            let n = (segments as usize).clamp(4, 32);
            let lat_steps = n / 2;
            let mut ring = [Vec3::ZERO; 33];
            for j in 0..=lat_steps {
                let a = std::f32::consts::PI * (j as f32 / lat_steps as f32 - 0.5);
                let (sa, ca) = a.sin_cos();
                let mut prev = Vec3::ZERO;
                let mut last = Vec3::ZERO;
                for (i, slot) in ring.iter_mut().enumerate().take(n + 1) {
                    let b = std::f32::consts::TAU * (i as f32 / n as f32);
                    let (sb, cb) = b.sin_cos();
                    let v = Vec3::new(ca * sb, sa, ca * cb);
                    if i > 0 && j > 0 {
                        if j > 1 {
                            push_flat_tri(&mut tris, prev, *slot, v, white);
                        }
                        if j < lat_steps {
                            push_flat_tri(&mut tris, prev, v, last, white);
                        }
                    }
                    prev = *slot;
                    last = v;
                    *slot = v;
                }
            }
        }
        PrimitiveKey::Cylinder(segments) => {
            let n = (segments as usize).clamp(3, 48);
            let a = Vec3::new(0.0, -0.5, 0.0);
            let b = Vec3::new(0.0, 0.5, 0.0);
            // Match original `tube()` axis basis for +Y: v = Z, w = X.
            let mut prev = Vec3::Z;
            for i in 1..=n {
                let th = std::f32::consts::TAU * (i as f32 / n as f32);
                let q = Vec3::new(th.sin(), 0.0, th.cos());
                push_flat_quad(&mut tris, a + prev, b + prev, b + q, a + q, white);
                push_flat_tri(&mut tris, a, a + prev, a + q, white);
                push_flat_tri(&mut tris, b, b + q, b + prev, white);
                prev = q;
            }
        }
        PrimitiveKey::Cone(segments) => {
            let n = (segments as usize).clamp(3, 48);
            let a = Vec3::new(0.0, -0.5, 0.0);
            let b = Vec3::new(0.0, 0.5, 0.0);
            let mut prev = Vec3::Z;
            for i in 1..=n {
                let th = std::f32::consts::TAU * (i as f32 / n as f32);
                let q = Vec3::new(th.sin(), 0.0, th.cos());
                push_flat_tri(&mut tris, a + prev, b, a + q, white);
                push_flat_tri(&mut tris, a, a + prev, a + q, white);
                prev = q;
            }
        }
    }
    let (aabb_min, aabb_max) = compute_aabb(&tris);
    (tris, aabb_min, aabb_max)
}

fn compute_aabb(tris: &[MeshTriangle]) -> (Vec3, Vec3) {
    let mut min_v = Vec3::splat(f32::INFINITY);
    let mut max_v = Vec3::splat(f32::NEG_INFINITY);
    for tri in tris {
        for p in [tri.a, tri.b, tri.c] {
            let v = Vec3::from_array(p);
            min_v = min_v.min(v);
            max_v = max_v.max(v);
        }
    }
    if !min_v.is_finite() || !max_v.is_finite() {
        (Vec3::ZERO, Vec3::ZERO)
    } else {
        (min_v, max_v)
    }
}

fn build_telemetry_points(tris: &[MeshTriangle], aabb_min: Vec3, aabb_max: Vec3) -> Vec<Vec3> {
    if tris.len() * 3 <= MAX_TELEMETRY_POINTS {
        let mut pts = Vec::with_capacity(tris.len() * 3);
        let mut seen: HashSet<[u32; 3]> = HashSet::new();
        for tri in tris {
            for p in [tri.a, tri.b, tri.c] {
                let key = [p[0].to_bits(), p[1].to_bits(), p[2].to_bits()];
                if seen.insert(key) {
                    pts.push(Vec3::from_array(p));
                }
            }
        }
        return pts;
    }

    let c = (aabb_min + aabb_max) * 0.5;
    let mut pts = Vec::with_capacity(MAX_TELEMETRY_POINTS);
    // 8 AABB corners.
    for x in [aabb_min.x, aabb_max.x] {
        for y in [aabb_min.y, aabb_max.y] {
            for z in [aabb_min.z, aabb_max.z] {
                pts.push(Vec3::new(x, y, z));
            }
        }
    }
    // 6 face centers.
    pts.push(Vec3::new(aabb_min.x, c.y, c.z));
    pts.push(Vec3::new(aabb_max.x, c.y, c.z));
    pts.push(Vec3::new(c.x, aabb_min.y, c.z));
    pts.push(Vec3::new(c.x, aabb_max.y, c.z));
    pts.push(Vec3::new(c.x, c.y, aabb_min.z));
    pts.push(Vec3::new(c.x, c.y, aabb_max.z));

    let remaining = MAX_TELEMETRY_POINTS.saturating_sub(pts.len());
    if remaining > 0 && !tris.is_empty() {
        let step = (tris.len() / remaining).max(1);
        for tri in tris.iter().step_by(step).take(remaining) {
            pts.push(Vec3::from_array(tri.a));
        }
    }
    pts
}

struct ParsedGlb {
    triangles: Vec<MeshTriangle>,
    aabb_min: Vec3,
    aabb_max: Vec3,
    telemetry_points: Vec<Vec3>,
    meta: GlbMeta,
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

fn parse_glb_file(canon_path: &Path, display_path: &str) -> Result<ParsedGlb> {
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

        let reader = prim.reader(|b| get_buffer(b.index()));
        let Some(pos_iter) = reader.read_positions() else {
            continue;
        };
        let mut positions: Vec<Vec3> = Vec::new();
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
            continue;
        }
        state.vertex_count += positions.len();

        let normals: Option<Vec<Vec3>> = reader.read_normals().and_then(|iter| {
            let mut ns = Vec::with_capacity(positions.len());
            for n in iter {
                let v = Vec3::from_array(n);
                if !v.is_finite() {
                    ns.push(Vec3::Y);
                } else {
                    ns.push(v);
                }
            }
            if ns.len() == positions.len() {
                Some(ns)
            } else {
                None
            }
        });
        let has_prim_normals = normals.is_some();
        if has_prim_normals {
            state.has_normals = true;
        } else {
            state.generated_flat_normals = true;
        }

        let vert_colors: Option<Vec<[f32; 3]>> = reader.read_colors(0).and_then(|c| {
            let cs: Vec<[f32; 3]> = c.into_rgb_f32().collect();
            if cs.len() == positions.len() {
                Some(cs)
            } else {
                None
            }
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

        let mut emit_tri = |i0: u32, mut i1: u32, mut i2: u32| -> Result<()> {
            if flip_winding {
                std::mem::swap(&mut i1, &mut i2);
            }
            let (Some(&p0), Some(&p1), Some(&p2)) = (
                positions.get(i0 as usize),
                positions.get(i1 as usize),
                positions.get(i2 as usize),
            ) else {
                return Ok(());
            };
            let wa = world.transform_point3(p0);
            let wb = world.transform_point3(p1);
            let wc = world.transform_point3(p2);
            let raw_n = (wb - wa).cross(wc - wa);
            let n_len = raw_n.length();
            if !n_len.is_finite() || n_len < 1e-12 {
                return Ok(());
            }
            if state.triangles.len() >= MAX_GLB_TRIANGLES {
                bail!(
                    "{display_path}: triangle count exceeds MAX_GLB_TRIANGLES ({MAX_GLB_TRIANGLES})"
                );
            }
            let tri_color = if let Some(ref vc) = vert_colors {
                let c0 = vc[i0 as usize];
                let c1 = vc[i1 as usize];
                let c2 = vc[i2 as usize];
                let avg = [
                    (c0[0] + c1[0] + c2[0]) / 3.0 * base_linear[0],
                    (c0[1] + c1[1] + c2[1]) / 3.0 * base_linear[1],
                    (c0[2] + c1[2] + c2[2]) / 3.0 * base_linear[2],
                ];
                pack_linear_rgb(avg)
            } else {
                prim_color
            };

            let (na, nb, nc, flags) = if let Some(ref ns) = normals {
                let fallback = raw_n / n_len;
                let tx = |v: Vec3| {
                    let t = normal_mat * v;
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

            state.triangles.push(MeshTriangle {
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
        };

        match mode {
            PrimMode::Triangles => {
                for chunk in indices.as_chunks::<3>().0 {
                    emit_tri(chunk[0], chunk[1], chunk[2])?;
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
                        emit_tri(a, b, c)?;
                    }
                }
            }
            PrimMode::TriangleFan if indices.len() >= 3 => {
                let center = indices[0];
                for i in 1..indices.len() - 1 {
                    emit_tri(center, indices[i], indices[i + 1])?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{decode_oct_normal, encode_oct_normal};
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(tag: &str) -> PathBuf {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "mg-render-assets-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn build_glb(json_val: serde_json::Value, mut bin: Vec<u8>) -> Vec<u8> {
        let mut json_bytes = serde_json::to_vec(&json_val).unwrap();
        while !json_bytes.len().is_multiple_of(4) {
            json_bytes.push(b' ');
        }
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        let has_bin = !bin.is_empty();
        let total_len = 12 + 8 + json_bytes.len() + if has_bin { 8 + bin.len() } else { 0 };
        let mut out = Vec::with_capacity(total_len);
        out.extend_from_slice(&0x4654_6c67_u32.to_le_bytes()); // "glTF"
        out.extend_from_slice(&2_u32.to_le_bytes());
        out.extend_from_slice(&(total_len as u32).to_le_bytes());
        out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&0x4e4f_534a_u32.to_le_bytes()); // "JSON"
        out.extend_from_slice(&json_bytes);
        if has_bin {
            out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
            out.extend_from_slice(&0x004e_4942_u32.to_le_bytes()); // "BIN\0"
            out.extend_from_slice(&bin);
        }
        out
    }

    fn push_f32s(bin: &mut Vec<u8>, vals: &[[f32; 3]]) -> (usize, usize, [f32; 3], [f32; 3]) {
        let offset = bin.len();
        let mut min_v = [f32::INFINITY; 3];
        let mut max_v = [f32::NEG_INFINITY; 3];
        for v in vals {
            for k in 0..3 {
                min_v[k] = min_v[k].min(v[k]);
                max_v[k] = max_v[k].max(v[k]);
                bin.extend_from_slice(&v[k].to_le_bytes());
            }
        }
        (offset, bin.len() - offset, min_v, max_v)
    }

    fn push_u16s(bin: &mut Vec<u8>, vals: &[u16]) -> (usize, usize) {
        let offset = bin.len();
        for v in vals {
            bin.extend_from_slice(&v.to_le_bytes());
        }
        let byte_len = bin.len() - offset;
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        (offset, byte_len)
    }

    #[test]
    fn oct_normal_roundtrip_accurate() {
        let mut max_err_deg = 0.0_f32;
        for iz in -10..=10 {
            for iy in -10..=10 {
                for ix in -10..=10 {
                    if ix == 0 && iy == 0 && iz == 0 {
                        continue;
                    }
                    let n = Vec3::new(ix as f32, iy as f32, iz as f32).normalize();
                    let d = decode_oct_normal(encode_oct_normal(n));
                    let nf = glam::DVec3::new(n.x as f64, n.y as f64, n.z as f64).normalize();
                    let df = glam::DVec3::new(d.x as f64, d.y as f64, d.z as f64).normalize();
                    let deg = nf.cross(df).length().atan2(nf.dot(df)).to_degrees() as f32;
                    max_err_deg = max_err_deg.max(deg);
                }
            }
        }
        assert!(
            max_err_deg < 0.01,
            "oct normal max error too high: {max_err_deg:.5} deg"
        );
    }

    #[test]
    fn loads_smooth_indexed_glb_and_missing_normals_flat() {
        let dir = temp_dir("smooth-flat");

        // Smooth indexed triangle with explicit normals.
        let mut bin = Vec::new();
        let pos = [
            [0.0, 0.0, 0.0],
            [2.0, 0.0, 0.0],
            [0.0, 3.0, 0.0],
            [2.0, 3.0, 0.0],
        ];
        let norms = [
            [0.0, 0.0, 1.0],
            [0.3, 0.0, 0.954],
            [-0.3, 0.0, 0.954],
            [0.0, 0.3, 0.954],
        ];
        let idx = [0u16, 1, 2, 1, 3, 2];
        let (po, pl, pmin, pmax) = push_f32s(&mut bin, &pos);
        let (no, nl, _, _) = push_f32s(&mut bin, &norms);
        let (io, il) = push_u16s(&mut bin, &idx);
        let glb = build_glb(
            serde_json::json!({
                "asset": { "version": "2.0" },
                "buffers": [{ "byteLength": bin.len() }],
                "bufferViews": [
                    { "buffer": 0, "byteOffset": po, "byteLength": pl },
                    { "buffer": 0, "byteOffset": no, "byteLength": nl },
                    { "buffer": 0, "byteOffset": io, "byteLength": il }
                ],
                "accessors": [
                    { "bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3", "min": pmin, "max": pmax },
                    { "bufferView": 1, "componentType": 5126, "count": 4, "type": "VEC3" },
                    { "bufferView": 2, "componentType": 5123, "count": 6, "type": "SCALAR" }
                ],
                "meshes": [{
                    "name": "Quad",
                    "primitives": [{ "attributes": { "POSITION": 0, "NORMAL": 1 }, "indices": 2 }]
                }],
                "nodes": [{ "mesh": 0 }],
                "scenes": [{ "nodes": [0] }],
                "scene": 0
            }),
            bin,
        );
        std::fs::write(dir.join("smooth.glb"), glb).unwrap();

        // Missing normals -> flat generated.
        let mut bin2 = Vec::new();
        let pos2 = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
        let (po2, pl2, pmin2, pmax2) = push_f32s(&mut bin2, &pos2);
        let flat_glb = build_glb(
            serde_json::json!({
                "asset": { "version": "2.0" },
                "buffers": [{ "byteLength": bin2.len() }],
                "bufferViews": [{ "buffer": 0, "byteOffset": po2, "byteLength": pl2 }],
                "accessors": [{ "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": pmin2, "max": pmax2 }],
                "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 } }] }],
                "nodes": [{ "mesh": 0 }],
                "scenes": [{ "nodes": [0] }],
                "scene": 0
            }),
            bin2,
        );
        std::fs::write(dir.join("flat.glb"), flat_glb).unwrap();

        let reg = AssetRegistry::new(dir.clone(), None);
        let m_smooth = reg.get_or_load_glb("smooth.glb").unwrap();
        let meta_s = m_smooth.meta.as_ref().unwrap();
        assert_eq!(meta_s.triangle_count, 2);
        assert!(meta_s.has_normals && !meta_s.generated_flat_normals);
        assert_eq!(meta_s.mesh_names, vec!["Quad"]);
        {
            let inner = reg.read();
            let t0 = inner.all_triangles[m_smooth.tri_offset as usize];
            assert_eq!(t0.flags & MESH_TRI_SMOOTH_NORMAL, MESH_TRI_SMOOTH_NORMAL);
        }

        let m_flat = reg.get_or_load_glb("flat.glb").unwrap();
        let meta_f = m_flat.meta.as_ref().unwrap();
        assert_eq!(meta_f.triangle_count, 1);
        assert!(!meta_f.has_normals && meta_f.generated_flat_normals);
        {
            let inner = reg.read();
            let t0 = inner.all_triangles[m_flat.tri_offset as usize];
            assert_eq!(t0.flags, 0);
            assert_eq!(t0.na, t0.nb);
            assert_eq!(t0.nb, t0.nc);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hierarchy_non_uniform_negative_scale_and_strip() {
        let dir = temp_dir("hierarchy");
        let mut bin = Vec::new();
        let strip_pos = [
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [1.0, 1.0, 0.0],
        ];
        let strip_nrm = [[0.0, 0.0, 1.0]; 4];
        let (po, pl, pmin, pmax) = push_f32s(&mut bin, &strip_pos);
        let (no, nl, _, _) = push_f32s(&mut bin, &strip_nrm);
        let glb = build_glb(
            serde_json::json!({
                "asset": { "version": "2.0" },
                "buffers": [{ "byteLength": bin.len() }],
                "bufferViews": [
                    { "buffer": 0, "byteOffset": po, "byteLength": pl },
                    { "buffer": 0, "byteOffset": no, "byteLength": nl }
                ],
                "accessors": [
                    { "bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3", "min": pmin, "max": pmax },
                    { "bufferView": 1, "componentType": 5126, "count": 4, "type": "VEC3" }
                ],
                "meshes": [{
                    "primitives": [{ "attributes": { "POSITION": 0, "NORMAL": 1 }, "mode": 5 }]
                }],
                "nodes": [
                    { "translation": [2.0, 0.0, 0.0], "children": [1] },
                    { "scale": [-2.0, 3.0, 1.0], "mesh": 0 }
                ],
                "scenes": [{ "nodes": [0] }],
                "scene": 0
            }),
            bin,
        );
        std::fs::write(dir.join("strip.glb"), glb).unwrap();

        let reg = AssetRegistry::new(dir.clone(), None);
        let m = reg.get_or_load_glb("strip.glb").unwrap();
        assert_eq!(m.tri_count, 2);
        assert!((m.aabb_min.x - 0.0).abs() < 1e-4 && (m.aabb_max.x - 2.0).abs() < 1e-4);
        assert!((m.aabb_max.y - 3.0).abs() < 1e-4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_draco_and_external_uri() {
        let dir = temp_dir("draco-uri");
        let draco_glb = build_glb(
            serde_json::json!({
                "asset": { "version": "2.0" },
                "extensionsRequired": ["KHR_draco_mesh_compression"],
                "meshes": [],
                "scenes": [{ "nodes": [] }],
                "scene": 0
            }),
            Vec::new(),
        );
        std::fs::write(dir.join("draco.glb"), draco_glb).unwrap();

        let ext_glb = build_glb(
            serde_json::json!({
                "asset": { "version": "2.0" },
                "buffers": [{ "uri": "external.bin", "byteLength": 16 }],
                "meshes": [],
                "scenes": [{ "nodes": [] }],
                "scene": 0
            }),
            Vec::new(),
        );
        std::fs::write(dir.join("ext.glb"), ext_glb).unwrap();

        let reg = AssetRegistry::new(dir.clone(), None);
        let err_draco = format!("{:#}", reg.get_or_load_glb("draco.glb").unwrap_err());
        assert!(
            err_draco.contains("KHR_draco_mesh_compression"),
            "got: {err_draco}"
        );
        let err_ext = format!("{:#}", reg.get_or_load_glb("ext.glb").unwrap_err());
        assert!(err_ext.contains("external buffer URI"), "got: {err_ext}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sandbox_blocks_traversal_and_symlink_escape() {
        let dir = temp_dir("sandbox");
        let outside = temp_dir("outside");
        let mut bin = Vec::new();
        let pos = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
        let (po, pl, pmin, pmax) = push_f32s(&mut bin, &pos);
        let glb = build_glb(
            serde_json::json!({
                "asset": { "version": "2.0" },
                "buffers": [{ "byteLength": bin.len() }],
                "bufferViews": [{ "buffer": 0, "byteOffset": po, "byteLength": pl }],
                "accessors": [{ "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": pmin, "max": pmax }],
                "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 } }] }],
                "nodes": [{ "mesh": 0 }],
                "scenes": [{ "nodes": [0] }],
                "scene": 0
            }),
            bin,
        );
        let secret = outside.join("secret.glb");
        std::fs::write(&secret, &glb).unwrap();
        std::fs::write(dir.join("note.txt"), b"nope").unwrap();

        let reg = AssetRegistry::new(dir.clone(), None);
        assert!(reg.get_or_load_glb("../secret.glb").is_err());
        assert!(reg.get_or_load_glb(&secret.display().to_string()).is_err());
        assert!(reg.get_or_load_glb("note.txt").is_err());
        assert!(reg.get_or_load_glb("C:\\temp\\a.glb").is_err());

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&secret, dir.join("escape.glb")).unwrap();
            let err = format!("{:#}", reg.get_or_load_glb("escape.glb").unwrap_err());
            assert!(err.contains("traversal"), "got: {err}");
        }

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn model_height_and_anchor_math() {
        let dir = temp_dir("anchor");
        let mut bin = Vec::new();
        // Box from y=2.0..6.0 (height 4.0), x=-1..3 (center x=1).
        let pos = [[-1.0, 2.0, 0.0], [3.0, 2.0, 0.0], [1.0, 6.0, 0.0]];
        let (po, pl, pmin, pmax) = push_f32s(&mut bin, &pos);
        let glb = build_glb(
            serde_json::json!({
                "asset": { "version": "2.0" },
                "buffers": [{ "byteLength": bin.len() }],
                "bufferViews": [{ "buffer": 0, "byteOffset": po, "byteLength": pl }],
                "accessors": [{ "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": pmin, "max": pmax }],
                "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 } }] }],
                "nodes": [{ "mesh": 0 }],
                "scenes": [{ "nodes": [0] }],
                "scene": 0
            }),
            bin,
        );
        std::fs::write(dir.join("tri.glb"), glb).unwrap();
        let reg = AssetRegistry::new(dir.clone(), None);
        let mut sd = crate::scene::SceneData::default();
        sd.model(
            &reg,
            "tri.glb",
            crate::scene::Frame::default(),
            Vec3::new(0.0, 0.5, 0.0),
            &ModelOpts {
                height: Some(2.0),
                anchor: ModelAnchor::BottomCenter,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(sd.instances.len(), 1);
        let m = Mat4::from_cols_array_2d(&sd.instances[0].data.model);
        let bot = m.transform_point3(Vec3::new(1.0, 2.0, 0.0));
        let top = m.transform_point3(Vec3::new(1.0, 6.0, 0.0));
        assert!((bot.x - 0.0).abs() < 1e-4 && (bot.y - 0.5).abs() < 1e-4);
        assert!((top.y - 2.5).abs() < 1e-4);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
