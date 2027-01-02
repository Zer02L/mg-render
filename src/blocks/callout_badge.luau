-- 2D callout annotation with leader line (`include("blocks/callout_badge.luau")`).
-- Usage:
--   local callout = include("blocks/callout_badge.luau")
--   callout.draw(ui, beat.u, { label = "Sensor", target = { 0.48, 0.52 }, label_pos = { 0.66, 0.34 } })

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
	local w = ui:width()
	local h = ui:height()
	local p = ease_out(clamp(u / 0.25, 0, 1))
	if p <= 0.01 then
		return
	end
	local tx = (opts.target and opts.target[1] or 0.5) * w
	local ty = (opts.target and opts.target[2] or 0.5) * h
	local lx = (opts.label_pos and opts.label_pos[1] or 0.68) * w
	local ly = (opts.label_pos and opts.label_pos[2] or 0.32) * h

	ui:callout(opts.label or "Detail", { tx, ty }, { lx, ly }, {
		color = rgba(opts.color or 0xf8fafc, p * 255),
		bg = rgba(opts.bg or 0x0f172a, p * 230),
		size = (opts.size or 20) * s,
	})
end

return M
