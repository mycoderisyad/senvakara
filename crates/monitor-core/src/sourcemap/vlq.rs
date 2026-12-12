//! Base64 VLQ values of the `mappings` field (ECMA-426 §6).

/// Digits of one value at most: seven carry 35 bits, more than the 32 a
/// value may have. Longer runs are refused, so a run of continuation digits
/// cannot loop or shift without bound.
const MAX_DIGITS: u32 = 7;
/// The continuation bit of a digit.
const CONTINUE: u8 = 32;

/// Why a value could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum VlqError {
    /// A byte outside the base64 alphabet.
    Invalid,
    /// The text ended inside a value (a continuation digit was last).
    Truncated,
    /// More than 32 bits, or more than [`MAX_DIGITS`] digits.
    Overflow,
}

/// The value of one base64 digit, `None` outside the alphabet.
fn digit(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Reads one signed value at `*pos` and moves `*pos` past it.
///
/// As ECMA-426 `VLQSignedValue`: the lowest bit is the sign, a set sign bit
/// with a magnitude of zero means -2^31, and an unsigned value of 2^32 or
/// more is an error.
pub(super) fn decode(bytes: &[u8], pos: &mut usize) -> Result<i64, VlqError> {
    let mut unsigned: u64 = 0;
    let mut shift: u32 = 0;
    loop {
        let Some(&byte) = bytes.get(*pos) else {
            return Err(VlqError::Truncated);
        };
        let value = digit(byte).ok_or(VlqError::Invalid)?;
        *pos += 1;
        if shift >= MAX_DIGITS * 5 {
            return Err(VlqError::Overflow);
        }
        unsigned |= u64::from(value & (CONTINUE - 1)) << shift;
        shift += 5;
        if unsigned >= 1 << 32 {
            return Err(VlqError::Overflow);
        }
        if value & CONTINUE == 0 {
            break;
        }
    }
    let magnitude = (unsigned >> 1) as i64;
    Ok(match (unsigned & 1 == 1, magnitude) {
        (true, 0) => -(1 << 31),
        (true, magnitude) => -magnitude,
        (false, magnitude) => magnitude,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(text: &str) -> Result<i64, VlqError> {
        let mut pos = 0;
        let value = decode(text.as_bytes(), &mut pos)?;
        assert_eq!(pos, text.len(), "{text} was not read to its end");
        Ok(value)
    }

    #[test]
    fn single_digits_decode_with_the_sign_in_the_lowest_bit() {
        assert_eq!(one("A"), Ok(0));
        assert_eq!(one("C"), Ok(1));
        assert_eq!(one("D"), Ok(-1));
        assert_eq!(one("E"), Ok(2));
        assert_eq!(one("F"), Ok(-2));
        assert_eq!(one("e"), Ok(15));
        assert_eq!(one("f"), Ok(-15));
    }

    #[test]
    fn continuation_digits_carry_the_higher_bits() {
        assert_eq!(one("gB"), Ok(16));
        assert_eq!(one("hB"), Ok(-16));
        assert_eq!(one("2H"), Ok(123));
        assert_eq!(one("+/////D"), Ok(i64::from(i32::MAX)));
    }

    #[test]
    fn a_negative_zero_is_the_lowest_32_bit_value_as_the_spec_says() {
        assert_eq!(one("B"), Ok(-(1 << 31)));
    }

    #[test]
    fn bad_digits_truncation_and_overflow_are_errors() {
        assert_eq!(one("!"), Err(VlqError::Invalid));
        assert_eq!(one("g"), Err(VlqError::Truncated));
        assert_eq!(one("gggg"), Err(VlqError::Truncated));
        // 2^32 exactly: one bit over.
        assert_eq!(one("ggggggE"), Err(VlqError::Overflow));
        assert_eq!(one("ggggggggA"), Err(VlqError::Overflow));
    }
}
