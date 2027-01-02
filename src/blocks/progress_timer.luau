-- Chapter progress bar & optional timecode (`include("blocks/progress_timer.luau")`).
-- Usage:
--   local prog = include("blocks/progress_timer.luau")
--   prog.draw(ui, beat, { label = "Chapter 01", fg = 0x38bdf8 })

local M = {}

local function rgba(rgb, alpha)
	return string.format("#%06x%02x", rgb % 0x1000000, math.floor(clamp(alpha, 0, 255)))
end

function M.draw(ui, beat, opts)
	opts = opts or {}
	local s = ui:scale()
	local label = opts.label or ""
	local fg = opts.fg or 0x38bdf8
	local track = opts.track or 0x1e293b
	local text_color = opts.color or 0xf8fafc
	local progress = clamp(opts.value or beat.u or 0, 0, 1)

	local x = ui:width() * 0.10
	local w = ui:width() * 0.80
	local y = opts.y or (ui:height() * 0.87)

	ui:panel({
		x = x,
		y = y,
		w = w,
		gap = 6 * s,
	}, function()
		if label ~= "" then
			local tc = string.format("%s  ·  %.1fs", label, beat.time or 0)
			ui:text(tc, { size = 16 * s, color = text_color })
		end
		ui:progress(progress, {
			w = w,
			h = 6 * s,
			fg = fg,
			bg = rgba(track, 210),
			radius = 3 * s,
		})
	end)
end

return M
