-- Rooftop Duel: Eclipse Blade — Dynamic 30s Anime Fight Scene (30.00s @ 24 fps, 720 frames).
-- 8-shot escalating sword duel on a sunset-eclipse torii shrine rooftop arena.
-- Pure & stateless in `beat`. Units: metres, Y up, right-handed.

local TAU = math.pi * 2
local ARENA_Y = 0.16
local DECK_Y  = 0.08

-- Palette (twilight indigo + crimson eclipse + cyan vs amber-crimson energy blades).
local SKY_LOW       = 0xbf4d4b
local SKY_HIGH      = 0x1a1632
local SUN_DIR       = vec(0.0, 0.24, -1.0)

local STONE_DARK    = 0x2f2d3f
local STONE_MID     = 0x454159
local STONE_LIGHT   = 0x5c556e
local STONE_TRIM    = 0x736378
local TORII_RED     = 0x9e2934
local TORII_DARK    = 0x241c29
local GOLD_ACCENT   = 0xe8b24f
local LANTERN_GLOW  = 0xffc46b

-- Lead (Kuro — Azure Ronin).
local LEAD_COAT     = 0x1e2433
local LEAD_TRIM     = 0x475c7a
local LEAD_HAIR     = 0xdbe6f5
local LEAD_SKIN     = 0xf0c9ab
local LEAD_SCARF    = 0xd92b3a
local CYAN_CORE     = 0x80f8ff
local CYAN_MID      = 0x1bc5ff
local CYAN_DEEP     = 0x0e5ca8

-- Second (Valkyrie / Rival — Crimson Striker).
local SEC_ARMOR     = 0xe0dce8
local SEC_DARK      = 0x2a223b
local SEC_HAIR      = 0x1d1a2c
local SEC_SKIN      = 0xedc0a2
local SEC_CAPE      = 0xe88b25
local FIRE_CORE     = 0xffe48a
local FIRE_MID      = 0xff5a26
local FIRE_DEEP     = 0xb81a2c

local function snoise(seed)
    return noise(seed) * 2.0 - 1.0
end

local function sample_track(keys, t)
    local n = #keys
    if t <= keys[1].t then
        return keys[1].v
    end
    if t >= keys[n].t then
        return keys[n].v
    end
    local idx = 1
    for i = 1, n - 1 do
        if t >= keys[i].t and t <= keys[i + 1].t then
            idx = i
            break
        end
    end
    local k1 = keys[idx]
    local k2 = keys[idx + 1]
    local k0 = keys[math.max(1, idx - 1)]
    local k3 = keys[math.min(n, idx + 2)]
    local u = (t - k1.t) / (k2.t - k1.t)
    return catmull_rom(k0.v, k1.v, k2.v, k3.v, u)
end

-- Helper for camera shake kick decaying exponentially from impact frame.
local function impact_shake(t, t_hit, amp, dur)
    local dt = t - t_hit
    if dt < 0 or dt > dur then
        return vec(0, 0, 0), 0
    end
    local decay = (1.0 - dt / dur)
    decay = decay * decay
    local sx = math.sin(dt * 95.0) * amp * decay
    local sy = math.cos(dt * 123.0 + 1.1) * amp * 0.85 * decay
    local roll = math.sin(dt * 77.0 + 0.5) * amp * 0.14 * decay
    return vec(sx, sy, 0), roll
end

-- Effective anime animation time with true hit-stop freezes on major clashes.
local function anime_time(frame_idx, fps)
    -- Freeze windows: [start_frame, end_frame] inclusive hold the exact impact pose.
    local freezes = {
        { 132, 134 }, -- First blitz clash
        { 300, 302 }, -- Azure rising uppercut
        { 504, 507 }, -- Meteor crater slam
        { 656, 660 }, -- Final eclipse cross-slash
    }
    local removed = 0
    local f = frame_idx
    for _, fr in ipairs(freezes) do
        local f0, f1 = fr[1], fr[2]
        if f > f1 then
            removed = removed + (f1 - f0)
        elseif f >= f0 then
            f = f0
            break
        end
    end
    return (f - removed) / fps, (frame_idx / fps)
end

local function in_freeze(frame_idx)
    return (frame_idx >= 132 and frame_idx <= 134)
        or (frame_idx >= 300 and frame_idx <= 302)
        or (frame_idx >= 504 and frame_idx <= 507)
        or (frame_idx >= 656 and frame_idx <= 660)
end

-- Draw a 2D-ish double-sided disk facing a direction (used for eclipse sun & shockwaves).
local function draw_disk(scene, center, radius, basis, segs, color)
    local f = frame(center, basis)
    local c = f:pt(vec(0, 0, 0))
    for i = 0, segs - 1 do
        local a0 = TAU * i / segs
        local a1 = TAU * (i + 1) / segs
        local p0 = f:pt(vec(math.cos(a0) * radius, math.sin(a0) * radius, 0))
        local p1 = f:pt(vec(math.cos(a1) * radius, math.sin(a1) * radius, 0))
        scene:tri(c, p0, p1, color)
        scene:tri(c, p1, p0, color)
    end
end

-- Expanding anime shockwave ring built from tapered quad segments.
local function draw_shock_ring(scene, center, inner_r, outer_r, thickness, basis, segs, color)
    if outer_r <= inner_r + 0.01 then
        return
    end
    local f = frame(center, basis)
    local hz = thickness * 0.5
    for i = 0, segs - 1 do
        local a0 = TAU * i / segs
        local a1 = TAU * (i + 1) / segs
        local c0, s0 = math.cos(a0), math.sin(a0)
        local c1, s1 = math.cos(a1), math.sin(a1)
        local i0 = f:pt(vec(c0 * inner_r, 0, s0 * inner_r))
        local i1 = f:pt(vec(c1 * inner_r, 0, s1 * inner_r))
        local o0 = f:pt(vec(c0 * outer_r, hz, s0 * outer_r))
        local o1 = f:pt(vec(c1 * outer_r, hz, s1 * outer_r))
        local o0b = f:pt(vec(c0 * outer_r, -hz, s0 * outer_r))
        local o1b = f:pt(vec(c1 * outer_r, -hz, s1 * outer_r))
        scene:quad(i0, o0, o1, i1, color)
        scene:quad(i1, o1b, o0b, i0, color)
    end
end

-- Sweeping anime crescent slash arc (motion-smeared energy blade trail).
local function draw_slash_arc(scene, center, basis, radius, width, start_ang, end_ang, segs, core_col, edge_col)
    local f = frame(center, basis)
    for i = 0, segs - 1 do
        local u0 = i / segs
        local u1 = (i + 1) / segs
        local a0 = mix(start_ang, end_ang, u0)
        local a1 = mix(start_ang, end_ang, u1)
        local w0 = width * math.sin(u0 * math.pi)
        local w1 = width * math.sin(u1 * math.pi)
        if w0 < 0.02 then w0 = 0.02 end
        if w1 < 0.02 then w1 = 0.02 end

        local r_in0  = radius - w0 * 0.55
        local r_out0 = radius + w0 * 0.45
        local r_in1  = radius - w1 * 0.55
        local r_out1 = radius + w1 * 0.45

        local p_i0 = f:pt(vec(math.cos(a0) * r_in0, 0, math.sin(a0) * r_in0))
        local p_o0 = f:pt(vec(math.cos(a0) * r_out0, 0.04, math.sin(a0) * r_out0))
        local p_i1 = f:pt(vec(math.cos(a1) * r_in1, 0, math.sin(a1) * r_in1))
        local p_o1 = f:pt(vec(math.cos(a1) * r_out1, 0.04, math.sin(a1) * r_out1))

        -- Outer glowing ribbon.
        scene:quad(p_i0, p_o0, p_o1, p_i1, ink(edge_col))
        scene:quad(p_i1, p_o1, p_o0, p_i0, ink(edge_col))

        -- Bright inner white-hot cutting edge (slightly offset in Y to avoid Z-fighting).
        local c_i0 = f:pt(vec(math.cos(a0) * (r_out0 - w0 * 0.34), 0.075, math.sin(a0) * (r_out0 - w0 * 0.34)))
        local c_o0 = f:pt(vec(math.cos(a0) * (r_out0 + 0.04), 0.075, math.sin(a0) * (r_out0 + 0.04)))
        local c_i1 = f:pt(vec(math.cos(a1) * (r_out1 - w1 * 0.34), 0.075, math.sin(a1) * (r_out1 - w1 * 0.34)))
        local c_o1 = f:pt(vec(math.cos(a1) * (r_out1 + 0.04), 0.075, math.sin(a1) * (r_out1 + 0.04)))
        scene:quad(c_i0, c_o0, c_o1, c_i1, ink(core_col))
        scene:quad(c_i1, c_o1, c_o0, c_i0, ink(core_col))
    end
