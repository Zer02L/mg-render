//! PNG inspection utilities: I/O, HUD overlays, pixel diffing, quad-view, contact sheets, and cut strips.

mod diff;
mod hud;
mod png_io;
mod sheets;

pub use diff::diff_pngs;
pub use png_io::{read_png_rgba, resize_rgba, write_png_rgba};
pub use sheets::{ContactSheetCollector, CutStripCollector, SheetMode, write_quad_view_png};
