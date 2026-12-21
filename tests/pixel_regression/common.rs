use serde_json::Value;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

pub fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_mg-render")
}

pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(tag: &str) -> Self {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "mg-render-test-{}-{}-{seq}",
            tag,
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn run_cli(args: &[&str]) -> Output {
    Command::new(bin())
        .args(args)
        .output()
        .expect("spawn mg-render")
}

pub fn decode_png(path: &Path) -> (u32, u32, Vec<u8>) {
    let file = File::open(path).unwrap_or_else(|e| panic!("open {}: {e}", path.display()));
    let decoder = png::Decoder::new(std::io::BufReader::new(file));
    let mut reader = decoder.read_info().expect("read png info");
    let mut buf = vec![0u8; reader.output_buffer_size().expect("png buf size")];
    let info = reader.next_frame(&mut buf).expect("decode png frame");
    assert_eq!(info.color_type, png::ColorType::Rgba, "expected RGBA PNG");
    buf.truncate(info.buffer_size());
    (info.width, info.height, buf)
}

pub fn doctor_json() -> Value {
    let out = run_cli(&["doctor", "--json"]);
    assert!(
        out.status.success(),
        "doctor failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("parse doctor json")
}

pub fn backend_flags(doctor: &Value) -> Vec<&'static str> {
    if doctor["gpu"]["available"].as_bool() == Some(true) {
        let is_fallback = doctor["gpu"]["selected"]["is_fallback"].as_bool() == Some(true);
        if is_fallback {
            vec!["--software"]
        } else {
            vec![]
        }
    } else {
        vec!["--cpu-raster"]
    }
}

// Analytical projection matching examples/starter.luau and src/shader/preview.wgsl.
pub fn expected_starter_ball_center(frame: usize, width: u32, height: u32) -> (f32, f32) {
    let ease_in_out = |t: f32| {
        let t = t.clamp(0.0, 1.0);
        if t < 0.5 {
            2.0 * t * t
        } else {
            1.0 - (-2.0 * t + 2.0).powi(2) * 0.5
        }
    };
    let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;

    let (ball, cam, look, lens_mm) = if frame < 48 {
        let local = frame as f32;
        let u = local / 47.0;
        let t = ease_in_out(u);
        let x = mix(-6.0, 1.5, t);
        let hop = (local / 24.0 * 3.8).sin().abs() * 0.85;
        let cam_x = mix(-1.8, 0.4, t);
        (
            [x, 0.72 + hop, 0.0],
            [cam_x, 3.1, 11.2],
            [x * 0.45, 0.95, -0.8],
            32.0_f32,
        )
    } else {
        let local = (frame - 48) as f32;
        let u = local / 47.0;
        let t = ease_in_out(u);
        let x = mix(1.5, 6.2, t);
        let hop = ((2.0 + local / 24.0) * 3.8).sin().abs() * 0.55;
        (
            [x, 0.72 + hop, 0.0],
            [x - 3.0, 1.05, 4.1],
            [x + 0.3, 0.85, -0.4],
            48.0_f32,
        )
    };

    let sub = |a: [f32; 3], b: [f32; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let cross = |a: [f32; 3], b: [f32; 3]| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    let norm = |a: [f32; 3]| {
        let l = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
        [a[0] / l, a[1] / l, a[2] / l]
    };

    let forward = norm(sub(look, cam));
    let right = norm(cross(forward, [0.0, 1.0, 0.0]));
    let up = cross(right, forward);
    let focal_px = lens_mm * (width as f32) / 36.0;

    let d = sub(ball, cam);
    let z = dot(d, forward);
    let sx = dot(d, right) * focal_px / z + 0.5 + 0.5 * (width as f32);
    // In `scene/mod.rs`, `up = right.cross(forward)` is +Y up.
    // `preview.wgsl` sets clip.y = 2*(dot(d, up)*f - 0.5*z)/H; Vulkan maps clip.y = +1 to screen top,
    // so sy = -dot(d, up) * focal_px / z + 0.5 + 0.5 * H.
    let sy = -dot(d, up) * focal_px / z + 0.5 + 0.5 * (height as f32);
    (sx, sy)
}

pub fn find_color_centroid(
    rgba: &[u8],
    width: u32,
    height: u32,
    target: [i32; 3],
    tol: i32,
) -> (usize, f32, f32) {
    let mut sum_x = 0.0_f64;
    let mut sum_y = 0.0_f64;
    let mut count = 0usize;
    for y in 0..height {
        for x in 0..width {
            let idx = ((y * width + x) * 4) as usize;
            if (rgba[idx] as i32 - target[0]).abs() <= tol
                && (rgba[idx + 1] as i32 - target[1]).abs() <= tol
                && (rgba[idx + 2] as i32 - target[2]).abs() <= tol
            {
                sum_x += x as f64;
                sum_y += y as f64;
                count += 1;
            }
        }
    }
    if count == 0 {
        (0, 0.0, 0.0)
    } else {
        (
            count,
            (sum_x / count as f64) as f32,
            (sum_y / count as f64) as f32,
        )
    }
}

pub fn find_orange_centroid(rgba: &[u8], width: u32, height: u32) -> (usize, f32, f32) {
    let mut sum_x = 0.0_f64;
    let mut sum_y = 0.0_f64;
    let mut count = 0usize;
    for y in 0..height {
        for x in 0..width {
            let idx = ((y * width + x) * 4) as usize;
            let r = rgba[idx] as i32;
            let g = rgba[idx + 1] as i32;
            let b = rgba[idx + 2] as i32;
            if r > 140 && r > g + 45 && r > b + 85 {
                sum_x += x as f64;
                sum_y += y as f64;
                count += 1;
            }
        }
    }
    if count == 0 {
        (0, 0.0, 0.0)
    } else {
        (
            count,
            (sum_x / count as f64) as f32,
            (sum_y / count as f64) as f32,
        )
    }
}

pub fn count_color_near(rgba: &[u8], target: [i32; 3], tol: i32) -> usize {
    rgba.as_chunks::<4>()
        .0
        .iter()
        .filter(|px| {
            (px[0] as i32 - target[0]).abs() <= tol
                && (px[1] as i32 - target[1]).abs() <= tol
                && (px[2] as i32 - target[2]).abs() <= tol
        })
        .count()
}

pub fn mean_abs_rgb_diff(a: &[u8], b: &[u8]) -> f64 {
    let mut sum = 0u64;
    let mut channels = 0u64;
    for (pa, pb) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0.iter()) {
        sum += (pa[0] as i32 - pb[0] as i32).unsigned_abs() as u64;
        sum += (pa[1] as i32 - pb[1] as i32).unsigned_abs() as u64;
        sum += (pa[2] as i32 - pb[2] as i32).unsigned_abs() as u64;
        channels += 3;
    }
    sum as f64 / channels.max(1) as f64
}

pub fn sha256_independent(path: &Path) -> Option<String> {
    if let Ok(out) = Command::new("sha256sum").arg(path).output()
        && out.status.success()
    {
        let txt = String::from_utf8_lossy(&out.stdout);
        if let Some(hex) = txt.split_whitespace().next()
            && hex.len() == 64
        {
            return Some(hex.to_ascii_lowercase());
        }
    }
    if let Ok(out) = Command::new("shasum")
        .args(["-a", "256"])
        .arg(path)
        .output()
        && out.status.success()
    {
        let txt = String::from_utf8_lossy(&out.stdout);
        if let Some(hex) = txt.split_whitespace().next()
            && hex.len() == 64
        {
            return Some(hex.to_ascii_lowercase());
        }
    }
    if cfg!(windows)
        && let Ok(out) = Command::new("certutil")
            .args(["-hashfile"])
            .arg(path)
            .arg("SHA256")
            .output()
        && out.status.success()
    {
        let txt = String::from_utf8_lossy(&out.stdout);
        for line in txt.lines() {
            let clean: String = line.chars().filter(|c| !c.is_whitespace()).collect();
            if clean.len() == 64 && clean.chars().all(|c| c.is_ascii_hexdigit()) {
                return Some(clean.to_ascii_lowercase());
            }
        }
    }
    None
}

pub fn build_test_glb(json_val: serde_json::Value, mut bin: Vec<u8>) -> Vec<u8> {
    let mut json_bytes = serde_json::to_vec(&json_val).expect("serialize gltf json");
    while !json_bytes.len().is_multiple_of(4) {
        json_bytes.push(b' ');
    }
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }
    let has_bin = !bin.is_empty();
    let total_len = 12 + 8 + json_bytes.len() + if has_bin { 8 + bin.len() } else { 0 };
    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(&0x4654_6c67_u32.to_le_bytes());
    out.extend_from_slice(&2_u32.to_le_bytes());
    out.extend_from_slice(&(total_len as u32).to_le_bytes());
    out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x4e4f_534a_u32.to_le_bytes());
    out.extend_from_slice(&json_bytes);
    if has_bin {
        out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        out.extend_from_slice(&0x004e_4942_u32.to_le_bytes());
        out.extend_from_slice(&bin);
    }
    out
}

