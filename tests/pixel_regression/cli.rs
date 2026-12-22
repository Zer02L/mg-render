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

#[test]
fn validate_portrait_odd_still_and_json_errors() {
    let tmp = TempDir::new("wave1-cli");
    let portrait_scene = tmp.path().join("portrait.luau");
    std::fs::write(
        &portrait_scene,
        r#"
return {
    fps = 24,
    width = 1080,
    height = 1920,
    shots = {
        {
            name = "tall",
            frames = 12,
            stage = function(scene, beat)
                scene:ground(20, 0x889098, 0, 1.0)
                scene:group(LEAD)
                scene:box(vec(mix(-3.5, 0.0, beat.u), 0.9, 0), vec(0.8, 1.8, 0.6), 0xff511b)
                scene:camera(vec(0, 1.6, 8.0), vec(0, 0.9, 0), 35)
            end,
        },
    },
}
"#,
    )
    .unwrap();

    let v_out = run_cli(&["validate", portrait_scene.to_str().unwrap(), "--json"]);
    assert!(
        v_out.status.success(),
        "portrait validate failed: {}",
        String::from_utf8_lossy(&v_out.stderr)
    );
    let vr: Value = serde_json::from_slice(&v_out.stdout).expect("parse validate json");
    assert_eq!(vr["width"].as_u64(), Some(1080));
    assert_eq!(vr["height"].as_u64(), Some(1920));
    assert!(vr["suggested_depth_range"].is_array());
    let notes = vr["framing"][0]["notes"].as_array().unwrap();
    assert!(
        notes
            .iter()
            .any(|n| n.as_str().unwrap_or("").contains("first frame")),
        "expected first-frame clipping/visibility note in portrait framing, got: {notes:?}"
    );

    // Odd resolution allowed for --still (not video).
    let odd_png = tmp.path().join("odd.png");
    let odd_out = run_cli(&[
        "render",
        "examples/starter.luau",
        "--still",
        "0",
        "--width",
        "321",
        "--height",
        "181",
        "--cpu-raster",
        "--out",
        odd_png.to_str().unwrap(),
    ]);
    assert!(
        odd_out.status.success(),
        "odd --still should succeed: {}",
        String::from_utf8_lossy(&odd_out.stderr)
    );
    let (ow, oh, _) = decode_png(&odd_png);
    assert_eq!((ow, oh), (321, 181));

    // Error with --json emits structured JSON to stdout AND preserves stderr message.
    let err_out = run_cli(&["validate", "/nonexistent/scene.luau", "--json"]);
    assert!(!err_out.status.success());
    assert!(!err_out.stderr.is_empty());
    let ev: Value = serde_json::from_slice(&err_out.stdout).expect("structured json error");
    assert_eq!(ev["ok"].as_bool(), Some(false));
    assert_eq!(ev["schema_version"].as_u64(), Some(1));
    assert!(ev["error"].as_str().is_some());
}

#[test]
fn validate_shader_abi_and_parallel_all_frames() {
    let tmp = TempDir::new("wave5-cli");
    let fx_ok = tmp.path().join("ok.wgsl");
    std::fs::write(
        &fx_ok,
        r#"@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    return textureSample(src_tex, src_samp, uv);
}
"#,
    )
    .unwrap();
    let ok_out = run_cli(&["validate", "--shader", fx_ok.to_str().unwrap(), "--json"]);
    assert!(
        ok_out.status.success(),
        "validate --shader failed: {}",
        String::from_utf8_lossy(&ok_out.stderr)
    );
    let rep: Value = serde_json::from_slice(&ok_out.stdout).unwrap();
    assert_eq!(rep["schema_version"].as_u64(), Some(1));
    assert_eq!(rep["ok"].as_bool(), Some(true));
    assert_eq!(rep["uniform_bytes"].as_u64(), Some(160));

    let fx_bad = tmp.path().join("bad.wgsl");
    std::fs::write(&fx_bad, "const a = 1;\nnot wgsl\n").unwrap();
    let bad_out = run_cli(&["validate", "--shader", fx_bad.to_str().unwrap()]);
    assert!(!bad_out.status.success());
    let stderr = String::from_utf8_lossy(&bad_out.stderr);
    assert!(
        stderr.contains("bad.wgsl:2:"),
        "expected user-relative line 2 error, got: {stderr}"
    );

    // Compare parallel validate --all-frames --jobs 4 vs --jobs 1.
    let v1 = run_cli(&[
        "validate",
        "examples/courier_run.luau",
        "--all-frames",
        "--jobs",
        "1",
        "--json",
    ]);
    let v4 = run_cli(&[
        "validate",
        "examples/courier_run.luau",
        "--all-frames",
        "--jobs",
        "4",
        "--json",
    ]);
    assert!(v1.status.success() && v4.status.success());
    let j1: Value = serde_json::from_slice(&v1.stdout).unwrap();
    let j4: Value = serde_json::from_slice(&v4.stdout).unwrap();
    assert_eq!(j1["schema_version"].as_u64(), Some(1));
    assert_eq!(j4["schema_version"].as_u64(), Some(1));
    assert_eq!(j1["shots"], j4["shots"]);
    assert_eq!(j1["framing"], j4["framing"]);
    assert_eq!(j1["suggested_depth_range"], j4["suggested_depth_range"]);
}

