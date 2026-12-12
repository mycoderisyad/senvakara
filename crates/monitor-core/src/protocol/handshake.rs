//! HELLO, WELCOME and MISMATCH, and the choice of a protocol version.
//!
//! Payloads, all little-endian and starting with [`MAGIC`]:
//!
//! ```text
//! HELLO     magic, u16 min, u16 max, text client
//! WELCOME   magic, u16 version, u16 agent_min, u16 agent_max, text agent
//! MISMATCH  magic, u16 agent_min, u16 agent_max, text agent
//! ```

use serde::{Deserialize, Serialize};

use super::binary::{put_text, put_u16, PayloadError, Reader};
use super::{Frame, Kind, CONNECTION_ID, MAGIC};

/// The protocol versions one side accepts, both ends included.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionRange {
    pub min: u16,
    pub max: u16,
}

impl VersionRange {
    pub const fn new(min: u16, max: u16) -> Self {
        Self { min, max }
    }

    /// A range is usable when it is not empty and does not include 0.
    pub fn is_valid(&self) -> bool {
        self.min >= 1 && self.min <= self.max
    }
}

/// The desktop's first frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hello {
    pub accepts: VersionRange,
    /// Name and version of the desktop, for the agent's log only.
    pub client: String,
}

/// The agent's answer when the ranges overlap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Welcome {
    /// The version both sides speak from now on.
    pub version: u16,
    pub agent_accepts: VersionRange,
    /// Version of the agent binary.
    pub agent: String,
}

/// The agent's answer when the ranges do not overlap. The agent closes the
/// connection after sending it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mismatch {
    pub agent_accepts: VersionRange,
    pub agent: String,
}

/// Which side should be updated after a mismatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Older {
    /// The agent speaks only versions below the desktop's: offer "Update
    /// the agent".
    Agent,
    /// The agent speaks only versions above the desktop's: offer "Update
    /// Senvakara".
    Desktop,
}

/// The highest version both ranges include, or `None` when they share none
/// or either range is unusable (MON-SPIKE-02: `v = min(maxes)`, accepted
/// when `v >= max(mins)`).
pub fn negotiate(agent: VersionRange, desktop: VersionRange) -> Option<u16> {
    if !agent.is_valid() || !desktop.is_valid() {
        return None;
    }
    let version = agent.max.min(desktop.max);
    (version >= agent.min.max(desktop.min)).then_some(version)
}

/// The agent's answer to `hello`: a WELCOME or a MISMATCH frame.
pub fn answer_hello(agent: VersionRange, agent_name: &str, hello: &Hello) -> Frame {
    match negotiate(agent, hello.accepts) {
        Some(version) => Welcome {
            version,
            agent_accepts: agent,
            agent: agent_name.to_string(),
        }
        .to_frame(),
        None => Mismatch {
            agent_accepts: agent,
            agent: agent_name.to_string(),
        }
        .to_frame(),
    }
}

fn put_range(out: &mut Vec<u8>, range: VersionRange) {
    put_u16(out, range.min);
    put_u16(out, range.max);
}

fn read_range(reader: &mut Reader<'_>) -> Result<VersionRange, PayloadError> {
    Ok(VersionRange {
        min: reader.u16("lowest version")?,
        max: reader.u16("highest version")?,
    })
}

impl Hello {
    pub fn to_frame(&self) -> Frame {
        let mut out = MAGIC.to_vec();
        put_range(&mut out, self.accepts);
        put_text(&mut out, &self.client);
        Frame::new(Kind::Hello, CONNECTION_ID, out)
    }

    /// Reads a HELLO payload; fails without the magic or when cut short.
    pub fn decode(payload: &[u8]) -> Result<Self, PayloadError> {
        let mut reader = Reader::new(payload);
        reader.magic()?;
        Ok(Self {
            accepts: read_range(&mut reader)?,
            client: reader.text("client name")?,
        })
    }
}

impl Welcome {
    pub fn to_frame(&self) -> Frame {
        let mut out = MAGIC.to_vec();
        put_u16(&mut out, self.version);
        put_range(&mut out, self.agent_accepts);
        put_text(&mut out, &self.agent);
        Frame::new(Kind::Welcome, CONNECTION_ID, out)
    }

    /// Reads a WELCOME payload; fails without the magic or when cut short.
    pub fn decode(payload: &[u8]) -> Result<Self, PayloadError> {
        let mut reader = Reader::new(payload);
        reader.magic()?;
        Ok(Self {
            version: reader.u16("version")?,
            agent_accepts: read_range(&mut reader)?,
            agent: reader.text("agent name")?,
        })
    }
}

