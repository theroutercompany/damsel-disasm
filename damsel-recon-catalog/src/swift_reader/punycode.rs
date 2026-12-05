// This source file is part of the Swift.org open source project
//
// Copyright (c) 2014 - 2017 Apple Inc. and the Swift project authors
// Licensed under Apache License v2.0 with Runtime Library Exception
//
// See https://swift.org/LICENSE.txt for license information
// See https://swift.org/CONTRIBUTORS.txt for the list of Swift project authors
//
// This file is a Rust port of an upstream file. It is changed from upstream
// for damsel-disasm. See THIRD_PARTY_NOTICES.md at the repository root and
// LICENSE-SWIFT.txt in this directory.

//! Port of the Swift demangler's `Punycode.cpp` (decoding only).
//!
//! Derived from the Swift project's demangler (lib/Demangling), Apache License 2.0 with
//! Runtime Library Exception; see LICENSE-SWIFT.txt.
//! Copyright (c) 2014 - 2017 Apple Inc. and the Swift project authors
//!
//! Bounds. The input is at most `MAX_MANGLED_BYTES` (4,096): the caller refuses
//! longer names, nested ones included. So the loops that walk the input or the
//! decoded scalars (the basic part, the digits, `encode_to_utf8`) run at most
//! 4,096 times, and the caller has charged the step counter for the input
//! length. The one loop whose cost grows faster than the input is the insert in
//! the middle of the vector (quadratic); it charges the counter for the
//! elements it moves.

use super::{Meter, Stop};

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

/// `decodePunycode`: code points, `None` for the C++ `false`, or the stop that
/// the step counter gave.
fn decode_punycode(input: &[u8], meter: &mut Meter) -> Option<Result<Vec<u32>, Stop>> {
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
        // One step for 16 elements moved by the insert (and one for the insert).
        if let Err(stop) = meter.charge((out.len().saturating_sub(at) / 16).saturating_add(1)) {
            return Some(Err(stop));
        }
        out.insert(at, n);
        i = i.wrapping_add(1);
    }
    Some(Ok(out))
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

/// `decodePunycodeUTF8`: the text, `Ok(None)` for the C++ `false`, or a stop.
pub(super) fn decode_punycode_utf8(
    input: &[u8],
    meter: &mut Meter,
) -> Result<Option<String>, Stop> {
    match decode_punycode(input, meter) {
        None => Ok(None),
        Some(Err(stop)) => Err(stop),
        Some(Ok(code_points)) => Ok(encode_to_utf8(&code_points)),
    }
}