#[test]
fn presets_cli_find_show_extract_and_validate() {
    let list_out = run_cli(&["presets", "--json"]);
    assert!(
        list_out.status.success(),
        "presets failed: {}",
        String::from_utf8_lossy(&list_out.stderr)
    );
    let list_json: Value = serde_json::from_slice(&list_out.stdout).expect("parse presets json");
    assert_eq!(list_json["schema_version"].as_u64(), Some(1));
    assert_eq!(list_json["total"].as_u64(), Some(13));

    let find_out = run_cli(&["presets", "--find", "halation grain", "--json"]);
    assert!(find_out.status.success());
    let find_json: Value = serde_json::from_slice(&find_out.stdout).unwrap();
    assert_eq!(find_json["presets"][0]["name"].as_str(), Some("film-print"));

    let show_out = run_cli(&["presets", "--show", "film-print", "--json"]);
    assert!(show_out.status.success());
    let show_json: Value = serde_json::from_slice(&show_out.stdout).unwrap();
    assert_eq!(show_json["schema_version"].as_u64(), Some(1));
    assert_eq!(show_json["name"].as_str(), Some("film-print"));
    assert!(show_json["risk"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(show_json["check"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(show_json["bypass"].as_str().is_some_and(|s| !s.is_empty()));
    assert_eq!(show_json["passes"].as_array().unwrap().len(), 3);

    let tmp = TempDir::new("presets-extract");
    let out_dir = tmp.path().join("film-print");
    let extract_args = [
        "presets",
        "--extract",
        "film-print",
        "--out",
        out_dir.to_str().unwrap(),
        "--json",
    ];
    let ex_out = run_cli(&extract_args);
    assert!(
        ex_out.status.success(),
        "presets --extract failed: {}",
        String::from_utf8_lossy(&ex_out.stderr)
    );
    let ex_json: Value = serde_json::from_slice(&ex_out.stdout).unwrap();
    assert_eq!(ex_json["ok"].as_bool(), Some(true));
    assert!(out_dir.join("params.json").is_file());
    assert!(out_dir.join("recipe.json").is_file());

    // Overwrite protection refuses without --force and succeeds with --force.
    assert!(!run_cli(&extract_args).status.success());
    let mut force_args = extract_args.to_vec();
    force_args.push("--force");
    assert!(run_cli(&force_args).status.success());

    // Every extracted WGSL pass validates cleanly via `mg-render validate --shader`.
    for pass in show_json["passes"].as_array().unwrap() {
        let path = out_dir.join(pass.as_str().unwrap());
        let val_out = run_cli(&["validate", "--shader", path.to_str().unwrap(), "--json"]);
        assert!(
            val_out.status.success(),
            "extracted shader {} failed validation: {}",
            path.display(),
            String::from_utf8_lossy(&val_out.stderr)
        );
    }

    // Also verify selective-recolor extracts and validates all 3 passes cleanly.
    let rec_dir = tmp.path().join("selective-recolor");
    let rec_ex = run_cli(&[
        "presets",
        "--extract",
        "selective-recolor",
        "--out",
        rec_dir.to_str().unwrap(),
        "--json",
    ]);
    assert!(
        rec_ex.status.success(),
        "extract selective-recolor failed: {}",
        String::from_utf8_lossy(&rec_ex.stderr)
    );
    let rec_json: Value = serde_json::from_slice(&rec_ex.stdout).unwrap();
    for pass in [
        "recolor_bloom_h.wgsl",
        "recolor_bloom_v.wgsl",
        "recolor_composite.wgsl",
    ] {
        let p = rec_dir.join(pass);
        assert!(p.is_file(), "missing extracted shader {}", p.display());
        let val = run_cli(&["validate", "--shader", p.to_str().unwrap(), "--json"]);
        assert!(
            val.status.success(),
            "extracted {} failed validation: {}",
            pass,
            String::from_utf8_lossy(&val.stderr)
        );
    }
    assert!(rec_json["files"].as_array().unwrap().len() == 5);
}

#[test]
fn render_temporal_audit_detects_anomalies_and_skips_control_passes() {
    let tmp = TempDir::new("audit-cli");

    // 1. Normal visual render produces audit report with no review flags.
    let ok_mp4 = tmp.path().join("ok.mp4");
    let ok_out = run_cli(&[
        "render",
        "examples/starter.luau",
        "--frames",
        "12",
        "--width",
        "160",
        "--height",
        "90",
        "--cpu-raster",
        "--no-video",
        "--json",
        "--out",
        ok_mp4.to_str().unwrap(),
    ]);
    assert!(
        ok_out.status.success(),
        "audit starter render failed: {}",
        String::from_utf8_lossy(&ok_out.stderr)
    );
    let ok_json: Value = serde_json::from_slice(&ok_out.stdout).unwrap();
    assert_eq!(ok_json["audit"]["shots"].as_array().unwrap().len(), 1);
    assert!(
        ok_json["audit"]["review_flags"]
            .as_array()
            .unwrap()
            .is_empty(),
        "unexpected audit flags on starter scene: {}",
        ok_json["audit"]["review_flags"]
    );

    // 2. Control-only pass (matte) skips visual temporal audit.
    let matte_mp4 = tmp.path().join("matte.mp4");
    let matte_out = run_cli(&[
        "render",
        "examples/starter.luau",
        "--frames",
        "6",
        "--width",
        "160",
        "--height",
        "90",
        "--pass",
        "matte",
        "--cpu-raster",
        "--no-video",
        "--json",
        "--out",
        matte_mp4.to_str().unwrap(),
    ]);
    assert!(matte_out.status.success());
    let matte_json: Value = serde_json::from_slice(&matte_out.stdout).unwrap();
    assert!(
        matte_json.get("audit").is_none() || matte_json["audit"].is_null(),
        "control-only matte pass should omit temporal audit"
    );

    // 3. Synthetic 2-shot scene triggering black_frame, held_frames, motion_spike, and weak_cut.
    let bad_scene = tmp.path().join("anomalies.luau");
    std::fs::write(
        &bad_scene,
        r#"
return {
    fps = 24,
    shots = {
        {
            name = "faulty",
            frames = 12,
            stage = function(scene, beat)
                scene:sky(0x404040, 0x404040, vec(0, 1, 0), 90)
                scene:camera(vec(0, 1.5, 5), vec(0, 1.5, 0), 35)
                scene:group(LEAD)
                local f = beat.local_frame
                if f == 2 then
                    scene:box(vec(0, 1.5, 2.0), vec(20, 20, 0.2), ink(0x000000))
                elseif f == 11 then
                    scene:box(vec(0, 1.5, 2.0), vec(20, 20, 0.2), ink(0xffffff))
                elseif f == 0 then
                    scene:box(vec(0, 1.5, 2.0), vec(20, 20, 0.2), ink(0x484848))
                else
                    scene:box(vec(0, 1.5, 2.0), vec(20, 20, 0.2), ink(0x505050))
                end
            end,
        },
        {
            name = "weak-cut",
            frames = 6,
            stage = function(scene, beat)
                scene:sky(0x404040, 0x404040, vec(0, 1, 0), 90)
                scene:camera(vec(0, 1.5, 5), vec(0, 1.5, 0), 35)
                scene:group(LEAD)
                local f = beat.local_frame
                if f == 0 then
                    scene:box(vec(0, 1.5, 2.0), vec(20, 20, 0.2), ink(0xffffff))
                else
                    local v = 220 - f * 20
                    local col = v * 65536 + v * 256 + v
                    scene:box(vec(0, 1.5, 2.0), vec(20, 20, 0.2), ink(col))
                end
            end,
        },
    },
}
"#,
    )
    .unwrap();
    let bad_mp4 = tmp.path().join("bad.mp4");
    let bad_out = run_cli(&[
        "render",
        bad_scene.to_str().unwrap(),
        "--width",
        "160",
        "--height",
        "90",
        "--cpu-raster",
        "--no-video",
        "--json",
        "--out",
        bad_mp4.to_str().unwrap(),
    ]);
    assert!(
        bad_out.status.success(),
        "anomaly scene render failed: {}",
        String::from_utf8_lossy(&bad_out.stderr)
    );
    let bad_json: Value = serde_json::from_slice(&bad_out.stdout).unwrap();
    let flags = bad_json["audit"]["review_flags"].as_array().unwrap();
    let kinds: Vec<&str> = flags.iter().filter_map(|f| f["kind"].as_str()).collect();
    for expected in ["black_frame", "held_frames", "motion_spike", "weak_cut"] {
        assert!(
            kinds.contains(&expected),
            "expected review flag {expected:?}, got: {flags:?}"
        );
    }
}
