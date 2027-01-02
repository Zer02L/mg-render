//! PNG inspection utilities: I/O, HUD overlays, pixel diffing, quad-view, contact sheets, cut strips, and temporal auditing.

mod audit;
mod diff;
mod exr;
mod geom_lint;
mod hud;
mod png_io;
mod sheets;

pub use audit::{TemporalAuditReport, TemporalAuditor};
pub use diff::diff_pngs;
pub use exr::{encode_exr_rgba_f16, f32_to_f16_bits, write_exr_from_rgba8, write_exr_rgba_f16};
pub use geom_lint::{GeometryLintFinding, dedup_findings, lint_frame_geometry};
pub use hud::draw_hud_label;
pub use png_io::{read_png_rgba, resize_rgba, write_png_rgba};
pub use sheets::{ContactSheetCollector, CutStripCollector, SheetMode, write_quad_view_png};
