# `mg-render`

**English** | [Русский](README.ru.md)

Headless, cross-platform 3D motion-guide & WGSL post-production renderer for AI agents — built with **Rust**, **`wgpu`**, and **Luau** (`v1.0.0`).

`mg-render` lets an AI coding agent block scenes, lock camera trajectories, lens feel, exact frame counts, hard cuts, 7 control passes (`guide`, `wire`, `depth`, `matte`, `clean`, `normal`, `edge`), and custom multi-pass WGSL `postprod` shader graphs locally in a single **`11.3 MiB`** binary — with no Python, no C++ compiler, and no browser runtime required — before spending credits on paid AI video generation models.

---

## Key Features

- **Single binary, cross-platform GPU + CPU fallback:** One `wgpu` backend (`vulkan` on Linux, `metal` on macOS, `dx12` on Windows) and one shader ([preview.wgsl](src/shader/preview.wgsl)), plus a built-in pure-Rust reversed-Z software rasterizer ([cpu_raster/mod.rs](src/cpu_raster/mod.rs)) that activates via `--cpu-raster` or automatically when no Vulkan adapter/ICD is present.
- **Sandboxed Luau scene scripting:** Single-file declarative + procedural scenes (`{ fps, shots }`) with native unboxed 3D `vector` math, `sandbox(true)`, `64 MiB` memory limit, `500 ms` / `500k`-step per-frame interrupt budget, NaN/Inf vertex guards, and a `2,000,000` triangle cap.
- **7 synchronized render passes + single-upload `--passes`:** `guide` (per-fragment Phong shading + sky + ground-tinted shadows + optional procedural meter grid), `wire` (anti-aliased barycentric hidden-line wireframe), `depth` (optional calibrated `--depth-range near,far`), `matte` (semantic ID mask), `normal` (camera-space smooth normals), `edge` (silhouette & crease lineart via 3×3 Sobel on `depth`/`normal`/`matte`, no flat-face diagonals), and `clean` (empty plate with actors/props/FX hidden). `4×` MSAA applies to `guide`/`clean`/`wire`, while `depth`/`matte`/`normal`/`edge` stay crisp `1×`.
- **Binary `.glb` assets & GPU instancing:** Retained mesh buffer (`MeshTriangle`, 64 B with octahedral smooth normals) + triple-buffered per-frame `InstanceData` (80 B) draws `.glb` models and unit primitives (`box`/`ball`/`cylinder`/`cone`, with smooth analytical normals on curved sides) in 1 draw call per unique mesh with exact barycentric `wire` parity, grounded shadows, emissive `INK_FLAG`, embedded PNG average color fallback, DAG/index DoS limits, and `--cpu-raster` parity. Use `scene:model(path, frame_or_pos, opts?)`, sandboxed read-only `include("shared/props.luau")`, and `mg-render inspect-glb model.glb [--preview out.png] [--quad-view] [--json]`.
- **Agent-native visual inspection, temporal audit & occlusion telemetry:** `--still <frame> --quad-view` (2×2 PNG), shot-aware `--contact-sheet` (`--sheet-mode auto|shots|uniform`, aspect-preserving tiles), `--cuts`, `--guides`, `mg-render diff a.png b.png`, streaming temporal `audit` (`black_frame`, `dark_opening`, `held_frames`, `motion_spike`, `weak_cut` on visual `render` passes and `postprod` videos), `validate --width/--height/--jobs/--shader`, `suggested_depth_range`, `first/mid/last` framing checks, `160×90` CPU occlusion probe (`screen_coverage_percent`, `occluded_percent`), and `schema_version: 1` on all `--json` outputs (including errors).
- **Multi-pass WGSL `postprod` pipeline & 20 built-in presets (5 `[render-only]` G-buffer presets):** Run `1..=8` custom fragment shaders (`blur_h` → `blur_v` → `bloom_composite` with optional `@binding(3) orig_tex`) or embedded `--preset <name>` recipes (`mg-render presets --find/--show/--extract`, including `film-print`, `bloom`, `anamorphic-flare`, `neon-night`, `risograph`, `woodblock-ink`, `crt-scanlines`, `selective-recolor`, `stylized-fire`, `god-rays`, plus G-buffer-only `gtao`, `ssr`, `sdf-raymarch`, `volumetric-fog`, `soft-smoke` for `render --post-preset`), zero-overhead `--mask <mp4|png>` packed into `orig_tex.a`, Adobe `.cube` 1D/3D LUTs (`--lut`, `--lut-mix`, `--lut-space`), before/after `--wipe <0..1|sweep>`, OKLab eyedropper `mg-render sample`, audio-reactive `mg-render audio-keys`, keyframed `--params params.json`, `--draft` downscale, `--contact-sheet`, PNG→PNG mode without `ffmpeg`, and `validate --shader fx.wgsl` (`naga` ABI + safety checks).
- **v2 + v3 studio, 2D overlays, audio mastering, PBR & distributed shards:** Optional pure-Rust `overlay-2d` (`tiny-skia`, `ab_glyph`, `taffy`, SVG subset, `.srt`/`.vtt`/Whisper word-JSON karaoke, GPU premultiplied-alpha composite before `cs_nv12_pack`), pure-Rust `audio-mix` (`voice`/`music`/`sfx`, 4-curve auto-ducking, BS.1770-4 LUFS/LRA/True Peak + Audio QA, `BeatGrid` `bpm`/`at_beat`), `--set key=value` typed Luau overrides, procedural GGX + sky IBL PBR (`shading("pbr")`) with per-instance `material = { roughness, metallic, ao, emissive }` + 8-tap rotated Vogel disk PCF shadow maps (GPU & CPU parity), `lathe`/`extrude`/stateless `particles`, real GPU WGSL shot transitions (`transition = { type = "wgsl", shader = "..." }`), content-addressed `--cache <dir>` (with audio mux, transition & LUT hashing), deterministic `--shard I/N` + `mg-render concat`, `mg-render skills` one-command installer, and companion interactive live-preview crate [`mg-studio`](crates/mg-studio/src/main.rs) (`winit` + `wgpu`, recursive dependency hot-reload, waveform, shot markers, `R` MP4 export).
- **Reproducible, atomic silent MP4 pipeline:** Fast `ffprobe` verification (strictly 1 video stream, 0 audio streams for `render`, optional copied audio for `postprod`, `h264`, `bt709`, exact frame count), parallel `VideoWriter::finish`, atomic temp-file/rename PNG & JSON writes, SHA-256 hashes (`scene_sha256`, per-pass `video_sha256`), overwrite protection unless `--force`, background `ffmpeg` stderr capture, and hardware encoding (`--hw auto|nvenc|vaapi|videotoolbox|qsv|amf|off`) with safe fallback to `libx264`.
- **Parallel Luau VM & CPU raster pool:** `--jobs N` (auto `2..=4` for 30+ frames) evaluates frames deterministically across independent `mlua::Lua` VMs (and parallel `CpuRasterizer` workers under `--cpu-raster`) with bounded backpressure and buffer recycling.
- **Zero-config NixOS/Linux UX:** Automatically sets `DISABLE_MANGOHUD=1` at startup on Linux, discovers `ffmpeg`/`ffprobe` in standard system and `/nix/store` paths, and ships [flake.nix](flake.nix) and [scripts/mg-render.sh](scripts/mg-render.sh).

