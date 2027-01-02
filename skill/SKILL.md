---
name: mg-render
description: Create, validate, visually inspect, and render silent 3D motion-guide videos (guide, wire, depth, matte, clean, normal, edge) using the headless `mg-render` Rust/wgpu/Luau engine before spending AI video generation credits.
---

# `mg-render` AI Motion-Guide Skill

Turn a brief into an approved shot list, a validated Luau blocking scene, inspected draft PNGs, and a silent 1080p 3D motion guide (plus `wire`, `depth`, `matte`, and `clean` passes) before calling paid video models.

## 5-Step Directorial Workflow

1. **Discover environment & existing scenes:**
   ```bash
   mg-render doctor --json
   mg-render list --dir films --json
   mg-render inspect-glb films/assets/car.glb --preview renders/car-quad.png --quad-view --json
   ```
   `mg-render` disables MangoHud automatically on Linux and searches standard NixOS/system paths for `ffmpeg`/`ffprobe`. If no Vulkan GPU/ICD is available, it falls back to the built-in pure-Rust CPU rasterizer (`--cpu-raster`). `ffmpeg.hw_encoders` lists hardware encoders such as `h264_nvenc`. Use `inspect-glb` before referencing an external `.glb` in Luau to verify AABB size, mesh/triangle count, normal status, and Draco absence.

2. **Approve the `shot-list` before writing code:**
   Read [workflow.md](references/workflow.md) and draft the shot-list table first: whole integer frames, verified frame sum (`sum(frames) == duration_s * fps`), real-world dimensions in metres, crew-realistic camera positions, scale anchors, and an explicit **Greybox Limitations** list.

3. **Block the scene & validate fast (CPU-only, < 50 ms):**
   ```bash
   mg-render new my-scene --dir films
   ```
   Edit **only** `films/my-scene.luau` using [luau-api.md](references/luau-api.md). Assign semantic groups (`GROUND`, `SET`, `PROP`, `LEAD`, `SECOND`, `CROWD`, `FX`, `BACKDROP`) so `--pass matte` and `--pass clean` work automatically, then check timings and errors:
   ```bash
   mg-render info films/my-scene.luau --json
   mg-render validate films/my-scene.luau [--width 1080 --height 1920] [--assets-dir shared_assets] [--all-frames --jobs 4] [--json]
   mg-render validate --shader fx.wgsl --json
   mg-render validate --params params.json --json
   ```
   `validate` checks first, midpoint, and last frames of every shot (pass `--all-frames` with optional `--jobs N` for exhaustive checks), accepts `--width`/`--height` (or scene-level `width`/`height` fields), emits `suggested_depth_range`, `framing[]` (bbox, clipping, safe-frame, `min_cam_dist`, plus `160×90` CPU occlusion probe `screen_coverage_percent` / `occluded_percent`), validates `postprod` WGSL shaders via `--shader` (reporting `uses_gbuffer`), and validates `params.json` via `--params`. All `--json` responses (including errors) include `schema_version: 1`. Fix every reported `file:line: message` before rendering.

4. **Draft visual review & "change one thing at a time" iteration:**
   ```bash
   mg-render render films/my-scene.luau --draft --contact-sheet --cuts --guides --out renders/my-scene-draft.mp4 --json
   ```
   `--draft` renders at `960x540` (zero-copy 256-byte row alignment, 4× MSAA on visual passes) and writes:
   - `renders/my-scene-draft.sheet.png` (shot-aware per-shot grid for 2..=16 shots or 3×3 uniform grid via `--sheet-mode`, with HUD timecodes and aspect-preserving tiles)
   - `renders/my-scene-draft.cuts.png` (`OUT` / `IN` frame pairs across every cut)
   - `--guides` overlays rule-of-thirds, 90% safe-frame, and center crosshair for sharper framing checks.

   Inspect the PNGs directly with your image-reading tool. Change **one variable at a time** (lens OR camera height OR blocking timing) and iterate quickly with `--still <frame> --quad-view`, `mg-render diff old.png new.png --out diff.png --json`, `--shot N --draft`, and **`--force`** when intentionally overwriting an existing take (outputs are protected from accidental overwrite by default).

