//! Small, dependency-free easing helpers. Every curve maps `0..=1` to
//! `0..=1` (input is clamped), with `f(0) = 0` and `f(1) = 1`.

use std::f64::consts::PI;

/// An easing curve, so styles can store one in their configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Easing {
    Linear,
    /// Gentle start and end (cosine). Good for cross-fades.
    #[default]
    InOutSine,
    /// Stronger start and end (cubic).
    InOutCubic,
    /// Fast start, slow end (cubic).
    OutCubic,
    /// Slow start, fast end (quadratic).
    InQuad,
}

impl Easing {
    pub fn apply(self, t: f64) -> f64 {
        let t = clamp01(t);
        match self {
            Self::Linear => t,
            Self::InOutSine => -((PI * t).cos() - 1.0) / 2.0,
            Self::InOutCubic => {
                if t < 0.5 {
                    4.0 * t * t * t
                } else {
                    1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
                }
            }
            Self::OutCubic => 1.0 - (1.0 - t).powi(3),
            Self::InQuad => t * t,
        }
    }
}

/// Clamps `t` to `0..=1` (NaN becomes 0).
pub fn clamp01(t: f64) -> f64 {
    if t.is_nan() {
        0.0
    } else {
        t.clamp(0.0, 1.0)
    }
}

/// Linear interpolation.
pub fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

/// Progress (`0..=1`) of an animation that starts at `start` and lasts
/// `duration` seconds, at time `now`. A non-positive duration is complete.
pub fn progress(now: f64, start: f64, duration: f64) -> f64 {
    if duration <= 0.0 {
        1.0
    } else {
        clamp01((now - start) / duration)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Easing; 5] = [
        Easing::Linear,
        Easing::InOutSine,
        Easing::InOutCubic,
        Easing::OutCubic,
        Easing::InQuad,
    ];

    #[test]
    fn endpoints_are_exact() {
        for e in ALL {
            assert!(e.apply(0.0).abs() < 1e-12, "{e:?}");
            assert!((e.apply(1.0) - 1.0).abs() < 1e-12, "{e:?}");
        }
    }

    #[test]
    fn curves_are_monotonic_and_bounded() {
        for e in ALL {
            let mut last = 0.0;
            for i in 0..=1000 {
                let v = e.apply(f64::from(i) / 1000.0);
                assert!((0.0..=1.0).contains(&v), "{e:?} out of range: {v}");
                assert!(v + 1e-12 >= last, "{e:?} not monotonic at {i}");
                last = v;
            }
        }
    }

    #[test]
    fn symmetric_curves_hit_half() {
        assert!((Easing::InOutSine.apply(0.5) - 0.5).abs() < 1e-12);
        assert!((Easing::InOutCubic.apply(0.5) - 0.5).abs() < 1e-12);
    }

    #[test]
    fn input_is_clamped() {
        for e in ALL {
            assert_eq!(e.apply(-3.0), e.apply(0.0));
            assert_eq!(e.apply(7.0), e.apply(1.0));
            assert_eq!(e.apply(f64::NAN), 0.0);
        }
    }

    #[test]
    fn progress_and_lerp() {
        assert_eq!(progress(5.0, 4.0, 2.0), 0.5);
        assert_eq!(progress(1.0, 4.0, 2.0), 0.0);
        assert_eq!(progress(9.0, 4.0, 2.0), 1.0);
        assert_eq!(progress(4.0, 4.0, 0.0), 1.0);
        assert_eq!(lerp(10.0, 20.0, 0.25), 12.5);
    }
}
