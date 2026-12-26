-- New Year's Eve Square Previs — Smooth Continuous One-Take (30.00s @ 24 fps, 720 frames).
-- Unbroken Catmull-Rom Steadicam/drone choreography with continuous character blocking,
-- live clock countdown, midnight star ignition, and fireworks finale.
-- Pure & stateless in `beat`. Units: metres, Y up, right-handed.

local TAU = math.pi * 2

-- Palette (winter twilight + warm tungsten gold + festive jewel accents).
local SNOW_GROUND = 0xc5d3e6
local PLAZA_STONE = 0x5c6b82
local PLAZA_RIM   = 0x7e8ea3
local SNOW_ROOF   = 0xdce6f2
local WALL_CREAM  = 0x8f8378
local WALL_SLATE  = 0x5b6578
local WALL_BRICK  = 0x7d5852
local TIMBER_DARK = 0x3a2d28
local WINDOW_WARM = 0xffcf78
local WINDOW_GOLD = 0xffe4a8
local LAMP_IRON   = 0x262f3d
local LAMP_GLOW   = 0xffd27a

local PINE_DARK   = 0x194238
local PINE_MID    = 0x235948
local PINE_LIGHT  = 0x2d6d55
local GOLD        = 0xffc84a
local GOLD_BRIGHT = 0xffe99a
local CRIMSON     = 0xd9383a
local RUBY        = 0xf0524f
local TEAL        = 0x29c2be
local SAPPHIRE    = 0x4b8cf5
local VIOLET      = 0xb46bf5
local CREAM       = 0xfff3d9

local SKY_LOW     = 0x384d78
local SKY_HIGH    = 0x111d3a
local SUN_DIR     = vec(0.55, 0.42, 0.68)

local function snoise(seed)
    return noise(seed) * 2.0 - 1.0
end

-- Piecewise Catmull-Rom spline evaluator over sorted `{ t, v }` keyframes.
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

-- Smoothly push camera outward horizontally if it ever approaches the hero tree cone below y=10.5.
local function enforce_tree_clearance(pos, min_r)
    if pos.y < 10.5 then
        local r = math.sqrt(pos.x * pos.x + pos.z * pos.z)
        if r < min_r then
            if r < 0.001 then
                return vec(0, pos.y, min_r)
            end
            local s = min_r / r
            return vec(pos.x * s, pos.y, pos.z * s)
        end
    end
    return pos
end

-- 5-point star built from two radial fan pyramids.
local function draw_star(scene, center, outer_r, inner_r, depth, color, rot_y)
    local f = frame(center, ry(rot_y or 0))
    local n = 10
    for _, side in ipairs({ -1, 1 }) do
        local apex = f:pt(vec(0, 0, side * depth))
        for i = 0, n - 1 do
            local a0 = TAU * i / n + math.pi * 0.5
            local a1 = TAU * (i + 1) / n + math.pi * 0.5
            local r0 = (i % 2 == 0) and outer_r or inner_r
            local r1 = ((i + 1) % 2 == 0) and outer_r or inner_r
            local p0 = f:pt(vec(math.cos(a0) * r0, math.sin(a0) * r0, 0))
            local p1 = f:pt(vec(math.cos(a1) * r1, math.sin(a1) * r1, 0))
            if side > 0 then
                scene:tri(apex, p0, p1, color)
            else
                scene:tri(apex, p1, p0, color)
            end
        end
    end
end

-- Distant mountain silhouettes, winter moon, and twinkling stars (BACKDROP).
local function draw_backdrop(scene, time)
    scene:group(BACKDROP)

    local moon = vec(-22, 24, -68)
    for i = 0, 23 do
        local a0 = TAU * i / 24
        local a1 = TAU * (i + 1) / 24
        local p0 = moon + vec(math.cos(a0) * 3.1, math.sin(a0) * 3.1, 0)
        local p1 = moon + vec(math.cos(a1) * 3.1, math.sin(a1) * 3.1, 0)
        scene:tri(moon, p0, p1, ink(0xfff4d4))
    end

    for i = 1, 32 do
        local sx = snoise(i * 19 + 3) * 58
        local sy = 14 + noise(i * 31 + 7) * 26
        local sz = -64 - noise(i * 43 + 11) * 14
        local twinkle = 0.08 + 0.05 * math.sin(time * 2.2 + i * 1.7)
        scene:ball(vec(sx, sy, sz), twinkle, ink(0xeef4ff), 4)
    end

    for i = 0, 11 do
        local x = -72 + i * 13
        local h = 11 + (i % 4) * 4.5 + noise(i * 29 + 5) * 4
        local z = -54 - (i % 2) * 8
        scene:tri(vec(x - 16, -2, z), vec(x + 16, -2, z), vec(x, h, z), ink(0x1f2f4f))
        scene:tri(vec(x, -2, z + 0.05), vec(x + 16, -2, z + 0.05), vec(x, h, z + 0.05), ink(0x17243d))
        local cap_y = h * 0.72
        local cap_w = 16 * 0.28
        scene:tri(vec(x - cap_w, cap_y, z + 0.1), vec(x + cap_w, cap_y, z + 0.1), vec(x, h, z + 0.1), ink(0x526a8f))
    end
