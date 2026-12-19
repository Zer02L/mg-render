use serde_json::Value;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_mg-render")
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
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

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run_cli(args: &[&str]) -> Output {
    Command::new(bin())
        .args(args)
        .output()
        .expect("spawn mg-render")
}

fn decode_png(path: &Path) -> (u32, u32, Vec<u8>) {
    let file = File::open(path).unwrap_or_else(|e| panic!("open {}: {e}", path.display()));
    let decoder = png::Decoder::new(std::io::BufReader::new(file));
    let mut reader = decoder.read_info().expect("read png info");
    let mut buf = vec![0u8; reader.output_buffer_size().expect("png buf size")];
    let info = reader.next_frame(&mut buf).expect("decode png frame");
    assert_eq!(info.color_type, png::ColorType::Rgba, "expected RGBA PNG");
    buf.truncate(info.buffer_size());
    (info.width, info.height, buf)
}

fn doctor_json() -> Value {
    let out = run_cli(&["doctor", "--json"]);
    assert!(
        out.status.success(),
        "doctor failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("parse doctor json")
}

fn backend_flags(doctor: &Value) -> Vec<&'static str> {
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
fn expected_starter_ball_center(frame: usize, width: u32, height: u32) -> (f32, f32) {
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
    // In `scene.rs`, `up = right.cross(forward)` is +Y up.
    // `preview.wgsl` sets clip.y = 2*(dot(d, up)*f - 0.5*z)/H; Vulkan maps clip.y = +1 to screen top,
    // so sy = -dot(d, up) * focal_px / z + 0.5 + 0.5 * H.
    let sy = -dot(d, up) * focal_px / z + 0.5 + 0.5 * (height as f32);
    (sx, sy)
}

fn find_color_centroid(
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
        (count, (sum_x / count as f64) as f32, (sum_y / count as f64) as f32)
    }
}

fn find_orange_centroid(rgba: &[u8], width: u32, height: u32) -> (usize, f32, f32) {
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
        (count, (sum_x / count as f64) as f32, (sum_y / count as f64) as f32)
    }
}

fn count_color_near(rgba: &[u8], target: [i32; 3], tol: i32) -> usize {
    rgba.chunks_exact(4)
        .filter(|px| {
            (px[0] as i32 - target[0]).abs() <= tol
                && (px[1] as i32 - target[1]).abs() <= tol
                && (px[2] as i32 - target[2]).abs() <= tol
        })
        .count()
}

fn sha256_via_python_or_file(path: &Path) -> String {
    // Independent check via sha256sum if available.
    if let Ok(out) = Command::new("sha256sum").arg(path).output()
        && out.status.success()
    {
        let txt = String::from_utf8_lossy(&out.stdout);
        if let Some(hex) = txt.split_whitespace().next()
            && hex.len() == 64
        {
            return hex.to_string();
        }
    }
    panic!("sha256sum required for independent hash check");
}

#[test]
fn zero_config_doctor_no_mangohud() {
    let out = run_cli(&["doctor", "--json"]);
    assert!(out.status.success(), "doctor exited non-zero");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("MANGOHUD"),
        "expected MangoHud silenced on stderr, got: {stderr}"
    );
    let json: Value = serde_json::from_slice(&out.stdout).expect("valid doctor json");
    assert_eq!(json["wgsl_valid"].as_bool(), Some(true));
    assert_eq!(json["cpu_raster_available"].as_bool(), Some(true));
}

