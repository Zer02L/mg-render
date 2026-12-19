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
        (
            count,
            (sum_x / count as f64) as f32,
            (sum_y / count as f64) as f32,
        )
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
        (
            count,
            (sum_x / count as f64) as f32,
            (sum_y / count as f64) as f32,
        )
    }
}

fn count_color_near(rgba: &[u8], target: [i32; 3], tol: i32) -> usize {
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

fn sha256_independent(path: &Path) -> Option<String> {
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
        assert!(
            count >= 200,
            "f{frame}: expected >= 200 LEAD matte pixels, got {count}"
        );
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
        .as_chunks::<4>()
        .0
        .iter()
        .zip(clean48.as_chunks::<4>().0.iter())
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

    let expected_scene_hash = sha256_independent(Path::new("examples/starter.luau"));
    let expected_video_hash = sha256_independent(&mp4_path);
    if let (Some(sh), Some(vh)) = (
        expected_scene_hash.as_deref(),
        expected_video_hash.as_deref(),
    ) {
        assert_eq!(rep["scene_sha256"].as_str(), Some(sh));
        assert_eq!(rep["video_sha256"].as_str(), Some(vh));
    } else {
        assert_eq!(rep["scene_sha256"].as_str().map(str::len), Some(64));
        assert_eq!(rep["video_sha256"].as_str().map(str::len), Some(64));
    }
    let original_video_hash = rep["video_sha256"].as_str().unwrap().to_string();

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
    assert!(
        !repeat.status.success(),
        "expected overwrite refusal without --force"
    );
    let err_txt = String::from_utf8_lossy(&repeat.stderr);
    assert!(
        err_txt.contains("--force"),
        "expected helpful --force hint, got: {err_txt}"
    );
    if let Some(after) = sha256_independent(&mp4_path) {
        assert_eq!(
            after, original_video_hash,
            "existing MP4 must remain intact"
        );
    }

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
    assert_eq!(
        sheet1, sheet4,
        "--jobs 1 and --jobs 4 contact sheets must be byte-identical"
    );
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
    assert!(
        count >= 50,
        "cpu guide expected >= 50 orange pixels, got {count}"
    );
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
        assert!(
            c >= 15,
            "cpu matte missing {name} color {rgb:?} (found {c} px)"
        );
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
        assert!(
            run_cli(&guided_args).status.success(),
            "{label} guides failed"
        );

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
            .as_chunks::<4>()
            .0
            .iter()
            .zip(guided.as_chunks::<4>().0.iter())
            .filter(|(a, b)| a[0] != b[0] || a[1] != b[1] || a[2] != b[2])
            .count();
        assert!(
            diff_count >= 1500,
            "{label}: --guides changed too few pixels ({diff_count})"
        );
    }
}

