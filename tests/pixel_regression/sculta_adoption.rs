use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

use crate::common::{TempDir, bin, run_cli};

#[test]
fn validate_emits_geometry_lint_codes_for_intersection_and_floating() {
    let dir = TempDir::new("sculta-geom-lint");
    let scene = dir.path().join("lint.luau");
    std::fs::write(
        &scene,
        r#"
return {
    fps = 24,
    shots = {{
        name = "s1",
        frames = 12,
        stage = function(scene, beat)
            scene:ground(40, 0x888888, 0)
            scene:group(SET)
            scene:box(vec(0, 1.0, 0), vec(2.0, 2.0, 0.4), 0x445566)
            scene:group(LEAD)
            scene:box(vec(0, 0.5, 0.1), vec(0.6, 1.0, 0.6), 0xff5500)
            scene:group(PROP)
            scene:box(vec(4.0, 0.65, 0), vec(1.0, 1.0, 1.0), 0x00aaff)
            scene:camera(vec(2, 2.5, 8), vec(1.5, 0.8, 0), 35)
        end,
    }},
}
"#,
    )
    .unwrap();

    let out = run_cli(&["validate", scene.to_str().unwrap(), "--json"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let rep: Value = serde_json::from_slice(&out.stdout).expect("json");
    let lint = rep["geometry_lint"]
        .as_array()
        .expect("geometry_lint array");
    let codes: Vec<&str> = lint.iter().filter_map(|x| x["code"].as_str()).collect();
    assert!(codes.contains(&"PART_INTERSECTION"), "got: {lint:?}");
    assert!(codes.contains(&"FLOATING_OBJECT"), "got: {lint:?}");
}

#[test]
fn mcp_stdio_end_to_end_with_inline_png_root_guard_and_ledger() {
    let dir = TempDir::new("sculta-mcp-e2e");
    let scene = dir.path().join("mini.luau");
    let log_path = dir.path().join("mcp.jsonl");
    std::fs::write(
        &scene,
        r#"
return {
    fps = 24,
    shots = {{
        name = "s1",
        frames = 12,
        stage = function(scene, beat)
            scene:ground(20, 0x888888, 0)
            scene:group(LEAD)
            scene:box(vec(0, 0.5, 0), vec(1.0, 1.0, 1.0), 0xff5500)
            scene:camera(vec(0, 1.5, 5), vec(0, 0.5, 0), 35)
        end,
    }},
}
"#,
    )
    .unwrap();

    let mut child = Command::new(bin())
        .args([
            "mcp",
            "--root",
            dir.path().to_str().unwrap(),
            "--log",
            log_path.to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn mg-render mcp");

    let mut stdin = child.stdin.take().expect("stdin");
    let requests = [
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }),
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "inspect", "arguments": { "topic": "geometry-safety" } }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": { "name": "validate", "arguments": { "scene": scene.to_str().unwrap() } }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": { "name": "validate", "arguments": { "scene": scene.to_str().unwrap() } }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": { "name": "validate", "arguments": { "scene": "/etc/passwd" } }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": "render",
                "arguments": {
                    "scene": scene.to_str().unwrap(),
                    "still": 0,
                    "draft": true,
                    "cpu_raster": true,
                    "inline": true
                }
            }
        }),
    ];
    for req in &requests {
        writeln!(stdin, "{req}").expect("write request");
    }
    drop(stdin);

    let output = child.wait_with_output().expect("wait mcp");
    assert!(
        output.status.success(),
        "mcp stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let resps: Vec<Value> = stdout
        .lines()
        .map(|l| serde_json::from_str(l).expect("valid json-rpc response"))
        .collect();
    assert_eq!(resps.len(), requests.len(), "stdout: {stdout}");

    // tools/list returns 4 compact tools.
    assert_eq!(resps[1]["result"]["tools"].as_array().unwrap().len(), 4);

    // progressive inspect(topic="geometry-safety") serves the embedded doc including sculta recipe.
    let doc_text = resps[2]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        doc_text.contains("sculta"),
        "expected sculta workflow in skill doc"
    );

    // 2nd validate is delta-first ("unchanged").
    assert!(
        resps[4]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("unchanged")
    );

    // --root rejects escape outside workspace root.
    assert_eq!(resps[5]["result"]["isError"], true);
    assert!(
        resps[5]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("escapes allowed root")
    );

    // render returned inline base64 PNG image block.
    assert_eq!(resps[6]["result"]["isError"], false, "{}", resps[6]);
    let content = resps[6]["result"]["content"].as_array().unwrap();
    assert_eq!(content.len(), 2, "expected text + image block");
    assert_eq!(content[1]["type"], "image");
    assert_eq!(content[1]["mimeType"], "image/png");
    assert!(!content[1]["data"].as_str().unwrap().is_empty());

    // Ledger parses the generated JSONL cleanly.
    let l_out = run_cli(&["ledger", log_path.to_str().unwrap(), "--json"]);
    assert!(
        l_out.status.success(),
        "ledger stderr: {}",
        String::from_utf8_lossy(&l_out.stderr)
    );
    let ledger: Value = serde_json::from_slice(&l_out.stdout).expect("ledger json");
    assert_eq!(ledger["ok"], true);
    assert_eq!(ledger["schema_version"], 1);
    assert_eq!(ledger["errors"], 1);
    assert_eq!(ledger["inline_images"], 1);
    assert!(ledger["buckets"]["skill_docs"].as_u64().unwrap() > 0);
    assert!(ledger["buckets"]["diagnostics_renders"].as_u64().unwrap() >= 350);
    assert!(ledger["total_direct_tokens"].as_u64().unwrap() > 0);
}
