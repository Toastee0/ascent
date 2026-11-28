//! Trigonometry and frame rotations without `std` (x87-friendly f32 polynomials).

use ascent_render::math::{Mat3, Vec3};

pub const PI: f32 = core::f32::consts::PI;
pub const TAU: f32 = 2.0 * PI;

/// `(sin x, cos x)`, accurate to ~1e-6 for any finite `x`.
pub fn sin_cos(x: f32) -> (f32, f32) {
    // Reduce to [-pi, pi], then to [-pi/2, pi/2] with the cosine's sign flipped.
    let k = (x * (1.0 / TAU) + if x >= 0.0 { 0.5 } else { -0.5 }) as i32 as f32;
    let mut r = x - k * TAU;
    let mut csign = 1.0;
    if r > PI * 0.5 {
        r = PI - r;
        csign = -1.0;
    } else if r < -PI * 0.5 {
        r = -PI - r;
        csign = -1.0;
    }
    let r2 = r * r;
    let s = r * (1.0 + r2 * (-1.0 / 6.0 + r2 * (1.0 / 120.0 + r2 * (-1.0 / 5040.0 + r2 * (1.0 / 362_880.0)))));
    let c = 1.0 + r2 * (-0.5 + r2 * (1.0 / 24.0 + r2 * (-1.0 / 720.0 + r2 * (1.0 / 40320.0 - r2 * (1.0 / 3_628_800.0)))));
    (s, c * csign)
}

/// `atan2(y, x)` to ~1e-5 rad.
pub fn atan2(y: f32, x: f32) -> f32 {
    if x == 0.0 && y == 0.0 {
        return 0.0;
    }
    let (ax, ay) = (x.abs(), y.abs());
    let (a, swap) = if ay > ax { (ax / ay, true) } else { (ay / ax, false) };
    // atan on [0, 1]: odd minimax polynomial.
    let s = a * a;
    let mut r = a * (0.999_866 + s * (-0.330_299_5 + s * (0.180_141 + s * (-0.085_133 + s * 0.020_835_1))));
    if swap {
        r = PI * 0.5 - r;
    }
    if x < 0.0 {
        r = PI - r;
    }
    if y < 0.0 {
        -r
    } else {
        r
    }
}

/// Rotates a frame about its own axes, in this order: pitch about `r` (nose down for
/// `pitch > 0`), heading about `u` (nose right for `yaw > 0`), bank about `f` (right
/// wing down for `bank > 0`). Angles in radians. The result is re-orthonormalised.
pub fn rotate_local(m: &Mat3, pitch: f32, yaw: f32, bank: f32) -> Mat3 {
    let (mut r, mut u, mut f) = (m.r, m.u, m.f);
    if pitch != 0.0 {
        let (s, c) = sin_cos(pitch);
        let nf = f * c - u * s;
        u = u * c + f * s;
        f = nf;
    }
    if yaw != 0.0 {
        let (s, c) = sin_cos(yaw);
        let nf = f * c + r * s;
        r = r * c - f * s;
        f = nf;
    }
    if bank != 0.0 {
        let (s, c) = sin_cos(bank);
        let nr = r * c - u * s;
        u = u * c + r * s;
        r = nr;
    }
    let _ = r;
    Mat3::look_along(f, u)
}

/// Signed bank angle that rotates `m.u` onto `target_up` (projected on the plane
/// perpendicular to `m.f`), in the `rotate_local` bank convention.
pub fn bank_to(m: &Mat3, target_up: Vec3) -> f32 {
    atan2(target_up.dot(m.r), target_up.dot(m.u))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ascent_render::math::vec3;

    #[test]
    fn trig() {
        let mut x = -20.0f32;
        while x < 20.0 {
            let (s, c) = sin_cos(x);
            let (rs, rc) = ((x as f64).sin() as f32, (x as f64).cos() as f32);
            assert!((s - rs).abs() < 2e-5 && (c - rc).abs() < 2e-5, "{x}: {s} {c}");
            x += 0.0137;
        }
        for &(y, xx) in &[(1.0f32, 2.0f32), (-1.0, 0.5), (3.0, -1.0), (-2.0, -2.0), (0.0, -1.0), (1.0, 0.0)] {
            assert!((atan2(y, xx) - (y as f64).atan2(xx as f64) as f32).abs() < 1e-4, "{y} {xx}");
        }
    }

    #[test]
    fn rotations_follow_descent_signs() {
        let m = Mat3::IDENTITY;
        let p = rotate_local(&m, 0.1, 0.0, 0.0);
        assert!(p.f.y < 0.0, "pitch > 0 is nose down");
        let y = rotate_local(&m, 0.0, 0.1, 0.0);
        assert!(y.f.x > 0.0, "yaw > 0 turns right");
        let b = rotate_local(&m, 0.0, 0.0, 0.1);
        assert!(b.r.y < 0.0, "bank > 0 is right wing down");
        assert!((bank_to(&b, vec3(0.0, 1.0, 0.0)) + 0.1).abs() < 1e-4);
    }
}
