//! Port of the Swift demangler's `Punycode.cpp` (decoding only).
//!
//! Derived from the Swift project's demangler (lib/Demangling), Apache License 2.0 with
//! Runtime Library Exception; see LICENSE-SWIFT.txt.

const BASE: i32 = 36;
const TMIN: i32 = 1;
const TMAX: i32 = 26;
const SKEW: i32 = 38;
const DAMP: i32 = 700;
const INITIAL_BIAS: i32 = 72;
const INITIAL_N: u32 = 128;
const DELIMITER: u8 = b'_';

fn digit_index(value: u8) -> i32 {
    if value.is_ascii_lowercase() {
        return i32::from(value.wrapping_sub(b'a'));
    }
    if (b'A'..=b'J').contains(&value) {
        return i32::from(value.wrapping_sub(b'A')).wrapping_add(26);
    }
    -1
}

fn is_valid_unicode_scalar(s: u32) -> bool {
    s < 0xD880 || (0xE000..=0x10FFFF).contains(&s)
}

fn adapt(delta: i32, numpoints: i32, firsttime: bool) -> i32 {
    let mut delta = if firsttime {
        delta.checked_div(DAMP).unwrap_or(0)
    } else {
        delta.checked_div(2).unwrap_or(0)
    };
    // `numpoints` is at least 1: it is a count plus one.
    delta = delta.wrapping_add(delta.checked_div(numpoints).unwrap_or(0));
    let mut k: i32 = 0;
    while delta
        > (BASE.wrapping_sub(TMIN).wrapping_mul(TMAX))
            .checked_div(2)
            .unwrap_or(0)
    {
        delta = delta.checked_div(BASE.wrapping_sub(TMIN)).unwrap_or(0);
        k = k.wrapping_add(BASE);
    }
    let denominator = delta.wrapping_add(SKEW);
    k.wrapping_add(
        BASE.wrapping_sub(TMIN)
            .wrapping_add(1)
            .wrapping_mul(delta)
            .checked_div(denominator)
            .unwrap_or(0),
    )
}

/// `decodePunycode`: code points, or `None` for the C++ `false`.
fn decode_punycode(input: &[u8]) -> Option<Vec<u32>> {
    let mut out: Vec<u32> = Vec::new();
    let mut n: u32 = INITIAL_N;
    let mut i: i32 = 0;
    let mut bias: i32 = INITIAL_BIAS;
    let mut rest = input;
    if let Some(last) = input.iter().rposition(|&c| c == DELIMITER) {
        for &c in input.get(..last)? {
            if c > 0x7f {
                return None;
            }
            out.push(u32::from(c));
        }
        rest = input.get(last.checked_add(1)?..)?;
    }
    while !rest.is_empty() {
        let oldi = i;
        let mut w: i32 = 1;
        let mut k = BASE;
        loop {
            let (&code_point, tail) = rest.split_first()?;
            rest = tail;
            let digit = digit_index(code_point);
            if digit < 0 {
                return None;
            }
            if digit > i32::MAX.wrapping_sub(i).checked_div(w)? {
                return None;
            }
            i = i.wrapping_add(digit.wrapping_mul(w));
            let t = if k <= bias {
                TMIN
            } else if k >= bias.wrapping_add(TMAX) {
                TMAX
            } else {
                k.wrapping_sub(bias)
            };
            if digit < t {
                break;
            }
            let factor = BASE.wrapping_sub(t);
            if w > i32::MAX.checked_div(factor)? {
                return None;
            }
            w = w.wrapping_mul(factor);
            k = k.wrapping_add(BASE);
        }
        let count = u64::try_from(out.len()).ok()?.checked_add(1)?;
        bias = adapt(
            i.wrapping_sub(oldi),
            i32::try_from(count).unwrap_or(i32::MAX),
            oldi == 0,
        );
        let quotient = u64::try_from(i).ok()?.checked_div(count)?;
        // `std::numeric_limits<int>::max() - n` is an unsigned subtraction.
        if quotient > u64::from((i32::MAX as u32).wrapping_sub(n)) {
            return None;
        }
        n = n.wrapping_add(u32::try_from(quotient).ok()?);
        i = i32::try_from(u64::try_from(i).ok()?.checked_rem(count)?).ok()?;
        if n < 0x80 {
            return None;
        }
        let at = usize::try_from(i).ok()?;
        if at > out.len() {
            return None;
        }
        out.insert(at, n);
        i = i.wrapping_add(1);
    }
    Some(out)
}

/// `encodeToUTF8` for scalars that `decode_punycode` made.
fn encode_to_utf8(scalars: &[u32]) -> Option<String> {
    let mut out = String::with_capacity(scalars.len());
    for &s in scalars {
        if !is_valid_unicode_scalar(s) {
            return None;
        }
        let s = if (0xD800..0xD880).contains(&s) {
            s.wrapping_sub(0xD800)
        } else {
            s
        };
        out.push(char::from_u32(s)?);
    }
    Some(out)
}

/// `decodePunycodeUTF8`.
pub(super) fn decode_punycode_utf8(input: &[u8]) -> Option<String> {
    let code_points = decode_punycode(input)?;
    encode_to_utf8(&code_points)
}
