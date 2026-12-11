//! Debug ids: the UUID that ties a minified file to its map (TC39 debug-id
//! proposal), and the `debug_meta.images` of an event that name the id of
//! each file in its frames (Sentry developer documentation, "Debug Meta
//! Interface", images of type `sourcemap`).
//!
//! What the bundler plugin writes, read in `@sentry/bundler-plugin-core`
//! 5.3.0 (MIT): the map carries the id under both `debugId` and `debug_id`,
//! the minified file ends with a `//# debugId=<uuid>` comment, and the SDK
//! keys each image by the frame's `abs_path`, else its `filename`. The
//! Next.js envelopes of MON-SPIKE-06 have images keyed by `filename` and
//! ids whose version bits are not those of RFC 9562, so no version is
//! required here.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use crate::envelope::Frame;

/// Images read from one event; the rest are ignored.
pub const MAX_IMAGES: usize = 100;
/// Bytes of an image's `code_file`, as the frame paths are capped.
const MAX_CODE_FILE: usize = 1024;
/// Lines from the end of a minified file searched for the comment, as the
/// debug-id proposal requires.
const TAIL_LINES: usize = 5;
/// The comment that carries the id in a minified file.
const COMMENT: &[u8] = b"//# debugId=";

/// A debug id: 128 bits, shown as a lowercase hyphenated UUID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DebugId([u8; 16]);

impl DebugId {
    /// Reads `text` as 32 hex digits, either in the canonical 8-4-4-4-12
    /// hyphenated form or without hyphens, in any case. Anything else
    /// (braces, a `urn:uuid:` prefix, spaces, another length) is `None`.
    pub fn parse(text: &str) -> Option<Self> {
        let bytes = text.as_bytes();
        let digits: Vec<u8> = match bytes.len() {
            32 => bytes.to_vec(),
            36 => {
                let hyphens = [8, 13, 18, 23];
                if hyphens.iter().any(|&at| bytes.get(at) != Some(&b'-')) {
                    return None;
                }
                bytes.iter().copied().filter(|&b| b != b'-').collect()
            }
            _ => return None,
        };
        if digits.len() != 32 {
            return None;
        }
        let mut out = [0u8; 16];
        let (pairs, _) = digits.as_chunks::<2>();
        for (slot, [high, low]) in out.iter_mut().zip(pairs) {
            *slot = (hex(*high)? << 4) | hex(*low)?;
        }
        Some(Self(out))
    }

    /// The 16 bytes.
    pub fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }
}

impl fmt::Display for DebugId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, byte) in self.0.iter().enumerate() {
            if matches!(index, 4 | 6 | 8 | 10) {
                f.write_str("-")?;
            }
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

/// Written as the hyphenated lowercase UUID.
impl Serialize for DebugId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

/// Read with [`DebugId::parse`]; anything else is an error.
impl<'de> Deserialize<'de> for DebugId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).ok_or_else(|| serde::de::Error::custom("a debug id is a UUID"))
    }
}

fn hex(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        b'A'..=b'F' => Some(digit - b'A' + 10),
        _ => None,
    }
}

/// The id of a minified file's `//# debugId=<uuid>` comment, searched in its
/// last five lines as the proposal requires. The comment must fill its line
/// (trailing spaces and `\r` aside). `None` when no such line holds a valid
/// id. Reads only the tail, whatever the file's size.
pub fn debug_id_from_minified(text: &[u8]) -> Option<DebugId> {
    let mut end = text.len();
    if text.ends_with(b"\n") {
        end -= 1;
    }
    for _ in 0..TAIL_LINES {
        let head = text.get(..end)?;
        let start = head
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |at| at + 1);
        let line = head.get(start..)?.trim_ascii_end();
        if let Some(id) = line
            .strip_prefix(COMMENT)
            .and_then(|rest| std::str::from_utf8(rest).ok())
            .and_then(DebugId::parse)
        {
            return Some(id);
        }
        if start == 0 {
            break;
        }
        end = start - 1;
    }
    None
}

/// One `sourcemap` image of an event's `debug_meta`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DebugImage {
    /// Path or URL of the minified file, as in the frames.
    pub code_file: String,
    /// The id of its map.
    pub debug_id: DebugId,
}

/// The `sourcemap` images of one event, at most [`MAX_IMAGES`]. Stored
/// with the event as a plain list; a stored list is capped again when it
/// is read back.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "Vec<DebugImage>", into = "Vec<DebugImage>")]
pub struct DebugImages {
    images: Vec<DebugImage>,
}

impl From<Vec<DebugImage>> for DebugImages {
    fn from(images: Vec<DebugImage>) -> Self {
        Self::new(images)
    }
}

impl From<DebugImages> for Vec<DebugImage> {
    fn from(images: DebugImages) -> Self {
        images.images
    }
}

impl DebugImages {
    /// Images from a list built by the caller, capped at [`MAX_IMAGES`].
    pub fn new(mut images: Vec<DebugImage>) -> Self {
        images.truncate(MAX_IMAGES);
        Self { images }
    }

    /// The images of an event payload (the JSON of an `event` item, as
    /// [`crate::envelope::normalize_event`] takes it). Entries of another
    /// type, without a `code_file`, with a `code_file` over 1024 bytes or
    /// with an id that is not a UUID are skipped; nothing here fails.
    pub fn from_payload(payload: &[u8]) -> Self {
        #[derive(serde::Deserialize)]
        struct Payload {
            debug_meta: Option<Value>,
        }
        match serde_json::from_slice::<Payload>(payload) {
            Ok(Payload { debug_meta }) => Self::from_debug_meta(debug_meta.as_ref()),
            Err(_) => Self::default(),
        }
    }

