# `mg-render` 11-Shot Stress Benchmark (`courier_run.luau`)

Measured on **NixOS (Linux 7.3.8, x86_64)**, **NVIDIA GeForce RTX 3060 (driver `620.85.02`, Vulkan)**, **FFmpeg `9.0.2`** (`libx264` + `h264_nvenc`).
Scene: [courier_run.luau](../examples/courier_run.luau) — **11 shots, 528 integer frames, `22.00 s @ 24 fps`**, authored following [workflow.md](../skill/references/workflow.md).

---

## 1. Approved Shot List (Phase 1)

- **Axis / screen direction:** courier (`LEAD`, `1.80 m`) moves consistently **screen-left → screen-right** across shots 01–10; escort drone (`SECOND`) tracks slightly behind/above; extraction beacon & pad (`PROP`) anchor shot 11.
- **Frame-sum check:** `48 + 48 + 42 + 48 + 36 + 54 + 48 + 54 + 42 + 48 + 60 = 528 frames = 22.000 s @ 24 fps`.

| Shot | Name | Frames | Timecode (start–end) | Lens (Pass 1 → 2) | Camera pos / height | Action (metres) | Scale anchor | Cut / direction |
| --- | --- | ---: | --- | ---: | --- | --- | --- | --- |
| 01 | `wide-establish` | 48 | `00.00s–02.00s` (0–47) | 28mm | Dolly `(-9.5..-5.5, 2.3, 12.2)` | Courier sprints `x=-7.5 -> -1.0` | Courtyard wall (`4.4 m`), crate (`0.9 m`) | Open L→R |
| 02 | `dolly-track` | 48 | `02.00s–04.00s` (48–95) | 50mm | Dolly `(-2.0..4.5, 1.35, 5.0..4.8)` | Sprint `x=-1.0 -> 5.2` + gaze arrow | Lane stripes (`1.1 m`), crate | Match L→R |
| 03 | `low-gate-breach` | 42 | `04.00s–05.75s` (96–137) | 32mm → 34mm | Low tripod `(10.6, 0.95, 5.1)` (P2) | Clears `3.2 m` gate `x=5.0 -> 10.2` | Gate arch, `1.0 m` bollards | Match L→R |
| 04 | `ots-drone-follow` | 48 | `05.75s–07.75s` (138–185) | 40mm | Drone chase `dpos + (-1.5, 0.45, 0.55)` | Enters column alley `x=10.2 -> 16.5` | `4.0 m` alley columns | OTS depth L→R |
| 05 | `insert-crates` | 36 | `07.75s–09.25s` (186–221) | 65mm → 48mm | Low insert `(17.9, 1.05, 3.2)` (P2) | Stride past `0.8 m` crate `x=14.0 -> 18.2` | Crate + lane stripe | Hard cut close |
| 06 | `crane-reveal` | 54 | `09.25s–11.50s` (222–275) | 30mm | Catmull-Rom crane arc `z=2.9 -> 6.2` (P2) | Approaches bridge `x=18.2 -> 24.8` | Columns + bridge ramp | Rising reveal |
| 07 | `orbit-pause` | 48 | `11.50s–13.50s` (276–323) | 42mm | `cam_orbit` `r=5.2 m, h=1.9 m` | Brief stop at `x=25.2`, gaze arrow | Bridge ramp (`0.22 m` step) | Orbit hold |
| 08 | `bridge-sprint` | 54 | `13.50s–15.75s` (324–377) | 35mm | Side tripod `(33.0, 1.9, 10.2)` | Crosses `11 m` bridge `x=27.0 -> 38.2` | `1.0 m` guard rails | Side profile L→R |
| 09 | `bridge-silhouette` | 42 | `15.75s–17.50s` (378–419) | 55mm | Low profile `(37.5, 0.95, 5.6)` | Descends bridge `x=34.0 -> 41.2` | Bridge posts & rail height | Warm rim backlight |
| 10 | `handheld-push` | 48 | `17.50s–19.50s` (420–467) | 50mm → 42mm | `cam_handheld` push `z=4.4 -> 3.6` (P2) | Slows into pad `x=41.2 -> 45.2` + arrow | Extraction cone (`0.64 m`) | Push-in energy |
| 11 | `wide-extraction` | 60 | `19.50s–22.00s` (468–527) | 28mm | Crane pull-back `(48.5..52.5, 2.4..5.6, 8.8..16.5)` | Reaches pad center `x=46.0`, drone climbs | `6.4 m` pad, `2.6 m` beacon | Closing wide |

### Greybox Limitations
- No blowing snow/dust particles, rotor wash, or breath vapor.
- No facial micro-expressions, clothing/satchel strap dynamics, or foot-contact IK polish.
- No PBR reflections, wet tarmac sheen, volumetric light shafts, or final color grade.

---

## 2. Measured Performance — Pass 1 (`v0.1.2` baseline) vs Pass 2 (`v0.1.3` stdlib + `--guides`)

