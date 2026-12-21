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