end

-- Ground snow plane and central circular stone plaza (GROUND).
local function draw_ground(scene)
    scene:group(GROUND)
    scene:ground(90, SNOW_GROUND, 0)
    scene:cylinder(vec(0, 0.025, 0), 10.6, 0.05, PLAZA_RIM, nil, 32)
    scene:cylinder(vec(0, 0.04, 0), 9.9, 0.04, PLAZA_STONE, nil, 32)
    scene:cylinder(vec(0, 0.055, 0), 3.6, 0.03, PLAZA_RIM, nil, 24)
    scene:cylinder(vec(0, 0.065, 0), 3.1, 0.02, 0x4b586c, nil, 24)

    scene:box(vec(0, 0.028, 12.0), vec(3.2, 0.05, 11.0), PLAZA_STONE)
    scene:box(vec(0, 0.028, -11.5), vec(3.6, 0.05, 8.0), PLAZA_STONE)
    scene:box(vec(-12.5, 0.028, 0), vec(9.0, 0.05, 3.0), PLAZA_STONE)
    scene:box(vec(12.5, 0.028, 0), vec(9.0, 0.05, 3.0), PLAZA_STONE)
end

-- Snow-topped cottage with warm lit windows & chimney (SET).
local function draw_cottage(scene, pos, yaw, w, h, d, wall_col)
    scene:group(SET)
    local f = frame(pos, ry(yaw))
    scene:box(f, vec(0, h * 0.5, 0), vec(w, h, d), wall_col)
    scene:box(f, vec(0, 0.25, 0), vec(w + 0.14, 0.5, d + 0.14), TIMBER_DARK)

    local roof_h = 1.65
    local overhang = 0.45
    local half_d = d * 0.5 + overhang
    local slope_len = math.sqrt(half_d * half_d + roof_h * roof_h)
    local slope_ang = math.atan2(roof_h, half_d)
    for _, side in ipairs({ -1, 1 }) do
        local roof_y = h + roof_h * 0.46
        local roof_z = side * half_d * 0.48
        scene:box(f, vec(0, roof_y, roof_z), vec(w + 0.7, 0.28, slope_len), SNOW_ROOF, rx(side * slope_ang))
    end
    for _, sx in ipairs({ -1, 1 }) do
        local gx = sx * (w * 0.5 - 0.1)
        scene:tri(
            f:pt(vec(gx, h, -d * 0.5)),
            f:pt(vec(gx, h, d * 0.5)),
            f:pt(vec(gx, h + roof_h, 0)),
            wall_col
        )
    end
    scene:box(f, vec(w * 0.26, h + roof_h + 0.35, -d * 0.18), vec(0.65, 1.3, 0.65), WALL_BRICK)
    scene:box(f, vec(w * 0.26, h + roof_h + 1.02, -d * 0.18), vec(0.82, 0.18, 0.82), SNOW_ROOF)

    local cols = (w >= 6.0) and 3 or 2
    for c = 1, cols do
        local wx = (c - (cols + 1) * 0.5) * 1.9
        scene:box(f, vec(wx, h * 0.58, d * 0.5 + 0.04), vec(0.92, 1.15, 0.08), ink(WINDOW_WARM))
        scene:box(f, vec(wx, h * 0.58, d * 0.5 + 0.09), vec(0.94, 0.07, 0.04), TIMBER_DARK)
        scene:box(f, vec(wx, h * 0.58, d * 0.5 + 0.09), vec(0.07, 1.18, 0.04), TIMBER_DARK)
        scene:box(f, vec(wx, h * 0.58 - 0.60, d * 0.5 + 0.12), vec(1.05, 0.12, 0.18), SNOW_ROOF)
    end
    scene:box(f, vec(0, 1.05, d * 0.5 + 0.04), vec(0.95, 2.1, 0.10), TIMBER_DARK)
