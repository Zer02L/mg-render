use super::*;
use glam::Vec3;

#[test]
fn sandbox_blocks_infinite_loop() {
    let res = SceneRuntime::load_source(
        "loop.luau",
        "while true do end return { fps = 24, shots = {} }",
    );
    let msg = res.err().expect("expected timeout/step error").to_string();
    assert!(
        msg.contains("step budget") || msg.contains("timeout"),
        "unexpected error: {msg}"
    );
}

#[test]
fn sandbox_blocks_memory_bomb() {
    let res = SceneRuntime::load_source(
        "oom.luau",
        "local t = {} for i = 1, 10000000 do t[i] = string.rep('x', 1024) end return { fps = 24, shots = {} }",
    );
    let msg = res.err().expect("expected memory error").to_string();
    assert!(
        msg.to_lowercase().contains("memory") || msg.contains("step budget"),
        "unexpected error: {msg}"
    );
}

#[test]
fn rejects_invalid_camera_on_validate() {
    let mut rt = SceneRuntime::load_source(
        "badcam.luau",
        r#"
return {
    fps = 24,
    shots = {
        {
            name = "bad",
            frames = 10,
            stage = function(scene, beat)
                scene:camera(vec(0, 5, 0), vec(0, 0, 0), 35)
                scene:ground(20, 0x888888)
            end,
        },
    },
}
"#,
    )
    .unwrap();
    let err = rt
        .validate(ValidateConfig::new(true, false, Instant::now()))
        .unwrap_err();
    let full = format!("{err:#}");
    assert!(full.contains("straight up or down"), "got: {full}");
}

#[test]
fn wave3_primitives_and_camera_helpers() {
    let mut rt = SceneRuntime::load_source(
        "wave3.luau",
        r#"
return {
    fps = 24,
    shots = {
        {
            name = "helpers",
            frames = 24,
            stage = function(scene, beat)
                scene:group(SET)
                scene:cylinder(vec(0, 1, 0), 0.5, 2.0, 0x445566, nil, 8)
                local f = frame(vec(2, 0, 0), ry(0.3))
                scene:cylinder(f, vec(0, 1, 0), 0.3, 1.5, 0x556677, nil, 8)
                scene:cone(vec(-2, 0.5, 0), 0.5, 1.0, 0xff511b, nil, 8)
                scene:cone(f, vec(0, 2.1, 0), 0.3, 0.6, 0xffcc44, nil, 6)
                scene:arrow(vec(0, 1.2, 0), vec(1.5, 1.5, 0), ink(0xe63946), 0.04, 8)

                local p_num = catmull_rom(0, 1, 2, 3, 0.5)
                assert(math.abs(p_num - 1.5) < 1e-4, "catmull_rom number mismatch")
                local p_vec = catmull_rom(vec(0, 0, 0), vec(1, 0, 0), vec(2, 0, 0), vec(3, 0, 0), 0.5)
                assert(math.abs(p_vec.x - 1.5) < 1e-4, "catmull_rom vec mismatch")

                local orb = cam_orbit(vec(0, 1, 0), 5.0, 2.0, 0.0)
                assert(math.abs(orb.z - 5.0) < 1e-4 and math.abs(orb.y - 3.0) < 1e-4, "cam_orbit mismatch")

                local dol = cam_dolly(vec(0, 0, 0), vec(10, 0, 0), 0.5, false)
                assert(math.abs(dol.x - 5.0) < 1e-4, "cam_dolly mismatch")

                local hh = cam_handheld(dol, beat.time, 0.05, 1.6)
                scene:camera(hh, vec(0, 1, 0), 35)
            end,
        },
    },
}
"#,
    )
    .expect("load wave3.luau");
    let rep = rt
        .validate(ValidateConfig::new(true, false, Instant::now()))
        .expect("validate wave3.luau");
    assert!(rep.ok);
    // Check no degenerate zero-area triangles were emitted by cone() / arrow() / cylinder().
    rt.evaluate_frame(0, RenderPass::Guide).unwrap();
    let sd = rt.scene_data();
    assert!(!sd.triangles.is_empty());
    assert!(!sd.instances.is_empty());
    for tri in &sd.triangles {
        let a = Vec3::from_array(tri.a);
        let b = Vec3::from_array(tri.b);
        let c = Vec3::from_array(tri.c);
        let area2 = (b - a).cross(c - a).length();
        assert!(
            area2 > 1e-6,
            "found degenerate triangle in wave3 primitives: {tri:?}"
        );
    }
    let reg = rt.registry();
    let inner = reg.read();
    for inst in &sd.instances {
        let start = inst.data.tri_offset as usize;
        let end = start + inst.tri_count as usize;
        for tri in &inner.all_triangles[start..end] {
            let a = Vec3::from_array(tri.a);
            let b = Vec3::from_array(tri.b);
            let c = Vec3::from_array(tri.c);
            let area2 = (b - a).cross(c - a).length();
            assert!(
                area2 > 1e-6,
                "found degenerate retained triangle in wave3 primitives: {tri:?}"
            );
        }
    }
}

