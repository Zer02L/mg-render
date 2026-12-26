---
name: mg-lookdev-postprod
description: Apply mg-render WGSL post-production safely and effectively: 13 built-in presets (bloom, film-print, selective-recolor), sample OKLab/OKLCH color picker, external masks (--mask), Adobe .cube LUTs, before/after --wipe splits, audio-keys, and custom procedural VFX shaders. Use when grading, recoloring, glowing, masking, or writing custom WGSL shaders in mg-render.
---

# `mg-lookdev-postprod`

Use `mg-render postprod` to achieve cinematic polish, selective recoloring, and procedural VFX overlays without regenerating base 3D or AI video.

## 1. Check Binary Version First

Features added after `v1.0.0` (`selective-recolor`, `sample`, `--mask`, `--lut`, `--wipe`, `audio-keys`) require a build from current `HEAD`. Before invoking those flags:

```bash
mg-render --version
# Prefer ./target/release/mg-render (or rebuild: cargo build --release) if older than repo HEAD
```

## 2. Preset & Tool Selection

| Goal | Command / Flags |
| --- | --- |
| Discover presets | `mg-render presets --find "glow halation" --json` |
| Selective color swap (e.g. orange → blue) | `mg-render sample clip.mp4 --frame 24 --point X,Y --target-hue 235 --out p.json` then `postprod --preset selective-recolor --params p.json` |
| Debug mask coverage | Add `--show-mask --still 24 --out mask.png` before full video encode |
| Apply external/matte mask | `--mask matte.mp4 --mask-feather 2 [--mask-invert] --mask-mode auto` |
| Color grade with LUT | `--lut film.cube --lut-mix 0.8 --lut-space srgb` |
| Before/after comparison | `--wipe 0.5` (or `--wipe sweep`) — disables temporal `audit` automatically |
| Audio-reactive glow/FX | `mg-render audio-keys clip.mp4 --preset bloom --slot params0 --component 0 --band bass --min 0 --max 2 --out beat.json` |
| Custom procedural VFX (plasma, portals, reticles) | `mg-render validate --shader fx.wgsl --json` then `postprod clip.mp4 --shader fx.wgsl --params params.json` |

## 3. Custom WGSL Shader Contract

- Chain `1..=8` fragment shaders in one GPU ping-pong pass (preserves audio unless `--no-audio`).
- `POSTPROD_WGSL_PRELUDE` provides `PostUniforms` (`160 B`), `srgb_to_linear`, `linear_to_srgb`, `luma`, and `hash21`.
- Bindings: `@group(0) @binding(0)` `PostUniforms`, `@binding(1)` previous/input `texture_2d<f32>`, `@binding(2)` `sampler`, optional `@binding(3)` `orig_tex: texture_2d<f32>`. Entry point: `@fragment fn fs_main(...) -> @location(0) vec4<f32>`.
- **Important limitation:** `mg-render` does not include built-in CV auto-tracking/segmentation (e.g., SAM or optical flow) for arbitrary third-party footage. Supply a pre-rendered mask (`matte.mp4`/PNG) or animate coordinates via `PostParams` keyframes.

## 4. Common Pitfalls & Safeguards

- **Avoid crushed/dark openings:** keep night skies in royal twilight blue (`0x2f4368`–`0x111d3a`) rather than pitch black so `audit` doesn't flag `dark_opening` and silhouettes stay crisp.
- **Avoid blowing out highlights:** always test `--still <brightest-frame>` with `bloom` / `anamorphic-flare` / `film-print` and verify against the unprocessed frame via `mg-render diff` so contact shadows and edges remain legible.
- **Expected `motion_spike` on multi-shot MP4s:** `postprod` inspects the input video as a single clip without shot boundaries, so hard cuts in the source MP4 appear as `motion_spike` flags. That is benign on hard cuts; on a smooth one-take, `audit.review_flags` should be `[]`.
