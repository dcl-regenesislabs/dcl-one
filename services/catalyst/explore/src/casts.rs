//! Saturating conversions for explore's counts, pages and map arithmetic: a value
//! outside the target type saturates explicitly, never wraps silently. The
//! generic ones come from `catalyst_shared::casts`.

use catalyst_shared::casts::ApproxF64;
pub use catalyst_shared::casts::{
    count_u64, f64_to_i64 as f64_i64, index_usize as page, len_i32, len_i64,
    saturating_i64 as count_i64, to_usize,
};

/// An upstream parcel coordinate; one outside `i32` is logged and dropped.
pub fn coord_i32(v: i64) -> Option<i32> {
    let c = i32::try_from(v).ok();
    if c.is_none() {
        tracing::warn!(coordinate = v, "dropping an out-of-range coordinate");
    }
    c
}

/// `x as i32`: saturates at the bounds and maps NaN to 0.
#[allow(
    clippy::cast_possible_truncation,
    reason = "float-to-int `as` saturates and maps NaN to 0, as callers expect"
)]
pub fn f64_i32(x: f64) -> i32 {
    x as i32
}

/// `x as u32`: saturates at the bounds, so negatives and NaN are 0.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "float-to-int `as` saturates and maps NaN to 0, as callers expect"
)]
pub fn f64_u32(x: f64) -> u32 {
    x as u32
}

/// A count, timestamp or score as `f64` for ranking math (rounds above 2^53).
pub fn i64_f64(n: i64) -> f64 {
    n.approx_f64()
}
