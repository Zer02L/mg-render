-- Animated bar chart block (`include("blocks/bar_chart_race.luau")`).
-- Usage:
--   local chart = include("blocks/bar_chart_race.luau")
--   chart.draw(ui, beat.u, { title = "Throughput (fps)", items = { { label = "A", value = 120, color = 0x38bdf8 } } })

local M = {}

local function rgba(rgb, alpha)
	return string.format("#%06x%02x", rgb % 0x1000000, math.floor(clamp(alpha, 0, 255)))
end

function M.draw(ui, u, opts)
	opts = opts or {}
	local s = ui:scale()
	local title = opts.title or ""
	local items = opts.items or {}
	local bg = opts.bg or 0x0f172a
	local fg = opts.color or 0xf8fafc
	local p = ease_in_out(clamp(u / 0.65, 0, 1))

	local scaled = {}
	for i = 1, #items do
		local it = items[i]
		local start_v = it.from or 0
		local target_v = it.value or 0
		scaled[i] = {
			label = it.label or tostring(i),
			value = mix(start_v, target_v, p),
			color = it.color or 0x38bdf8,
		}
	end
	table.sort(scaled, function(a, b)
		return a.value > b.value
	end)

	local w = opts.w or (ui:width() * 0.72)
	local h = opts.h or (ui:height() * 0.42)
	local x = opts.x or (ui:width() * 0.14)
	local y = opts.y or (ui:height() * 0.28)

	ui:panel({
		x = x,
		y = y,
		w = w,
		pad = 20 * s,
		gap = 12 * s,
		radius = 12 * s,
		bg = rgba(bg, 225),
	}, function()
		if title ~= "" then
			ui:text(title, { size = 26 * s, color = fg })
		end
		ui:bar_chart(scaled, {
			w = w - 40 * s,
			h = h - 40 * s,
			label_color = fg,
		})
	end)
end

return M