| Metric | Pass 1 (`v0.1.2`) | Pass 2 (`v0.1.3`) | Notes |
| --- | ---: | ---: | --- |
| Release binary size | `7.5M` | `7.6M` (`7,868,112 B`) | Single static-logic Rust binary, thin LTO, stripped |
| `courier_run.luau` LOC | `288` | `266` (`-22` LOC) | Removed manual cylinder/cone/arrow/orbit/handheld helpers |
| Tris/frame (`S01` / `S02` / `S05`) | `2004 / 2060 / 1648` | `1954 / 2002 / 1598` | `-50` to `-58` zero-area cone triangles removed by `tube()` fix |
| `validate --json` (11 shots) | `4.52 ms` (0 warnings) | `4.11–4.32 ms` (0 warnings) | CPU-only (`naga` WGSL + Luau first/last frame per shot) |
| Draft `960×540` `libx264` `--jobs 1` + sheet + cuts | `2.50 s` | `1.30 s` (`--guides`) | 528 frames + 3×3 sheet + 10-cut strip + `ffprobe` + SHA-256 |
| Draft `960×540` `libx264` `--jobs 4` + sheet + cuts | `1.34 s` | `1.48 s` (`--guides`) | Warm-cache single-VM already fast for ~2k-tri scenes |
| Final `1920×1080` `libx264` `--jobs 4` | `10.90 s` | `7.54 s` | 528 frames, `h264`, `bt709`, 0 audio streams |
| Final `1920×1080` `h264_nvenc` `--jobs 4` | `7.58 s` | `5.83 s` (**`90.6 fps`**) | Hardware NVENC (`constqp`, `qp 14`, `bt709`, verified) |
| `--cpu-raster --still 0` (`960×540`) | `26.5 ms` | `25.5 ms` (`--guides`) | Pure-Rust software fallback, no Vulkan required |

### Heavy Procedural Geometry Stress Test (`heavy_120k.luau`, 120,000 tris/frame × 60 frames, `960×540`, `--no-video`)
| Producer threads | Wall time | Speedup |
| --- | ---: | ---: |
| `--jobs 1` | `0.490 s` | `1.00×` |
| `--jobs 4` | `0.294 s` | **`1.67×`** |

> **Takeaway:** On light blocking scenes (`~2k` tris/frame), H.264 encoding (`libx264` vs `h264_nvenc`) dominates wall time and `--jobs 1` is already fast. On heavy procedural geometry (`100k+` tris/frame), the parallel Luau VM pool (`--jobs 4`) delivers a clear **`1.67×`** end-to-end speedup with byte-identical ordered output.

---

## 3. Pass 1 Friction Points & Visual Review Findings

1. **Authoring boilerplate (`v0.1.2`):** Writing `courier_run.luau` required 40+ lines of manual Lua wrappers for cylinders, cones, gaze arrows, orbit positions, and handheld camera sway. Adding `scene:cylinder`, `scene:cone`, `scene:arrow`, `catmull_rom`, `cam_orbit`, `cam_dolly`, and `cam_handheld` in `v0.1.3` cut 22 lines from the scene and standardized gaze arrows and camera moves.
2. **Degenerate cone geometry:** `tube(a, b, r, 0.0)` previously emitted a quad with two identical apex vertices. Fixed in `src/scene.rs` to emit a single triangle per segment (`-50` to `-58` zero-area triangles/frame in `courier_run.luau`).
3. **Pass 1 framing defects caught via `sheet.png` and `cuts.png`:**
   - **Shot 03 (`low-gate-breach`, `F0096`):** runner stood behind the courtyard crate with a teal bollard crowding foreground right → shifted camera to `(10.6, 0.95, 5.1)` at `34mm` (clean silhouette between both bollards in Pass 2).
   - **Shot 05 (`insert-crates`, `F0186–F0221`):** crate blocked the left 60% of the lens at `65mm` → moved camera to `(17.9, 1.05, 3.2)` at `48mm` (crate anchors lower-left third, runner stride readable in center-right).
   - **Shot 06 (`crane-reveal`, `F0222–F0275`):** foreground alley column wiped across the runner → replaced linear lerp with `catmull_rom` arc staying closer inside the alley (`z=2.9 -> 6.2`). `IN` and `OUT` frames are completely unobstructed in Pass 2 (note: mid-flight `F0263` still shows the pillar edge in the left third, keeping the hero cleanly on the center crosshair).
   - **Shot 10 (`handheld-push`, `F0461`):** `50mm` frame was tight on the red gaze arrow tip → pulled back to `42mm` so the arrow sits cleanly inside the 90% safe frame.
4. **Composition review without overlays:** Checking rule-of-thirds and safe-frame margins by eye on Pass 1 sheets required guesswork; `--guides` in Pass 2 made margin checks instant on every tile across both GPU and `--cpu-raster`.

---

## 4. `v0.3.1` Measured Results (RTX 3060 Vulkan + FFmpeg 9.0.1)

