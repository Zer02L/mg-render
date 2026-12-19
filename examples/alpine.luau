-- Procedural alpine racer flyby (5.0s @ 24 fps, 120 frames).
-- Inspired by cpp-motion-guide's `alpine` showcase, written cleanly in Luau.

local TAU = math.pi * 2
local ORANGE = 0xff511b
local CREAM = 0xfff3cc
local NAVY = 0x1a2840

local function shell(scene, f, a, b, color)
    local function pt(q, u)
        return f(vec(q.x, q.y + q.h * math.cos(u), q.w * math.sin(u)))
    end
    local segs = 12
    for i = 0, segs - 1 do
        local u = TAU * i / segs
        local v = TAU * (i + 1) / segs
        scene:quad(pt(a, u), pt(a, v), pt(b, v), pt(b, u), color)
    end
end

local function draw_racer(scene, f, phase)
    scene:group(LEAD)
    local body = {
        { x = -3.72, y = 0.16, h = 0.055, w = 0.06 },
        { x = -3.42, y = 0.15, h = 0.18, w = 0.12 },
        { x = -2.62, y = 0.09, h = 0.29, w = 0.23 },
        { x = -2.24, y = 0.06, h = 0.34, w = 0.27 },
        { x = -0.45, y = 0.00, h = 0.57, w = 0.50 },
        { x = 0.92, y = 0.02, h = 0.62, w = 0.54 },
        { x = 1.86, y = 0.035, h = 0.55, w = 0.495 },
        { x = 2.06, y = 0.035, h = 0.49, w = 0.45 },
        { x = 2.24, y = 0.035, h = 0.39, w = 0.37 },
    }
    for i = 1, 8 do
        local col = (i == 3 or i == 7) and CREAM or ORANGE
        shell(scene, f, body[i], body[i + 1], col)
    end

    -- Racing stripes along both flanks.
    for _, side in ipairs({ -1, 1 }) do
        for i = 3, 5 do
            local a = body[i]
            local b = body[i + 1]
            local left = vec(a.x, a.y + 0.065, (a.w + 0.014) * side)
            local right = vec(b.x, b.y + 0.065, (b.w + 0.014) * side)
            scene:quad(f(left), f(right), f(right + vec(0, 0.065, 0)), f(left + vec(0, 0.065, 0)), ink(0xffdfac))
        end
        for i = 0, 2 do
            scene:box(f, vec(1.21 + i * 0.20, 0.05, (0.537 - i * 0.011) * side), vec(0.09, 0.21, 0.025), NAVY, rz(0.26))
        end
    end

    -- Canopy & arch.
    scene:ball(f, vec(-0.39, 0.43, 0), vec(1.06, 0.25, 0.39), NAVY, nil, 14)
    scene:ball(f, vec(-0.36, 0.51, 0), vec(0.91, 0.53, 0.377), 0x244662, nil, 16)
    shell(scene, f, { x = -0.80, y = 0.49, h = 0.485, w = 0.352 }, { x = -0.74, y = 0.49, h = 0.50, w = 0.365 }, ORANGE)
    scene:beam(f, vec(-0.22, 0.986, 0.17), vec(0.17, 0.913, 0.135), 0.026, 0.012, ink(0xbaf6ff), 5)

    -- Wings & tail planes.
    for _, side in ipairs({ -1, 1 }) do
        local wing = f:at(vec(0, -0.18, 0), rx(-0.052 * side))
        local function panel(z0, z1, col)
            local function edge(d, leading)
                local x = leading and (1.0 - 0.245 * d) or (-0.91 + 0.04 * d)
                return wing(vec(x, 0, side * d))
            end
            local a = edge(z0, false)
            local b = edge(z0, true)
            local c = edge(z1, true)
            local d = edge(z1, false)
            local ridge = wing(vec(0, 0.096, 0)) - wing(vec(0, 0, 0))
            scene:quad(a, b + ridge, c + ridge, d, col)
            scene:quad(a, d, c, b, col)
            scene:quad(b, c, c + ridge, b + ridge, col)
            scene:tri(d, c, c + ridge, col)
        end
        panel(0.10, 3.10, ORANGE)
        panel(3.10, 3.46, CREAM)
        panel(3.46, 3.62, ORANGE)
        panel(3.62, 3.81, CREAM)
        panel(3.81, 4.43, ORANGE)
        scene:quad(
            f(vec(-3.72, 0.15, 0)),
            f(vec(-2.31, 0.15, 0)),
            f(vec(-3.05, 0.14, 1.4 * side)),
            f(vec(-3.55, 0.14, 1.4 * side)),
            ink(0xe54b20)
        )
    end
    scene:quad(f(vec(-3.64, 0.21, 0)), f(vec(-2.33, 0.30, 0)), f(vec(-3.18, 1.43, 0)), f(vec(-3.57, 1.43, 0)), ink(0xc63118))
    scene:quad(f(vec(-3.57, 1.43, 0)), f(vec(-3.18, 1.43, 0)), f(vec(-3.30, 1.60, 0)), f(vec(-3.57, 1.60, 0)), CREAM)

    -- Nose cone & 3-blade propeller.
    local prop = f:at(vec(2.31, 0.035, 0), rx(phase * 125))
    scene:beam(f, vec(2.18, 0.035, 0), vec(2.32, 0.035, 0), 0.396, 0.35, NAVY, 12)
    for i = 0, 2 do
        local blade = prop:at(vec(0, 0, 0), rx(TAU * i / 3))
        scene:beam(blade, vec(0, 0.24, 0), vec(0, 1.23, 0.055), 0.096, 0.058, NAVY, 5, 0.46)
        scene:beam(blade, vec(0, 1.23, 0.055), vec(0, 1.34, 0.06), 0.058, 0.024, CREAM, 5, 0.46)
    end
    shell(scene, f, { x = 2.35, y = 0.035, h = 0.338, w = 0.338 }, { x = 2.62, y = 0.035, h = 0.211, w = 0.211 }, ORANGE)
    shell(scene, f, { x = 2.62, y = 0.035, h = 0.211, w = 0.211 }, { x = 2.74, y = 0.035, h = 0.0, w = 0.0 }, ORANGE)
