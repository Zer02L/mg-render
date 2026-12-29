//! Stateless analytical particles (`O(1)` seek, deterministic across `--jobs` and `--still`).
//! Each particle position is computed purely from `(seed, index, time)` with ballistic gravity,
//! linear drag, and divergence-free curl-like harmonic turbulence — zero simulation state.

use anyhow::{Result, bail};
use glam::{Mat3, Vec3};

use super::{SceneData, noise_u32};

pub const MAX_PARTICLES_PER_CALL: usize = 4_000;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum ParticleShape {
    #[default]
    Box,
    Streak,
}

impl ParticleShape {
    pub fn parse(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "box" | "cube" | "spark" => Ok(Self::Box),
            "streak" | "line" | "rain" => Ok(Self::Streak),
            other => bail!("invalid particle shape {other:?}; expected \"box\" or \"streak\""),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ParticleSpec {
    pub time: f32,
    pub count: usize,
    pub seed: u32,
    pub origin: Vec3,
    pub box_extent: Vec3,
    pub velocity: Vec3,
    pub spread: f32,
    pub gravity: f32,
    pub drag: f32,
    pub curl: f32,
    pub life: f32,
    pub size: f32,
    pub color: u32,
    pub color_end: Option<u32>,
    pub shape: ParticleShape,
}

impl Default for ParticleSpec {
    fn default() -> Self {
        Self {
            time: 0.0,
            count: 64,
            seed: 42,
            origin: Vec3::ZERO,
            box_extent: Vec3::new(1.0, 0.2, 1.0),
            velocity: Vec3::new(0.0, 2.5, 0.0),
            spread: 1.2,
            gravity: -4.5,
            drag: 0.15,
            curl: 0.35,
            life: 2.0,
            size: 0.06,
            color: 0x00ff_c857,
            color_end: None,
            shape: ParticleShape::Box,
        }
    }
}

#[inline]
fn rand01(seed: u32, salt: u32) -> f32 {
    noise_u32(seed.wrapping_add(salt.wrapping_mul(0x9e37_79b9)))
}

#[inline]
fn lerp_hex(a: u32, b: u32, t: f32) -> u32 {
    let ink_bit = a & 0x0100_0000;
    let u = t.clamp(0.0, 1.0);
    let mix_c = |shift: u32| -> u32 {
        let ca = ((a >> shift) & 255) as f32;
        let cb = ((b >> shift) & 255) as f32;
        (ca + (cb - ca) * u).round().clamp(0.0, 255.0) as u32
    };
    ink_bit | (mix_c(16) << 16) | (mix_c(8) << 8) | mix_c(0)
}

#[inline]
fn curl_offset(p: Vec3, t: f32, amp: f32, phase: f32) -> Vec3 {
    if amp.abs() <= 1e-5 {
        return Vec3::ZERO;
    }
    let f = 1.7;
    Vec3::new(
        (p.y * f + t * 1.9 + phase).sin() * (p.z * f * 0.7 - t * 1.3).cos(),
        (p.z * f + t * 1.5 - phase).sin() * 0.5,
        (p.x * f - t * 1.7 + phase).cos() * (p.y * f * 0.8 + t * 1.1).sin(),
    ) * amp
}

impl SceneData {
    /// Emit stateless analytical particles as direct triangles (deterministic, `O(1)` seek,
    /// full GPU + `--cpu-raster` parity).
    pub fn emit_particles(&mut self, spec: &ParticleSpec) -> Result<()> {
        if spec.count == 0 {
            return Ok(());
        }
        if spec.count > MAX_PARTICLES_PER_CALL {
            bail!(
                "scene:particles count {} exceeds max {MAX_PARTICLES_PER_CALL}",
                spec.count
            );
        }
        let life = spec.life.max(0.05);
        let base_size = spec.size.clamp(0.002, 4.0);
        let g = Vec3::new(0.0, spec.gravity, 0.0);
        let drag = spec.drag.max(0.0);

        let eval_pos = |idx: u32, p_seed: u32, age: f32| -> (Vec3, Vec3) {
            let spawn = Vec3::new(
                (rand01(p_seed, 1) - 0.5) * spec.box_extent.x,
                (rand01(p_seed, 2) - 0.5) * spec.box_extent.y,
                (rand01(p_seed, 3) - 0.5) * spec.box_extent.z,
            );
            let jitter = Vec3::new(
                rand01(p_seed, 4) - 0.5,
                rand01(p_seed, 5) - 0.5,
                rand01(p_seed, 6) - 0.5,
            ) * (2.0 * spec.spread);
            let v0 = spec.velocity + jitter;
            let eff_t = if drag > 1e-4 {
                (1.0 - (-drag * age).exp()) / drag
            } else {
                age
            };
            let base_p = spec.origin + spawn + v0 * eff_t + 0.5 * g * age * age;
            let phase = (idx as f32) * 0.618_034 + rand01(p_seed, 7) * std::f32::consts::TAU;
            let c_off = curl_offset(base_p, age, spec.curl * (age / life).min(1.0), phase);
            let vel = v0 * (-drag * age).exp() + g * age;
            (base_p + c_off, vel)
        };

        for i in 0..spec.count {
            let idx = i as u32;
            let p_seed = spec
                .seed
                .wrapping_mul(747_796_405)
                .wrapping_add(idx.wrapping_mul(2_891_336_453));
            let phase0 = rand01(p_seed, 0);
            let age = (spec.time / life + phase0).rem_euclid(1.0) * life;
            let u = (age / life).clamp(0.0, 1.0);
            let (p, vel) = eval_pos(idx, p_seed, age);
            if !p.is_finite() {
                continue;
            }
            let scale_u = (u * 5.0).min(1.0) * (1.0 - u * 0.85).max(0.08);
            let sz = base_size * scale_u;
            let col = match spec.color_end {
                Some(end) => lerp_hex(spec.color, end, u),
                None => spec.color,
            };

            match spec.shape {
                ParticleShape::Box => {
                    let h = sz * 0.5;
                    // Emit compact axis-aligned octahedron (8 tris) for crisp 3D silhouettes.
                    let top = p + Vec3::new(0.0, h, 0.0);
                    let bot = p + Vec3::new(0.0, -h, 0.0);
                    let px = p + Vec3::new(h, 0.0, 0.0);
                    let nx = p + Vec3::new(-h, 0.0, 0.0);
                    let pz = p + Vec3::new(0.0, 0.0, h);
                    let nz = p + Vec3::new(0.0, 0.0, -h);
                    self.tri(top, px, pz, col)?;
                    self.tri(top, pz, nx, col)?;
                    self.tri(top, nx, nz, col)?;
                    self.tri(top, nz, px, col)?;
                    self.tri(bot, pz, px, col)?;
                    self.tri(bot, nx, pz, col)?;
                    self.tri(bot, nz, nx, col)?;
                    self.tri(bot, px, nz, col)?;
                }
                ParticleShape::Streak => {
                    let dir = vel.normalize_or_zero();
                    let dir = if dir.length_squared() < 1e-4 {
                        Vec3::NEG_Y
                    } else {
                        dir
                    };
                    let ref_up = if dir.y.abs() > 0.9 { Vec3::X } else { Vec3::Y };
                    let side = dir.cross(ref_up).normalize_or_zero() * (sz * 0.35);
                    let up = side.cross(dir).normalize_or_zero() * (sz * 0.35);
                    let tail = p - dir * (sz * 4.5 + vel.length() * 0.025);
                    let basis = Mat3::from_cols(side, up, dir);
                    let _ = basis;
                    self.quad(tail - side, tail + side, p + side, p - side, col)?;
                    self.quad(tail - up, tail + up, p + up, p - up, col)?;
                }
            }
        }
        Ok(())
    }
}
