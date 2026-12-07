//! Which way input reaches the server, decided by the server's Input
//! Capability Set (MS-RDPBCGR 2.2.7.1.6).
//!
//! Fast-path input (TS_FP_INPUT_PDU) may only be sent when the server set
//! INPUT_FLAG_FASTPATH_INPUT or INPUT_FLAG_FASTPATH_INPUT2. Otherwise each
//! batch goes as one slow-path TS_INPUT_PDU inside a Share Data PDU, encoded
//! by IronRDP with the session's user channel, I/O channel and share id. The
//! flags come with every capability exchange, so a deactivation-reactivation
//! sequence decides the path again.

use ironrdp_pdu::input::fast_path::{FastPathInputEvent, KeyboardFlags};
use ironrdp_pdu::input::sync::SyncToggleFlags;
use ironrdp_pdu::input::{scan_code, unicode};
use ironrdp_pdu::input::{InputEvent, InputEventPdu, ScanCodePdu, SyncPdu, UnicodePdu};
use ironrdp_pdu::rdp::capability_sets::InputFlags;
use ironrdp_pdu::rdp::headers::ShareDataPdu;
use ironrdp_pdu::WriteBuf;
use ironrdp_session::image::DecodedImage;
use ironrdp_session::{ActiveStage, ActiveStageOutput, SessionResult};

/// How input events are sent to the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputPath {
    Fast,
    Slow,
}

impl InputPath {
    /// The path the server's Input Capability Set flags allow. A server that
    /// sent no Input Capability Set has empty flags, so it gets slow-path.
    pub fn for_server(flags: InputFlags) -> Self {
        if flags.intersects(InputFlags::FASTPATH_INPUT | InputFlags::FASTPATH_INPUT_2) {
            Self::Fast
        } else {
            Self::Slow
        }
    }
}

/// Encodes `events` for `path`. The outputs are the frames to write, plus a
/// graphics update when the pointer drawn into `image` moved.
pub fn encode(
    stage: &mut ActiveStage,
    image: &mut DecodedImage,
    path: InputPath,
    events: &[FastPathInputEvent],
) -> SessionResult<Vec<ActiveStageOutput>> {
    if path == InputPath::Fast {
        return stage.process_fastpath_input(image, events);
    }
    let slow: Vec<InputEvent> = events.iter().filter_map(slow_path_event).collect();
    let mut outputs = Vec::new();
    if !slow.is_empty() {
        let mut frame = WriteBuf::new();
        stage.encode_static(&mut frame, ShareDataPdu::Input(InputEventPdu(slow)))?;
        outputs.push(ActiveStageOutput::ResponseFrame(frame.filled().to_vec()));
    }
    // IronRDP moves the drawn pointer only in its fast-path encoder (the image
    // method is crate-private). Run it on the last move alone for the drawing
    // and keep only the graphics update: its fast-path frame is never sent.
    let last_move = events.iter().rev().find(|event| {
        matches!(
            event,
            FastPathInputEvent::MouseEvent(_) | FastPathInputEvent::MouseEventEx(_)
        )
    });
    if let Some(event) = last_move {
        let drawn = stage.process_fastpath_input(image, std::slice::from_ref(event))?;
        outputs.extend(
            drawn
                .into_iter()
                .filter(|output| matches!(output, ActiveStageOutput::GraphicsUpdate(_))),
        );
    }
    Ok(outputs)
}

/// The slow-path form of a fast-path event (MS-RDPBCGR 2.2.8.1.1.3.1.1).
/// Fast-path and slow-path keyboard events carry the same release and
/// extended bits in different places; pointer events are the same structure.
/// A QoE timestamp exists only in fast-path and is dropped.
fn slow_path_event(event: &FastPathInputEvent) -> Option<InputEvent> {
    Some(match event {
        FastPathInputEvent::KeyboardEvent(flags, code) => {
            let mut slow = scan_code::KeyboardFlags::empty();
            slow.set(
                scan_code::KeyboardFlags::RELEASE,
                flags.contains(KeyboardFlags::RELEASE),
            );
            slow.set(
                scan_code::KeyboardFlags::EXTENDED,
                flags.contains(KeyboardFlags::EXTENDED),
            );
            slow.set(
                scan_code::KeyboardFlags::EXTENDED_1,
                flags.contains(KeyboardFlags::EXTENDED1),
            );
            InputEvent::ScanCode(ScanCodePdu {
                flags: slow,
                key_code: u16::from(*code),
            })
        }
        FastPathInputEvent::UnicodeKeyboardEvent(flags, code) => {
            let mut slow = unicode::KeyboardFlags::empty();
            slow.set(
                unicode::KeyboardFlags::RELEASE,
                flags.contains(KeyboardFlags::RELEASE),
            );
            InputEvent::Unicode(UnicodePdu {
                flags: slow,
                unicode_code: *code,
            })
        }
        FastPathInputEvent::MouseEvent(pdu) => InputEvent::Mouse(*pdu),
        FastPathInputEvent::MouseEventEx(pdu) => InputEvent::MouseX(*pdu),
        FastPathInputEvent::MouseEventRel(pdu) => InputEvent::MouseRel(*pdu),
        FastPathInputEvent::SyncEvent(flags) => InputEvent::Sync(SyncPdu {
            flags: SyncToggleFlags::from_bits_retain(u32::from(flags.bits())),
        }),
        FastPathInputEvent::QoeEvent(_) => return None,
    })
}

#[cfg(test)]
mod tests;