end

local function draw_lamp(scene, pos, glow_boost)
    scene:group(SET)
    scene:cylinder(pos + vec(0, 0.25, 0), 0.18, 0.5, LAMP_IRON, nil, 8)
    scene:cylinder(pos + vec(0, 2.05, 0), 0.075, 3.6, LAMP_IRON, nil, 8)
    scene:box(pos + vec(0, 3.85, 0), vec(0.32, 0.12, 0.32), LAMP_IRON)
    scene:group(PROP)
    local r = 0.26 * (glow_boost or 1.0)
    scene:ball(pos + vec(0, 4.12, 0), r, ink(LAMP_GLOW), 10)
    scene:cone(pos + vec(0, 4.46, 0), 0.32, 0.28, LAMP_IRON, nil, 8)
end

local function draw_clock_tower(scene, pos, clock_u, glow_pulse)
    scene:group(SET)
    local f = frame(pos, ry(0))
    scene:box(f, vec(0, 3.0, 0), vec(6.4, 6.0, 5.2), WALL_SLATE)
    scene:box(f, vec(0, 0.35, 0), vec(6.8, 0.7, 5.6), TIMBER_DARK)
    scene:box(f, vec(0, 1.5, 2.62), vec(1.8, 3.0, 0.12), TIMBER_DARK)
    scene:box(f, vec(0, 8.6, 0), vec(4.6, 5.6, 4.2), WALL_CREAM)
    scene:box(f, vec(0, 11.4, 0), vec(5.0, 0.45, 4.6), SNOW_ROOF)
    scene:cone(f:pt(vec(0, 14.3, 0)), 3.25, 5.4, 0x2a3548, nil, 4)
    scene:cylinder(f:pt(vec(0, 11.65, 0)), 2.9, 0.22, SNOW_ROOF, nil, 8)
    scene:cylinder(f:pt(vec(0, 17.5, 0)), 0.08, 1.6, GOLD, nil, 6)
    scene:ball(f:pt(vec(0, 18.35, 0)), 0.22, ink(GOLD_BRIGHT), 8)

    local dial_center = f:pt(vec(0, 9.0, 2.15))
    local dial_r = 1.68
    scene:cylinder(dial_center, dial_r + 0.2, 0.14, TIMBER_DARK, rx(math.pi * 0.5), 24)
    scene:cylinder(dial_center + vec(0, 0, 0.06), dial_r, 0.08, ink(WINDOW_GOLD), rx(math.pi * 0.5), 24)
    for i = 0, 11 do
        local a = TAU * i / 12
        local tx = math.sin(a) * (dial_r * 0.80)
        local ty = math.cos(a) * (dial_r * 0.80)
        local tick_h = (i % 3 == 0) and 0.26 or 0.15
        scene:box(f, vec(tx, 9.0 + ty, 2.28), vec(0.08, tick_h, 0.05), TIMBER_DARK, rz(-a))
    end

    local hour_ang = mix(-0.18, 0.0, sat(clock_u))
    local min_ang  = mix(-0.55, 0.0, sat(clock_u))
    local h_tip = vec(math.sin(hour_ang) * 0.82, 9.0 + math.cos(hour_ang) * 0.82, 2.33)
    local m_tip = vec(math.sin(min_ang) * 1.32,  9.0 + math.cos(min_ang) * 1.32,  2.36)
    scene:beam(f, vec(0, 9.0, 2.33), h_tip, 0.09, 0.06, 0x161d29, 6)
    scene:beam(f, vec(0, 9.0, 2.36), m_tip, 0.06, 0.035, CRIMSON, 6)
    scene:ball(dial_center + vec(0, 0, 0.21), 0.11, 0x161d29, 8)
    for _, sx in ipairs({ -2.0, 2.0 }) do
        scene:box(f, vec(sx, 3.6, 2.63), vec(0.95, 1.5, 0.08), ink(WINDOW_WARM))
    end
end