### Measured Performance (`v0.3.1`–`v0.4.0`)

Measured on NixOS (x86_64), NVIDIA GeForce RTX 3060 (Vulkan), FFmpeg 9.0.1 — full breakdown in [docs/BENCHMARK.md](docs/BENCHMARK.md) and [docs/PLAN-V031.md](docs/PLAN-V031.md):

| Workload | Result |
| --- | --- |
| Release binary size (thin LTO, stripped) | **`10.0 MiB`** (`10,462,384 B`) |
| `validate --json` (11 shots, occlusion probe, `suggested_depth_range`) | **`19.37 ms`** |
| `validate --all-frames` (528f) | `48.10 ms` (`--jobs 1`) → **`18.60 ms`** (`--jobs 4`, **`2.59×`**) |
| `glb_showcase.luau --draft --contact-sheet` (96f, `.glb` + instancing) | **`0.73 s`** |
| `courier_run.luau --draft --contact-sheet --cuts --guides` (528f, MSAA 4×) | **`1.19 s`** |
| `starter.luau --draft --frames 24` (6 passes incl. `edge`, parallel finish) | **`0.51 s`** |
| `postprod --shader grade.wgsl --draft` (96f, `960×540`, 1 pass) | **`0.615 s`** (**`156.0 fps`**) |
| `postprod` 3-pass bloom graph + keyframes `--draft` (96f, `960×540`) | **`0.641 s`** (**`149.9 fps`**) |

