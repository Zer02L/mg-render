# `mg-render` Luau API Cheat-Sheet

Units: **metres**, **Y up**, right-handed coordinates. All durations are whole frames.

## Scene Contract

```lua
return {
    fps = 24, -- integer 1..=240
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
| `beat.clean` | `true` during `--pass clean` |

## Globals

- **Groups:** `GROUND` (0), `SET` (1), `PROP` (2), `LEAD` (4), `SECOND` (8), `CROWD` (9), `FX` (10), `BACKDROP` (11).
  Groups `2..=10` are automatically hidden in `--pass clean`.
- **Vectors & transforms:**
  - `vec(x, y, z)` → native Luau 3D vector (`+`, `-`, `*`, `vector.normalize`, `vector.cross`, `vector.dot`)
  - `rx(rad)`, `ry(rad)`, `rz(rad)` → `Basis` (supports `a * b` and `basis * vec`)
  - `frame(origin?, basis?)` → `Frame` (`f:at(offset, rot?)`, `f:pt(p)`, or `f(p)`)
- **Math & color:**
  - `clamp(x, lo, hi)`, `sat(x)`, `mix(a, b, t)` (number or vector)
  - `smoothstep(a, b, x)`, `ease_in_out(t)`, `noise(seed_u32)` (`0..1`)
  - `ink(0xRRGGBB)` (unshaded flat color), `rgb(r, g, b)` (`0..255`)
- **Camera & spline helpers:**
  - `catmull_rom(p0, p1, p2, p3, t)` — smooth spline interpolation (number or `vec`).
  - `cam_orbit(target, radius, height, angle_rad)` — circular orbit position around `target`.
  - `cam_dolly(from, to, t, ease?)` — dolly interpolation (`ease_in_out` by default; pass `false` for linear).
  - `cam_handheld(base_pos, time, amp?, freq?)` — deterministic smooth handheld sway (defaults `amp = 0.05`, `freq = 1.6`).

## `scene` Methods

- `scene:camera(pos, look, lens_mm?, roll_rad?)` — default `lens_mm = 35`, `roll = 0`.
- `scene:sky(low_hex, high_hex, sun_vec?, far_fog?)`
- `scene:group(id)` — sets active semantic group for subsequent geometry.
- `scene:shadows(bool)` — toggle ground-plane projection shadows (`y = 0.004`).
- `scene:ground(half_size?, color?, y?)`
- `scene:tri(a, b, c, color)`
- `scene:quad(a, b, c, d, color)`
- `scene:box(pos, size, color, rot?)` **or** `scene:box(frame, local_pos, size, color, rot?, top_scale?, shear?)`
- `scene:ball(pos, radius_or_size, color, segs?)` **or** `scene:ball(frame, local_pos, radius_or_size, color, rot?, segs?)`
- `scene:cylinder(pos, radius, height, color, rot?, segs?)` **or** `scene:cylinder(frame, local_pos, radius, height, color, rot?, segs?)`
- `scene:cone(pos, radius, height, color, rot?, segs?)` **or** `scene:cone(frame, local_pos, radius, height, color, rot?, segs?)`
- `scene:arrow(from, to, color?, radius?, segs?)` — shaft + cone head (defaults: `color = ink(0xe63946)`, `segs = 8`).
- `scene:tube(a, b, r1, r2, color, segs?, flat?)`
- `scene:beam(frame, a, b, r1, r2, color, segs?, flat?)`

## Render Passes (`--pass`) & Overlays

- Passes: `guide` (default shaded + sky + shadows) | `wire` (anti-aliased barycentric wireframe) | `depth` (normalized depth map) | `matte` (semantic group ID mask) | `clean` (empty plate without actors/props/fx).
- Overlay: `--guides` draws rule-of-thirds lines, 90% safe-frame border, and center crosshair on both GPU and `--cpu-raster` renders (for draft/framing inspection; omit on final control passes).
