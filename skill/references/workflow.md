# `mg-render` Directorial Workflow & Prompt Templates

Follow these four phases when turning a brief into a silent 3D motion guide, lookdev reference pack, and video-model handoff prompt.

---

## Phase 1 — Approved `shot-list` (Before Writing Any `.luau` Code)

Lock timing, real-world dimensions, crew-realistic camera placement, and visual limitations **before** blocking geometry. All durations are whole integer frames.

### Copy-Paste `shot-list` Template

```markdown
# Shot List — <Project Title>

- **FPS:** 24
- **Total frames:** <N>  (check: `<sum of frames> == <duration_s> * <fps>`)
- **Total duration:** <XX.XX>s
- **Aspect ratio:** 16:9 (`1920x1080` final, `960x540` draft)
- **Axis / screen direction:** <e.g., Hero travels screen-left -> screen-right across shots 1–4>

| Shot | Name | Frames | Timecode (start–end) | Lens | Camera pos / height (crew-realistic) | Subject & action (metres) | Scale anchor | Cut / screen direction |
| --- | --- | ---: | --- | ---: | --- | --- | --- | --- |
| 01 | `wide-establish` | 48 | `00.00s–02.00s` (0–47) | 28mm | Tripod at `(-8, 1.8, 12)`, human eye height | Courier (`1.8m` tall) enters at `x=-6`, sprints to `x=0` | `2.4m` steel archway, `0.9m` curb stripes | Open on L->R motion |
| 02 | `track-dolly` | 48 | `02.00s–04.00s` (48–95) | 50mm | Dolly track parallel at `y=1.1, z=4.5` | Courier clears pillar, turns head right toward exit | `0.8m` wide concrete columns | Match-on-action L->R |

## Frame-Sum Check
- Shot 01 (48) + Shot 02 (48) + ... = **<N> frames** = `<N / fps>s`.

## Greybox Limitations (What Previs Will NOT Show)
Explicitly list what stays out of the 3D blockout so reviewers judge blocking, timing, and framing — not final surface polish:
- [ ] Weather / atmospherics (snow, rain, blowing dust, breath vapor, fog wisps)
- [ ] Facial micro-expressions, eye blinks, lip sync
- [ ] Cloth, hair, strap, and soft-body physics
- [ ] Final lighting mood, specular reflections, wet surfaces, volumetrics
- [ ] Background extras detail and organic foliage silhouettes
```

### Scale & Camera Sanity Rules
- **Metres, Y up, right-handed:** adult human ≈ `1.75–1.85 m`, doorway ≈ `2.1 × 0.9 m`, car ≈ `4.5 × 1.8 × 1.4 m`, curb/step ≈ `0.18 m`, street lane ≈ `3.2 m`.
- **Crew-realistic placement:** put cameras where a tripod, dolly, crane, jib, shoulder rig, or drone could physically sit. Avoid clipping inside walls or looking straight up/down (`|dot(forward, Y)|` near 1.0 fails validation).
- **Scale anchor:** include at least one universally recognizable reference object (door, railing, bollard, crate, stair tread, wheel) in every shot.
- **Hard-surface hero props (`sculta → .glb`):** for beveled/boolean CAD-style props (flanges, brackets, enclosures), generate a watertight `.glb` with `sculta eval --unit m --pivot base --smooth 35 --out assets/prop.glb`, verify via `mg-render inspect-glb assets/prop.glb --quad-view`, and stage with `scene:model("assets/prop.glb", vec(x, ground_y, z))`. See `mg-geometry-safety` §4.

---

## Phase 2 — "Change One Thing at a Time" Iteration Loop

Do **not** change lens, camera height, blocking path, and cut frame all in one edit. Change **one variable**, re-render the minimum range, inspect, and decide.

1. **Fast syntax & bounds check (CPU-only, ~15 ms):**
   ```bash
   mg-render validate films/my-scene.luau --json
   ```
2. **Inspect one problem frame without touching video:**
   ```bash
   mg-render render films/my-scene.luau --still 48 --guides --out renders/check-f48.png --force --json
   ```
3. **Re-render a single shot as a cheap draft:**
   ```bash
   mg-render render films/my-scene.luau --shot 2 --draft --guides --out renders/s02-draft.mp4 --force --json
   ```
4. **Full draft + contact sheet + cut strip before final 1080p:**
   ```bash
   mg-render render films/my-scene.luau --draft --contact-sheet --cuts --guides --out renders/my-scene-draft.mp4 --force --json
   ```

**Statelessness rule:** `stage(scene, beat)` must be a pure function of `beat` (no mutable counters or cached frame state outside the function). This guarantees identical results across `--still`, `--shot N`, and parallel `--jobs N`.

### Risk / Check / Bypass Verification Protocol
- **Name one visual risk per shot:** before refining polish, state the single likeliest failure mode (e.g., wheel contact floating on a turn, hero silhouette merging with a pillar mid-pan).
- **Prove the hardest beat in motion:** verify that interval with a short clip (`--start <frame> --frames <N> --draft`) instead of trusting a single `--still`, and inspect `audit.review_flags` (`black_frame`, `dark_opening`, `held_frames`, `motion_spike`, `weak_cut`) in the `--json` manifest.
- **Compare `postprod` against a dry `bypass` control:** check any styled still or frame against the unprocessed input via `mg-render diff` (and preset `risk`/`check`/`bypass` fields from `mg-render presets --show <name>`) so effects never erase silhouette or contact-shadow readability.

