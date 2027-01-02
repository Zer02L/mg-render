use serde_json::Value;

use crate::common::{TempDir, run_cli};

#[test]
fn p1_batch_render_reuses_renderer_and_blocks_traversal() {
    let dir = TempDir::new("p1-batch");
    let scene = dir.path().join("var_scene.luau");
    std::fs::write(
        &scene,
        r#"
return {
    fps = 24,
    width = 320,
    height = 180,
    shots = {{
        name = "s1",
        frames = 4,
        stage = function(scene, beat)
            scene:sky(0x111827, 0x1e293b, vec(0.5, 0.8, 0.4), 60)
            scene:ground(20, 0x334155, 0)
            scene:group(LEAD)
            local color = var("color", 0xff5500)
            scene:ball(vec(0, 0.7, 0), 0.7, color, 16)
            scene:camera(vec(0, 1.5, 5.0), vec(0, 0.7, 0), 40)
        end,
    }},
}
"#,
    )
    .unwrap();

    let rows = dir.path().join("rows.json");
    std::fs::write(
        &rows,
        r#"[
  { "name": "red", "color": 16724736 },
  { "name": "blue", "color": 39423 }
]"#,
    )
    .unwrap();

    let out_tmpl = dir.path().join("out-{name}.mp4");
    let out = run_cli(&[
        "render",
        scene.to_str().unwrap(),
        "--cpu-raster",
        "--batch",
        rows.to_str().unwrap(),
        "--out",
        out_tmpl.to_str().unwrap(),
        "--json",
    ]);
    assert!(
        out.status.success(),
        "batch failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let rep: Value = serde_json::from_slice(&out.stdout).expect("batch json");
    assert_eq!(rep["ok"], true);
    assert_eq!(rep["total"], 2);
    assert_eq!(rep["succeeded"], 2);
    assert_eq!(rep["reused_renderer"], true);
    let sha_a = rep["items"][0]["video_sha256"].as_str().unwrap();
    let sha_b = rep["items"][1]["video_sha256"].as_str().unwrap();
    assert_ne!(sha_a, sha_b, "batch rows must produce distinct videos");

    // Path traversal inside row token must be rejected before rendering.
    let bad_rows = dir.path().join("bad_rows.json");
    std::fs::write(&bad_rows, r#"[{ "name": "../escape", "color": 100 }]"#).unwrap();
    let bad = run_cli(&[
        "render",
        scene.to_str().unwrap(),
        "--cpu-raster",
        "--no-video",
        "--batch",
        bad_rows.to_str().unwrap(),
        "--out",
        out_tmpl.to_str().unwrap(),
    ]);
    assert!(!bad.status.success(), "traversal token must fail");
}

#[test]
fn p1_catalog_lists_adds_and_validates_blocks() {
    let dir = TempDir::new("p1-catalog");
    let list_out = run_cli(&["catalog", "--tag", "overlay", "--json"]);
    assert!(
        list_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&list_out.stderr)
    );
    let list_rep: Value = serde_json::from_slice(&list_out.stdout).expect("catalog json");
    assert!(list_rep["total"].as_u64().unwrap() >= 3);

    let blocks_dir = dir.path().join("blocks");
    let add_out = run_cli(&[
        "add",
        "lower-third",
        "--dir",
        blocks_dir.to_str().unwrap(),
        "--json",
    ]);
    assert!(
        add_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&add_out.stderr)
    );
    let add_rep: Value = serde_json::from_slice(&add_out.stdout).expect("add json");
    assert_eq!(add_rep["ok"], true);
    assert!(blocks_dir.join("lower_third.luau").is_file());

    // Refuse overwrite without --force.
    let dup = run_cli(&["add", "lower-third", "--dir", blocks_dir.to_str().unwrap()]);
    assert!(
        !dup.status.success(),
        "must refuse overwrite without --force"
    );

    // Verify installed block loads cleanly via sandboxed include() and renders overlay.
    let scene = dir.path().join("uses_block.luau");
    std::fs::write(
        &scene,
        r#"
local lt = include("blocks/lower_third.luau")
return {
    fps = 24,
    width = 640,
    height = 360,
    shots = {{
        name = "s1",
        frames = 12,
        stage = function(scene, beat)
            scene:sky(0x111827, 0x0f172a, vec(0.5, 0.8, 0.4), 60)
            scene:ground(20, 0x334155, 0)
            scene:group(LEAD)
            scene:ball(vec(0, 0.7, 0), 0.7, 0x38bdf8, 12)
            scene:camera(vec(0, 1.5, 5), vec(0, 0.7, 0), 40)
        end,
    }},
    overlay = function(ui, beat)
        lt.draw(ui, beat.u, { title = "Ada", subtitle = "Engine" })
    end,
}
"#,
    )
    .unwrap();
    let val = run_cli(&["validate", scene.to_str().unwrap(), "--json"]);
    assert!(
        val.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&val.stderr)
    );
    let vrep: Value = serde_json::from_slice(&val.stdout).expect("validate json");
    let warns = vrep["warnings"].as_array().expect("warnings");
    assert!(warns.is_empty(), "block overlay warnings: {warns:?}");
}