end

-- Explosive anime starburst of jagged spark spikes radiating from clash point.
local function draw_clash_sparks(scene, center, age, count, max_len, core_col, outer_col, seed_off)
    if age < 0 or age > 0.75 then
        return
    end
    scene:group(FX)
    local u = sat(age / 0.75)
    local pop = 1.0 - (1.0 - u) * (1.0 - u)
    local len_scale = mix(0.65, 1.35, pop) * (1.0 - u * 0.65)
    local thick = mix(0.11, 0.025, u)

    -- Central sharp flash core (small & punchy so blades stay readable!).
    local core_r = mix(0.38, 0.04, sat(age / 0.16))
    if core_r > 0.06 then
        scene:ball(center, core_r, ink(core_col), 8)
    end

    local f0 = frame(vec(0, 0, 0))
    for i = 1, count do
        local s = i * 31 + (seed_off or 0)
        local az = (i / count) * TAU + snoise(s + 1) * 0.35
        local el = snoise(s + 2) * 1.15
        local dir = vec(math.cos(az) * math.cos(el), math.sin(el), math.sin(az) * math.cos(el))
        local spd = 0.6 + noise(s + 3) * 0.9
        local d0 = pop * max_len * 0.35 * spd
        local d1 = d0 + max_len * 0.45 * spd * len_scale
        local col = (i % 2 == 0) and core_col or outer_col
        scene:beam(f0, center + dir * d0, center + dir * d1, thick, 0.008, ink(col), 4)
    end
end

-- Huge dramatic crimson eclipse sun + clouds + distant dark mountain ring (BACKDROP).
local function draw_backdrop(scene, t, sun_boost)
    scene:group(BACKDROP)

    -- Giant anime eclipse sun low behind the main shrine gate (-Z).
    local sun_pos = vec(0, 11.5, -58)
    local sun_r = 16.5 + (sun_boost or 0) * 1.8
    -- Outer corona halo.
    draw_disk(scene, sun_pos + vec(0, 0, -0.5), sun_r * 1.24, ry(0), 32, ink(0x8e2438))
    -- Glowing crimson-gold rim.
    draw_disk(scene, sun_pos + vec(0, 0, -0.2), sun_r * 1.04, ry(0), 32, ink(0xff7d47))
    draw_disk(scene, sun_pos + vec(0, 0, 0.0),  sun_r * 0.98, ry(0), 32, ink(0xffcf7a))
    -- Dark eclipse core disk (offset slightly toward center).
    draw_disk(scene, sun_pos + vec(0.35, 0.2, 0.25), sun_r * 0.80, ry(0), 32, ink(0x211428))

    -- Dramatic stylized cloud bands slicing across the sky (stepped in Z).
    for i = 0, 7 do
        local cx = -48 + i * 14 + math.sin(t * 0.25 + i) * 1.5
        local cy = 5.5 + (i % 3) * 4.2
        local cz = -46 - (i % 2) * 5.0
        local cw = 18 + (i % 3) * 7
        scene:box(vec(cx, cy, cz), vec(cw, 1.35 + (i % 2) * 0.6, 0.8), ink(0x3a233d))
        scene:box(vec(cx + 0.5, cy + 0.72, cz + 0.15), vec(cw * 0.78, 0.32, 0.6), ink(0xd96152))
    end

    -- Layered mountain silhouettes all around the back & sides so orbiting cameras stay grounded.
    local ring_count = 18
    for i = 0, ring_count - 1 do
        local a = (i / ring_count) * TAU
        local dist = 54 + (i % 3) * 7
        local mx = math.cos(a) * dist
        local mz = math.sin(a) * dist
        local mh = 11 + (i % 4) * 5.0 + noise(i * 17 + 5) * 4.5
        local f = frame(vec(mx, -3, mz), ry(-a + math.pi * 0.5))
        local w = 15 + (i % 2) * 5
        scene:tri(f:pt(vec(-w, 0, 0)), f:pt(vec(w, 0, 0)), f:pt(vec(0, mh, 0)), ink(0x221b33))
        scene:tri(f:pt(vec(0, 0, 0.15)), f:pt(vec(w, 0, 0.15)), f:pt(vec(0, mh, 0.15)), ink(0x2d2240))
    end
end

-- Elevated shrine rooftop arena with outer torii gates, stone lanterns, and swaying banners.
local function draw_torii(scene, pos, yaw, scale)
    scene:group(SET)
    local s = scale or 1.0
    local f = frame(pos, ry(yaw))
    local col_h = 8.4 * s
    local span = 4.2 * s

    for _, side in ipairs({ -1, 1 }) do
        -- Stone pedestal bases.
        scene:cylinder(f:pt(vec(side * span, 0.45 * s, 0)), 0.62 * s, 0.9 * s, STONE_DARK, nil, 10)
        scene:cylinder(f:pt(vec(side * span, col_h * 0.5 + 0.35 * s, 0)), 0.42 * s, col_h, TORII_RED, nil, 12)
    end
    -- Lower crossbeam (nuki).
    scene:box(f, vec(0, col_h - 1.5 * s, 0), vec(span * 2.55, 0.48 * s, 0.36 * s), TORII_RED)
    -- Center tablet (gakuzuka).
    scene:box(f, vec(0, col_h - 0.65 * s, 0.08 * s), vec(0.9 * s, 1.3 * s, 0.28 * s), TORII_DARK)
    scene:box(f, vec(0, col_h - 0.65 * s, 0.24 * s), vec(0.55 * s, 0.9 * s, 0.08 * s), GOLD_ACCENT)
    -- Upper lintel (kasagi) + upturned dark roof cap.
    scene:box(f, vec(0, col_h + 0.25 * s, 0), vec(span * 2.95, 0.62 * s, 0.62 * s), TORII_RED)
    scene:box(f, vec(0, col_h + 0.66 * s, 0), vec(span * 3.15, 0.34 * s, 0.92 * s), TORII_DARK)
    for _, side in ipairs({ -1, 1 }) do
        scene:box(f, vec(side * span * 1.58, col_h + 0.92 * s, 0), vec(1.1 * s, 0.32 * s, 0.92 * s), TORII_DARK, rz(side * 0.32))
    end
end

local function draw_stone_lantern(scene, pos, glow_pulse)
    scene:group(SET)
    scene:cylinder(pos + vec(0, 0.22, 0), 0.52, 0.44, STONE_DARK, nil, 8)
    scene:cylinder(pos + vec(0, 1.15, 0), 0.26, 1.45, STONE_MID, nil, 8)
    scene:box(pos + vec(0, 1.98, 0), vec(0.76, 0.20, 0.76), STONE_LIGHT)
    scene:group(PROP)
    scene:box(pos + vec(0, 2.38, 0), vec(0.46, 0.58, 0.46), ink(LANTERN_GLOW))
    scene:group(SET)
    for _, sx in ipairs({ -0.24, 0.24 }) do
        for _, sz in ipairs({ -0.24, 0.24 }) do
            scene:box(pos + vec(sx, 2.38, sz), vec(0.08, 0.60, 0.08), STONE_DARK)
        end
    end
    scene:cone(pos + vec(0, 2.92, 0), 0.72, 0.52, STONE_MID, ry(math.pi * 0.25), 4)
    scene:ball(pos + vec(0, 3.24, 0), 0.14 * (glow_pulse or 1.0), GOLD_ACCENT, 6)
end

local function draw_banner(scene, base_pos, yaw, t, color, phase)
    scene:group(SET)
    local f = frame(base_pos, ry(yaw))
    scene:cylinder(f:pt(vec(0, 2.8, 0)), 0.08, 5.6, TORII_DARK, nil, 8)
    scene:beam(f, vec(0, 5.3, 0), vec(1.15, 5.3, 0), 0.06, 0.05, TORII_DARK, 6)
    -- Swaying multi-segment cloth banner.
    scene:group(PROP)
    local segs = 5
    local seg_h = 0.76
    for i = 0, segs - 1 do
        local u0 = i / segs
        local u1 = (i + 1) / segs
        local sway0 = math.sin(t * 4.5 + phase - u0 * 2.4) * (0.12 + u0 * 0.55)
        local sway1 = math.sin(t * 4.5 + phase - u1 * 2.4) * (0.12 + u1 * 0.55)
        local y0 = 5.2 - i * seg_h
        local y1 = 5.2 - (i + 1) * seg_h
        local p0 = f:pt(vec(0.18, y0, sway0))
        local p1 = f:pt(vec(1.06, y0, sway0 * 1.1))
        local p2 = f:pt(vec(1.06, y1, sway1 * 1.1))
        local p3 = f:pt(vec(0.18, y1, sway1))
        scene:quad(p0, p1, p2, p3, color)
        scene:quad(p3, p2, p1, p0, color)
    end
