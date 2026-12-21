# `mg-render` Luau API Cheat-Sheet

Units: **metres**, **Y up**, right-handed coordinates. All durations are whole frames.

## Scene Contract

```lua
return {
    fps = 24,       -- integer 1..=240
    width = 1920,   -- optional default width (1..=4096; overridden by CLI --width/--draft)
    height = 1080,  -- optional default height (1..=4096; overridden by CLI --height/--draft)
    shots = {
        {
            name = "shot-slug", -- non-empty string
            frames = 48,        -- integer >= 1
            stage = function(scene, beat)
                -- build frame here (keep pure/stateless in `beat`)
            end,
        },
    },
}
```

### `beat` fields
| Field | Meaning |
|---|---|
| `beat.frame` | 0-based global frame index |
| `beat.shot` | 1-based shot index |
| `beat.local_frame` | 0-based frame inside current shot |
| `beat.length` | total frames in current shot |
| `beat.fps` | film FPS |
| `beat.time` | elapsed film seconds |
| `beat.shot_time` | elapsed shot seconds |
| `beat.u` | normalized shot progress `0.0..=1.0` |
| `beat.clean` | `true` for standalone `--pass clean`; in multi-pass `--passes ...,clean` Luau runs once (`beat.clean = false`) and groups `2..=10` are hidden on GPU/CPU |

## Globals

- **Groups:** `GROUND` (0), `SET` (1), `PROP` (2), `LEAD` (4), `SECOND` (8), `CROWD` (9), `FX` (10), `BACKDROP` (11).
  Groups `2..=10` are automatically hidden in `--pass clean`.
- **Vectors & transforms:**
  - `vec(x, y, z)` → native Luau 3D vector (`+`, `-`, `*`, `vector.normalize`, `vector.cross`, `vector.dot`)
  - `rx(rad)`, `ry(rad)`, `rz(rad)` → `Basis` (supports `a * b` and `basis * vec`)
  - `frame(origin?, basis?)` → `Frame` (`f:at(offset, rot?)`, `f:pt(p)`, or `f(p)`)
- **Math & color:**
  - `clamp(x, lo, hi)`, `sat(x)`, `mix(a, b, t)` (number, `vec`, or `{x, y, z}` table)
  - `smoothstep(a, b, x)`, `ease_in_out(t)`, `noise(seed_u32)` (`0..1`)
  - `ink(0xRRGGBB)` (unshaded flat color), `rgb(r, g, b)` (`0..255`)
- **Modules:**
  - `include("shared/props.luau")` — sandboxed read-only module loader (relative `.luau` under scene dir or `--assets-dir`, max depth `8`, max `1 MiB`, cycle detection, cached per VM, returned tables recursively frozen).
- **Camera & spline helpers:**
  - `catmull_rom(p0, p1, p2, p3, t)` — smooth spline interpolation (number, `vec`, or `{x, y, z}` table).
  - `cam_orbit(target, radius, height, angle_rad)` — circular orbit position around `target`.
  - `cam_dolly(from, to, t, ease?)` — dolly interpolation (`ease_in_out` by default; pass `false` for linear).
  - `cam_handheld(base_pos, time, amp?, freq?)` — deterministic smooth handheld sway (defaults `amp = 0.05`, `freq = 1.6`).
  - `ease_spring(t, stiffness?, damping?)` — analytical damped harmonic spring easing (defaults `stiffness = 180`, `damping = 18`).
  - `look_at(from, to, up?)` — returns a right-handed `Basis` aligning local `+Z` toward `to - from` (and `+Y` toward `up`).

## `scene` Methods

- `scene:camera(pos, look, lens_mm?, roll_rad?)` — default `lens_mm = 35`, `roll = 0`.
- `scene:sky(low_hex, high_hex, sun_vec?, far_fog?)`
- `scene:group(id)` — sets active semantic group for subsequent geometry.
- `scene:shadows(bool)` — toggle ground-plane projection shadows (`y = 0.004`).
- `scene:ground(half_size?, color?, y?, grid_m?)` — sets ground shadow plane `y`; optional `grid_m > 0` draws an anti-aliased procedural XZ meter grid (0 extra triangles).
- `scene:tri(a, b, c, color)`
- `scene:quad(a, b, c, d, color)`
- `scene:box(pos, size, color, rot?)` **or** `scene:box(frame, local_pos, size, color, rot?, top_scale?, shear?)`
- `scene:ball(pos, radius_or_size, color, segs?)` **or** `scene:ball(frame, local_pos, radius_or_size, color, rot?, segs?)`
- `scene:capsule(pos, radius, height, color, rot?, segs?)` **or** `scene:capsule(frame, local_pos, radius, height, color, rot?, segs?)`
- `scene:mannequin(pos, opts?)` **or** `scene:mannequin(frame, local_pos, opts?)` — articulated human blockout (`+Z` forward, feet at `pos.y`); `opts`: `{ height?, stride?, lean?, color?, rot?, gaze? }`.
- `scene:model(path, opts?)` **or** `scene:model(path, pos, opts?)` **or** `scene:model(path, frame, opts?)` **or** `scene:model(path, frame, local_pos, opts?)` — loads a cached binary `.glb` mesh (instanced across all 6 passes + shadows + `--cpu-raster`). `path` must be a relative `.glb` inside the scene directory or `--assets-dir` (no `..`, absolute paths, symlink escapes, external URIs, or Draco compression). `opts`: `{ height?, width?, depth?, scale?, anchor?, rot?, group?, tint?, color?, shadows? }`; specify at most one of `height`/`width`/`depth`; `anchor`: `"bottom_center"` (default) | `"center"` | `"top_center"` | `"origin"`. `tint` multiplies embedded material colors; `color` overrides all triangles (supports `ink(...)`).
- `scene:cylinder(pos, radius, height, color, rot?, segs?)` **or** `scene:cylinder(frame, local_pos, radius, height, color, rot?, segs?)`
- `scene:cone(pos, radius, height, color, rot?, segs?)` **or** `scene:cone(frame, local_pos, radius, height, color, rot?, segs?)`
- `scene:arrow(from, to, color?, radius?, segs?)` — shaft + cone head (defaults: `color = ink(0xe63946)`, `segs = 8`).
- `scene:tube(a, b, r1, r2, color, segs?, flat?)`
- `scene:beam(frame, a, b, r1, r2, color, segs?, flat?)`

## Render Passes (`--pass` / `--passes`) & Overlays

- Passes: `guide` (default per-fragment Phong + sky + ground-tinted shadows) | `wire` (anti-aliased barycentric wireframe) | `depth` (normalized depth map, optional `--depth-range near,far` or use `suggested_depth_range` from `validate`) | `matte` (semantic group ID mask) | `normal` (camera-space smooth normal map) | `edge` (silhouette & crease lineart via 3×3 Sobel on `depth`/`normal`/`matte`, no flat-face diagonals) | `clean` (empty plate without actors/props/fx).
- Multi-pass: `--passes guide,depth,matte,wire,normal,edge` evaluates Luau and uploads geometry **once** per frame.
- Overlays & inspection: `--guides` (thirds, 90% safe-frame, center crosshair), `--msaa 1|4` (default `4` for `guide`/`clean`/`wire`; `depth`/`matte`/`normal`/`edge` stay crisp `1x`), `--still <N> --quad-view` (2×2 PNG), `--sheet-mode auto|shots|uniform` (per-shot grid for `2..=16` shots), `mg-render diff a.png b.png`.
