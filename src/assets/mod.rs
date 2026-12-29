//! Retained mesh registry, unit primitive cache, sandboxed `.glb` loader, and per-VM asset cache.

mod glb;
mod primitives;
pub mod sdf_bake;

pub use sdf_bake::{
    DEFAULT_SDF_RES, MAX_SDF_NODES, MAX_SDF_RES, MIN_SDF_RES, SdfNode, SdfOp, SdfShape,
    auto_sdf_bounds, bake_sdf_surface_nets, sdf_cache_key,
};

use anyhow::{Context, Result, bail};
use glam::{Mat3, Vec3};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, RwLock, RwLockReadGuard};

use crate::scene::{MeshId, MeshTriangle};

use glb::parse_glb_file;
use primitives::{
    build_extrude_mesh, build_lathe_mesh, build_primitive_mesh, build_telemetry_points,
};

pub const MAX_GLB_FILE_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_GLB_VERTICES: usize = 500_000;
pub const MAX_GLB_TRIANGLES: usize = 500_000;
pub const MAX_RETAINED_TRIANGLES: usize = 1_500_000;
pub const MAX_GLTF_NODE_DEPTH: usize = 64;
pub const MAX_GLTF_NODE_VISITS: usize = 65_536;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum PrimitiveKey {
    Box,
    Sphere(u8),
    Cylinder(u8),
    Cone(u8),
}