end

local function draw_arena(scene, t, crater_amt)
    scene:group(GROUND)
    scene:ground(90, 0x201d2e, 0)

    -- Lower wide courtyard slab (top = 0.08).
    scene:cylinder(vec(0, 0.04, 0), 17.5, 0.08, STONE_DARK, nil, 24)
    -- Main raised fighting dais (top = 0.16, cleanly 8cm above lower slab).
    scene:cylinder(vec(0, 0.12, 0), 10.6, 0.08, STONE_MID, nil, 24)
    -- Decorative stone emblem inlay ring (top = 0.195, slightly stepped).
    scene:cylinder(vec(0, 0.175, 0), 7.6, 0.035, STONE_LIGHT, nil, 24)
    scene:cylinder(vec(0, 0.195, 0), 6.9, 0.02, STONE_MID, nil, 24)
    -- Center yin-yang / cross emblem strips (top = 0.215).
    scene:box(vec(0, 0.205, 0), vec(13.6, 0.02, 0.28), STONE_TRIM)
    scene:box(vec(0, 0.205, 0), vec(0.28, 0.02, 13.6), STONE_TRIM)

    -- Outer torii gates framing North (-Z) and South (+Z) vistas well outside camera arcs.
    draw_torii(scene, vec(0, DECK_Y, -13.5), 0, 1.15)
    draw_torii(scene, vec(0, DECK_Y,  14.8), 0, 1.05)

    -- Perimeter stone lanterns & banners on clean ring (r = 11.8 m, symmetric).
    local lantern_angles = { 0.42, 1.12, 2.02, 2.72, 3.56, 4.26, 5.16, 5.86 }
    for i, a in ipairs(lantern_angles) do
        local px = math.cos(a) * 11.6
        local pz = math.sin(a) * 11.6
        local pulse = 1.0 + 0.12 * math.sin(t * 5.2 + i * 1.3)
        draw_stone_lantern(scene, vec(px, DECK_Y, pz), pulse)
    end

    draw_banner(scene, vec(-10.8, DECK_Y, -7.8),  0.4, t, LEAD_SCARF, 0.0)
    draw_banner(scene, vec( 10.8, DECK_Y, -7.8), -0.4, t, SEC_CAPE,   1.6)
    draw_banner(scene, vec(-10.8, DECK_Y,  7.8),  2.7, t, SEC_CAPE,   3.1)
    draw_banner(scene, vec( 10.8, DECK_Y,  7.8), -2.7, t, LEAD_SCARF, 4.5)

    -- Corner broken stone pillars outside the fighting circle.
    scene:group(SET)
    local pillars = {
        { x = -12.6, z = -3.2, h = 4.8 },
        { x =  12.6, z = -3.2, h = 5.4 },
        { x = -12.6, z =  3.2, h = 3.9 },
        { x =  12.6, z =  3.2, h = 4.4 },
    }
    for _, p in ipairs(pillars) do
        scene:box(vec(p.x, DECK_Y + p.h * 0.5, p.z), vec(1.15, p.h, 1.15), STONE_DARK)
        scene:box(vec(p.x, DECK_Y + p.h + 0.18, p.z), vec(1.42, 0.36, 1.42), STONE_TRIM)
    end

    -- Dramatic shattered crater ring erupted by Meteor Slam (t >= 21.0s).
    -- Leave a subtle sightline dip on the +Z camera side so fighters stay 100% readable.
    local c = sat(crater_amt or 0)
    if c > 0.01 then
        scene:group(PROP)
        local n_slabs = 14
        for i = 0, n_slabs - 1 do
            local a = TAU * i / n_slabs + snoise(i * 19 + 3) * 0.14
            local sz_dir = math.sin(a)
            local cam_clear = (sz_dir > 0.55) and 0.42 or 1.0
            local r = mix(2.4, 3.8 + noise(i * 13 + 7) * 1.1, c)
            local sx = math.cos(a) * r
            local sz = math.sin(a) * r
            local sh = (0.48 + noise(i * 23 + 11) * 0.62) * c * cam_clear
            local tilt = mix(0.15, 0.62 + noise(i * 29 + 3) * 0.30, c)
            local sf = frame(vec(sx, ARENA_Y + sh * 0.30, sz), ry(-a + math.pi * 0.5) * rx(-tilt))
            scene:box(sf, vec(0, 0, 0), vec(0.90 + noise(i * 7) * 0.32, sh, 0.46), STONE_DARK)
            scene:box(sf, vec(0, sh * 0.52, 0), vec(0.92 + noise(i * 7) * 0.32, 0.12, 0.48), STONE_LIGHT)
        end
        -- Glowing fissure lines radiating across the dais.
        for i = 0, 7 do
            local a = TAU * i / 8 + 0.18
            local len = (2.8 + noise(i * 11 + 5) * 1.8) * c
            local cf = frame(vec(0, ARENA_Y + 0.035, 0), ry(a))
            scene:box(cf, vec(len * 0.5 + 0.5, 0, 0), vec(len, 0.03, 0.14 * c), ink(FIRE_MID))
        end
    end
end

-- Swirling crimson embers / sakura petals / floating rocks for anime atmosphere.
local function draw_embers(scene, t, lift_boost)
    scene:group(FX)
    local lift = lift_boost or 0
    for i = 1, 56 do
        local s = i * 41 + 9
        local a0 = noise(s + 1) * TAU
        local r0 = 3.5 + noise(s + 2) * 11.5
        local spd = 0.25 + noise(s + 3) * 0.55
        local a = a0 + t * spd * 0.65
        local x = math.cos(a) * r0
        local z = math.sin(a) * r0
        local y_base = (noise(s + 4) * 12.0 + t * (0.9 + lift * 2.4)) % 12.5
        local sz = 0.055 + noise(s + 5) * 0.055
        local col = (i % 3 == 0) and CYAN_CORE or ((i % 2 == 0) and FIRE_CORE or LEAD_SCARF)
        scene:ball(vec(x, ARENA_Y + 0.3 + y_base, z), sz, ink(col), 4)
    end
    -- Levitating stone shards ONLY during Ultimate Charge (lift >= 0.8), kept safely in back/side arc.
    if lift >= 0.8 then
        scene:group(PROP)
        local l_amt = sat((lift - 0.8) / 0.2)
        for i = 1, 14 do
            local s = i * 53 + 17
            local a = math.pi + snoise(s) * 1.25 + t * 0.18 * (i % 2 == 0 and 1 or -1)
            local r = 4.2 + noise(s + 1) * 4.5
            local h = (0.8 + noise(s + 2) * 3.8) * l_amt
            local sz = 0.15 + noise(s + 3) * 0.22
            local rf = frame(vec(math.cos(a) * r, ARENA_Y + h, math.sin(a) * r), rx(t * 2.2 + i) * ry(t * 1.7 + i))
            scene:box(rf, vec(0, 0, 0), vec(sz * 1.3, sz * 0.9, sz), STONE_MID)
        end
    end
end

