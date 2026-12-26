use crate::common::{TempDir, backend_flags, doctor_json, run_cli};
use serde_json::Value;

#[test]
fn track_command_tracks_moving_ball_and_writes_debug_png() {
    let doctor = doctor_json();
    if doctor["ffmpeg"]["available"].as_bool() != Some(true) {
        eprintln!("skipping track integration test: ffmpeg unavailable");
        return;
    }

    let tmp = TempDir::new("track");
    let scene_mp4 = tmp.path().join("ball.mp4");
    let params_json = tmp.path().join("track.json");
    let debug_png = tmp.path().join("track.debug.png");

    // 1. Render a short draft clip of starter.luau (moving LEAD ball).
    let mut render_args = vec![
        "render",
        "examples/starter.luau",
        "--draft",
        "--shot",
        "1",
        "--frames",
        "18",
        "--out",
    ];
    let scene_str = scene_mp4.to_str().unwrap();
    render_args.push(scene_str);
    render_args.extend(backend_flags(&doctor));
    render_args.push("--json");
    let r_out = run_cli(&render_args);
    assert!(
        r_out.status.success(),
        "render failed: {}",
        String::from_utf8_lossy(&r_out.stderr)
    );

    // 2. Track the starting point of the ball (known from starter.luau analytic projection).
    let (start_x, start_y) = crate::common::expected_starter_ball_center(0, 960, 540);
    let point_arg = format!("{start_x:.1},{start_y:.1}");
    let track_out = run_cli(&[
        "track",
        scene_str,
        "--point",
        &point_arg,
        "--slot",
        "params2",
        "--simplify",
        "0.002",
        "--debug-out",
        debug_png.to_str().unwrap(),
        "--out",
        params_json.to_str().unwrap(),
        "--json",
    ]);
    assert!(
        track_out.status.success(),
        "track failed: {}",
        String::from_utf8_lossy(&track_out.stderr)
    );

    let rep: Value = serde_json::from_slice(&track_out.stdout).expect("parse track json");
    assert_eq!(rep["ok"].as_bool(), Some(true));
    assert_eq!(rep["schema_version"].as_u64(), Some(1));
    assert_eq!(rep["slot"].as_str(), Some("params2"));
    assert_eq!(rep["frame_count"].as_u64(), Some(18));
    assert_eq!(rep["template_ok"].as_bool(), Some(true));
    assert_eq!(rep["lost_frames"].as_u64(), Some(0));
    assert!(rep["keyframe_count"].as_u64().unwrap_or(0) >= 2);
    assert!(
        rep["max_fb_error"].as_f64().unwrap_or(99.0) < 2.0,
        "unexpectedly high fb_error: {}",
        rep["max_fb_error"]
    );
    let (exp_end_x, exp_end_y) = crate::common::expected_starter_ball_center(17, 960, 540);
    let exp_u = exp_end_x / 960.0;
    let exp_v = exp_end_y / 540.0;
    let end_arr = rep["end_point"].as_array().expect("end_point array");
    let end_u = end_arr[0].as_f64().unwrap() as f32;
    let end_v = end_arr[1].as_f64().unwrap() as f32;
    assert!(
        (end_u - exp_u).abs() < 0.04 && (end_v - exp_v).abs() < 0.05,
        "tracked end ({end_u:.3},{end_v:.3}) drifted from expected ({exp_u:.3},{exp_v:.3})"
    );
    assert!(params_json.is_file());
    assert!(debug_png.is_file());

    // 3. Generated params.json must pass `validate --params`.
    let val_out = run_cli(&[
        "validate",
        "--params",
        params_json.to_str().unwrap(),
        "--json",
    ]);
    assert!(
        val_out.status.success(),
        "validate --params failed: {}",
        String::from_utf8_lossy(&val_out.stderr)
    );
    let vrep: Value = serde_json::from_slice(&val_out.stdout).expect("parse validate params json");
    assert_eq!(vrep["ok"].as_bool(), Some(true));
    assert_eq!(vrep["slots_configured"].as_u64(), Some(1));
    assert_eq!(vrep["slots"][0]["slot"].as_str(), Some("params2"));
    assert_eq!(vrep["slots"][0]["mode"].as_str(), Some("animated"));
    assert_eq!(
        vrep["total_keyframes"].as_u64(),
        rep["keyframe_count"].as_u64()
    );

    // 4. Flat/uniform patch (empty sky corner) must report template_ok=false with a warning.
    let flat_params = tmp.path().join("flat.json");
    let flat_out = run_cli(&[
        "track",
        scene_str,
        "--point",
        "12,12",
        "--frames",
        "6",
        "--out",
        flat_params.to_str().unwrap(),
        "--json",
    ]);
    assert!(
        flat_out.status.success(),
        "flat track failed: {}",
        String::from_utf8_lossy(&flat_out.stderr)
    );
    let frep: Value = serde_json::from_slice(&flat_out.stdout).expect("parse flat track json");
    assert_eq!(frep["template_ok"].as_bool(), Some(false));
    let warnings = frep["warnings"].as_array().expect("warnings array");
    assert!(
        warnings
            .iter()
            .any(|w| w.as_str().unwrap_or("").contains("template")),
        "expected template warning, got {warnings:?}"
    );
}

