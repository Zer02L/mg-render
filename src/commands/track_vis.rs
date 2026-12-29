//! Minimal RGBA8 debug overlay drawing helpers for `track --debug-png`.

pub(super) struct DebugCanvas<'a> {
    pub(super) rgba: &'a mut [u8],
    pub(super) width: usize,
    pub(super) height: usize,
}

impl DebugCanvas<'_> {
    pub(super) fn put_px(&mut self, x: isize, y: isize, color: [u8; 4]) {
        if x < 0 || y < 0 || x >= self.width as isize || y >= self.height as isize {
            return;
        }
        let i = (y as usize * self.width + x as usize) * 4;
        self.rgba[i..i + 4].copy_from_slice(&color);
    }

    pub(super) fn draw_line(&mut self, p0: (f32, f32), p1: (f32, f32), color: [u8; 4]) {
        let steps = (p1.0 - p0.0).abs().max((p1.1 - p0.1).abs()).ceil() as usize;
        if steps == 0 {
            self.put_px(p0.0.round() as isize, p0.1.round() as isize, color);
            return;
        }
        for s in 0..=steps {
            let u = s as f32 / steps as f32;
            let x = (p0.0 + (p1.0 - p0.0) * u).round() as isize;
            let y = (p0.1 + (p1.1 - p0.1) * u).round() as isize;
            for dy in -1..=1 {
                for dx in -1..=1 {
                    self.put_px(x + dx, y + dy, color);
                }
            }
        }
    }

    pub(super) fn draw_crosshair(&mut self, center: (f32, f32), radius: isize, color: [u8; 4]) {
        let ix = center.0.round() as isize;
        let iy = center.1.round() as isize;
        for d in -radius..=radius {
            self.put_px(ix + d, iy, color);
            self.put_px(ix, iy + d, color);
        }
    }
}
