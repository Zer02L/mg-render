# Changelog

All notable changes to `mg-render` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [1.0.0] - 2026-12-22

### Added
- Prebuilt GitHub Releases distribution via `cargo-dist` (`0.34.0`) for `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `x86_64-apple-darwin`, `aarch64-apple-darwin`, and `x86_64-pc-windows-msvc`, with shell and PowerShell installers and self-updater.
- Package metadata in `Cargo.toml` (`repository`, `homepage`, `readme`, `keywords`, `categories`, `[profile.dist]`), standalone MIT `LICENSE`, and `CHANGELOG.md`.
- Reproducible Nix flake `apps.default` and `checks.{package,smoke}` (running `cargo test` with `ffmpeg-full` and a wrapped CLI/WGSL/CPU-raster smoke test), plus a `nix-flake-check` job in GitHub Actions CI.
- Documented `v0.3.2` Shadow Map (`--shadows planar|map|off`) plan in `docs/PLAN-V032.md` as an important optional enhancement.

### Changed
- Stabilized CLI and `--json` output contract at `schema_version: 1` across `doctor`, `validate`, `render`, `postprod`, `diff`, `info`, `list`, `inspect-glb`, and structured JSON error responses.

### Fixed
- Removed `panic = "abort"` from `[profile.release]` (and inherited `fast-release`/`dist`) so Luau C++ `lua_exception` runtime errors propagate cleanly with formatted messages, hints, and `--json` error payloads instead of aborting via `std::terminate()`.
- Updated `flake.nix` (`postPatch` stripping `-fuse-ld=lld` while keeping Nix's vendoring config) so Nix-built binaries link via `ld-wrapper` with proper `RUNPATH` to `libstdc++.so.6`.

## [0.4.0] - 2026-12-21

### Added
- Multi-pass WGSL `postprod` subcommand chaining `1..=8` custom fragment shaders via GPU ping-pong `Rgba8Unorm` textures (supporting optional `@group(0) @binding(3)` `orig_tex` via separate `bgl3`/`bgl4` layouts).
- `PostUniforms` (`160 B`), `POSTPROD_VS_WGSL`, `POSTPROD_WGSL_PRELUDE`, and `load_and_validate_postprod_shader()` with strict `@group`/`@binding`/return-type checks.
- `PostParams` supporting static scalars, 1..=4 float arrays, and keyframed tracks (`linear`, `step`, `smoothstep`, `ease_in_out` in `time` or `frame`).
- Bidirectional FFmpeg pipe (`VideoReader`, `decode_single_frame`, 3-buffer recycle channel, `-fps_mode passthrough`) with audio passthrough (`-t <duration>`, `--no-audio` to strip), PNG→PNG mode without `ffmpeg`, `--still`, `--draft` (`960 px` long edge), and `--contact-sheet`.
- Example shaders under `examples/shaders/` (`grade.wgsl`, `blur_h.wgsl`, `blur_v.wgsl`, `bloom_composite.wgsl`, `bloom_params.json`) and integration tests in `tests/pixel_regression/postprod.rs`.

### Fixed
- Removed `-shortest` during `postprod` audio passthrough (which truncated video slightly short of the exact frame count) in favor of capping the audio input with `-t`.

## [0.3.1] - 2026-12-21

### Added
- Per-fragment Phong shading with smooth analytical normals on `Sphere`, `Cylinder` sides, and `Cone` sides (preserving flat caps).
- Stage A ground-tinted shadows (`CameraUniforms` expanded to `160 B` with `ground_color`), preserving procedural meter grids and atmospheric haze under shadows.
- New `edge` control pass (`3×3` Sobel on `depth`/`normal`/`matte`, zero flat-face diagonals) with full GPU↔CPU parity.
- `160 px` CPU `OcclusionProbe` (`screen_coverage_percent`, `occluded_percent`), `first/mid/last` framing checks, portrait `validate --width/--height`, `suggested_depth_range`, and parallel `validate --all-frames --jobs`.
- Sandboxed read-only Luau `include("...")` sharing `AssetRegistry` traversal/symlink checks (depth `<= 8`, cycle guard, VM cache, recursive `table.freeze`).
- Reusable `GpuContext`, `validate --shader fx.wgsl` (`naga` ABI/safety validator with user-relative line numbers), triple-buffered geometry SSBOs (`geo_slot` switched once per frame), parallel `VideoWriter::finish`, atomic PNG/JSON writes, `schema_version: 1`, and locked `flake.lock`.

### Fixed
- Sign-preserving `normal_matrix(m)` / WGSL `normal_mat3` when `det(M) < 0` on mirrored `.glb` nodes and instances.
- `.glb` DAG-bomb (`visited_nodes`, `MAX_GLTF_NODE_VISITS`) and pre-allocation index-flooding guards, plus `MAX_EFFECTIVE_TRIANGLES` enforcement.
- `.glb` `emissive_factor > 0.5` → `INK_FLAG` and embedded PNG `baseColorTexture` average linear RGB fallback (bounded to `<= 4096×4096`, `<= 16 MiB`).
- Table-vector support in `mix`/`catmull_rom`, odd dimensions allowed for `--still`/`--no-video`, Luau error hints, and structured JSON error output when `--json` is passed.

## [0.3.0] - 2026-12-19

### Added
- Binary `.glb` asset loading (`gltf 1.4.1`, no `import`/`image`/`base64`) with octahedral smooth normals (`MeshTriangle`, `64 B`), sandboxed path checks, node hierarchy traversal, and clear `KHR_draco_mesh_compression` diagnostics.
- GPU instancing (`InstanceData`, `80 B`) across `.glb` models and unit primitives (`box`, `ball`, `cylinder`, `cone`) with barycentric `wire` parity and `--cpu-raster` parity.
- `scene:model(...)`, `--assets-dir`, and `mg-render inspect-glb`.

## [0.2.0] - 2026-12-19

### Added
- Single-upload multi-pass rendering (`--passes guide,depth,matte,wire,normal`), `normal` pass, calibrated `--depth-range near,far`, procedural ground grid, and `4×` MSAA on visual passes only.
- `--still --quad-view`, shot-aware `--contact-sheet` (`--sheet-mode`), `mg-render diff`, `framing` telemetry, `capsule`/`mannequin`/`look_at`/`ease_spring`, and cross-platform CI.

## [0.1.0] - 2026-12-18

### Added
- Initial headless `wgpu` + sandboxed Luau motion-guide renderer with `guide`, `wire`, `depth`, `matte`, and `clean` passes, pure-Rust `--cpu-raster` fallback, parallel `--jobs`, FFmpeg pipe with hardware encoder discovery, SHA-256 verification, and `flake.nix`.
