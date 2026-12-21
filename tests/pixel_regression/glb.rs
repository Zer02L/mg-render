use serde_json::Value;

use crate::common::{
    TempDir, backend_flags, build_test_glb, count_color_near, decode_png, doctor_json,
    find_color_centroid, find_orange_centroid, run_cli, write_smooth_cylinder_glb,
};

#[test]
fn inspect_glb_metadata_preview_quad_and_draco_error() {
    let tmp = TempDir::new("inspect-glb");
    let doc = doctor_json();
    let flags = backend_flags(&doc);

    // 1. Metadata JSON on bundled examples/assets/rover.glb
    let out = run_cli(&["inspect-glb", "examples/assets/rover.glb", "--json"]);
    assert!(
        out.status.success(),
        "inspect-glb failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let meta: Value = serde_json::from_slice(&out.stdout).expect("parse inspect-glb json");
    assert_eq!(meta["ok"].as_bool(), Some(true));
    assert_eq!(meta["mesh_count"].as_u64(), Some(6));
    assert!(meta["triangle_count"].as_u64().unwrap_or(0) > 100);
    assert_eq!(meta["has_normals"].as_bool(), Some(true));
    assert_eq!(meta["generated_flat_normals"].as_bool(), Some(false));
    assert_eq!(meta["sha256"].as_str().map(str::len), Some(64));

    // 2. Preview PNG + quad-view + overwrite guard + --force
    let quad_path = tmp.path().join("rover-quad.png");
    let mut args = vec![
        "inspect-glb",
        "examples/assets/rover.glb",
        "--preview",
        quad_path.to_str().unwrap(),
        "--quad-view",
        "--width",
        "320",
        "--height",
        "180",
        "--json",
    ];
    args.extend_from_slice(&flags);
    let q_out = run_cli(&args);
    assert!(
        q_out.status.success(),
        "inspect-glb --quad-view failed: {}",
        String::from_utf8_lossy(&q_out.stderr)
    );
    let (qw, qh, _) = decode_png(&quad_path);
    assert!(qw > 640 && qh > 360, "expected 2x2 quad PNG, got {qw}x{qh}");

    let deny = run_cli(&args);
    assert!(!deny.status.success(), "expected overwrite refusal");
    assert!(String::from_utf8_lossy(&deny.stderr).contains("--force"));

    args.push("--force");
    assert!(run_cli(&args).status.success(), "--force should succeed");

    // 3. Flat-normal generation report when NORMAL is omitted.
    let flat_glb = tmp.path().join("flat.glb");
    let mut bin = Vec::new();
    for p in [[0.0_f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
        for c in p {
            bin.extend_from_slice(&c.to_le_bytes());
        }
    }
    let flat_bytes = build_test_glb(
        serde_json::json!({
            "asset": { "version": "2.0" },
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [{ "buffer": 0, "byteOffset": 0, "byteLength": bin.len() }],
            "accessors": [{ "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0.0, 0.0, 0.0], "max": [1.0, 1.0, 0.0] }],
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 } }] }],
            "nodes": [{ "mesh": 0 }],
            "scenes": [{ "nodes": [0] }],
            "scene": 0
        }),
        bin,
    );
    std::fs::write(&flat_glb, flat_bytes).unwrap();
    let f_out = run_cli(&["inspect-glb", flat_glb.to_str().unwrap(), "--json"]);
    assert!(f_out.status.success());
    let f_meta: Value = serde_json::from_slice(&f_out.stdout).unwrap();
    assert_eq!(f_meta["has_normals"].as_bool(), Some(false));
    assert_eq!(f_meta["generated_flat_normals"].as_bool(), Some(true));

    // 4. Clear error on KHR_draco_mesh_compression.
    let draco_glb = tmp.path().join("draco.glb");
    let draco_bytes = build_test_glb(
        serde_json::json!({
            "asset": { "version": "2.0" },
            "extensionsRequired": ["KHR_draco_mesh_compression"],
            "meshes": [],
            "scenes": [{ "nodes": [] }],
            "scene": 0
        }),
        Vec::new(),
    );
    std::fs::write(&draco_glb, draco_bytes).unwrap();
    let d_out = run_cli(&["inspect-glb", draco_glb.to_str().unwrap()]);
    assert!(!d_out.status.success());
    assert!(String::from_utf8_lossy(&d_out.stderr).contains("KHR_draco_mesh_compression"));
}

