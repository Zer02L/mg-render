-- 11-shot courier run benchmark scene (22.0s @ 24 fps, 528 frames).
-- Pass 2 (v0.1.3 stdlib): uses cylinder, cone, arrow, catmull_rom, cam_orbit,
-- cam_dolly, cam_handheld, plus framing fixes spotted in Pass 1 visual review.
-- Units: metres, Y up, right-handed. All stage(scene, beat) functions are pure in `beat`.

local TAU = math.pi * 2

local function draw_environment(scene)
    scene:group(GROUND)
    scene:ground(160, 0x8d959c, 0)

    -- Back mountain range silhouette (BACKDROP is kept in clean pass, black in matte).
    scene:group(BACKDROP)
    for i = 0, 7 do
        local x = -72 + i * 21
        local h = 16 + (i % 3) * 9
        scene:tri(vec(x - 16, 0, -64), vec(x + 16, 0, -64), vec(x, h, -64), ink(0x556c82))
    end

    -- Courtyard runway lane stripes & perimeter walls (SET).
    scene:group(SET)
    for i = -4, 18 do
        scene:box(vec(i * 2.6, 0.015, 0), vec(1.1, 0.03, 0.22), ink(0xdbe1e6))
    end
    scene:box(vec(18, 2.2, -7.2), vec(62, 4.4, 1.0), 0x4b5c6b)
    scene:box(vec(-12, 2.6, 0), vec(1.0, 5.2, 16.0), 0x3b4956)

    -- Steel archway gate at x = 6.
    scene:box(vec(6, 1.6, -2.2), vec(0.55, 3.2, 0.55), 0x31404e)
    scene:box(vec(6, 1.6, 2.2), vec(0.55, 3.2, 0.55), 0x31404e)
    scene:box(vec(6, 3.35, 0), vec(0.75, 0.45, 5.0), 0x3e5163)

    -- Narrow alley columns (x = 12..24).
    for i = 0, 4 do
        local x = 12 + i * 3.0
        scene:cylinder(vec(x, 2.0, -3.2), 0.36, 4.0, 0x435464, nil, 10)
        scene:box(vec(x, 2.0, 4.1), vec(0.7, 4.0, 0.7), 0x3a4956)
    end

    -- Elevated bridge deck at x = 28..38.
    scene:box(vec(33, 0.22, 0), vec(11.0, 0.44, 3.4), 0x4f6170)
    scene:box(vec(26.2, 0.11, 0), vec(3.2, 0.22, 3.4), 0x4f6170)
    scene:box(vec(39.8, 0.11, 0), vec(3.2, 0.22, 3.4), 0x4f6170)
    -- Bridge guard posts & rails.
    for i = 0, 4 do
        local px = 28.5 + i * 2.25
        scene:cylinder(vec(px, 0.95, -1.55), 0.06, 1.1, 0x2c3b49, nil, 8)
        scene:cylinder(vec(px, 0.95, 1.55), 0.06, 1.1, 0x2c3b49, nil, 8)
    end
    scene:box(vec(33, 1.45, -1.55), vec(9.4, 0.08, 0.08), 0x31404e)
    scene:box(vec(33, 1.45, 1.55), vec(9.4, 0.08, 0.08), 0x31404e)

    -- Extraction pad marker cones & signal beacon (PROP).
    scene:group(PROP)
    local pad_x = 46.0
    scene:cylinder(vec(pad_x, 0.04, 0), 3.2, 0.08, 0x324659, nil, 18)
    for i = 0, 3 do
        local a = TAU * (i + 0.5) / 4
        local cp = vec(pad_x + math.cos(a) * 2.7, 0.32, math.sin(a) * 2.7)
        scene:cone(cp, 0.22, 0.64, 0xe86b24, nil, 10)
    end
    -- Courtyard bollards and crates (scale anchors).
    scene:box(vec(2.2, 0.45, -1.8), vec(1.1, 0.9, 1.0), 0x6b503c)
    scene:box(vec(15.5, 0.4, 1.9), vec(0.9, 0.8, 0.9), 0x5c4738)
    scene:cylinder(vec(8.8, 0.5, 2.3), 0.14, 1.0, 0x26596e, nil, 10)
    scene:cylinder(vec(10.8, 0.5, 2.3), 0.14, 1.0, 0x26596e, nil, 10)
    -- Hero relay beacon sitting on pad edge.
    scene:cylinder(vec(pad_x + 2.4, 0.95, -2.0), 0.18, 1.9, 0x2e4a5e, nil, 10)
    scene:cone(vec(pad_x + 2.4, 2.25, -2.0), 0.32, 0.7, 0xffc857, nil, 10)
end

