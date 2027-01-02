-- Reusable lower-third card for overlay-2d (`include("blocks/lower_third.luau")`).
-- Usage:
--   local lower_third = include("blocks/lower_third.luau")
--   lower_third.draw(ui, beat.u, { title = "Ada Lovelace", subtitle = "Analytical Engine" })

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
	local title = opts.title or "Speaker Name"
	local subtitle = opts.subtitle or ""
	local accent = opts.accent or 0x38bdf8
	local bg = opts.bg or 0x0f172a
	local text_color = opts.color or 0xf8fafc
	local sub_color = opts.subtitle_color or 0xcbd5e1

	local t_in = clamp(u / 0.18, 0, 1)
	local t_out = clamp((1.0 - u) / 0.18, 0, 1)
	local vis = math.min(ease_out(t_in), ease_out(t_out))
	if vis <= 0.01 then
		return
	end

	local margin_x = ui:width() * 0.10
	local slide = (1.0 - vis) * (-36.0 * s)
	local base_y = ui:height() * 0.74
	local alpha = vis * 235
	local text_alpha = vis * 255

	ui:panel({
		x = margin_x + slide,
		y = base_y,
		pad = 14 * s,
		gap = 4 * s,
		radius = 8 * s,
		bg = rgba(bg, alpha),
		border = rgba(accent, text_alpha),
		border_width = 2 * s,
	}, function()
		ui:text(title, { size = 28 * s, color = rgba(text_color, text_alpha) })
		if subtitle ~= "" then
			ui:text(subtitle, { size = 18 * s, color = rgba(sub_color, text_alpha) })
		end
	end)
end

return M
