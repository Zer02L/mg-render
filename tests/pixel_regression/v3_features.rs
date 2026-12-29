use std::path::Path;
use std::time::Instant;

use mg_render::lua_rt::{SceneRuntime, ValidateConfig, parse_scene_vars};
use mg_render::postprod::all_presets;
use mg_render::scene::RenderPass;

use crate::common::{TempDir, run_cli};

fn run_json(args: &[&str]) -> serde_json::Value {
    let out = run_cli(args);
    assert!(
        out.status.success(),
        "cli failed: {:?}\nstderr: {}\nstdout: {}",
        args,
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    serde_json::from_slice(&out.stdout).expect("parse json stdout")
}

#[test]
fn deps_sha256_tracks_include_files() {
    let dir = TempDir::new("v3-deps-hash");
    let lib = dir.path().join("shared.luau");
    let scene = dir.path().join("main.luau");
    std::fs::write(&lib, "return { color = 0xff0000 }\n").unwrap();
    std::fs::write(
        &scene,
        r#"
local cfg = include("shared.luau")
return {
    fps = 24,
    shots = {{
        name = "s1",
        frames = 12,
        stage = function(scene, beat)
            scene:ball(vec(0, 1, 0), 1, cfg.color)
            scene:camera(vec(0, 1.5, 6), vec(0, 1, 0), 35)
        end,
    }},
}
"#,
    )
    .unwrap();

    let rt1 = SceneRuntime::load_file(&scene).unwrap();
    let h1 = rt1.asset_registry().deps_sha256();
    assert_ne!(h1, "none");

    std::fs::write(&lib, "return { color = 0x00ff00 }\n").unwrap();
    let rt2 = SceneRuntime::load_file(&scene).unwrap();
    let h2 = rt2.asset_registry().deps_sha256();
    assert_ne!(h1, h2, "deps_sha256 must change when include() changes");
}

#[test]
fn set_vars_and_beatgrid_and_validate_warnings() {
    let dir = TempDir::new("v3-vars-beat");
    let scene = dir.path().join("beat.luau");
    std::fs::write(
        &scene,
        r#"
return {
    fps = 24,
    bpm = 120,
    beats_per_bar = 4,
    audio = {
        { src = "missing.wav", at_beat = 4, gain_db = 30 },
    },
    shots = {
        {
            name = "s1",
            frames = 17,
            stage = function(scene, beat)
                local col = var("accent", 0xff5500)
                local scale = var("scale", 1.0)
                assert(beat.bpm == 120)
                assert(beat.bar >= 1)
                scene:ball(vec(0, 1, 0), scale, col)
                scene:camera(vec(0, 1.5, 6), vec(0, 1, 0), 35)
            end,
        },
        {
            name = "s2",
            frames = 12,
            stage = function(scene, beat)
                scene:box(vec(0, 1, 0), 1, var("accent", 0x00aaff))
                scene:camera(vec(0, 1.5, 6), vec(0, 1, 0), 35)
            end,
        },
    },
}
"#,
    )
    .unwrap();

    let vars = parse_scene_vars(&["accent=0x00ffaa".into(), "scale=0.8".into()]).unwrap();
    let mut rt = SceneRuntime::load_file_with_assets_and_vars(&scene, None, &vars).unwrap();
    assert!(rt.info.beat_grid.is_some());
    let rep = rt
        .validate(ValidateConfig {
            wgsl_ok: true,
            all_frames: false,
            width: None,
            height: None,
            jobs: None,
            elapsed_start: Instant::now(),
        })
        .unwrap();
    assert!(rep.ok);
    assert!(
        rep.warnings.iter().any(|w| w.contains("beat_align")),
        "expected beat_align warning: {:?}",
        rep.warnings
    );
    assert!(
        rep.warnings.iter().any(|w| w.contains("audio_missing")),
        "expected audio_missing warning: {:?}",
        rep.warnings
    );
    assert!(
        rep.warnings.iter().any(|w| w.contains("audio_sanity")),
        "expected audio_sanity warning: {:?}",
        rep.warnings
    );

    // Also test CLI --set on validate and render --still.
    let out_png = dir.path().join("still.png");
    let v = run_json(&[
        "render",
        scene.to_str().unwrap(),
        "--still",
        "0",
        "--cpu-raster",
        "--set",
        "accent=0x00ffaa",
        "--out",
        out_png.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(v["ok"], true);
    assert_eq!(v["vars"]["accent"], 0x00ffaa as f64);
    assert!(out_png.is_file());
}

#[test]
fn pbr_lathe_extrude_and_stateless_particles_work_on_cpu_and_are_deterministic() {
    let dir = TempDir::new("v3-geom-fx");
    let scene = dir.path().join("showcase.luau");
    std::fs::write(
        &scene,
        r#"
return {
    fps = 24,
    shots = {{
        name = "s1",
        frames = 24,
        stage = function(scene, beat)
            scene:shading("pbr")
            scene:sky(0xe8e1ce, 0x758596, vec(0.65, 0.83, 0.42), 90)
            scene:ground(40, 0x8d959b, 0)
            scene:group(LEAD)
            scene:lathe({{0.3, 0}, {0.6, 0.5}, {0.4, 1.2}, {0.5, 1.5}}, vec(-1.5, 0, 0), { segments = 16, color = 0x5aa392 })
            scene:extrude({{-0.5, -0.5}, {0.5, -0.5}, {0.7, 0.2}, {0, 0.7}, {-0.7, 0.2}}, 0.5, vec(1.5, 0.7, 0), { bevel = 0.08, color = 0xd9734e })
            scene:group(FX)
            scene:particles({ time = beat.time, count = 24, seed = 7, origin = vec(0, 0.5, 0), shape = "box", color = 0xffc857 })
            scene:particles({ time = beat.time, count = 16, seed = 9, origin = vec(0, 2.0, 0), velocity = vec(0, -3, 0), shape = "streak", color = 0x99d5ff })
            scene:camera(vec(0, 1.8, 6.5), vec(0, 0.8, 0), 35)
        end,
    }},
}
"#,
    )
    .unwrap();

    let mut rt = SceneRuntime::load_file(&scene).unwrap();
    rt.evaluate_frame(12, RenderPass::Guide).unwrap();
    let tris_a: Vec<_> = rt.scene_data().triangles.clone();
    let inst_a = rt.scene_data().instances.len();
    assert_eq!(inst_a, 2, "lathe + extrude should instance cleanly");
    assert!(!tris_a.is_empty(), "particles should emit triangles");

    // Jump to frame 0 then back to frame 12: O(1) seek must reproduce identical particles.
    rt.evaluate_frame(0, RenderPass::Guide).unwrap();
    rt.evaluate_frame(12, RenderPass::Guide).unwrap();
    let tris_b = &rt.scene_data().triangles;
    assert_eq!(tris_a.len(), tris_b.len());
    assert_eq!(tris_a[0].a, tris_b[0].a);
    assert_eq!(tris_a[0].color, tris_b[0].color);

    let out_png = dir.path().join("cpu.png");
    let v = run_json(&[
        "render",
        scene.to_str().unwrap(),
        "--still",
        "12",
        "--cpu-raster",
        "--width",
        "320",
        "--height",
        "180",
        "--out",
        out_png.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(v["ok"], true);
    assert!(out_png.is_file());
    assert!(Path::new(&v["still_path"].as_str().unwrap()).is_file());
}

#[test]
fn v3_presets_are_registered() {
    let names: Vec<&str> = all_presets().iter().map(|p| p.name).collect();
    for expected in [
        "gtao",
        "ssr",
        "sdf-raymarch",
        "volumetric-fog",
        "soft-smoke",
        "stylized-fire",
        "god-rays",
    ] {
        assert!(
            names.contains(&expected),
            "missing v3 preset {expected}; got {names:?}"
        );
    }
}