---

## Comparison: `mg-render` vs `cpp-motion-guide` vs Three.js vs Blender

| Dimension | `mg-render` (this repo) | [`cth9191/cpp-motion-guide`](https://github.com/cth9191/cpp-motion-guide) | Three.js (headless browser) | Blender / Headless Blender (`blender -b`) |
| --- | --- | --- | --- | --- |
| **Runtime & install footprint** | Single **`10.0 MiB`** binary (+ optional `ffmpeg`/`ffprobe` for MP4) | Python + C++17 toolchain (Xcode/Clang or MSVC) + `ffmpeg` | Node/npm + `three` + headless Chromium / Playwright (`~200–400 MB+`) + `ffmpeg` | Full Blender install (`~300 MB–1 GB+`), bundled Python, heavy GPU/OS deps |
| **Platform / GPU backends** | Single `wgpu` backend (Vulkan/Metal/D3D12) + pure-Rust CPU fallback | Separate native Metal (macOS) & D3D11 (Windows) backends; Linux secondary | WebGL/WebGPU inside Chromium (SwiftShader software fallback can be fragile headless) | OpenGL/Vulkan (`EEVEE`) and `Cycles` (CPU/CUDA/HIP/Metal/OptiX) |
| **Scene authoring language** | Sandboxed **Luau** (`{ fps, shots }` + procedural functions) | **C++17** compiled per scene | **JS / TypeScript** (best-known syntax for LLMs, rich ecosystem) | **Python (`bpy`)** (steep API churn across versions, stateful scene graph) |
| **LLM authoring friction** | Low–medium (`~=` vs `!=`, 1-based arrays, `local`; mitigated by hints & docs) | Low–medium (C++ syntax familiar, but boilerplate/headers/compiler errors add churn) | Very low (native JS/TS, huge training corpus) | Medium–high (`bpy` ops/context errors, version-specific API differences) |
| **Edit → inspect cycle** | **`~4 ms` validate**, **`~25 ms`–`0.4 s` still**, **`1.3 s`** 528f draft (no compile step) | Requires C++ recompile + link on every scene change | Fast reload, but Chromium startup + frame capture/IPC add latency | Slow process startup (`~1–5 s+`), `EEVEE`/`Cycles` shader compile overhead |
| **Sandboxing for LLM code** | **Strict built-in:** `sandbox(true)`, `64 MiB` RAM, `500 ms` / `500k`-step interrupt, no I/O | **None:** arbitrary native C++ with full OS/FS/memory access (UB/segfaults/hangs) | Browser sandbox helps, though headless flags and Node glue still need care | **None:** arbitrary Python (`bpy`) with full OS/FS/network access |
| **Built-in AI inspection & reproducibility** | Native `--still`, `--quad-view`, shot-aware `--contact-sheet`, `--cuts`, `--guides`, `diff`, JSON + `scene_sha256`/`video_sha256`, `--force` guard | Scripted via Python wrapper (`guide.py`) + pixel tests | Must be built/wired yourself (Puppeteer screenshots, `ffmpeg` piping, contact sheets) | Must be built/wired yourself (Python compositor, `ffmpeg`, contact sheets, hashing) |
| **Control passes** | 7 built-in: `guide`, `wire`, `depth`, `matte`, `clean`, `normal`, `edge` | 5 built-in: `guide`, `wire`, `depth`, `matte`, `clean` | Manual setup (custom materials, `EffectComposer`, render targets) | Industry-leading AOVs, Cryptomatte, Z/Mist, Normal, Clay, Freestyle |
| **Video encoding** | Built-in pipe: `libx264` + `--hw auto\|nvenc\|vaapi\|videotoolbox\|qsv\|amf`, `bt709`, `ffprobe`-checked | Via `ffmpeg` pipeline | Separate `ffmpeg` step or slow MediaRecorder/frame-dump glue | Built-in FFmpeg output (plus external pipelines) |
| **3D assets, PBR, rigging & sims** | Procedural greybox primitives + binary `.glb` assets (node hierarchy, flat/smooth normals, GPU instancing) | Procedural C++ geometry & lightweight meshes | Strong `.glb`/`.gltf`, PBR, shaders, huge ecosystem of loaders & controls | Full DCC suite: sculpting, rigging, IK, cloth/fluid/smoke sims, Cycles photorealism |
| **Headless Linux / Docker / VPS** | Excellent (native Vulkan, `lavapipe`, or zero-dep `--cpu-raster`) | Weakest on Linux/Docker (built primarily around macOS/Windows native toolchains) | Works, but Chromium flags + shared memory + GPU passthrough are finicky | Works via `xvfb`/`egl`, heavy container image and slower cold starts |

### When to Choose Each Tool

- **Choose `mg-render`** when an AI agent needs a fast, safe, reproducible, cross-platform CLI to block shots, inspect contact sheets/cuts/composition guides, and export silent `guide`/`depth`/`matte`/`wire`/`clean` MP4s — especially on Linux, NixOS, CI, or GPU-less VPS/Docker hosts.
- **Choose [`cpp-motion-guide`](https://github.com/cth9191/cpp-motion-guide)** if you specifically want compiled C++17 static type-checking across every branch of a scene (catching typos in rare mid-shot `if` branches at compile time) or raw `-O2` native CPU speed for millions of procedurally generated triangles per frame on macOS/Windows.
- **Choose Three.js** when you want an **interactive web viewer / browser UI**, real-time client-side previews, rich JS/TS ecosystem libraries, or already run a Node/Playwright pipeline where Chromium's footprint isn't a concern.
- **Choose Blender / Headless Blender** when you need real **final-pixel rendering** or complex DCC workflows: rigged characters, mocap/IK, cloth/particle/fluid simulations, photoreal `Cycles` lighting, Cryptomatte AOVs, compositing, or intricate `.blend`/FBX/USD asset pipelines.

In short, `mg-render` occupies the **previs / motion-guide sweet spot**: far lighter, faster to spin up, and safer to automate than Blender or headless Chromium, and far easier to iterate and deploy cross-platform than per-scene compiled C++.

---

## Quick Start

### Prebuilt Binaries (GitHub Releases)

Install the latest prebuilt binary (with updater) via `cargo-dist`:

```sh
# macOS / Linux (shell)
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/Zer02L/mg-render/releases/latest/download/mg-render-installer.sh | sh
```

```powershell
# Windows (PowerShell)
powershell -ExecutionPolicy ByPass -c "irm https://github.com/Zer02L/mg-render/releases/latest/download/mg-render-installer.ps1 | iex"
```

```bash
# Or run directly via Nix flakes
nix run github:Zer02L/mg-render -- doctor --json
```

### Build from Source

Requires Rust `1.88+` (Edition `2024`). `ffmpeg` and `ffprobe` are optional — PNG inspection (`--still`, `--contact-sheet`, `--cuts`, `--guides`, `--no-video`) works without them.

```bash
cargo build --release
# Optional: install locally
cp target/release/mg-render ~/.local/bin/mg-render
```

### NixOS / Nix

```bash
# Build wrapped package (sets DISABLE_MANGOHUD=1, ffmpeg-full, vulkan-loader, mesa)
nix build

# Enter dev shell
nix develop

# Or use the zero-config wrapper script against target/release or ~/.local/bin
./scripts/mg-render.sh doctor --json
```

### Typical 5-Step Workflow

```bash
# 1. Check GPU/CPU fallback, WGSL shader, ffmpeg, and hardware encoders
mg-render doctor --json
mg-render list --dir examples --json

# 2. Create a new scene (after locking your shot-list — see skill/references/workflow.md)
mg-render new chase --dir films

# 3. Inspect exact frame boundaries and validate (CPU-only, ~4 ms)
mg-render info films/chase.luau --json
mg-render validate films/chase.luau --json

# 4. Render cheap 960x540 draft + contact sheet + cut strip + framing guides
mg-render render films/chase.luau --draft --contact-sheet --cuts --guides \
  --out renders/chase-draft.mp4 --json

# 5. Export final 1080p MP4 (+ control passes in a single upload via --passes)
mg-render render films/chase.luau --hw auto \
  --passes guide,depth,matte,wire,normal \
  --depth-range 1,40 \
  --out renders/chase.mp4 --json
```

Existing `.mp4`, `.json`, and `.png` outputs are protected from accidental overwrite — pass **`--force`** when intentionally replacing a take. On hosts without Vulkan/ICDs, `--cpu-raster` works explicitly (and triggers automatically if no Vulkan adapter is found).

---

## Minimal Luau Scene

Units are **metres**, **Y up**, right-handed coordinates. All durations are whole integer frames, and `stage(scene, beat)` should be pure/stateless in `beat`:

```lua
return {
    fps = 24,
    shots = {
        {
            name = "establish",
            frames = 48,
            stage = function(scene, beat)
                scene:sky(0xe8e1ce, 0x758596, vec(0.65, 0.83, 0.42), 90)
                scene:ground(80, 0x8d959b, 0)

                scene:group(SET)
                scene:cylinder(vec(-3, 1.5, -4), 0.35, 3.0, 0x4b5c6b)

                scene:group(LEAD)
                local x = mix(-4.5, 4.5, ease_in_out(beat.u))
                scene:ball(vec(x, 0.7, 0), 0.7, 0xff511b, 16)
                scene:arrow(vec(x, 1.7, 0), vec(x + 1.4, 1.7, 0), ink(0xe63946))

                scene:camera(cam_dolly(vec(-2, 2.6, 10.5), vec(2, 2.2, 9.5), beat.u), vec(x * 0.4, 1.0, -0.5), 35)
            end,
        },
    },
}
```

Full API reference (primitives, frames, colors, `catmull_rom`, `cam_orbit`, `cam_dolly`, `cam_handheld`, `beat` fields, and pass semantics): [skill/references/luau-api.md](skill/references/luau-api.md).

---

## CLI Reference

| Command | Purpose |
| --- | --- |
| `mg-render doctor [--json]` | Inspect GPU/Vulkan adapters, CPU fallback, WGSL validity, `ffmpeg`/`ffprobe`, `codecs` (`h264`, `hevc`), and `hw_encoders`. |
| `mg-render list [--dir films] [--json]` | Recursively list `.luau` scenes in sorted order. |
| `mg-render new <name> [--dir films]` | Generate a starter `.luau` scene file. |
| `mg-render validate [<scene>] [--shader fx.wgsl] [--params params.json] [--width W --height H] [--assets-dir <dir>] [--all-frames] [--jobs N] [--json]` | CPU-only WGSL (`naga` + ABI check), `params.json`, and/or Luau validation (first/mid/last or parallel all frames) + occlusion & framing telemetry + `suggested_depth_range`. |
| `mg-render info <scene> [--json]` | Print exact integer frame ranges, timestamps, and cut points. |
| `mg-render inspect-glb <model.glb> [--preview out.png] [--quad-view] [--json]` | Print `.glb` AABB, mesh/node/triangle counts, normal status, SHA-256, and optional PNG preview. |
| `mg-render diff <a.png> <b.png> [--out map.png] [--json]` | Compare two PNG frames with changed pixel counts, PSNR, and optional heatmap. |
| `mg-render render <scene> [flags]` | Render MP4(s) and/or PNG inspection artifacts. |
| `mg-render postprod <input> [--preset <name>] [--shader <fx.wgsl>] [...]` | Apply a built-in preset and/or `1..=8` custom WGSL post-processing passes over video (with audio passthrough & temporal `audit`) or PNG input, with keyframed/override `--params`, `--draft`, `--still`, and `--contact-sheet`. |
| `mg-render presets [--find <q> \| --tag <t> \| --show <name> \| --extract <name>]` | Search, inspect (`signature`/`optics`/`risk`/`check`/`bypass`), or extract editable WGSL presets and default `params.json`. |
| `mg-render sample <input> --at <x,y> \| --box <x,y,w,h> [--frame N] [--json]` | Sample average RGB/OKLab/OKLCH color from a video frame or PNG for `selective-recolor` and grading. |
| `mg-render audio-keys <input> --out <params.json> [--band all\|bass\|mid\|high\|overall] [--slot paramsN] [--json]` | Analyze an audio track into 3-band RDP-simplified keyframed `params.json` for `postprod`. |
| `mg-render track <input> --point <x,y> [--point2 <x2,y2>] --out <params.json> [--slot paramsN] [--debug-out path.png] [--json]` | Track 1 point (`[x,y,dx,dy]`) or 2 points (`[mid_x,mid_y,scale,angle_rad]`) via pyramidal Lucas–Kanade (with FB + ZNCC drift checks, velocity-extrapolated re-acquire, and flat-patch warning). |
| `mg-render capabilities [--json]` | Report compiled features, passes, templates, presets (incl. `gbuffer_presets`), transition types, and hardware encoders. |
| `mg-render concat <s1.mp4> <s2.mp4> ... --out <out.mp4> [--audio-scene scene.luau] [--force] [--json]` | Losslessly concatenate MP4 shards produced with `--shard I/N` with optional scene audio mux. |
| `mg-render skills [--target .agents/skills] [--force] [--json]` | Install embedded AI agent skills directly from the single binary (no Node/npx). |

Key `render` flags:
- `--draft` (`960×540`, zero-copy packed NV12 readback, fast encode, auto contact sheet)
- `--width <u32> --height <u32>` (even dimensions `1..=4096`)
- `--shot <N>` (1-based) or `--start <frame> --frames <count>`
- `--pass guide|wire|depth|matte|clean|normal|edge` or `--passes guide,depth,matte,wire,normal,edge` (single upload)
- `--shadows planar|map|off` (default **`planar`** — fast ground-plane shadows; use **`map`** for multi-level scenes like bridges/roofs/props with `2048²` GPU / `512²` CPU PCF shadow maps; `off` disables shadows; applies only to `guide`)
- `--data-lossless` (optional lossless `libx264` CRF 0 `yuv444p` encoding for non-visual control passes `depth`/`matte`/`normal`/`edge` — use for ComfyUI/ControlNet/compositing to avoid `yuv420p` chroma bleed)
- `--post-preset <name>`, `--post-shader <fx.wgsl>` (repeatable), `--post-params <params.json>`, `--post-lut <file.cube>` (optional **GPU-only** in-VRAM post-processing chained onto `guide` with zero MP4 roundtrip; custom `--post-shader` may also bind G-buffer textures `@binding(4) depth_tex` [`Rgba16Float`: `r`=metres, `g`=norm, `b`=hit], `@binding(5) normal_tex`, `@binding(6) matte_tex`)
- `--still <frame>` (with optional `--quad-view` 2×2 PNG, works without `ffmpeg`)
- `--contact-sheet`, `--sheet-mode auto|shots|uniform`, `--cuts`, `--guides`, `--no-video`
- `--msaa 1|4` (default `4` for `guide`/`clean`/`wire`; `depth`/`matte`/`normal` stay `1x`)
- `--depth-range near,far` (calibrated linear depth in metres)
- `--hw off|auto|nvenc|vaapi|videotoolbox|qsv|amf` (safe fallback to `libx264`)
- `--codec h264|hevc` and `--crf 0..=51` (`hevc` writes `hvc1` tags; defaults: `18` for H.264, `24` for HEVC; `h264_nvenc` uses compact `constqp`, `hevc_nvenc` uses `vbr + aq`; unified discovery/fallback across all 6 backends, no AV1)
- `--shutter <1..=64>` and `--shutter-angle <1..=360>` (opt-in linear-light sub-frame motion blur, default `shutter=1` off and `180°`; auto-disabled on `--draft`; accumulates in VRAM `Rgba16Float` preserving `zero-copy NV12` and `overlay-2d`, with 4 KiB LUT CPU fallback; control passes stay crisp)
- `--pathtrace` (with `--still`, cross-platform compute 12-bin SAH BVH path tracing on `wgpu` with default `AgX` tone-mapping and 4-pass edge-preserving À-Trous WGSL denoiser; flags `--spp`, `--bounces`, `--tonemap agx|aces`, `--no-denoise`)
- `--jobs <N>` (parallel Luau VM / CPU raster workers)
- `--software` (force fallback Vulkan adapter such as `lavapipe`) / `--cpu-raster` (pure-Rust software rasterizer)
- `--assets-dir <dir>` (optional extra directory allowed for relative `scene:model("...")` `.glb` paths)
- `--out <path>`, `--force`, `--json`

---

## AI Agent Skill, Examples & Testing

- **Agent skill & prompt templates:**
  - [skill/SKILL.md](skill/SKILL.md) — 5-step execution workflow and LLM Luau gotchas.
  - [skills/](skills/) — specialized companion skills (`mg-camera-continuity`, `mg-geometry-safety`, `mg-lookdev-postprod`, `mg-scene-qa`).
  - [skill/references/workflow.md](skill/references/workflow.md) — copy-paste `shot-list`, greybox limitations, lookdev reference prompts, and 7-section video-model handoff template (with exact `matte` color legend).
  - [skill/references/luau-api.md](skill/references/luau-api.md) — concise Luau API cheat-sheet.
- **Included examples:**
  - [examples/starter.luau](examples/starter.luau) — 2-shot, 96-frame (`4.0 s @ 24 fps`) quick check scene.
  - [examples/alpine.luau](examples/alpine.luau) — 120-frame (`5.0 s @ 24 fps`) procedural aircraft over mountain ridges.
  - [examples/courier_run.luau](examples/courier_run.luau) — 11-shot, 528-frame (`22.0 s @ 24 fps`) benchmark film.
  - [examples/glb_showcase.luau](examples/glb_showcase.luau) — 2-shot `.glb` convoy + instanced bollards demo using [examples/assets/rover.glb](examples/assets/rover.glb).
  - [examples/shaders/](examples/shaders/grade.wgsl) — `grade.wgsl`, 3-pass ping-pong bloom graph (`blur_h.wgsl`, `blur_v.wgsl`, `bloom_composite.wgsl`), and keyframed `bloom_params.json`.
- **Tests:** Run `cargo test --workspace` (`6` `mg-core` + `100` `mg-render` unit + `65` pixel/integration tests in [tests/pixel_regression/](tests/pixel_regression/main.rs) + `9` `mg-studio` unit tests covering geometric centroids, `.glb` loading/hierarchy/mirrored normals/DAG+index DoS/emissive+UV-sampled PNG `baseColorTexture`/stateless TRS animations/Draco/sandbox/`inspect-glb`, instanced 7-pass GPU-vs-CPU parity with per-fragment Phong + smooth normals + barycentric `wire` + silhouette `edge`, ground-tinted shadows preserving grid on custom `ground_y`, `OcclusionProbe`, sandboxed `include()`, `validate --shader` ABI & user-relative line errors, `PostParams` keyframes, `postprod` PNG/3-pass bloom/audio passthrough/`--no-audio`/`--still`/`--generate`, `overlay-2d` (with GPU zero-copy NV12, `ui:video` PiP, SVG gradients/arcs/`clipPath`), `audio-mix` BS.1770-4, `BeatGrid`, `--set`, real WGSL transitions, `--cache` audio/transition invalidation, `--shard`/`concat`, `skills`, per-material PBR + Vogel PCF, SAH BVH pathtrace, opt-in `--shutter` motion blur (auto-disabled on `--draft`, crisp control passes), parallel `validate --all-frames`, single-run multi-pass MP4 export, 2×2 `--quad-view`, `diff`, portrait & 11-shot `4×3` contact sheets, parallel `--jobs` and `--cpu-raster` determinism, `h264`/`hevc` discovery + fallback, `--guides`, and MP4 `ffprobe`/SHA-256 verification).
- **Project docs:**
  - [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) — module map, dataflow diagram, GPU/CPU invariants, and extension recipes.
  - [docs/BENCHMARK.md](docs/BENCHMARK.md) — 11-shot stress test & `v0.3.1` numbers.
  - [docs/PLAN-MVP.md](docs/PLAN-MVP.md) — completed MVP (`v0.1`).
  - [docs/PLAN-IMPROVEMENTS.md](docs/PLAN-IMPROVEMENTS.md) — completed Waves 1–3 (`v0.1.1`–`v0.1.3`).
  - [docs/PLAN-V02.md](docs/PLAN-V02.md) — completed `v0.2.0` bugfixes, multi-pass, MSAA, `normal`, telemetry, and CI.
  - [docs/PLAN-V031.md](docs/PLAN-V031.md) — completed `v0.3.1` hardening, shading, `edge`, occlusion probe, `include()`, triple-buffered SSBO, and `v0.4` prep.
  - [docs/PLAN-V032.md](docs/PLAN-V032.md) — important optional `v0.3.2` Shadow Map (`--shadows planar|map|off`) plan.
  - [docs/PLAN-FUTURE.md](docs/PLAN-FUTURE.md) — optional Tier 2 extensions (G-buffer `postprod`, generative WGSL, shot caching) and concrete optimization backlog.
  - [docs/PLAN-ROADMAP.md](docs/PLAN-ROADMAP.md) — completed `v0.1`–`v1.0` roadmap and optional backlog.
  - [CHANGELOG.md](CHANGELOG.md) — release history (`v0.1.0`–`v1.0.0`).

---

## License

MIT