-- Stylized articulated courier (1.80 m tall) with satchel & gaze arrow.
local function draw_courier(scene, pos, yaw, stride_phase, show_gaze)
    scene:group(LEAD)
    local f = frame(pos, ry(yaw))
    local bob = math.abs(math.sin(stride_phase)) * 0.09
    local lean = 0.22
    local body = f:at(vec(0, 0.96 + bob, 0), rz(-lean))

    -- Torso & pack.
    scene:box(body, vec(0, 0.22, 0), vec(0.28, 0.56, 0.40), 0xff511b)
    scene:box(body, vec(-0.24, 0.25, 0), vec(0.18, 0.40, 0.30), 0x2b3d4f)
    -- Head.
    scene:ball(body, vec(0.04, 0.68, 0), 0.16, 0xffd19e, nil, 10)
    -- Legs swinging in opposite phase.
    local swing = math.sin(stride_phase) * 0.65
    for _, side in ipairs({ -1, 1 }) do
        local hip = f:at(vec(0, 0.88 + bob, side * 0.12), rz(swing * side))
        scene:beam(hip, vec(0, 0, 0), vec(0, -0.46, 0), 0.09, 0.075, 0x1e2c3a, 8)
        scene:beam(hip, vec(0, -0.46, 0), vec(0, -0.88, 0), 0.07, 0.055, 0x2c3f52, 8)
        local arm = f:at(vec(0, 1.38 + bob, side * 0.26), rz(-swing * side * 0.85))
        scene:beam(arm, vec(0, 0, 0), vec(0, -0.52, 0), 0.06, 0.045, 0xff6e3a, 8)
    end

    if show_gaze then
        scene:arrow(body:pt(vec(0.20, 0.68, 0)), body:pt(vec(1.10, 0.64, 0)), ink(0xe63946), 0.035, 8)
    end
end

-- Secondary drone escort (SECOND group -> cyan in matte pass).
local function draw_drone(scene, pos, yaw)
    scene:group(SECOND)
    local f = frame(pos, ry(yaw))
    scene:ball(f, vec(0, 0, 0), vec(0.45, 0.18, 0.35), 0x22c7c3, nil, 12)
    scene:box(f, vec(0.32, -0.02, 0), vec(0.18, 0.12, 0.14), ink(0xfff3cc))
    for _, sx in ipairs({ -0.35, 0.35 }) do
        for _, sz in ipairs({ -0.32, 0.32 }) do
            scene:beam(f, vec(0, 0, 0), vec(sx, 0.06, sz), 0.03, 0.025, 0x182530, 6)
            scene:cylinder(f, vec(sx, 0.11, sz), 0.16, 0.03, 0x1f8fa0, nil, 8)
        end
    end
end

