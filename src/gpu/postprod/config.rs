use anyhow::{Result, bail};
use bytemuck::{Pod, Zeroable};
use clap::ValueEnum;

use crate::gpu::readback::RING_SIZE;
use crate::postprod::{CubeLut, LutSpace};

pub const MAX_POSTPROD_PASSES: usize = 8;

pub(super) const POST_LUT_WGSL: &str = include_str!("../../shader/post_lut.wgsl");
pub(super) const POST_MASK_COMPOSITE_WGSL: &str =
    include_str!("../../shader/post_mask_composite.wgsl");
pub(super) const POST_WIPE_WGSL: &str = include_str!("../../shader/post_wipe.wgsl");
pub(super) const POST_HISTORY_BLIT_WGSL: &str = include_str!("../../shader/post_history_blit.wgsl");

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum MaskMode {
    #[default]
    Auto,
    Composite,
    Shader,
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub enum WipeMode {
    Static(f32),
    Sweep,
}

impl WipeMode {
    pub fn parse(s: &str) -> Result<Self> {
        let trimmed = s.trim();
        if trimmed.eq_ignore_ascii_case("sweep") {
            return Ok(Self::Sweep);
        }
        let x: f32 = trimmed.parse().map_err(|_| {
            anyhow::anyhow!(
                "invalid --wipe value {trimmed:?}; expected \"sweep\" or a float in 0..=1"
            )
        })?;
        if !x.is_finite() || !(0.0..=1.0).contains(&x) {
            bail!("--wipe split position must be in 0.0..=1.0 (got {x})");
        }
        Ok(Self::Static(x))
    }

    pub fn split_x(self, clip_frame_idx: usize, total_frames: usize) -> f32 {
        match self {
            Self::Static(x) => x,
            Self::Sweep => {
                if total_frames <= 1 {
                    0.5
                } else {
                    let u = clip_frame_idx as f32 / (total_frames - 1) as f32;
                    0.5 - 0.4 * (std::f32::consts::TAU * u).cos()
                }
            }
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::Static(x) => format!("{x:.3}"),
            Self::Sweep => "sweep".to_string(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct LutPassConfig {
    pub lut: CubeLut,
    pub mix: f32,
    pub space: LutSpace,
}

#[derive(Copy, Clone, Debug)]
pub struct MaskCompositeConfig {
    pub feather_px: f32,
    pub show_mask: bool,
}

#[derive(Clone, Debug, Default)]
pub struct PostprodExtras {
    pub lut: Option<LutPassConfig>,
    pub mask_composite: Option<MaskCompositeConfig>,
    pub wipe: Option<WipeMode>,
}

impl PostprodExtras {
    pub fn pass_count(&self) -> usize {
        usize::from(self.lut.is_some())
            + usize::from(self.mask_composite.is_some())
            + usize::from(self.wipe.is_some())
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub(super) struct LutUniforms {
    pub(super) domain_min_size: [f32; 4],
    pub(super) domain_max_mix: [f32; 4],
    pub(super) flags: [f32; 4],
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub(super) struct MaskUniforms {
    pub(super) resolution: [f32; 4],
    pub(super) params: [f32; 4],
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub(super) struct WipeUniforms {
    pub(super) resolution: [f32; 4],
    pub(super) params: [f32; 4],
}

const _: () = assert!(std::mem::size_of::<LutUniforms>() == 48);
const _: () = assert!(std::mem::size_of::<MaskUniforms>() == 32);
const _: () = assert!(std::mem::size_of::<WipeUniforms>() == 32);

/// Specification for one fullscreen fragment pass inside `PostprodRenderer` or inline `render`.
#[derive(Clone, Debug)]
pub struct PostPassSpec {
    pub wgsl: String,
    pub uses_orig_tex: bool,
    pub uses_depth_tex: bool,
    pub uses_normal_tex: bool,
    pub uses_matte_tex: bool,
    pub uses_prev_tex: bool,
    pub scale_div: u32,
}

impl PostPassSpec {
    pub fn uses_gbuffer(&self) -> bool {
        self.uses_depth_tex || self.uses_normal_tex || self.uses_matte_tex
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum TexId {
    Orig,
    PingFull,
    PongFull,
    PingHalf,
    PongHalf,
}

pub(super) struct PostPass {
    pub(super) pipeline: wgpu::RenderPipeline,
    pub(super) dst: TexId,
    pub(super) bgs: [wgpu::BindGroup; RING_SIZE],
}