#[test]
fn list_subcommand_sorted_json() {
    let out = run_cli(&["list", "--dir", "examples", "--json"]);
    assert!(
        out.status.success(),
        "list failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: Value = serde_json::from_slice(&out.stdout).expect("parse list json");
    assert_eq!(v["exists"].as_bool(), Some(true));
    let paths: Vec<String> = v["scenes"]
        .as_array()
        .expect("scenes array")
        .iter()
        .map(|s| s["path"].as_str().unwrap().to_string())
        .collect();
    let mut sorted = paths.clone();
    sorted.sort();
    assert_eq!(paths, sorted, "scenes list must be sorted");
    assert!(paths.iter().any(|p| p.ends_with("alpine.luau")));
    assert!(paths.iter().any(|p| p.ends_with("starter.luau")));

    let missing = run_cli(&["list", "--dir", "/nonexistent/mg-render-dir", "--json"]);
    assert!(missing.status.success(), "missing dir should still exit 0");
    let mv: Value = serde_json::from_slice(&missing.stdout).expect("parse missing list json");
    assert_eq!(mv["exists"].as_bool(), Some(false));
    assert!(mv["scenes"].as_array().unwrap().is_empty());
}

#[test]
fn starter_ball_centroids_and_passes() {
    let tmp = TempDir::new("centroids");
    let doc = doctor_json();
    let flags = backend_flags(&doc);

    // Use --pass matte for exact geometric centroid checks: on close-ups (e.g. f48),
    // the dark shaded lower hemisphere of the orange ball in `guide` shifts the RGB-thresholded
    // centroid upward by ~70px, whereas `matte` renders flat LEAD (255, 203, 108) across the silhouette.
    for frame in [0usize, 47, 48, 95] {
        let out_path = tmp.path().join(format!("matte-{frame}.png"));
        let frame_str = frame.to_string();
        let out_str = out_path.to_str().unwrap();
        let mut args = vec![
            "render",
            "examples/starter.luau",
            "--still",
            &frame_str,
            "--width",
            "960",
            "--height",
            "540",
            "--pass",
            "matte",
            "--out",
            out_str,
            "--json",
        ];
        args.extend_from_slice(&flags);
        let out = run_cli(&args);
        assert!(
            out.status.success(),
            "render matte f{frame} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let (w, h, rgba) = decode_png(&out_path);
        assert_eq!((w, h), (960, 540));
        let (count, cx, cy) = find_color_centroid(&rgba, w, h, [255, 203, 108], 5);
        assert!(count >= 200, "f{frame}: expected >= 200 LEAD matte pixels, got {count}");
        let (ex, ey) = expected_starter_ball_center(frame, w, h);
        // On frame 48 the ball is right up against the top frame edge, so the top cap clips slightly.
        let tol_y = if frame == 48 { 20.0 } else { 8.0 };
        assert!(
            (cx - ex).abs() < 8.0 && (cy - ey).abs() < tol_y,
            "f{frame}: matte LEAD centroid ({cx:.1}, {cy:.1}) vs expected ({ex:.1}, {ey:.1})"
        );
    }

    // Compare guide vs clean on frame 48.
    let guide_path = tmp.path().join("guide-48.png");
    let mut guide_args = vec![
        "render",
        "examples/starter.luau",
        "--still",
        "48",
        "--width",
        "960",
        "--height",
        "540",
        "--pass",
        "guide",
        "--out",
        guide_path.to_str().unwrap(),
    ];
    guide_args.extend_from_slice(&flags);
    let guide_out = run_cli(&guide_args);
    assert!(
        guide_out.status.success(),
        "render guide f48 failed: {}",
        String::from_utf8_lossy(&guide_out.stderr)
    );

    let clean_path = tmp.path().join("clean-48.png");
    let mut clean_args = vec![
        "render",
        "examples/starter.luau",
        "--still",
        "48",
        "--width",
        "960",
        "--height",
        "540",
        "--pass",
        "clean",
        "--out",
        clean_path.to_str().unwrap(),
    ];
    clean_args.extend_from_slice(&flags);
    let clean_out = run_cli(&clean_args);
    assert!(
        clean_out.status.success(),
        "render clean f48 failed: {}",
        String::from_utf8_lossy(&clean_out.stderr)
    );
    let (w, h, guide48) = decode_png(&guide_path);
    let (_, _, clean48) = decode_png(&clean_path);
    let (clean_orange, _, _) = find_orange_centroid(&clean48, w, h);
    assert_eq!(clean_orange, 0, "clean pass must hide LEAD orange ball");
    let diff_pixels = guide48
        .chunks_exact(4)
        .zip(clean48.chunks_exact(4))
        .filter(|(a, b)| {
            (a[0] as i32 - b[0] as i32).abs() > 15
                || (a[1] as i32 - b[1] as i32).abs() > 15
                || (a[2] as i32 - b[2] as i32).abs() > 15
        })
        .count();
    let total_pixels = (w as usize) * (h as usize);
    assert!(
        diff_pixels * 1000 / total_pixels >= 15,
        "guide vs clean diff too small: {diff_pixels}/{total_pixels}"
    );

    // Check all 4 semantic ID colors on matte pass frame 0 (already rendered above).
    let (_, _, matte0) = decode_png(&tmp.path().join("matte-0.png"));
    for (name, rgb) in [
        ("SET", [26, 38, 51]),
        ("PROP", [219, 71, 43]),
        ("LEAD", [255, 203, 108]),
        ("SECOND", [41, 217, 212]),
    ] {
        let c = count_color_near(&matte0, rgb, 5);
        assert!(c >= 50, "matte missing {name} color {rgb:?} (found {c} px)");
    }
}

#[test]
fn mp4_silent_sha256_and_overwrite_protection() {
    let doc = doctor_json();
    if doc["ffmpeg"]["ok"].as_bool() != Some(true) {
        eprintln!("skipping mp4 test: ffmpeg unavailable");
        return;
    }
    let ffprobe = doc["ffmpeg"]["ffprobe_path"].as_str().unwrap();
    let flags = backend_flags(&doc);
    let tmp = TempDir::new("mp4");
    let mp4_path = tmp.path().join("clip.mp4");
    let mp4_str = mp4_path.to_str().unwrap();

    let mut args = vec![
        "render",
        "examples/starter.luau",
        "--draft",
        "--frames",
        "24",
        "--cuts",
        "--out",
        mp4_str,
        "--json",
    ];
    args.extend_from_slice(&flags);
    let out = run_cli(&args);
    assert!(
        out.status.success(),
        "mp4 render failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let rep: Value = serde_json::from_slice(&out.stdout).expect("parse render json");
    assert_eq!(rep["encoder"].as_str(), Some("libx264"));

    let expected_scene_hash = sha256_via_python_or_file(Path::new("examples/starter.luau"));
    let expected_video_hash = sha256_via_python_or_file(&mp4_path);
    assert_eq!(rep["scene_sha256"].as_str(), Some(expected_scene_hash.as_str()));
    assert_eq!(rep["video_sha256"].as_str(), Some(expected_video_hash.as_str()));

    let probe = Command::new(ffprobe)
        .args([
            "-v",
            "error",
            "-of",
            "json",
            "-show_entries",
            "stream=codec_type,codec_name",
        ])
        .arg(&mp4_path)
        .output()
        .expect("run ffprobe");
    assert!(probe.status.success(), "ffprobe failed");
    let pv: Value = serde_json::from_slice(&probe.stdout).expect("parse ffprobe json");
    let streams = pv["streams"].as_array().expect("streams array");
    assert_eq!(streams.len(), 1, "expected strictly 1 stream (0 audio)");
    assert_eq!(streams[0]["codec_type"].as_str(), Some("video"));

    // Repeat WITHOUT --force must fail and leave the file untouched.
    let repeat = run_cli(&args);
    assert!(!repeat.status.success(), "expected overwrite refusal without --force");
    let err_txt = String::from_utf8_lossy(&repeat.stderr);
    assert!(
        err_txt.contains("--force"),
        "expected helpful --force hint, got: {err_txt}"
    );
    assert_eq!(
        sha256_via_python_or_file(&mp4_path),
        expected_video_hash,
        "existing MP4 must remain intact"
    );

    // Repeat WITH --force must succeed.
    args.push("--force");
    let forced = run_cli(&args);
    assert!(
        forced.status.success(),
        "render with --force failed: {}",
        String::from_utf8_lossy(&forced.stderr)
    );
}

#[test]
fn hw_nvenc_and_fallback() {
    let doc = doctor_json();
    if doc["ffmpeg"]["ok"].as_bool() != Some(true) {
        eprintln!("skipping hw encoder test: ffmpeg unavailable");
        return;
    }
    let flags = backend_flags(&doc);
    let tmp = TempDir::new("hw");
    let has_nvenc = doc["ffmpeg"]["hw_encoders"]
        .as_array()
        .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some("h264_nvenc")));

    if has_nvenc {
        let nv_out = tmp.path().join("nvenc-1080.mp4");
        let mut args = vec![
            "render",
            "examples/starter.luau",
            "--frames",
            "24",
            "--width",
            "1920",
            "--height",
            "1080",
            "--hw",
            "nvenc",
            "--out",
            nv_out.to_str().unwrap(),
            "--json",
        ];
        args.extend_from_slice(&flags);
        let out = run_cli(&args);
        assert!(
            out.status.success(),
            "nvenc render failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let rep: Value = serde_json::from_slice(&out.stdout).expect("parse nvenc json");
        assert_eq!(rep["encoder"].as_str(), Some("h264_nvenc"));
        assert_eq!(rep["video"]["codec_name"].as_str(), Some("h264"));
        assert_eq!(rep["video"]["color_space"].as_str(), Some("bt709"));
        assert_eq!(rep["video"]["nb_read_frames"].as_u64(), Some(24));
    } else {
        eprintln!("note: h264_nvenc not available on this host; testing fallback only");
    }

    // Request an unavailable encoder on Linux -> must warn and fall back cleanly to libx264.
    let fb_out = tmp.path().join("fallback.mp4");
    let fb_hw = if cfg!(target_os = "macos") {
        "nvenc"
    } else {
        "videotoolbox"
    };
    let mut fb_args = vec![
        "render",
        "examples/starter.luau",
        "--draft",
        "--frames",
        "12",
        "--hw",
        fb_hw,
        "--out",
        fb_out.to_str().unwrap(),
        "--json",
    ];
    fb_args.extend_from_slice(&flags);
    let fb = run_cli(&fb_args);
    assert!(
        fb.status.success(),
        "hw fallback failed: {}",
        String::from_utf8_lossy(&fb.stderr)
    );
    let fb_err = String::from_utf8_lossy(&fb.stderr);
    assert!(
        fb_err.contains("falling back to libx264"),
        "expected fallback warning in stderr, got: {fb_err}"
    );
    let fb_rep: Value = serde_json::from_slice(&fb.stdout).expect("parse fallback json");
    assert_eq!(fb_rep["encoder"].as_str(), Some("libx264"));
}

#[test]
fn parallel_jobs_deterministic_output() {
    let tmp = TempDir::new("jobs");
    let doc = doctor_json();
    let flags = backend_flags(&doc);

    let out1 = tmp.path().join("j1.mp4");
    let out4 = tmp.path().join("j4.mp4");
    for (out, jobs) in [(&out1, "1"), (&out4, "4")] {
        let mut args = vec![
            "render",
            "examples/starter.luau",
            "--start",
            "0",
            "--frames",
            "12",
            "--width",
            "480",
            "--height",
            "270",
            "--no-video",
            "--contact-sheet",
            "--jobs",
            jobs,
            "--out",
            out.to_str().unwrap(),
            "--json",
        ];
        args.extend_from_slice(&flags);
        let res = run_cli(&args);
        assert!(
            res.status.success(),
            "jobs={jobs} failed: {}",
            String::from_utf8_lossy(&res.stderr)
        );
    }

    let sheet1 = std::fs::read(tmp.path().join("j1.sheet.png")).expect("read j1 sheet");
    let sheet4 = std::fs::read(tmp.path().join("j4.sheet.png")).expect("read j4 sheet");
    assert_eq!(sheet1, sheet4, "--jobs 1 and --jobs 4 contact sheets must be byte-identical");
}

#[test]
fn cpu_raster_matches_gpu_and_works_without_vulkan() {
    let tmp = TempDir::new("cpu");
    let guide_auto = tmp.path().join("auto-guide.png");
    let auto_out = Command::new(bin())
        .env("VK_DRIVER_FILES", "/nonexistent")
        .env("VK_ICD_FILENAMES", "/nonexistent")
        .args([
            "render",
            "examples/starter.luau",
            "--still",
            "0",
            "--width",
            "480",
            "--height",
            "270",
            "--pass",
            "guide",
            "--out",
            guide_auto.to_str().unwrap(),
            "--json",
        ])
        .output()
        .expect("spawn auto cpu fallback");
    assert!(
        auto_out.status.success(),
        "auto CPU fallback failed: {}",
        String::from_utf8_lossy(&auto_out.stderr)
    );
    let rep: Value = serde_json::from_slice(&auto_out.stdout).expect("parse auto cpu json");
    assert_eq!(rep["adapter"]["backend"].as_str(), Some("CpuRaster"));

    let (w, h, rgba) = decode_png(&guide_auto);
    let (count, cx, cy) = find_orange_centroid(&rgba, w, h);
    assert!(count >= 50, "cpu guide expected >= 50 orange pixels, got {count}");
    let (ex, ey) = expected_starter_ball_center(0, w, h);
    assert!(
        (cx - ex).abs() < 8.0 && (cy - ey).abs() < 8.0,
        "cpu guide centroid ({cx:.1}, {cy:.1}) vs expected ({ex:.1}, {ey:.1})"
    );

    // Explicit --cpu-raster matte check.
    let matte_cpu = tmp.path().join("cpu-matte.png");
    let matte_out = run_cli(&[
        "render",
        "examples/starter.luau",
        "--still",
        "0",
        "--width",
        "480",
        "--height",
        "270",
        "--pass",
        "matte",
        "--cpu-raster",
        "--out",
        matte_cpu.to_str().unwrap(),
    ]);
    assert!(
        matte_out.status.success(),
        "explicit --cpu-raster matte failed: {}",
        String::from_utf8_lossy(&matte_out.stderr)
    );
    let (_, _, matte) = decode_png(&matte_cpu);
    for (name, rgb) in [
        ("SET", [26, 38, 51]),
        ("PROP", [219, 71, 43]),
        ("LEAD", [255, 203, 108]),
        ("SECOND", [41, 217, 212]),
    ] {
        let c = count_color_near(&matte, rgb, 5);
        assert!(c >= 15, "cpu matte missing {name} color {rgb:?} (found {c} px)");
    }

    // If GPU is available, verify CPU raster centroid matches GPU within 2 pixels.
    let doc = doctor_json();
    if doc["gpu"]["available"].as_bool() == Some(true) {
        let gpu_guide = tmp.path().join("gpu-guide.png");
        let gpu_out = run_cli(&[
            "render",
            "examples/starter.luau",
            "--still",
            "0",
            "--width",
            "480",
            "--height",
            "270",
            "--pass",
            "guide",
            "--out",
            gpu_guide.to_str().unwrap(),
        ]);
        assert!(gpu_out.status.success());
        let (_, _, gpu_rgba) = decode_png(&gpu_guide);
        let (gpu_orange, gx, gy) = find_orange_centroid(&gpu_rgba, w, h);
        assert!(
            gpu_orange >= 200,
            "gpu guide f0 (480x270) expected >= 200 orange pixels, got {gpu_orange}"
        );
        assert!(
            (cx - gx).abs() <= 2.0 && (cy - gy).abs() <= 2.0,
            "cpu ({cx:.2}, {cy:.2}) diverged from gpu ({gx:.2}, {gy:.2})"
        );
    }
}

#[test]
fn guides_overlay_draws_crosshair_on_gpu_and_cpu() {
    let tmp = TempDir::new("guides");
    let doc = doctor_json();
    let mut modes = vec![("cpu", vec!["--cpu-raster"])];
    if doc["gpu"]["available"].as_bool() == Some(true) {
        modes.push(("gpu", backend_flags(&doc)));
    }

    for (label, flags) in modes {
        let base_path = tmp.path().join(format!("{label}-plain.png"));
        let guided_path = tmp.path().join(format!("{label}-guides.png"));

        let mut base_args = vec![
            "render",
            "examples/starter.luau",
            "--still",
            "0",
            "--width",
            "480",
            "--height",
            "270",
            "--pass",
            "clean",
            "--out",
            base_path.to_str().unwrap(),
        ];
        base_args.extend_from_slice(&flags);
        assert!(run_cli(&base_args).status.success(), "{label} plain failed");

        let mut guided_args = vec![
            "render",
            "examples/starter.luau",
            "--still",
            "0",
            "--width",
            "480",
            "--height",
            "270",
            "--pass",
            "clean",
            "--guides",
            "--out",
            guided_path.to_str().unwrap(),
        ];
        guided_args.extend_from_slice(&flags);
        assert!(run_cli(&guided_args).status.success(), "{label} guides failed");

        let (w, h, plain) = decode_png(&base_path);
        let (_, _, guided) = decode_png(&guided_path);
        let cx = (w / 2) as usize;
        let cy = (h / 2) as usize;
        let c_idx = (cy * (w as usize) + cx) * 4;
        // Center pixel on clean frame 0 is wall/background; crosshair blends bright orange (1.0, 0.45, 0.16) @ 0.85.
        let r = guided[c_idx] as i32;
        let g = guided[c_idx + 1] as i32;
        let b = guided[c_idx + 2] as i32;
        assert!(
            r > 200 && r > g + 60 && r > b + 120,
            "{label}: expected orange crosshair at ({cx},{cy}), got ({r},{g},{b})"
        );
        // Also confirm thirds/safe-frame modified thousands of pixels cleanly.
        let diff_count = plain
            .chunks_exact(4)
            .zip(guided.chunks_exact(4))
            .filter(|(a, b)| a[0] != b[0] || a[1] != b[1] || a[2] != b[2])
            .count();
        assert!(
            diff_count >= 1500,
            "{label}: --guides changed too few pixels ({diff_count})"
        );
    }
}
