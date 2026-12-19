---
name: mg-render
description: Create, validate, visually inspect, and render silent 3D motion-guide videos (guide, wire, depth, matte, clean) using the headless `mg-render` Rust/wgpu/Luau engine before spending AI video generation credits.
---

# `mg-render` AI Motion-Guide Skill

Turn a brief into an approved shot list, a validated Luau blocking scene, inspected draft PNGs, and a silent 1080p 3D motion guide (plus `wire`, `depth`, `matte`, and `clean` passes) before calling paid video models.

## 5-Step Directorial Workflow

1. **Discover environment & existing scenes:**
   ```bash
   mg-render doctor --json
   mg-render list --dir films --json
   ```
   `mg-render` disables MangoHud automatically on Linux and searches standard NixOS/system paths for `ffmpeg`/`ffprobe`. If no Vulkan GPU/ICD is available, it falls back to the built-in pure-Rust CPU rasterizer (`--cpu-raster`). `ffmpeg.hw_encoders` lists hardware encoders such as `h264_nvenc`.

2. **Approve the `shot-list` before writing code:**
   Read [workflow.md](references/workflow.md) and draft the shot-list table first: whole integer frames, verified frame sum (`sum(frames) == duration_s * fps`), real-world dimensions in metres, crew-realistic camera positions, scale anchors, and an explicit **Greybox Limitations** list.

3. **Block the scene & validate fast (CPU-only, < 50 ms):**
   ```bash
   mg-render new my-scene --dir films
   ```
   Edit **only** `films/my-scene.luau` using [luau-api.md](references/luau-api.md). Assign semantic groups (`GROUND`, `SET`, `PROP`, `LEAD`, `SECOND`, `CROWD`, `FX`, `BACKDROP`) so `--pass matte` and `--pass clean` work automatically, then check timings and errors:
   ```bash
   mg-render info films/my-scene.luau --json
   mg-render validate films/my-scene.luau --json
   ```
   Fix every reported `file:line: message` before rendering.

4. **Draft visual review & "change one thing at a time" iteration:**
   ```bash
   mg-render render films/my-scene.luau --draft --contact-sheet --cuts --guides --out renders/my-scene-draft.mp4 --json
   ```
   `--draft` renders at `960x540` (zero-copy 256-byte row alignment) and writes:
   - `renders/my-scene-draft.sheet.png` (3×3 grid with shot, frame, timestamp, lens HUD)
   - `renders/my-scene-draft.cuts.png` (`OUT` / `IN` frame pairs across every cut)
   - `--guides` overlays rule-of-thirds, 90% safe-frame, and center crosshair for sharper framing checks.

   Inspect the PNGs directly with your image-reading tool. Change **one variable at a time** (lens OR camera height OR blocking timing) and iterate quickly with `--still <frame>`, `--shot N --draft`, and **`--force`** when intentionally overwriting an existing take (outputs are protected from accidental overwrite by default).

5. **Final 1080p export & video-model handoff:**
   ```bash
   mg-render render films/my-scene.luau --hw auto --out renders/my-scene-guide.mp4 --json
   mg-render render films/my-scene.luau --hw auto --pass depth --out renders/my-scene-depth.mp4 --json
   mg-render render films/my-scene.luau --hw auto --pass matte --out renders/my-scene-matte.mp4 --json
   mg-render render films/my-scene.luau --hw auto --pass wire  --out renders/my-scene-wire.mp4  --json
   ```
   Use `--hw nvenc` (or `vaapi`/`videotoolbox`/`off`), `--jobs N` for heavy procedural scenes (100k+ tris/frame), and `--cpu-raster` on GPU-less VPS/Docker hosts. Every JSON manifest records `scene_sha256`, `video_sha256`, and the actual `encoder` used.

   Stop before any paid cloud video generation. Prepare lookdev prompts and the 7-section `[GOAL] / [REFERENCES] / [CONTINUITY] / [TIMED SHOTS] / [VISUAL STYLE] / [AUDIO] / [EXCLUSIONS]` handoff prompt from [workflow.md](references/workflow.md), and report MP4 paths, hashes, shot timings, GPU/CPU adapter, encoder, and export time.

## Luau Gotchas for LLMs

- Inequality is **`~=`**, NOT `!=`.
- Arrays/tables are **1-based** (`shots[1]`, `for i = 1, #list do`).
- Declare variables with **`local`** — globals are read-only in the sandbox.
- Keep `stage(scene, beat)` **pure and stateless** in `beat` so `--still`, `--shot N`, and parallel `--jobs N` stay deterministic.
- Prefer `vec(x, y, z)` (or built-in `vector.create(x, y, z)`) for 3D positions/sizes.
- Use `ink(0xff511b)` for unshaded flat colors (backdrop peaks, stripes, sun disc, gaze arrows).
- Pass **`--force`** when intentionally replacing an existing `.mp4`, `.json`, or `.png` output.
- Loops have a 500 ms / 500k-step budget and 64 MiB RAM limit per frame.
