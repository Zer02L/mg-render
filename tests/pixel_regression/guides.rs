use crate::common::{TempDir, backend_flags, decode_png, doctor_json, run_cli};

#[test]
fn guides_overlay_draws_crosshair_on_gpu_and_cpu() {
    let tmp = TempDir::new("guides");
    let doc = doctor_json();
    let mut modes = vec![("cpu", vec!["--cpu-raster"])];
    if doc["gpu"]["available"].as_bool() == Some(true) {
        modes.push(("gpu", backend_flags(&doc)));
    }

    for (label, flags) in modes {
        let base_path = tmp.path().join(format!("{label}-plain.png"));
        let guided_path = tmp.path().join(format!("{label}-guides.png"));

        let mut base_args = vec![
            "render",
            "examples/starter.luau",
            "--still",
            "0",
            "--width",
            "480",
            "--height",
            "270",
            "--pass",
            "clean",
            "--out",
            base_path.to_str().unwrap(),
        ];
        base_args.extend_from_slice(&flags);
        assert!(run_cli(&base_args).status.success(), "{label} plain failed");

        let mut guided_args = vec![
            "render",
            "examples/starter.luau",
            "--still",
            "0",
            "--width",
            "480",
            "--height",
            "270",
            "--pass",
            "clean",
            "--guides",
            "--out",
            guided_path.to_str().unwrap(),
        ];
        guided_args.extend_from_slice(&flags);
        assert!(
            run_cli(&guided_args).status.success(),
            "{label} guides failed"
        );

        let (w, h, plain) = decode_png(&base_path);
        let (_, _, guided) = decode_png(&guided_path);
        let cx = (w / 2) as usize;
        let cy = (h / 2) as usize;
        let c_idx = (cy * (w as usize) + cx) * 4;
        // Center pixel on clean frame 0 is wall/background; crosshair blends bright orange (1.0, 0.45, 0.16) @ 0.85.
        let r = guided[c_idx] as i32;
        let g = guided[c_idx + 1] as i32;
        let b = guided[c_idx + 2] as i32;
        assert!(
            r > 200 && r > g + 60 && r > b + 120,
            "{label}: expected orange crosshair at ({cx},{cy}), got ({r},{g},{b})"
        );
        // Also confirm thirds/safe-frame modified thousands of pixels cleanly.
        let diff_count = plain
            .as_chunks::<4>()
            .0
            .iter()
            .zip(guided.as_chunks::<4>().0.iter())
            .filter(|(a, b)| a[0] != b[0] || a[1] != b[1] || a[2] != b[2])
            .count();
        assert!(
            diff_count >= 1500,
            "{label}: --guides changed too few pixels ({diff_count})"
        );
    }
}

#[test]
fn guides_do_not_contaminate_control_passes() {
    let tmp = TempDir::new("guides_iso");
    let doc = doctor_json();
    let mut modes = vec![("cpu", vec!["--cpu-raster"])];
    if doc["gpu"]["available"].as_bool() == Some(true) {
        modes.push(("gpu", backend_flags(&doc)));
    }

    for (label, flags) in modes {
        let plain_base = tmp.path().join(format!("{label}-plain.png"));
        let guided_base = tmp.path().join(format!("{label}-guided.png"));

        let mut plain_args = vec![
            "render",
            "examples/starter.luau",
            "--still",
            "0",
            "--width",
            "480",
            "--height",
            "270",
            "--passes",
            "guide,depth,matte,normal,edge",
            "--out",
            plain_base.to_str().unwrap(),
        ];
        plain_args.extend_from_slice(&flags);
        let p_out = run_cli(&plain_args);
        assert!(
            p_out.status.success(),
            "{label} plain multipass failed: {}",
            String::from_utf8_lossy(&p_out.stderr)
        );

        let mut guided_args = vec![
            "render",
            "examples/starter.luau",
            "--still",
            "0",
            "--width",
            "480",
            "--height",
            "270",
            "--passes",
            "guide,depth,matte,normal,edge",
            "--guides",
            "--out",
            guided_base.to_str().unwrap(),
        ];
        guided_args.extend_from_slice(&flags);
        let g_out = run_cli(&guided_args);
        assert!(
            g_out.status.success(),
            "{label} guided multipass failed: {}",
            String::from_utf8_lossy(&g_out.stderr)
        );

        let (w, h, plain_guide) = decode_png(&tmp.path().join(format!("{label}-plain-guide.png")));
        let (_, _, guided_guide) =
            decode_png(&tmp.path().join(format!("{label}-guided-guide.png")));
        let cx = (w / 2) as usize;
        let cy = (h / 2) as usize;
        let c_idx = (cy * (w as usize) + cx) * 4;
        let r = guided_guide[c_idx] as i32;
        let g = guided_guide[c_idx + 1] as i32;
        let b = guided_guide[c_idx + 2] as i32;
        assert!(
            r > 200 && r > g + 60 && r > b + 120,
            "{label}: expected orange crosshair on guide at ({cx},{cy}), got ({r},{g},{b})"
        );
        let diff_count = plain_guide
            .as_chunks::<4>()
            .0
            .iter()
            .zip(guided_guide.as_chunks::<4>().0.iter())
            .filter(|(a, b)| a[0] != b[0] || a[1] != b[1] || a[2] != b[2])
            .count();
        assert!(
            diff_count >= 1500,
            "{label}: --guides changed too few guide pixels ({diff_count})"
        );

        for pass in ["depth", "matte", "normal", "edge"] {
            let (_, _, p_rgba) = decode_png(&tmp.path().join(format!("{label}-plain-{pass}.png")));
            let (_, _, g_rgba) = decode_png(&tmp.path().join(format!("{label}-guided-{pass}.png")));
            assert_eq!(
                p_rgba, g_rgba,
                "{label}: --guides must not contaminate `{pass}` pass"
            );
        }
    }
}
