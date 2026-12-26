---
name: mg-camera-continuity
description: Design smooth, cinematic, non-slideshow camera choreography in mg-render Luau scenes: unbroken Catmull-Rom splines, continuous character blocking without teleportation, whip-pan/motion_spike prevention, obstacle clearance (no lamps/pillars wiping the lens), and safe framing. Use when planning, fixing, or smoothing multi-beat or one-take mg-render videos.
---

# `mg-camera-continuity`

Avoid slideshow-like hard cuts, teleporting actors, lens-wiping props, and jarring whip-pans when staging `mg-render` sequences.

## 1. Choose Flow Over Slideshow Cuts

- **Default to a continuous one-take** (or fewer, longer connected acts) when the brief asks for smooth transitions. Evaluate a single global piecewise `catmull_rom` spline over `beat.time`:
  ```lua
  local function sample_track(keys, t)
      local n = #keys
      if t <= keys[1].t then return keys[1].v end
      if t >= keys[n].t then return keys[n].v end
      local idx = 1
      for i = 1, n - 1 do
          if t >= keys[i].t and t <= keys[i + 1].t then idx = i; break end
      end
      local k0 = keys[math.max(1, idx - 1)]
      local k1, k2 = keys[idx], keys[idx + 1]
      local k3 = keys[math.min(n, idx + 2)]
      return catmull_rom(k0.v, k1.v, k2.v, k3.v, (t - k1.t) / (k2.t - k1.t))
  end
  ```
- **When hard cuts are intentional:** motivate every cut with a screen-direction match or clear focal change, and verify `IN`/`OUT` frames via `--cuts`. Avoid matching camera positions nearly identically across a cut boundary (triggers `weak_cut`).

## 2. Prevent Spline Whip-Pans & Clamp Snaps

**Why it happens:** Pushing a Cartesian spline sharply around a tree/building with a hard radius clamp (`enforce_clearance`) creates a sudden velocity discontinuity along the obstacle wall — `audit` flags it as `motion_spike`.

- **Place control knots on a single consistent outer arc** (e.g., always `r >= 6.5 m` clockwise around the hero prop) instead of cutting a chord straight through the center and relying on a hard clamp.
- **Keep angular swing gradual:** pair large position changes with smooth intermediate `CAM_LOOK_KEYS` so the camera never sweeps across empty sky/ground mid-turn.
- **Check temporal telemetry:** aim for steady `median_delta` (typically `2–6` in a 24 fps moving take) and `max_delta` well below sharp cut thresholds (`< 25`), with `audit.review_flags == []`.

## 3. Keep Sightlines & Foreground Clear

- **Corridor planning:** flank front vistas symmetrically with streetlamps/pillars (e.g., angles `1.22` and `1.92` rad instead of a pole directly at `1.57` / `x = 0`).
- **Orbit radius sanity:** if props or lamps sit on a ring of radius `R`, orbit either cleanly inside (`<= R - 1.5`) or cleanly outside (`>= R + 2.0`), never grazing `R`.
- **No teleporting characters:** drive hero position, yaw, walk stride amplitude (`stride_amp`), carried props, and cheer/arm poses continuously with `smoothstep(t0, t1, beat.time)` so actors smoothly walk, pause, set objects down, and react without popping between shots.

## 4. Verify Curves Visually

- For single-take scenes, always use **`--sheet-mode uniform`** (per-shot mode only shows 1 tile for 1 shot).
- Inspect tight curve intervals with a short draft clip (`--start <f> --frames 120 --draft --contact-sheet --sheet-mode uniform --guides`) before rendering 1080p.
- Keep `cam_handheld` subtle (`amp = 0.025–0.045`, `freq = 0.8–1.2`) on smooth crane/drone moves so it feels organic rather than jittery.
