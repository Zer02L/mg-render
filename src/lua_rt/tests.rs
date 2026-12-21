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
    let err = rt.validate(true, false, Instant::now()).unwrap_err();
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
        .validate(true, false, Instant::now())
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
    let rep = rt.validate(true, false, Instant::now()).unwrap();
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
    let err = rt.validate(true, false, Instant::now()).unwrap_err();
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
    let err = rt.validate(true, false, Instant::now()).unwrap_err();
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
    let rep = ok_rt.validate(true, false, Instant::now()).unwrap();
    assert_eq!(rep.framing.len(), 1);
    let lead = rep.framing[0].lead.as_ref().expect("lead bounds");
    assert!(lead.visible && !lead.clipped);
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
    let rep = rt.validate(true, true, Instant::now()).unwrap();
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
        rt.validate(true, false, Instant::now()).unwrap_err()
    );
    assert!(err.contains("unknown scene:model option"), "got: {err}");
}
