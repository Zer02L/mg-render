---
name: mg-scene-qa
description: Fast pre-render and post-render QA workflow for mg-render scenes: binary version checks, exhaustive --all-frames validation, temporal audit.review_flags triage, draft contact-sheet/cut-strip inspection, seam stills, and safe overwrite handling. Use before finalizing any mg-render 1080p render or diagnosing flickering, clipping, dark frames, or failed exports.
---

# `mg-scene-qa`

Catch geometry, framing, timing, and binary mistakes in seconds using cheap CPU validation and draft inspection before running final 1080p exports.

## 1. Environment & Binary Check

- Check both PATH and local release builds before running commands:
  ```bash
  which mg-render && mg-render --version
  ls -lh target/release/mg-render && ./target/release/mg-render --version
  ./target/release/mg-render doctor --json
  ```
- Remember that an older globally installed binary (e.g., `0.3.0`) lacks v1.0+ subcommands (`presets`, `postprod`) and flags. Always invoke the matching binary explicitly.

## 2. Fast Pre-Render Gate (CPU-Only)

1. **Exact frame-sum check:** `mg-render info scene.luau --json` — confirm `total_frames == duration_seconds * fps` with whole integer frames.
2. **Exhaustive validation:**
   ```bash
   mg-render validate scene.luau --all-frames --jobs 4 --json
   ```
   Verify `ok: true`, `warnings: []`, zero syntax/line errors, and record `suggested_depth_range` for `--depth-range`.
3. **Statelessness check:** keep `stage(scene, beat)` pure in `beat` (no mutable counters/caches outside the function) so `--still`, `--start/--frames`, and `--jobs N` stay deterministic.

## 3. Draft Visual & Temporal Review

Render at `960x540` with guides before spending time on 1080p:
```bash
# Multi-shot scenes
mg-render render scene.luau --draft --contact-sheet --cuts --guides --force --out renders/draft.mp4 --json
# Continuous one-take scenes
mg-render render scene.luau --draft --contact-sheet --sheet-mode uniform --guides --force --out renders/draft.mp4 --json
```

Inspect **both** PNGs directly with an image reader, then check `audit.review_flags`:

| Flag | Likely Cause | Fix |
| --- | --- | --- |
| `black_frame` / `dark_opening` | Sky too dark or camera clipped inside solid mesh | Lift night sky values, check `min_cam_dist` |
| `motion_spike` (in one-take) | Hard clamp snap, whip-pan, or Z-fighting flicker | Smooth spline outer arc, inspect peak frame `--still <max_delta_frame>` |
| `weak_cut` | Adjacent shots have near-identical framing | Differentiate lens/angle or merge into continuous move |
| `held_frames` | Stalled actor/camera animation | Check easing endpoints and `local_frame`/`beat.time` usage |

## 4. Final Export Hygiene

- Pass **`--force`** only when intentionally overwriting an existing take; outputs are protected by default.
- Export synchronized passes in **one** run (`--passes guide,depth,matte --depth-range near,far --hw auto`) so geometry evaluates once and hashes in the JSON manifest match frame-for-frame.
- Always spot-check the hardest beat (underside seam, tightest curve, brightest explosion) as a full-res `--still` PNG and run `mg-render diff old.png new.png --out diff.png --json` when confirming a targeted fix.
