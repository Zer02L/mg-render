use serde_json::Value;
use std::path::Path;
use std::process::Command;

use crate::common::{TempDir, backend_flags, doctor_json, run_cli, sha256_independent};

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
    let has_nvidia_gpu = doc["gpu"]["selected"]["is_fallback"].as_bool() != Some(true)
        && doc["gpu"]["selected"]["name"]
            .as_str()
            .is_some_and(|n| n.to_ascii_lowercase().contains("nvidia"));

    if has_nvenc {
        let nv_out = tmp.path().join("nvenc-1080.mp4");
        let mut args = vec![
            "render",
            "examples/starter.luau",
            "--frames",
            "24",
            "--hw",
            "nvenc",
            "--out",
            nv_out.to_str().unwrap(),
            "--json",
        ];
        if has_nvidia_gpu {
            args.extend_from_slice(&["--width", "1920", "--height", "1080"]);
        } else {
            args.push("--draft");
        }
        args.extend_from_slice(&flags);
        let out = run_cli(&args);
        assert!(
            out.status.success(),
            "nvenc render failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let rep: Value = serde_json::from_slice(&out.stdout).expect("parse nvenc json");
        if has_nvidia_gpu {
            assert_eq!(rep["encoder"].as_str(), Some("h264_nvenc"));
        } else {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let enc = rep["encoder"].as_str();
            assert!(
                enc == Some("h264_nvenc")
                    || (enc == Some("libx264") && stderr.contains("falling back to libx264")),
                "expected h264_nvenc or warned libx264 fallback without NVIDIA GPU, got enc={enc:?}, stderr={stderr}"
            );
        }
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
fn adaptive_jobs_stays_single_vm_on_light_gpu_scene() {
    let doc = doctor_json();
    if doc["gpu"]["available"].as_bool() != Some(true) {
        eprintln!("skipping adaptive_jobs GPU test: no Vulkan adapter");
        return;
    }
    let flags = backend_flags(&doc);
    let tmp = TempDir::new("adaptive_jobs");

    let auto_path = tmp.path().join("auto.mp4");
    let mut auto_args = vec![
        "render",
        "examples/starter.luau",
        "--frames",
        "48",
        "--width",
        "320",
        "--height",
        "180",
        "--no-video",
        "--out",
        auto_path.to_str().unwrap(),
        "--json",
    ];
    auto_args.extend_from_slice(&flags);
    let auto_out = run_cli(&auto_args);
    assert!(
        auto_out.status.success(),
        "adaptive jobs auto render failed: {}",
        String::from_utf8_lossy(&auto_out.stderr)
    );
    let auto_rep: Value = serde_json::from_slice(&auto_out.stdout).unwrap();
    assert_eq!(
        auto_rep["jobs"].as_u64(),
        Some(1),
        "expected adaptive --jobs to stay at 1 VM on light starter.luau GPU scene"
    );

    let j4_path = tmp.path().join("j4.mp4");
    let mut explicit_args = vec![
        "render",
        "examples/starter.luau",
        "--frames",
        "48",
        "--width",
        "320",
        "--height",
        "180",
        "--no-video",
        "--jobs",
        "4",
        "--out",
        j4_path.to_str().unwrap(),
        "--json",
    ];
    explicit_args.extend_from_slice(&flags);
    let exp_out = run_cli(&explicit_args);
    assert!(
        exp_out.status.success(),
        "explicit --jobs 4 render failed: {}",
        String::from_utf8_lossy(&exp_out.stderr)
    );
    let exp_rep: Value = serde_json::from_slice(&exp_out.stdout).unwrap();
    assert_eq!(
        exp_rep["jobs"].as_u64(),
        Some(4),
        "explicit --jobs 4 must be respected"
    );
}