local function draw_hero_tree(scene, base_pos, time, star_ignition)
    scene:group(PROP)
    local f = frame(base_pos, ry(0))
    scene:cylinder(f:pt(vec(0, 0.7, 0)), 0.44, 1.4, TIMBER_DARK, nil, 10)
    scene:cylinder(f:pt(vec(0, 0.18, 0)), 1.35, 0.36, 0x4c372e, nil, 14)

    local tiers = {
        { y = 2.1, r = 3.05, h = 2.4, col = PINE_DARK },
        { y = 3.55, r = 2.52, h = 2.25, col = PINE_MID },
        { y = 4.95, r = 1.98, h = 2.05, col = PINE_DARK },
        { y = 6.25, r = 1.44, h = 1.85, col = PINE_MID },
        { y = 7.45, r = 0.92, h = 1.75, col = PINE_LIGHT },
    }
    for i, t in ipairs(tiers) do
        local tier_rot = ry(i * 0.42)
        scene:cone(f:pt(vec(0, t.y, 0)), t.r, t.h, t.col, tier_rot, 14)
        -- Offset snow rim cleanly below cone bottom (5 cm gap) and align rotation to prevent Z-fighting.
        scene:cylinder(f:pt(vec(0, t.y - t.h * 0.5 - 0.005, 0)), t.r * 1.02, 0.09, SNOW_ROOF, tier_rot, 14)
    end

    local light_colors = { GOLD_BRIGHT, 0xffd27a, RUBY, 0x8beeff }
    for i = 0, 55 do
        local u = i / 55
        local y = mix(1.25, 7.65, u)
        local r = mix(2.98, 0.46, u)
        local a = u * TAU * 4.5 + 0.3
        local pulse = 0.085 + 0.025 * math.sin(time * 4.2 + i * 0.9)
        local c = light_colors[(i % #light_colors) + 1]
        scene:ball(f:pt(vec(math.cos(a) * r, y, math.sin(a) * r)), pulse, ink(c), 6)
    end

    local bauble_colors = { CRIMSON, GOLD, TEAL, SAPPHIRE, VIOLET }
    for i = 1, 22 do
        local u = noise(i * 17 + 9) * 0.78 + 0.06
        local y = mix(1.4, 7.1, u)
        local r = mix(2.85, 0.72, u)
        local a = i * 2.39996
        local col = bauble_colors[(i % #bauble_colors) + 1]
        scene:ball(f:pt(vec(math.cos(a) * r, y, math.sin(a) * r)), 0.17, col, 8)
    end

    local ig = sat(star_ignition or 0)
    local star_scale = mix(0.95, 1.40, ig)
    local star_spin = time * (0.45 + ig * 1.4)
    local star_col = (ig > 0.25) and ink(GOLD_BRIGHT) or ink(GOLD)
    draw_star(scene, f:pt(vec(0, 8.75, 0)), 0.72 * star_scale, 0.30 * star_scale, 0.18 * star_scale, star_col, star_spin)
    if ig > 0.05 then
        local ray_r = mix(0.6, 2.05, ig)
        for i = 0, 7 do
            local a = TAU * i / 8 + time * 0.35
            scene:beam(f, vec(0, 8.75, 0), vec(math.cos(a) * ray_r, 8.75 + math.sin(a) * ray_r, 0), 0.055 * ig, 0.015, ink(GOLD_BRIGHT), 5)
        end
    end

    local gifts = {
        { p = vec(-1.55, 0.32, 1.35), s = vec(0.76, 0.64, 0.72), c = CRIMSON, rib = GOLD, yaw = 0.28 },
        { p = vec(-0.65, 0.25, 1.78), s = vec(0.62, 0.50, 0.60), c = TEAL,    rib = CREAM, yaw = -0.35 },
        { p = vec( 0.85, 0.36, 1.60), s = vec(0.84, 0.72, 0.68), c = GOLD,    rib = CRIMSON, yaw = 0.18 },
        { p = vec( 1.75, 0.26, 0.92), s = vec(0.64, 0.52, 0.64), c = SAPPHIRE,rib = GOLD, yaw = -0.52 },
        { p = vec(-1.82, 0.24, -0.82), s = vec(0.68, 0.48, 0.62), c = VIOLET, rib = CREAM, yaw = 0.40 },
        { p = vec( 1.48, 0.30, -1.25), s = vec(0.74, 0.60, 0.68), c = RUBY,   rib = GOLD, yaw = -0.22 },
        { p = vec(-0.20, 0.28, -1.78), s = vec(0.70, 0.56, 0.66), c = TEAL,   rib = GOLD, yaw = 0.12 },
    }
    for _, g in ipairs(gifts) do
        local gf = frame(f:pt(g.p), ry(g.yaw))
        scene:box(gf, vec(0, 0, 0), g.s, g.c)
        scene:box(gf, vec(0, 0, 0), vec(g.s.x + 0.04, g.s.y + 0.04, 0.11), g.rib)
        scene:box(gf, vec(0, 0, 0), vec(0.11, g.s.y + 0.04, g.s.z + 0.04), g.rib)
    end
end

local function draw_square(scene, time, clock_u, star_ignition)
    draw_backdrop(scene, time)
    draw_ground(scene)

    scene:group(SET)
    local pines = {
        { x = -14.5, z = -12.5, s = 1.15 },
        { x = -17.5, z =  -8.0, s = 0.92 },
        { x =  14.8, z = -12.0, s = 1.10 },
        { x =  17.2, z =  -7.5, s = 0.88 },
        { x = -15.5, z =  11.5, s = 1.00 },
        { x =  15.2, z =  11.0, s = 1.05 },
    }
    for _, p in ipairs(pines) do
        scene:cylinder(vec(p.x, 0.6 * p.s, p.z), 0.22 * p.s, 1.2 * p.s, TIMBER_DARK, nil, 6)
        scene:cone(vec(p.x, 2.2 * p.s, p.z), 1.45 * p.s, 3.0 * p.s, PINE_DARK, nil, 8)
        scene:cone(vec(p.x, 3.7 * p.s, p.z), 1.05 * p.s, 2.4 * p.s, PINE_MID, nil, 8)
    end

    draw_cottage(scene, vec(-15.5, 0, -2.5),  math.pi * 0.5, 7.2, 4.6, 5.2, WALL_CREAM)
    draw_cottage(scene, vec(-15.2, 0,  6.2),  math.pi * 0.42, 6.2, 4.2, 4.8, WALL_BRICK)
    draw_cottage(scene, vec( 15.5, 0, -2.2), -math.pi * 0.5, 7.0, 4.5, 5.0, WALL_SLATE)
    draw_cottage(scene, vec( 15.0, 0,  6.4), -math.pi * 0.44, 6.4, 4.3, 4.8, WALL_CREAM)

    draw_clock_tower(scene, vec(0, 0, -17.5), clock_u, star_ignition)

    local lamp_angles = { 0.45, 1.22, 1.92, 2.68, 3.70, 4.71, 5.75 }
    for _, a in ipairs(lamp_angles) do
        draw_lamp(scene, vec(math.cos(a) * 9.5, 0, math.sin(a) * 9.5), 1.0 + 0.08 * math.sin(time * 3 + a * 2))
    end

    draw_hero_tree(scene, vec(0, 0.06, 0), time, star_ignition)
end

local function draw_person(scene, group_id, pos, yaw, opts)
    scene:group(group_id)
    local o = opts or {}
    local h = o.height or 1.78
    local coat = o.coat or CRIMSON
    local scarf = o.scarf or CREAM
    local hat = o.hat or TIMBER_DARK
    local stride = o.stride or 0
    local stride_amp = o.stride_amp or 0
    local cheer = o.cheer or 0
    local sparkler = o.sparkler or false
    local carry_gift = o.carry_gift or false
    local time = o.time or 0

    local bob = math.abs(math.sin(stride)) * 0.045 * stride_amp
    local f = frame(pos + vec(0, bob, 0), ry(yaw))

    local swing = math.sin(stride) * 0.42 * stride_amp
    for _, side in ipairs({ -1, 1 }) do
        local hip = f:at(vec(side * 0.11, h * 0.44, 0), rx(swing * side))
        scene:beam(hip, vec(0, 0, 0), vec(0, -h * 0.44, 0), 0.085, 0.065, 0x222938, 8)
    end
    scene:cylinder(f:pt(vec(0, h * 0.46, 0)), 0.25, h * 0.30, coat, nil, 10)
    scene:box(f, vec(0, h * 0.64, 0), vec(0.38, h * 0.28, 0.26), coat)
    scene:cylinder(f:pt(vec(0, h * 0.79, 0)), 0.17, 0.09, scarf, nil, 10)
    scene:ball(f:pt(vec(0, h * 0.90, 0)), 0.145, 0xf2c9a6, 10)
    scene:ball(f:pt(vec(0, h * 0.94, -0.01)), vec(0.155, 0.11, 0.155), hat, 10)
    scene:ball(f:pt(vec(0, h * 1.03, -0.02)), 0.048, CREAM, 6)

    for _, side in ipairs({ -1, 1 }) do
        local arm_pitch = mix(-swing * side * 0.65, -2.55 + math.sin(time * 7 + side) * 0.22, sat(cheer))
        local shoulder = f:at(vec(side * 0.23, h * 0.74, 0), rx(arm_pitch) * rz(-side * mix(0.06, 0.28, sat(cheer))))
        scene:beam(shoulder, vec(0, 0, 0), vec(0, -0.50, 0), 0.06, 0.048, coat, 8)
        scene:ball(shoulder:pt(vec(0, -0.52, 0)), 0.055, scarf, 6)

        if sparkler and side == 1 then
            local hand = shoulder:pt(vec(0, -0.52, 0))
            local tip = hand + vec(0.08, 0.32, 0.12)
            scene:beam(frame(vec(0, 0, 0)), hand, tip, 0.012, 0.008, 0x9da7b5, 4)
            scene:group(FX)
            local sr = 0.09 + 0.04 * math.sin(time * 28.0)
            scene:ball(tip, sr, ink(GOLD_BRIGHT), 6)
            scene:group(group_id)
        end
    end

    if carry_gift then
        scene:group(PROP)
        local gf = f:at(vec(0, h * 0.57, 0.36))
        scene:box(gf, vec(0, 0, 0), vec(0.42, 0.32, 0.36), CRIMSON)
        scene:box(gf, vec(0, 0, 0), vec(0.45, 0.35, 0.07), GOLD)
        scene:box(gf, vec(0, 0, 0), vec(0.07, 0.35, 0.39), GOLD)
        scene:group(group_id)
    end
end

local function draw_crowd(scene, time, cheer, sparklers)
    local folks = {
        { p = vec(-4.6, 0.05, 4.0), y =  2.35, c = 0x3b63a8, s = CREAM,  h = 1.76, sc = 0.9 },
        { p = vec(-5.4, 0.05, 2.2), y =  1.95, c = 0x6f4a8e, s = GOLD,   h = 1.82, sc = 1.3 },
        { p = vec( 4.5, 0.05, 3.8), y = -2.28, c = 0x2f7d6e, s = CREAM,  h = 1.74, sc = 2.1 },
        { p = vec( 5.5, 0.05, 1.8), y = -1.90, c = 0xb85b37, s = GOLD,   h = 1.84, sc = 0.4 },
        { p = vec(-3.8, 0.05, -3.9),y =  0.72, c = 0x457099, s = RUBY,   h = 1.72, sc = 1.8 },
        { p = vec( 3.9, 0.05, -3.6),y = -0.78, c = 0x8f3e59, s = CREAM,  h = 1.80, sc = 2.6 },
        { p = vec( 3.2, 0.05, 4.9), y = -2.55, c = 0x3e6980, s = GOLD,   h = 1.64, sc = 0.7 },
    }
    for i, folk in ipairs(folks) do
        local sway = math.sin(time * 1.4 + i * 1.7) * 0.08
        local c_amt = sat(cheer * (0.85 + 0.15 * math.sin(time * 5 + i)))
        draw_person(scene, CROWD, folk.p + vec(sway, 0, 0), folk.y + sway * 0.4, {
            height = folk.h,
            coat = folk.c,
            scarf = folk.s,
            cheer = c_amt,
            sparkler = sparklers and (i % 2 == 1),
            time = time + folk.sc,
        })
    end
end

local function draw_snow(scene, time, count, area)
    scene:group(FX)
    local n = count or 72
    local r = area or 17.0
    for i = 1, n do
        local seed = i * 37 + 13
        local fall_speed = 0.85 + noise(seed + 1) * 0.75
        local y_raw = (noise(seed + 2) * 14.0 - time * fall_speed) % 14.0
        local x0 = snoise(seed + 3) * r
        local z0 = snoise(seed + 4) * r
        local drift_x = math.sin(time * 0.7 + i) * 0.65
        local drift_z = math.cos(time * 0.55 + i * 1.3) * 0.55
        local sz = 0.045 + noise(seed + 5) * 0.035
        scene:ball(vec(x0 + drift_x, y_raw + 0.25, z0 + drift_z), sz, ink(0xf4f8ff), 4)
    end
end

local function draw_firework(scene, origin, age, color, scale)
    if age < 0 or age > 3.0 then
        return
    end
    scene:group(FX)
    local s = scale or 1.0
    if age < 0.35 then
        local u = age / 0.35
        local p = origin + vec(0, mix(-10, 0, u), 0)
        scene:ball(p, 0.16 * s, ink(GOLD_BRIGHT), 6)
        return
    end
    local t = (age - 0.35) / 2.65
    local radius = (1.0 - (1.0 - t) * (1.0 - t)) * 6.2 * s
    local droop = t * t * 2.2 * s
    local particle_r = mix(0.24, 0.07, t) * s

    for i = 0, 15 do
        local a = TAU * i / 16
        local elev = math.sin(i * 1.9) * 0.42
        local dir = vec(math.cos(a) * math.cos(elev), math.sin(elev), math.sin(a) * 0.55)
        local p = origin + dir * radius + vec(0, -droop, 0)
        local tail = origin + dir * (radius * 0.76) + vec(0, -droop * 0.65, 0)
        scene:beam(frame(vec(0, 0, 0)), tail, p, particle_r * 0.35, particle_r * 0.85, ink(color), 4)
        scene:ball(p, particle_r, ink(color), 5)
    end
    for i = 0, 7 do
        local a = TAU * i / 8 + 0.2
        local dir = vec(math.cos(a), math.sin(a) * 0.85, 0.15 * math.sin(a * 2))
        local p = origin + dir * (radius * 0.48) + vec(0, -droop * 0.5, 0)
        scene:ball(p, particle_r * 0.85, ink(GOLD_BRIGHT), 5)
    end
end

local function draw_fireworks_show(scene, show_time)
    if show_time <= 0 then
        return
    end
    local bursts = {
        { t0 = 0.0, p = vec(-4.5, 16.5, -22), c = GOLD_BRIGHT, s = 1.15 },
        { t0 = 0.9, p = vec( 6.8, 18.2, -24), c = RUBY,        s = 1.25 },
        { t0 = 1.8, p = vec( 0.5, 20.5, -26), c = TEAL,        s = 1.35 },
        { t0 = 2.7, p = vec(-9.2, 15.8, -21), c = VIOLET,      s = 1.10 },
        { t0 = 3.5, p = vec( 9.5, 17.5, -22), c = GOLD,        s = 1.20 },
        { t0 = 4.4, p = vec(-2.5, 21.0, -25), c = RUBY,        s = 1.35 },
        { t0 = 5.2, p = vec( 5.2, 16.0, -20), c = SAPPHIRE,    s = 1.15 },
        { t0 = 6.2, p = vec(-6.8, 19.5, -24), c = GOLD_BRIGHT, s = 1.30 },
        { t0 = 7.0, p = vec( 1.2, 19.0, -23), c = VIOLET,      s = 1.28 },
        { t0 = 7.9, p = vec( 8.2, 18.0, -22), c = TEAL,        s = 1.18 },
        { t0 = 8.8, p = vec(-1.2, 20.0, -24), c = GOLD_BRIGHT, s = 1.40 },
    }
    for _, b in ipairs(bursts) do
        draw_firework(scene, b.p, show_time - b.t0, b.c, b.s)
    end
end

-- Master smooth camera spline across the entire 30.0s film (continuous outer arc, zero hard cuts or clamp jumps).
local CAM_POS_KEYS = {
    { t =  0.0, v = vec(-10.5,  6.2, 21.0) },
    { t =  3.6, v = vec( -6.4,  2.8, 12.8) },
    { t =  7.0, v = vec( -3.8,  1.9,  8.2) },
    { t =  9.8, v = vec(  1.6,  1.5,  6.8) },
    { t = 12.6, v = vec(  6.8,  3.8,  3.6) },
    { t = 14.8, v = vec(  5.8,  6.6, -4.0) },
    { t = 16.8, v = vec(  8.4,  5.2,  4.2) },
    { t = 19.0, v = vec(  4.8,  3.2, 12.0) },
    { t = 22.0, v = vec( -1.6,  3.4, 14.2) },
    { t = 25.5, v = vec( -8.2,  5.6, 17.6) },
    { t = 30.0, v = vec(-10.2, 10.4, 24.8) },
}

local CAM_LOOK_KEYS = {
    { t =  0.0, v = vec( 0.0, 3.6,  -2.2) },
    { t =  3.6, v = vec(-2.8, 1.8,   4.6) },
    { t =  7.0, v = vec(-1.5, 1.25,  2.6) },
    { t =  9.8, v = vec(-0.2, 1.05,  1.1) },
    { t = 12.6, v = vec( 0.0, 5.2,  -7.5) },
    { t = 14.8, v = vec( 0.0, 8.8, -15.4) },
    { t = 16.8, v = vec( 0.0, 5.2,  -2.0) },
    { t = 19.0, v = vec( 0.0, 7.0,  -4.0) },
    { t = 22.0, v = vec( 0.0, 8.6,  -8.0) },
    { t = 25.5, v = vec( 0.0, 7.6,  -6.5) },
    { t = 30.0, v = vec( 0.0, 4.6,  -3.5) },
}

local CAM_LENS_KEYS = {
    { t =  0.0, v = 28 },
    { t =  7.0, v = 38 },
    { t =  9.8, v = 40 },
    { t = 14.8, v = 36 },
    { t = 16.8, v = 32 },
    { t = 19.0, v = 28 },
    { t = 22.0, v = 26 },
    { t = 30.0, v = 28 },
}

local CAM_ROLL_KEYS = {
    { t =  0.0, v =  0.000 },
    { t =  7.0, v =  0.012 },
    { t = 12.6, v = -0.020 },
    { t = 14.8, v =  0.000 },
    { t = 16.8, v =  0.018 },
    { t = 19.0, v =  0.010 },
    { t = 22.0, v = -0.016 },
    { t = 25.5, v = -0.012 },
    { t = 30.0, v =  0.000 },
}

return {
    fps = 24,
    shots = {
        {
            name = "new-year-continuous",
            frames = 720,
            stage = function(scene, beat)
                local t = beat.time
                scene:sky(SKY_LOW, SKY_HIGH, SUN_DIR, 105)

                -- Clock hands continuously tick up to 12:00 at t = 17.5s.
                local clock_u = smoothstep(0.0, 17.5, t)

                -- Topper star ignites cleanly at midnight (t = 17.5s) with damped spring bloom.
                local star_ig = (t < 17.5) and 0.0 or ease_spring(clamp((t - 17.5) / 1.4, 0, 1), 160, 14)

                -- Crowd & heroes smoothly raise sparklers & celebrate around midnight.
                local sparklers = (t >= 13.8)
                local cheer_in  = smoothstep(16.2, 18.4, t)
                local cheer_out = 1.0 - 0.6 * smoothstep(26.5, 30.0, t)
                local cheer     = cheer_in * cheer_out

                draw_square(scene, t, clock_u, star_ig)
                draw_crowd(scene, t, cheer, sparklers)

                -- Continuous living hero choreography (zero teleportation!):
                -- t = 0..8.4s: walk smoothly from south plaza toward the tree holding a gift
                -- t = 8.4..10.2s: slow to a stop and set gift down
                -- t = 10.2..30.0s: stand together watching the clock, lighting sparklers, cheering
                local walk_u = smoothstep(0.8, 8.4, t)
                local lead_pos   = mix(vec(-5.2, 0.05, 7.6), vec(-1.25, 0.06, 3.6), walk_u)
                local second_pos = mix(vec(-4.3, 0.05, 8.1), vec(-0.25, 0.06, 3.9), walk_u)
                local walk_amp = smoothstep(0.4, 1.4, t) * (1.0 - smoothstep(7.2, 8.6, t))
                local lead_yaw   = mix(2.55, 3.00, smoothstep(7.5, 11.0, t))
                local second_yaw = mix(2.55, 2.90, smoothstep(7.5, 11.0, t))

                draw_person(scene, LEAD, lead_pos, lead_yaw, {
                    coat = CRIMSON,
                    scarf = CREAM,
                    hat = TIMBER_DARK,
                    stride = t * 5.2,
                    stride_amp = walk_amp,
                    carry_gift = (t < 8.8),
                    sparkler = sparklers,
                    cheer = cheer,
                    time = t,
                })
                draw_person(scene, SECOND, second_pos, second_yaw, {
                    coat = TEAL,
                    scarf = GOLD,
                    hat = 0x243447,
                    stride = t * 5.0 + 0.5,
                    stride_amp = walk_amp,
                    sparkler = sparklers,
                    cheer = cheer,
                    time = t + 0.7,
                })

                -- Midnight fireworks start right as the star ignites!
                draw_fireworks_show(scene, t - 17.65)
                draw_snow(scene, t, 76, 17.5)

                -- Fluid unbroken Steadicam/drone camera path with subtle organic float.
                local raw_cam = sample_track(CAM_POS_KEYS, t)
                local safe_cam = enforce_tree_clearance(raw_cam, 6.2)
                local cam = cam_handheld(safe_cam, t, 0.035, 0.9)
                local look = sample_track(CAM_LOOK_KEYS, t)
                local lens = sample_track(CAM_LENS_KEYS, t)
                local roll = sample_track(CAM_ROLL_KEYS, t)
                scene:camera(cam, look, lens, roll)
            end,
        },
    },
}