5. **Final 1080p export & video-model handoff:**
   ```bash
   mg-render render films/my-scene.luau --hw auto \
     --passes guide,depth,matte,wire,normal,edge \
     --depth-range 1,40 \
     --out renders/my-scene.mp4 --json
   ```
   `--passes` evaluates Luau and uploads geometry **once** per frame into synchronized MP4s (`depth`, `matte`, `normal`, and `edge` stay crisp `1x` while `guide`/`clean`/`wire` get `4x` MSAA).
   Optional quality/pipeline flags (all off/fast by default):
   - **`--shadows planar|map|off`** (default **`planar`**): keep `planar` for fast flat-ground blocking; switch to **`map`** (`2048²` GPU / `512²` CPU PCF shadow map) for multi-level scenes (bridges, ramps, roofs, self-shadowing); use `off` for flat technical previs. Isolated strictly to `guide`.
   - **`--data-lossless`**: encode non-visual control passes (`depth`, `matte`, `normal`, `edge`) losslessly with `libx264` CRF 0 `yuv444p` (prevents chroma bleed when feeding passes into ComfyUI/ControlNet/compositing; visual passes remain compact).
   - **`--post-preset <name>` / `--post-shader <fx.wgsl>` / `--post-params <p.json>` / `--post-lut <lut.cube>`**: GPU-only in-VRAM post-processing chained directly onto `guide` (zero MP4 roundtrip). Custom `--post-shader` may bind optional G-buffer textures (`@binding(4) depth_tex` `Rgba16Float` with `.r`=metres, `.g`=norm, `.b`=hit; `@binding(5) normal_tex`; `@binding(6) matte_tex`) — standalone `mg-render postprod <mp4>` rejects G-buffer shaders with a hint.
   Use `--hw nvenc` (or `vaapi`/`videotoolbox`/`qsv`/`amf`/`off`), `--jobs N` for heavy procedural scenes or parallel `--cpu-raster`, and `--cpu-raster` on GPU-less VPS/Docker hosts. Every JSON manifest records `schema_version`, `scene_sha256`, `shadows`, `data_lossless`, `post_passes`, `post_uses_gbuffer`, per-pass `pass_outputs` with `video_sha256`, `framing` telemetry, advisory temporal `audit.review_flags` (`black_frame`/`dark_opening`/`held_frames`/`motion_spike`/`weak_cut` on visual passes), and the actual `encoder` used.

   Stop before any paid cloud video generation. Prepare lookdev prompts and the 7-section `[GOAL] / [REFERENCES] / [CONTINUITY] / [TIMED SHOTS] / [VISUAL STYLE] / [AUDIO] / [EXCLUSIONS]` handoff prompt from [workflow.md](references/workflow.md), and report MP4 paths, hashes, shot timings, GPU/CPU adapter, encoder, and export time.

## Custom WGSL Post-Production (`postprod`) & Presets

Discover, inspect, or extract one of the 13 built-in single-binary WGSL recipes (`film-print`, `bloom`, `anamorphic-flare`, `neon-night`, `risograph`, `woodblock-ink`, `crt-scanlines`, `selective-recolor`, etc.):
```bash
mg-render presets --find "halation grain" --json
mg-render presets --show selective-recolor --json
mg-render presets --extract film-print --out fx/film-print --json
mg-render sample clip.mp4 --frame 24 --point 640,420 --target-hue 235 --out headlight.json --json
mg-render postprod clip.mp4 --preset selective-recolor --params headlight.json --show-mask --still 24 --out mask.png
mg-render postprod clip.mp4 --preset selective-recolor --params headlight.json --wipe 0.5 --out compare.mp4
mg-render postprod clip.mp4 --lut film.cube --lut-mix 0.8 --mask matte.mp4 --mask-feather 2 --out graded.mp4
mg-render audio-keys clip.mp4 --preset bloom --slot params0 --component 0 --band bass --min 0 --max 2 --out beat.json --json
```
`--mask <mp4|png>` packs grayscale masks into `orig_tex.a` in a single FFmpeg `alphamerge` pass (0 extra pipe traffic, 0 ABI break; use `--mask-invert`, `--mask-feather`, `--mask-mode auto|composite|shader`, `--show-mask`). `--lut` accepts Adobe 1D/3D `.cube` files (`--lut-mix`, `--lut-space srgb|linear`). `--wipe <0..1|sweep>` renders a before/after split and disables temporal `audit`. `sample` outputs ready-to-use OKLab/OKLCH `selective-recolor` params; `audio-keys` writes 3-band RDP-simplified keyframes compatible with `PostParams`.
Or validate and chain `1..=8` custom fragment shaders (optionally layered after `--preset`, with `--params` overriding only specified `params0..params7` slots) over an MP4 (audio preserved unless `--no-audio`, plus temporal `audit.review_flags`) or PNG input using GPU ping-pong textures:
```bash
mg-render validate --shader examples/shaders/grade.wgsl --json
mg-render postprod renders/my-scene.mp4 \
  --shader examples/shaders/blur_h.wgsl,examples/shaders/blur_v.wgsl,examples/shaders/bloom_composite.wgsl \
  --params examples/shaders/bloom_params.json \
  --draft --contact-sheet --out renders/my-scene-bloom.mp4 --json
```
Shader contract (`POSTPROD_WGSL_PRELUDE` provides `PostUniforms` 160 B, `srgb_to_linear`, `linear_to_srgb`, `luma`, `hash21`): `@group(0) @binding(0)` `PostUniforms`, `@binding(1)` `texture_2d<f32>` (previous pass or input), `@binding(2)` `sampler`, optional `@binding(3)` `orig_tex: texture_2d<f32>`, entry point `@fragment fn fs_main(...) -> @location(0) vec4<f32>`. Use `--still <frame>` for fast single-frame tuning.

