use anyhow::{Result, bail};
use glam::{Mat3, Vec3};

use super::types::INK_FLAG;

/// Right-handed basis aligning local `+Z` toward `to - from` and local `+Y` toward `world_up`.
pub fn look_at_basis(from: Vec3, to: Vec3, world_up: Vec3) -> Result<Mat3> {
    if !from.is_finite() || !to.is_finite() || !world_up.is_finite() {
        bail!("look_at: arguments must be finite vectors");
    }
    let delta = to - from;
    let dist = delta.length();
    if dist < 1e-5 {
        bail!("look_at: `from` and `to` must be distinct");
    }
    let forward = delta / dist;
    let up_len = world_up.length();
    let mut up_ref = if up_len > 1e-5 {
        world_up / up_len
    } else {
        Vec3::Y
    };
    let mut right = up_ref.cross(forward);
    if right.length() < 1e-4 {
        up_ref = if forward.y.abs() < 0.9 {
            Vec3::Y
        } else {
            Vec3::X
        };
        right = up_ref.cross(forward);
    }
    let right = right.normalize();
    let up = forward.cross(right);
    Ok(Mat3::from_cols(right, up, forward))
}

/// Right-handed rotation basis helpers matching `cpp-motion-guide` conventions.
pub fn rx(angle: f32) -> Mat3 {
    let (s, c) = angle.sin_cos();
    Mat3::from_cols(Vec3::X, Vec3::new(0.0, c, s), Vec3::new(0.0, -s, c))
}

pub fn ry(angle: f32) -> Mat3 {
    let (s, c) = angle.sin_cos();
    Mat3::from_cols(Vec3::new(c, 0.0, -s), Vec3::Y, Vec3::new(s, 0.0, c))
}

pub fn rz(angle: f32) -> Mat3 {
    let (s, c) = angle.sin_cos();
    Mat3::from_cols(Vec3::new(c, s, 0.0), Vec3::new(-s, c, 0.0), Vec3::Z)
}

#[derive(Copy, Clone, Debug)]
pub struct Frame {
    pub origin: Vec3,
    pub basis: Mat3,
}

impl Default for Frame {
    fn default() -> Self {
        Self {
            origin: Vec3::ZERO,
            basis: Mat3::IDENTITY,
        }
    }
}

impl Frame {
    pub fn new(origin: Vec3, basis: Mat3) -> Self {
        Self { origin, basis }
    }

    pub fn transform_point(self, p: Vec3) -> Vec3 {
        self.origin + self.basis * p
    }

    pub fn at(self, offset: Vec3, rot: Mat3) -> Self {
        Self {
            origin: self.transform_point(offset),
            basis: self.basis * rot,
        }
    }
}

#[inline]
pub fn hex_to_rgb255(hex: u32) -> [f32; 3] {
    [
        ((hex >> 16) & 0xff) as f32,
        ((hex >> 8) & 0xff) as f32,
        (hex & 0xff) as f32,
    ]
}

pub fn pack_rgb(r: u32, g: u32, b: u32) -> u32 {
    ((r.min(255)) << 16) | ((g.min(255)) << 8) | b.min(255)
}

pub fn ink(color: u32) -> u32 {
    INK_FLAG | (color & 0x00ff_ffff)
}

pub fn noise_u32(mut i: u32) -> f32 {
    i ^= i >> 16;
    i = i.wrapping_mul(0x7feb_352d);
    i ^= i >> 15;
    i = i.wrapping_mul(0x846c_a68b);
    i ^= i >> 16;
    (i as f64 / 4_294_967_296.0) as f32
}

/// Smooth Hermite interpolation supporting inverted bounds (`edge0 > edge1`).
#[inline]
pub fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let diff = edge1 - edge0;
    if diff.abs() < 1e-6 {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = ((x - edge0) / diff).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Quadratic ease-in-out on `[0, 1]`.
#[inline]
pub fn ease_in_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        2.0 * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(2) * 0.5
    }
}

/// Analytical damped harmonic oscillator step response starting at 0 and settling at 1.
#[inline]
pub fn ease_spring(t: f32, stiffness: f32, damping: f32) -> f32 {
    if t <= 0.0 {
        return 0.0;
    }
    let k = stiffness.max(1.0);
    let c = damping.max(0.0);
    let w0 = k.sqrt();
    let zeta = c / (2.0 * w0);
    if zeta < 1.0 - 1e-4 {
        let wd = w0 * (1.0 - zeta * zeta).sqrt();
        1.0 - (-zeta * w0 * t).exp() * ((wd * t).cos() + (zeta * w0 / wd) * (wd * t).sin())
    } else if zeta > 1.0 + 1e-4 {
        let disc = (zeta * zeta - 1.0).sqrt();
        let r1 = -w0 * (zeta - disc);
        let r2 = -w0 * (zeta + disc);
        1.0 - (r2 * (r1 * t).exp() - r1 * (r2 * t).exp()) / (r2 - r1)
    } else {
        1.0 - (-w0 * t).exp() * (1.0 + w0 * t)
    }
}

/// Enumerate the 8 corners of an axis-aligned bounding box.
#[inline]
pub fn aabb_corners(min_v: Vec3, max_v: Vec3) -> [Vec3; 8] {
    [
        Vec3::new(min_v.x, min_v.y, min_v.z),
        Vec3::new(max_v.x, min_v.y, min_v.z),
        Vec3::new(min_v.x, max_v.y, min_v.z),
        Vec3::new(max_v.x, max_v.y, min_v.z),
        Vec3::new(min_v.x, min_v.y, max_v.z),
        Vec3::new(max_v.x, min_v.y, max_v.z),
        Vec3::new(min_v.x, max_v.y, max_v.z),
        Vec3::new(max_v.x, max_v.y, max_v.z),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smoothstep_normal_and_inverted() {
        assert!((smoothstep(0.0, 1.0, 0.0) - 0.0).abs() < 1e-6);
        assert!((smoothstep(0.0, 1.0, 0.5) - 0.5).abs() < 1e-6);
        assert!((smoothstep(0.0, 1.0, 1.0) - 1.0).abs() < 1e-6);
        assert!((smoothstep(1.0, 0.0, 0.25) - 0.84375).abs() < 1e-5);
        assert_eq!(smoothstep(2.0, 2.0, 1.9), 0.0);
        assert_eq!(smoothstep(2.0, 2.0, 2.0), 1.0);
    }

    #[test]
    fn ease_curves_and_aabb_corners() {
        assert!((ease_in_out(-1.0) - 0.0).abs() < 1e-6);
        assert!((ease_in_out(0.5) - 0.5).abs() < 1e-6);
        assert!((ease_in_out(2.0) - 1.0).abs() < 1e-6);
        assert_eq!(ease_spring(0.0, 180.0, 18.0), 0.0);
        assert!((ease_spring(1.0, 180.0, 18.0) - 1.0).abs() < 0.05);
        // Critical damping (zeta = 1.0) and overdamped branch.
        assert!((ease_spring(1.5, 100.0, 20.0) - 1.0).abs() < 0.01);
        assert!((ease_spring(2.0, 100.0, 40.0) - 1.0).abs() < 0.05);

        let corners = aabb_corners(Vec3::ZERO, Vec3::new(1.0, 2.0, 3.0));
        assert_eq!(corners[0], Vec3::ZERO);
        assert_eq!(corners[7], Vec3::new(1.0, 2.0, 3.0));
    }
}