    /// The images of an event's `debug_meta` value.
    pub fn from_debug_meta(debug_meta: Option<&Value>) -> Self {
        let Some(Value::Array(list)) = debug_meta.and_then(|meta| meta.get("images")) else {
            return Self::default();
        };
        let images = list
            .iter()
            .filter(|image| image.get("type").and_then(Value::as_str) == Some("sourcemap"))
            .filter_map(|image| {
                let code_file = image.get("code_file")?.as_str()?;
                let debug_id = DebugId::parse(image.get("debug_id")?.as_str()?)?;
                (!code_file.is_empty() && code_file.len() <= MAX_CODE_FILE).then(|| DebugImage {
                    code_file: code_file.to_owned(),
                    debug_id,
                })
            })
            .take(MAX_IMAGES)
            .collect();
        Self { images }
    }

    /// The images, in the order the event listed them.
    pub fn images(&self) -> &[DebugImage] {
        &self.images
    }

    /// Whether there is none.
    pub fn is_empty(&self) -> bool {
        self.images.is_empty()
    }

    /// The debug id for `frame`: the image whose `code_file` equals the
    /// frame's `abs_path`, else its `filename` (the key the SDK used); then
    /// the same with `\` read as `/` on both sides, as the Node SDK mixes
    /// them on Windows. When two images name one file the first wins.
    pub fn for_frame(&self, frame: &Frame) -> Option<DebugId> {
        let paths = [frame.abs_path.as_deref(), frame.filename.as_deref()];
        let exact = paths.iter().flatten().find_map(|path| {
            self.images
                .iter()
                .find(|image| image.code_file == *path)
                .map(|image| image.debug_id)
        });
        exact.or_else(|| {
            paths.iter().flatten().find_map(|path| {
                self.images
                    .iter()
                    .find(|image| same_path(&image.code_file, path))
                    .map(|image| image.debug_id)
            })
        })
    }
}

/// Equal when `\` and `/` are taken as one character.
fn same_path(a: &str, b: &str) -> bool {
    let slash = |c: char| if c == '\\' { '/' } else { c };
    a.len() == b.len() && a.chars().map(slash).eq(b.chars().map(slash))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_read_in_any_case_with_or_without_hyphens_and_shown_one_way() {
        let canonical = "85314830-023f-4cf1-a267-535f4e37bb17";
        let id = DebugId::parse(canonical).unwrap();
        assert_eq!(id.to_string(), canonical);
        assert_eq!(
            DebugId::parse("85314830-023F-4CF1-A267-535F4E37BB17"),
            Some(id)
        );
        assert_eq!(DebugId::parse("85314830023f4cf1a267535f4e37bb17"), Some(id));
    }

    #[test]
    fn anything_but_a_plain_uuid_is_refused() {
        for text in [
            "",
            "{85314830-023f-4cf1-a267-535f4e37bb17}",
            "urn:uuid:85314830-023f-4cf1-a267-535f4e37bb17",
            "85314830-023f-4cf1-a267-535f4e37bb1",
            "85314830-023f-4cf1-a267-535f4e37bb17-1",
            "8531483-0023f-4cf1-a267-535f4e37bb17",
            "85314830-023f-4cf1-a267-535f4e37bbzz",
            "85314830+023f+4cf1+a267+535f4e37bb17",
            " 85314830-023f-4cf1-a267-535f4e37bb1",
        ] {
            assert_eq!(DebugId::parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn images_are_stored_as_a_list_and_capped_when_read_back() {
        let image = DebugImage {
            code_file: "app:///_next/a.js".to_owned(),
            debug_id: DebugId::parse("85314830-023f-4cf1-a267-535f4e37bb17").unwrap(),
        };
        let images = DebugImages::new(vec![image.clone()]);
        let json = serde_json::to_value(&images).unwrap();
        assert_eq!(
            json,
            serde_json::json!([{"code_file": "app:///_next/a.js",
                                "debug_id": "85314830-023f-4cf1-a267-535f4e37bb17"}])
        );
        assert_eq!(serde_json::from_value::<DebugImages>(json).unwrap(), images);
        let many = serde_json::to_value(vec![image; MAX_IMAGES + 5]).unwrap();
        let read: DebugImages = serde_json::from_value(many).unwrap();
        assert_eq!(read.images().len(), MAX_IMAGES);
        let bad = serde_json::json!([{"code_file": "a.js", "debug_id": "nope"}]);
        assert!(serde_json::from_value::<DebugImages>(bad).is_err());
    }

    #[test]
    fn the_comment_is_found_in_the_last_five_lines_only() {
        let id = "85314830-023f-4cf1-a267-535f4e37bb17";
        let tail = format!("code();\n//# debugId={id}\n//# sourceMappingURL=a.js.map\n");
        assert_eq!(
            debug_id_from_minified(tail.as_bytes()).map(|id| id.to_string()),
            Some(id.to_owned())
        );
        let crlf = format!("code();\r\n//# debugId={id}  \r\n");
        assert!(debug_id_from_minified(crlf.as_bytes()).is_some());
        let buried = format!("//# debugId={id}\n1\n2\n3\n4\n5\n");
        assert_eq!(debug_id_from_minified(buried.as_bytes()), None);
        let inline = format!("x(); //# debugId={id}\n");
        assert_eq!(debug_id_from_minified(inline.as_bytes()), None);
        assert_eq!(debug_id_from_minified(b""), None);
        assert_eq!(debug_id_from_minified(b"\n\n\n"), None);
    }
}