return {
    fps = 24,
    shots = {
        {
            name = "wide-establish",
            frames = 48,
            stage = function(scene, beat)
                scene:sky(0xe8dfd0, 0x62809e, vec(0.62, 0.72, 0.45), 110)
                draw_environment(scene)
                local t = ease_in_out(beat.u)
                local x = mix(-7.5, -1.0, t)
                draw_courier(scene, vec(x, 0, 0), 0, beat.shot_time * 9.0, false)
                draw_drone(scene, vec(x - 2.6, 2.5 + math.sin(beat.shot_time * 2.2) * 0.2, -1.6), 0.1)
                scene:camera(cam_dolly(vec(-9.5, 2.3, 12.2), vec(-5.5, 2.3, 12.2), beat.u), vec(x + 1.5, 1.2, -0.5), 28)
            end,
        },
        {
            name = "dolly-track",
            frames = 48,
            stage = function(scene, beat)
                scene:sky(0xe8dfd0, 0x62809e, vec(0.62, 0.72, 0.45), 110)
                draw_environment(scene)
                local x = mix(-1.0, 5.2, beat.u)
                draw_courier(scene, vec(x, 0, 0), 0, beat.shot_time * 10.5, true)
                draw_drone(scene, vec(x - 1.8, 2.4, -1.3), 0.0)
                scene:camera(cam_dolly(vec(-2.0, 1.35, 5.0), vec(4.5, 1.35, 4.8), beat.u), vec(x + 0.6, 1.1, 0), 50)
            end,
        },
        {
            name = "low-gate-breach",
            frames = 42,
            stage = function(scene, beat)
                scene:sky(0xe8dfd0, 0x62809e, vec(0.62, 0.72, 0.45), 110)
                draw_environment(scene)
                local x = mix(5.0, 10.2, beat.u)
                draw_courier(scene, vec(x, 0, 0.2), 0, beat.shot_time * 11.0, false)
                draw_drone(scene, vec(x - 1.5, 2.2, -0.9), 0.0)
                -- Pass 2 polish: shifted camera right of bollards to keep silhouette unobstructed at IN frame.
                scene:camera(vec(10.6, 0.95, 5.1), vec(x, 1.2, 0), 34)
            end,
        },
        {
            name = "ots-drone-follow",
            frames = 48,
            stage = function(scene, beat)
                scene:sky(0xe5dac9, 0x5c7996, vec(0.62, 0.72, 0.45), 110)
                draw_environment(scene)
                local x = mix(10.2, 16.5, beat.u)
                draw_courier(scene, vec(x, 0, 0), 0, beat.shot_time * 10.8, false)
                local dpos = vec(x - 2.3, 2.35, -0.9)
                draw_drone(scene, dpos, 0.05)
                scene:camera(dpos + vec(-1.5, 0.45, 0.55), vec(x + 1.8, 1.25, 0), 40)
            end,
        },
        {
            name = "insert-crates",
            frames = 36,
            stage = function(scene, beat)
                scene:sky(0xe5dac9, 0x5c7996, vec(0.62, 0.72, 0.45), 95)
                draw_environment(scene)
                local x = mix(14.0, 18.2, beat.u)
                draw_courier(scene, vec(x, 0, 0.4), 0, beat.shot_time * 11.0, false)
                -- Pass 2 polish: moved camera ahead & left of crate so runner clears frame cleanly.
                scene:camera(vec(17.9, 1.05, 3.2), vec(x - 0.1, 0.65, 0.6), 48)
            end,
        },
        {
            name = "crane-reveal",
            frames = 54,
            stage = function(scene, beat)
                scene:sky(0xe8dfd0, 0x5a7796, vec(0.62, 0.72, 0.45), 120)
                draw_environment(scene)
                local x = mix(18.2, 24.8, beat.u)
                draw_courier(scene, vec(x, 0, 0), 0, beat.shot_time * 10.2, false)
                draw_drone(scene, vec(x + 1.2, 2.9, -1.6), -0.2)
                -- Pass 2 polish: smooth Catmull-Rom crane arc staying inside z <= 3.1 to avoid pillar wipes.
                local cam = catmull_rom(
                    vec(15.5, 1.8, 2.9),
                    vec(19.0, 2.4, 3.0),
                    vec(26.5, 5.2, 6.2),
                    vec(31.0, 6.8, 9.0),
                    beat.u
                )
                scene:camera(cam, vec(x + 0.5, 1.15, 0), 30)
            end,
        },
        {
            name = "orbit-pause",
            frames = 48,
            stage = function(scene, beat)
                scene:sky(0xeadec8, 0x547192, vec(0.62, 0.72, 0.45), 115)
                draw_environment(scene)
                local hero = vec(25.2, 0, 0)
                draw_courier(scene, hero, 0.1, 0.25, true)
                draw_drone(scene, hero + vec(-1.5, 2.2, -1.2), 0.3)
                local angle = mix(-0.85, 0.95, ease_in_out(beat.u))
                scene:camera(cam_orbit(hero, 5.2, 1.9, angle), hero + vec(0, 1.2, 0), 42)
            end,
        },
        {
            name = "bridge-sprint",
            frames = 54,
            stage = function(scene, beat)
                scene:sky(0xebd8bc, 0x4b6584, vec(0.7, 0.45, -0.35), 130)
                draw_environment(scene)
                local x = mix(27.0, 38.2, beat.u)
                local y = 0.44
                draw_courier(scene, vec(x, y, 0), 0, beat.shot_time * 11.5, false)
                draw_drone(scene, vec(x - 1.5, y + 2.4, -1.0), 0.0)
                scene:camera(vec(33.0, 1.9, 10.2), vec(x + 0.4, y + 1.15, 0), 35)
            end,
        },
        {
            name = "bridge-silhouette",
            frames = 42,
            stage = function(scene, beat)
                scene:sky(0xefd0aa, 0x3b4e69, vec(0.4, 0.25, -0.85), 140)
                draw_environment(scene)
                local x = mix(34.0, 41.2, beat.u)
                local y = (x < 38.5) and 0.44 or 0.22
                draw_courier(scene, vec(x, y, 0), 0, beat.shot_time * 10.5, false)
                scene:camera(vec(37.5, 0.95, 5.6), vec(x + 0.3, y + 1.35, -1.0), 55)
            end,
        },
        {
            name = "handheld-push",
            frames = 48,
            stage = function(scene, beat)
                scene:sky(0xe8d9c0, 0x4f6886, vec(0.62, 0.58, 0.45), 115)
                draw_environment(scene)
                local x = mix(41.2, 45.2, ease_in_out(beat.u))
                draw_courier(scene, vec(x, 0, 0), 0, beat.shot_time * 8.5, true)
                draw_drone(scene, vec(x - 1.4, 2.3, -1.3), 0.15)
                -- Pass 2 polish: wider 42mm lens & slightly higher base so gaze arrow has margin.
                local base = cam_dolly(vec(49.4, 1.75, 4.4), vec(47.8, 1.55, 3.6), beat.u)
                scene:camera(cam_handheld(base, beat.time, 0.055, 1.6), vec(x + 0.35, 1.3, 0), 42)
            end,
        },
        {
            name = "wide-extraction",
            frames = 60,
            stage = function(scene, beat)
                scene:sky(0xe8dfd0, 0x567394, vec(0.62, 0.68, 0.45), 145)
                draw_environment(scene)
                local t = ease_in_out(beat.u)
                draw_courier(scene, vec(46.0, 0.08, 0), -0.4, 0.0, false)
                draw_drone(scene, vec(46.0, mix(2.6, 5.8, t), -0.8), t * 1.4)
                local cam = cam_dolly(vec(48.5, 2.4, 8.8), vec(52.5, 5.6, 16.5), beat.u)
                scene:camera(cam, vec(45.5, 1.4, -0.5), 28)
            end,
        },
    },
}
