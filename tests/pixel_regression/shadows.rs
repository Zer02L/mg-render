use crate::common::{TempDir, backend_flags, decode_png, doctor_json, mean_abs_rgb_diff, run_cli};

#[test]
fn grounded_box_casts_connected_shadow_and_custom_ground_y() {
    let tmp = TempDir::new("shadow");
    let doc = doctor_json();
    let mut modes = vec![("cpu", vec!["--cpu-raster"])];
    if doc["gpu"]["available"].as_bool() == Some(true) {
        modes.push(("gpu", backend_flags(&doc)));
    }

    let make_scene = |ground_y: f32, shadows: bool, grid: f32| {
        format!(
            r#"
return {{
    fps = 24,
    shots = {{
        {{
            name = "shadow-check",
            frames = 4,
            stage = function(scene, beat)
                scene:sky(0xe8e8e8, 0xc8d0d8, vec(0.7, 0.7, 0.0), 120)
                scene:shadows({shadows})
                scene:ground(40, 0xd8dee4, {ground_y}, {grid})
                scene:group(PROP)
                scene:box(vec(0, {by}, 0), vec(1.0, 1.0, 1.0), 0xff511b)
                scene:camera(vec(-0.5, {cy}, 6.0), vec(-0.5, {ly}, 0.0), 35)
            end,
        }},
    }},
}}
"#,
            by = ground_y + 0.5,
            cy = ground_y + 4.5,
            ly = ground_y + 0.3,
        )
    };

    for (label, flags) in modes {
        let on_scene = tmp.path().join(format!("{label}-on.luau"));
        let off_scene = tmp.path().join(format!("{label}-off.luau"));
        std::fs::write(&on_scene, make_scene(2.0, true, 1.0)).unwrap();
        std::fs::write(&off_scene, make_scene(2.0, false, 0.0)).unwrap();

        let on_png = tmp.path().join(format!("{label}-on.png"));
        let off_png = tmp.path().join(format!("{label}-off.png"));

        let mut on_args = vec![
            "render",
            on_scene.to_str().unwrap(),
            "--still",
            "0",
            "--width",
            "480",
            "--height",
            "270",
            "--msaa",
            "1",
            "--out",
            on_png.to_str().unwrap(),
        ];
        on_args.extend_from_slice(&flags);
        assert!(
            run_cli(&on_args).status.success(),
            "{label} shadow on failed"
        );

        let mut off_args = vec![
            "render",
            off_scene.to_str().unwrap(),
            "--still",
            "0",
            "--width",
            "480",
            "--height",
            "270",
            "--msaa",
            "1",
            "--out",
            off_png.to_str().unwrap(),
        ];
        off_args.extend_from_slice(&flags);
        assert!(
            run_cli(&off_args).status.success(),
            "{label} shadow off failed"
        );

        let (_, _, on_rgba) = decode_png(&on_png);
        let (_, _, off_rgba) = decode_png(&off_png);

        // Dark gray shadow pixels (74, 73, 76 blended gently with horizon haze -> luminance < 140)
        // must appear on the elevated y=2.0 ground plane when shadows are enabled.
        let count_dark_gray = |rgba: &[u8]| {
            rgba.as_chunks::<4>()
                .0
                .iter()
                .filter(|px| {
                    let r = px[0] as i32;
                    let g = px[1] as i32;
                    let b = px[2] as i32;
                    r < 145 && g < 145 && b < 145 && (r - b).abs() < 25
                })
                .count()
        };
        let dark_on = count_dark_gray(&on_rgba);
        let dark_off = count_dark_gray(&off_rgba);
        assert!(
            dark_on > dark_off + 250,
            "{label}: expected connected shadow on y=2.0 ground (dark_on={dark_on}, dark_off={dark_off})"
        );

        // Verify procedural ground grid introduced visible variation vs flat ground off-shadow.
        let diff = mean_abs_rgb_diff(&on_rgba, &off_rgba);
        assert!(
            diff > 1.5,
            "{label}: expected shadow+grid difference > 1.5, got {diff:.2}"
        );
    }
}