fn mean_abs_rgb_diff(a: &[u8], b: &[u8]) -> f64 {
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

#[test]
fn grounded_box_casts_connected_shadow_and_custom_ground_y() {
    let tmp = TempDir::new("shadow");
    let doc = doctor_json();
    let mut modes = vec![("cpu", vec!["--cpu-raster"])];
    if doc["gpu"]["available"].as_bool() == Some(true) {
        modes.push(("gpu", backend_flags(&doc)));
    }

    let make_scene = |ground_y: f32, shadows: bool, grid: f32| {
        format!(
            r#"
return {{
    fps = 24,
    shots = {{
        {{
            name = "shadow-check",
            frames = 4,
            stage = function(scene, beat)
                scene:sky(0xe8e8e8, 0xc8d0d8, vec(0.7, 0.7, 0.0), 120)
                scene:shadows({shadows})
                scene:ground(40, 0xd8dee4, {ground_y}, {grid})
                scene:group(PROP)
                scene:box(vec(0, {by}, 0), vec(1.0, 1.0, 1.0), 0xff511b)
                scene:camera(vec(-0.5, {cy}, 6.0), vec(-0.5, {ly}, 0.0), 35)
            end,
        }},
    }},
}}
"#,
            by = ground_y + 0.5,
            cy = ground_y + 4.5,
            ly = ground_y + 0.3,
        )
    };

    for (label, flags) in modes {
        let on_scene = tmp.path().join(format!("{label}-on.luau"));
        let off_scene = tmp.path().join(format!("{label}-off.luau"));
        std::fs::write(&on_scene, make_scene(2.0, true, 1.0)).unwrap();
        std::fs::write(&off_scene, make_scene(2.0, false, 0.0)).unwrap();

        let on_png = tmp.path().join(format!("{label}-on.png"));
        let off_png = tmp.path().join(format!("{label}-off.png"));

        let mut on_args = vec![
            "render",
            on_scene.to_str().unwrap(),
            "--still",
            "0",
            "--width",
            "480",
            "--height",
            "270",
            "--msaa",
            "1",
            "--out",
            on_png.to_str().unwrap(),
        ];
        on_args.extend_from_slice(&flags);
        assert!(
            run_cli(&on_args).status.success(),
            "{label} shadow on failed"
        );

        let mut off_args = vec![
            "render",
            off_scene.to_str().unwrap(),
            "--still",
            "0",
            "--width",
            "480",
            "--height",
            "270",
            "--msaa",
            "1",
            "--out",
            off_png.to_str().unwrap(),
        ];
        off_args.extend_from_slice(&flags);
        assert!(
            run_cli(&off_args).status.success(),
            "{label} shadow off failed"
        );

        let (_, _, on_rgba) = decode_png(&on_png);
        let (_, _, off_rgba) = decode_png(&off_png);

        // Dark gray shadow pixels (74, 73, 76 blended gently with horizon haze -> luminance < 140)
        // must appear on the elevated y=2.0 ground plane when shadows are enabled.
        let count_dark_gray = |rgba: &[u8]| {
            rgba.as_chunks::<4>()
                .0
                .iter()
                .filter(|px| {
                    let r = px[0] as i32;
                    let g = px[1] as i32;
                    let b = px[2] as i32;
                    r < 145 && g < 145 && b < 145 && (r - b).abs() < 25
                })
                .count()
        };
        let dark_on = count_dark_gray(&on_rgba);
        let dark_off = count_dark_gray(&off_rgba);
        assert!(
            dark_on > dark_off + 250,
            "{label}: expected connected shadow on y=2.0 ground (dark_on={dark_on}, dark_off={dark_off})"
        );

        // Verify procedural ground grid introduced visible variation vs flat ground off-shadow.
        let diff = mean_abs_rgb_diff(&on_rgba, &off_rgba);
        assert!(
            diff > 1.5,
            "{label}: expected shadow+grid difference > 1.5, got {diff:.2}"
        );
    }
}

#[test]
fn gpu_vs_cpu_parity_all_passes() {
    let doc = doctor_json();
    if doc["gpu"]["available"].as_bool() != Some(true) {
        eprintln!("skipping gpu_vs_cpu_parity_all_passes: no Vulkan adapter");
        return;
    }
    let tmp = TempDir::new("parity");
    let gpu_flags = backend_flags(&doc);

    for pass in ["guide", "wire", "depth", "matte", "normal", "clean"] {
        let gpu_png = tmp.path().join(format!("gpu-{pass}.png"));
        let cpu_png = tmp.path().join(format!("cpu-{pass}.png"));

        let mut gpu_args = vec![
            "render",
            "examples/starter.luau",
            "--still",
            "0",
            "--width",
            "480",
            "--height",
            "270",
            "--pass",
            pass,
            "--msaa",
            "1",
            "--out",
            gpu_png.to_str().unwrap(),
        ];
        gpu_args.extend_from_slice(&gpu_flags);
        assert!(run_cli(&gpu_args).status.success(), "gpu {pass} failed");

        let cpu_args = [
            "render",
            "examples/starter.luau",
            "--still",
            "0",
            "--width",
            "480",
            "--height",
            "270",
            "--pass",
            pass,
            "--cpu-raster",
            "--out",
            cpu_png.to_str().unwrap(),
        ];
        assert!(run_cli(&cpu_args).status.success(), "cpu {pass} failed");

        let (_, _, g) = decode_png(&gpu_png);
        let (_, _, c) = decode_png(&cpu_png);
        let mad = mean_abs_rgb_diff(&g, &c);
        let limit = match pass {
            "matte" | "depth" | "normal" => 2.0,
            _ => 6.0,
        };
        assert!(
            mad < limit,
            "GPU vs CPU parity failed for pass `{pass}`: mean_abs_diff={mad:.3} >= {limit}"
        );
    }
}

#[test]
fn multipass_single_run_and_quad_view() {
    let doc = doctor_json();
    let flags = backend_flags(&doc);
    let tmp = TempDir::new("multipass");

    // 2x2 quad-view PNG still (480x270 tiles + 2px borders => 966x546).
    let quad_path = tmp.path().join("quad.png");
    let mut quad_args = vec![
        "render",
        "examples/starter.luau",
        "--still",
        "0",
        "--width",
        "480",
        "--height",
        "270",
        "--quad-view",
        "--depth-range",
        "2,30",
        "--out",
        quad_path.to_str().unwrap(),
        "--json",
    ];
    quad_args.extend_from_slice(&flags);
    let q_out = run_cli(&quad_args);
    assert!(
        q_out.status.success(),
        "quad-view failed: {}",
        String::from_utf8_lossy(&q_out.stderr)
    );
    let (qw, qh, _) = decode_png(&quad_path);
    assert_eq!((qw, qh), (966, 546), "expected 2x2 480x270 quad-view PNG");

    if doc["ffmpeg"]["ok"].as_bool() != Some(true) {
        eprintln!("skipping multipass MP4 portion: ffmpeg unavailable");
        return;
    }

    let base_mp4 = tmp.path().join("take.mp4");
    let mut mp_args = vec![
        "render",
        "examples/starter.luau",
        "--draft",
        "--frames",
        "12",
        "--passes",
        "guide,depth,matte,wire,normal",
        "--out",
        base_mp4.to_str().unwrap(),
        "--json",
    ];
    mp_args.extend_from_slice(&flags);
    let out = run_cli(&mp_args);
    assert!(
        out.status.success(),
        "multipass render failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let rep: Value = serde_json::from_slice(&out.stdout).expect("parse multipass json");
    let outputs = rep["pass_outputs"].as_array().expect("pass_outputs array");
    assert_eq!(outputs.len(), 5, "expected 5 pass outputs");
    for (idx, pass) in ["guide", "depth", "matte", "wire", "normal"]
        .iter()
        .enumerate()
    {
        assert_eq!(outputs[idx]["pass"].as_str(), Some(*pass));
        let p_path = Path::new(outputs[idx]["video_path"].as_str().unwrap());
        assert!(p_path.is_file(), "missing pass MP4: {}", p_path.display());
        let hash = outputs[idx]["video_sha256"].as_str().unwrap();
        assert_eq!(hash.len(), 64);
        if let Some(ext_hash) = sha256_independent(p_path) {
            assert_eq!(hash, ext_hash, "sha256 mismatch on pass {pass}");
        }
    }
}

#[test]
fn diff_subcommand_reports_identical_and_changed() {
    let tmp = TempDir::new("diff");
    let doc = doctor_json();
    let flags = backend_flags(&doc);

    let g_path = tmp.path().join("guide.png");
    let c_path = tmp.path().join("clean.png");
    let hm_path = tmp.path().join("heatmap.png");

    for (pass, out) in [("guide", &g_path), ("clean", &c_path)] {
        let mut args = vec![
            "render",
            "examples/starter.luau",
            "--still",
            "48",
            "--width",
            "480",
            "--height",
            "270",
            "--pass",
            pass,
            "--out",
            out.to_str().unwrap(),
        ];
        args.extend_from_slice(&flags);
        assert!(run_cli(&args).status.success());
    }

    let same = run_cli(&[
        "diff",
        g_path.to_str().unwrap(),
        g_path.to_str().unwrap(),
        "--json",
    ]);
    assert!(same.status.success());
    let sv: Value = serde_json::from_slice(&same.stdout).unwrap();
    assert_eq!(sv["changed_pixels"].as_u64(), Some(0));

    let changed = run_cli(&[
        "diff",
        g_path.to_str().unwrap(),
        c_path.to_str().unwrap(),
        "--out",
        hm_path.to_str().unwrap(),
        "--json",
    ]);
    assert!(changed.status.success());
    let cv: Value = serde_json::from_slice(&changed.stdout).unwrap();
    assert!(
        cv["changed_pixels"].as_u64().unwrap_or(0) > 1000,
        "expected guide vs clean diff > 1000 px, got: {cv}"
    );
    let (hw, hh, _) = decode_png(&hm_path);
    assert_eq!((hw, hh), (480, 270));
}

#[test]
fn portrait_contact_sheet_preserves_aspect_ratio() {
    let tmp = TempDir::new("portrait");
    let out_mp4 = tmp.path().join("vert.mp4");
    let out = run_cli(&[
        "render",
        "examples/starter.luau",
        "--frames",
        "4",
        "--width",
        "270",
        "--height",
        "480",
        "--no-video",
        "--contact-sheet",
        "--cpu-raster",
        "--out",
        out_mp4.to_str().unwrap(),
    ]);
    assert!(
        out.status.success(),
        "portrait sheet failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let (sw, sh, _) = decode_png(&tmp.path().join("vert.sheet.png"));
    // 4 frames -> 3 cols x 2 rows of 270x480 tiles (+ borders).
    assert_eq!((sw, sh), (818, 966), "expected portrait 270x480 tiles");
}

#[test]
fn shot_aware_contact_sheet_covers_all_11_shots() {
    let tmp = TempDir::new("sheet11");
    let scene_path = tmp.path().join("eleven.luau");
    let mut shots = String::new();
    for i in 1..=11 {
        shots.push_str(&format!(
            r#"
        {{
            name = "s{i:02}",
            frames = 2,
            stage = function(scene, beat)
                scene:ground(20, 0x889098, 0, 1.0)
                scene:group(LEAD)
                scene:box(vec({x}, 0.5, 0), vec(1, 1, 1), 0xff511b)
                scene:camera(vec(0, 2, 8), vec(0, 0.5, 0), 35)
            end,
        }},
"#,
            x = (i as f32 - 6.0) * 0.5,
        ));
    }
    std::fs::write(
        &scene_path,
        format!("return {{ fps = 24, shots = {{\n{shots}}} }}\n"),
    )
    .unwrap();

    let out_mp4 = tmp.path().join("eleven.mp4");
    let out = run_cli(&[
        "render",
        scene_path.to_str().unwrap(),
        "--width",
        "480",
        "--height",
        "270",
        "--no-video",
        "--contact-sheet",
        "--cpu-raster",
        "--out",
        out_mp4.to_str().unwrap(),
    ]);
    assert!(
        out.status.success(),
        "11-shot sheet failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let (sw, sh, _) = decode_png(&tmp.path().join("eleven.sheet.png"));
    // 11 shots -> 4 cols x 3 rows of 480x270 tiles (+ 2px borders) = 1930 x 818.
    assert_eq!(
        (sw, sh),
        (1930, 818),
        "expected 4x3 grid covering all 11 shots"
    );
}

#[test]
fn parallel_cpu_raster_is_deterministic() {
    let tmp = TempDir::new("cpu_jobs");
    let out1 = tmp.path().join("c1.mp4");
    let out4 = tmp.path().join("c4.mp4");
    for (out, jobs) in [(&out1, "1"), (&out4, "4")] {
        let res = run_cli(&[
            "render",
            "examples/starter.luau",
            "--start",
            "0",
            "--frames",
            "12",
            "--width",
            "320",
            "--height",
            "180",
            "--no-video",
            "--contact-sheet",
            "--cpu-raster",
            "--jobs",
            jobs,
            "--out",
            out.to_str().unwrap(),
        ]);
        assert!(
            res.status.success(),
            "cpu jobs={jobs} failed: {}",
            String::from_utf8_lossy(&res.stderr)
        );
    }
    let s1 = std::fs::read(tmp.path().join("c1.sheet.png")).unwrap();
    let s4 = std::fs::read(tmp.path().join("c4.sheet.png")).unwrap();
    assert_eq!(
        s1, s4,
        "--cpu-raster --jobs 1 and --jobs 4 must be byte-identical"
    );
}

#[test]
fn guides_do_not_contaminate_control_passes() {
    let tmp = TempDir::new("guides_iso");
    let doc = doctor_json();
    let mut modes = vec![("cpu", vec!["--cpu-raster"])];
    if doc["gpu"]["available"].as_bool() == Some(true) {
        modes.push(("gpu", backend_flags(&doc)));
    }

    for (label, flags) in modes {
        let plain_base = tmp.path().join(format!("{label}-plain.png"));
        let guided_base = tmp.path().join(format!("{label}-guided.png"));

        let mut plain_args = vec![
            "render",
            "examples/starter.luau",
            "--still",
            "0",
            "--width",
            "480",
            "--height",
            "270",
            "--passes",
            "guide,depth,matte,normal",
            "--out",
            plain_base.to_str().unwrap(),
        ];
        plain_args.extend_from_slice(&flags);
        let p_out = run_cli(&plain_args);
        assert!(
            p_out.status.success(),
            "{label} plain multipass failed: {}",
            String::from_utf8_lossy(&p_out.stderr)
        );

        let mut guided_args = vec![
            "render",
            "examples/starter.luau",
            "--still",
            "0",
            "--width",
            "480",
            "--height",
            "270",
            "--passes",
            "guide,depth,matte,normal",
            "--guides",
            "--out",
            guided_base.to_str().unwrap(),
        ];
        guided_args.extend_from_slice(&flags);
        let g_out = run_cli(&guided_args);
        assert!(
            g_out.status.success(),
            "{label} guided multipass failed: {}",
            String::from_utf8_lossy(&g_out.stderr)
        );

        let (w, h, plain_guide) = decode_png(&tmp.path().join(format!("{label}-plain-guide.png")));
        let (_, _, guided_guide) =
            decode_png(&tmp.path().join(format!("{label}-guided-guide.png")));
        let cx = (w / 2) as usize;
        let cy = (h / 2) as usize;
        let c_idx = (cy * (w as usize) + cx) * 4;
        let r = guided_guide[c_idx] as i32;
        let g = guided_guide[c_idx + 1] as i32;
        let b = guided_guide[c_idx + 2] as i32;
        assert!(
            r > 200 && r > g + 60 && r > b + 120,
            "{label}: expected orange crosshair on guide at ({cx},{cy}), got ({r},{g},{b})"
        );
        let diff_count = plain_guide
            .as_chunks::<4>()
            .0
            .iter()
            .zip(guided_guide.as_chunks::<4>().0.iter())
            .filter(|(a, b)| a[0] != b[0] || a[1] != b[1] || a[2] != b[2])
            .count();
        assert!(
            diff_count >= 1500,
            "{label}: --guides changed too few guide pixels ({diff_count})"
        );

        for pass in ["depth", "matte", "normal"] {
            let (_, _, p_rgba) = decode_png(&tmp.path().join(format!("{label}-plain-{pass}.png")));
            let (_, _, g_rgba) = decode_png(&tmp.path().join(format!("{label}-guided-{pass}.png")));
            assert_eq!(
                p_rgba, g_rgba,
                "{label}: --guides must not contaminate `{pass}` pass"
            );
        }
    }
}

fn build_test_glb(json_val: serde_json::Value, mut bin: Vec<u8>) -> Vec<u8> {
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

fn write_smooth_cylinder_glb(path: &Path) {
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

#[test]
fn inspect_glb_metadata_preview_quad_and_draco_error() {
    let tmp = TempDir::new("inspect-glb");
    let doc = doctor_json();
    let flags = backend_flags(&doc);

    // 1. Metadata JSON on bundled examples/assets/rover.glb
    let out = run_cli(&["inspect-glb", "examples/assets/rover.glb", "--json"]);
    assert!(
        out.status.success(),
        "inspect-glb failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let meta: Value = serde_json::from_slice(&out.stdout).expect("parse inspect-glb json");
    assert_eq!(meta["ok"].as_bool(), Some(true));
    assert_eq!(meta["mesh_count"].as_u64(), Some(6));
    assert!(meta["triangle_count"].as_u64().unwrap_or(0) > 100);
    assert_eq!(meta["has_normals"].as_bool(), Some(true));
    assert_eq!(meta["generated_flat_normals"].as_bool(), Some(false));
    assert_eq!(meta["sha256"].as_str().map(str::len), Some(64));

    // 2. Preview PNG + quad-view + overwrite guard + --force
    let quad_path = tmp.path().join("rover-quad.png");
    let mut args = vec![
        "inspect-glb",
        "examples/assets/rover.glb",
        "--preview",
        quad_path.to_str().unwrap(),
        "--quad-view",
        "--width",
        "320",
        "--height",
        "180",
        "--json",
    ];
    args.extend_from_slice(&flags);
    let q_out = run_cli(&args);
    assert!(
        q_out.status.success(),
        "inspect-glb --quad-view failed: {}",
        String::from_utf8_lossy(&q_out.stderr)
    );
    let (qw, qh, _) = decode_png(&quad_path);
    assert!(qw > 640 && qh > 360, "expected 2x2 quad PNG, got {qw}x{qh}");

    let deny = run_cli(&args);
    assert!(!deny.status.success(), "expected overwrite refusal");
    assert!(String::from_utf8_lossy(&deny.stderr).contains("--force"));

    args.push("--force");
    assert!(run_cli(&args).status.success(), "--force should succeed");

    // 3. Flat-normal generation report when NORMAL is omitted.
    let flat_glb = tmp.path().join("flat.glb");
    let mut bin = Vec::new();
    for p in [[0.0_f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
        for c in p {
            bin.extend_from_slice(&c.to_le_bytes());
        }
    }
    let flat_bytes = build_test_glb(
        serde_json::json!({
            "asset": { "version": "2.0" },
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [{ "buffer": 0, "byteOffset": 0, "byteLength": bin.len() }],
            "accessors": [{ "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0.0, 0.0, 0.0], "max": [1.0, 1.0, 0.0] }],
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 } }] }],
            "nodes": [{ "mesh": 0 }],
            "scenes": [{ "nodes": [0] }],
            "scene": 0
        }),
        bin,
    );
    std::fs::write(&flat_glb, flat_bytes).unwrap();
    let f_out = run_cli(&["inspect-glb", flat_glb.to_str().unwrap(), "--json"]);
    assert!(f_out.status.success());
    let f_meta: Value = serde_json::from_slice(&f_out.stdout).unwrap();
    assert_eq!(f_meta["has_normals"].as_bool(), Some(false));
    assert_eq!(f_meta["generated_flat_normals"].as_bool(), Some(true));

    // 4. Clear error on KHR_draco_mesh_compression.
    let draco_glb = tmp.path().join("draco.glb");
    let draco_bytes = build_test_glb(
        serde_json::json!({
            "asset": { "version": "2.0" },
            "extensionsRequired": ["KHR_draco_mesh_compression"],
            "meshes": [],
            "scenes": [{ "nodes": [] }],
            "scene": 0
        }),
        Vec::new(),
    );
    std::fs::write(&draco_glb, draco_bytes).unwrap();
    let d_out = run_cli(&["inspect-glb", draco_glb.to_str().unwrap()]);
    assert!(!d_out.status.success());
    assert!(String::from_utf8_lossy(&d_out.stderr).contains("KHR_draco_mesh_compression"));
}

#[test]
fn glb_six_passes_shadows_wire_and_cpu_gpu_parity() {
    let tmp = TempDir::new("glb-passes");
    let glb_path = tmp.path().join("cyl.glb");
    write_smooth_cylinder_glb(&glb_path);

    let scene_path = tmp.path().join("scene.luau");
    std::fs::write(
        &scene_path,
        r#"
return {
    fps = 24,
    shots = {
        {
            name = "glb-test",
            frames = 12,
            stage = function(scene, beat)
                scene:sky(0xe8e1ce, 0x758596, vec(0.65, 0.83, 0.42), 90)
                scene:ground(40, 0xb8c0c8, 0.5, 1.0)
                scene:model("cyl.glb", vec(0, 0.5, 0), { height = 1.6, anchor = "bottom_center", group = LEAD })

                scene:group(PROP)
                for i = 0, 59 do
                    local x = (i % 10) * 1.4 - 6.3
                    local z = -4.0 - math.floor(i / 10) * 1.4
                    scene:box(vec(x, 0.8, z), vec(0.5, 0.6, 0.5), 0x4488aa)
                end
                scene:camera(vec(0, 2.2, 5.2), vec(0, 1.2, 0), 40)
            end,
        },
    },
}
"#,
    )
    .unwrap();

    let no_shadow_scene = tmp.path().join("no_shadow.luau");
    std::fs::write(
        &no_shadow_scene,
        r#"
return {
    fps = 24,
    shots = {
        {
            name = "noshad",
            frames = 4,
            stage = function(scene, beat)
                scene:sky(0xe8e1ce, 0x758596, vec(0.65, 0.83, 0.42), 90)
                scene:ground(40, 0xb8c0c8, 0.5, 1.0)
                scene:shadows(false)
                scene:model("cyl.glb", vec(0, 0.5, 0), { height = 1.6, anchor = "bottom_center", group = LEAD })
                scene:camera(vec(0, 2.2, 5.2), vec(0, 1.2, 0), 40)
            end,
        },
    },
}
"#,
    )
    .unwrap();

    let doc = doctor_json();
    let mut modes = vec![("cpu", vec!["--cpu-raster"])];
    if doc["gpu"]["available"].as_bool() == Some(true) {
        modes.push(("gpu", backend_flags(&doc)));
    }

    let mut lead_centroids = Vec::new();
    for (label, flags) in &modes {
        let base_out = tmp.path().join(format!("{label}-multi.png"));
        let mut args = vec![
            "render",
            scene_path.to_str().unwrap(),
            "--still",
            "0",
            "--width",
            "480",
            "--height",
            "270",
            "--msaa",
            "1",
            "--passes",
            "guide,wire,depth,matte,clean,normal",
            "--depth-range",
            "1,20",
            "--out",
            base_out.to_str().unwrap(),
            "--json",
        ];
        args.extend_from_slice(flags);
        let out = run_cli(&args);
        assert!(
            out.status.success(),
            "{label} glb multipass failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let rep: Value = serde_json::from_slice(&out.stdout).expect("parse glb multipass json");
        assert_eq!(rep["models_loaded"][0].as_str(), Some("cyl.glb"));
        assert!(rep["retained_meshes"].as_u64().unwrap_or(0) >= 2);

        let (w, h, matte) = decode_png(&tmp.path().join(format!("{label}-multi-matte.png")));
        let (lead_cnt, lx, ly) = find_color_centroid(&matte, w, h, [255, 203, 108], 5);
        assert!(
            lead_cnt >= 2000,
            "{label}: expected large LEAD cylinder in matte, got {lead_cnt}"
        );
        let prop_cnt = count_color_near(&matte, [219, 71, 43], 5);
        assert!(
            prop_cnt >= 300,
            "{label}: expected instanced PROP boxes in matte, got {prop_cnt}"
        );
        lead_centroids.push((label, lx, ly));

        let (_, _, clean) = decode_png(&tmp.path().join(format!("{label}-multi-clean.png")));
        let (clean_orange, _, _) = find_orange_centroid(&clean, w, h);
        assert_eq!(clean_orange, 0, "{label}: clean must hide LEAD .glb");

        // Verify barycentric wireframe produces both dark interior ink and bright wire edges on indexed .glb.
        let (_, _, wire) = decode_png(&tmp.path().join(format!("{label}-multi-wire.png")));
        let mut dark_in_lead = 0usize;
        let mut bright_in_lead = 0usize;
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                let is_lead = (matte[i] as i32 - 255).abs() <= 5
                    && (matte[i + 1] as i32 - 203).abs() <= 5
                    && (matte[i + 2] as i32 - 108).abs() <= 5;
                if is_lead {
                    let lum = (wire[i] as u32 + wire[i + 1] as u32 + wire[i + 2] as u32) / 3;
                    if lum < 45 {
                        dark_in_lead += 1;
                    } else if lum > 110 {
                        bright_in_lead += 1;
                    }
                }
            }
        }
        assert!(
            dark_in_lead >= 200 && bright_in_lead >= 150,
            "{label}: expected wire interior ({dark_in_lead}) and edges ({bright_in_lead}) on indexed .glb"
        );

        // Verify smooth normals vary horizontally across the curved cylinder.
        let (_, _, normal) = decode_png(&tmp.path().join(format!("{label}-multi-normal.png")));
        let mut min_nx = 255u8;
        let mut max_nx = 0u8;
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                let is_lead = (matte[i] as i32 - 255).abs() <= 5
                    && (matte[i + 1] as i32 - 203).abs() <= 5
                    && (matte[i + 2] as i32 - 108).abs() <= 5;
                if is_lead && (y as i32 - ly as i32).abs() < 8 {
                    min_nx = min_nx.min(normal[i]);
                    max_nx = max_nx.max(normal[i]);
                }
            }
        }
        assert!(
            max_nx.saturating_sub(min_nx) >= 120,
            "{label}: expected smooth horizontal normal gradient across cylinder, got {min_nx}..{max_nx}"
        );

        // Verify planar shadow on ground_y = 0.5 by comparing against scene:shadows(false).
        let noshad_out = tmp.path().join(format!("{label}-noshad.png"));
        let mut ns_args = vec![
            "render",
            no_shadow_scene.to_str().unwrap(),
            "--still",
            "0",
            "--width",
            "480",
            "--height",
            "270",
            "--msaa",
            "1",
            "--pass",
            "guide",
            "--out",
            noshad_out.to_str().unwrap(),
        ];
        ns_args.extend_from_slice(flags);
        assert!(run_cli(&ns_args).status.success());
        let (_, _, guide_s) = decode_png(&tmp.path().join(format!("{label}-multi-guide.png")));
        let (_, _, guide_ns) = decode_png(&noshad_out);
        let shadow_px = guide_s
            .as_chunks::<4>()
            .0
            .iter()
            .zip(guide_ns.as_chunks::<4>().0.iter())
            .filter(|(s, ns)| {
                let sl = s[0] as i32 + s[1] as i32 + s[2] as i32;
                let nsl = ns[0] as i32 + ns[1] as i32 + ns[2] as i32;
                nsl - sl > 80 && s[0] < 100 && s[1] < 100 && s[2] < 100
            })
            .count();
        assert!(
            shadow_px >= 100,
            "{label}: expected grounded shadow pixels from .glb on y=0.5, got {shadow_px}"
        );
    }

    if lead_centroids.len() == 2 {
        let (_, cx, cy) = lead_centroids[0];
        let (_, gx, gy) = lead_centroids[1];
        assert!(
            (cx - gx).abs() <= 2.0 && (cy - gy).abs() <= 2.0,
            "CPU ({cx:.2},{cy:.2}) diverged from GPU ({gx:.2},{gy:.2})"
        );
    }
}

#[test]
fn glb_sandbox_blocks_traversal_and_allows_assets_dir() {
    let tmp = TempDir::new("glb-sandbox");
    let scene_dir = tmp.path().join("scenes");
    let assets_dir = tmp.path().join("shared_assets");
    std::fs::create_dir_all(&scene_dir).unwrap();
    std::fs::create_dir_all(&assets_dir).unwrap();

    write_smooth_cylinder_glb(&assets_dir.join("shared.glb"));
    std::fs::write(scene_dir.join("fake.txt"), b"not glb").unwrap();

    let make_scene = |name: &str, model_ref: &str| {
        let p = scene_dir.join(name);
        let src = format!(
            "return {{ fps = 24, shots = {{ {{ name = 's', frames = 4, stage = function(scene, beat) scene:model({model_ref:?}, vec(0,0,0), {{ height = 1.0 }}) scene:camera(vec(0,2,5), vec(0,0.5,0), 35) end }} }} }}"
        );
        std::fs::write(&p, src).unwrap();
        p
    };

    let s_dotdot = make_scene("dotdot.luau", "../shared_assets/shared.glb");
    let s_abs = make_scene(
        "abs.luau",
        &assets_dir.join("shared.glb").display().to_string(),
    );
    let s_txt = make_scene("txt.luau", "fake.txt");
    for s in [&s_dotdot, &s_abs, &s_txt] {
        let out = run_cli(&["validate", s.to_str().unwrap()]);
        assert!(
            !out.status.success(),
            "expected failure for {}",
            s.display()
        );
    }

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(assets_dir.join("shared.glb"), scene_dir.join("escape.glb"))
            .unwrap();
        let s_sym = make_scene("sym.luau", "escape.glb");
        let out = run_cli(&["validate", s_sym.to_str().unwrap()]);
        assert!(!out.status.success(), "expected symlink escape blocked");
        assert!(String::from_utf8_lossy(&out.stderr).contains("traversal"));
    }

    let s_shared = make_scene("shared.luau", "shared.glb");
    let deny = run_cli(&["validate", s_shared.to_str().unwrap()]);
    assert!(
        !deny.status.success(),
        "expected missing without --assets-dir"
    );

    let ok = run_cli(&[
        "validate",
        s_shared.to_str().unwrap(),
        "--assets-dir",
        assets_dir.to_str().unwrap(),
        "--json",
    ]);
    assert!(
        ok.status.success(),
        "expected success with --assets-dir: {}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let rep: Value = serde_json::from_slice(&ok.stdout).unwrap();
    assert_eq!(rep["models_loaded"][0].as_str(), Some("shared.glb"));
}

#[test]
fn glb_instancing_parallel_jobs_deterministic() {
    let tmp = TempDir::new("glb-jobs");
    let doc = doctor_json();
    let flags = backend_flags(&doc);

    write_smooth_cylinder_glb(&tmp.path().join("prop.glb"));
    let scene = tmp.path().join("crowd.luau");
    std::fs::write(
        &scene,
        r#"
return {
    fps = 24,
    shots = {
        {
            name = "crowd",
            frames = 12,
            stage = function(scene, beat)
                scene:sky(0xe8e1ce, 0x758596, vec(0.65, 0.83, 0.42), 90)
                scene:ground(40, 0x8d959b, 0, 1.0)
                scene:model("prop.glb", vec(mix(-2, 2, beat.u), 0, 0), { height = 1.6, anchor = "bottom_center", group = LEAD })
                scene:group(PROP)
                for i = 0, 199 do
                    local x = (i % 20) * 1.2 - 11.4
                    local z = -3.0 - math.floor(i / 20) * 1.2
                    scene:box(vec(x, 0.35, z), vec(0.4, 0.7, 0.4), 0x4488aa)
                end
                scene:camera(vec(0, 4.0, 9.0), vec(0, 0.8, -2.0), 35)
            end,
        },
    },
}
"#,
    )
    .unwrap();

    let out1 = tmp.path().join("j1.mp4");
    let out4 = tmp.path().join("j4.mp4");
    for (out, jobs) in [(&out1, "1"), (&out4, "4")] {
        let mut args = vec![
            "render",
            scene.to_str().unwrap(),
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
    let sheet1 = std::fs::read(tmp.path().join("j1.sheet.png")).unwrap();
    let sheet4 = std::fs::read(tmp.path().join("j4.sheet.png")).unwrap();
    assert_eq!(sheet1, sheet4, "parallel GLB/instancing sheets must match");
}