#[test]
fn runtime_stage_error_includes_luau_hints() {
    let mut rt = SceneRuntime::load_source(
        "stage_err.luau",
        r#"
return {
    fps = 24,
    shots = {
        {
            name = "oops",
            frames = 10,
            stage = function(scene, beat)
                math.bad_field = 123
                scene:camera(vec(0, 2, 8), vec(0, 0, 0), 35)
            end,
        },
    },
}
"#,
    )
    .unwrap();
    let err = rt.evaluate_frame(0, RenderPass::Guide).unwrap_err();
    let msg = format!("{err:#}");
    assert!(
        msg.contains("local"),
        "expected sandbox local hint, got: {msg}"
    );
}

#[test]
fn inverted_smoothstep_and_float_rgb() {
    let mut rt = SceneRuntime::load_source(
        "math_v02.luau",
        r#"
return {
    fps = 24,
    shots = {
        {
            name = "math",
            frames = 10,
            stage = function(scene, beat)
                local inv = smoothstep(1.0, 0.0, 0.25)
                assert(math.abs(inv - 0.84375) < 1e-5, "inverted smoothstep got " .. tostring(inv))
                local c = rgb(127.5, 255.9, -5.0)
                assert(c == 0x80ff00, "float rgb got " .. tostring(c))
                scene:ground(20, c, 0, 1.0)
                scene:camera(vec(0, 2, 8), vec(0, 0, 0), 35)
            end,
        },
    },
}
"#,
    )
    .unwrap();
    let rep = rt
        .validate(ValidateConfig::new(true, false, Instant::now()))
        .unwrap();
    assert!(rep.ok);
}

#[test]
fn rejects_nan_vertex() {
    let mut rt = SceneRuntime::load_source(
        "nan.luau",
        r#"
return {
    fps = 24,
    shots = {
        {
            name = "nan",
            frames = 4,
            stage = function(scene, beat)
                local bad = 0 / 0
                scene:tri(vec(bad, 0, 0), vec(1, 0, 0), vec(0, 1, 0), 0xffffff)
                scene:camera(vec(0, 2, 8), vec(0, 0, 0), 35)
            end,
        },
    },
}
"#,
    )
    .unwrap();
    let err = rt
        .validate(ValidateConfig::new(true, false, Instant::now()))
        .unwrap_err();
    assert!(format!("{err:#}").contains("finite"), "got: {err:#}");
}

#[test]
fn validate_catches_mid_shot_error_and_reports_framing() {
    let mut rt = SceneRuntime::load_source(
        "mid_err.luau",
        r#"
return {
    fps = 24,
    shots = {
        {
            name = "midboom",
            frames = 20,
            stage = function(scene, beat)
                if beat.u > 0.4 and beat.u < 0.6 then
                    error("mid-shot boom")
                end
                scene:ground(20, 0x888888)
                scene:camera(vec(0, 2, 8), vec(0, 0, 0), 35)
            end,
        },
    },
}
"#,
    )
    .unwrap();
    let err = rt
        .validate(ValidateConfig::new(true, false, Instant::now()))
        .unwrap_err();
    assert!(format!("{err:#}").contains("mid-shot boom"), "got: {err:#}");

    let mut ok_rt = SceneRuntime::load_source(
        "framing.luau",
        r#"
return {
    fps = 24,
    shots = {
        {
            name = "lead-check",
            frames = 12,
            stage = function(scene, beat)
                scene:ground(20, 0x888888)
                scene:group(LEAD)
                scene:ball(vec(0, 1, 0), 0.7, 0xff511b, 10)
                scene:camera(vec(0, 2, 8), vec(0, 1, 0), 35)
            end,
        },
    },
}
"#,
    )
    .unwrap();
    let rep = ok_rt
        .validate(ValidateConfig::new(true, false, Instant::now()))
        .unwrap();
    assert_eq!(rep.framing.len(), 1);
    let lead = rep.framing[0].lead.as_ref().expect("lead bounds");
    assert!(lead.visible && !lead.clipped);
    assert!(rep.suggested_depth_range.is_some());
}

