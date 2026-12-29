use super::super::{AssetRegistry, LocalAssetCache, ModelAnchor, ModelOpts};
use super::*;
use crate::scene::{decode_oct_normal, encode_oct_normal};
use std::path::PathBuf;
use std::sync::Arc;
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
    {
        let inner = reg.read();
        let t0 = inner.all_triangles[m.tri_offset as usize];
        assert!(
            decode_oct_normal(t0.na).z > 0.99
                && decode_oct_normal(t0.nb).z > 0.99
                && decode_oct_normal(t0.nc).z > 0.99,
            "negative-scale node must preserve outward +Z normals, got {:?}",
            (
                decode_oct_normal(t0.na),
                decode_oct_normal(t0.nb),
                decode_oct_normal(t0.nc)
            )
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rejects_dag_bomb_and_excessive_indices() {
    let dir = temp_dir("dos");

    // Diamond DAG: node 0 -> [1, 2], node 1 -> [3], node 2 -> [3]
    let dag_glb = build_glb(
        serde_json::json!({
            "asset": { "version": "2.0" },
            "nodes": [
                { "children": [1, 2] },
                { "children": [3] },
                { "children": [3] },
                {}
            ],
            "scenes": [{ "nodes": [0] }],
            "scene": 0
        }),
        Vec::new(),
    );
    std::fs::write(dir.join("dag.glb"), dag_glb).unwrap();

    // Index accessor reporting more than MAX_GLB_TRIANGLES * 3 indices (rejected before collect).
    let mut bin = Vec::new();
    let pos = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    let (po, pl, pmin, pmax) = push_f32s(&mut bin, &pos);
    let huge_idx_count = (crate::assets::MAX_GLB_TRIANGLES * 3) + 3;
    let huge_idx_glb = build_glb(
        serde_json::json!({
            "asset": { "version": "2.0" },
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": po, "byteLength": pl },
                { "buffer": 0, "byteOffset": 0, "byteLength": 12 }
            ],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": pmin, "max": pmax },
                { "bufferView": 1, "componentType": 5123, "count": huge_idx_count, "type": "SCALAR" }
            ],
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 }, "indices": 1 }] }],
            "nodes": [{ "mesh": 0 }],
            "scenes": [{ "nodes": [0] }],
            "scene": 0
        }),
        bin,
    );
    std::fs::write(dir.join("huge_idx.glb"), huge_idx_glb).unwrap();

    let reg = AssetRegistry::new(dir.clone(), None);
    let err_dag = format!("{:#}", reg.get_or_load_glb("dag.glb").unwrap_err());
    assert!(
        err_dag.contains("DAG") || err_dag.contains("multiple times"),
        "expected DAG rejection, got: {err_dag}"
    );
    let err_idx = format!("{:#}", reg.get_or_load_glb("huge_idx.glb").unwrap_err());
    assert!(
        err_idx.contains("MAX_GLB_TRIANGLES"),
        "expected index cap rejection, got: {err_idx}"
    );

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
    let reg = Arc::new(AssetRegistry::new(dir.clone(), None));
    let mut cache = LocalAssetCache::new(reg);
    let mut sd = crate::scene::SceneData::default();
    sd.model(
        &mut cache,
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

#[test]
fn emissive_sets_ink_flag_and_png_texture_sets_avg_color() {
    let dir = temp_dir("materials");
    let mut bin = Vec::new();
    let pos = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    let (po, pl, pmin, pmax) = push_f32s(&mut bin, &pos);

    // 2x2 solid red PNG embedded in bufferView 1.
    let mut png_bytes = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut png_bytes, 2, 2);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().unwrap();
        let px = [255u8, 0, 0, 255];
        w.write_image_data(&px.repeat(4)).unwrap();
    }
    let img_off = bin.len();
    let img_len = png_bytes.len();
    bin.extend_from_slice(&png_bytes);
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }

    let tex_glb = build_glb(
        serde_json::json!({
            "asset": { "version": "2.0" },
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": po, "byteLength": pl },
                { "buffer": 0, "byteOffset": img_off, "byteLength": img_len }
            ],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": pmin, "max": pmax }
            ],
            "images": [{ "bufferView": 1, "mimeType": "image/png" }],
            "textures": [{ "source": 0 }],
            "materials": [
                {
                    "name": "Textured",
                    "pbrMetallicRoughness": {
                        "baseColorFactor": [1.0, 1.0, 1.0, 1.0],
                        "baseColorTexture": { "index": 0 }
                    }
                },
                {
                    "name": "Glow",
                    "emissiveFactor": [1.0, 0.4, 0.0],
                    "pbrMetallicRoughness": { "baseColorFactor": [0.1, 0.1, 0.1, 1.0] }
                }
            ],
            "meshes": [
                { "primitives": [{ "attributes": { "POSITION": 0 }, "material": 0 }] },
                { "primitives": [{ "attributes": { "POSITION": 0 }, "material": 1 }] }
            ],
            "nodes": [
                { "mesh": 0 },
                { "translation": [2.0, 0.0, 0.0], "mesh": 1 }
            ],
            "scenes": [{ "nodes": [0, 1] }],
            "scene": 0
        }),
        bin,
    );
    std::fs::write(dir.join("mats.glb"), tex_glb).unwrap();

    let reg = AssetRegistry::new(dir.clone(), None);
    let m = reg.get_or_load_glb("mats.glb").unwrap();
    let inner = reg.read();
    let t_tex = inner.all_triangles[m.tri_offset as usize];
    let t_glow = inner.all_triangles[m.tri_offset as usize + 1];
    assert_eq!(
        t_tex.color, 0x00ff_0000,
        "expected red avg PNG texture color"
    );
    assert!(
        t_glow.color >= crate::scene::ink(0),
        "expected INK_FLAG on emissive material, got {:#x}",
        t_glow.color
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn uv_sampled_png_texture_and_stateless_trs_animation() {
    let dir = std::env::temp_dir().join(format!("mg-render-glb-p22-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // 2x1 RGB PNG: left pixel red (255,0,0), right pixel blue (0,0,255).
    let mut png_bytes = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut png_bytes, 2, 1);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().unwrap();
        writer.write_image_data(&[255, 0, 0, 0, 0, 255]).unwrap();
    }

    // Two triangles: tri 0 has UVs around u=0.2 (red), tri 1 has UVs around u=0.8 (blue).
    let positions: [[f32; 3]; 6] = [
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [2.0, 0.0, 0.0],
        [3.0, 0.0, 0.0],
        [2.0, 1.0, 0.0],
    ];
    let uvs: [[f32; 2]; 6] = [
        [0.1, 0.5],
        [0.3, 0.5],
        [0.2, 0.5],
        [0.7, 0.5],
        [0.9, 0.5],
        [0.8, 0.5],
    ];
    let times: [f32; 2] = [0.0, 1.0];
    let trans: [[f32; 3]; 2] = [[0.0, 0.0, 0.0], [4.0, 0.0, 0.0]];

    let mut bin = Vec::new();
    for p in positions {
        for v in p {
            bin.extend_from_slice(&v.to_le_bytes());
        }
    }
    let uv_off = bin.len();
    for uv in uvs {
        for v in uv {
            bin.extend_from_slice(&v.to_le_bytes());
        }
    }
    let t_off = bin.len();
    for t in times {
        bin.extend_from_slice(&t.to_le_bytes());
    }
    let tr_off = bin.len();
    for tr in trans {
        for v in tr {
            bin.extend_from_slice(&v.to_le_bytes());
        }
    }
    let img_off = bin.len();
    bin.extend_from_slice(&png_bytes);

    let glb = build_glb(
        serde_json::json!({
            "asset": { "version": "2.0" },
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": 0, "byteLength": 6 * 12 },
                { "buffer": 0, "byteOffset": uv_off, "byteLength": 6 * 8 },
                { "buffer": 0, "byteOffset": t_off, "byteLength": 8 },
                { "buffer": 0, "byteOffset": tr_off, "byteLength": 24 },
                { "buffer": 0, "byteOffset": img_off, "byteLength": png_bytes.len() }
            ],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 6, "type": "VEC3", "min": [0, 0, 0], "max": [3, 1, 0] },
                { "bufferView": 1, "componentType": 5126, "count": 6, "type": "VEC2" },
                { "bufferView": 2, "componentType": 5126, "count": 2, "type": "SCALAR", "min": [0.0], "max": [1.0] },
                { "bufferView": 3, "componentType": 5126, "count": 2, "type": "VEC3" }
            ],
            "images": [{ "bufferView": 4, "mimeType": "image/png" }],
            "textures": [{ "source": 0 }],
            "materials": [{ "pbrMetallicRoughness": { "baseColorTexture": { "index": 0 } } }],
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0, "TEXCOORD_0": 1 }, "material": 0 }] }],
            "nodes": [{ "mesh": 0 }],
            "scenes": [{ "nodes": [0] }],
            "scene": 0,
            "animations": [{
                "name": "slide",
                "samplers": [{ "input": 2, "interpolation": "LINEAR", "output": 3 }],
                "channels": [{ "sampler": 0, "target": { "node": 0, "path": "translation" } }]
            }]
        }),
        bin,
    );
    let path = dir.join("uv_anim.glb");
    std::fs::write(&path, glb).unwrap();

    let reg = AssetRegistry::new(dir.clone(), None);
    let mesh = reg.get_or_load_glb("uv_anim.glb").unwrap();
    let meta = mesh.meta.as_ref().unwrap();
    assert_eq!(meta.animation_count, 1);
    assert_eq!(meta.animations, vec!["slide".to_string()]);
    {
        let inner = reg.read();
        let t0 = inner.all_triangles[mesh.tri_offset as usize];
        let t1 = inner.all_triangles[mesh.tri_offset as usize + 1];
        assert_eq!(t0.color, 0x00ff_0000, "UV left tri should sample red");
        assert_eq!(t1.color, 0x0000_00ff, "UV right tri should sample blue");
    }

    let (tris_0, _, _) = reg
        .load_glb_animated("uv_anim.glb", Some("slide"), 0.0)
        .unwrap();
    let (tris_mid, _, _) = reg
        .load_glb_animated("uv_anim.glb", Some("slide"), 0.5)
        .unwrap();
    assert!((tris_0[0].a[0] - 0.0).abs() < 1e-4);
    assert!((tris_mid[0].a[0] - 2.0).abs() < 1e-4);
    let _ = std::fs::remove_dir_all(&dir);
}