#[test]
fn glb_six_passes_shadows_wire_and_cpu_gpu_parity() {
    let tmp = TempDir::new("glb-passes");
    let glb_path = tmp.path().join("cyl.glb");
    write_smooth_cylinder_glb(&glb_path);

    let scene_path = tmp.path().join("scene.luau");
    std::fs::write(
        &scene_path,
        r#"
return {
    fps = 24,
    shots = {
        {
            name = "glb-test",
            frames = 12,
            stage = function(scene, beat)
                scene:sky(0xe8e1ce, 0x758596, vec(0.65, 0.83, 0.42), 90)
                scene:ground(40, 0xb8c0c8, 0.5, 1.0)
                scene:model("cyl.glb", vec(0, 0.5, 0), { height = 1.6, anchor = "bottom_center", group = LEAD })

                scene:group(PROP)
                for i = 0, 59 do
                    local x = (i % 10) * 1.4 - 6.3
                    local z = -4.0 - math.floor(i / 10) * 1.4
                    scene:box(vec(x, 0.8, z), vec(0.5, 0.6, 0.5), 0x4488aa)
                end
                scene:camera(vec(0, 2.2, 5.2), vec(0, 1.2, 0), 40)
            end,
        },
    },
}
"#,
    )
    .unwrap();

    let no_shadow_scene = tmp.path().join("no_shadow.luau");
    std::fs::write(
        &no_shadow_scene,
        r#"
return {
    fps = 24,
    shots = {
        {
            name = "noshad",
            frames = 4,
            stage = function(scene, beat)
                scene:sky(0xe8e1ce, 0x758596, vec(0.65, 0.83, 0.42), 90)
                scene:ground(40, 0xb8c0c8, 0.5, 1.0)
                scene:shadows(false)
                scene:model("cyl.glb", vec(0, 0.5, 0), { height = 1.6, anchor = "bottom_center", group = LEAD })
                scene:camera(vec(0, 2.2, 5.2), vec(0, 1.2, 0), 40)
            end,
        },
    },
}
"#,
    )
    .unwrap();

    let doc = doctor_json();
    let mut modes = vec![("cpu", vec!["--cpu-raster"])];
    if doc["gpu"]["available"].as_bool() == Some(true) {
        modes.push(("gpu", backend_flags(&doc)));
    }

    let mut lead_centroids = Vec::new();
    for (label, flags) in &modes {
        let base_out = tmp.path().join(format!("{label}-multi.png"));
        let mut args = vec![
            "render",
            scene_path.to_str().unwrap(),
            "--still",
            "0",
            "--width",
            "480",
            "--height",
            "270",
            "--msaa",
            "1",
            "--passes",
            "guide,wire,depth,matte,clean,normal",
            "--depth-range",
            "1,20",
            "--out",
            base_out.to_str().unwrap(),
            "--json",
        ];
        args.extend_from_slice(flags);
        let out = run_cli(&args);
        assert!(
            out.status.success(),
            "{label} glb multipass failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let rep: Value = serde_json::from_slice(&out.stdout).expect("parse glb multipass json");
        assert_eq!(rep["models_loaded"][0].as_str(), Some("cyl.glb"));
        assert!(rep["retained_meshes"].as_u64().unwrap_or(0) >= 2);

        let (w, h, matte) = decode_png(&tmp.path().join(format!("{label}-multi-matte.png")));
        let (lead_cnt, lx, ly) = find_color_centroid(&matte, w, h, [255, 203, 108], 5);
        assert!(
            lead_cnt >= 2000,
            "{label}: expected large LEAD cylinder in matte, got {lead_cnt}"
        );
        let prop_cnt = count_color_near(&matte, [219, 71, 43], 5);
        assert!(
            prop_cnt >= 300,
            "{label}: expected instanced PROP boxes in matte, got {prop_cnt}"
        );
        lead_centroids.push((label, lx, ly));

        let (_, _, clean) = decode_png(&tmp.path().join(format!("{label}-multi-clean.png")));
        let (clean_orange, _, _) = find_orange_centroid(&clean, w, h);
        assert_eq!(clean_orange, 0, "{label}: clean must hide LEAD .glb");

        // Verify barycentric wireframe produces both dark interior ink and bright wire edges on indexed .glb.
        let (_, _, wire) = decode_png(&tmp.path().join(format!("{label}-multi-wire.png")));
        let mut dark_in_lead = 0usize;
        let mut bright_in_lead = 0usize;
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                let is_lead = (matte[i] as i32 - 255).abs() <= 5
                    && (matte[i + 1] as i32 - 203).abs() <= 5
                    && (matte[i + 2] as i32 - 108).abs() <= 5;
                if is_lead {
                    let lum = (wire[i] as u32 + wire[i + 1] as u32 + wire[i + 2] as u32) / 3;
                    if lum < 45 {
                        dark_in_lead += 1;
                    } else if lum > 110 {
                        bright_in_lead += 1;
                    }
                }
            }
        }
        assert!(
            dark_in_lead >= 200 && bright_in_lead >= 150,
            "{label}: expected wire interior ({dark_in_lead}) and edges ({bright_in_lead}) on indexed .glb"
        );

        // Verify smooth normals vary horizontally across the curved cylinder.
        let (_, _, normal) = decode_png(&tmp.path().join(format!("{label}-multi-normal.png")));
        let mut min_nx = 255u8;
        let mut max_nx = 0u8;
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                let is_lead = (matte[i] as i32 - 255).abs() <= 5
                    && (matte[i + 1] as i32 - 203).abs() <= 5
                    && (matte[i + 2] as i32 - 108).abs() <= 5;
                if is_lead && (y as i32 - ly as i32).abs() < 8 {
                    min_nx = min_nx.min(normal[i]);
                    max_nx = max_nx.max(normal[i]);
                }
            }
        }
        assert!(
            max_nx.saturating_sub(min_nx) >= 120,
            "{label}: expected smooth horizontal normal gradient across cylinder, got {min_nx}..{max_nx}"
        );

        // Verify planar shadow on ground_y = 0.5 by comparing against scene:shadows(false).
        let noshad_out = tmp.path().join(format!("{label}-noshad.png"));
        let mut ns_args = vec![
            "render",
            no_shadow_scene.to_str().unwrap(),
            "--still",
            "0",
            "--width",
            "480",
            "--height",
            "270",
            "--msaa",
            "1",
            "--pass",
            "guide",
            "--out",
            noshad_out.to_str().unwrap(),
        ];
        ns_args.extend_from_slice(flags);
        assert!(run_cli(&ns_args).status.success());
        let (_, _, guide_s) = decode_png(&tmp.path().join(format!("{label}-multi-guide.png")));
        let (_, _, guide_ns) = decode_png(&noshad_out);
        let shadow_px = guide_s
            .as_chunks::<4>()
            .0
            .iter()
            .zip(guide_ns.as_chunks::<4>().0.iter())
            .filter(|(s, ns)| {
                let sl = s[0] as i32 + s[1] as i32 + s[2] as i32;
                let nsl = ns[0] as i32 + ns[1] as i32 + ns[2] as i32;
                nsl - sl > 80 && s[0] < 100 && s[1] < 100 && s[2] < 100
            })
            .count();
        assert!(
            shadow_px >= 100,
            "{label}: expected grounded shadow pixels from .glb on y=0.5, got {shadow_px}"
        );
    }

    if lead_centroids.len() == 2 {
        let (_, cx, cy) = lead_centroids[0];
        let (_, gx, gy) = lead_centroids[1];
        assert!(
            (cx - gx).abs() <= 2.0 && (cy - gy).abs() <= 2.0,
            "CPU ({cx:.2},{cy:.2}) diverged from GPU ({gx:.2},{gy:.2})"
        );
    }
}