#[test]
fn v02_capsule_mannequin_look_at_spring() {
    let mut rt = SceneRuntime::load_source(
        "v02_stdlib.luau",
        r#"
return {
    fps = 24,
    shots = {
        {
            name = "stdlib",
            frames = 24,
            stage = function(scene, beat)
                local b = look_at(vec(0, 0, 0), vec(0, 0, 5))
                local fwd = b * vec(0, 0, 1)
                assert(math.abs(fwd.z - 1.0) < 1e-4, "look_at fwd mismatch")

                local s0 = ease_spring(0.0)
                local s1 = ease_spring(1.0)
                assert(math.abs(s0) < 1e-5, "spring(0) should be 0")
                assert(math.abs(s1 - 1.0) < 0.05, "spring(1) should settle near 1, got " .. tostring(s1))

                scene:group(PROP)
                scene:capsule(vec(-2, 1, 0), 0.3, 1.6, 0x4488aa, nil, 12)
                local f = frame(vec(2, 0, 0), look_at(vec(2, 0, 0), vec(0, 0, 5)))
                scene:capsule(f, vec(0, 0.5, 0), 0.4, 0.5, 0x88aa44, nil, 10)

                scene:group(LEAD)
                scene:mannequin(vec(0, 0, 0), { height = 1.8, stride = beat.u * 6.0, lean = 0.15, gaze = true })
                scene:camera(vec(0, 2, 8), vec(0, 1, 0), 35)
            end,
        },
    },
}
"#,
    )
    .unwrap();
    let rep = rt
        .validate(ValidateConfig::new(true, true, Instant::now()))
        .unwrap();
    assert!(rep.ok);
    rt.evaluate_frame(0, RenderPass::Guide).unwrap();
    let sd = rt.scene_data();
    assert!(sd.total_triangles() > 0);
    for tri in &sd.triangles {
        let a = Vec3::from_array(tri.a);
        let b = Vec3::from_array(tri.b);
        let c = Vec3::from_array(tri.c);
        let area2 = (b - a).cross(c - a).length();
        assert!(
            area2 > 1e-6,
            "degenerate triangle in v02 primitives: {tri:?}"
        );
    }
    let reg = rt.registry();
    let inner = reg.read();
    for inst in &sd.instances {
        let start = inst.data.tri_offset as usize;
        let end = start + inst.tri_count as usize;
        for tri in &inner.all_triangles[start..end] {
            let a = Vec3::from_array(tri.a);
            let b = Vec3::from_array(tri.b);
            let c = Vec3::from_array(tri.c);
            let area2 = (b - a).cross(c - a).length();
            assert!(
                area2 > 1e-6,
                "degenerate retained triangle in v02 primitives: {tri:?}"
            );
        }
    }
}

#[test]
fn model_opts_validation_and_unknown_key() {
    let mut rt = SceneRuntime::load_source(
        "bad_model.luau",
        r#"
return {
    fps = 24,
    shots = {
        {
            name = "bad",
            frames = 4,
            stage = function(scene, beat)
                scene:model("nonexistent.glb", vec(0, 0, 0), { bogus = 1 })
                scene:camera(vec(0, 2, 8), vec(0, 0, 0), 35)
            end,
        },
    },
}
"#,
    )
    .unwrap();
    let err = format!(
        "{:#}",
        rt.validate(ValidateConfig::new(true, false, Instant::now()))
            .unwrap_err()
    );
    assert!(err.contains("unknown scene:model option"), "got: {err}");
}

