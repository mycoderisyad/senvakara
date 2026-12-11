//! Bounded reading of untrusted JSON lists: one longer than its cap fails
//! while it is read, before it is held in memory.

use std::fmt;
use std::marker::PhantomData;

use serde::de::{Deserialize, Deserializer, Error, SeqAccess, Visitor};

/// Start of the message of a list or object over its cap. serde_json puts
/// a custom message first in its error text, and no message of its own
/// starts with these words, so the cap is told apart from other errors.
const OVER_CAP: &str = "over the cap of ";

/// Whether `error` came from a [`CappedVec`] over its cap.
pub(super) fn is_over_cap(error: &serde_json::Error) -> bool {
    error.to_string().starts_with(OVER_CAP)
}

/// A JSON list of at most `MAX` entries.
#[derive(Debug)]
pub(super) struct CappedVec<T, const MAX: usize>(pub(super) Vec<T>);

struct SeqVisitor<T, const MAX: usize>(PhantomData<T>);

impl<'de, T: Deserialize<'de>, const MAX: usize> Visitor<'de> for SeqVisitor<T, MAX> {
    type Value = CappedVec<T, MAX>;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "a list of at most {MAX} entries")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut out = Vec::new();
        while let Some(item) = seq.next_element()? {
            if out.len() == MAX {
                return Err(A::Error::custom(format_args!("{OVER_CAP}{MAX}")));
            }
            out.push(item);
        }
        Ok(CappedVec(out))
    }
}

impl<'de, T: Deserialize<'de>, const MAX: usize> Deserialize<'de> for CappedVec<T, MAX> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_seq(SeqVisitor(PhantomData))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_within_its_cap_is_read_and_a_longer_one_is_refused() {
        let ok: CappedVec<u8, 3> = serde_json::from_str("[1,2,3]").unwrap();
        assert_eq!(ok.0, vec![1, 2, 3]);
        let error = serde_json::from_str::<CappedVec<u8, 3>>("[1,2,3,4]").unwrap_err();
        assert!(is_over_cap(&error));
    }

    #[test]
    fn a_wrong_type_is_not_mistaken_for_a_cap() {
        let error = serde_json::from_str::<CappedVec<u8, 3>>(r#""over the cap of 3""#).unwrap_err();
        assert!(!is_over_cap(&error));
    }
}
