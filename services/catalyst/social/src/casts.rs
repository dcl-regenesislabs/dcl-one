//! Checked and saturating conversions for counts, pages and readings: a value
//! outside the target type saturates or is skipped, never silently wraps. The
//! generic ones come from `catalyst_shared::casts`.

use catalyst_shared::casts::ApproxF64;
pub(crate) use catalyst_shared::casts::{
    clamp_i32, count_u64 as nonneg_u64, f64_to_i64, f64_to_u64, index_usize as page, len_i32,
    len_i64, saturating_i64 as count_i64, to_usize,
};

/// A count, size or timestamp as a reading or ratio operand.
pub(crate) fn approx_f64(n: i64) -> f64 {
    n.approx_f64()
}

/// As [`approx_f64`], for an unsigned value.
pub(crate) fn approx_u64_f64(n: u64) -> f64 {
    n.approx_f64()
}

/// As [`approx_f64`], for a length.
pub(crate) fn approx_len_f64(n: usize) -> f64 {
    n.approx_f64()
}

/// A float as an `f32` wire or `real` column value, rounded to its precision.
#[allow(
    clippy::cast_possible_truncation,
    reason = "the target holds f32; rounding to it is the stored precision"
)]
pub(crate) fn narrow_f32(v: f64) -> f32 {
    v as f32
}
