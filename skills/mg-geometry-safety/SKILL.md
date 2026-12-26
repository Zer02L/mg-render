---
name: mg-geometry-safety
description: Prevent 3D geometry defects in mg-render Luau scenes: Z-fighting/flickering from coplanar or nearly-coplanar faces, mismatched primitive rotations, floating/sinking props, shadow-plane acne, inverted winding, and polygon-edge intersections. Use when authoring, reviewing, or debugging procedural Luau geometry (cone, cylinder, box, quad, tri, ground) or visual flickering in mg-render renders.
---

# `mg-geometry-safety`

Prevent flickering frames, torn silhouettes, and floating/sinking contact errors when authoring procedural `.luau` geometry for `mg-render`.

## 1. Z-Fighting & Nearly-Coplanar Faces (Flickering)

**Why it happens:** Depth buffers have finite precision between near and far planes. When two triangles occupy nearly the same plane (e.g., 1–5 mm apart) or intersect along angled faces, pixels trade depth ownership frame-to-frame as the camera moves, creating flashing triangular wedges.

### Rules & Concrete Offsets
- **Stacked horizontal caps (`cone` + `cylinder`, `box` + `box`):** Keep a vertical gap of at least **`0.02–0.05 m`** between facing/coplanar horizontal bases or tops. Never place a `cylinder` center at `t.y - t.h * 0.48` with `h = 0.09` beneath a `cone` bottom at `t.y - t.h * 0.50` — that leaves only `0.003 m` (`3 mm`) and flickers immediately.
  ```lua
  -- Bad: bottom planes differ by 3 mm and segment edges are rotated differently
  scene:cone(base, r, h, col, ry(i * 0.42), 14)
  scene:cylinder(base + vec(0, -h * 0.48, 0), r * 0.99, 0.09, snow, nil, 14)

  -- Good: matching rotation + segment count, 2% wider rim, 5 cm bottom gap
  local rot = ry(i * 0.42)
  scene:cone(base, r, h, col, rot, 14)
  scene:cylinder(base + vec(0, -h * 0.5 - 0.005, 0), r * 1.02, 0.09, snow, rot, 14)
  ```
- **Ground-plane decals & plazas (`scene:ground`):** `mg-render` draws projection shadows at `y = 0.004`. Raise walkable plaza discs, stripes, and pads above the shadow plane in clear steps (e.g., `0.025 m`, `0.040 m`, `0.055 m` top heights), never at `y = 0.0` or `0.005`.
- **Wall overlays (windows, doors, mullions, clock hands):** Step layered flat boxes outward by at least **`0.03–0.05 m`** per layer (wall surface → window pane `+0.04` → mullion `+0.09` → clock dial `+0.06` → ticks `+0.13` → hour hand `+0.18` → minute hand `+0.21`).
- **Back-to-back backdrop ridges:** Offset overlapping silhouette triangles in `Z` by at least **`0.05–0.10 m`** (never reuse the exact same `z`).

## 2. Matching Rotations & Segment Counts

When attaching a rim, band, snow cap, or ring to a `cylinder`, `cone`, or `ball`:
- Share the exact same `rot` (`ry(...)`) and `segs` value so vertices line up instead of poking through flat chords.
- Scale the outer collar radially by **`1.02–1.05x`** (never `0.99x` or `1.00x`).

## 3. Grounding, Contact & Scale Anchors

- **`scene:box(pos, size)` / `cylinder(pos, r, h)` / `cone(pos, r, h)`** are **center-anchored** vertically: bottom sits at `pos.y - h * 0.5`. Always place props resting on ground `gy` at `gy + h * 0.5` (or raised plaza top height).
- **`scene:mannequin` and `scene:model(..., { anchor = "bottom_center" })`** are bottom-anchored; verify `pos.y` matches the deck/plaza top surface (e.g., `0.06` on a raised plaza, not `0.0`).
- **Overlapping mountain/roof gables:** Tuck gable fill vertices slightly inside wall thickness (`w * 0.5 - 0.1`) and sink ridge bases below ground (`y = -1` or `-2`) so peaks never appear to float above the horizon fog.

## 4. Verification Before Final Render

1. Render a tight low-angle still inspecting seams and undersides:
   ```bash
   mg-render render scene.luau --still <N> --force --out renders/seam-check.png
   ```
2. Visually inspect the PNG for alternating dark/light wedges, jagged stripes, or missing contact shadows.
3. Re-run with `--draft` and confirm `audit.review_flags` contains no false `motion_spike` caused by flicker.