#[test]
fn glb_sandbox_blocks_traversal_and_allows_assets_dir() {
    let tmp = TempDir::new("glb-sandbox");
    let scene_dir = tmp.path().join("scenes");
    let assets_dir = tmp.path().join("shared_assets");
    std::fs::create_dir_all(&scene_dir).unwrap();
    std::fs::create_dir_all(&assets_dir).unwrap();

    write_smooth_cylinder_glb(&assets_dir.join("shared.glb"));
    std::fs::write(scene_dir.join("fake.txt"), b"not glb").unwrap();

    let make_scene = |name: &str, model_ref: &str| {
        let p = scene_dir.join(name);
        let src = format!(
            "return {{ fps = 24, shots = {{ {{ name = 's', frames = 4, stage = function(scene, beat) scene:model({model_ref:?}, vec(0,0,0), {{ height = 1.0 }}) scene:camera(vec(0,2,5), vec(0,0.5,0), 35) end }} }} }}"
        );
        std::fs::write(&p, src).unwrap();
        p
    };

    let s_dotdot = make_scene("dotdot.luau", "../shared_assets/shared.glb");
    let s_abs = make_scene(
        "abs.luau",
        &assets_dir.join("shared.glb").display().to_string(),
    );
    let s_txt = make_scene("txt.luau", "fake.txt");
    for s in [&s_dotdot, &s_abs, &s_txt] {
        let out = run_cli(&["validate", s.to_str().unwrap()]);
        assert!(
            !out.status.success(),
            "expected failure for {}",
            s.display()
        );
    }

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(assets_dir.join("shared.glb"), scene_dir.join("escape.glb"))
            .unwrap();
        let s_sym = make_scene("sym.luau", "escape.glb");
        let out = run_cli(&["validate", s_sym.to_str().unwrap()]);
        assert!(!out.status.success(), "expected symlink escape blocked");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("traversal"),
            "expected traversal error, got: {stderr}"
        );
    }

    let s_shared = make_scene("shared.luau", "shared.glb");
    let deny = run_cli(&["validate", s_shared.to_str().unwrap()]);
    assert!(
        !deny.status.success(),
        "expected missing without --assets-dir"
    );

    let ok = run_cli(&[
        "validate",
        s_shared.to_str().unwrap(),
        "--assets-dir",
        assets_dir.to_str().unwrap(),
        "--json",
    ]);
    assert!(
        ok.status.success(),
        "expected success with --assets-dir: {}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let rep: Value = serde_json::from_slice(&ok.stdout).unwrap();
    assert_eq!(rep["models_loaded"][0].as_str(), Some("shared.glb"));
}

