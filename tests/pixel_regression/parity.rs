use serde_json::Value;
use std::process::Command;

use crate::common::{
    TempDir, backend_flags, bin, count_color_near, decode_png, doctor_json,
    expected_starter_ball_center, find_orange_centroid, mean_abs_rgb_diff, run_cli,
};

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