#[test]
fn track_reacquires_moving_synthetic_patch_after_occlusion() {
    let doctor = doctor_json();
    let Some(ffmpeg) = doctor["ffmpeg"]["ffmpeg_path"].as_str() else {
        eprintln!("skipping occlusion track test: ffmpeg unavailable");
        return;
    };

    let tmp = TempDir::new("track-occ");
    let frames_dir = tmp.path().join("frames");
    std::fs::create_dir_all(&frames_dir).expect("create frames dir");
    let w = 160u32;
    let h = 96u32;

    // Textured square moving right at +3 px/frame; frames 4..=6 are fully occluded.
    for f in 0..11usize {
        let mut rgba = vec![24u8; (w * h * 4) as usize];
        for i in (3..rgba.len()).step_by(4) {
            rgba[i] = 255;
        }
        let occluded = (4..=6).contains(&f);
        if !occluded {
            let cx = 40i32 + (f as i32) * 3;
            let cy = 48i32;
            for y in (cy - 10)..=(cy + 10) {
                for x in (cx - 10)..=(cx + 10) {
                    if x < 0 || y < 0 || x >= w as i32 || y >= h as i32 {
                        continue;
                    }
                    let dx = (x - cx) as f32;
                    let dy = (y - cy) as f32;
                    let ring = (-(dx * dx + dy * dy) / 38.0).exp();
                    let pat = ((dx * 0.8).sin() * (dy * 0.8).cos()) * 0.5 + 0.5;
                    let v = ((ring * 0.7 + pat * 0.35).clamp(0.0, 1.0) * 230.0 + 20.0) as u8;
                    let off = ((y as u32 * w + x as u32) * 4) as usize;
                    rgba[off] = v;
                    rgba[off + 1] = v;
                    rgba[off + 2] = v;
                }
            }
        }
        let png_path = frames_dir.join(format!("f{f:04}.png"));
        let file = std::fs::File::create(&png_path).expect("create frame png");
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().expect("png header");
        writer.write_image_data(&rgba).expect("write png");
    }

    let video_path = tmp.path().join("occ.mp4");
    let enc_status = std::process::Command::new(ffmpeg)
        .args([
            "-y",
            "-framerate",
            "24",
            "-i",
            frames_dir.join("f%04d.png").to_str().unwrap(),
            "-c:v",
            "libx264",
            "-crf",
            "10",
            "-pix_fmt",
            "yuv420p",
            video_path.to_str().unwrap(),
        ])
        .output()
        .expect("run ffmpeg");
    assert!(
        enc_status.status.success(),
        "ffmpeg encode failed: {}",
        String::from_utf8_lossy(&enc_status.stderr)
    );

    let out_json = tmp.path().join("occ.json");
    let track_out = run_cli(&[
        "track",
        video_path.to_str().unwrap(),
        "--point",
        "40,48",
        "--pixels",
        "--out",
        out_json.to_str().unwrap(),
        "--json",
    ]);
    assert!(
        track_out.status.success(),
        "track occlusion failed: {}",
        String::from_utf8_lossy(&track_out.stderr)
    );
    let rep: Value = serde_json::from_slice(&track_out.stdout).expect("parse track json");
    assert_eq!(rep["template_ok"].as_bool(), Some(true));
    assert_eq!(rep["first_lost_frame"].as_u64(), Some(4));
    assert!(rep["reacquired_count"].as_u64().unwrap_or(0) >= 1);
    let end_arr = rep["end_point"].as_array().expect("end_point");
    let end_x = end_arr[0].as_f64().unwrap();
    let end_y = end_arr[1].as_f64().unwrap();
    assert!(
        (end_x - 70.0).abs() <= 2.5 && (end_y - 48.0).abs() <= 2.5,
        "expected reacquired end near (70,48), got ({end_x:.2},{end_y:.2})"
    );
}

