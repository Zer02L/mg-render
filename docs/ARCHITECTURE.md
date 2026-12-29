# `mg-render` Architecture

This document maps the refactored module layout, core dataflow, GPU/shader invariants, and extension recipes for `mg-render`.

## High-Level Dataflow

```mermaid
flowchart LR
    Luau["Luau Scene (.luau)"] --> RT["lua_rt::SceneRuntime\n(sandboxed mlua VM)"]
    RT -->|"LocalAssetCache\n(per-VM handle cache)"| Assets["assets::AssetRegistry\n(retained meshes + .glb)"]
    RT --> Scene["scene::SceneData\n(Triangle + SceneInstance)"]
    Scene --> Telemetry["telemetry::analyze_frame_framing"]
    Scene --> GPU["gpu::HeadlessRenderer\n(wgpu Vulkan/Metal/DX12)"]
    Scene --> CPU["cpu_raster::CpuRasterizer\n(pure-Rust reversed-Z)"]
    Assets --> GPU
    Assets --> CPU
    GPU -->|"FrameConsumer\n(triple-buffered FIFO)"| Sink["commands::render::sink::FrameSink"]
    CPU --> Sink
    Sink --> Video["video::VideoWriter\n(ffmpeg + ffprobe)"]
    Sink --> Inspect["inspect\n(PNG / sheet / cuts / quad)"]
```

## Module Map

The repository is a Cargo **workspace** containing the core `mg-render` library + CLI crate (`src/lib.rs`, `src/main.rs`) and the interactive `mg-studio` preview server/editor (`crates/mg-studio/`).

