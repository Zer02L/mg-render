use crate::common::{TempDir, backend_flags, doctor_json, run_cli};
use serde_json::Value;

#[test]
fn track_command_tracks_moving_ball_and_writes_debug_png() {
    let doctor = doctor_json();
    if doctor["ffmpeg"]["available"].as_bool() != Some(true) {
        eprintln!("skipping track integration test: ffmpeg unavailable");
        return;
    }

    let tmp = TempDir::new("track");
    let scene_mp4 = tmp.path().join("ball.mp4");
    let params_json = tmp.path().join("track.json");
    let debug_png = tmp.path().join("track.debug.png");

    // 1. Render a short draft clip of starter.luau (moving LEAD ball).
    let mut render_args = vec![
        "render",
        "examples/starter.luau",
        "--draft",
        "--shot",
        "1",
        "--frames",
        "18",
        "--out",
    ];
    let scene_str = scene_mp4.to_str().unwrap();
    render_args.push(scene_str);
    render_args.extend(backend_flags(&doctor));
    render_args.push("--json");
    let r_out = run_cli(&render_args);
    assert!(
        r_out.status.success(),
        "render failed: {}",
        String::from_utf8_lossy(&r_out.stderr)
    );

    // 2. Track the starting point of the ball (known from starter.luau analytic projection).
    let (start_x, start_y) = crate::common::expected_starter_ball_center(0, 960, 540);
    let point_arg = format!("{start_x:.1},{start_y:.1}");
    let track_out = run_cli(&[
        "track",
        scene_str,
        "--point",
        &point_arg,
        "--slot",
        "params2",
        "--simplify",
        "0.002",
        "--debug-out",
        debug_png.to_str().unwrap(),
        "--out",
        params_json.to_str().unwrap(),
        "--json",
    ]);
    assert!(
        track_out.status.success(),
        "track failed: {}",
        String::from_utf8_lossy(&track_out.stderr)
    );

    let rep: Value = serde_json::from_slice(&track_out.stdout).expect("parse track json");
    assert_eq!(rep["ok"].as_bool(), Some(true));
    assert_eq!(rep["schema_version"].as_u64(), Some(1));
    assert_eq!(rep["slot"].as_str(), Some("params2"));
    assert_eq!(rep["frame_count"].as_u64(), Some(18));
    assert!(rep["keyframe_count"].as_u64().unwrap_or(0) >= 2);
    assert!(params_json.is_file());
    assert!(debug_png.is_file());

    // 3. Generated params.json must parse as valid PostParams.
    let raw = std::fs::read_to_string(&params_json).expect("read track json");
    let parsed: Value = serde_json::from_str(&raw).expect("parse generated params.json");
    assert!(parsed["params2"]["keyframes"].as_array().is_some());
}
