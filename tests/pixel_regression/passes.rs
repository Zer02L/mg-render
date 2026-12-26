use serde_json::Value;
use std::path::Path;

use crate::common::{
    TempDir, backend_flags, count_color_near, decode_png, doctor_json,
    expected_starter_ball_center, find_color_centroid, find_orange_centroid, mean_abs_rgb_diff,
    run_cli, sha256_independent,
};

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
fn mrt_multipass_matches_standalone_control_passes() {
    let doc = doctor_json();
    if doc["gpu"]["available"].as_bool() != Some(true) {
        eprintln!("skipping MRT parity test: no Vulkan adapter");
        return;
    }
    let flags = backend_flags(&doc);
    let tmp = TempDir::new("mrt-parity");

    let multi_base = tmp.path().join("multi.png");
    let mut m_args = vec![
        "render",
        "examples/starter.luau",
        "--still",
        "0",
        "--width",
        "480",
        "--height",
        "270",
        "--passes",
        "guide,depth,matte,wire,normal,edge",
        "--out",
        multi_base.to_str().unwrap(),
    ];
    m_args.extend_from_slice(&flags);
    let m_out = run_cli(&m_args);
    assert!(
        m_out.status.success(),
        "MRT multi-pass still failed: {}",
        String::from_utf8_lossy(&m_out.stderr)
    );

    for pass in ["depth", "matte", "normal", "edge"] {
        let solo_path = tmp.path().join(format!("solo-{pass}.png"));
        let mut s_args = vec![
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
            "--out",
            solo_path.to_str().unwrap(),
        ];
        s_args.extend_from_slice(&flags);
        let s_out = run_cli(&s_args);
        assert!(
            s_out.status.success(),
            "standalone {pass} failed: {}",
            String::from_utf8_lossy(&s_out.stderr)
        );
        let multi_path = tmp.path().join(format!("multi-{pass}.png"));
        let (_, _, m_rgba) = decode_png(&multi_path);
        let (_, _, s_rgba) = decode_png(&solo_path);
        let mad = mean_abs_rgb_diff(&m_rgba, &s_rgba);
        assert!(
            mad < 1.0,
            "MRT multi-pass `{pass}` diverged from standalone: mean_abs_diff={mad:.4}"
        );
    }
}

#[test]
fn data_lossless_encodes_control_passes_as_yuv444p_lossless() {
    let doc = doctor_json();
    if doc["ffmpeg"]["ok"].as_bool() != Some(true) {
        eprintln!("skipping data-lossless test: ffmpeg unavailable");
        return;
    }
    let ffprobe = doc["ffmpeg"]["ffprobe_path"].as_str().unwrap();
    let flags = backend_flags(&doc);
    let tmp = TempDir::new("data-lossless");
    let base_mp4 = tmp.path().join("dl.mp4");

    let mut args = vec![
        "render",
        "examples/starter.luau",
        "--draft",
        "--frames",
        "8",
        "--passes",
        "guide,matte,depth",
        "--data-lossless",
        "--out",
        base_mp4.to_str().unwrap(),
        "--json",
    ];
    args.extend_from_slice(&flags);
    let res = run_cli(&args);
    assert!(
        res.status.success(),
        "data-lossless render failed: {}",
        String::from_utf8_lossy(&res.stderr)
    );
    let rep: Value = serde_json::from_slice(&res.stdout).expect("parse render json");
    assert_eq!(rep["data_lossless"].as_bool(), Some(true));
    assert_eq!(rep["zero_copy_readback"].as_bool(), Some(true));

    let probe_pix_fmt = |p: &str| -> String {
        let out = std::process::Command::new(ffprobe)
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=pix_fmt",
                "-of",
                "default=nw=1:nk=1",
                p,
            ])
            .output()
            .expect("ffprobe");
        assert!(out.status.success());
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };

    let outputs = rep["pass_outputs"].as_array().expect("pass_outputs");
    assert_eq!(outputs.len(), 3);
    assert_eq!(
        probe_pix_fmt(outputs[0]["video_path"].as_str().unwrap()),
        "yuv420p"
    );
    assert_eq!(
        probe_pix_fmt(outputs[1]["video_path"].as_str().unwrap()),
        "yuv444p"
    );
    assert_eq!(
        probe_pix_fmt(outputs[2]["video_path"].as_str().unwrap()),
        "yuv444p"
    );
}
