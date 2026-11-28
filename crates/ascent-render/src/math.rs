//! Small f32 vector/matrix kit. Descent's world is left-handed: x right, y up, z forward.
//! Only `+ - * /` and a software square root are used, so this compiles to plain x87
//! code on the Pentium and needs nothing from `std`.

use core::ops::{Add, Mul, Neg, Sub};

use ascent_formats::level::Fix;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

pub const fn vec3(x: f32, y: f32, z: f32) -> Vec3 {
    Vec3 { x, y, z }
}

/// 16.16 fixed to f32 (one Descent world unit = 1.0).
pub fn fix_to_f32(f: Fix) -> f32 {
    f as f32 * (1.0 / 65536.0)
}

impl Vec3 {
    pub const ZERO: Vec3 = vec3(0.0, 0.0, 0.0);

    pub fn from_fix(v: [Fix; 3]) -> Self {
        vec3(fix_to_f32(v[0]), fix_to_f32(v[1]), fix_to_f32(v[2]))
    }
    pub fn dot(self, o: Vec3) -> f32 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }
    /// The usual component formula. In Descent's left-handed frame, `cross(x, y) = z`
    /// still holds; only the visual "handedness" differs.
    pub fn cross(self, o: Vec3) -> Vec3 {
        vec3(
            self.y * o.z - self.z * o.y,
            self.z * o.x - self.x * o.z,
            self.x * o.y - self.y * o.x,
        )
    }
    pub fn scale(self, s: f32) -> Vec3 {
        vec3(self.x * s, self.y * s, self.z * s)
    }
    pub fn len_sq(self) -> f32 {
        self.dot(self)
    }
    pub fn len(self) -> f32 {
        sqrt(self.len_sq())
    }
    /// Unit vector, or zero for a (near) zero input.
    pub fn normalized(self) -> Vec3 {
        let l = self.len();
        if l > 1e-12 {
            self.scale(1.0 / l)
        } else {
            Vec3::ZERO
        }
    }
    pub fn lerp(self, o: Vec3, t: f32) -> Vec3 {
        self + (o - self).scale(t)
    }
}

impl Add for Vec3 {
    type Output = Vec3;
    fn add(self, o: Vec3) -> Vec3 {
        vec3(self.x + o.x, self.y + o.y, self.z + o.z)
    }
}
impl Sub for Vec3 {
    type Output = Vec3;
    fn sub(self, o: Vec3) -> Vec3 {
        vec3(self.x - o.x, self.y - o.y, self.z - o.z)
    }
}
impl Neg for Vec3 {
    type Output = Vec3;
    fn neg(self) -> Vec3 {
        vec3(-self.x, -self.y, -self.z)
    }
}
impl Mul<f32> for Vec3 {
    type Output = Vec3;
    fn mul(self, s: f32) -> Vec3 {
        self.scale(s)
    }
}

/// Orientation matrix stored as rows `r` (right), `u` (up), `f` (forward), like
/// Descent's `vms_matrix`. Rotating a world vector into the frame is `m * v`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mat3 {
    pub r: Vec3,
    pub u: Vec3,
    pub f: Vec3,
}

impl Mat3 {
    pub const IDENTITY: Mat3 = Mat3 {
        r: vec3(1.0, 0.0, 0.0),
        u: vec3(0.0, 1.0, 0.0),
        f: vec3(0.0, 0.0, 1.0),
    };

    pub fn from_fix(m: [[Fix; 3]; 3]) -> Self {
        Mat3 {
            r: Vec3::from_fix(m[0]),
            u: Vec3::from_fix(m[1]),
            f: Vec3::from_fix(m[2]),
        }
    }

    /// World vector into this frame's coordinates (x along r, y along u, z along f).
    pub fn transform(&self, v: Vec3) -> Vec3 {
        vec3(self.r.dot(v), self.u.dot(v), self.f.dot(v))
    }

    /// Frame looking along `forward` with `up_hint` roughly up (Descent's
    /// `vm_vector_2_matrix`). Left-handed: `r = up x f`, `u = f x r`.
    pub fn look_along(forward: Vec3, up_hint: Vec3) -> Self {
        let f = forward.normalized();
        let mut r = up_hint.cross(f).normalized();
        if r.len_sq() < 0.5 {
            // up_hint parallel to forward: pick any perpendicular.
            let alt = if f.y.abs() < 0.9 {
                vec3(0.0, 1.0, 0.0)
            } else {
                vec3(0.0, 0.0, 1.0)
            };
            r = alt.cross(f).normalized();
        }
        let u = f.cross(r);
        Mat3 { r, u, f }
    }
}

/// Square root without `std`. On 32-bit x86 (the Win95 build) the x87 `fsqrt`
/// instruction: exactly rounded, ~70 cycles on a Pentium against ~130 for the three
/// Newton steps' divides below.
#[cfg(target_arch = "x86")]
pub fn sqrt(x: f32) -> f32 {
    if x <= 0.0 || x.is_nan() {
        return 0.0;
    }
    let mut y = x;
    // SAFETY: loads, roots and stores one f32 through a valid pointer; the x87 stack is
    // left as it was (st(0) declared clobbered).
    unsafe {
        core::arch::asm!(
            "fld dword ptr [{p}]",
            "fsqrt",
            "fstp dword ptr [{p}]",
            p = in(reg) &mut y,
            out("st(0)") _,
            options(nostack),
        );
    }
    y
}

/// Square root without `std`: bit-trick estimate refined by Newton steps. Exact to f32
/// rounding for the magnitudes the renderer uses (setup only, never per pixel).
#[cfg(not(target_arch = "x86"))]
pub fn sqrt(x: f32) -> f32 {
    if x <= 0.0 || x.is_nan() {
        return 0.0;
    }
    if x.is_infinite() {
        return x;
    }
    let mut y = f32::from_bits((x.to_bits() >> 1) + 0x1FBD_1DF5);
    for _ in 0..3 {
        y = 0.5 * (y + x / y);
    }
    y
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqrt_is_accurate() {
        for &x in &[1e-6f32, 0.25, 1.0, 2.0, 10.0, 12345.0, 1e9] {
            let s = sqrt(x);
            assert!(((s * s - x) / x).abs() < 1e-5, "{x}: {s}");
        }
        assert_eq!(sqrt(0.0), 0.0);
        assert_eq!(sqrt(-1.0), 0.0);
    }

    #[test]
    fn cross_and_frames() {
        let x = vec3(1.0, 0.0, 0.0);
        let y = vec3(0.0, 1.0, 0.0);
        assert_eq!(x.cross(y), vec3(0.0, 0.0, 1.0));
        let m = Mat3::look_along(vec3(0.0, 0.0, 5.0), y);
        assert_eq!(m, Mat3::IDENTITY);
        // Looking down +x with y up: right becomes -z in a left-handed frame.
        let m = Mat3::look_along(x, y);
        assert!((m.r - vec3(0.0, 0.0, -1.0)).len() < 1e-6);
        assert!((m.transform(vec3(2.0, 0.0, 0.0)) - vec3(0.0, 0.0, 2.0)).len() < 1e-6);
    }

    #[test]
    fn fixed_conversion() {
        assert_eq!(fix_to_f32(0x18000), 1.5);
        assert_eq!(Vec3::from_fix([-65536, 0, 32768]), vec3(-1.0, 0.0, 0.5));
    }
}