## Luau Gotchas for LLMs

- Inequality is **`~=`**, NOT `!=`.
- Arrays/tables are **1-based** (`shots[1]`, `for i = 1, #list do`).
- Declare variables with **`local`** — globals are read-only in the sandbox.
- Keep `stage(scene, beat)` **pure and stateless** in `beat` so `--still`, `--shot N`, and parallel `--jobs N` stay deterministic.
- Prefer `vec(x, y, z)` (or built-in `vector.create(x, y, z)`) for 3D positions/sizes.
- Use `ink(0xff511b)` for unshaded flat colors (backdrop peaks, stripes, sun disc, gaze arrows).
- Pass **`--force`** when intentionally replacing an existing `.mp4`, `.json`, or `.png` output.
- In `scene:model(path, frame_or_pos, opts?)` and `include("shared/props.luau")`, paths must be relative `.glb` / `.luau` paths inside the scene directory (or `--assets-dir`); `..`, absolute paths, symlink escapes, external URIs, and `KHR_draco_mesh_compression` are rejected. Included modules are cached per VM, depth-limited (`<= 8`), cycle-checked, and recursively frozen read-only.
- Loops have a 500 ms / 500k-step budget and 64 MiB RAM limit per frame.

## Specialized Companion Skills

Load the focused companion skill in `../skills/` when working on a specific craft area:
- [mg-camera-continuity](../skills/mg-camera-continuity/SKILL.md) — smooth Catmull-Rom choreography, obstacle clearance, and `motion_spike` prevention.
- [mg-geometry-safety](../skills/mg-geometry-safety/SKILL.md) — preventing Z-fighting, floating props, shadow acne, and inverted winding.
- [mg-lookdev-postprod](../skills/mg-lookdev-postprod/SKILL.md) — built-in WGSL presets, `sample`, `--mask`, `.cube` LUTs, `--wipe`, `audio-keys`, and `track`.
- [mg-scene-qa](../skills/mg-scene-qa/SKILL.md) — pre-render and post-render QA triage using `--all-frames`, `audit.review_flags`, and draft sheets.

## Recent Agent & Production Features

- **Unified timeline & revisions:** `mg-render timeline <scene> --json` (shots, `beat_start`, `audio`, `vars_schema`, `dependencies`); `mg-render catch-up <scene> --json` checks human edits saved in `mg-studio` before you overwrite a scene.
- **Typed scene variables:** declare `vars_schema = { speed = { type = "number", default = 1, min = 0.25, max = 4 } }` to validate `--set`/`--batch` and auto-generate controls in `mg-studio --serve`.
- **Actionable diagnostics:** `validate --json` emits `compat_issues`, `geometry_lint`, and `overlay_qa` entries with structured `fix` hints.
- **Procedural SFX & alpha/EXR:** use `sfx = "click"|"thump"|"whoosh"|"riser"|"chime"` inside `audio = { ... }`; `--transparent --codec vp9-alpha|prores4444|gif|png-seq`; linear 16-bit Half EXR via `--still out.exr`.
- **Material & lens polish:** `material = { clearcoat = 0..1, ... }` (zero struct overhead) and G-buffer `--post-preset dof`.
- **Sub-shot cache & LRU:** `--cache <dir> --cache-chunk-frames 24 --cache-max-gb 2.0`.
- **Offline blocks & beats:** `mg-render catalog` / `mg-render add <block>` and `mg-render beats <audio> --json`.