pub fn write_smooth_cylinder_glb(path: &Path) {
    let segs = 16usize;
    let r = 0.6_f32;
    let hy = 1.0_f32;
    let mut pos: Vec<[f32; 3]> = Vec::new();
    let mut nrm: Vec<[f32; 3]> = Vec::new();
    let mut idx: Vec<u16> = Vec::new();

    for i in 0..=segs {
        let th = std::f32::consts::TAU * (i as f32 / segs as f32);
        let (st, ct) = th.sin_cos();
        pos.push([ct * r, -hy, st * r]);
        nrm.push([ct, 0.0, st]);
        pos.push([ct * r, hy, st * r]);
        nrm.push([ct, 0.0, st]);
    }
    for i in 0..segs {
        let a = (i * 2) as u16;
        idx.extend_from_slice(&[a, a + 2, a + 1, a + 1, a + 2, a + 3]);
    }
    let top_c = pos.len() as u16;
    pos.push([0.0, hy, 0.0]);
    nrm.push([0.0, 1.0, 0.0]);
    for i in 0..=segs {
        let th = std::f32::consts::TAU * (i as f32 / segs as f32);
        let (st, ct) = th.sin_cos();
        pos.push([ct * r, hy, st * r]);
        nrm.push([0.0, 1.0, 0.0]);
    }
    for i in 0..segs as u16 {
        idx.extend_from_slice(&[top_c, top_c + 2 + i, top_c + 1 + i]);
    }

    let mut bin = Vec::new();
    let mut min_p = [f32::INFINITY; 3];
    let mut max_p = [f32::NEG_INFINITY; 3];
    for p in &pos {
        for k in 0..3 {
            min_p[k] = min_p[k].min(p[k]);
            max_p[k] = max_p[k].max(p[k]);
            bin.extend_from_slice(&p[k].to_le_bytes());
        }
    }
    let pos_len = bin.len();
    for n in &nrm {
        for c in n {
            bin.extend_from_slice(&c.to_le_bytes());
        }
    }
    let nrm_len = bin.len() - pos_len;
    let idx_off = bin.len();
    for i in &idx {
        bin.extend_from_slice(&i.to_le_bytes());
    }
    let idx_len = bin.len() - idx_off;
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }

    let glb = build_test_glb(
        serde_json::json!({
            "asset": { "version": "2.0" },
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": 0, "byteLength": pos_len },
                { "buffer": 0, "byteOffset": pos_len, "byteLength": nrm_len },
                { "buffer": 0, "byteOffset": idx_off, "byteLength": idx_len }
            ],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": pos.len(), "type": "VEC3", "min": min_p, "max": max_p },
                { "bufferView": 1, "componentType": 5126, "count": nrm.len(), "type": "VEC3" },
                { "bufferView": 2, "componentType": 5123, "count": idx.len(), "type": "SCALAR" }
            ],
            "materials": [{
                "name": "BrightOrange",
                "pbrMetallicRoughness": { "baseColorFactor": [0.9, 0.2, 0.04, 1.0] }
            }],
            "meshes": [{
                "name": "SmoothCyl",
                "primitives": [{ "attributes": { "POSITION": 0, "NORMAL": 1 }, "indices": 2, "material": 0 }]
            }],
            "nodes": [{ "mesh": 0 }],
            "scenes": [{ "nodes": [0] }],
            "scene": 0
        }),
        bin,
    );
    std::fs::write(path, glb).expect("write smooth cylinder glb");
}