#[test]
fn mix_and_catmull_rom_accept_table_vectors_and_hints() {
    let mut rt = SceneRuntime::load_source(
        "tbl_vec.luau",
        r#"
return {
    fps = 24,
    shots = {
        {
            name = "tbl",
            frames = 4,
            stage = function(scene, beat)
                local m = mix({0, 1, 2}, {2, 3, 4}, 0.5)
                assert(math.abs(m.x - 1.0) < 1e-4 and math.abs(m.y - 2.0) < 1e-4 and math.abs(m.z - 3.0) < 1e-4)
                local c = catmull_rom({0, 0, 0}, {1, 0, 0}, {2, 0, 0}, {3, 0, 0}, 0.5)
                assert(math.abs(c.x - 1.5) < 1e-4)
                scene:ground(20, 0x888888)
                scene:camera(m, vec(0, 0, 0), 35)
            end,
        },
    },
}
"#,
    )
    .unwrap();
    assert!(
        rt.validate(ValidateConfig::new(true, false, Instant::now()))
            .unwrap()
            .ok
    );

    let err_dot = SceneRuntime::load_source(
        "dot.luau",
        r#"
return {
    fps = 24,
    shots = {
        {
            name = "dot",
            frames = 2,
            stage = function(scene, beat)
                scene.box(vec(0, 0, 0), vec(1, 1, 1), 0xffffff)
            end,
        },
    },
}
"#,
    )
    .unwrap()
    .evaluate_frame(0, RenderPass::Guide)
    .unwrap_err();
    assert!(
        format!("{err_dot:#}").contains("colon"),
        "expected colon hint, got: {err_dot:#}"
    );

    let err_comment =
        SceneRuntime::load_source("slash.luau", "// oops\nreturn { fps = 24, shots = {} }")
            .err()
            .unwrap();
    assert!(
        format!("{err_comment:#}").contains("--"),
        "expected Luau comment hint, got: {err_comment:#}"
    );
}

#[test]
fn occlusion_probe_detects_open_vs_blocked_lead() {
    let mut open_rt = SceneRuntime::load_source(
        "open.luau",
        r#"
return {
    fps = 24,
    shots = {
        {
            name = "open",
            frames = 4,
            stage = function(scene, beat)
                scene:ground(20, 0x888888)
                scene:group(LEAD)
                scene:ball(vec(0, 1, 0), 0.8, 0xff511b, 10)
                scene:camera(vec(0, 1.5, 6), vec(0, 1, 0), 35)
            end,
        },
    },
}
"#,
    )
    .unwrap();
    let rep_open = open_rt
        .validate(ValidateConfig::new(true, false, Instant::now()))
        .unwrap();
    let lead_open = rep_open.framing[0].lead.as_ref().unwrap();
    assert!(
        lead_open.occluded_percent.unwrap_or(100.0) < 5.0,
        "expected unoccluded LEAD, got {:?}",
        lead_open
    );
    assert!(
        lead_open.screen_coverage_percent.unwrap_or(0.0) > 1.0,
        "expected positive coverage"
    );

    let mut blocked_rt = SceneRuntime::load_source(
        "blocked.luau",
        r#"
return {
    fps = 24,
    shots = {
        {
            name = "blocked",
            frames = 4,
            stage = function(scene, beat)
                scene:ground(20, 0x888888)
                scene:group(LEAD)
                scene:ball(vec(0, 1, 0), 0.8, 0xff511b, 10)
                scene:group(SET)
                scene:box(vec(0, 1, 2.5), vec(3.5, 3.0, 0.5), 0x4b5c6b)
                scene:camera(vec(0, 1.5, 6), vec(0, 1, 0), 35)
            end,
        },
    },
}
"#,
    )
    .unwrap();
    let rep_blk = blocked_rt
        .validate(ValidateConfig::new(true, false, Instant::now()))
        .unwrap();
    let lead_blk = rep_blk.framing[0].lead.as_ref().unwrap();
    assert!(
        lead_blk.occluded_percent.unwrap_or(0.0) >= 50.0,
        "expected heavily occluded LEAD, got {:?}",
        lead_blk
    );
    assert!(
        rep_blk.framing[0]
            .notes
            .iter()
            .any(|n| n.contains("occluded")),
        "expected occlusion note, got {:?}",
        rep_blk.framing[0].notes
    );
}