impl Mismatch {
    pub fn to_frame(&self) -> Frame {
        let mut out = MAGIC.to_vec();
        put_range(&mut out, self.agent_accepts);
        put_text(&mut out, &self.agent);
        Frame::new(Kind::Mismatch, CONNECTION_ID, out)
    }

    /// Reads a MISMATCH payload; fails without the magic or when cut short.
    pub fn decode(payload: &[u8]) -> Result<Self, PayloadError> {
        let mut reader = Reader::new(payload);
        reader.magic()?;
        Ok(Self {
            agent_accepts: read_range(&mut reader)?,
            agent: reader.text("agent name")?,
        })
    }

    /// Which side is behind, seen from a desktop that accepts `desktop`.
    /// `None` when neither is simply older (an unusable range).
    pub fn older(&self, desktop: VersionRange) -> Option<Older> {
        if !self.agent_accepts.is_valid() || !desktop.is_valid() {
            None
        } else if self.agent_accepts.max < desktop.min {
            Some(Older::Agent)
        } else if self.agent_accepts.min > desktop.max {
            Some(Older::Desktop)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range(min: u16, max: u16) -> VersionRange {
        VersionRange::new(min, max)
    }

    #[test]
    fn the_highest_shared_version_is_chosen() {
        assert_eq!(negotiate(range(1, 1), range(1, 1)), Some(1));
        assert_eq!(negotiate(range(1, 3), range(2, 5)), Some(3));
        assert_eq!(negotiate(range(2, 5), range(1, 3)), Some(3));
        assert_eq!(negotiate(range(1, 4), range(4, 9)), Some(4));
    }

    #[test]
    fn ranges_without_a_shared_version_or_unusable_ranges_do_not_agree() {
        assert_eq!(negotiate(range(1, 1), range(2, 3)), None);
        assert_eq!(negotiate(range(4, 6), range(1, 3)), None);
        assert_eq!(negotiate(range(0, 0), range(0, 3)), None);
        assert_eq!(negotiate(range(3, 1), range(1, 3)), None);
    }

    #[test]
    fn a_version_mismatch_is_answered_with_the_supported_range() {
        // As observed in MON-SPIKE-02: HELLO 2..=3 against an agent of 1..=1.
        let hello = Hello {
            accepts: range(2, 3),
            client: "senvakara/0.9.0".into(),
        };
        let frame = answer_hello(range(1, 1), "senvakara-agent 0.5.0", &hello);
        assert_eq!(frame.kind, Kind::Mismatch);
        assert_eq!(frame.id, CONNECTION_ID);
        let mismatch = Mismatch::decode(&frame.payload).unwrap();
        assert_eq!(mismatch.agent_accepts, range(1, 1));
        assert_eq!(mismatch.agent, "senvakara-agent 0.5.0");
        assert_eq!(mismatch.older(hello.accepts), Some(Older::Agent));
    }

    #[test]
    fn a_newer_agent_tells_an_old_desktop_to_update_itself() {
        let mismatch = Mismatch {
            agent_accepts: range(3, 4),
            agent: "a".into(),
        };
        assert_eq!(mismatch.older(range(1, 2)), Some(Older::Desktop));
    }

    #[test]
    fn overlapping_ranges_are_welcomed_with_the_chosen_version() {
        let hello = Hello {
            accepts: range(1, 2),
            client: "senvakara/0.5.0".into(),
        };
        let frame = answer_hello(range(1, 1), "agent", &hello);
        assert_eq!(frame.kind, Kind::Welcome);
        let welcome = Welcome::decode(&frame.payload).unwrap();
        assert_eq!(welcome.version, 1);
        assert_eq!(welcome.agent_accepts, range(1, 1));
    }

    #[test]
    fn hello_round_trips_and_a_payload_without_magic_is_refused() {
        let hello = Hello {
            accepts: range(1, 2),
            client: "senvakara/0.5.0".into(),
        };
        let frame = hello.to_frame();
        assert_eq!(&frame.payload[..4], b"SVKA");
        assert_eq!(Hello::decode(&frame.payload), Ok(hello));
        assert_eq!(
            Hello::decode(b"SSH-2.0-OpenSSH"),
            Err(PayloadError::NoMagic)
        );
        assert_eq!(
            Welcome::decode(b"SVKA\x01"),
            Err(PayloadError::Truncated("version"))
        );
    }
}