/// Hashable key for cached procedural `lathe`/`extrude` meshes inside `AssetRegistry`.
fn procedural_hash_bytes(tag: &str, pts: &[(f32, f32)], extra: &[u32]) -> String {
    let mut raw = Vec::with_capacity(tag.len() + pts.len() * 8 + extra.len() * 4);
    raw.extend_from_slice(tag.as_bytes());
    for &(x, y) in pts {
        raw.extend_from_slice(&x.to_bits().to_le_bytes());
        raw.extend_from_slice(&y.to_bits().to_le_bytes());
    }
    for &e in extra {
        raw.extend_from_slice(&e.to_le_bytes());
    }
    crate::sha256::sha256_bytes(&raw)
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
    pub material: Option<crate::scene::PbrMaterial>,
    pub anim: Option<String>,
    pub time: Option<f64>,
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
            material: None,
            anim: None,
            time: None,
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
    pub animation_count: usize,
    pub animations: Vec<String>,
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

/// Lightweight copyable descriptor for an already-registered retained mesh.
#[derive(Copy, Clone, Debug)]
pub struct MeshHandle {
    pub id: MeshId,
    pub tri_offset: u32,
    pub tri_count: u32,
    pub aabb_min: Vec3,
    pub aabb_max: Vec3,
}

impl From<&RetainedMesh> for MeshHandle {
    fn from(m: &RetainedMesh) -> Self {
        Self {
            id: m.id,
            tri_offset: m.tri_offset,
            tri_count: m.tri_count,
            aabb_min: m.aabb_min,
            aabb_max: m.aabb_max,
        }
    }
}

/// Thread-local cache over a shared `AssetRegistry` to avoid `RwLock` and `Arc`
/// overhead on every `box`/`ball`/`cylinder`/`cone`/`model` call inside Luau loops.
pub struct LocalAssetCache {
    registry: Arc<AssetRegistry>,
    box_mesh: Option<MeshHandle>,
    primitives: HashMap<PrimitiveKey, MeshHandle>,
    models: HashMap<String, MeshHandle>,
}

impl LocalAssetCache {
    pub fn new(registry: Arc<AssetRegistry>) -> Self {
        Self {
            registry,
            box_mesh: None,
            primitives: HashMap::new(),
            models: HashMap::new(),
        }
    }

    pub fn load_glb_animated(
        &self,
        rel_path: &str,
        anim_name: Option<&str>,
        time_sec: f64,
    ) -> Result<(Vec<MeshTriangle>, Vec3, Vec3)> {
        self.registry
            .load_glb_animated(rel_path, anim_name, time_sec)
    }

    pub fn get_or_create_primitive(&mut self, key: PrimitiveKey) -> Result<MeshHandle> {
        if key == PrimitiveKey::Box
            && let Some(h) = self.box_mesh
        {
            return Ok(h);
        }
        if let Some(&h) = self.primitives.get(&key) {
            return Ok(h);
        }
        let mesh = self.registry.get_or_create_primitive(key)?;
        let handle = MeshHandle::from(mesh.as_ref());
        if key == PrimitiveKey::Box {
            self.box_mesh = Some(handle);
        } else {
            self.primitives.insert(key, handle);
        }
        Ok(handle)
    }

    pub fn get_or_load_glb(&mut self, rel_path: &str) -> Result<MeshHandle> {
        if let Some(&h) = self.models.get(rel_path) {
            return Ok(h);
        }
        let mesh = self.registry.get_or_load_glb(rel_path)?;
        let handle = MeshHandle::from(mesh.as_ref());
        self.models.insert(rel_path.to_string(), handle);
        Ok(handle)
    }

    pub fn get_or_create_lathe(
        &mut self,
        profile: &[(f32, f32)],
        segments: usize,
        close_caps: bool,
    ) -> Result<MeshHandle> {
        let key = format!(
            "proc:lathe:{}",
            procedural_hash_bytes("lathe", profile, &[segments as u32, u32::from(close_caps)])
        );
        if let Some(&h) = self.models.get(&key) {
            return Ok(h);
        }
        let mesh = self
            .registry
            .get_or_create_lathe(&key, profile, segments, close_caps)?;
        let handle = MeshHandle::from(mesh.as_ref());
        self.models.insert(key, handle);
        Ok(handle)
    }

    pub fn get_or_create_extrude(
        &mut self,
        poly: &[(f32, f32)],
        depth: f32,
        bevel: f32,
    ) -> Result<MeshHandle> {
        let key = format!(
            "proc:extrude:{}",
            procedural_hash_bytes("extrude", poly, &[depth.to_bits(), bevel.to_bits()])
        );
        if let Some(&h) = self.models.get(&key) {
            return Ok(h);
        }
        let mesh = self
            .registry
            .get_or_create_extrude(&key, poly, depth, bevel)?;
        let handle = MeshHandle::from(mesh.as_ref());
        self.models.insert(key, handle);
        Ok(handle)
    }

    pub fn get_or_create_sdf(
        &mut self,
        nodes: &[SdfNode],
        resolution: usize,
        bounds: Option<(Vec3, Vec3)>,
    ) -> Result<MeshHandle> {
        let (bmin, bmax) = bounds.unwrap_or_else(|| auto_sdf_bounds(nodes));
        let key = sdf_cache_key(nodes, resolution, bmin, bmax);
        if let Some(&h) = self.models.get(&key) {
            return Ok(h);
        }
        let mesh = self
            .registry
            .get_or_create_sdf(&key, nodes, resolution, Some((bmin, bmax)))?;
        let handle = MeshHandle::from(mesh.as_ref());
        self.models.insert(key, handle);
        Ok(handle)
    }
}

pub struct RegistryInner {
    pub meshes: Vec<Arc<RetainedMesh>>,
    pub all_triangles: Vec<MeshTriangle>,
    by_primitive: HashMap<PrimitiveKey, MeshId>,
    by_path: HashMap<PathBuf, MeshId>,
    rel_path_cache: HashMap<String, MeshId>,
    loaded_model_paths: Vec<String>,
    deps: BTreeMap<PathBuf, String>,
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
                deps: BTreeMap::new(),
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

    /// Record a dependency file's content hash for content-addressed caching & hot-reload.
    pub fn record_dependency_bytes(&self, canon_path: &Path, bytes: &[u8]) {
        let hash = crate::sha256::sha256_bytes(bytes);
        let mut inner = self.inner.write().unwrap_or_else(|e| e.into_inner());
        inner.deps.insert(canon_path.to_path_buf(), hash);
    }

    /// Hash a dependency file on disk and record it in the registry (best-effort on already-read paths).
    pub fn record_dependency_file(&self, canon_path: &Path) {
        if let Ok(hash) = crate::sha256::sha256_file(canon_path) {
            let mut inner = self.inner.write().unwrap_or_else(|e| e.into_inner());
            inner.deps.insert(canon_path.to_path_buf(), hash);
        }
    }

    /// Deterministic SHA-256 across all recorded transitive dependencies (include, glb, svg, png, srt, audio).
    pub fn deps_sha256(&self) -> String {
        let inner = self.read();
        if inner.deps.is_empty() {
            return "none".to_string();
        }
        let mut payload = String::new();
        for (p, h) in &inner.deps {
            let key = p
                .strip_prefix(&self.scene_root)
                .map(|r| r.display().to_string())
                .unwrap_or_else(|_| p.display().to_string());
            payload.push_str(&key);
            payload.push(':');
            payload.push_str(h);
            payload.push('\n');
        }
        crate::sha256::sha256_bytes(payload.as_bytes())
    }

    /// Snapshot of all canonical dependency file paths recorded so far.
    pub fn dependency_paths(&self) -> Vec<PathBuf> {
        self.read().deps.keys().cloned().collect()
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

    pub fn get_or_create_lathe(
        &self,
        cache_key: &str,
        profile: &[(f32, f32)],
        segments: usize,
        close_caps: bool,
    ) -> Result<Arc<RetainedMesh>> {
        {
            let inner = self.read();
            if let Some(&id) = inner.rel_path_cache.get(cache_key) {
                return Ok(Arc::clone(&inner.meshes[id.0 as usize]));
            }
        }
        let (tris, aabb_min, aabb_max) = build_lathe_mesh(profile, segments, close_caps);
        let telemetry_points = build_telemetry_points(&tris, aabb_min, aabb_max);
        let mut inner = self.inner.write().unwrap_or_else(|e| e.into_inner());
        if let Some(&id) = inner.rel_path_cache.get(cache_key) {
            return Ok(Arc::clone(&inner.meshes[id.0 as usize]));
        }
        let mesh =
            register_mesh_locked(&mut inner, tris, aabb_min, aabb_max, telemetry_points, None)?;
        inner.rel_path_cache.insert(cache_key.to_string(), mesh.id);
        Ok(mesh)
    }

    pub fn get_or_create_extrude(
        &self,
        cache_key: &str,
        poly: &[(f32, f32)],
        depth: f32,
        bevel: f32,
    ) -> Result<Arc<RetainedMesh>> {
        {
            let inner = self.read();
            if let Some(&id) = inner.rel_path_cache.get(cache_key) {
                return Ok(Arc::clone(&inner.meshes[id.0 as usize]));
            }
        }
        let (tris, aabb_min, aabb_max) = build_extrude_mesh(poly, depth, bevel);
        let telemetry_points = build_telemetry_points(&tris, aabb_min, aabb_max);
        let mut inner = self.inner.write().unwrap_or_else(|e| e.into_inner());
        if let Some(&id) = inner.rel_path_cache.get(cache_key) {
            return Ok(Arc::clone(&inner.meshes[id.0 as usize]));
        }
        let mesh =
            register_mesh_locked(&mut inner, tris, aabb_min, aabb_max, telemetry_points, None)?;
        inner.rel_path_cache.insert(cache_key.to_string(), mesh.id);
        Ok(mesh)
    }

    pub fn get_or_create_sdf(
        &self,
        cache_key: &str,
        nodes: &[SdfNode],
        resolution: usize,
        bounds: Option<(Vec3, Vec3)>,
    ) -> Result<Arc<RetainedMesh>> {
        {
            let inner = self.read();
            if let Some(&id) = inner.rel_path_cache.get(cache_key) {
                return Ok(Arc::clone(&inner.meshes[id.0 as usize]));
            }
        }
        let (tris, aabb_min, aabb_max) = bake_sdf_surface_nets(nodes, resolution, bounds)?;
        let telemetry_points = build_telemetry_points(&tris, aabb_min, aabb_max);
        let mut inner = self.inner.write().unwrap_or_else(|e| e.into_inner());
        if let Some(&id) = inner.rel_path_cache.get(cache_key) {
            return Ok(Arc::clone(&inner.meshes[id.0 as usize]));
        }
        let mesh =
            register_mesh_locked(&mut inner, tris, aabb_min, aabb_max, telemetry_points, None)?;
        inner.rel_path_cache.insert(cache_key.to_string(), mesh.id);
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
        self.record_dependency_file(&canon);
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

    pub fn load_glb_animated(
        &self,
        rel_path: &str,
        anim_name: Option<&str>,
        time_sec: f64,
    ) -> Result<(Vec<MeshTriangle>, Vec3, Vec3)> {
        let canon = self.resolve_sandboxed_glb_path(rel_path)?;
        let parsed = glb::parse_glb_file_at_time(&canon, rel_path, anim_name, time_sec)?;
        self.record_dependency_file(&canon);
        Ok((parsed.triangles, parsed.aabb_min, parsed.aabb_max))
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

    #[cfg(any(feature = "overlay-2d", feature = "audio-mix"))]
    pub fn allowed_roots(&self) -> Vec<&Path> {
        let mut roots = vec![self.scene_root.as_path()];
        if let Some(ref extra) = self.assets_root {
            roots.push(extra.as_path());
        }
        roots
    }

    pub fn resolve_sandboxed_luau_path(&self, rel_path: &str) -> Result<PathBuf> {
        self.resolve_sandboxed_path(rel_path, "luau", "include")
    }

    pub fn resolve_sandboxed_wgsl_path(&self, rel_path: &str) -> Result<PathBuf> {
        self.resolve_sandboxed_path(rel_path, "wgsl", "transition.shader")
    }

    fn resolve_sandboxed_glb_path(&self, rel_path: &str) -> Result<PathBuf> {
        self.resolve_sandboxed_path(rel_path, "glb", "scene:model")
    }

    fn resolve_sandboxed_path(
        &self,
        rel_path: &str,
        expected_ext: &str,
        caller: &str,
    ) -> Result<PathBuf> {
        if rel_path.is_empty() {
            bail!("{caller} path cannot be empty");
        }
        if rel_path.chars().any(|c| c.is_control() || c == '\0') {
            bail!("{caller} path contains invalid control characters");
        }
        let has_win_drive = {
            let b = rel_path.as_bytes();
            b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
        };
        if rel_path.starts_with('/') || rel_path.starts_with('\\') || has_win_drive {
            bail!(
                "{caller} path traversal blocked: absolute path {rel_path:?} is not allowed; use a relative .{expected_ext} path inside the scene directory or --assets-dir"
            );
        }
        let rel = Path::new(rel_path);
        if rel.is_absolute() {
            bail!("{caller} path traversal blocked: absolute path {rel_path:?} is not allowed");
        }
        for comp in rel.components() {
            match comp {
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    bail!(
                        "{caller} path traversal blocked: {rel_path:?} must stay inside the scene directory or --assets-dir"
                    );
                }
                Component::CurDir | Component::Normal(_) => {}
            }
        }
        let has_ext = rel
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case(expected_ext));
        if !has_ext {
            bail!("{caller} only supports `.{expected_ext}` files (got {rel_path:?})");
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
                    "{caller} failed to resolve {rel_path:?} under {} (broken symlink?)",
                    root.display()
                )
            })?;
            if !canon.starts_with(root) {
                bail!(
                    "{caller} path traversal blocked: {rel_path:?} resolves outside allowed directory {}",
                    root.display()
                );
            }
            if !canon.is_file() {
                bail!("{caller} target is not a regular file: {rel_path:?}");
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
            "{caller} could not find {rel_path:?} inside [{}]{hint}",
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_asset_cache_reuses_handles() {
        let reg = Arc::new(AssetRegistry::for_inspect());
        let mut cache = LocalAssetCache::new(Arc::clone(&reg));
        let b1 = cache.get_or_create_primitive(PrimitiveKey::Box).unwrap();
        let b2 = cache.get_or_create_primitive(PrimitiveKey::Box).unwrap();
        assert_eq!(b1.id, b2.id);
        assert_eq!(b1.tri_count, 12);

        let s1 = cache
            .get_or_create_primitive(PrimitiveKey::Sphere(12))
            .unwrap();
        let s2 = cache
            .get_or_create_primitive(PrimitiveKey::Sphere(12))
            .unwrap();
        assert_eq!(s1.id, s2.id);
        assert_ne!(b1.id, s1.id);
        assert_eq!(reg.retained_summary().0, 2);
    }
}