-- Articulated Anime Fighter with sweeping scarf/cape ribbon, spiky hair, glowing eyes, & energy blade.
-- Local frame: +Z is forward, feet at local y = 0.
local function draw_fighter(scene, group_id, opts)
    scene:group(group_id)
    local pos       = opts.pos or vec(0, ARENA_Y, 0)
    local yaw       = opts.yaw or 0
    local pitch     = opts.pitch or 0         -- forward torso lean
    local crouch    = opts.crouch or 0        -- 0 = upright, 1 = deep combat stance
    local arm_r     = opts.arm_r or vec(-0.9, -0.15, 0.2) -- (pitch, yaw, roll) of sword arm
    local arm_l     = opts.arm_l or vec(-0.4, 0.2, -0.35)
    local leg_stride= opts.leg_stride or 0    -- -1..1 split forward/back
    local airborne  = opts.airborne or 0
    local is_lead   = opts.is_lead
    local t         = opts.t or 0
    local blade_on  = (opts.blade_on ~= nil) and opts.blade_on or 1.0
    local trail_dir = opts.trail_dir or vec(0, 0, -1) -- world direction scarf streams toward

    local body_col  = is_lead and LEAD_COAT or SEC_ARMOR
    local trim_col  = is_lead and LEAD_TRIM or SEC_DARK
    local hair_col  = is_lead and LEAD_HAIR or SEC_HAIR
    local skin_col  = is_lead and LEAD_SKIN or SEC_SKIN
    local scarf_col = is_lead and LEAD_SCARF or SEC_CAPE
    local blade_core = is_lead and CYAN_CORE or FIRE_CORE
    local blade_mid  = is_lead and CYAN_MID or FIRE_MID
    local blade_len  = is_lead and 2.15 or 2.45

    local hip_y = mix(0.95, 0.68, crouch)
    local root = frame(pos, ry(yaw))
    local hips = root:at(vec(0, hip_y, 0), rx(pitch))

    -- Pelvis / sash.
    scene:box(hips, vec(0, 0, 0), vec(0.38, 0.22, 0.26), trim_col)
    -- Flowing haori/coat tails flaring out dynamically.
    for _, sx in ipairs({ -1, 1 }) do
        local flare = 0.28 + crouch * 0.22 + airborne * 0.25 + math.sin(t * 9.0 + sx) * 0.08
        local tf = hips:at(vec(sx * 0.14, -0.06, -0.06), rx(0.28 + pitch * 0.6) * rz(sx * flare))
        scene:box(tf, vec(0, -0.28, 0), vec(0.22, 0.56, 0.08), body_col)
    end

    -- Legs (articulated thigh + shin + boot for crisp martial-arts silhouettes).
    for _, side in ipairs({ -1, 1 }) do
        local swing = leg_stride * side * 0.68
        local spread = crouch * 0.22 + airborne * 0.14
        local thigh_ang = swing - crouch * 0.45 + airborne * (side > 0 and -0.45 or 0.55)
        local knee_bend = 0.28 + crouch * 0.72 + airborne * (side > 0 and 0.65 or 0.25)
        local hip_j = root:at(vec(side * 0.15, hip_y, 0), rx(thigh_ang) * rz(side * spread))
        scene:beam(hip_j, vec(0, 0, 0), vec(0, -0.46, 0), 0.105, 0.085, trim_col, 8)
        local knee_j = hip_j:at(vec(0, -0.46, 0), rx(knee_bend))
        scene:beam(knee_j, vec(0, 0, 0), vec(0, -0.48, 0), 0.085, 0.065, is_lead and 0x161b26 or SEC_DARK, 8)
        scene:box(knee_j, vec(0, -0.50, 0.07), vec(0.14, 0.10, 0.26), is_lead and 0x111520 or 0x221b30)
    end

    -- Torso & shoulder armor plates.
    scene:box(hips, vec(0, 0.30, 0), vec(0.42, 0.54, 0.28), body_col)
    scene:box(hips, vec(0, 0.46, 0.02), vec(0.56, 0.18, 0.32), trim_col)
    -- Scarf collar wrap.
    scene:cylinder(hips:pt(vec(0, 0.60, 0)), 0.18, 0.14, scarf_col, nil, 10)

    -- Head + anime spiky swept hair + glowing eyes.
    local head = hips:at(vec(0, 0.76, 0.03), rx(-pitch * 0.45))
    scene:ball(head, vec(0, 0, 0), 0.165, skin_col, nil, 10)
    -- Hair base cap.
    scene:ball(head, vec(0, 0.05, -0.02), vec(0.18, 0.16, 0.19), hair_col, nil, 10)
    -- Swept spiky anime hair cones.
    local spikes = {
        { p = vec( 0.00, 0.14, -0.08), r = 0.09, h = 0.34, rot = rx(-1.15) },
        { p = vec( 0.11, 0.12, -0.06), r = 0.08, h = 0.30, rot = rx(-1.05) * rz(-0.42) },
        { p = vec(-0.11, 0.12, -0.06), r = 0.08, h = 0.30, rot = rx(-1.05) * rz( 0.42) },
        { p = vec( 0.07, 0.02, -0.14), r = 0.07, h = 0.28, rot = rx(-1.55) * rz(-0.22) },
        { p = vec(-0.07, 0.02, -0.14), r = 0.07, h = 0.28, rot = rx(-1.55) * rz( 0.22) },
    }
    for _, sp in ipairs(spikes) do
        local sf = head:at(sp.p, sp.rot)
        scene:cone(sf:pt(vec(0, sp.h * 0.5, 0)), sp.r, sp.h, hair_col, sf.basis, 6)
    end
    -- Glowing anime eye slits (high contrast emissive).
    scene:box(head, vec( 0.062, 0.015, 0.155), vec(0.055, 0.025, 0.02), ink(blade_core))
    scene:box(head, vec(-0.062, 0.015, 0.155), vec(0.055, 0.025, 0.02), ink(blade_core))

    -- Left arm (balance / guard).
    local sh_l = hips:at(vec(-0.29, 0.48, 0), rx(arm_l.x) * ry(arm_l.y) * rz(arm_l.z))
    scene:beam(sh_l, vec(0, 0, 0), vec(0, -0.34, 0), 0.075, 0.062, body_col, 8)
    local el_l = sh_l:at(vec(0, -0.34, 0), rx(-0.55))
    scene:beam(el_l, vec(0, 0, 0), vec(0, -0.30, 0), 0.06, 0.05, trim_col, 8)
    scene:ball(el_l:pt(vec(0, -0.32, 0)), 0.058, skin_col, 6)

    -- Right arm (weapon hand + glowing katana/odachi).
    local sh_r = hips:at(vec(0.29, 0.48, 0), rx(arm_r.x) * ry(arm_r.y) * rz(arm_r.z))
    scene:beam(sh_r, vec(0, 0, 0), vec(0, -0.34, 0), 0.075, 0.062, body_col, 8)
    local el_r = sh_r:at(vec(0, -0.34, 0), rx(-0.42))
    scene:beam(el_r, vec(0, 0, 0), vec(0, -0.30, 0), 0.06, 0.05, trim_col, 8)
    local hand = el_r:at(vec(0, -0.32, 0), rx(0.65))
    scene:ball(hand:pt(vec(0, 0, 0)), 0.06, skin_col, 6)

    -- Weapon: Hilt + Tsuba guard + Glowing Energy Blade!
    scene:beam(hand, vec(0, -0.22, 0), vec(0, 0.16, 0), 0.032, 0.032, 0x161624, 6)
    scene:cylinder(hand:pt(vec(0, 0.17, 0)), 0.11, 0.04, GOLD_ACCENT, hand.basis, 10)
    if blade_on > 0.05 then
        local bl = blade_len * blade_on
        -- Outer energy blade edge.
        scene:box(hand, vec(0, 0.19 + bl * 0.5, 0), vec(0.035, bl, 0.11), ink(blade_mid))
        -- Razor white-hot spine.
        scene:box(hand, vec(0, 0.19 + bl * 0.5, 0.045), vec(0.028, bl * 0.96, 0.045), ink(blade_core))
        -- Pointed katana tip.
        local tip_base = hand:pt(vec(0, 0.19 + bl + 0.15, 0))
        scene:cone(tip_base, 0.058, 0.30, ink(blade_core), hand.basis, 4)
    end

    -- Multi-segment whip-flowing anime scarf / cape trailing along trail_dir (world space).
    local neck_w = hips:pt(vec(0, 0.58, -0.10))
    local td = trail_dir
    local tlen = math.sqrt(td.x * td.x + td.y * td.y + td.z * td.z)
    if tlen < 0.01 then
        td = vec(0, 0.15, -1)
    else
        td = td * (1.0 / tlen)
    end
    local side_v = vector.normalize(vector.cross(vec(0, 1, 0), td))
    if math.sqrt(side_v.x * side_v.x + side_v.y * side_v.y + side_v.z * side_v.z) < 0.01 then
        side_v = vec(1, 0, 0)
    end
    local segs = 8
    local seg_len = is_lead and 0.34 or 0.36
    local prev_p = neck_w
    for i = 1, segs do
        local u = i / segs
        local wave = math.sin(t * 14.0 - i * 0.85 + (is_lead and 0 or 2.2)) * (0.14 + u * 0.28)
        local droop = -u * u * 0.32 + math.cos(t * 11.0 - i * 0.7) * 0.10
        local next_p = prev_p + td * seg_len + side_v * wave * 0.35 + vec(0, droop * 0.35, 0)
        local w0 = (is_lead and 0.13 or 0.24) * (1.0 - u * 0.45)
        local w1 = (is_lead and 0.13 or 0.24) * (1.0 - (u + 0.1) * 0.45)
        local p0 = prev_p - side_v * w0
        local p1 = prev_p + side_v * w0
        local p2 = next_p + side_v * w1
        local p3 = next_p - side_v * w1
        scene:quad(p0, p1, p2, p3, scarf_col)
        scene:quad(p3, p2, p1, p0, scarf_col)
        prev_p = next_p
    end
