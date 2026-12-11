//! Opaque ids of apps and components, stored as `TEXT` in SQLite.
//!
//! Same shape as the ids of `senvakara-core` (`HostId`): the caller makes the
//! id (a UUID in the desktop), this crate only carries it. An id is never
//! derived from a name, so renaming an app keeps its history.

use serde::{Deserialize, Serialize};
use std::fmt;

macro_rules! opaque_id {
    ($name:ident) => {
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// Wraps a stored or generated id. Returns `None` for an empty or
            /// blank id.
            pub fn new(id: impl Into<String>) -> Option<Self> {
                let id = id.into();
                if id.trim().is_empty() {
                    None
                } else {
                    Some(Self(id))
                }
            }

            /// The text stored in SQLite.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

opaque_id!(AppId);
opaque_id!(ComponentId);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_ids_are_rejected_and_others_kept_as_text() {
        assert!(AppId::new("").is_none());
        assert!(ComponentId::new("  ").is_none());
        let id = AppId::new("4f6c-app").unwrap();
        assert_eq!(id.as_str(), "4f6c-app");
        assert_eq!(serde_json::to_string(&id).unwrap(), "\"4f6c-app\"");
    }
}
