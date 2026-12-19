-- Two-shot starter film (4.0s @ 24 fps, 96 frames).
-- Cut happens at frame 48: wide establishing -> tight low-angle tracking shot.

local function draw_set(scene)
    scene:group(GROUND)
    scene:ground(90, 0x8e959c, 0)

    -- Reference lane stripes for crisp motion & speed reading.
    scene:group(SET)
    for i = -4, 6 do
        scene:box(vec(i * 2.5, 0.015, 0), vec(0.9, 0.03, 0.18), ink(0xd9dee3))
    end

    -- Background wall & architectural pillars.
    scene:box(vec(0, 1.5, -5.5), vec(16, 3.0, 0.8), 0x4f6170)
    scene:box(vec(-4.5, 2.2, -3.2), vec(0.8, 4.4, 0.8), 0x3b4956)
    scene:box(vec(4.5, 2.2, -3.2), vec(0.8, 4.4, 0.8), 0x3b4956)

    -- Foreground gate marker (PROP group -> distinct ID color in matte pass).
    scene:group(PROP)
    scene:box(vec(2.4, 0.65, 1.3), vec(0.45, 1.3, 0.45), 0x26596e)
    scene:box(vec(-3.2, 0.45, -1.6), vec(1.1, 0.9, 1.1), 0x5c4738)
end

local function draw_actor(scene, x, y, spin)
    scene:group(LEAD)
    local f = frame(vec(x, y, 0), rz(-spin))
    scene:ball(f, vec(0, 0, 0), 0.72, 0xff511b, nil, 16)
    -- Equatorial band makes rotation immediately visible.
    scene:beam(f, vec(-0.76, 0, 0), vec(0.76, 0, 0), 0.16, 0.16, ink(0xfff3cc), 10)
    scene:group(SECOND)
    scene:box(vec(x - 1.8, 0.35, -1.4), vec(0.7, 0.7, 0.7), 0x22c7c3, ry(spin * 0.5))
end

return {
    fps = 24,
    shots = {
        {
            name = "wide-approach",
            frames = 48,
            stage = function(scene, beat)
                scene:sky(0xe8e1ce, 0x758596, vec(0.65, 0.83, 0.42), 85)
                draw_set(scene)

                local t = ease_in_out(beat.u)
                local x = mix(-6.0, 1.5, t)
                local hop = math.abs(math.sin(beat.shot_time * 3.8)) * 0.85
                draw_actor(scene, x, 0.72 + hop, t * 7.5)

                local cam_x = mix(-1.8, 0.4, t)
                scene:camera(vec(cam_x, 3.1, 11.2), vec(x * 0.45, 0.95, -0.8), 32)
            end,
        },
        {
            name = "low-track-close",
            frames = 48,
            stage = function(scene, beat)
                scene:sky(0xeadcc7, 0x5c738a, vec(0.65, 0.83, 0.42), 85)
                draw_set(scene)

                local t = ease_in_out(beat.u)
                local x = mix(1.5, 6.2, t)
                local hop = math.abs(math.sin((2.0 + beat.shot_time) * 3.8)) * 0.55
                draw_actor(scene, x, 0.72 + hop, 7.5 + t * 7.0)

                scene:camera(vec(x - 3.0, 1.05, 4.1), vec(x + 0.3, 0.85, -0.4), 48)
            end,
        },
    },
}
