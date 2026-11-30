//! Checked integer conversions for the market's chain, database and request
//! values: a block, cursor or count outside the target type is an error or an
//! explicit saturation, never a silent wrap. The saturating ones come from
//! `catalyst_shared::casts`.

pub use catalyst_shared::casts::{
    RowCount, clamp_i32, f64_to_i64, index_usize as page, len_i64, millis, to_usize,
};

/// A value outside the range of the type it is converted to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{0} is out of range for its column")]
pub struct OutOfRange(pub i128);

impl From<OutOfRange> for sqlx::Error {
    fn from(e: OutOfRange) -> Self {
        sqlx::Error::Encode(Box::new(e))
    }
}

/// A chain block or count as its `bigint` column.
pub fn to_i64(n: u64) -> Result<i64, OutOfRange> {
    i64::try_from(n).map_err(|_| OutOfRange(n.into()))
}

/// A stored block or count as its chain value; a negative one is an error.
pub fn to_u64(n: i64) -> Result<u64, OutOfRange> {
    u64::try_from(n).map_err(|_| OutOfRange(n.into()))
}

/// A chain or stored value as an `integer` column.
pub fn to_i32<T: Copy + Into<i128>>(n: T) -> Result<i32, OutOfRange> {
    let wide: i128 = n.into();
    i32::try_from(wide).map_err(|_| OutOfRange(wide))
}

/// A length or count as an `integer` column.
pub fn len_i32(n: usize) -> Result<i32, OutOfRange> {
    i32::try_from(n).map_err(|_| OutOfRange(i128::try_from(n).unwrap_or(i128::MAX)))
}

/// Seconds as a `double` bind, saturated at the `i32` range (68 years).
pub fn secs_f64(secs: i64) -> f64 {
    f64::from(clamp_i32(secs))
}
