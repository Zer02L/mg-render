use serde_json::Value;

use crate::common::{TempDir, backend_flags, decode_png, doctor_json, run_cli};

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
