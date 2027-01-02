-- Deterministic camera rig helpers (`include("blocks/camera_rigs.luau")`).
-- Usage:
--   local rigs = include("blocks/camera_rigs.luau")
--   local eye, target, lens = rigs.push_in(beat.u, vec(0, 1.4, 0), 7.5, 4.5, 1.6, 50)

local M = {}

function M.push_in(u, target, start_dist, end_dist, height, lens)
	local p = ease_in_out(clamp(u, 0, 1))
	local d = mix(start_dist, end_dist, p)
	return vec(target.x, target.y + height, target.z + d), target, lens or 45
end

function M.arc_hero(u, target, radius, height, start_deg, end_deg, lens)
	local p = ease_in_out(clamp(u, 0, 1))
	local deg = mix(start_deg or -35, end_deg or 35, p)
	local rad = math.rad(deg)
	local eye = vec(
		target.x + math.sin(rad) * radius,
		target.y + height,
		target.z + math.cos(rad) * radius
	)
	return eye, target, lens or 50
end

function M.whip_pan(u, eye, target_a, target_b, lens)
	local p = ease_in_out(clamp(u, 0, 1))
	local t = vec(
		mix(target_a.x, target_b.x, p),
		mix(target_a.y, target_b.y, p),
		mix(target_a.z, target_b.z, p)
	)
	return eye, t, lens or 35
end

function M.breathing_hold(t, base_eye, target, amp, lens)
	local a = amp or 0.08
	local eye = vec(
		base_eye.x + math.sin(t * 0.9) * a,
		base_eye.y + math.sin(t * 0.55 + 1.1) * (a * 0.5),
		base_eye.z + math.cos(t * 0.7) * (a * 0.4)
	)
	return eye, target, lens or 50
end

return M
