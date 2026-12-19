-- Demonstrates v0.3 `.glb` asset loading, auto-height grounding, and GPU instancing.
-- Units: metres, Y up, right-handed.

local function draw_yard(scene)
    scene:group(SET)
    for row = -2, 2 do
        local z = row * 4.5 - 4.0
        scene:box(vec(-7.5, 0.9, z), vec(1.8, 1.8, 2.2), 0x4b5c6b)
        scene:box(vec(7.5, 1.1, z), vec(1.8, 2.2, 2.2), 0x56687a)
    end

    -- Instanced bollards and beacons along the driveway (1 draw call per unique mesh).
    scene:group(PROP)
    for i = -3, 3 do
        local z = i * 2.6
        scene:cylinder(vec(-4.2, 0.45, z), 0.14, 0.9, 0xd8a33a, nil, 10)
        scene:cylinder(vec(4.2, 0.45, z), 0.14, 0.9, 0xd8a33a, nil, 10)
        scene:ball(vec(-4.2, 0.98, z), 0.11, 0xff511b, 10)
        scene:ball(vec(4.2, 0.98, z), 0.11, 0xff511b, 10)
    end
end

return {
    fps = 24,
    shots = {
        {
            name = "rover-convoy",
            frames = 48,
            stage = function(scene, beat)
                local t = ease_in_out(beat.u)
                scene:sky(0xe8e1ce, 0x758596, vec(0.65, 0.83, 0.42), 90)
                scene:ground(80, 0x8d959b, 0, 1.0)
                draw_yard(scene)

                local lead_z = mix(-4.5, 3.2, t)
                local lead_f = frame(vec(-1.4, 0, lead_z), ry(0.08))
                scene:model("assets/rover.glb", lead_f, {
                    height = 1.9,
                    anchor = "bottom_center",
                    group = LEAD,
                })

                local esc_z = mix(-8.2, -0.5, t)
                local esc_f = frame(vec(1.9, 0, esc_z), ry(-0.06))
                scene:model("assets/rover.glb", esc_f, {
                    height = 1.65,
                    anchor = "bottom_center",
                    group = SECOND,
                    tint = 0x8be2e8,
                })

                scene:camera(cam_dolly(vec(5.6, 2.8, 9.2), vec(3.2, 2.2, 8.0), beat.u), vec(0.1, 1.0, lead_z * 0.5), 35)
            end,
        },
        {
            name = "orbit-hero",
            frames = 48,
            stage = function(scene, beat)
                scene:sky(0xe8e1ce, 0x758596, vec(0.65, 0.83, 0.42), 90)
                scene:ground(80, 0x8d959b, 0, 1.0)
                draw_yard(scene)

                scene:model("assets/rover.glb", vec(0, 0, 0), {
                    height = 2.0,
                    anchor = "bottom_center",
                    rot = ry(0.35),
                    group = LEAD,
                })

                local angle = mix(-0.8, 1.1, beat.u)
                scene:camera(cam_orbit(vec(0, 0.9, 0), 6.8, 1.9, angle), vec(0, 0.95, 0), 38)
            end,
        },
    },
}