#[test]
fn glb_instancing_parallel_jobs_deterministic() {
    let tmp = TempDir::new("glb-jobs");
    let doc = doctor_json();
    let flags = backend_flags(&doc);

    write_smooth_cylinder_glb(&tmp.path().join("prop.glb"));
    let scene = tmp.path().join("crowd.luau");
    std::fs::write(
        &scene,
        r#"
return {
    fps = 24,
    shots = {
        {
            name = "crowd",
            frames = 12,
            stage = function(scene, beat)
                scene:sky(0xe8e1ce, 0x758596, vec(0.65, 0.83, 0.42), 90)
                scene:ground(40, 0x8d959b, 0, 1.0)
                scene:model("prop.glb", vec(mix(-2, 2, beat.u), 0, 0), { height = 1.6, anchor = "bottom_center", group = LEAD })
                scene:group(PROP)
                for i = 0, 199 do
                    local x = (i % 20) * 1.2 - 11.4
                    local z = -3.0 - math.floor(i / 20) * 1.2
                    scene:box(vec(x, 0.35, z), vec(0.4, 0.7, 0.4), 0x4488aa)
                end
                scene:camera(vec(0, 4.0, 9.0), vec(0, 0.8, -2.0), 35)
            end,
        },
    },
}
"#,
    )
    .unwrap();

    let out1 = tmp.path().join("j1.mp4");
    let out4 = tmp.path().join("j4.mp4");
    for (out, jobs) in [(&out1, "1"), (&out4, "4")] {
        let mut args = vec![
            "render",
            scene.to_str().unwrap(),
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
    let sheet1 = std::fs::read(tmp.path().join("j1.sheet.png")).unwrap();
    let sheet4 = std::fs::read(tmp.path().join("j4.sheet.png")).unwrap();
    assert_eq!(sheet1, sheet4, "parallel GLB/instancing sheets must match");
}

#[test]
fn mirrored_glb_normal_parity_gpu_vs_cpu() {
    let tmp = TempDir::new("glb-mirror");
    let doc = doctor_json();
    if doc["gpu"]["available"].as_bool() != Some(true) {
        eprintln!("skipping mirrored_glb_normal_parity_gpu_vs_cpu: no Vulkan adapter");
        return;
    }
    let flags = backend_flags(&doc);
    let glb_path = tmp.path().join("cyl.glb");
    write_smooth_cylinder_glb(&glb_path);

    let scene = tmp.path().join("mirror.luau");
    std::fs::write(
        &scene,
        r#"
return {
    fps = 24,
    shots = {
        {
            name = "mirror",
            frames = 4,
            stage = function(scene, beat)
                scene:sky(0xe8e1ce, 0x758596, vec(0.65, 0.83, 0.42), 90)
                scene:model("cyl.glb", vec(0, 0, 0), { height = 2.0, scale = vec(-1, 1, 1), anchor = "bottom_center", group = LEAD })
                scene:camera(vec(0, 1.2, 4.5), vec(0, 1.0, 0), 40)
            end,
        },
    },
}
"#,
    )
    .unwrap();

    let gpu_png = tmp.path().join("gpu-normal.png");
    let cpu_png = tmp.path().join("cpu-normal.png");
    let mut gpu_args = vec![
        "render",
        scene.to_str().unwrap(),
        "--still",
        "0",
        "--width",
        "320",
        "--height",
        "180",
        "--pass",
        "normal",
        "--out",
        gpu_png.to_str().unwrap(),
    ];
    gpu_args.extend_from_slice(&flags);
    assert!(run_cli(&gpu_args).status.success());
    assert!(
        run_cli(&[
            "render",
            scene.to_str().unwrap(),
            "--still",
            "0",
            "--width",
            "320",
            "--height",
            "180",
            "--pass",
            "normal",
            "--cpu-raster",
            "--out",
            cpu_png.to_str().unwrap(),
        ])
        .status
        .success()
    );
    let (_, _, g) = decode_png(&gpu_png);
    let (_, _, c) = decode_png(&cpu_png);
    let diff = crate::common::mean_abs_rgb_diff(&g, &c);
    assert!(
        diff < 2.0,
        "mirrored GLB normal GPU vs CPU diverged: {diff:.3}"
    );
}
