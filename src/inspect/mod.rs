//! PNG inspection utilities: I/O, HUD overlays, pixel diffing, quad-view, contact sheets, cut strips, and temporal auditing.

mod audit;
mod diff;
mod hud;
mod png_io;
mod sheets;

pub use audit::{TemporalAuditReport, TemporalAuditor};
pub use diff::diff_pngs;
pub use hud::draw_hud_label;
pub use png_io::{read_png_rgba, resize_rgba, write_png_rgba};
pub use sheets::{ContactSheetCollector, CutStripCollector, SheetMode, write_quad_view_png};