| Path | Responsibility |
| --- | --- |
| `src/lib.rs`, `src/main.rs` | Library entry point (`run_cli`, public modules, ABI/WGSL/example tests) and thin CLI binary (`DISABLE_MANGOHUD=1` on Linux). |
| `crates/mg-core/` | Foundational leaf workspace crate (`common`, `geom`, `sha256`) with no `wgpu`/`mlua`/`ffmpeg`/`clap` deps, re-exported by `mg-render` via `pub use mg_core::{common, geom, sha256};`. |
| `src/sdk.rs` | Optional statically-typed Rust SDK (`SdkScene`) over `SceneData`, `AssetRegistry`, `HeadlessRenderer`, `CpuRasterizer`, and BVH path tracing. |
| `src/cli.rs` | `clap` CLI definition for all 16 subcommands (`doctor`, `capabilities`, `list`, `new`, `validate`, `info`, `inspect-glb`, `diff`, `render`, `concat`, `skills`, `postprod`, `presets`, `sample`, `audio-keys`, `track`). |
| `src/commands/postprod_graph.rs` | Shared preset lookup, WGSL shader graph validation, and `PostParams` loading/merging used by both `render` (inline VRAM postprod) and standalone `postprod`. |
| `src/overlay/` | Optional `overlay-2d` / `rich-2d` 2D compositing layer (`tiny-skia`, `taffy` flexbox/grid, `roxmltree` SVG parser, `ab_glyph`/`cosmic-text` text, subtitles, Luau `ui:*` bindings). |
| `src/audio_mix/` | Optional `audio-mix` stereo audio mixer, BS.1770-4 loudness analysis, ducking, and atomic WAV writer. |
| `src/gpu/pathtrace.rs`, `src/assets/sdf_bake.rs` | Cross-platform compute BVH path tracer (with À-Trous denoiser and AgX tonemap) and procedural SDF Surface Nets baker. |
| `crates/mg-studio/` | Interactive live-preview player (`native.rs`, `server.rs`, `session.rs`, `backend.rs`, `watcher.rs`, `audio.rs`, `sandbox.rs`, Vue 3/CodeMirror `web/`). |
| `src/sha256.rs` | Zero-dependency streaming FIPS 180-4 SHA-256 hasher with NIST and boundary tests. |
| `src/telemetry.rs` | Per-shot screen-space bounding boxes, clipping, safe-frame, and minimum camera distance checks (`CameraProjector` + `FramingAccums`). |
| `src/shader/preview.wgsl` | Unified 6-subpass WGSL shader (`guide`, `wire`, `depth`, `matte`, `clean`, `normal`) plus 3-target MRT G-buffer entry points (`fs_sky_gbuf`, `fs_surface_gbuf`), per-fragment Phong lighting (`shade_surface`), sign-preserving `normal_mat3`, ground-tinted shadows preserving grid/haze, and uniform-flow `fwidth`. |
| `src/shader/nv12.wgsl` | GPU BT.709 limited-range `Rgba8Unorm -> R8Unorm` NV12 packing shader (Y plane + interleaved CbCr). |
| `src/shader/edge.wgsl` | Screen-space silhouette + crease lineart shader (4-neighbor `matte` + 3×3 Sobel `depth`/`normal` via `textureLoad`). |
| `src/shader/presets/` | 21 embedded WGSL fragment shaders backing the 13 built-in `postprod` presets (incl. `selective-recolor` with OKLab + luma-guided 4:2:0 smoothing + colored bloom). |
| `src/shader/post_lut.wgsl`, `post_mask_composite.wgsl`, `post_wipe.wgsl` | Internal `postprod` WGSL stages for Adobe `.cube` 3D LUT grading, feathered mask compositing/ruby preview, and static/sweep before/after wipe. |
| `src/scene/mod.rs` | `SceneData` state, `push_instance`, shared `push_mesh_instance` (anchor & auto-scale), camera/sky setup, and `CameraUniforms` builder. |
| `src/scene/types.rs` | Semantic `group` IDs, buffer caps, `MeshId`, GPU-aligned structs (`Triangle`, `MeshTriangle`, `InstanceData`, `CameraUniforms`), `RenderPass`, octahedral normal codec, `cofactor_mat3`, and typed primitive parameter structs. |
| `src/scene/math.rs` | `Frame`, `look_at_basis`, `rx`/`ry`/`rz`, color/noise helpers, `smoothstep`, `ease_in_out`, `ease_spring`, `aabb_corners`. |
| `src/scene/primitives.rs` | `tri`, `quad`, `box_prim`, `ball`, `tube`, `cylinder`, `cone`, `model`, `arrow`, `beam`, `capsule` (stack-allocated rings), `mannequin`, `ground`. |
| `src/assets/mod.rs` | `AssetRegistry`, `LocalAssetCache` (per-VM lock-free cache), `MeshHandle`, `ModelAnchor`, `ModelOpts`, `GlbMeta`, path-traversal sandbox. |
| `src/assets/primitives.rs` | Retained unit primitive builders (`box`, `sphere`, `cylinder`, `cone`), AABB, and telemetry point sampling. |
| `src/assets/glb.rs` | Binary `.glb` parser (node hierarchy, flat/smooth normals, strips/fans, vertex colors, `KHR_draco_mesh_compression` rejection, base64 data URIs), split into attribute reading, triangle emission, and triangulation helpers. |
| `src/assets/glb_tests.rs` | Unit tests for octahedral normal round-trip, smooth/flat GLB loading, negative-scale hierarchy, Draco/external URI rejection, symlink sandbox, and anchor math. |
| `src/lua_rt/mod.rs` | `SceneRuntime`, `GuardState`, `EvalFrameConfig`, `PreparedFrame`, binary-search `shot_for_frame`, `evaluate_frame`, `validate`, error hints. |
| `src/lua_rt/convert.rs` | `LuaBasis`, `LuaFrame`, value converters, dual-arity `split_frame_pos_args`, `parse_model_opts`. |
| `src/lua_rt/bindings.rs` | All `scene:*` Luau method bindings forwarding into `SceneData` using typed spec structs. |
| `src/lua_rt/stdlib.rs` | Luau globals (`GROUND`..`BACKDROP`, `vec`, `rx`/`ry`/`rz`, `frame`, easing curves, `look_at`, `catmull_rom`, `cam_orbit`, `cam_dolly`, `cam_handheld`). |
| `src/lua_rt/tests.rs` | Unit tests for Luau sandboxing, hints, math edge cases, NaN guards, mid-shot errors, primitives, and model option validation. |
| `src/gpu/mod.rs` | Re-exports for the headless `wgpu` backend. |
| `src/gpu/context.rs` | Shared `GpuContext` (adapter selection, device/queue, adapter limits capped at `512 MiB`, optional atomic `wgpu::PipelineCache` via `MG_RENDER_PIPELINE_CACHE`) reusable by `HeadlessRenderer` and `PostprodRenderer`. |
| `src/gpu/nv12.rs` | `Nv12Converter` (`R8Unorm` NV12 GPU packing) and pure-Rust BT.709 `nv12_to_rgba` decoder for sparse contact-sheet/cut-strip tiles. |
| `src/gpu/shader_abi.rs` | `PostUniforms` (`160 B`), `POSTPROD_VS_WGSL`, `POSTPROD_WGSL_PRELUDE`, and `load_and_validate_postprod_shader` / `validate_postprod_shader` (`@group(0)` `0..2` + optional `3=orig_tex`, `fs_main -> vec4<f32>`, storage-texture/atomic rejection, user-relative line numbers). |
| `src/gpu/postprod.rs` | Multi-pass GPU `PostprodRenderer` (`0..=8` user/preset fullscreen WGSL passes + optional internal 3D LUT, feathered mask composite, and before/after wipe stages), full/half-res ping-pong `Rgba8Unorm` targets, optional GPU NV12 readback, triple-buffered `orig_texs` + `ReadbackRing`. |
| `src/postprod/` | `color.rs` (sRGB/OKLab/OKLCH math + circular-hue region sampler), `lut.rs` (zero-dep Adobe `.cube` 1D/3D parser), `audio.rs` (3-band biquad envelope follower + multi-channel RDP simplifier), `params.rs` (keyframed `params0..params7`, zero-alloc `bake(fps)` eval, partial overrides), and `presets.rs` (13 embedded WGSL recipes with `consumes_mask` and `scale_div: 2` blur passes). |
| `src/gpu/probe.rs` | `PREVIEW_WGSL` + `EDGE_WGSL` embedding, `naga` CPU shader validation, adapter enumeration, platform Vulkan hints. |
| `src/gpu/pipeline.rs` | Bind group layouts, `PipelineSet` creation (`1x` and `4x` MSAA), `edge` pipeline/bind-group helpers, target textures, bind group builders. |
| `src/gpu/batch.rs` | `InstanceBatcher` (already-sorted fast path, counting sort, fallback sort, shared run emitter) and `grow_storage_buffer`. |
| `src/gpu/readback.rs` | `FrameConsumer`, `SingleFrameConsumer` (reusable one-shot/warmup consumer), `FrameTag`, `RING_SIZE`, row-alignment helpers, and generalized RGBA/NV12 triple-buffered FIFO `ReadbackRing` (zero-memset `clear` + `extend_from_slice`). |
| `src/gpu/renderer.rs` | `HeadlessRenderer` over `GpuContext`, triple-buffered `tri_buffers`/`instance_buffers`, lazy 1-pass MRT `EdgeTargets` (reused across `depth`/`normal`/`matte`/`edge`), optional GPU NV12 packing, retained mesh sync, and `submit_pass`/`flush`. |
| `src/cpu_raster/mod.rs` | `CpuRasterizer`, solid/row-constant sky fill, shadow dispatch, conservative AABB frustum culling for instances. |
| `src/cpu_raster/raster.rs` | `FrameContext`, near-plane Sutherland-Hodgman clipping, triangle setup (incl. `inv_z_start`), and pass dispatch. |
| `src/cpu_raster/passes.rs` | Tight monomorphic per-pass raster loops (`matte`, `depth` with 4096-entry LUT, `normal`, `wire`, `guide`) using incremental `inv_z`, `scanline_start_skip`, and early span exit. |
| `src/cpu_raster/shading.rs` | Ground shadows, procedural meter grid, matte palette, lighting, wire colors, camera-space normal packing, O(W+H) `apply_guides` with reference test. |
| `src/inspect/mod.rs` | Public re-exports for PNG inspection helpers. |
| `src/inspect/png_io.rs` | PNG decoding/encoding, aspect-preserving `tile_dimensions`, `fast_image_resize` helper. |
| `src/inspect/hud.rs` | `font8x8` HUD badge drawing, tile blitting, canvas fill. |
| `src/inspect/diff.rs` | Pixel diff stats and optional heatmap generation (branchless stats-only fast path). |
| `src/inspect/audit.rs` | Streaming temporal frame auditor (`<= 128 px` luma grid, RGBA and direct NV12 Y-plane) reporting per-shot luminance/motion stats and advisory `review_flags` (`black_frame`, `dark_opening`, `held_frames`, `motion_spike`, `weak_cut`). |
| `src/inspect/sheets.rs` | `SheetMode`, `write_quad_view_png`, `ContactSheetCollector` (binary-search target lookup), `CutStripCollector`. |
| `src/video/mod.rs` | Re-exports and encoder-parsing / thread-cap unit tests. |
| `src/video/discover.rs` | `HwAccel`, `ffmpeg`/`ffprobe` discovery (incl. `/nix/store`), VAAPI device lookup, encoder flags, 1-frame HW probing and fallback. |
| `src/video/reader.rs` | Streaming `VideoReader` (FFmpeg raw RGBA decoder with bounded 3-buffer recycle channel, optional single-process `alphamerge` `--mask` packed into `alpha`, `select=gte(n\,start)`, lanczos scale, safe `Drop`) and hybrid-seek `decode_single_frame` (fast `-ss -copyts` for frames `>= 60` with linear fallback). |
| `src/video/writer.rs` | `VideoPixelFormat` (`Rgba`/`Nv12`), `VideoConfig` (incl. `fps_rate`, `pixel_format`, `AudioPassthrough`), `VideoWriter` (piped stdin writer thread, BT.709 NV12 fast path, optional audio passthrough via `-map 0:v:0 -map 1:a? -c:a copy` + input-1 `-t` cap, buffer recycling, bounded stderr capture, safe `Drop`). |
| `src/video/probe.rs` | `InputVideoMeta`, `probe_input_video`, `VideoProbeMeta`, and `verify_mp4_ext` (strict video stream checks + optional audio stream allowance). |
| `src/commands/mod.rs` | CLI dispatch and shared validation/path helpers (`validate_msaa`, `validate_resolution`, `check_no_overwrite`, `sidecar_path`, `resolve_jobs`), re-exporting `common::write_file_atomic`. |
| `src/commands/basic.rs` | `doctor`, `list`, `new`, `validate`, `info`, `diff`. |
| `src/commands/inspect_glb.rs` | `inspect-glb` metadata inspection and optional single/quad-view preview PNG. |
| `src/commands/postprod/mod.rs`, `src/commands/postprod/helpers.rs` | `postprod` orchestration for PNG→PNG, video `--still`, `--generate`, and streaming video→video shader graphs (`--preset`, `--mask`, `--lut`, `--wipe`, partial `--params` overrides, audio passthrough, `--draft` downscale, contact sheet, temporal `audit`, atomic manifest). |
| `src/commands/presets.rs` | `presets` subcommand (`--find`, `--tag`, `--limit`, `--show`, `--extract` with atomic writes and overwrite protection). |
| `src/commands/sample.rs` | `sample` eyedropper subcommand (OKLab/OKLCH stats for `--box` or `--point`, emits ready-to-use `selective-recolor` `params.json`). |
| `src/commands/audio_keys.rs` | `audio-keys` subcommand (FFmpeg PCM `f32le` stream → 3-band biquad envelope → RDP-simplified keyframed `params.json`). |
| `src/commands/render/mod.rs` | `render` orchestration, shot planning, path resolution, writer spawning, manifest writing, reporting. |
| `src/commands/render/still.rs` | `StillRequest` and `run_still_mode` (single-frame still and 2×2 quad-view rendering). |
| `src/commands/render/backend.rs` | `FrameRenderer` (`Gpu` or `Cpu` fallback), `uniforms_for_pass`, single-frame multi-pass helper. |
| `src/commands/render/sink.rs` | `FrameSink` (implements `FrameConsumer` without `RefCell`), contact sheet/cut strip capture, and writer teardown. |
| `src/commands/render/pipeline.rs` | `SequenceConfig`, single/parallel CPU and GPU render loops with extracted worker loops. |
| `tests/pixel_regression/` | Single integration test target split into `main.rs`, `common.rs`, `cli.rs`, `passes.rs`, `parity.rs`, `guides.rs`, `shadows.rs`, `video.rs`, `glb.rs`, `postprod.rs`, `track.rs`, `v2_features.rs`, `v3_features.rs`. |
| `dist-workspace.toml`, `.github/build-setup.yml`, `.github/workflows/release.yml` | `cargo-dist 0.34.0` release config, `x86_64` Linux `lld` setup, GitHub Releases workflow (5 targets, shell/PowerShell installers + updater). |
| `flake.nix`, `flake.lock`, `.github/workflows/ci.yml`, `CHANGELOG.md`, `LICENSE` | Reproducible Nix packaging (`apps.default`, `checks.{package,smoke}` with `ffmpeg-full`), cross-OS + MSRV + `nix-flake-check` CI, release notes, and MIT license. |

