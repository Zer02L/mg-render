use serde_json::Value;
use std::process::Command;

use crate::common::{TempDir, decode_png, doctor_json, mean_abs_rgb_diff, run_cli};

fn gpu_or_skip(doc: &Value) -> Option<Vec<&'static str>> {
    if doc["gpu"]["available"].as_bool() != Some(true) {
        eprintln!("skipping postprod GPU test: no Vulkan adapter");
        return None;
    }
    let is_fallback = doc["gpu"]["selected"]["is_fallback"].as_bool() == Some(true);
    Some(if is_fallback {
        vec!["--software"]
    } else {
        vec![]
    })
}

#[test]
fn postprod_png_single_pass_grade() {
    let doc = doctor_json();
    let Some(flags) = gpu_or_skip(&doc) else {
        return;
    };
    let tmp = TempDir::new("postprod-png");
    let src_png = tmp.path().join("src.png");
    let out_png = tmp.path().join("graded.png");

    let mut r_args = vec![
        "render",
        "examples/starter.luau",
        "--still",
        "0",
        "--width",
        "320",
        "--height",
        "180",
        "--out",
        src_png.to_str().unwrap(),
    ];
    r_args.extend_from_slice(&flags);
    assert!(run_cli(&r_args).status.success(), "render src PNG failed");

    let mut p_args = vec![
        "postprod",
        src_png.to_str().unwrap(),
        "--shader",
        "examples/shaders/grade.wgsl",
        "--out",
        out_png.to_str().unwrap(),
        "--json",
    ];
    p_args.extend_from_slice(&flags);
    let out = run_cli(&p_args);
    assert!(
        out.status.success(),
        "postprod PNG failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let rep: Value = serde_json::from_slice(&out.stdout).expect("parse postprod json");
    assert_eq!(rep["schema_version"].as_u64(), Some(1));
    assert_eq!(rep["pass_count"].as_u64(), Some(1));
    assert_eq!(rep["frame_count"].as_u64(), Some(1));

    let (sw, sh, src) = decode_png(&src_png);
    let (ow, oh, graded) = decode_png(&out_png);
    assert_eq!((sw, sh), (ow, oh));
    let diff = mean_abs_rgb_diff(&src, &graded);
    assert!(
        diff > 2.0,
        "expected visible grading difference, got {diff:.2}"
    );
}

#[test]
fn postprod_video_bloom_graph_keyframes_still_and_audio_passthrough() {
    let doc = doctor_json();
    let Some(flags) = gpu_or_skip(&doc) else {
        return;
    };
    if doc["ffmpeg"]["ok"].as_bool() != Some(true) {
        eprintln!("skipping postprod video/audio test: ffmpeg unavailable");
        return;
    }
    let ffmpeg = doc["ffmpeg"]["ffmpeg_path"].as_str().unwrap();
    let ffprobe = doc["ffmpeg"]["ffprobe_path"].as_str().unwrap();
    let tmp = TempDir::new("postprod-vid");

    // 1. Render silent 16-frame 480x270 source MP4.
    let silent_mp4 = tmp.path().join("silent.mp4");
    let mut r_args = vec![
        "render",
        "examples/starter.luau",
        "--frames",
        "16",
        "--width",
        "480",
        "--height",
        "270",
        "--out",
        silent_mp4.to_str().unwrap(),
    ];
    r_args.extend_from_slice(&flags);
    assert!(
        run_cli(&r_args).status.success(),
        "render silent src MP4 failed"
    );

    // 2. Run 3-pass bloom graph with keyframed --params and --still 0 vs --still 12.
    let f0_png = tmp.path().join("bloom-0.png");
    let f12_png = tmp.path().join("bloom-12.png");
    for (frame, out_path) in [("0", &f0_png), ("12", &f12_png)] {
        let mut s_args = vec![
            "postprod",
            silent_mp4.to_str().unwrap(),
            "--shader",
            "examples/shaders/blur_h.wgsl",
            "--shader",
            "examples/shaders/blur_v.wgsl",
            "--shader",
            "examples/shaders/bloom_composite.wgsl",
            "--params",
            "examples/shaders/bloom_params.json",
            "--still",
            frame,
            "--out",
            out_path.to_str().unwrap(),
            "--json",
        ];
        s_args.extend_from_slice(&flags);
        let out = run_cli(&s_args);
        assert!(
            out.status.success(),
            "postprod --still {frame} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let rep: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(rep["pass_count"].as_u64(), Some(3));
    }
    let (_, _, b0) = decode_png(&f0_png);
    let (_, _, b12) = decode_png(&f12_png);
    let luma_sum = |rgba: &[u8]| -> u64 {
        rgba.as_chunks::<4>()
            .0
            .iter()
            .map(|p| p[0] as u64 + p[1] as u64 + p[2] as u64)
            .sum()
    };
    assert!(
        luma_sum(&b12) > luma_sum(&b0),
        "expected keyframed bloom intensity=2.0 at f12 to be brighter than 0.0 at f0"
    );

    // 3. Video-to-video 3-pass bloom + --draft --contact-sheet + overwrite protection.
    let bloom_mp4 = tmp.path().join("bloom.mp4");
    let mut v_args = vec![
        "postprod",
        silent_mp4.to_str().unwrap(),
        "--shader",
        "examples/shaders/blur_h.wgsl,examples/shaders/blur_v.wgsl,examples/shaders/bloom_composite.wgsl",
        "--params",
        "examples/shaders/bloom_params.json",
        "--draft",
        "--contact-sheet",
        "--out",
        bloom_mp4.to_str().unwrap(),
        "--json",
    ];
    v_args.extend_from_slice(&flags);
    let v_out = run_cli(&v_args);
    assert!(
        v_out.status.success(),
        "postprod video failed: {}",
        String::from_utf8_lossy(&v_out.stderr)
    );
    let vrep: Value = serde_json::from_slice(&v_out.stdout).unwrap();
    assert_eq!(vrep["frame_count"].as_u64(), Some(16));
    assert_eq!(vrep["audio_copied"].as_bool(), Some(false));
    assert!(tmp.path().join("bloom.sheet.png").is_file());
    assert!(vrep["video_sha256"].as_str().map(str::len) == Some(64));

    let deny = run_cli(&v_args);
    assert!(!deny.status.success(), "expected overwrite guard refusal");
    v_args.push("--force");
    assert!(run_cli(&v_args).status.success(), "--force should succeed");

    // 4. Mux synthetic sine audio track, then verify audio passthrough & --no-audio.
    let av_mp4 = tmp.path().join("with-audio.mp4");
    let mux = Command::new(ffmpeg)
        .args(["-v", "error", "-y", "-i"])
        .arg(&silent_mp4)
        .args([
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=0.7",
            "-c:v",
            "copy",
            "-c:a",
            "aac",
            "-shortest",
        ])
        .arg(&av_mp4)
        .status()
        .expect("mux synthetic audio");
    assert!(mux.success(), "ffmpeg mux audio failed");

    let av_out = tmp.path().join("post-av.mp4");
    let mut av_args = vec![
        "postprod",
        av_mp4.to_str().unwrap(),
        "--shader",
        "examples/shaders/grade.wgsl",
        "--out",
        av_out.to_str().unwrap(),
        "--json",
    ];
    av_args.extend_from_slice(&flags);
    let av_res = run_cli(&av_args);
    assert!(
        av_res.status.success(),
        "postprod audio passthrough failed: {}",
        String::from_utf8_lossy(&av_res.stderr)
    );
    let av_rep: Value = serde_json::from_slice(&av_res.stdout).unwrap();
    assert_eq!(av_rep["audio_copied"].as_bool(), Some(true));

    let probe = Command::new(ffprobe)
        .args([
            "-v",
            "error",
            "-of",
            "json",
            "-show_entries",
            "stream=codec_type",
        ])
        .arg(&av_out)
        .output()
        .unwrap();
    let pv: Value = serde_json::from_slice(&probe.stdout).unwrap();
    let streams = pv["streams"].as_array().unwrap();
    assert_eq!(streams.len(), 2, "expected 1 video + 1 copied audio stream");

    let no_aud_mp4 = tmp.path().join("post-no-audio.mp4");
    let mut na_args = vec![
        "postprod",
        av_mp4.to_str().unwrap(),
        "--shader",
        "examples/shaders/grade.wgsl",
        "--no-audio",
        "--out",
        no_aud_mp4.to_str().unwrap(),
        "--json",
    ];
    na_args.extend_from_slice(&flags);
    let na_res = run_cli(&na_args);
    assert!(
        na_res.status.success(),
        "postprod --no-audio failed: {}",
        String::from_utf8_lossy(&na_res.stderr)
    );
    let na_rep: Value = serde_json::from_slice(&na_res.stdout).unwrap();
    assert_eq!(na_rep["audio_copied"].as_bool(), Some(false));
    let probe_na = Command::new(ffprobe)
        .args([
            "-v",
            "error",
            "-of",
            "json",
            "-show_entries",
            "stream=codec_type",
        ])
        .arg(&no_aud_mp4)
        .output()
        .unwrap();
    let pv_na: Value = serde_json::from_slice(&probe_na.stdout).unwrap();
    assert_eq!(pv_na["streams"].as_array().unwrap().len(), 1);
}

#[test]
fn postprod_presets_and_temporal_audit() {
    let doc = doctor_json();
    let Some(flags) = gpu_or_skip(&doc) else {
        return;
    };
    let tmp = TempDir::new("postprod-presets");
    let src_png = tmp.path().join("src.png");

    let mut r_args = vec![
        "render",
        "examples/starter.luau",
        "--still",
        "0",
        "--width",
        "320",
        "--height",
        "180",
        "--out",
        src_png.to_str().unwrap(),
    ];
    r_args.extend_from_slice(&flags);
    assert!(run_cli(&r_args).status.success(), "render src PNG failed");
    let (_, _, src_rgba) = decode_png(&src_png);

    // 1. Test film-print (3 passes) and risograph (1 pass) presets on PNG.
    for (preset, expected_passes) in [("film-print", 3u64), ("risograph", 1u64)] {
        let out_png = tmp.path().join(format!("{preset}.png"));
        let mut p_args = vec![
            "postprod",
            src_png.to_str().unwrap(),
            "--preset",
            preset,
            "--out",
            out_png.to_str().unwrap(),
            "--json",
        ];
        p_args.extend_from_slice(&flags);
        let out = run_cli(&p_args);
        assert!(
            out.status.success(),
            "postprod --preset {preset} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let rep: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(rep["preset"].as_str(), Some(preset));
        assert_eq!(rep["pass_count"].as_u64(), Some(expected_passes));
        let (_, _, dst_rgba) = decode_png(&out_png);
        let diff = mean_abs_rgb_diff(&src_rgba, &dst_rgba);
        assert!(
            diff > 1.0,
            "expected visible change for preset {preset}, got diff={diff:.2}"
        );
    }

    // 2. Partial --params override on top of preset defaults.
    let override_json = tmp.path().join("override.json");
    std::fs::write(&override_json, r#"{"params0": [0.8, 1.15, 1.1, 0.35]}"#).unwrap();
    let ov_png = tmp.path().join("film-print-bright.png");
    let mut ov_args = vec![
        "postprod",
        src_png.to_str().unwrap(),
        "--preset",
        "film-print",
        "--params",
        override_json.to_str().unwrap(),
        "--out",
        ov_png.to_str().unwrap(),
        "--json",
    ];
    ov_args.extend_from_slice(&flags);
    let ov_out = run_cli(&ov_args);
    assert!(
        ov_out.status.success(),
        "postprod --preset + --params override failed: {}",
        String::from_utf8_lossy(&ov_out.stderr)
    );
    let (_, _, base_print) = decode_png(&tmp.path().join("film-print.png"));
    let (_, _, bright_print) = decode_png(&ov_png);
    let luma_sum = |rgba: &[u8]| -> u64 {
        rgba.as_chunks::<4>()
            .0
            .iter()
            .map(|p| p[0] as u64 + p[1] as u64 + p[2] as u64)
            .sum()
    };
    assert!(
        luma_sum(&bright_print) > luma_sum(&base_print),
        "expected exposure override +0.8 stops to brighten film-print output"
    );

    // 3. Video input populates temporal audit in PostprodReport.
    if doc["ffmpeg"]["ok"].as_bool() != Some(true) {
        eprintln!("skipping postprod preset video audit test: ffmpeg unavailable");
        return;
    }
    let src_mp4 = tmp.path().join("src.mp4");
    let mut rv_args = vec![
        "render",
        "examples/starter.luau",
        "--frames",
        "12",
        "--width",
        "320",
        "--height",
        "180",
        "--out",
        src_mp4.to_str().unwrap(),
    ];
    rv_args.extend_from_slice(&flags);
    assert!(run_cli(&rv_args).status.success(), "render src MP4 failed");

    let out_mp4 = tmp.path().join("film-print.mp4");
    let mut pv_args = vec![
        "postprod",
        src_mp4.to_str().unwrap(),
        "--preset",
        "film-print",
        "--out",
        out_mp4.to_str().unwrap(),
        "--json",
    ];
    pv_args.extend_from_slice(&flags);
    let pv_out = run_cli(&pv_args);
    assert!(
        pv_out.status.success(),
        "postprod --preset video failed: {}",
        String::from_utf8_lossy(&pv_out.stderr)
    );
    let pv_rep: Value = serde_json::from_slice(&pv_out.stdout).unwrap();
    assert_eq!(pv_rep["preset"].as_str(), Some("film-print"));
    assert_eq!(pv_rep["audit"]["total_frames"].as_u64(), Some(12));
    assert_eq!(pv_rep["audit"]["shots"].as_array().unwrap().len(), 1);
    assert_eq!(pv_rep["video"]["color_space"].as_str(), Some("bt709"));
    assert_eq!(pv_rep["video"]["nb_read_frames"].as_u64(), Some(12));

    // 4. Half-res pyramid presets (bloom, anamorphic-flare, neon-night) produce visible PNG outputs.
    for (preset, expected_passes) in [
        ("bloom", 3u64),
        ("anamorphic-flare", 3u64),
        ("neon-night", 3u64),
    ] {
        let out_png = tmp.path().join(format!("{preset}.png"));
        let mut p_args = vec![
            "postprod",
            src_png.to_str().unwrap(),
            "--preset",
            preset,
            "--out",
            out_png.to_str().unwrap(),
            "--json",
        ];
        p_args.extend_from_slice(&flags);
        let out = run_cli(&p_args);
        assert!(
            out.status.success(),
            "half-res preset {preset} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let rep: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(rep["pass_count"].as_u64(), Some(expected_passes));
        let (_, _, dst_rgba) = decode_png(&out_png);
        let diff = mean_abs_rgb_diff(&src_rgba, &dst_rgba);
        assert!(
            diff > 0.5,
            "expected visible output for half-res preset {preset}, got diff={diff:.2}"
        );
    }
}

fn write_test_png(path: &std::path::Path, width: u32, height: u32, rgba: &[u8]) {
    let f = std::fs::File::create(path).expect("create test png");
    let mut enc = png::Encoder::new(std::io::BufWriter::new(f), width, height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().expect("write png header");
    writer.write_image_data(rgba).expect("write png data");
}

fn region_mean_rgb_diff(a: &[u8], b: &[u8], width: u32, x0: u32, x1: u32, y0: u32, y1: u32) -> f64 {
    let mut sum = 0u64;
    let mut ch = 0u64;
    for y in y0..y1 {
        for x in x0..x1 {
            let off = ((y * width + x) * 4) as usize;
            sum += (a[off] as i32 - b[off] as i32).unsigned_abs() as u64;
            sum += (a[off + 1] as i32 - b[off + 1] as i32).unsigned_abs() as u64;
            sum += (a[off + 2] as i32 - b[off + 2] as i32).unsigned_abs() as u64;
            ch += 3;
        }
    }
    sum as f64 / ch.max(1) as f64
}

#[test]
fn postprod_mask_png_and_video_composite_and_invert() {
    let doc = doctor_json();
    let Some(flags) = gpu_or_skip(&doc) else {
        return;
    };
    let tmp = TempDir::new("postprod-mask");
    let (w, h) = (160u32, 90u32);
    // Vivid saturated warm-orange input so noir-silver causes a strong diff where masked.
    let src_rgba: Vec<u8> = [220u8, 110, 40, 255].repeat((w * h) as usize);
    let mut mask_rgba = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let off = ((y * w + x) * 4) as usize;
            let v = if x < w / 2 { 255u8 } else { 0u8 };
            mask_rgba[off..off + 4].copy_from_slice(&[v, v, v, 255]);
        }
    }
    let src_png = tmp.path().join("src.png");
    let mask_png = tmp.path().join("mask.png");
    write_test_png(&src_png, w, h, &src_rgba);
    write_test_png(&mask_png, w, h, &mask_rgba);

    // 1. PNG mask composite (left half affected, right half untouched).
    let out_png = tmp.path().join("masked.png");
    let mut args = vec![
        "postprod",
        src_png.to_str().unwrap(),
        "--preset",
        "noir-silver",
        "--mask",
        mask_png.to_str().unwrap(),
        "--mask-feather",
        "2.0",
        "--out",
        out_png.to_str().unwrap(),
        "--json",
    ];
    args.extend_from_slice(&flags);
    let res = run_cli(&args);
    assert!(
        res.status.success(),
        "postprod PNG mask failed: {}",
        String::from_utf8_lossy(&res.stderr)
    );
    let rep: Value = serde_json::from_slice(&res.stdout).unwrap();
    assert_eq!(rep["mask_mode"].as_str(), Some("composite"));
    let (_, _, out_rgba) = decode_png(&out_png);
    let left_diff = region_mean_rgb_diff(&src_rgba, &out_rgba, w, 0, w / 2 - 8, 0, h);
    let right_diff = region_mean_rgb_diff(&src_rgba, &out_rgba, w, w / 2 + 8, w, 0, h);
    assert!(
        left_diff > 5.0,
        "expected masked left diff > 5, got {left_diff:.2}"
    );
    assert!(
        right_diff < 0.5,
        "expected unmasked right diff < 0.5, got {right_diff:.2}"
    );

    // 2. Inverted PNG mask swaps sides (right half affected, left half untouched).
    let inv_png = tmp.path().join("masked-inv.png");
    let mut inv_args = vec![
        "postprod",
        src_png.to_str().unwrap(),
        "--preset",
        "noir-silver",
        "--mask",
        mask_png.to_str().unwrap(),
        "--mask-invert",
        "--out",
        inv_png.to_str().unwrap(),
    ];
    inv_args.extend_from_slice(&flags);
    assert!(run_cli(&inv_args).status.success());
    let (_, _, inv_rgba) = decode_png(&inv_png);
    let inv_left = region_mean_rgb_diff(&src_rgba, &inv_rgba, w, 0, w / 2 - 8, 0, h);
    let inv_right = region_mean_rgb_diff(&src_rgba, &inv_rgba, w, w / 2 + 8, w, 0, h);
    assert!(
        inv_left < 0.5,
        "expected inverted left diff < 0.5, got {inv_left:.2}"
    );
    assert!(
        inv_right > 5.0,
        "expected inverted right diff > 5, got {inv_right:.2}"
    );

    // 3. Video mask via single-process FFmpeg alphamerge.
    if doc["ffmpeg"]["ok"].as_bool() != Some(true) {
        eprintln!("skipping video mask test: ffmpeg unavailable");
        return;
    }
    let ffmpeg = doc["ffmpeg"]["ffmpeg_path"].as_str().unwrap();
    let src_mp4 = tmp.path().join("src.mp4");
    let mask_mp4 = tmp.path().join("mask.mp4");
    for (img, dst) in [(&src_png, &src_mp4), (&mask_png, &mask_mp4)] {
        let st = Command::new(ffmpeg)
            .args(["-v", "error", "-y", "-loop", "1", "-framerate", "24", "-i"])
            .arg(img)
            .args([
                "-t",
                "0.5",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-colorspace",
                "bt709",
                "-color_range",
                "tv",
            ])
            .arg(dst)
            .status()
            .expect("encode test mp4");
        assert!(st.success(), "ffmpeg encode {} failed", dst.display());
    }

    let out_mp4 = tmp.path().join("masked.mp4");
    let mut v_args = vec![
        "postprod",
        src_mp4.to_str().unwrap(),
        "--preset",
        "noir-silver",
        "--mask",
        mask_mp4.to_str().unwrap(),
        "--mask-feather",
        "2.0",
        "--out",
        out_mp4.to_str().unwrap(),
        "--json",
    ];
    v_args.extend_from_slice(&flags);
    let v_res = run_cli(&v_args);
    assert!(
        v_res.status.success(),
        "postprod video mask failed: {}",
        String::from_utf8_lossy(&v_res.stderr)
    );
    let v_rep: Value = serde_json::from_slice(&v_res.stdout).unwrap();
    assert_eq!(v_rep["frame_count"].as_u64(), Some(12));
    assert_eq!(v_rep["mask_mode"].as_str(), Some("composite"));

    let check_png = tmp.path().join("video-mask-frame0.png");
    let st = Command::new(ffmpeg)
        .args(["-v", "error", "-y", "-i"])
        .arg(&out_mp4)
        .args(["-frames:v", "1", "-pix_fmt", "rgba"])
        .arg(&check_png)
        .status()
        .expect("extract frame 0");
    assert!(st.success());
    let (_, _, vid_rgba) = decode_png(&check_png);
    let v_left = region_mean_rgb_diff(&src_rgba, &vid_rgba, w, 0, w / 2 - 12, 0, h);
    let v_right = region_mean_rgb_diff(&src_rgba, &vid_rgba, w, w / 2 + 12, w, 0, h);
    assert!(
        v_left > 5.0,
        "expected video masked left diff > 5, got {v_left:.2}"
    );
    assert!(
        v_right < 8.0,
        "expected video unmasked right diff < 8, got {v_right:.2}"
    );
}

#[test]
fn postprod_selective_recolor_and_sample_workflow() {
    let doc = doctor_json();
    let Some(flags) = gpu_or_skip(&doc) else {
        return;
    };
    let tmp = TempDir::new("postprod-recolor");
    let (w, h) = (160u32, 90u32);
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let off = ((y * w + x) * 4) as usize;
            let dx = x as f32 - 48.0;
            let dy = y as f32 - 45.0;
            let r2 = dx * dx + dy * dy;
            let px = if r2 < 16.0 {
                // Hot white headlight core.
                [255, 255, 245, 255]
            } else if r2 < 225.0 {
                // Warm yellow headlight halo.
                [245, 205, 55, 255]
            } else if (112..=142).contains(&x) && (30..=60).contains(&y) {
                // Unrelated green patch that must remain green.
                [35, 195, 65, 255]
            } else {
                // Dark night background.
                [18, 22, 28, 255]
            };
            rgba[off..off + 4].copy_from_slice(&px);
        }
    }
    let src_png = tmp.path().join("night.png");
    write_test_png(&src_png, w, h, &rgba);

    // 1. Sample yellow headlight halo into params.json targeting blue (hue 255°).
    let params_json = tmp.path().join("headlight.json");
    let s_out = run_cli(&[
        "sample",
        src_png.to_str().unwrap(),
        "--point",
        "58,45",
        "--radius",
        "4",
        "--target-hue",
        "255",
        "--out",
        params_json.to_str().unwrap(),
        "--json",
    ]);
    assert!(
        s_out.status.success(),
        "sample command failed: {}",
        String::from_utf8_lossy(&s_out.stderr)
    );
    let s_rep: Value = serde_json::from_slice(&s_out.stdout).unwrap();
    assert_eq!(s_rep["schema_version"].as_u64(), Some(1));
    assert!(params_json.is_file());

    // 2. Apply selective-recolor using sampled params.
    let rec_png = tmp.path().join("recolored.png");
    let mut r_args = vec![
        "postprod",
        src_png.to_str().unwrap(),
        "--preset",
        "selective-recolor",
        "--params",
        params_json.to_str().unwrap(),
        "--out",
        rec_png.to_str().unwrap(),
        "--json",
    ];
    r_args.extend_from_slice(&flags);
    let r_out = run_cli(&r_args);
    assert!(
        r_out.status.success(),
        "selective-recolor failed: {}",
        String::from_utf8_lossy(&r_out.stderr)
    );
    let (_, _, rec_rgba) = decode_png(&rec_png);
    let px_at = |buf: &[u8], x: u32, y: u32| -> [u8; 3] {
        let off = ((y * w + x) * 4) as usize;
        [buf[off], buf[off + 1], buf[off + 2]]
    };
    let halo = px_at(&rec_rgba, 58, 45);
    assert!(
        halo[2] > halo[0],
        "expected yellow headlight halo recolored blue (B > R), got RGB {halo:?}"
    );
    let green_before = px_at(&rgba, 127, 45);
    let green_after = px_at(&rec_rgba, 127, 45);
    assert!(
        green_after[1] > green_after[0] + 80
            && (green_after[1] as i32 - green_before[1] as i32).abs() < 20,
        "expected untouched green patch, before={green_before:?} after={green_after:?}"
    );

    // 3. --show-mask produces ruby preview overlay distinct from recolored output.
    let mask_prev = tmp.path().join("mask-prev.png");
    let mut m_args = vec![
        "postprod",
        src_png.to_str().unwrap(),
        "--preset",
        "selective-recolor",
        "--params",
        params_json.to_str().unwrap(),
        "--show-mask",
        "--out",
        mask_prev.to_str().unwrap(),
        "--json",
    ];
    m_args.extend_from_slice(&flags);
    let m_out = run_cli(&m_args);
    assert!(
        m_out.status.success(),
        "selective-recolor --show-mask failed: {}",
        String::from_utf8_lossy(&m_out.stderr)
    );
    let m_rep: Value = serde_json::from_slice(&m_out.stdout).unwrap();
    assert_eq!(m_rep["show_mask"].as_bool(), Some(true));
    let (_, _, mp_rgba) = decode_png(&mask_prev);
    let ruby_px = px_at(&mp_rgba, 58, 45);
    assert!(
        ruby_px[0] > ruby_px[2] + 40,
        "expected ruby mask overlay at headlight, got {ruby_px:?}"
    );
}

#[test]
fn postprod_lut_cube_standalone_mix_and_wipe() {
    let doc = doctor_json();
    let Some(flags) = gpu_or_skip(&doc) else {
        return;
    };
    let tmp = TempDir::new("postprod-lut-wipe");
    let (w, h) = (128u32, 64u32);
    // Solid vivid red image so R<->B swap LUT turns it vivid blue.
    let src_rgba = [230u8, 25, 20, 255].repeat((w * h) as usize);
    let src_png = tmp.path().join("red.png");
    write_test_png(&src_png, w, h, &src_rgba);

    // Generate 17^3 R<->B swap .cube LUT.
    let lut_path = tmp.path().join("swap_rb.cube");
    let n = 17usize;
    let mut cube = format!("TITLE \"SwapRB\"\nLUT_3D_SIZE {n}\n");
    for bi in 0..n {
        for gi in 0..n {
            for ri in 0..n {
                let r = ri as f32 / (n - 1) as f32;
                let g = gi as f32 / (n - 1) as f32;
                let b = bi as f32 / (n - 1) as f32;
                cube.push_str(&format!("{b:.5} {g:.5} {r:.5}\n"));
            }
        }
    }
    std::fs::write(&lut_path, cube).unwrap();

    // 1. Standalone LUT + --wipe 0.5 on PNG.
    let wipe_png = tmp.path().join("wipe.png");
    let mut args = vec![
        "postprod",
        src_png.to_str().unwrap(),
        "--lut",
        lut_path.to_str().unwrap(),
        "--lut-mix",
        "1.0",
        "--wipe",
        "0.5",
        "--out",
        wipe_png.to_str().unwrap(),
        "--json",
    ];
    args.extend_from_slice(&flags);
    let out = run_cli(&args);
    assert!(
        out.status.success(),
        "postprod --lut --wipe failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let rep: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(rep["pass_count"].as_u64(), Some(2));
    let (_, _, wipe_rgba) = decode_png(&wipe_png);
    let left = &wipe_rgba[((32 * w + 20) * 4) as usize..((32 * w + 20) * 4 + 3) as usize];
    let right = &wipe_rgba[((32 * w + 108) * 4) as usize..((32 * w + 108) * 4 + 3) as usize];
    assert!(
        left[0] > 200 && left[2] < 40,
        "expected original red left, got {left:?}"
    );
    assert!(
        right[2] > 200 && right[0] < 40,
        "expected swapped blue right, got {right:?}"
    );

    // 2. Partial --lut-mix 0.5 blends red and blue evenly.
    let mix_png = tmp.path().join("mix.png");
    let mut m_args = vec![
        "postprod",
        src_png.to_str().unwrap(),
        "--lut",
        lut_path.to_str().unwrap(),
        "--lut-mix",
        "0.5",
        "--out",
        mix_png.to_str().unwrap(),
    ];
    m_args.extend_from_slice(&flags);
    assert!(run_cli(&m_args).status.success());
    let (_, _, mix_rgba) = decode_png(&mix_png);
    assert!(
        (mix_rgba[0] as i32 - mix_rgba[2] as i32).abs() < 15 && mix_rgba[0] > 90,
        "expected balanced magenta at lut-mix 0.5, got {:?}",
        &mix_rgba[0..3]
    );

    // 3. Animated --wipe sweep omits temporal audit on MP4.
    if doc["ffmpeg"]["ok"].as_bool() != Some(true) {
        return;
    }
    let ffmpeg = doc["ffmpeg"]["ffmpeg_path"].as_str().unwrap();
    let src_mp4 = tmp.path().join("red.mp4");
    let st = Command::new(ffmpeg)
        .args(["-v", "error", "-y", "-loop", "1", "-framerate", "24", "-i"])
        .arg(&src_png)
        .args([
            "-t",
            "0.5",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-colorspace",
            "bt709",
        ])
        .arg(&src_mp4)
        .status()
        .unwrap();
    assert!(st.success());
    let sweep_mp4 = tmp.path().join("sweep.mp4");
    let mut s_args = vec![
        "postprod",
        src_mp4.to_str().unwrap(),
        "--lut",
        lut_path.to_str().unwrap(),
        "--wipe",
        "sweep",
        "--out",
        sweep_mp4.to_str().unwrap(),
        "--json",
    ];
    s_args.extend_from_slice(&flags);
    let s_out = run_cli(&s_args);
    assert!(
        s_out.status.success(),
        "postprod --wipe sweep failed: {}",
        String::from_utf8_lossy(&s_out.stderr)
    );
    let s_rep: Value = serde_json::from_slice(&s_out.stdout).unwrap();
    assert_eq!(s_rep["wipe"].as_str(), Some("sweep"));
    assert!(
        s_rep.get("audit").is_none() || s_rep["audit"].is_null(),
        "expected temporal audit omitted when --wipe is active"
    );
}

#[test]
fn postprod_fast_still_seek_matches_frame() {
    let doc = doctor_json();
    let Some(flags) = gpu_or_skip(&doc) else {
        return;
    };
    if doc["ffmpeg"]["ok"].as_bool() != Some(true) {
        eprintln!("skipping fast still seek test: ffmpeg unavailable");
        return;
    }
    let tmp = TempDir::new("postprod-seek");
    let src_mp4 = tmp.path().join("anim.mp4");
    let mut r_args = vec![
        "render",
        "examples/starter.luau",
        "--frames",
        "72",
        "--width",
        "320",
        "--height",
        "180",
        "--out",
        src_mp4.to_str().unwrap(),
    ];
    r_args.extend_from_slice(&flags);
    assert!(run_cli(&r_args).status.success(), "render 72f clip failed");

    let f0_png = tmp.path().join("f0.png");
    let f66_png = tmp.path().join("f66.png");
    for (frame, out) in [("0", &f0_png), ("66", &f66_png)] {
        let mut p_args = vec![
            "postprod",
            src_mp4.to_str().unwrap(),
            "--preset",
            "cinematic-grade",
            "--still",
            frame,
            "--out",
            out.to_str().unwrap(),
        ];
        p_args.extend_from_slice(&flags);
        let res = run_cli(&p_args);
        assert!(
            res.status.success(),
            "postprod --still {frame} failed: {}",
            String::from_utf8_lossy(&res.stderr)
        );
    }
    let (_, _, p0) = decode_png(&f0_png);
    let (_, _, p66) = decode_png(&f66_png);
    let diff = mean_abs_rgb_diff(&p0, &p66);
    assert!(
        diff > 5.0,
        "expected frame 66 (shot 2) to differ from frame 0, got {diff:.2}"
    );
}

#[test]
fn audio_keys_generates_valid_beat_params_and_drives_postprod() {
    let doc = doctor_json();
    let Some(flags) = gpu_or_skip(&doc) else {
        return;
    };
    if doc["ffmpeg"]["ok"].as_bool() != Some(true) {
        eprintln!("skipping audio-keys test: ffmpeg unavailable");
        return;
    }
    let ffmpeg = doc["ffmpeg"]["ffmpeg_path"].as_str().unwrap();
    let tmp = TempDir::new("audio-keys");

    // 1. Render 24-frame clip and mux 0.5s 80Hz bass + 0.5s silence.
    let silent_mp4 = tmp.path().join("silent.mp4");
    let mut r_args = vec![
        "render",
        "examples/starter.luau",
        "--frames",
        "24",
        "--width",
        "320",
        "--height",
        "180",
        "--out",
        silent_mp4.to_str().unwrap(),
    ];
    r_args.extend_from_slice(&flags);
    assert!(run_cli(&r_args).status.success());

    let av_mp4 = tmp.path().join("bass.mp4");
    let st = Command::new(ffmpeg)
        .args(["-v", "error", "-y", "-i"])
        .arg(&silent_mp4)
        .args([
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=80:duration=0.5",
            "-f",
            "lavfi",
            "-i",
            "anullsrc=r=44100:cl=mono:d=0.5",
            "-filter_complex",
            "[1:a][2:a]concat=n=2:v=0:a=1[aout]",
            "-map",
            "0:v:0",
            "-map",
            "[aout]",
            "-c:v",
            "copy",
            "-c:a",
            "aac",
            "-shortest",
        ])
        .arg(&av_mp4)
        .status()
        .expect("mux pulsed bass audio");
    assert!(st.success(), "ffmpeg mux pulsed bass failed");

    // 2. Run audio-keys targeting bloom intensity (params0[0]).
    let beat_json = tmp.path().join("beat.json");
    let ak = run_cli(&[
        "audio-keys",
        av_mp4.to_str().unwrap(),
        "--preset",
        "bloom",
        "--slot",
        "params0",
        "--component",
        "0",
        "--band",
        "bass",
        "--min",
        "0.0",
        "--max",
        "2.0",
        "--out",
        beat_json.to_str().unwrap(),
        "--json",
    ]);
    assert!(
        ak.status.success(),
        "audio-keys failed: {}",
        String::from_utf8_lossy(&ak.stderr)
    );
    let ak_rep: Value = serde_json::from_slice(&ak.stdout).unwrap();
    assert_eq!(ak_rep["schema_version"].as_u64(), Some(1));
    assert_eq!(ak_rep["frame_count"].as_u64(), Some(24));
    assert!(
        ak_rep["keyframe_count"].as_u64().unwrap() < 24,
        "expected RDP simplification to emit fewer than 24 keyframes: {ak_rep}"
    );

    // 3. Drive bloom --still 4 (loud) vs --still 20 (quiet).
    let loud_png = tmp.path().join("loud.png");
    let quiet_png = tmp.path().join("quiet.png");
    for (frame, out) in [("4", &loud_png), ("20", &quiet_png)] {
        let mut p_args = vec![
            "postprod",
            av_mp4.to_str().unwrap(),
            "--preset",
            "bloom",
            "--params",
            beat_json.to_str().unwrap(),
            "--still",
            frame,
            "--out",
            out.to_str().unwrap(),
        ];
        p_args.extend_from_slice(&flags);
        let res = run_cli(&p_args);
        assert!(
            res.status.success(),
            "postprod audio-keys --still {frame} failed: {}",
            String::from_utf8_lossy(&res.stderr)
        );
    }
    let luma_sum = |rgba: &[u8]| -> u64 {
        rgba.as_chunks::<4>()
            .0
            .iter()
            .map(|p| p[0] as u64 + p[1] as u64 + p[2] as u64)
            .sum()
    };
    let (_, _, loud_rgba) = decode_png(&loud_png);
    let (_, _, quiet_rgba) = decode_png(&quiet_png);
    assert!(
        luma_sum(&loud_rgba) > luma_sum(&quiet_rgba),
        "expected loud bass frame 4 to bloom brighter than quiet frame 20"
    );
}

#[test]
fn render_inline_postprod_and_gbuffer_shader_work_in_vram() {
    let doc = doctor_json();
    if doc["gpu"]["available"].as_bool() != Some(true) {
        eprintln!("skipping inline postprod/G-buffer test: no Vulkan adapter");
        return;
    }
    let flags = crate::common::backend_flags(&doc);
    let tmp = TempDir::new("inline-post-gbuf");

    // 1. Plain guide still vs inline --post-preset cinematic-grade.
    let base_png = tmp.path().join("base.png");
    let graded_png = tmp.path().join("graded.png");
    let mut b_args = vec![
        "render",
        "examples/starter.luau",
        "--still",
        "0",
        "--width",
        "320",
        "--height",
        "180",
        "--out",
        base_png.to_str().unwrap(),
    ];
    b_args.extend_from_slice(&flags);
    assert!(run_cli(&b_args).status.success());

    let mut g_args = vec![
        "render",
        "examples/starter.luau",
        "--still",
        "0",
        "--width",
        "320",
        "--height",
        "180",
        "--post-preset",
        "cinematic-grade",
        "--out",
        graded_png.to_str().unwrap(),
        "--json",
    ];
    g_args.extend_from_slice(&flags);
    let g_res = run_cli(&g_args);
    assert!(
        g_res.status.success(),
        "inline preset failed: {}",
        String::from_utf8_lossy(&g_res.stderr)
    );
    let g_rep: Value = serde_json::from_slice(&g_res.stdout).unwrap();
    assert!(g_rep["post_passes"].as_u64().unwrap_or(0) >= 1);
    assert_eq!(g_rep["post_uses_gbuffer"].as_bool(), Some(false));
    let (_, _, base_rgba) = decode_png(&base_png);
    let (_, _, graded_rgba) = decode_png(&graded_png);
    let diff = crate::common::mean_abs_rgb_diff(&base_rgba, &graded_rgba);
    assert!(
        diff > 3.0,
        "expected inline grade diff > 3.0, got {diff:.2}"
    );

    // 2. G-buffer shader reading linear metres depth_tex + normal_tex + matte_tex directly in VRAM.
    let gbuf_wgsl = tmp.path().join("gbuf_debug.wgsl");
    std::fs::write(
        &gbuf_wgsl,
        r#"@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;
@group(0) @binding(4) var depth_tex: texture_2d<f32>;
@group(0) @binding(5) var normal_tex: texture_2d<f32>;
@group(0) @binding(6) var matte_tex: texture_2d<f32>;

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    let d = textureSample(depth_tex, src_samp, uv);
    let n = textureSample(normal_tex, src_samp, uv);
    let m = textureSample(matte_tex, src_samp, uv);
    let dist_vis = clamp(d.r / 40.0, 0.0, 1.0) * d.b;
    return vec4<f32>(dist_vis, n.g * d.b, max(m.r, m.g) * d.b, 1.0);
}
"#,
    )
    .unwrap();

    // validate --shader must accept bindings 4..=6 and report uses_gbuffer=true.
    let v_res = run_cli(&[
        "validate",
        "--shader",
        gbuf_wgsl.to_str().unwrap(),
        "--json",
    ]);
    assert!(
        v_res.status.success(),
        "validate gbuf shader failed: {}",
        String::from_utf8_lossy(&v_res.stderr)
    );
    let v_rep: Value = serde_json::from_slice(&v_res.stdout).unwrap();
    assert_eq!(v_rep["uses_gbuffer"].as_bool(), Some(true));
    assert_eq!(v_rep["uses_depth_tex"].as_bool(), Some(true));
    assert_eq!(v_rep["uses_normal_tex"].as_bool(), Some(true));
    assert_eq!(v_rep["uses_matte_tex"].as_bool(), Some(true));

    let gbuf_png = tmp.path().join("gbuf_out.png");
    let mut gb_args = vec![
        "render",
        "examples/starter.luau",
        "--still",
        "0",
        "--width",
        "320",
        "--height",
        "180",
        "--post-shader",
        gbuf_wgsl.to_str().unwrap(),
        "--out",
        gbuf_png.to_str().unwrap(),
        "--json",
    ];
    gb_args.extend_from_slice(&flags);
    let gb_res = run_cli(&gb_args);
    assert!(
        gb_res.status.success(),
        "inline gbuf shader failed: {}",
        String::from_utf8_lossy(&gb_res.stderr)
    );
    let gb_rep: Value = serde_json::from_slice(&gb_res.stdout).unwrap();
    assert_eq!(gb_rep["post_uses_gbuffer"].as_bool(), Some(true));

    let (_, _, gb_rgba) = decode_png(&gbuf_png);
    // Top sky pixel (10, 5) has d.b == 0 -> output should be black.
    let sky_off = (5 * 320 + 10) * 4;
    assert_eq!(&gb_rgba[sky_off..sky_off + 3], &[0, 0, 0]);
    // Geometry pixels across the frame must have non-zero depth/normal/matte channels.
    let lit_geom_px = gb_rgba
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[0] > 20 && p[1] > 40)
        .count();
    assert!(
        lit_geom_px > 500,
        "expected geometry pixels with linear metres depth + normal, got {lit_geom_px}"
    );

    // 3. Standalone `postprod` must reject G-buffer shaders with an actionable hint.
    let rejected = run_cli(&[
        "postprod",
        base_png.to_str().unwrap(),
        "--shader",
        gbuf_wgsl.to_str().unwrap(),
        "--out",
        tmp.path().join("bad.png").to_str().unwrap(),
    ]);
    assert!(!rejected.status.success());
    let stderr = String::from_utf8_lossy(&rejected.stderr);
    assert!(
        stderr.contains("render") && stderr.contains("--post-shader"),
        "expected actionable hint in stderr, got: {stderr}"
    );

    // 4. Combining --post-preset with --cpu-raster must fail cleanly.
    let cpu_err = run_cli(&[
        "render",
        "examples/starter.luau",
        "--still",
        "0",
        "--cpu-raster",
        "--post-preset",
        "cinematic-grade",
        "--out",
        tmp.path().join("cpu_post.png").to_str().unwrap(),
    ]);
    assert!(!cpu_err.status.success());
}