end

-- Ghostly anime dash afterimages trailing behind sprinting fighter.
local function draw_dash_streaks(scene, from_p, to_p, col, count)
    scene:group(FX)
    local f0 = frame(vec(0, 0, 0))
    for i = 1, (count or 5) do
        local ox = snoise(i * 17 + 3) * 0.55
        local oy = 0.35 + noise(i * 23 + 7) * 1.15
        local oz = snoise(i * 29 + 11) * 0.55
        local off = vec(ox, oy, oz)
        scene:beam(f0, from_p + off, to_p + off, 0.015, 0.07, ink(col), 4)
    end
end

-- Helper: orient fighter yaw to face target horizontally.
local function yaw_toward(from_p, to_p)
    return math.atan2(to_p.x - from_p.x, to_p.z - from_p.z)
end

-- Open helical anime energy aura (keeps fighter silhouette crisp & unmistakable inside!).
local function draw_charge_aura(scene, base_pos, radius, height, t, core_col, mid_col)
    scene:group(FX)
    local f0 = frame(vec(0, 0, 0))
    -- Rising vertical energy streaks on the perimeter ring (never blocking center).
    for i = 0, 7 do
        local a = (i / 8) * TAU + t * 3.8
        local r = radius * (0.95 + 0.18 * math.sin(t * 19.0 + i * 2.1))
        local y_off = ((t * 5.5 + i * 0.9) % 1.0) * (height * 0.55)
        local len = height * 0.45
        local px = base_pos.x + math.cos(a) * r
        local pz = base_pos.z + math.sin(a) * r
        local col = (i % 2 == 0) and core_col or mid_col
        scene:beam(f0, vec(px, base_pos.y + y_off, pz), vec(px, base_pos.y + y_off + len, pz), 0.065, 0.015, ink(col), 4)
    end
    -- Double-helix spiraling energy ribbons around fighter.
    for i = 0, 2 do
        local a = t * 9.0 + i * (TAU / 3)
        local r = radius * 1.15
        for s = 0, 7 do
            local u0 = s / 8
            local u1 = (s + 1) / 8
            local a0 = a + u0 * TAU * 1.15
            local a1 = a + u1 * TAU * 1.15
            local p0 = base_pos + vec(math.cos(a0) * r, u0 * height, math.sin(a0) * r)
            local p1 = base_pos + vec(math.cos(a1) * r, u1 * height, math.sin(a1) * r)
            scene:beam(f0, p0, p1, 0.095, 0.055, ink(i == 0 and core_col or mid_col), 5)
        end
    end
    -- Subtle glowing ground halo disc under feet.
    draw_shock_ring(scene, base_pos + vec(0, 0.06, 0), radius * 0.65, radius * 1.1, 0.05, ry(0), 20, ink(core_col))
end