#[cfg(feature = "overlay-2d")]
#[test]
fn p1_validate_emits_2d_overlay_qa_findings() {
    let dir = TempDir::new("p1-overlay-qa");
    let scene = dir.path().join("bad_overlay.luau");
    std::fs::write(
        &scene,
        r##"
return {
    fps = 24,
    width = 1280,
    height = 720,
    shots = {{
        name = "s1",
        frames = 6,
        stage = function(scene, beat)
            scene:ground(20, 0x334155, 0)
            scene:group(LEAD)
            scene:ball(vec(0, 0.7, 0), 0.7, 0xff5500, 12)
            scene:camera(vec(0, 1.5, 5), vec(0, 0.7, 0), 40)
        end,
    }},
    overlay = function(ui, beat)
        ui:panel({ x = 8, y = 8, pad = 6, bg = "#666666ff" }, function()
            ui:text("Low contrast edge", { size = 18, color = 0x777777 })
        end)
    end,
}
"##,
    )
    .unwrap();

    let out = run_cli(&["validate", scene.to_str().unwrap(), "--json"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let rep: Value = serde_json::from_slice(&out.stdout).expect("validate json");
    let qa = rep["overlay_qa"].as_array().expect("overlay_qa array");
    let codes: Vec<&str> = qa.iter().filter_map(|v| v["code"].as_str()).collect();
    assert!(codes.contains(&"outside_title_safe"), "codes: {codes:?}");
    assert!(codes.contains(&"low_contrast"), "codes: {codes:?}");
}

#[test]
fn p1_transparent_png_seq_and_beats_cli() {
    let dir = TempDir::new("p1-alpha-beats");
    let scene = dir.path().join("alpha.luau");
    std::fs::write(
        &scene,
        r#"
return {
    fps = 24,
    width = 320,
    height = 180,
    shots = {{
        name = "s1",
        frames = 3,
        stage = function(scene, beat)
            scene:group(LEAD)
            scene:ball(vec(0, 0.0, 0), 0.9, 0xff5500, 16)
            scene:camera(vec(0, 0.0, 5.0), vec(0, 0.0, 0), 45)
        end,
    }},
}
"#,
    )
    .unwrap();

    // --transparent must reject non-alpha video codec.
    let bad = run_cli(&[
        "render",
        scene.to_str().unwrap(),
        "--cpu-raster",
        "--transparent",
        "--codec",
        "h264",
    ]);
    assert!(!bad.status.success());

    let seq_dir = dir.path().join("frames");
    let out = run_cli(&[
        "render",
        scene.to_str().unwrap(),
        "--cpu-raster",
        "--transparent",
        "--codec",
        "png-seq",
        "--out",
        seq_dir.to_str().unwrap(),
        "--json",
    ]);
    assert!(
        out.status.success(),
        "png-seq failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let rep: Value = serde_json::from_slice(&out.stdout).expect("png-seq json");
    assert_eq!(rep["encoder"], "png-seq");
    assert!(seq_dir.join("frame_000001.png").is_file());
    assert!(seq_dir.join("frame_000003.png").is_file());

    // Corner pixel must be transparent (alpha=0), center ball pixel opaque (alpha=255).
    let (w, h, px) = mg_render::inspect::read_png_rgba(&seq_dir.join("frame_000001.png")).unwrap();
    assert_eq!((w, h), (320, 180));
    assert_eq!(px[3], 0, "top-left sky pixel must be transparent");
    let center_idx = ((h as usize / 2) * w as usize + (w as usize / 2)) * 4;
    assert_eq!(
        px[center_idx + 3],
        255,
        "center object pixel must be opaque"
    );

    // Verify `mg-render beats` on a synthesized 120 BPM WAV (6 seconds).
    let wav = dir.path().join("click120.wav");
    write_click_wav_120bpm(&wav);
    let beats_out = run_cli(&["beats", wav.to_str().unwrap(), "--fps", "24", "--json"]);
    assert!(
        beats_out.status.success(),
        "beats failed: {}",
        String::from_utf8_lossy(&beats_out.stderr)
    );
    let brep: Value = serde_json::from_slice(&beats_out.stdout).expect("beats json");
    let bpm = brep["bpm"].as_f64().unwrap();
    assert!(
        (117.0..=123.0).contains(&bpm),
        "expected ~120 BPM, got {bpm}"
    );
    assert!(brep["beat_count"].as_u64().unwrap() >= 10);
}

fn write_click_wav_120bpm(path: &std::path::Path) {
    let sr = 44100u32;
    let total_samples = sr * 6;
    let data_bytes = total_samples * 2;
    let mut wav = Vec::with_capacity(44 + data_bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&sr.to_le_bytes());
    wav.extend_from_slice(&(sr * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    let step = sr / 2;
    for i in 0..total_samples {
        let p = i % step;
        let sample = if p < 600 {
            let env = 1.0 - p as f32 / 600.0;
            (env * (p as f32 * 0.35).sin() * 26000.0) as i16
        } else {
            0i16
        };
        wav.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(path, wav).unwrap();
}

#[test]
fn p2_vars_schema_compat_fixes_and_timeline_cli() {
    let dir = TempDir::new("p2-wave2");
    let scene = dir.path().join("schema_scene.luau");
    std::fs::write(
        &scene,
        r#"
return {
    fps = 24,
    width = 640,
    height = 360,
    bpm = 120,
    vars_schema = {
        speed = { type = "number", default = 1.0, min = 0.5, max = 3.0, description = "Motion speed" },
        accent = { type = "color", default = 0xff5500 },
    },
    shots = {
        {
            name = "intro",
            frames = 10,
            stage = function(scene, beat)
                scene:group(LEAD)
                scene:ball(vec(0, 0.5 * vars.speed, 0), 0.5, vars.accent, 12)
                scene:camera(vec(0, 1.5, 5.0), vec(0, 0.5, 0), 35)
            end,
        },
        {
            name = "cut_off_beat",
            frames = 14,
            stage = function(scene, beat)
                scene:group(LEAD)
                scene:box(vec(0, 0.5, 0), vec(1, 1, 1), vars.accent)
                scene:camera(vec(0, 1.5, 5.0), vec(0, 0.5, 0), 35)
            end,
        },
    },
}
"#,
    )
    .unwrap();

    // Out-of-range override must fail with actionable fix hint.
    let bad = run_cli(&[
        "validate",
        scene.to_str().unwrap(),
        "--set",
        "speed=9.0",
        "--json",
    ]);
    assert!(!bad.status.success());
    let bad_txt = String::from_utf8_lossy(&bad.stdout);
    let bad_err = String::from_utf8_lossy(&bad.stderr);
    assert!(
        bad_txt.contains("fix:") || bad_err.contains("fix:"),
        "expected fix hint on vars_schema error: stdout={bad_txt} stderr={bad_err}"
    );

    // Unknown var + off-beat cut emit structured compat_issues with fix hints.
    let val = run_cli(&[
        "validate",
        scene.to_str().unwrap(),
        "--set",
        "speed=2.0",
        "--set",
        "typo_key=1",
        "--json",
    ]);
    assert!(
        val.status.success(),
        "validate failed: {}",
        String::from_utf8_lossy(&val.stderr)
    );
    let vrep: Value = serde_json::from_slice(&val.stdout).expect("validate json");
    assert!(vrep["vars_schema"]["speed"]["min"].as_f64() == Some(0.5));
    let compat = vrep["compat_issues"]
        .as_array()
        .expect("compat_issues array");
    let codes: Vec<&str> = compat.iter().filter_map(|c| c["code"].as_str()).collect();
    assert!(codes.contains(&"unknown_var"), "compat codes: {codes:?}");
    assert!(codes.contains(&"beat_align"), "compat codes: {codes:?}");
    assert!(
        compat
            .iter()
            .all(|c| c["fix"].as_str().is_some_and(|s| !s.is_empty())),
        "all compat_issues must include fix hints: {compat:?}"
    );

    // `timeline --json` exposes shots, beat_start, and vars_schema in one call.
    let tl = run_cli(&["timeline", scene.to_str().unwrap(), "--json"]);
    assert!(
        tl.status.success(),
        "timeline failed: {}",
        String::from_utf8_lossy(&tl.stderr)
    );
    let trep: Value = serde_json::from_slice(&tl.stdout).expect("timeline json");
    assert_eq!(trep["total_frames"], 24);
    assert_eq!(trep["shots"].as_array().unwrap().len(), 2);
    assert!(trep["shots"][1]["beat_start"].as_f64().is_some());
    assert!(trep["vars_schema"]["accent"]["type"] == "color");
}
