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
//!
//! The reverse direction ([`float64_from_i64`] /
//! [`float64_from_u64`] / [`float64_from_usize`]) replicates Go
//! `float64(int)` / JS `Number` conversion bit-for-bit:
//! round-to-nearest-even past 2^53, constructed from the
//! IEEE-754 bit pattern so no `cast_precision_loss` suppression
//! is needed at call sites that must keep Go float64 semantics
//! (pricing, stats ratios, ordering keys).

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

/// Go `float64(uint64)` / JS `Number` conversion, bit-exact:
/// values up to 2^53 are exact; larger magnitudes round to the
/// nearest representable `f64`, ties to the even mantissa
/// (IEEE-754 round-to-nearest-even, as hardware conversion
/// does). Built from the bit pattern, never a cast.
#[must_use]
pub fn float64_from_u64(value: u64) -> f64 {
    if value == 0 {
        return 0.0;
    }
    // Position of the highest set bit: value is in
    // [2^exponent, 2^(exponent+1)).
    let mut exponent = value.ilog2();
    let mantissa = if exponent <= 52 {
        // Exact: shift the value up into the 53-bit mantissa.
        value << (52 - exponent)
    } else {
        let shift = exponent - 52;
        let mut mantissa = value >> shift;
        let remainder = value & ((1_u64 << shift) - 1);
        let halfway = 1_u64 << (shift - 1);
        if remainder > halfway || (remainder == halfway && mantissa & 1 == 1) {
            mantissa += 1;
            if mantissa >> 53 != 0 {
                // Rounded up across a power of two.
                mantissa >>= 1;
                exponent += 1;
            }
        }
        mantissa
    };
    let bits = (u64::from(exponent + 1023) << 52) | (mantissa & ((1_u64 << 52) - 1));
    f64::from_bits(bits)
}

/// Go `float64(int64)` / JS `Number` conversion, bit-exact
/// (see [`float64_from_u64`]); the sign rides on the magnitude
/// conversion, so `i64::MIN` maps to exactly -2^63 and
/// `i64::MAX` rounds up to 2^63, as in Go.
#[must_use]
pub fn float64_from_i64(value: i64) -> f64 {
    let magnitude = float64_from_u64(value.unsigned_abs());
    if value < 0 { -magnitude } else { magnitude }
}

/// Go `float64(int)` for a `usize` count/length, bit-exact
/// (see [`float64_from_u64`]).
#[must_use]
pub fn float64_from_usize(value: usize) -> f64 {
    float64_from_u64(u64::try_from(value).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::{
        float64_from_i64, float64_from_u64, float64_from_usize, go_int64, saturating_int64,
        saturating_u64,
    };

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

    #[test]
    fn float64_from_u64_recorded_bits() {
        // Bit patterns are Go float64(uint64) results.
        let cases: &[(u64, u64)] = &[
            (0, 0x0000_0000_0000_0000),
            (1, 0x3ff0_0000_0000_0000),
            (3, 0x4008_0000_0000_0000),
            (9_007_199_254_740_991, 0x433f_ffff_ffff_ffff), // 2^53-1 exact
            (9_007_199_254_740_992, 0x4340_0000_0000_0000), // 2^53 exact
            (9_007_199_254_740_993, 0x4340_0000_0000_0000), // tie -> even (down)
            (9_007_199_254_740_994, 0x4340_0000_0000_0001),
            (9_007_199_254_740_995, 0x4340_0000_0000_0002), // tie -> even (up)
            (9_007_199_254_740_997, 0x4340_0000_0000_0002), // tie -> even (down)
            (1_000_000_000_000_000_000, 0x43ab_c16d_674e_c800),
            (1_234_567_890_123_456_789, 0x43b1_2210_f47d_e981),
            (1_u64 << 63, 0x43e0_0000_0000_0000),
            (u64::MAX, 0x43f0_0000_0000_0000), // rounds up to 2^64
        ];
        for (input, bits) in cases {
            assert_eq!(float64_from_u64(*input).to_bits(), *bits, "{input}");
        }
    }

    #[test]
    fn float64_from_i64_recorded_bits() {
        let cases: &[(i64, u64)] = &[
            (0, 0x0000_0000_0000_0000),
            (-1, 0xbff0_0000_0000_0000),
            (-9_007_199_254_740_993, 0xc340_0000_0000_0000),
            (i64::MIN, 0xc3e0_0000_0000_0000), // exactly -2^63
            (i64::MAX, 0x43e0_0000_0000_0000), // rounds up to 2^63
        ];
        for (input, bits) in cases {
            assert_eq!(float64_from_i64(*input).to_bits(), *bits, "{input}");
        }
        assert_eq!(float64_from_usize(0).to_bits(), 0);
        assert_eq!(float64_from_usize(1_000_000), 1_000_000.0);
    }

    #[test]
    fn float64_round_trip_in_exact_range() {
        // Every integer up to 2^53 converts exactly and back.
        for value in [0_i64, 1, -1, 123_456_789, -987_654_321, 1 << 53, -(1 << 53)] {
            assert_eq!(go_int64(float64_from_i64(value)), value, "{value}");
        }
        // Stats-ratio shape: saved/original*100 at 1 decimal
        // keeps the recorded f64 rounding, ties included.
        let pct = |saved: usize, original: usize| {
            let raw = float64_from_usize(saved) / float64_from_usize(original) * 100.0;
            (raw * 10.0).round() / 10.0
        };
        assert_eq!(pct(1, 3), 33.3);
        assert_eq!(pct(2, 3), 66.7);
        assert_eq!(pct(1, 8), 12.5);
        assert_eq!(pct(3, 8), 37.5);
        assert_eq!(pct(999, 1000), 99.9);
        assert_eq!(pct(1, 16), 6.3); // 6.25 -> 62.5 rounds half away
    }
}
