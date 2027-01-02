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

#[test]
fn p0_presets_and_capabilities_flag_gbuffer_presets() {
    let presets = run_json(&["presets", "--json"]);
    let gbuf_from_presets: Vec<&str> = presets["presets"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["requires_gbuffer"] == true)
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        gbuf_from_presets,
        vec![
            "gtao",
            "ssr",
            "sdf-raymarch",
            "volumetric-fog",
            "soft-smoke",
            "ssgi",
            "dof"
        ]
    );

    let caps = run_json(&["capabilities", "--json"]);
    let gbuf_from_caps: Vec<&str> = caps["gbuffer_presets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(gbuf_from_caps, gbuf_from_presets);
}

#[test]
fn p0_wgsl_transition_requires_shader_and_executes_on_gpu() {
    let dir = TempDir::new("p0-wgsl-tr");
    let bad_scene = dir.path().join("bad.luau");
    std::fs::write(
        &bad_scene,
        r#"
return {
    fps = 24,
    shots = {
        { name = "a", frames = 8, stage = function(s, b) s:ball(vec(0,1,0), 1, 0xff0000); s:camera(vec(0,1,5), vec(0,1,0), 35) end },
        { name = "b", frames = 8, transition = { type = "wgsl", frames = 4 }, stage = function(s, b) s:ball(vec(0,1,0), 1, 0x0000ff); s:camera(vec(0,1,5), vec(0,1,0), 35) end },
    },
}
"#,
    )
    .unwrap();
    let bad_out = run_cli(&["validate", bad_scene.to_str().unwrap(), "--json"]);
    assert!(
        !bad_out.status.success(),
        "transition type=wgsl without shader must fail"
    );

    let tr_wgsl = dir.path().join("hard_split.wgsl");
    std::fs::write(
        &tr_wgsl,
        r#"
@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;
@group(0) @binding(3) var orig_tex: texture_2d<f32>;

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = clamp(pos.xy * u.resolution.zw, vec2<f32>(0.0), vec2<f32>(1.0));
    let a = textureSample(orig_tex, src_samp, uv);
    let b = textureSample(src_tex, src_samp, uv);
    // Distinct green flash tint so WGSL transition output is unmistakably different from crossfade.
    return mix(a, b, u.params0.x) * vec4<f32>(0.2, 1.0, 0.2, 1.0);
}
"#,
    )
    .unwrap();

    let ok_scene = dir.path().join("ok.luau");
    std::fs::write(
        &ok_scene,
        r#"
return {
    fps = 24,
    shots = {
        { name = "a", frames = 6, stage = function(s, b) s:ground(20, 0xffffff, 0); s:ball(vec(0,1,0), 1, 0xff2222); s:camera(vec(0,1.5,5), vec(0,1,0), 35) end },
        { name = "b", frames = 6, transition = { type = "wgsl", frames = 4, shader = "hard_split.wgsl" }, stage = function(s, b) s:ground(20, 0xffffff, 0); s:ball(vec(0,1,0), 1, 0x2222ff); s:camera(vec(0,1.5,5), vec(0,1,0), 35) end },
    },
}
"#,
    )
    .unwrap();
    let out_mp4 = dir.path().join("wgsl_tr.mp4");
    let v = run_json(&[
        "render",
        ok_scene.to_str().unwrap(),
        "--width",
        "320",
        "--height",
        "180",
        "--no-audio",
        "--out",
        out_mp4.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(v["ok"], true);
    assert_eq!(v["frame_count"], 12);
    assert!(out_mp4.is_file());
    if !v["adapter"]["is_fallback"].as_bool().unwrap_or(true) {
        let (ffmpeg, _) = mg_render::video::find_ffmpeg_ffprobe().unwrap();
        let frame =
            mg_render::video::decode_single_frame(&ffmpeg, &out_mp4, 6, 320, 180, false, 24.0, 0.0)
                .unwrap();
        let mut sum_r = 0u64;
        let mut sum_g = 0u64;
        for px in frame.as_chunks::<4>().0 {
            sum_r += px[0] as u64;
            sum_g += px[1] as u64;
        }
        assert!(
            sum_g > sum_r * 2,
            "expected green-tinted WGSL transition frame (sum_g={sum_g}, sum_r={sum_r})"
        );
    }
}

#[test]
fn p0_cache_preserves_audio_and_invalidates_transition() {
    let dir = TempDir::new("p0-cache-audio");
    let wav = dir.path().join("tone.wav");
    let samples: Vec<[f32; 2]> = (0..48_000)
        .map(|i| {
            let s = (i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.25;
            [s, s]
        })
        .collect();
    mg_render::audio_mix::write_wav_i16_atomic(&wav, &samples, 48_000).unwrap();

    let scene = dir.path().join("cached.luau");
    let write_scene = |tr: &str| {
        std::fs::write(
            &scene,
            format!(
                r#"
return {{
    fps = 24,
    audio = {{ {{ src = "tone.wav", at = 0, role = "music" }} }},
    shots = {{
        {{ name = "a", frames = 8, stage = function(s, b) s:ball(vec(0,1,0), 1, 0xff5500); s:camera(vec(0,1.5,5), vec(0,1,0), 35) end }},
        {{ name = "b", frames = 8, transition = {{ type = "{tr}", frames = 4 }}, stage = function(s, b) s:box(vec(0,1,0), 1, 0x0088ff); s:camera(vec(0,1.5,5), vec(0,1,0), 35) end }},
    }},
}}
"#
            ),
        )
        .unwrap();
    };
    write_scene("crossfade");

    let cache_dir = dir.path().join("cache");
    let out1 = dir.path().join("out1.mp4");
    let v1 = run_json(&[
        "render",
        scene.to_str().unwrap(),
        "--cache",
        cache_dir.to_str().unwrap(),
        "--width",
        "320",
        "--height",
        "180",
        "--cpu-raster",
        "--out",
        out1.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(v1["ok"], true);
    assert_eq!(v1["cache_hit_shots"], 0);
    assert!(v1["audio_audit"].is_object());
    let (_, ffprobe) = mg_render::video::find_ffmpeg_ffprobe().unwrap();
    let meta = mg_render::video::probe_input_video(&ffprobe, &out1).unwrap();
    assert!(meta.has_audio, "cached render MP4 must preserve audio");

    // Changing shot 2's transition must invalidate shot 2 in cache (not return stale segment).
    write_scene("wipe");
    let out2 = dir.path().join("out2.mp4");
    let v2 = run_json(&[
        "render",
        scene.to_str().unwrap(),
        "--cache",
        cache_dir.to_str().unwrap(),
        "--width",
        "320",
        "--height",
        "180",
        "--cpu-raster",
        "--out",
        out2.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(v2["ok"], true);
    assert_eq!(v2["cache_miss_shots"], 2);
}

#[test]
fn p0_gpu_overlay_keeps_zero_copy_nv12() {
    let dir = TempDir::new("p0-ov-nv12");
    let scene = dir.path().join("ov.luau");
    std::fs::write(
        &scene,
        r#"
return {
    fps = 24,
    overlay = function(ui, beat)
        ui:panel({ x = 16, y = 16, pad = 8, bg = 0xCC111827 }, function()
            ui:text("NV12 OK", { size = 20, color = 0xFFFFFF })
        end)
    end,
    shots = {{
        name = "s1",
        frames = 6,
        stage = function(s, b)
            s:ground(20, 0x8d959b, 0)
            s:ball(vec(0,1,0), 1, 0xff511b)
            s:camera(vec(0,1.5,5), vec(0,1,0), 35)
        end,
    }},
}
"#,
    )
    .unwrap();
    let out_mp4 = dir.path().join("ov.mp4");
    let v = run_json(&[
        "render",
        scene.to_str().unwrap(),
        "--width",
        "320",
        "--height",
        "180",
        "--out",
        out_mp4.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(v["ok"], true);
    assert!(out_mp4.is_file());
    if v["adapter"]["backend"].as_str() != Some("CpuRaster") {
        assert_eq!(
            v["zero_copy_readback"], true,
            "GPU overlay render must stay on zero-copy NV12 path"
        );
    }
}

#[test]
fn p1_shard_render_concat_and_skills_install() {
    let dir = TempDir::new("p1-shard-skills");
    let scene = dir.path().join("two.luau");
    std::fs::write(
        &scene,
        r#"
return {
    fps = 24,
    shots = {
        { name = "a", frames = 8, stage = function(s, b) s:ball(vec(0,1,0), 1, 0xff5500); s:camera(vec(0,1.5,5), vec(0,1,0), 35) end },
        { name = "b", frames = 10, stage = function(s, b) s:box(vec(0,1,0), 1, 0x0088ff); s:camera(vec(0,1.5,5), vec(0,1,0), 35) end },
    },
}
"#,
    )
    .unwrap();
    let s1 = dir.path().join("s1.mp4");
    let s2 = dir.path().join("s2.mp4");
    let merged = dir.path().join("merged.mp4");

    let r1 = run_json(&[
        "render",
        scene.to_str().unwrap(),
        "--shard",
        "1/2",
        "--width",
        "320",
        "--height",
        "180",
        "--cpu-raster",
        "--out",
        s1.to_str().unwrap(),
        "--json",
    ]);
    let r2 = run_json(&[
        "render",
        scene.to_str().unwrap(),
        "--shard",
        "2/2",
        "--width",
        "320",
        "--height",
        "180",
        "--cpu-raster",
        "--out",
        s2.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(r1["frame_count"], 8);
    assert_eq!(r2["frame_count"], 10);

    let rc = run_json(&[
        "concat",
        s1.to_str().unwrap(),
        s2.to_str().unwrap(),
        "--out",
        merged.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(rc["ok"], true);
    assert_eq!(rc["frame_count"], 18);
    assert!(merged.is_file());

    let skill_dir = dir.path().join("skills-out");
    let rs = run_json(&["skills", "--target", skill_dir.to_str().unwrap(), "--json"]);
    assert_eq!(rs["ok"], true);
    assert_eq!(rs["installed_files"].as_array().unwrap().len(), 7);
    assert!(skill_dir.join("mg-render/SKILL.md").is_file());
    assert!(skill_dir.join("mg-scene-qa/SKILL.md").is_file());
}

#[test]
fn p2_per_material_pbr_pack_roundtrip_and_diff() {
    use mg_render::scene::PbrMaterial;
    let m = PbrMaterial {
        roughness: 0.1,
        metallic: 0.93,
        ao: 0.6,
        emissive: 0.4,
        clearcoat: 0.8,
    };
    let packed = m.pack_instance_flags();
    let un = PbrMaterial::unpack_instance_flags(packed);
    assert!((un.roughness - m.roughness).abs() < 0.08);
    assert!((un.metallic - m.metallic).abs() < 0.08);
    assert!((un.ao - m.ao).abs() < 0.08);
    assert!((un.clearcoat - m.clearcoat).abs() < 0.08);
    assert!((un.emissive - m.emissive).abs() < 0.08);

    let dir = TempDir::new("p2-mat-pbr");
    let scene = dir.path().join("mat.luau");
    std::fs::write(
        &scene,
        r#"
return {
    fps = 24,
    shots = {{
        name = "s1",
        frames = 4,
        stage = function(s, b)
            s:shading("pbr")
            s:sky(0xe8e1ce, 0x758596, vec(0.65, 0.83, 0.42), 90)
            s:ground(20, 0x8d959b, 0)
            s:group(LEAD)
            local em = var("emissive", 0.0)
            s:lathe({{0.0, 0.0}, {0.8, 0.2}, {0.8, 1.0}, {0.0, 1.2}}, vec(0, 0, 0), {
                segments = 16,
                color = 0x557799,
                material = { roughness = var("rough", 0.85), metallic = var("metal", 0.0), ao = 1.0, emissive = em },
            })
            s:camera(vec(0, 1.2, 4.0), vec(0, 0.6, 0), 35)
        end,
    }},
}
"#,
    )
    .unwrap();
    let matte = dir.path().join("matte.png");
    let glow = dir.path().join("glow.png");
    let _ = run_json(&[
        "render",
        scene.to_str().unwrap(),
        "--still",
        "0",
        "--cpu-raster",
        "--width",
        "320",
        "--height",
        "180",
        "--set",
        "rough=0.9",
        "--set",
        "metal=0.0",
        "--set",
        "emissive=0.0",
        "--out",
        matte.to_str().unwrap(),
        "--json",
    ]);
    let _ = run_json(&[
        "render",
        scene.to_str().unwrap(),
        "--still",
        "0",
        "--cpu-raster",
        "--width",
        "320",
        "--height",
        "180",
        "--set",
        "rough=0.08",
        "--set",
        "metal=1.0",
        "--set",
        "emissive=0.8",
        "--out",
        glow.to_str().unwrap(),
        "--json",
    ]);
    let d = run_json(&[
        "diff",
        matte.to_str().unwrap(),
        glow.to_str().unwrap(),
        "--json",
    ]);
    assert!(
        d["changed_pixels"].as_u64().unwrap() > 100,
        "per-material PBR overrides must change rendered pixels: {d}"
    );
}

#[test]
fn p1_ui_video_overlay_pip_renders_and_isolates_control_passes() {
    let dir = TempDir::new("p1-ui-video");
    let src_scene = dir.path().join("src.luau");
    std::fs::write(
        &src_scene,
        r#"
return {
    fps = 24,
    shots = {{
        name = "s1",
        frames = 6,
        stage = function(s, b)
            s:sky(0x00ff00, 0x00ff00, vec(0, 1, 0), 90)
            s:ground(20, 0x00ff00, 0)
            s:camera(vec(0, 1.5, 5), vec(0, 1, 0), 35)
        end,
    }},
}
"#,
    )
    .unwrap();
    let pip_mp4 = dir.path().join("pip.mp4");
    let _ = run_json(&[
        "render",
        src_scene.to_str().unwrap(),
        "--width",
        "160",
        "--height",
        "90",
        "--cpu-raster",
        "--out",
        pip_mp4.to_str().unwrap(),
        "--json",
    ]);

    let main_scene = dir.path().join("main.luau");
    std::fs::write(
        &main_scene,
        r#"
return {
    fps = 24,
    overlay = function(ui, beat)
        ui:video("pip.mp4", { x = 10, y = 10, w = 120, h = 68, fit = "cover", radius = 8, loop = true })
    end,
    shots = {{
        name = "s1",
        frames = 4,
        stage = function(s, b)
            s:sky(0x101020, 0x101020, vec(0, 1, 0), 90)
            s:ground(20, 0x101020, 0)
            s:camera(vec(0, 1.5, 5), vec(0, 1, 0), 35)
        end,
    }},
}
"#,
    )
    .unwrap();

    let guide_png = dir.path().join("guide.png");
    let matte_png = dir.path().join("matte.png");
    let _ = run_json(&[
        "render",
        main_scene.to_str().unwrap(),
        "--still",
        "2",
        "--pass",
        "guide",
        "--width",
        "320",
        "--height",
        "180",
        "--cpu-raster",
        "--out",
        guide_png.to_str().unwrap(),
        "--json",
    ]);
    let _ = run_json(&[
        "render",
        main_scene.to_str().unwrap(),
        "--still",
        "2",
        "--pass",
        "matte",
        "--width",
        "320",
        "--height",
        "180",
        "--cpu-raster",
        "--out",
        matte_png.to_str().unwrap(),
        "--json",
    ]);

    let (_, _, g_rgba) = mg_render::inspect::read_png_rgba(&guide_png).unwrap();
    let (_, _, m_rgba) = mg_render::inspect::read_png_rgba(&matte_png).unwrap();
    let px = |buf: &[u8], x: usize, y: usize| -> [u8; 3] {
        let i = (y * 320 + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2]]
    };
    let pip_px = px(&g_rgba, 60, 40);
    assert!(
        pip_px[1] > 180 && pip_px[0] < 80,
        "expected green PiP video inside guide overlay, got {pip_px:?}"
    );
    // Corner outside radius clip stays dark blue sky.
    let corner_px = px(&g_rgba, 10, 10);
    assert!(
        corner_px[1] < 80,
        "expected rounded clip corner to stay sky, got {corner_px:?}"
    );
    // Matte control pass must stay completely uncontaminated by ui:video!
    let matte_px = px(&m_rgba, 60, 40);
    assert_eq!(
        matte_px,
        [0, 0, 0],
        "control matte pass must not contain ui:video overlay"
    );
}

#[test]
fn p2_postprod_generate_mode_still_and_mp4() {
    let dir = TempDir::new("p2-generate");
    let shader = dir.path().join("plasma.wgsl");
    std::fs::write(
        &shader,
        r#"
@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = clamp(pos.xy * u.resolution.zw, vec2<f32>(0.0), vec2<f32>(1.0));
    let t = u.time.x;
    let r = 0.5 + 0.5 * sin(uv.x * 6.283 + t * 2.0);
    let g = 0.5 + 0.5 * cos(uv.y * 6.283 - t * 1.5);
    return vec4<f32>(r, g, 0.85, 1.0);
}
"#,
    )
    .unwrap();

    let out_png = dir.path().join("gen.png");
    let out_mp4 = dir.path().join("gen.mp4");
    let v_png = run_json(&[
        "postprod",
        "--generate",
        "--shader",
        shader.to_str().unwrap(),
        "--still",
        "4",
        "--width",
        "320",
        "--height",
        "180",
        "--fps",
        "24",
        "--out",
        out_png.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(v_png["ok"], true);
    let (_, _, rgba) = mg_render::inspect::read_png_rgba(&out_png).unwrap();
    let avg_b: u64 = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| p[2] as u64)
        .sum::<u64>()
        / (320 * 180) as u64;
    assert!(
        avg_b > 180,
        "generated plasma blue channel should be bright, got {avg_b}"
    );

    let v_mp4 = run_json(&[
        "postprod",
        "--generate",
        "--shader",
        shader.to_str().unwrap(),
        "--frames",
        "8",
        "--width",
        "320",
        "--height",
        "180",
        "--fps",
        "24",
        "--out",
        out_mp4.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(v_mp4["ok"], true);
    assert_eq!(v_mp4["frame_count"], 8);
    assert!(out_mp4.is_file());
}

#[test]
fn p2_postprod_temporal_history_trails_cut_reset_and_warmup() {
    use mg_render::gpu::{
        FrameConsumer, FrameTag, PostPassSpec, PostUniforms, PostprodExtras, PostprodRenderer,
        prepare_postprod_shader_source,
    };
    use mg_render::postprod::find_preset;

    // 1. Metadata checks: capabilities & presets flag temporal presets accurately.
    let caps = run_json(&["capabilities", "--json"]);
    let temp: Vec<&str> = caps["temporal_presets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(temp.contains(&"motion-trails"));
    assert!(temp.contains(&"deflicker"));

    let presets = run_json(&["presets", "--json"]);
    let mt = presets["presets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "motion-trails")
        .unwrap();
    assert_eq!(mt["requires_history"], true);
    assert_eq!(mt["requires_gbuffer"], false);

    // 2. Direct GPU test of motion-trails persistence and auto hard-cut reset.
    let preset = find_preset("motion-trails").unwrap();
    let (wgsl, rep) =
        prepare_postprod_shader_source("motion_trails", preset.passes[0].wgsl).unwrap();
    assert!(rep.uses_prev_tex);
    let specs = vec![PostPassSpec {
        wgsl,
        uses_orig_tex: rep.uses_orig_tex,
        uses_depth_tex: false,
        uses_normal_tex: false,
        uses_matte_tex: false,
        uses_prev_tex: rep.uses_prev_tex,
        scale_div: 1,
    }];
    let (w, h) = (64u32, 64u32);
    let mut renderer =
        PostprodRenderer::new(w, h, false, &specs, &PostprodExtras::default(), false).unwrap();
    assert!(renderer.uses_history());

    struct Capture(Option<Vec<u8>>);
    impl FrameConsumer for Capture {
        fn take_buffer(&mut self, _tag: FrameTag) -> Vec<u8> {
            Vec::new()
        }
        fn on_frame(&mut self, _tag: FrameTag, buf: Vec<u8>) -> anyhow::Result<()> {
            self.0 = Some(buf);
            Ok(())
        }
    }
    let u = PostUniforms {
        resolution: [w as f32, h as f32, 1.0 / w as f32, 1.0 / h as f32],
        time: [0.0, 0.0, 24.0, 1.0],
        params: [
            [0.85, 0.25, 1.0, 0.0],
            [1.0, 1.0, 1.0, 0.0],
            [0.0; 4],
            [0.0; 4],
            [0.0; 4],
            [0.0; 4],
            [0.0; 4],
            [0.0; 4],
        ],
    };
    let mk_frame = |bg: u8, sq: u8| -> Vec<u8> {
        let mut buf = vec![bg; (w * h * 4) as usize];
        for y in 24..40 {
            for x in 24..40 {
                let i = ((y * w + x) * 4) as usize;
                buf[i] = sq;
                buf[i + 1] = sq;
                buf[i + 2] = sq;
                buf[i + 3] = 255;
            }
        }
        for px in buf.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        buf
    };
    let tag = |f: usize| FrameTag {
        frame_idx: f,
        pass_idx: 0,
        shot_num: 1,
        lens_mm: 0.0,
    };

    // Frame 0: small bright square (low mean luma change vs next frame -> NO cut reset).
    let mut cap = Capture(None);
    renderer
        .submit_frame(tag(0), &mk_frame(10, 255), &u, None, &mut cap)
        .unwrap();
    renderer.flush(&mut cap).unwrap();
    // Frame 1: dark frame -> bright square trail MUST persist!
    renderer
        .submit_frame(tag(1), &mk_frame(10, 10), &u, None, &mut cap)
        .unwrap();
    renderer.flush(&mut cap).unwrap();
    let f1 = cap.0.take().unwrap();
    let center_idx = ((32 * w + 32) * 4) as usize;
    assert!(
        f1[center_idx] > 120,
        "expected bright trail persistence at center pixel, got {}",
        f1[center_idx]
    );

    // Hard cut: full bright white frame -> full dark frame -> history MUST auto-reset!
    renderer
        .submit_frame(tag(2), &mk_frame(250, 250), &u, None, &mut cap)
        .unwrap();
    renderer.flush(&mut cap).unwrap();
    renderer
        .submit_frame(tag(3), &mk_frame(10, 10), &u, None, &mut cap)
        .unwrap();
    renderer.flush(&mut cap).unwrap();
    let f3 = cap.0.take().unwrap();
    assert!(
        f3[center_idx] <= 20,
        "expected auto hard-cut history reset (dark output), got {}",
        f3[center_idx]
    );

    // 3. CLI `--generate --preset motion-trails --warmup 3 --still 2`
    let dir = TempDir::new("p2-temporal-cli");
    let out_png = dir.path().join("trails.png");
    let v = run_json(&[
        "postprod",
        "--generate",
        "--preset",
        "motion-trails",
        "--warmup",
        "3",
        "--still",
        "2",
        "--width",
        "128",
        "--height",
        "72",
        "--out",
        out_png.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(v["ok"], true);
    assert_eq!(v["uses_history"], true);
    assert_eq!(v["warmup_frames"], 3);
    assert!(out_png.is_file());

    // 4. Inline render rejects temporal presets cleanly.
    let scene = dir.path().join("s.luau");
    std::fs::write(
        &scene,
        r#"
return {
    fps = 24,
    shots = {
        { name = "a", frames = 4, stage = function(s, b) s:ball(vec(0,1,0), 1, 0xffffff); s:camera(vec(0,1,4), vec(0,1,0), 35) end },
    },
}
"#,
    )
    .unwrap();
    let bad = std::process::Command::new(crate::common::bin())
        .args([
            "render",
            scene.to_str().unwrap(),
            "--post-preset",
            "motion-trails",
            "--still",
            "0",
        ])
        .output()
        .unwrap();
    assert!(!bad.status.success());
    let stderr = String::from_utf8_lossy(&bad.stderr);
    assert!(
        stderr.contains("prev_tex"),
        "expected prev_tex error message, got: {stderr}"
    );
}

#[test]
fn p2_pathtrace_still_deterministic_and_differs_from_raster() {
    let dir = TempDir::new("p2-pathtrace");
    let scene = dir.path().join("pt_scene.luau");
    std::fs::write(
        &scene,
        r#"
return {
    fps = 24,
    shots = {
        {
            name = "hero",
            frames = 4,
            stage = function(s, b)
                s:shading("pbr")
                s:sky(0xdbe8f4, 0x3b6594, vec(0.55, 0.72, 0.42), 80)
                s:ground(24, 0xc8c2b8, 2.0)
                s:box(vec(-1.4, 0.9, 0.0), vec(1.2, 1.8, 1.2), 0xd94f3d)
                s:ball(vec(0.6, 0.9, 0.3), 0.9, 0xe8e4dc)
                s:lathe({ {0.0, 0.0}, {0.35, 0.25}, {0.35, 0.65}, {0.0, 0.9} }, vec(2.0, 0.0, -0.5), {
                    segments = 16,
                    color = 0xffd27a,
                    material = { roughness = 0.2, metallic = 0.1, emissive = 0.95 },
                })
                s:camera(vec(0.4, 2.1, 6.2), vec(0.0, 0.9, 0.0), 38)
            end,
        },
    },
}
"#,
    )
    .unwrap();

    // Reject --pathtrace without --still.
    let bad = std::process::Command::new(crate::common::bin())
        .args(["render", scene.to_str().unwrap(), "--pathtrace"])
        .output()
        .unwrap();
    assert!(!bad.status.success());

    let pt1 = dir.path().join("pt1.png");
    let pt2 = dir.path().join("pt2.png");
    let rast = dir.path().join("rast.png");
    let v1 = run_json(&[
        "render",
        scene.to_str().unwrap(),
        "--still",
        "0",
        "--pathtrace",
        "--spp",
        "16",
        "--bounces",
        "3",
        "--width",
        "160",
        "--height",
        "90",
        "--out",
        pt1.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(v1["ok"], true);
    assert_eq!(v1["pass"], "pathtrace");
    assert_eq!(v1["shadows"], "pathtrace");
    assert!(pt1.is_file());

    let v2 = run_json(&[
        "render",
        scene.to_str().unwrap(),
        "--still",
        "0",
        "--pathtrace",
        "--spp",
        "16",
        "--bounces",
        "3",
        "--width",
        "160",
        "--height",
        "90",
        "--out",
        pt2.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(v2["ok"], true);

    let det = mg_render::inspect::diff_pngs(&pt1, &pt2, 0, None).unwrap();
    assert_eq!(
        det.changed_pixels, 0,
        "pathtrace must be deterministic for fixed seed/spp/bounces"
    );

    let vr = run_json(&[
        "render",
        scene.to_str().unwrap(),
        "--still",
        "0",
        "--width",
        "160",
        "--height",
        "90",
        "--out",
        rast.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(vr["ok"], true);
    let vs_rast = mg_render::inspect::diff_pngs(&pt1, &rast, 2, None).unwrap();
    assert!(
        vs_rast.mean_abs_diff > 2.0,
        "pathtraced frame should visibly differ from raster preview (mean_abs_diff={})",
        vs_rast.mean_abs_diff
    );
    let (_, _, rgba) = mg_render::inspect::read_png_rgba(&pt1).unwrap();
    let avg_luma: u64 = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| (p[0] as u64 + p[1] as u64 + p[2] as u64) / 3)
        .sum::<u64>()
        / (160 * 90) as u64;
    assert!(
        avg_luma > 25 && avg_luma < 240,
        "pathtrace output should be well-exposed, got avg_luma={avg_luma}"
    );
}

#[test]
fn p3_sdf_bake_ssgi_preset_and_rust_sdk_work_end_to_end() {
    use glam::Vec3;
    use mg_render::assets::{SdfNode, SdfOp};
    use mg_render::scene::{PbrMaterial, RenderPass};
    use mg_render::sdk::SdkScene;

    let dir = TempDir::new("p3-sdf-ssgi-sdk");
    let scene = dir.path().join("sdf_scene.luau");
    std::fs::write(
        &scene,
        r#"
return {
    fps = 24,
    shots = {
        {
            name = "sdf",
            frames = 4,
            stage = function(s, b)
                s:shading("pbr")
                s:sky(0xe4edf5, 0x3b6594, vec(0.55, 0.72, 0.42), 80)
                s:ground(24, 0xc8c2b8, 2.0)
                s:sdf({
                    { shape = "sphere", center = vec(-0.4, 0, 0), radius = 0.65 },
                    { shape = "sphere", center = vec(0.4, 0, 0), radius = 0.65, op = "smooth_union", k = 0.35 },
                    { shape = "box", center = vec(0, 0, 0.55), size = vec(0.6, 0.6, 0.6), op = "subtract" },
                }, vec(0, 0.9, 0), {
                    resolution = 28,
                    color = 0xe86438,
                    material = { roughness = 0.35, metallic = 0.1 },
                })
                s:camera(vec(0.2, 1.5, 4.2), vec(0, 0.9, 0), 38)
            end,
        },
    },
}
"#,
    )
    .unwrap();

    // 1. SDF renders on both CPU rasterizer and GPU with half-res SSGI G-buffer preset.
    let cpu_png = dir.path().join("sdf_cpu.png");
    let gpu_png = dir.path().join("sdf_gpu.png");
    let ssgi_png = dir.path().join("sdf_ssgi.png");
    let v_cpu = run_json(&[
        "render",
        scene.to_str().unwrap(),
        "--still",
        "0",
        "--cpu-raster",
        "--width",
        "256",
        "--height",
        "144",
        "--out",
        cpu_png.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(v_cpu["ok"], true);

    let v_gpu = run_json(&[
        "render",
        scene.to_str().unwrap(),
        "--still",
        "0",
        "--width",
        "256",
        "--height",
        "144",
        "--out",
        gpu_png.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(v_gpu["ok"], true);

    let v_ssgi = run_json(&[
        "render",
        scene.to_str().unwrap(),
        "--still",
        "0",
        "--post-preset",
        "ssgi",
        "--width",
        "256",
        "--height",
        "144",
        "--out",
        ssgi_png.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(v_ssgi["ok"], true);
    assert_eq!(v_ssgi["post_uses_gbuffer"], true);
    let ssgi_diff = mg_render::inspect::diff_pngs(&gpu_png, &ssgi_png, 2, None).unwrap();
    assert!(
        ssgi_diff.changed_pixels > 100,
        "half-res SSGI preset should visibly alter lit geometry pixels (changed={})",
        ssgi_diff.changed_pixels
    );

    // 2. Typed Rust SDK builds and renders an SDF scene without Luau.
    let sdk_png = dir.path().join("sdk_cpu.png");
    let mut sdk = SdkScene::new();
    sdk.pbr(true)
        .sky(0xe4edf5, 0x3b6594, Vec3::new(0.5, 0.8, 0.4), 80.0)
        .ground(20.0, 0xc8c2b8, 0.0, Some(2.0))
        .unwrap()
        .sdf_at(
            &[
                SdfNode::sphere(Vec3::new(-0.35, 0.0, 0.0), 0.6),
                SdfNode::torus(Vec3::new(0.35, 0.0, 0.0), 0.45, 0.16)
                    .with_op(SdfOp::SmoothUnion, 0.2),
            ],
            Vec3::new(0.0, 0.8, 0.0),
            24,
            0x3b82f6,
            Some(PbrMaterial {
                roughness: 0.25,
                metallic: 0.4,
                ao: 1.0,
                emissive: 0.0,
                clearcoat: 0.0,
            }),
        )
        .unwrap()
        .camera(Vec3::new(0.0, 1.4, 4.0), Vec3::new(0.0, 0.8, 0.0), 38.0);
    sdk.render_still_png(&sdk_png, 160, 90, RenderPass::Guide, true, false)
        .unwrap();
    assert!(sdk_png.is_file());
    let (w, h, _) = mg_render::inspect::read_png_rgba(&sdk_png).unwrap();
    assert_eq!((w, h), (160, 90));
}

#[test]
fn shutter_blurs_moving_visual_isolates_depth_and_disables_on_draft() {
    let dir = TempDir::new("shutter-blur");
    let scene = dir.path().join("move.luau");
    std::fs::write(
        &scene,
        r#"
return {
    fps = 24,
    shots = {{
        name = "fast",
        frames = 12,
        stage = function(s, b)
            s:sky(0x10141c, 0x10141c, vec(0.3, 0.8, 0.5), 70)
            s:ground(20, 0x20242c, 0)
            s:camera(vec(0, 1.5, 6), vec(0, 0.8, 0), 35)
            local x = -3.0 + b.u * 6.0
            s:box(vec(x, 0.8, 0), vec(0.7, 0.7, 0.7), 0xffffff)
        end,
    }},
}
"#,
    )
    .unwrap();

    let sharp_base = dir.path().join("sharp.png");
    let blur_base = dir.path().join("blur.png");
    let draft_out = dir.path().join("draft.png");

    let r_sharp = run_json(&[
        "render",
        scene.to_str().unwrap(),
        "--still",
        "5",
        "--cpu-raster",
        "--width",
        "160",
        "--height",
        "90",
        "--passes",
        "guide,depth",
        "--out",
        sharp_base.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(r_sharp["shutter"].as_u64(), Some(1));

    let r_blur = run_json(&[
        "render",
        scene.to_str().unwrap(),
        "--still",
        "5",
        "--cpu-raster",
        "--width",
        "160",
        "--height",
        "90",
        "--passes",
        "guide,depth",
        "--shutter",
        "6",
        "--shutter-angle",
        "360",
        "--out",
        blur_base.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(r_blur["shutter"].as_u64(), Some(6));

    let guide_diff = mg_render::inspect::diff_pngs(
        &dir.path().join("sharp-guide.png"),
        &dir.path().join("blur-guide.png"),
        2,
        None,
    )
    .unwrap();
    assert!(
        guide_diff.changed_pixels > 50,
        "shutter motion blur should visibly smear fast-moving geometry (changed={})",
        guide_diff.changed_pixels
    );

    let depth_diff = mg_render::inspect::diff_pngs(
        &dir.path().join("sharp-depth.png"),
        &dir.path().join("blur-depth.png"),
        0,
        None,
    )
    .unwrap();
    assert_eq!(
        depth_diff.changed_pixels, 0,
        "depth control pass must remain crisp and unblurred under --shutter"
    );

    let r_draft = run_json(&[
        "render",
        scene.to_str().unwrap(),
        "--still",
        "5",
        "--draft",
        "--cpu-raster",
        "--shutter",
        "8",
        "--out",
        draft_out.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(
        r_draft["shutter"].as_u64(),
        Some(1),
        "--draft must auto-disable --shutter"
    );

    let caps = run_json(&["capabilities", "--json"]);
    let codecs: Vec<&str> = caps["codecs"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(
        !codecs.contains(&"av1"),
        "AV1 must remain excluded: {codecs:?}"
    );
}