---

## Phase 3 — Lookdev Reference Image Prompt Templates

> **Rule:** Never mention greybox, 3D primitives, mannequins, wireframe, matte colors, previs, or motion-guide renders in lookdev prompts. Describe real-world photography, materials, optics, and lighting only.

### Character Lookdev Template
```text
Editorial full-body and medium-portrait turnaround sheet of <character description: age, build, hair, face, posture>.
Wardrobe: <real fabrics, layering, footwear, weathering, wear-and-tear details, color palette>.
Key prop worn/carried: <object material, dimensions, strap/attachment>.
Neutral overcast daylight on a matte concrete studio backdrop, natural skin texture, slight film grain, 50mm lens, f/4, crisp fabric weave, no text, no watermarks, no split borders.
```

### Hero Prop / Vehicle Lookdev Template
```text
Photorealistic product-reference photograph of <object/vehicle name, approximate dimensions in metres>.
Materials & finish: <painted metal/anodized aluminum/weathered leather/glass, scratches, dust, decals if any>.
Three-quarter front view resting on <neutral surface, e.g., wet tarmac / packed snow / brushed steel floor>.
Diffused high-key studio lighting with subtle warm rim light, 85mm lens, sharp focus edge to edge, clean silhouette, no humans, no text overlays.
```

### Location / Set Lookdev Template
```text
Wide architectural location photograph of <environment, time of day, weather/atmosphere>.
Key geometry: <primary structures, corridors, arches, ground material, depth landmarks matching shot-list scale>.
Color & light: <sky temperature, practical light sources, shadow hardness, haze density>.
Shot on 28mm cinema prime, tripod at 1.7m eye height, deep focus, realistic surface grime and material transitions, empty of main characters, cinematic realism, no text.
```

### Insert / Detail Lookdev Template
```text
Extreme close-up cinema still of <hero detail: latch, gloved hand on handle, watch face, boot hitting puddle>.
Surface detail: <micro-scratches, condensation, stitching, dust particles, moisture>.
Shallow depth of field, 85mm macro prime, f/2.0, natural directional key light matching <time of day>, tactile photorealistic texture, no HUD, no text.
```

---

## Phase 4 — Video-Model Handoff Prompt Template

Copy exact timestamps and frame counts from `mg-render info films/my-scene.luau --json`. Include the `mg-render` matte color legend whenever attaching `--pass matte`.

```text
[GOAL]
Generate a photorealistic <duration>s live-action sequence (<fps> fps, 16:9) following the exact camera trajectories, lens feel, blocking, and hard-cut timings of @video1.

[REFERENCES]
- @video1: Primary 3D motion-guide pass (`guide` MP4, strictly silent) defining camera path, blocking, screen direction, and exact cut frames.
- @video2 (optional): Depth pass (`depth` MP4) locking foreground/midground/background parallax.
- @video3 (optional): Semantic ID mask (`matte` MP4). Color legend:
  - GROUND / BACKDROP = #000000 (black)
  - SET (architecture/terrain) = #1a2633 (dark slate)
  - PROP (interactive objects) = #db472b (vermilion)
  - LEAD (primary hero) = #ffcb6c (warm yellow)
  - SECOND (secondary actor) = #29d9d4 (cyan)
  - CROWD (background extras) = #2e78bd (blue)
  - FX (particles/volumes) = #824da3 (violet)
- @image1: Character lookdev reference for LEAD.
- @image2: Hero prop / vehicle lookdev reference.
- @image3: Location / environment lookdev reference.
- @image4 (optional): Insert / detail lookdev reference.

[CONTINUITY]
- Screen direction: <e.g., LEAD moves consistently left-to-right across cuts 1->2->3>.
- Wardrobe & props: <exact persistent outfit, bag/weapon/object hand placement, weathering>.
- Lighting & weather: <sun angle, overcast/golden hour, persistent wind/rain/snow direction>.

[TIMED SHOTS]
- Shot 01 (00.00s–02.00s | frames 0–47 | 28mm): <concise action, camera move, mood>.
- Shot 02 (02.00s–04.00s | frames 48–95 | 50mm): <concise action, camera move, mood>.
- <repeat for every shot; hard cuts occur exactly on the frame boundaries listed>

[VISUAL STYLE]
<Camera stock/sensor feel, color grading, contrast, lens halation/flares, shutter motion blur, realistic materials, atmospheric depth.>

[AUDIO]
Note: @video1 is strictly silent. Generate synchronized:
- Ambience: <wind, distant traffic, room tone, echoes>.
- Foley: <footsteps on surface, cloth rustle, prop impacts, breath>.
- Music / cues: <minimal score or none>.

[EXCLUSIONS]
No greybox shading, no flat untextured 3D primitives, no mannequin silhouettes, no wireframe lines, no rule-of-thirds/safe-frame overlays, no HUD timecodes, no matte mask colors leaking into the image, no camera drift off @video1 paths, no morphing limbs, no duplicate characters, no watermarks or burned-in text.
```
