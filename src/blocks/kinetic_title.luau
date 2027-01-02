-- Kinetic title reveal inside 80% title-safe box (`include("blocks/kinetic_title.luau")`).
-- Usage:
--   local title = include("blocks/kinetic_title.luau")
--   title.draw(ui, beat.u, { heading = "Launch Day", eyebrow = "RELEASE 1.0" })

local M = {}

local function rgba(rgb, alpha)
	return string.format("#%06x%02x", rgb % 0x1000000, math.floor(clamp(alpha, 0, 255)))
end

local function ease_out(t)
	local inv = 1.0 - sat(t)
	return 1.0 - inv * inv * inv
end

function M.draw(ui, u, opts)
	opts = opts or {}
	local s = ui:scale()
	local eyebrow = opts.eyebrow or ""
	local heading = opts.heading or "Headline"
	local kicker = opts.kicker or ""
	local accent = opts.accent or 0x22c55e
	local fg = opts.color or 0xf8fafc
	local bg = opts.bg or 0x0b1120

	local t_eyebrow = ease_out(clamp(u / 0.16, 0, 1))
	local t_head = ease_out(clamp((u - 0.08) / 0.24, 0, 1))
	local t_kick = ease_out(clamp((u - 0.20) / 0.22, 0, 1))
	local fade_out = ease_out(clamp((1.0 - u) / 0.15, 0, 1))

	local x = ui:width() * 0.11
	local y = ui:height() * 0.34
	local lift = (1.0 - t_head) * 28.0 * s
	local a_panel = t_head * fade_out * 210
	local a_head = t_head * fade_out * 255
	local a_eye = t_eyebrow * fade_out * 255
	local a_kick = t_kick * fade_out * 255

	if a_head <= 2 and a_eye <= 2 then
		return
	end

	ui:panel({
		x = x,
		y = y + lift,
		w = ui:width() * 0.78,
		pad = 24 * s,
		gap = 10 * s,
		radius = 12 * s,
		bg = rgba(bg, a_panel),
	}, function()
		if eyebrow ~= "" then
			ui:text(eyebrow, { size = 18 * s, color = rgba(accent, a_eye) })
		end
		ui:text(heading, { size = 56 * s, color = rgba(fg, a_head) })
		if kicker ~= "" then
			ui:text(kicker, { size = 24 * s, color = rgba(0xcbd5e1, a_kick) })
		end
	end)
end

return M
