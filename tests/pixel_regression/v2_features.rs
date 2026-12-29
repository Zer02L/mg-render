use serde_json::Value;

#[cfg(feature = "overlay-2d")]
use super::common::decode_png;
#[cfg(all(feature = "overlay-2d", feature = "audio-mix"))]
use super::common::doctor_json;
use super::common::{TempDir, run_cli};

#[test]
fn capabilities_json_reports_v2_features_and_templates() {
    let out = run_cli(&["capabilities", "--json"]);
    assert!(
        out.status.success(),
        "capabilities failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: Value = serde_json::from_slice(&out.stdout).expect("parse capabilities json");
    assert_eq!(v["schema_version"], 1);
    let templates = v["templates"].as_array().expect("templates array");
    assert!(templates.len() >= 5);
    let passes = v["passes"].as_array().expect("passes array");
    assert_eq!(passes.len(), 7);
    let transitions = v["transition_types"].as_array().expect("transitions array");
    assert!(transitions.iter().any(|t| t == "crossfade"));
}

#[test]
fn all_new_templates_validate_cleanly() {
    let dir = TempDir::new("templates");
    let dir_s = dir.path().to_str().unwrap();
    for tpl in [
        "3d-guide",
        "explainer",
        "reel-9x16",
        "storyboard",
        "product-showcase",
    ] {
        let name = format!("t_{}", tpl.replace('-', "_"));
        let new_out = run_cli(&["new", &name, "--dir", dir_s, "--template", tpl]);
        assert!(
            new_out.status.success(),
            "new --template {tpl} failed: {}",
            String::from_utf8_lossy(&new_out.stderr)
        );
        let scene_path = dir.path().join(format!("{name}.luau"));
        let val_out = run_cli(&["validate", scene_path.to_str().unwrap(), "--json"]);
        assert!(
            val_out.status.success(),
            "validate template {tpl} failed: {}",
            String::from_utf8_lossy(&val_out.stderr)
        );
        let rep: Value = serde_json::from_slice(&val_out.stdout).expect("parse validate json");
        assert_eq!(rep["ok"], true, "template {tpl} should validate ok");
    }
}

#[cfg(feature = "overlay-2d")]
#[test]
fn overlay_renders_only_on_visual_guide_clean_not_control_passes() {
    let dir = TempDir::new("overlay-isolation");
    let scene_plain = dir.path().join("plain.luau");
    let scene_ov = dir.path().join("with_ov.luau");
    let base = r#"
return {
    fps = 24,
    shots = {
        {
            name = "s1",
            frames = 12,
            stage = function(scene, beat)
                scene:sky(0x1e293b, 0x0f172a, vec(0.5, 0.8, 0.4), 60)
                scene:ground(40, 0x334155, 0, 0)
                scene:group(LEAD)
                scene:box(vec(0, 1, 0), vec(1.5, 2, 1.5), 0x3b82f6)
                scene:camera(vec(0, 2.0, 6.0), vec(0, 1.0, 0), 35)
            end,
"#;
    std::fs::write(&scene_plain, format!("{base}\n        }},\n    }},\n}}\n")).unwrap();
    std::fs::write(
        &scene_ov,
        format!(
            "{base}
            overlay = function(ui, _beat)
                ui:panel({{ x = 0, y = 0, w = 240, h = 120, bg = 0xFFFF0000 }}, function()
                    ui:text(\"Привет\", {{ size = 32, color = 0xFFFFFF }})
                end)
                ui:svg([[<svg viewBox=\"0 0 64 64\"><circle cx=\"32\" cy=\"32\" r=\"28\" fill=\"#00ff00\"/></svg>]], {{ x = 260, y = 10, w = 64, h = 64 }})
            end,
        }},
    }},
}}
"
        ),
    )
    .unwrap();

    let out_plain = dir.path().join("plain.png");
    let out_ov = dir.path().join("ov.png");
    for (sc, out) in [(&scene_plain, &out_plain), (&scene_ov, &out_ov)] {
        let res = run_cli(&[
            "render",
            sc.to_str().unwrap(),
            "--cpu-raster",
            "--still",
            "0",
            "--width",
            "480",
            "--height",
            "270",
            "--passes",
            "guide,matte,depth",
            "--out",
            out.to_str().unwrap(),
            "--force",
        ]);
        assert!(
            res.status.success(),
            "render failed: {}",
            String::from_utf8_lossy(&res.stderr)
        );
    }

    let (_, _, g_plain) = decode_png(&dir.path().join("plain-guide.png"));
    let (_, _, g_ov) = decode_png(&dir.path().join("ov-guide.png"));
    let (_, _, m_plain) = decode_png(&dir.path().join("plain-matte.png"));
    let (_, _, m_ov) = decode_png(&dir.path().join("ov-matte.png"));
    let (_, _, d_plain) = decode_png(&dir.path().join("plain-depth.png"));
    let (_, _, d_ov) = decode_png(&dir.path().join("ov-depth.png"));

    // Guide pass MUST show the red panel & green SVG circle.
    assert_ne!(g_plain, g_ov, "overlay must visibly affect guide pass");
    assert!(
        g_ov[0] > 230 && g_ov[1] < 25,
        "top-left pixel should be red overlay panel"
    );
    // Control passes MUST be byte-identical (zero overlay bleed).
    assert_eq!(m_plain, m_ov, "overlay must NOT contaminate matte pass");
    assert_eq!(d_plain, d_ov, "overlay must NOT contaminate depth pass");
}

#[cfg(all(feature = "overlay-2d", feature = "audio-mix"))]
#[test]
fn transitions_audio_mux_and_shot_cache_work_end_to_end() {
    let doc = doctor_json();
    if doc["ready_for_video"] != true {
        return;
    }
    let dir = TempDir::new("v2-e2e");
    // Create a 1-second stereo PCM WAV (voice + music).
    let sr = 48_000u32;
    let samples = sr as usize;
    let make_wav = |amp: f32, freq: f32, active_start: usize, active_end: usize| -> Vec<u8> {
        let data_bytes = (samples * 4) as u32;
        let mut out = Vec::with_capacity(44 + data_bytes as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&sr.to_le_bytes());
        out.extend_from_slice(&(sr * 4).to_le_bytes());
        out.extend_from_slice(&4u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_bytes.to_le_bytes());
        for i in 0..samples {
            let s = if i >= active_start && i < active_end {
                ((i as f32 * freq).sin() * amp * 32767.0) as i16
            } else {
                0
            };
            out.extend_from_slice(&s.to_le_bytes());
            out.extend_from_slice(&s.to_le_bytes());
        }
        out
    };
    std::fs::write(
        dir.path().join("voice.wav"),
        make_wav(0.5, 0.04, 8_000, 32_000),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("music.wav"),
        make_wav(0.3, 0.02, 0, samples),
    )
    .unwrap();

    // 1) Audio mux + ducking + crossfade transition.
    let sc_av = dir.path().join("av.luau");
    std::fs::write(
        &sc_av,
        r#"
return {
    fps = 24,
    audio = {
        { src = "voice.wav", role = "voice" },
        { src = "music.wav", role = "music", loop = true, duck = { depth_db = -14, curve = "equal_power" } },
    },
    shots = {
        {
            name = "red",
            frames = 12,
            stage = function(scene, beat)
                scene:sky(0xaa2222, 0x661111, vec(0.5, 0.8, 0.4), 60)
                scene:camera(vec(0, 1, 5), vec(0, 1, 0), 35)
            end,
        },
        {
            name = "blue",
            frames = 12,
            transition = { type = "crossfade", frames = 6 },
            stage = function(scene, beat)
                scene:sky(0x2244aa, 0x112266, vec(0.5, 0.8, 0.4), 60)
                scene:camera(vec(0, 1, 5), vec(0, 1, 0), 35)
            end,
        },
    },
}
"#,
    )
    .unwrap();
    let av_mp4 = dir.path().join("av.mp4");
    let res = run_cli(&[
        "render",
        sc_av.to_str().unwrap(),
        "--cpu-raster",
        "--width",
        "320",
        "--height",
        "180",
        "--out",
        av_mp4.to_str().unwrap(),
        "--json",
    ]);
    assert!(
        res.status.success(),
        "av render failed: {}",
        String::from_utf8_lossy(&res.stderr)
    );
    let rep: Value = serde_json::from_slice(&res.stdout).expect("parse render json");
    assert_eq!(rep["frame_count"], 24);
    let ffprobe_path = doc["ffmpeg"]["ffprobe_path"]
        .as_str()
        .expect("ffprobe_path");
    let probe = std::process::Command::new(ffprobe_path)
        .args([
            "-v",
            "error",
            "-select_streams",
            "a",
            "-show_entries",
            "stream=codec_name",
            "-of",
            "csv=p=0",
        ])
        .arg(&av_mp4)
        .output()
        .expect("run ffprobe");
    let acodec = String::from_utf8_lossy(&probe.stdout).trim().to_string();
    assert_eq!(
        acodec, "aac",
        "expected muxed AAC audio stream, got {acodec:?}"
    );

    // 2) Shot cache reuse on 2-shot non-transition scene.
    let sc_cache = dir.path().join("cached.luau");
    std::fs::write(
        &sc_cache,
        r#"
return {
    fps = 24,
    shots = {
        { name = "a", frames = 8, stage = function(scene, _) scene:sky(0x445566, 0x223344, vec(0,1,0), 60); scene:camera(vec(0,1,5), vec(0,1,0), 35) end },
        { name = "b", frames = 8, stage = function(scene, _) scene:sky(0x665544, 0x332211, vec(0,1,0), 60); scene:camera(vec(0,1,5), vec(0,1,0), 35) end },
    },
}
"#,
    )
    .unwrap();
    let cache_dir = dir.path().join("shot_cache");
    let c_mp4 = dir.path().join("cached.mp4");
    for pass_i in 0..2 {
        let cr = run_cli(&[
            "render",
            sc_cache.to_str().unwrap(),
            "--cpu-raster",
            "--width",
            "320",
            "--height",
            "180",
            "--cache",
            cache_dir.to_str().unwrap(),
            "--out",
            c_mp4.to_str().unwrap(),
            "--force",
            "--json",
        ]);
        assert!(
            cr.status.success(),
            "cache run #{pass_i} failed: {}",
            String::from_utf8_lossy(&cr.stderr)
        );
        if pass_i == 1 {
            let err = String::from_utf8_lossy(&cr.stderr);
            assert!(
                err.contains("2/2 shot(s) reused"),
                "expected 2/2 cache hits on second run, got: {err}"
            );
        }
    }
}