end

local function draw_peak(scene, base, h, w, light_col, dark_col, seed)
    local top = base + vec(w * (noise(seed) - 0.5) * 0.5, h, 0)
    local fold = base + vec((0.5 - noise(seed + 17)) * 0.8 * w, 0, w * 0.28)
    for _, side in ipairs({ -1, 1 }) do
        local foot = base + vec(side * w, 0, 0)
        local prev = vec(0, 0, 0)
        local last = vec(0, 0, 0)
        for k = 0, 6 do
            local rim = mix(foot, fold, k / 6)
            local frac = (k == 6) and 0.29 or (0.12 + 0.24 * noise(seed + k + 74))
            local cap = mix(top, rim, frac)
            if k > 0 then
                scene:tri(top, last, cap, ink((side < 0) and 0xfff5d6 or 0x98bfce))
                scene:quad(last, prev, rim, cap, ink((side < 0) and light_col or dark_col))
            end
            last = cap
            prev = rim
        end
    end
end

local function draw_valley(scene, u)
    scene:group(BACKDROP)
    local sun = vec(34, 5.6, -142)
    for i = 0, 63 do
        local a0 = TAU * i / 64
        local a1 = TAU * (i + 1) / 64
        local p0 = sun + vec(math.cos(a0), math.sin(a0), 0) * 16.5
        local p1 = sun + vec(math.cos(a1), math.sin(a1), 0) * 16.5
        scene:tri(sun, p0, p1, ink(0xfffada))
    end

    local tops = { 3, 8, -3, 1, -8, -4, -9, -1, 8, 0 }
    for i = 1, 10 do
        local x = -98 + (i - 1) * 21 - u * 4.0
        draw_peak(scene, vec(x, -26, -108), 32 + tops[i] * 1.4, 24, 0x8eaac0, 0x4b6884, i * 31 + 7)
    end
    for i = 1, 8 do
        local x = -78 + (i - 1) * 22 - u * 16.0
        draw_peak(scene, vec(x, -28, -68), 22 + (i % 3) * 6, 19, 0x7692ab, 0x354d66, i * 47 + 19)
    end
    for i = 1, 7 do
        local x = -60 + (i - 1) * 20 - u * 34.0
        draw_peak(scene, vec(x, -26, -34), 14 + (i % 4) * 3.5, 14, 0x5c7286, 0x26384a, i * 61 + 3)
    end
end

return {
    fps = 24,
    shots = {
        {
            name = "alpine-bank",
            frames = 120,
            stage = function(scene, beat)
                scene:sky(0xeadcc6, 0x557fa8, vec(0.7, 0.55, -0.4), 180)
                scene:shadows(false)
                draw_valley(scene, beat.u)

                local bank = math.sin(beat.u * math.pi) * 0.42
                local pitch = math.sin(beat.u * TAU) * 0.06
                local bob = math.sin(beat.u * TAU * 1.5) * 0.45
                local plane_frame = frame(vec(0, bob, 0), ry(-0.35) * rx(bank) * rz(pitch))
                draw_racer(scene, plane_frame, beat.shot_time)

                local cam_x = mix(-4.5, 3.2, ease_in_out(beat.u))
                local cam_y = mix(2.1, 1.4, beat.u)
                scene:camera(vec(cam_x, cam_y, 11.4), vec(0.4, bob * 0.4 + 0.1, 0), 38, bank * 0.12)
            end,
        },
    },
}