#[test]
fn colored_ground_preserves_tint_and_grid_under_shadow() {
    let tmp = TempDir::new("shadow-tint");
    let doc = doctor_json();
    let mut modes = vec![("cpu", vec!["--cpu-raster"])];
    if doc["gpu"]["available"].as_bool() == Some(true) {
        modes.push(("gpu", backend_flags(&doc)));
    }

    let scene = tmp.path().join("blue_ground.luau");
    std::fs::write(
        &scene,
        r#"
return {
    fps = 24,
    shots = {
        {
            name = "blue-shadow",
            frames = 4,
            stage = function(scene, beat)
                scene:sky(0xdce8f8, 0xa8c0e0, vec(0.65, 0.7, 0.0), 120)
                scene:ground(40, 0x5888d8, 0.0, 1.0)
                scene:group(PROP)
                scene:box(vec(0, 1.0, 0), vec(1.5, 2.0, 1.5), 0xff511b)
                scene:camera(vec(-1.0, 4.2, 6.5), vec(-1.0, 0.2, 0.0), 35)
            end,
        },
    },
}
"#,
    )
    .unwrap();

    for (label, flags) in modes {
        let png = tmp.path().join(format!("{label}-blue.png"));
        let mut args = vec![
            "render",
            scene.to_str().unwrap(),
            "--still",
            "0",
            "--width",
            "480",
            "--height",
            "270",
            "--msaa",
            "1",
            "--out",
            png.to_str().unwrap(),
        ];
        args.extend_from_slice(&flags);
        assert!(run_cli(&args).status.success(), "{label} failed");

        let (_, _, rgba) = decode_png(&png);
        let mut blue_shadow_px = 0usize;
        let mut min_luma = 255u32;
        let mut max_luma = 0u32;
        for px in rgba.as_chunks::<4>().0 {
            let r = px[0] as i32;
            let g = px[1] as i32;
            let b = px[2] as i32;
            // Inside the shadow on blue ground, blue stays noticeably stronger than red.
            if b > r + 15 && b < 150 && r < 110 && g < 130 {
                blue_shadow_px += 1;
                let lum = (r + g + b) as u32 / 3;
                min_luma = min_luma.min(lum);
                max_luma = max_luma.max(lum);
            }
        }
        assert!(
            blue_shadow_px >= 200,
            "{label}: expected blue-tinted shadow pixels, got {blue_shadow_px}"
        );
        assert!(
            max_luma.saturating_sub(min_luma) >= 6,
            "{label}: expected grid line luminance variation inside shadow, got {min_luma}..{max_luma}"
        );
    }
}

