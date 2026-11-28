//! Descent-style 3D sound placement (`digi_get_sound_loc` in the Descent source).
//!
//! - Audible range is `max_distance * 1.25` ("make all sounds travel 1.25 times as
//!   far"); Descent's default `max_distance` is 256 units (`F1_0 * 256`).
//! - Volume falls off linearly: `max_volume - distance / (1.25 * max_distance)`; the
//!   sound is culled at 0. Descent measures `distance` along the segment graph
//!   (`find_connected_distance`); pass that via [`locate_with_distance`] if the engine
//!   has it, otherwise [`locate`] uses the straight-line distance.
//! - Pan is `(cos(angle between the listener's right vector and the direction to the
//!   sound) + 1) / 2`, i.e. `(dot(right, dir) + 1) / 2`: 1 = hard right, 0 = hard left,
//!   0.5 = straight ahead/behind/above.

/// Descent's default audible distance for object/wall sounds (world units).
pub const DEFAULT_MAX_DISTANCE: f32 = 256.0;

/// Where the player's ears are: position and the ship's right vector (`orient.rvec`,
/// unit length). Descent's frame is left-handed (x right, y up, z forward).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Listener {
    pub pos: [f32; 3],
    pub right: [f32; 3],
}

impl Default for Listener {
    fn default() -> Self {
        Listener { pos: [0.0; 3], right: [1.0, 0.0, 0.0] }
    }
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// `sqrt` without `std`: bit-trick estimate plus Newton steps (exact to f32 rounding
/// for the magnitudes used here).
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

/// Volume (0..=max_volume) and pan (0..=1) of a sound at `src`, or `None` if inaudible.
pub fn locate(l: &Listener, src: [f32; 3], max_volume: f32, max_distance: f32) -> Option<(f32, f32)> {
    let d = sub(src, l.pos);
    locate_with_distance(l, src, sqrt(dot(d, d)), max_volume, max_distance)
}

/// As [`locate`], with the engine's (path) distance to the sound.
pub fn locate_with_distance(l: &Listener, src: [f32; 3], distance: f32, max_volume: f32, max_distance: f32) -> Option<(f32, f32)> {
    let range = max_distance * 1.25;
    if distance.is_nan() || distance >= range {
        return None;
    }
    let vol = max_volume - distance / range;
    if vol <= 0.0 {
        return None;
    }
    let d = sub(src, l.pos);
    let len = sqrt(dot(d, d));
    let pan = if len > 1e-6 { (dot(l.right, d) / len + 1.0) * 0.5 } else { 0.5 };
    Some((vol, pan.clamp(0.0, 1.0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn falloff_and_pan() {
        let l = Listener { pos: [10.0, 0.0, 0.0], right: [1.0, 0.0, 0.0] };
        // On top of the listener: full volume, centred.
        let (v, p) = locate(&l, [10.0, 0.0, 0.0], 1.0, 256.0).unwrap();
        assert!(close(v, 1.0) && close(p, 0.5));
        // 160 units to the right: 1 - 160/320 = 0.5, hard right.
        let (v, p) = locate(&l, [170.0, 0.0, 0.0], 1.0, 256.0).unwrap();
        assert!(close(v, 0.5) && close(p, 1.0), "{v} {p}");
        // To the left.
        let (_, p) = locate(&l, [-50.0, 0.0, 0.0], 1.0, 256.0).unwrap();
        assert!(close(p, 0.0));
        // Ahead (z): centred.
        let (_, p) = locate(&l, [10.0, 0.0, 100.0], 1.0, 256.0).unwrap();
        assert!(close(p, 0.5));
        // 45 degrees right-ahead: (cos 45 + 1) / 2.
        let (_, p) = locate(&l, [110.0, 0.0, 100.0], 1.0, 256.0).unwrap();
        assert!(close(p, (core::f32::consts::FRAC_1_SQRT_2 + 1.0) / 2.0));
        // Beyond 1.25 * max_distance: culled.
        assert!(locate(&l, [10.0, 0.0, 321.0], 1.0, 256.0).is_none());
        // A quiet source dies sooner.
        assert!(locate(&l, [10.0, 0.0, 200.0], 0.5, 256.0).is_none());
    }

    #[test]
    fn sqrt_is_accurate() {
        for x in [1e-3f32, 0.5, 2.0, 100.0, 65536.0, 1e7] {
            let s = sqrt(x);
            assert!((s * s - x).abs() <= x * 1e-6, "{x}");
        }
    }
}