Measured with `cargo build --release` (thin LTO, stripped, `0` new Cargo dependencies; details in [PLAN-V031.md](PLAN-V031.md)):

| Metric | `v0.3.1` | Notes |
| --- | ---: | --- |
| Release binary size | **`8.5 MiB`** (`8,923,376 B`) | Includes `.glb` loader, 7 passes (`+edge`), `shader_abi` validator, `OcclusionProbe` |
| `validate courier_run.luau --json` | **`19.37 ms`** | Includes `160×90` occlusion probe, `first/mid/last` framing, `suggested_depth_range=[0.1, 69.5]`, `0` warnings |
| `validate courier_run.luau --all-frames` (`528f`) | `48.10 ms` (`--jobs 1`) → **`18.60 ms`** (`--jobs 4`) | **`2.59×`** speedup across parallel Luau VM pool |
| `glb_showcase.luau --draft --contact-sheet` (`96f`) | **`0.73 s`** | `retained=4` meshes, GPU instancing, `libx264`, `zero_copy=true` |
| `courier_run.luau --draft --contact-sheet --cuts --guides` (`528f`) | **`1.19 s`** | MSAA `4×`, `4×3` shot-aware sheet, 10-cut strip, `zero_copy=true` |
| `starter.luau --draft --frames 24 --passes guide,depth,matte,wire,normal,edge` | **`0.51 s`** | 6 synchronized MP4s (parallel `VideoWriter::finish`; faster than `v0.2.0` 5-pass `0.67 s`) |

---

## 5. `v0.4.0` `postprod` Benchmarks (RTX 3060 Vulkan + FFmpeg 9.0.1)

Measured with `cargo build --release` (thin LTO, stripped, `0` new Cargo dependencies, `960×540`, `96` frames, `libx264`, `zero_copy=true`):

| Metric | `v0.4.0` | Notes |
| --- | ---: | --- |
| Release binary size | **`8.7 MiB`** (`9,108,720 B`) | Only `+185 KB` over `v0.3.1` for full `postprod` graph + FFmpeg reader + audio copy |
| `render starter.luau --draft` (`96f`, baseline source) | **`0.433 s`** (**`221.5 fps`**) | MSAA `4×`, `960×540` |
| `postprod --shader grade.wgsl --draft` (`96f`, 1 pass) | **`0.615 s`** (**`156.0 fps`**) | Decode → GPU WGSL → encode + sheet + `ffprobe` + SHA-256 |
| `postprod blur_h,blur_v,bloom_composite --params bloom_params.json --draft` (`96f`, 3 passes) | **`0.641 s`** (**`149.9 fps`**) | Ping-pong GPU bloom + `@binding(3) orig_tex` + keyframes (`+26 ms` vs 1 pass) |

---

## 6. Post-`nv12_pack.wgsl` Zero-Copy Benchmarks (RTX 3060 Vulkan + FFmpeg 9.1)

Measured with `cargo build --release` (thin LTO, stripped, `0` new Cargo dependencies, `cs_nv12_pack` tight `u32` compute readback, `zero_copy_readback: true` on all GPU runs):

| Metric | Pre-compute-pack (`PLAN-FUTURE.md`) | Current (`cs_nv12_pack` zero-copy) | Notes |
| --- | ---: | ---: | --- |
| Release binary size | `9.6 MiB` | **`10.0 MiB`** (`10,474,288 B`) | Includes `track`, `cs_nv12_pack`, `validate --params` |
| `courier_run.luau` 1080p `h264_nvenc` (528f) | `2.85 s` (`185.0 fps`) | **`2.25 s`** (**`234.4 fps`**) | **`2.59×`** faster vs `v0.1.3` (`5.83 s`) |
| `courier_run.luau` 1080p `libx264` (528f) | `6.74 s` (`78.4 fps`) | **`4.04 s`** (**`130.7 fps`**) | **`1.87×`** faster vs `v0.1.3` (`7.54 s`) |
| `courier_run.luau` `--draft --contact-sheet --cuts --guides` (528f) | `1.30 s` | **`0.78 s`** (**`679.1 fps`**) | Eliminates `960` px row-depad (`padded_bpr=1024`) |
| `starter.luau` `--draft` (96f) | `0.64 s` | **`0.30 s`** (**`314.9 fps`**) | **`2.10×`** faster vs pre-compute-pack |
| `starter.luau` 24f 6-pass MRT `--draft` | `0.77 s` | **`0.37 s`** | 6 synchronized MP4s (`zero_copy=true`) |
| `starter.luau` 24f `--cpu-raster --draft` | `0.269 s` | **`0.31 s`** (`12.9 ms/кадр`) | Software fallback + `libx264` encode |
| `postprod --preset film-print --draft` (96f) | `0.95 s` | **`0.48 s`** (**`198.6 fps`**) | **`1.97×`** faster vs pre-compute-pack |
| `postprod --preset bloom --draft` (96f) | `1.03 s` | **`0.47 s`** (**`203.8 fps`**) | **`2.19×`** faster vs pre-compute-pack |