-- =====================================================================
-- 8-SHOT TIMELINE (720 frames @ 24 fps = 30.00 s exact)
-- =====================================================================
return {
    fps = 24,
    shots = {
        -- SHOT 1 (0..95, 4.0s): Dramatic wide standoff beneath crimson eclipse sun.
        {
            name = "01-standoff-draw",
            frames = 96,
            stage = function(scene, beat)
                local at, rt = anime_time(beat.frame, beat.fps)
                local u = beat.u
                scene:sky(SKY_LOW, SKY_HIGH, SUN_DIR, 95)
                draw_backdrop(scene, rt, smoothstep(0.55, 1.0, u))
                draw_arena(scene, rt, 0)
                draw_embers(scene, rt, 0)

                local crouch = smoothstep(0.50, 0.92, u)
                local lead_p = vec(-3.4, ARENA_Y, 0.25)
                local sec_p  = vec( 3.4, ARENA_Y, -0.25)

                draw_fighter(scene, LEAD, {
                    pos = lead_p, yaw = yaw_toward(lead_p, sec_p),
                    pitch = mix(0.06, 0.46, crouch), crouch = crouch, leg_stride = mix(0.25, 0.85, crouch),
                    arm_r = vec(mix(-0.2, 0.55, crouch), mix(0.3, -0.65, crouch), mix(0.1, 0.45, crouch)),
                    arm_l = vec(-0.3, 0.4, -0.25),
                    is_lead = true, t = rt, blade_on = smoothstep(0.58, 0.82, u),
                    trail_dir = vec(-1.0, 0.18, 0.25),
                })
                draw_fighter(scene, SECOND, {
                    pos = sec_p, yaw = yaw_toward(sec_p, lead_p),
                    pitch = mix(0.04, 0.42, crouch), crouch = crouch, leg_stride = mix(0.25, 0.85, crouch),
                    arm_r = vec(mix(-0.2, -1.6, crouch), mix(-0.25, 0.35, crouch), -0.3),
                    arm_l = vec(-0.4, -0.2, -0.35),
                    is_lead = false, t = rt, blade_on = smoothstep(0.62, 0.86, u),
                    trail_dir = vec(1.0, 0.18, -0.25),
                })

                -- Awakening energy foot-rings right before blitz.
                if u > 0.62 then
                    local ru = (u - 0.62) / 0.38
                    draw_shock_ring(scene, lead_p + vec(0, 0.08, 0), mix(0.3, 1.8, ru), mix(0.55, 2.35, ru), 0.06, ry(0), 20, ink(CYAN_MID))
                    draw_shock_ring(scene, sec_p  + vec(0, 0.08, 0), mix(0.3, 1.8, ru), mix(0.55, 2.35, ru), 0.06, ry(0), 20, ink(FIRE_MID))
                end

                local cam = cam_handheld(mix(vec(0.0, 1.45, 11.4), vec(0.5, 1.25, 9.2), ease_in_out(u)), rt, 0.024, 0.9)
                local look = mix(vec(0, 1.9, -0.8), vec(0, 1.35, 0), ease_in_out(u))
                local lens = mix(26, 33, smoothstep(0.2, 1.0, u))
                scene:camera(cam, look, lens, mix(-0.02, 0.03, u))
            end,
        },

        -- SHOT 2 (96..179, 3.5s): Explosive launch blitz & DEAD-CENTER CLASH (hit-stop f=132..134).
        {
            name = "02-first-blitz-clash",
            frames = 84,
            stage = function(scene, beat)
                local at, rt = anime_time(beat.frame, beat.fps)
                local f = beat.frame
                local t_clash = 132 / 24
                scene:sky(SKY_LOW, SKY_HIGH, SUN_DIR, 95)
                draw_backdrop(scene, rt, (f >= 132 and f <= 145) and 1.2 or 0.4)
                draw_arena(scene, rt, 0)
                draw_embers(scene, rt, 0.25)

                local dash_u = smoothstep(96 / 24, 132 / 24, at)
                local recoil = smoothstep(134 / 24, 179 / 24, at)
                local lx = mix(-3.4, -0.62, dash_u) - recoil * 1.9
                local sx = mix( 3.4,  0.62, dash_u) + recoil * 1.9
                local lead_p = vec(lx, ARENA_Y, 0.15)
                local sec_p  = vec(sx, ARENA_Y, -0.15)

                if f < 132 then
                    draw_dash_streaks(scene, vec(-5.4, ARENA_Y, 0.15), lead_p, CYAN_MID, 6)
                    draw_dash_streaks(scene, vec( 5.4, ARENA_Y, -0.15), sec_p, FIRE_MID, 6)
                end

                local post_slash = (f >= 132 and f <= 152)
                draw_fighter(scene, LEAD, {
                    pos = lead_p, yaw = yaw_toward(lead_p, sec_p),
                    pitch = mix(0.75, 0.22, recoil), crouch = 0.72, leg_stride = mix(1.0, -0.5, recoil),
                    arm_r = vec(mix(-0.6, -1.35, dash_u), -0.35, 0.55),
                    arm_l = vec(-0.2, 0.4, -0.4),
                    is_lead = true, t = rt, blade_on = 1.0,
                    trail_dir = vec(-1.0, 0.2, 0.1),
                })
                draw_fighter(scene, SECOND, {
                    pos = sec_p, yaw = yaw_toward(sec_p, lead_p),
                    pitch = mix(0.75, 0.18, recoil), crouch = 0.70, leg_stride = mix(1.0, -0.5, recoil),
                    arm_r = vec(mix(-1.4, -1.25, dash_u), 0.35, -0.55),
                    arm_l = vec(-0.2, -0.4, -0.4),
                    is_lead = false, t = rt, blade_on = 1.0,
                    trail_dir = vec(1.0, 0.2, -0.1),
                })

                if post_slash then
                    local age = (f - 132) / 24
                    local clash_p = vec(0, ARENA_Y + 1.15, 0)
                    draw_clash_sparks(scene, clash_p, age, 22, 6.2, FIRE_CORE, CYAN_CORE, 11)
                    draw_shock_ring(scene, clash_p, mix(0.4, 3.8, sat(age * 2.2)), mix(0.9, 5.2, sat(age * 2.2)), 0.14, rx(math.pi * 0.5) * ry(0.2), 28, ink(CYAN_CORE))
                    draw_shock_ring(scene, vec(0, ARENA_Y + 0.12, 0), mix(0.5, 5.5, sat(age * 1.9)), mix(1.1, 6.8, sat(age * 1.9)), 0.10, ry(0), 28, ink(FIRE_CORE))
                    draw_slash_arc(scene, lead_p + vec(0.4, 1.1, 0), rz(0.55) * ry(-0.2), 2.8, 0.85, -1.4, 1.4, 16, CYAN_CORE, CYAN_MID)
                    draw_slash_arc(scene, sec_p  + vec(-0.4, 1.1, 0), rz(-0.55) * ry(0.2), 2.9, 0.85, 1.8, 4.4, 16, FIRE_CORE, FIRE_MID)
                end

                local shake, sroll = impact_shake(rt, t_clash, 0.36, 0.50)
                local cam_base = mix(vec(-2.0, 1.35, 7.6), vec(1.2, 1.80, 7.4), ease_in_out(beat.u))
                scene:camera(cam_base + shake, vec(0, 1.25, 0), mix(26, 30, beat.u), -0.12 + sroll)
            end,
        },

        -- SHOT 3 (180..275, 4.0s): High-speed 360° orbit close-quarters flurry!
        {
            name = "03-rapid-flurry-orbit",
            frames = 96,
            stage = function(scene, beat)
                local at, rt = anime_time(beat.frame, beat.fps)
                local u = beat.u
                scene:sky(SKY_LOW, SKY_HIGH, SUN_DIR, 95)
                draw_backdrop(scene, rt, 0.45)
                draw_arena(scene, rt, 0)
                draw_embers(scene, rt, 0.35)

                local ang = u * TAU * 0.95 + 0.35
                local dance_r = 0.92 + math.sin(u * TAU * 3.0) * 0.25
                local lead_p = vec(math.cos(ang) * dance_r, ARENA_Y, math.sin(ang) * dance_r)
                local sec_p  = vec(-math.cos(ang) * dance_r, ARENA_Y, -math.sin(ang) * dance_r)

                -- Alternating fast sword swings every 12 frames.
                local beat_phase = (beat.local_frame % 12) / 12
                local hit_idx = math.floor(beat.local_frame / 12)
                local swing_l = math.sin(beat_phase * math.pi)
                local swing_r = math.cos(beat_phase * math.pi * 0.9)

                draw_fighter(scene, LEAD, {
                    pos = lead_p, yaw = yaw_toward(lead_p, sec_p),
                    pitch = 0.35 + swing_l * 0.2, crouch = 0.62, leg_stride = (hit_idx % 2 == 0) and 0.85 or -0.65,
                    arm_r = vec(-1.2 + swing_l * 1.1, -0.5 + (hit_idx % 2) * 1.0, 0.55 - swing_l * 1.1),
                    arm_l = vec(-0.4, 0.5, -0.3),
                    is_lead = true, t = rt, blade_on = 1.0,
                    trail_dir = vec(-math.sin(ang), 0.12, math.cos(ang)),
                })
                draw_fighter(scene, SECOND, {
                    pos = sec_p, yaw = yaw_toward(sec_p, lead_p),
                    pitch = 0.32 + math.abs(swing_r) * 0.2, crouch = 0.60, leg_stride = (hit_idx % 2 == 1) and 0.85 or -0.65,
                    arm_r = vec(-1.1 - swing_r * 0.9, 0.45 - (hit_idx % 2) * 0.9, -0.5 + swing_r * 0.9),
                    arm_l = vec(-0.4, -0.5, -0.3),
                    is_lead = false, t = rt, blade_on = 1.0,
                    trail_dir = vec(math.sin(ang), 0.12, -math.cos(ang)),
                })

                -- Rapid-fire alternating crescent slash arcs + clash spark flashes!
                local arc_tilt = rz((hit_idx % 3 - 1) * 0.65) * ry(ang + hit_idx * 0.8)
                if hit_idx % 2 == 0 then
                    draw_slash_arc(scene, lead_p + vec(0, 1.15, 0), arc_tilt, 2.55, 0.72, -1.6, 1.2, 14, CYAN_CORE, CYAN_MID)
                else
                    draw_slash_arc(scene, sec_p + vec(0, 1.15, 0), arc_tilt, 2.65, 0.75, -1.2, 1.6, 14, FIRE_CORE, FIRE_MID)
                end
                if beat_phase < 0.45 then
                    local mid = (lead_p + sec_p) * 0.5 + vec(0, 1.1 + snoise(hit_idx * 13) * 0.35, 0)
                    draw_clash_sparks(scene, mid, beat_phase * 0.45, 10, 3.6, FIRE_CORE, CYAN_CORE, hit_idx * 7)
                end

                local cam_ang = ang - math.pi * 0.42 + u * TAU * 0.85
                local cam = cam_orbit(vec(0, 1.2, 0), 4.8, 1.55 + math.sin(u * math.pi) * 0.95, cam_ang)
                local shake, sroll = impact_shake(beat_phase, 0.0, 0.16, 0.35)
                scene:camera(cam + shake, vec(0, 1.18, 0), 26, math.sin(u * TAU) * 0.08 + sroll)
            end,
        },

        -- SHOT 4 (276..353, 3.25s): Azure Dragon rising uppercut launcher! (hit-stop f=300..302)
        {
            name = "04-launcher-uppercut",
            frames = 78,
            stage = function(scene, beat)
                local at, rt = anime_time(beat.frame, beat.fps)
                local f = beat.frame
                local t_hit = 300 / 24
                scene:sky(SKY_LOW, SKY_HIGH, SUN_DIR, 95)
                draw_backdrop(scene, rt, (f >= 300 and f <= 318) and 1.1 or 0.5)
                draw_arena(scene, rt, 0)
                draw_embers(scene, rt, 0.5)

                local windup = smoothstep(276 / 24, 300 / 24, at)
                local launch = smoothstep(300 / 24, 350 / 24, at)
                local lead_p = vec(-0.65, ARENA_Y, 0.1)
                local sec_y  = ARENA_Y + launch * launch * 6.8
                local sec_p  = vec(0.95 + launch * 2.1, sec_y, -0.25)

                draw_fighter(scene, LEAD, {
                    pos = lead_p, yaw = yaw_toward(lead_p, sec_p),
                    pitch = mix(0.55, -0.25, sat(launch * 2.5)), crouch = mix(0.88, 0.15, sat(launch * 2.2)),
                    leg_stride = 0.9,
                    arm_r = vec(mix(0.85, -2.55, smoothstep(292 / 24, 304 / 24, at)), -0.15, 0.25),
                    arm_l = vec(0.3, 0.2, -0.5),
                    is_lead = true, t = rt, blade_on = 1.0,
                    trail_dir = vec(-0.6, mix(0.2, -0.6, launch), 0.1),
                })
                draw_fighter(scene, SECOND, {
                    pos = sec_p, yaw = yaw_toward(sec_p, lead_p) + launch * 2.4,
                    pitch = mix(0.15, -1.15, launch), crouch = 0.25, airborne = sat(launch * 3.0),
                    leg_stride = -0.35,
                    arm_r = vec(-2.1, 0.5, -0.8), arm_l = vec(-1.8, -0.5, 0.7),
                    is_lead = false, t = rt, blade_on = 0.85,
                    trail_dir = vec(0.2, -1.0, 0.1),
                })

                -- Giant vertical Azure uppercut crescent!
                if f >= 294 and f <= 338 then
                    local age = math.max(0, (f - 300) / 24)
                    draw_slash_arc(scene, lead_p + vec(0.65, 2.1 + launch * 1.4, 0), rx(math.pi * 0.5) * ry(0.08), 3.7, 1.05, -1.5, 1.5, 18, CYAN_CORE, CYAN_MID)
                    if f >= 300 then
                        draw_clash_sparks(scene, vec(0.65, ARENA_Y + 1.55, 0), age, 18, 5.4, CYAN_CORE, FIRE_CORE, 33)
                        draw_shock_ring(scene, vec(0.4, ARENA_Y + 0.14, 0), mix(0.5, 4.8, sat(age * 1.6)), mix(1.0, 6.2, sat(age * 1.6)), 0.12, ry(0), 24, ink(CYAN_CORE))
                    end
                end
                if launch > 0.05 then
                    draw_dash_streaks(scene, vec(0.95, ARENA_Y + 1.1, -0.25), sec_p, CYAN_MID, 6)
                end

                local shake, sroll = impact_shake(rt, t_hit, 0.45, 0.5)
                local cam = mix(vec(0.2, 0.75, 5.6), vec(2.4, 0.9, 6.4), beat.u) + shake
                local look = mix(vec(0.2, 1.4, 0), vec(1.4, 4.8, -0.2), launch)
                scene:camera(cam, look, mix(26, 24, launch), -0.09 + sroll)
            end,
        },

        -- SHOT 5 (354..467, 4.75s): High-altitude aerial duel across the crimson eclipse!
        {
            name = "05-aerial-combo",
            frames = 114,
            stage = function(scene, beat)
                local at, rt = anime_time(beat.frame, beat.fps)
                local u = beat.u
                scene:sky(SKY_LOW, SKY_HIGH, SUN_DIR, 105)
                draw_backdrop(scene, rt, 0.65)
                draw_arena(scene, rt, 0)
                draw_embers(scene, rt, 0.65)

                local base_y = 6.8 + math.sin(u * math.pi) * 2.2
                local sw = math.sin(u * TAU * 1.5) * 1.6
                local lead_p = vec(-1.25 + sw * 0.4, base_y + math.cos(u * TAU * 2.0) * 0.75, 0.35)
                local sec_p  = vec( 1.25 - sw * 0.4, base_y - math.cos(u * TAU * 2.0) * 0.75, -0.35)

                -- 3 major mid-air clashes (frames 378, 408, 438).
                local lf = beat.local_frame
                local clash_phase = ((lf + 6) % 30) / 30
                local c_idx = math.floor((lf + 6) / 30)

                draw_fighter(scene, LEAD, {
                    pos = lead_p, yaw = yaw_toward(lead_p, sec_p),
                    pitch = 0.55, crouch = 0.3, airborne = 1.0, leg_stride = math.sin(u * TAU * 3) * 0.8,
                    arm_r = vec(-1.0 + math.sin(u * TAU * 4) * 1.1, -0.3, 0.5),
                    arm_l = vec(-0.5, 0.4, -0.4),
                    is_lead = true, t = rt, blade_on = 1.0,
                    trail_dir = vec(-0.9, -0.35, 0.2),
                })
                draw_fighter(scene, SECOND, {
                    pos = sec_p, yaw = yaw_toward(sec_p, lead_p),
                    pitch = 0.50, crouch = 0.3, airborne = 1.0, leg_stride = -math.sin(u * TAU * 3) * 0.8,
                    arm_r = vec(-1.2 - math.sin(u * TAU * 4) * 1.0, 0.35, -0.5),
                    arm_l = vec(-0.5, -0.4, -0.4),
                    is_lead = false, t = rt, blade_on = 1.0,
                    trail_dir = vec(0.9, -0.35, -0.2),
                })

                -- Giant crossed aerial wind rings & energy slash arcs.
                local mid = (lead_p + sec_p) * 0.5
                draw_slash_arc(scene, lead_p + vec(0.5, 0.7, 0), rz(0.75 + u * 2.1) * ry(0.25), 3.3, 0.9, -1.6, 1.5, 16, CYAN_CORE, CYAN_MID)
                draw_slash_arc(scene, sec_p  + vec(-0.5, 0.7, 0), rz(-0.75 - u * 1.8) * ry(-0.25), 3.5, 0.95, -1.5, 1.6, 16, FIRE_CORE, FIRE_MID)

                if clash_phase < 0.42 then
                    draw_clash_sparks(scene, mid + vec(0, 0.65, 0), clash_phase * 0.9, 16, 4.8, FIRE_CORE, CYAN_CORE, c_idx * 19)
                    local rr = mix(0.6, 5.4, clash_phase / 0.42)
                    draw_shock_ring(scene, mid + vec(0, 0.65, 0), rr * 0.78, rr, 0.14, rx(0.65) * ry(c_idx * 0.8), 24, ink((c_idx % 2 == 0) and CYAN_CORE or FIRE_CORE))
                end

                -- Sweeping wide aerial camera looks slightly UP from +Z so giant eclipse sun frames silhouettes!
                local cam_ang = mix(-0.42, 0.42, ease_in_out(u))
                local cam = cam_orbit(mid, 8.8, base_y - 2.6 + math.sin(u * math.pi) * 0.9, cam_ang + math.pi * 0.5)
                local shake, sroll = impact_shake(clash_phase, 0.0, 0.22, 0.35)
                scene:camera(cam + shake, mid + vec(0, 1.35, -1.8), 24, math.sin(u * TAU) * 0.09 + sroll)
            end,
        },

        -- SHOT 6 (468..539, 3.0s): Meteor overhead slam & shattering crater impact! (hit-stop f=504..507)
        {
            name = "06-meteor-slam-crater",
            frames = 72,
            stage = function(scene, beat)
                local at, rt = anime_time(beat.frame, beat.fps)
                local f = beat.frame
                local t_slam = 504 / 24
                local slam_u = smoothstep(468 / 24, 504 / 24, at)
                local post_u = sat((f - 504) / 36)
                local crater = smoothstep(504, 520, f)

                scene:sky(SKY_LOW, SKY_HIGH, SUN_DIR, 95)
                draw_backdrop(scene, rt, (f >= 504 and f <= 522) and 1.35 or 0.55)
                draw_arena(scene, rt, crater)
                draw_embers(scene, rt, 0.4 + crater * 0.5)

                local lead_y = mix(7.6, ARENA_Y, slam_u * slam_u)
                local sec_y  = mix(8.6, ARENA_Y + 0.0, sat(slam_u * 1.05))
                local lead_p = vec(-0.2, lead_y, 0.0)
                local sec_p  = vec(mix(0.4, 2.2, post_u), mix(sec_y, ARENA_Y + 0.85 * math.sin(post_u * math.pi), post_u), -0.3)

                if f < 504 then
                    draw_dash_streaks(scene, lead_p + vec(0, 4.5, 0), lead_p, FIRE_MID, 8)
                end

                draw_fighter(scene, LEAD, {
                    pos = lead_p, yaw = 1.55,
                    pitch = mix(1.3, 0.85, crater), crouch = mix(0.2, 0.92, crater), airborne = (f < 504) and 1.0 or 0.0,
                    arm_r = vec(-0.2, -0.4, 0.8), arm_l = vec(-0.1, 0.4, -0.8),
                    is_lead = true, t = rt, blade_on = 0.9,
                    trail_dir = vec(-0.4, 1.0, 0.0),
                })
                draw_fighter(scene, SECOND, {
                    pos = sec_p, yaw = yaw_toward(sec_p, lead_p),
                    pitch = mix(1.0, 0.25, post_u), crouch = 0.65, airborne = (f < 504) and 1.0 or (post_u < 0.7 and 0.6 or 0.0),
                    arm_r = vec(mix(-2.4, 0.65, slam_u), 0.1, -0.2), arm_l = vec(-0.4, -0.3, -0.3),
                    is_lead = false, t = rt, blade_on = 1.0,
                    trail_dir = vec(0.3, 1.0, 0.0),
                })

                if f >= 504 then
                    local age = (f - 504) / 24
                    draw_clash_sparks(scene, vec(0, ARENA_Y + 0.85, 0), age, 26, 7.6, FIRE_CORE, FIRE_MID, 55)
                    draw_shock_ring(scene, vec(0, ARENA_Y + 0.18, 0), mix(0.6, 7.8, sat(age * 1.45)), mix(1.4, 9.6, sat(age * 1.45)), 0.22, ry(0), 28, ink(FIRE_CORE))
                    draw_shock_ring(scene, vec(0, ARENA_Y + 1.15, 0), mix(0.4, 5.2, sat(age * 1.8)), mix(1.0, 6.8, sat(age * 1.8)), 0.16, ry(0), 24, ink(CYAN_CORE))
                    -- Open semicircle of sleek rising impact energy pillars (never hides heroes!).
                    if age < 0.72 then
                        local p_h = mix(2.2, 8.5, sat(age * 2.4))
                        local p_r = mix(0.24, 0.06, age / 0.72)
                        for i = 0, 7 do
                            local a = math.pi * 0.5 + math.pi + ((i - 3.5) / 7.0) * 2.4
                            local dist = 3.2 + (i % 2) * 1.1
                            local px = math.cos(a) * dist
                            local pz = math.sin(a) * dist
                            scene:cylinder(vec(px, ARENA_Y + p_h * 0.5, pz), p_r, p_h, ink((i % 2 == 0) and FIRE_CORE or FIRE_MID), nil, 8)
                        end
                    end
                end

                local shake, sroll = impact_shake(rt, t_slam, 0.52, 0.65)
                local cam_pos = mix(vec(4.4, 9.4, 8.2), vec(3.2, 2.8, 8.6), ease_in_out(beat.u)) + shake
                local look = vec(0, mix(7.6, 1.25, slam_u), 0)
                scene:camera(cam_pos, look, mix(25, 24, crater), 0.08 + sroll)
            end,
        },

        -- SHOT 7 (540..623, 3.5s): Twin Ultimate Charge! Close-up Kuro -> Wide Valkyrie energy pillar.
        {
            name = "07-ultimate-charge-dash",
            frames = 84,
            stage = function(scene, beat)
                local at, rt = anime_time(beat.frame, beat.fps)
                local u = beat.u
                scene:sky(SKY_LOW, SKY_HIGH, SUN_DIR, 95)
                draw_backdrop(scene, rt, 0.75 + u * 0.5)
                draw_arena(scene, rt, 1.0)
                draw_embers(scene, rt, 1.0)

                local lead_p = vec(-4.4, ARENA_Y, 0.0)
                local sec_p  = vec( 4.4, ARENA_Y, 0.0)

                draw_fighter(scene, LEAD, {
                    pos = lead_p, yaw = yaw_toward(lead_p, sec_p),
                    pitch = mix(0.45, 0.35, u), crouch = 0.78, leg_stride = 0.9,
                    arm_r = vec(0.55, -0.5, 0.45), arm_l = vec(-0.85, 0.4, -0.2),
                    is_lead = true, t = rt, blade_on = 1.15,
                    trail_dir = vec(-1.0, 0.25, 0.1),
                })
                draw_fighter(scene, SECOND, {
                    pos = sec_p, yaw = yaw_toward(sec_p, lead_p),
                    pitch = -0.05, crouch = 0.35, leg_stride = 0.65,
                    arm_r = vec(-2.5, 0.0, 0.0), arm_l = vec(-2.2, -0.15, -0.1),
                    is_lead = false, t = rt, blade_on = 1.25,
                    trail_dir = vec(1.0, 0.28, -0.1),
                })

                -- Massive spiraling energy aura pillars around both fighters!
                draw_charge_aura(scene, lead_p, 1.15 + u * 0.45, 4.8 + u * 3.2, rt, CYAN_CORE, CYAN_MID)
                draw_charge_aura(scene, sec_p,  1.25 + u * 0.55, 5.4 + u * 3.8, rt + 1.0, FIRE_CORE, FIRE_MID)

                -- Ground shockwaves pulsing rhythmically outward.
                local pulse = (rt * 2.4) % 1.0
                draw_shock_ring(scene, lead_p + vec(0, 0.1, 0), mix(0.4, 3.6, pulse), mix(0.7, 4.2, pulse), 0.08, ry(0), 20, ink(CYAN_CORE))
                draw_shock_ring(scene, sec_p  + vec(0, 0.1, 0), mix(0.4, 4.0, pulse), mix(0.7, 4.6, pulse), 0.08, ry(0), 20, ink(FIRE_CORE))

                -- First half: intense push-in on Kuro (high enough to clear crater rim!); second half: wide of both pillars.
                if beat.local_frame < 42 then
                    local cu = beat.local_frame / 42
                    local cam = cam_handheld(mix(vec(-1.6, 2.05, 5.2), vec(-2.4, 1.85, 3.6), ease_in_out(cu)), rt, 0.035, 1.5)
                    scene:camera(cam, lead_p + vec(0.15, 1.15, 0), mix(36, 44, cu), -0.05)
                else
                    local wu = (beat.local_frame - 42) / 42
                    local cam = cam_handheld(mix(vec(1.2, 1.85, 11.0), vec(0.0, 2.15, 11.8), ease_in_out(wu)), rt, 0.035, 1.2)
                    scene:camera(cam, vec(0.0, 2.1, 0.0), 26, 0.04)
                end
            end,
        },

        -- SHOT 8 (624..719, 4.0s): Iconic anime ECLIPSE CROSS-SLASH climax & back-to-back finish! (hit-stop f=656..660)
        {
            name = "08-final-cross-eclipse",
            frames = 96,
            stage = function(scene, beat)
                local at, rt = anime_time(beat.frame, beat.fps)
                local f = beat.frame
                local t_cross = 656 / 24
                local dash_u = smoothstep(624 / 24, 668 / 24, at)
                local ease_d = ease_in_out(dash_u)

                scene:sky(SKY_LOW, SKY_HIGH, SUN_DIR, 100)
                draw_backdrop(scene, rt, (f >= 656 and f <= 676) and 1.65 or 0.35)
                draw_arena(scene, rt, 1.0)
                draw_embers(scene, rt, (f < 668) and 0.6 or 0.15)

                -- Fighters blitz PAST each other horizontally directly across the giant eclipse sun!
                local lx = mix(-4.8,  4.5, ease_d)
                local sx = mix( 4.8, -4.5, ease_d)
                local lead_p = vec(lx, ARENA_Y, 0.15)
                local sec_p  = vec(sx, ARENA_Y, -0.15)

                local still_u = smoothstep(668, 700, f)
                draw_fighter(scene, LEAD, {
                    pos = lead_p, yaw = math.pi * 0.5,
                    pitch = mix(0.85, 0.08, still_u), crouch = mix(0.8, 0.25, still_u),
                    leg_stride = mix(1.0, 0.35, still_u),
                    arm_r = vec(mix(-0.4, 0.9, still_u), -0.3, mix(0.7, 0.2, still_u)),
                    arm_l = vec(-0.2, 0.3, -0.3),
                    is_lead = true, t = rt, blade_on = 1.0,
                    trail_dir = vec(-1.0, 0.16, 0.08),
                })
                draw_fighter(scene, SECOND, {
                    pos = sec_p, yaw = -math.pi * 0.5,
                    pitch = mix(0.85, 0.12, still_u), crouch = mix(0.8, 0.30, still_u),
                    leg_stride = mix(1.0, 0.35, still_u),
                    arm_r = vec(mix(-0.6, 0.85, still_u), 0.3, mix(-0.7, -0.2, still_u)),
                    arm_l = vec(-0.2, -0.3, -0.3),
                    is_lead = false, t = rt, blade_on = 1.0,
                    trail_dir = vec(1.0, 0.16, -0.08),
                })

                -- Blinding Twin Dash Trails + Iconic Giant X-SLASH across the eclipse!
                if f >= 630 and f <= 696 then
                    local fade = 1.0 - smoothstep(668, 696, f)
                    local w = 0.28 + fade * 0.72
                    draw_slash_arc(scene, vec(0, ARENA_Y + 1.55, 0.08), rx(math.pi * 0.5) * rz(0.42), 7.8, w * 1.1, -1.35, 1.35, 22, CYAN_CORE, CYAN_MID)
                    draw_slash_arc(scene, vec(0, ARENA_Y + 1.55, -0.08), rx(math.pi * 0.5) * rz(-0.42), 7.8, w * 1.1, 1.79, 4.49, 22, FIRE_CORE, FIRE_MID)
                end

                if f >= 656 then
                    local age = (f - 656) / 24
                    draw_clash_sparks(scene, vec(0, ARENA_Y + 1.55, 0), age, 32, 9.2, 0xffffff, CYAN_CORE, 88)
                    draw_shock_ring(scene, vec(0, ARENA_Y + 1.55, 0), mix(0.8, 9.2, sat(age * 1.4)), mix(1.8, 11.4, sat(age * 1.4)), 0.22, rx(math.pi * 0.5), 32, ink(0xffffff))
                    draw_shock_ring(scene, vec(0, ARENA_Y + 0.18, 0), mix(0.8, 8.8, sat(age * 1.2)), mix(1.5, 10.6, sat(age * 1.2)), 0.14, ry(0), 32, ink(FIRE_CORE))
                end

                local shake, sroll = impact_shake(rt, t_cross, 0.45, 0.65)
                local pull = smoothstep(668, 720, f)
                local cam = mix(vec(0.0, 1.95, 11.4), vec(0.0, 3.1, 14.4), pull) + shake
                scene:camera(cam, vec(0, mix(2.1, 2.7, pull), -2.0), mix(24, 28, pull), sroll)
            end,
        },
    },
}