#[test]
fn sandboxed_include_cache_freeze_traversal_cycle_and_depth() {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("mg-render-inc-{}-{seq}", std::process::id()));
    let outside =
        std::env::temp_dir().join(format!("mg-render-inc-out-{}-{seq}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&outside);
    std::fs::create_dir_all(root.join("shared")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();

    std::fs::write(
        root.join("shared/props.luau"),
        "return { color = 0xff511b, size = 1.2, nested = { k = 7 } }",
    )
    .unwrap();
    std::fs::write(outside.join("secret.luau"), "return { secret = 42 }").unwrap();

    // Valid include + caching identity check.
    let reg = Arc::new(AssetRegistry::new(root.clone(), None));
    let mut rt = SceneRuntime::load_source_with_registry(
        "main.luau",
        r#"
local a = include("shared/props.luau")
local b = include("shared/props.luau")
assert(a == b, "include must cache module table")
return {
    fps = 24,
    shots = {
        {
            name = "s",
            frames = 4,
            stage = function(scene, beat)
                scene:ground(20, 0x888888)
                scene:group(LEAD)
                scene:box(vec(0, 1, 0), a.size, a.color)
                scene:camera(vec(0, 2, 6), vec(0, 1, 0), 35)
            end,
        },
    },
}
"#,
        Arc::clone(&reg),
    )
    .unwrap();
    assert!(
        rt.validate(ValidateConfig::new(true, false, Instant::now()))
            .unwrap()
            .ok
    );

    // Frozen table rejects mutation (including nested).
    let mut_err = SceneRuntime::load_source_with_registry(
        "mut.luau",
        "local p = include('shared/props.luau')\np.nested.k = 99\nreturn { fps = 24, shots = {} }",
        Arc::clone(&reg),
    )
    .err()
    .unwrap();
    assert!(
        format!("{mut_err:#}").to_lowercase().contains("readonly"),
        "expected readonly error on frozen include, got: {mut_err:#}"
    );

    // Traversal & absolute blocked.
    assert!(
        SceneRuntime::load_source_with_registry(
            "trav.luau",
            "local p = include('../secret.luau')\nreturn { fps = 24, shots = {} }",
            Arc::clone(&reg),
        )
        .is_err()
    );
    assert!(
        SceneRuntime::load_source_with_registry(
            "abs.luau",
            &format!(
                "local p = include({:?})\nreturn {{ fps = 24, shots = {{}} }}",
                outside.join("secret.luau").display().to_string()
            ),
            Arc::clone(&reg),
        )
        .is_err()
    );

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outside.join("secret.luau"), root.join("esc.luau")).unwrap();
        let sym_err = SceneRuntime::load_source_with_registry(
            "sym.luau",
            "local p = include('esc.luau')\nreturn { fps = 24, shots = {} }",
            Arc::clone(&reg),
        )
        .err()
        .unwrap();
        assert!(format!("{sym_err:#}").contains("traversal"));
    }

    // Cycle detection.
    std::fs::write(root.join("a.luau"), "return include('b.luau')").unwrap();
    std::fs::write(root.join("b.luau"), "return include('a.luau')").unwrap();
    let cyc_err = SceneRuntime::load_source_with_registry(
        "cyc.luau",
        "return include('a.luau')",
        Arc::clone(&reg),
    )
    .err()
    .unwrap();
    assert!(format!("{cyc_err:#}").contains("cyclic"));

    // Depth limit (> 8).
    for i in 0..=9 {
        let body = if i == 9 {
            "return { ok = true }".to_string()
        } else {
            format!("return include('d{}.luau')", i + 1)
        };
        std::fs::write(root.join(format!("d{i}.luau")), body).unwrap();
    }
    let depth_err = SceneRuntime::load_source_with_registry(
        "depth.luau",
        "return include('d0.luau')",
        Arc::clone(&reg),
    )
    .err()
    .unwrap();
    assert!(format!("{depth_err:#}").contains("depth limit"));

    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&outside);
}
