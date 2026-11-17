//! A number of few digits as JavaScript writes one, for the interpreter's `JSON.stringify`
//! to call (`quickjs-json-plain.patch`).
//!
//! The interpreter's own conversion looks for the fewest digits that read back as the number
//! by converting it again and again, each time in arithmetic of any length. An SDK 6 scene
//! writes every number of every component every frame, and that search was two fifths of
//! such a scene's frame. Most of what a scene writes has few digits (`14.40002`), and for
//! those the digits can be found in a handful of divisions: see `few_digits`. Any other number
//! is left to the interpreter.

/// The longest text written here: a sign, `0.`, four zeros and sixteen digits.
const LONGEST: usize = 32;

/// Ten to each power that a double holds exactly.
const TENS: [f64; 23] = [
    1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16,
    1e17, 1e18, 1e19, 1e20, 1e21, 1e22,
];

/// Below this a whole number and its tenths are a quarter apart at the least.
const FEW: f64 = (1u64 << 51) as f64;

/// A number of few digits as `(m, k)`: it is the double nearest `m / 10^k`, `k` is the
/// smallest there is such a pair for, and `m` is under 2^51. None where there is no such
/// pair, and for a magnitude this does not look at.
///
/// `m` and `10^k` are doubles exactly and a division is rounded correctly, so `m / 10^k`
/// is the double that the decimal `m / 10^k` reads as: the pair reads back as the number
/// when that is the number. With `m` under 2^51, doubles near the number are more than
/// `10^-k` apart, so one decimal of `k` places at most reads back as it, and it is `m`
/// (`magnitude * 10^k` is within a half of it, as worked out and as rounded). A decimal of
/// more places that reads back is the same one with zeros after it, so the pairs there are
/// begin at one `k` and go on from it, and the smallest is found by halving. Its digits are
/// the fewest that read back, and the only ones of that length: what `Number::toString`
/// asks for (ECMA-262, 6.1.6.1.20), with no two candidates to choose between.
fn few_digits(magnitude: f64) -> Option<(u64, usize)> {
    if !(1e-5..FEW).contains(&magnitude) {
        return None;
    }
    let reads_back = |k: usize| {
        let m = (magnitude * TENS[k]).round_ties_even();
        (m < FEW && m / TENS[k] == magnitude).then_some(m as u64)
    };
    // the most places there is room for
    let mut most = 20;
    while magnitude * TENS[most] >= FEW {
        most -= 1;
    }
    let (mut fewest, mut m) = (most, reads_back(most)?);
    let mut none_below = 0;
    while none_below < fewest {
        let middle = (none_below + fewest) / 2;
        match reads_back(middle) {
            Some(found) => (fewest, m) = (middle, found),
            None => none_below = middle + 1,
        }
    }
    Some((m, fewest))
}

/// `number` as `Number::toString` writes it, if it is one of few digits: the text and its
/// length.
fn written(number: f64) -> Option<([u8; LONGEST], usize)> {
    let (mut m, k) = few_digits(number.abs())?;
    let mut digits = [0u8; 16];
    let mut first = digits.len();
    while m > 0 {
        first -= 1;
        digits[first] = b'0' + (m % 10) as u8;
        m /= 10;
    }
    let digits = &digits[first..];

    let (mut text, mut len) = ([0u8; LONGEST], 0);
    let mut push = |bytes: &[u8]| {
        for &byte in bytes {
            text[len] = byte;
            len += 1;
        }
    };
    if number < 0.0 {
        push(b"-");
    }
    // (the magnitude is 0.00001 at the least, and is written without an exponent)
    if k == 0 {
        push(digits);
    } else if digits.len() > k {
        push(&digits[..digits.len() - k]);
        push(b".");
        push(&digits[digits.len() - k..]);
    } else {
        push(b"0.");
        push(&b"0000"[..k - digits.len()]);
        push(digits);
    }
    Some((text, len))
}

/// Writes `number` at `out`, which has room for 32 bytes, and answers with how many it
/// wrote: none for a number that is not one of few digits, which is the caller's to write.
///
/// # Safety
/// `out` is 32 bytes that may be written.
#[no_mangle]
pub unsafe extern "C" fn dcl_few_digits_to_string(number: f64, out: *mut u8) -> usize {
    let Some((text, len)) = written(number) else {
        return 0;
    };
    std::ptr::copy_nonoverlapping(text.as_ptr(), out, len);
    len
}