#[test]
fn track_two_point_outputs_midpoint_scale_and_angle() {
    let doctor = doctor_json();
    let Some(ffmpeg) = doctor["ffmpeg"]["ffmpeg_path"].as_str() else {
        eprintln!("skipping 2-point track test: ffmpeg unavailable");
        return;
    };

    let tmp = TempDir::new("track-2pt");
    let frames_dir = tmp.path().join("frames");
    std::fs::create_dir_all(&frames_dir).expect("create frames dir");
    let w = 200u32;
    let h = 140u32;

    let stamp_blob = |rgba: &mut [u8], cx: f32, cy: f32| {
        for y in ((cy - 11.0).floor() as i32)..=((cy + 11.0).ceil() as i32) {
            for x in ((cx - 11.0).floor() as i32)..=((cx + 11.0).ceil() as i32) {
                if x < 0 || y < 0 || x >= w as i32 || y >= h as i32 {
                    continue;
                }
                let dx = x as f32 - cx;
                let dy = y as f32 - cy;
                let ring = (-(dx * dx + dy * dy) / 36.0).exp();
                let pat = ((dx * 0.85).sin() * (dy * 0.85).cos()) * 0.5 + 0.5;
                let v = ((ring * 0.7 + pat * 0.35).clamp(0.0, 1.0) * 230.0 + 20.0) as u8;
                let off = ((y as u32 * w + x as u32) * 4) as usize;
                rgba[off] = v;
                rgba[off + 1] = v;
                rgba[off + 2] = v;
            }
        }
    };

    let total_frames = 10usize;
    let mut p1_start = (0.0f32, 0.0f32);
    let mut p2_start = (0.0f32, 0.0f32);
    for f in 0..total_frames {
        let u = f as f32 / (total_frames - 1) as f32;
        let mx = 95.0 + 8.0 * u;
        let my = 70.0;
        let half_d = 28.0 * (1.0 + 0.4 * u); // final scale = 1.4
        let theta = 0.35 * u; // final angle_rad = +0.35
        let dx = half_d * theta.cos();
        let dy = half_d * theta.sin();
        let (x1, y1) = (mx - dx, my - dy);
        let (x2, y2) = (mx + dx, my + dy);
        if f == 0 {
            p1_start = (x1, y1);
            p2_start = (x2, y2);
        }

        let mut rgba = vec![20u8; (w * h * 4) as usize];
        for i in (3..rgba.len()).step_by(4) {
            rgba[i] = 255;
        }
        stamp_blob(&mut rgba, x1, y1);
        stamp_blob(&mut rgba, x2, y2);

        let png_path = frames_dir.join(format!("f{f:04}.png"));
        let file = std::fs::File::create(&png_path).expect("create frame png");
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().expect("png header");
        writer.write_image_data(&rgba).expect("write png");
    }

    let video_path = tmp.path().join("two_pt.mp4");
    let enc_status = std::process::Command::new(ffmpeg)
        .args([
            "-y",
            "-framerate",
            "24",
            "-i",
            frames_dir.join("f%04d.png").to_str().unwrap(),
            "-c:v",
            "libx264",
            "-crf",
            "8",
            "-pix_fmt",
            "yuv420p",
            video_path.to_str().unwrap(),
        ])
        .output()
        .expect("run ffmpeg");
    assert!(enc_status.status.success());

    let out_json = tmp.path().join("two_pt.json");
    let p1_arg = format!("{:.1},{:.1}", p1_start.0, p1_start.1);
    let p2_arg = format!("{:.1},{:.1}", p2_start.0, p2_start.1);
    let out = run_cli(&[
        "track",
        video_path.to_str().unwrap(),
        "--point",
        &p1_arg,
        "--point2",
        &p2_arg,
        "--pixels",
        "--slot",
        "params4",
        "--out",
        out_json.to_str().unwrap(),
        "--json",
    ]);
    assert!(
        out.status.success(),
        "2-point track failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let rep: Value = serde_json::from_slice(&out.stdout).expect("parse json");
    assert_eq!(rep["mode"].as_str(), Some("2point"));
    assert_eq!(rep["template_ok"].as_bool(), Some(true));
    assert_eq!(rep["lost_frames"].as_u64(), Some(0));

    let params: Value =
        serde_json::from_str(&std::fs::read_to_string(&out_json).unwrap()).expect("parse params");
    let kfs = params["params4"]["keyframes"]
        .as_array()
        .expect("keyframes");
    let last_val = kfs.last().unwrap()["value"].as_array().unwrap();
    let mid_x = last_val[0].as_f64().unwrap();
    let mid_y = last_val[1].as_f64().unwrap();
    let scale = last_val[2].as_f64().unwrap();
    let angle = last_val[3].as_f64().unwrap();
    assert!((mid_x - 103.0).abs() <= 2.5 && (mid_y - 70.0).abs() <= 2.5);
    assert!(
        (scale - 1.4).abs() <= 0.12,
        "expected scale ~1.4, got {scale:.3}"
    );
    assert!(
        (angle - 0.35).abs() <= 0.10,
        "expected angle ~0.35 rad, got {angle:.3}"
    );
    let v_out = run_cli(&["validate", "--params", out_json.to_str().unwrap(), "--json"]);
    assert!(v_out.status.success());
}
