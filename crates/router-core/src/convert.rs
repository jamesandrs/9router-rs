//! Float-to-integer conversions with recorded semantics.
//!
//! Two families exist in the ported code and they differ exactly
//! where it matters — `NaN` and out-of-range inputs:
//!
//! - [`go_int64`] replicates Go's `int64(float64)` on
//!   `amd64`/`arm64` (the recorded 9router-go behavior):
//!   truncation toward zero in range, `i64::MIN` (the indefinite
//!   value) for `NaN` and anything out of range.
//! - [`saturating_int64`] / [`saturating_u64`] replicate Rust's
//!   `as` casts: truncation toward zero in range, saturation at
//!   the target bounds, `NaN` to zero.
//!
//! Both are implemented by decomposing the `f64` bit pattern
//! (sign, exponent, mantissa) instead of casting, so no
//! `cast_possible_truncation` / `cast_sign_loss` suppression is
//! needed anywhere, including here.

/// 2^63 as `f64`: the first magnitude outside `i64` range.
const I64_LIMIT: f64 = 9_223_372_036_854_775_808.0;
/// 2^64 as `f64`: the first magnitude outside `u64` range.
const U64_LIMIT: f64 = 18_446_744_073_709_551_616.0;

/// Truncated magnitude of a finite `f` with `1.0 <= |f| < 2^64`,
/// from the IEEE-754 bit pattern: the 53-bit mantissa (implicit
/// leading bit restored) scaled by the unbiased exponent.
fn trunc_magnitude(f: f64) -> u64 {
    let bits = f.to_bits();
    let exponent = i32::try_from((bits >> 52) & 0x7ff).unwrap_or(0) - 1023;
    let mantissa = (1_u64 << 52) | (bits & ((1_u64 << 52) - 1));
    if exponent >= 52 {
        // |f| < 2^64 bounds the shift to 11, so this cannot
        // overflow: mantissa < 2^53, shifted result < 2^64.
        let shift = u32::try_from(exponent - 52).unwrap_or(0);
        mantissa << shift
    } else {
        // |f| >= 1.0 bounds the exponent below at 0.
        let shift = u32::try_from(52 - exponent).unwrap_or(52);
        mantissa >> shift
    }
}

/// Signed truncation for finite `f` with `|f| < 2^63`, plus the
/// exact `-2^63` boundary (`i64::MIN`).
fn signed_trunc(f: f64) -> i64 {
    if f.abs() < 1.0 {
        return 0;
    }
    let magnitude = trunc_magnitude(f);
    if f.is_sign_negative() {
        if magnitude == 1_u64 << 63 {
            i64::MIN
        } else {
            -i64::try_from(magnitude).unwrap_or(i64::MAX)
        }
    } else {
        i64::try_from(magnitude).unwrap_or(i64::MAX)
    }
}

/// Go `int64(float64)` on 64-bit platforms: truncation toward
/// zero in range, `i64::MIN` for `NaN` and out-of-range values
/// (including `+inf`; `-inf` is out of range too and also maps
/// to `i64::MIN`, matching the indefinite result).
#[must_use]
pub fn go_int64(f: f64) -> i64 {
    if f.is_nan() || f >= I64_LIMIT || f < -I64_LIMIT {
        i64::MIN
    } else {
        signed_trunc(f)
    }
}

/// Rust `f as i64` semantics without a cast: truncation toward
/// zero in range, saturation at `i64::MIN`/`i64::MAX`, and
/// `NaN` to zero.
#[must_use]
pub fn saturating_int64(f: f64) -> i64 {
    if f.is_nan() {
        0
    } else if f >= I64_LIMIT {
        i64::MAX
    } else if f <= -I64_LIMIT {
        i64::MIN
    } else {
        signed_trunc(f)
    }
}

/// Rust `f as u64` semantics without a cast: truncation toward
/// zero in range, saturation at `0`/`u64::MAX`, and `NaN` to
/// zero.
#[must_use]
pub fn saturating_u64(f: f64) -> u64 {
    if f.is_nan() || f < 1.0 {
        // NaN, negatives, and |f| < 1 all truncate/saturate to 0.
        0
    } else if f >= U64_LIMIT {
        u64::MAX
    } else {
        trunc_magnitude(f)
    }
}