#[test]
fn shadow_map_casts_onto_elevated_set_with_parity_and_pass_isolation() {
    let tmp = TempDir::new("shadow-map");
    let doc = doctor_json();
    let has_gpu = doc["gpu"]["available"].as_bool() == Some(true);

    // A wide bright elevated SET deck at y=3.0 and a PROP blocker hovering above it at y=5.5.
    // Under `planar`, the shadow projects onto y=0.0 (below the deck) so the deck stays unshadowed.
    // Under `map`, the shadow lands directly on top of the deck!
    let scene = tmp.path().join("bridge.luau");
    std::fs::write(
        &scene,
        r#"
return {
    fps = 24,
    shots = {
        {
            name = "bridge-shadow",
            frames = 4,
            stage = function(scene, beat)
                scene:sky(0xe8ecf0, 0xb8c8d8, vec(0.0, 1.0, 0.25), 120)
                scene:ground(60, 0x8d959b, 0.0, 0.0)
                scene:group(SET)
                scene:box(vec(0, 2.75, 0), vec(10.0, 0.5, 10.0), 0xd8dce0)
                scene:group(PROP)
                scene:box(vec(0, 5.5, 0), vec(2.4, 0.8, 2.4), 0xff511b)
                scene:camera(vec(0.0, 11.0, 9.0), vec(0.0, 3.0, -1.0), 35)
            end,
        },
    },
}
"#,
    )
    .unwrap();

    let count_deck_shadow = |rgba: &[u8]| -> usize {
        rgba.as_chunks::<4>()
            .0
            .iter()
            .filter(|px| {
                let r = px[0] as i32;
                let g = px[1] as i32;
                let b = px[2] as i32;
                // Lit white deck is bright (> 225); shadowed deck is neutral gray (~180..205).
                r > 130 && r < 215 && g > 130 && g < 215 && b > 130 && b < 218 && (r - b).abs() < 20
            })
            .count()
    };

    let mut backends = vec![("cpu", vec!["--cpu-raster"])];
    if has_gpu {
        backends.push(("gpu", backend_flags(&doc)));
    }

    let mut map_frames = Vec::new();
    for (label, flags) in &backends {
        for mode in ["planar", "map", "off"] {
            let out_png = tmp.path().join(format!("{label}-{mode}.png"));
            let mut args = vec![
                "render",
                scene.to_str().unwrap(),
                "--still",
                "0",
                "--width",
                "320",
                "--height",
                "180",
                "--msaa",
                "1",
                "--shadows",
                mode,
                "--out",
                out_png.to_str().unwrap(),
            ];
            args.extend_from_slice(flags);
            let res = run_cli(&args);
            assert!(
                res.status.success(),
                "{label}/{mode} failed: {}",
                String::from_utf8_lossy(&res.stderr)
            );
        }

        let (_, _, planar_rgba) = decode_png(&tmp.path().join(format!("{label}-planar.png")));
        let (_, _, map_rgba) = decode_png(&tmp.path().join(format!("{label}-map.png")));
        let (_, _, off_rgba) = decode_png(&tmp.path().join(format!("{label}-off.png")));

        let s_planar = count_deck_shadow(&planar_rgba);
        let s_map = count_deck_shadow(&map_rgba);
        let s_off = count_deck_shadow(&off_rgba);
        assert!(
            s_map > s_planar + 300,
            "{label}: expected shadow map to darken elevated SET deck (map={s_map}, planar={s_planar}, off={s_off})"
        );
        assert!(
            s_map > s_off + 300,
            "{label}: expected shadow map to darken deck vs off (map={s_map}, off={s_off})"
        );
        // Planar and off match on the elevated deck since planar misses the deck entirely.
        let planar_vs_off = mean_abs_rgb_diff(&planar_rgba, &off_rgba);
        assert!(
            planar_vs_off < 1.5,
            "{label}: planar should not shadow deck differently from off (mad={planar_vs_off:.2})"
        );
        map_frames.push((label, map_rgba));
    }

    if map_frames.len() == 2 {
        let mad = mean_abs_rgb_diff(&map_frames[0].1, &map_frames[1].1);
        assert!(
            mad < 1.5,
            "shadow map GPU vs CPU parity diverged: mean_abs_diff={mad:.2}"
        );
    }

    // Control passes must remain identical across planar, map, and off.
    let flags = if has_gpu {
        backend_flags(&doc)
    } else {
        vec!["--cpu-raster"]
    };
    for pass in ["depth", "matte", "normal", "wire", "clean", "edge"] {
        let mut outs = Vec::new();
        for mode in ["planar", "map", "off"] {
            let p = tmp.path().join(format!("iso-{pass}-{mode}.png"));
            let mut args = vec![
                "render",
                scene.to_str().unwrap(),
                "--still",
                "0",
                "--width",
                "240",
                "--height",
                "135",
                "--msaa",
                "1",
                "--pass",
                pass,
                "--shadows",
                mode,
                "--out",
                p.to_str().unwrap(),
            ];
            args.extend_from_slice(&flags);
            assert!(run_cli(&args).status.success(), "iso {pass}/{mode} failed");
            outs.push(decode_png(&p).2);
        }
        assert_eq!(
            outs[0], outs[1],
            "pass `{pass}` changed between planar and map"
        );
        assert_eq!(
            outs[0], outs[2],
            "pass `{pass}` changed between planar and off"
        );
    }
}
