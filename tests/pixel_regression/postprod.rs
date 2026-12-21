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