#[cfg(test)]
mod tests {
    use super::{go_int64, saturating_int64, saturating_u64};

    /// Largest `f64` below 2^63 (spacing there is 1024).
    const BELOW_I64_LIMIT: f64 = 9_223_372_036_854_774_784.0;
    /// Largest `f64` below 2^64 (spacing there is 2048).
    const BELOW_U64_LIMIT: f64 = 18_446_744_073_709_549_568.0;

    #[test]
    fn go_int64_recorded_edges() {
        let cases: &[(f64, i64)] = &[
            (0.0, 0),
            (-0.0, 0),
            (0.9, 0),
            (-0.9, 0),
            (1.9, 1),
            (-1.9, -1),
            (2_000.5, 2_000),
            (-2_000.5, -2_000),
            // 2^52 + 0.5 rounds to 2^52 in f64.
            (4_503_599_627_370_496.5, 4_503_599_627_370_496),
            (4_611_686_018_427_387_904.0, 4_611_686_018_427_387_904), // 2^62
            (BELOW_I64_LIMIT, 9_223_372_036_854_774_784),
            (-9_223_372_036_854_775_808.0, i64::MIN), // exactly -2^63
            // Out of range / NaN: Go indefinite value.
            (9_223_372_036_854_775_808.0, i64::MIN), // exactly 2^63
            (1e30, i64::MIN),
            (-1e30, i64::MIN),
            (f64::INFINITY, i64::MIN),
            (f64::NEG_INFINITY, i64::MIN),
            (f64::NAN, i64::MIN),
            (f64::MIN_POSITIVE / 2.0, 0), // subnormal
        ];
        for (input, expected) in cases {
            assert_eq!(go_int64(*input), *expected, "go_int64({input})");
        }
    }

    #[test]
    fn saturating_int64_recorded_edges() {
        let cases: &[(f64, i64)] = &[
            (0.0, 0),
            (-0.0, 0),
            (0.9, 0),
            (-0.9, 0),
            (1.9, 1),
            (-1.9, -1),
            (BELOW_I64_LIMIT, 9_223_372_036_854_774_784),
            (-9_223_372_036_854_775_808.0, i64::MIN),
            // Saturation, unlike Go.
            (9_223_372_036_854_775_808.0, i64::MAX),
            (1e30, i64::MAX),
            (-1e30, i64::MIN),
            (f64::INFINITY, i64::MAX),
            (f64::NEG_INFINITY, i64::MIN),
            (f64::NAN, 0),
            (f64::MIN_POSITIVE / 2.0, 0),
        ];
        for (input, expected) in cases {
            assert_eq!(
                saturating_int64(*input),
                *expected,
                "saturating_int64({input})"
            );
        }
    }

    #[test]
    fn saturating_u64_recorded_edges() {
        let cases: &[(f64, u64)] = &[
            (0.0, 0),
            (-0.0, 0),
            (0.9, 0),
            (-0.9, 0),
            (-1.9, 0),
            (1.9, 1),
            (30_000.0, 30_000),
            (9_223_372_036_854_775_808.0, 1_u64 << 63),
            (BELOW_U64_LIMIT, 18_446_744_073_709_549_568),
            (18_446_744_073_709_551_616.0, u64::MAX), // exactly 2^64
            (1e30, u64::MAX),
            (f64::INFINITY, u64::MAX),
            (f64::NEG_INFINITY, 0),
            (f64::NAN, 0),
        ];
        for (input, expected) in cases {
            assert_eq!(saturating_u64(*input), *expected, "saturating_u64({input})");
        }
    }

    #[test]
    fn in_range_families_agree() {
        // Deterministic sweep across magnitudes and fractions:
        // inside i64 range both families truncate identically.
        let mut value = -1_000_000.75_f64;
        while value < 1_000_000.0 {
            assert_eq!(go_int64(value), saturating_int64(value), "{value}");
            value += 9_973.25;
        }
        for scale in [1e3, 1e6, 1e9, 1e12, 1e15, 1e18] {
            for frac in [0.0, 0.25, 0.5, 0.75, 0.999] {
                let v = scale + frac;
                assert_eq!(go_int64(v), saturating_int64(v), "{v}");
                assert_eq!(go_int64(-v), saturating_int64(-v), "{}", -v);
            }
        }
    }
}