## Critical Invariants

1. **GPU ABI sizes (compile-time asserted in `src/scene/types.rs` and tested in `src/main.rs`):**
   - `Triangle`: `48 B`
   - `MeshTriangle`: `64 B`
   - `InstanceData`: `80 B`
   - `CameraUniforms`: `160 B` (`ground_color` added in `v0.3.1`)
   Keep `src/shader/preview.wgsl` struct layouts in lockstep with `src/scene/types.rs`.
2. **Reversed-Z depth:** Depth buffer clears to `0.0`, compares with `GreaterEqual` (GPU) / `>=` (CPU), and `near` plane maps to `1.0`. Depth attachment uses `StoreOp::Discard`.
3. **WGSL uniformity for `fwidth`:** `fwidth(v.weights)` runs inside uniform `if (pass_id == 1u)`. `fwidth(wp.xz)` runs inside uniform `if (u.extra.y > 0.0)` **before** branching on non-uniform `v.group == 0u`.
4. **Visual vs. control passes:** `guide`, `clean`, and `wire` (`RenderPass::is_visual()`) receive MSAA (`--msaa 4`) and `--guides`. Control passes (`depth`, `matte`, `normal`, `edge`) always stay `1×` and uncontaminated by overlays.
5. **GPU ↔ CPU parity:** `src/cpu_raster/` mirrors `src/shader/preview.wgsl` and `src/shader/edge.wgsl` across all 7 passes, ground-tinted shadows, procedural grid, per-fragment Phong lighting, smooth analytical/octahedral normals, barycentric wireframe, and `--guides`.
6. **Sandboxing:** Luau runs with `sandbox(true)`, `64 MiB` memory limit, and `500 ms` / `500k` step budget. Both `.glb` (`scene:model`) and `.luau` (`include`) paths must be relative and canonicalize inside the scene directory or `--assets-dir` (symlinks escaping the root are blocked). `.glb` enforces tree-only node traversal (`visited_nodes`, `MAX_GLTF_NODE_VISITS`) and index caps before allocation; `include()` enforces depth `<= 8`, cycle detection, caching, and recursive `Table::set_readonly(true)`.
7. **Atomic outputs & JSON contract:** PNGs and JSON manifests write via sibling temp file + `rename` (`write_file_atomic`) with RAII cleanup; `VideoWriter::finish` closes all stdin pipes before joining/verifying in parallel. Every `--json` response (and structured JSON error) includes `schema_version: 1`.
8. **MSRV & CI:** Edition `2024`, MSRV Rust `1.88`. Every change must pass `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, and `cargo test`. Keep cross-platform `#[cfg(target_os = ...)]` / `#[cfg(unix)]` / `#[cfg(windows)]` guards intact.

## How to Extend

### Adding a New Primitive
1. Add a typed spec struct (if needed) in `src/scene/types.rs` and the builder method on `SceneData` in `src/scene/primitives.rs` (reuse `push_unit_primitive` for instanced unit meshes).
2. Add the unit mesh builder variant in `src/assets/primitives.rs` if it uses `PrimitiveKey`.
3. Register the `scene:<name>` method in `src/lua_rt/bindings.rs` using `split_frame_pos_args`.
4. Add a unit test in `src/lua_rt/tests.rs` verifying zero degenerate triangles and update `skill/references/luau-api.md`.

### Adding a New CLI Subcommand
1. Add the variant and args struct in `src/cli.rs`.
2. Implement the handler in `src/commands/` (reusing `validate_msaa`, `validate_resolution`, and `check_no_overwrite`).
3. Wire it in `commands::run()` in `src/commands/mod.rs`.
4. Add an integration test under `tests/pixel_regression/`.

### Running Verification Checks
```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```
