//! The input path decision and the slow-path frames, decoded back with
//! IronRDP's own decoders.

use ironrdp_graphics::image_processing::PixelFormat;
use ironrdp_pdu::input::mouse::PointerFlags;
use ironrdp_pdu::input::MousePdu;
use ironrdp_pdu::mcs::SendDataRequest;
use ironrdp_pdu::rdp::headers::{ShareControlHeader, ShareControlPdu};
use ironrdp_pdu::x224::X224;
use ironrdp_session::ActiveStageBuilder;

use super::*;

const USER_CHANNEL: u16 = 1007;
const IO_CHANNEL: u16 = 1003;
const SHARE_ID: u32 = 0x0001_03EA;

fn stage() -> ActiveStage {
    ActiveStageBuilder {
        static_channels: Default::default(),
        user_channel_id: USER_CHANNEL,
        io_channel_id: IO_CHANNEL,
        message_channel_id: None,
        share_id: SHARE_ID,
        compression_type: None,
        enable_server_pointer: true,
        pointer_software_rendering: true,
    }
    .build()
}

fn image() -> DecodedImage {
    DecodedImage::new(PixelFormat::RgbA32, 64, 64)
}

fn frames(outputs: Vec<ActiveStageOutput>) -> Vec<Vec<u8>> {
    outputs
        .into_iter()
        .filter_map(|output| match output {
            ActiveStageOutput::ResponseFrame(frame) => Some(frame),
            _ => None,
        })
        .collect()
}

/// The MCS initiator, channel, share id and input events of a slow-path
/// input frame.
fn decode_slow(frame: &[u8]) -> (u16, u16, u32, Vec<InputEvent>) {
    let X224(request) = ironrdp_pdu::decode::<X224<SendDataRequest<'_>>>(frame).unwrap();
    let header = ironrdp_pdu::decode::<ShareControlHeader>(&request.user_data).unwrap();
    let ShareControlPdu::Data(data) = header.share_control_pdu else {
        panic!("not a Share Data PDU");
    };
    let ShareDataPdu::Input(InputEventPdu(events)) = data.share_data_pdu else {
        panic!("not an Input PDU");
    };
    (
        request.initiator_id,
        request.channel_id,
        header.share_id,
        events,
    )
}

fn key(flags: KeyboardFlags, code: u8) -> FastPathInputEvent {
    FastPathInputEvent::KeyboardEvent(flags, code)
}

fn mouse_move(x: u16, y: u16) -> FastPathInputEvent {
    FastPathInputEvent::MouseEvent(MousePdu {
        flags: PointerFlags::MOVE,
        number_of_wheel_rotation_units: 0,
        x_position: x,
        y_position: y,
    })
}

#[test]
fn fast_path_is_used_only_when_the_server_advertised_it() {
    assert_eq!(InputPath::for_server(InputFlags::empty()), InputPath::Slow);
    assert_eq!(
        InputPath::for_server(InputFlags::SCANCODES | InputFlags::UNICODE | InputFlags::MOUSEX),
        InputPath::Slow
    );
    assert_eq!(
        InputPath::for_server(InputFlags::FASTPATH_INPUT),
        InputPath::Fast
    );
    assert_eq!(
        InputPath::for_server(InputFlags::SCANCODES | InputFlags::FASTPATH_INPUT_2),
        InputPath::Fast
    );
}

#[test]
fn slow_path_keys_keep_the_release_and_extended_bits() {
    let press = slow_path_event(&key(KeyboardFlags::EXTENDED, 0x53));
    assert_eq!(
        press,
        Some(InputEvent::ScanCode(ScanCodePdu {
            flags: scan_code::KeyboardFlags::EXTENDED,
            key_code: 0x53,
        }))
    );
    let release = slow_path_event(&key(
        KeyboardFlags::RELEASE | KeyboardFlags::EXTENDED1,
        0x1D,
    ));
    assert_eq!(
        release,
        Some(InputEvent::ScanCode(ScanCodePdu {
            flags: scan_code::KeyboardFlags::RELEASE | scan_code::KeyboardFlags::EXTENDED_1,
            key_code: 0x1D,
        }))
    );
    let unicode = slow_path_event(&FastPathInputEvent::UnicodeKeyboardEvent(
        KeyboardFlags::RELEASE,
        0x00E9,
    ));
    assert_eq!(
        unicode,
        Some(InputEvent::Unicode(UnicodePdu {
            flags: unicode::KeyboardFlags::RELEASE,
            unicode_code: 0x00E9,
        }))
    );
    assert_eq!(slow_path_event(&FastPathInputEvent::QoeEvent(7)), None);
}

#[test]
fn slow_path_input_is_one_share_data_input_pdu_with_the_session_ids() {
    let mut stage = stage();
    let mut image = image();
    let events = [
        key(KeyboardFlags::empty(), 0x1E),
        key(KeyboardFlags::RELEASE, 0x1E),
        mouse_move(5, 6),
    ];
    let outputs = encode(&mut stage, &mut image, InputPath::Slow, &events).unwrap();
    let frames = frames(outputs);
    // One frame only: the fast-path frame made for drawing the pointer is
    // never among the outputs.
    assert_eq!(frames.len(), 1);
    let (initiator, channel, share_id, sent) = decode_slow(&frames[0]);
    assert_eq!(initiator, USER_CHANNEL);
    assert_eq!(channel, IO_CHANNEL);
    assert_eq!(share_id, SHARE_ID);
    let expected: Vec<InputEvent> = events.iter().filter_map(slow_path_event).collect();
    assert_eq!(sent, expected);
}

#[test]
fn fast_path_input_is_not_a_tpkt_frame() {
    let mut stage = stage();
    let mut image = image();
    let events = [key(KeyboardFlags::empty(), 0x1E)];
    let fast = frames(encode(&mut stage, &mut image, InputPath::Fast, &events).unwrap());
    assert_eq!(fast.len(), 1);
    // A fast-path header has action 0 in its two low bits; TPKT starts 0x03.
    assert_eq!(fast[0][0] & 0x03, 0);
    let slow = frames(encode(&mut stage, &mut image, InputPath::Slow, &events).unwrap());
    assert_eq!(slow[0][0], 0x03);
}

#[test]
fn slow_path_input_after_a_reactivation_uses_the_new_share_id() {
    let mut stage = stage();
    let mut image = image();
    let new_share = SHARE_ID + 1;
    assert!(stage.reactivate(IO_CHANNEL, USER_CHANNEL, new_share, true, true, 1600));
    let events = [key(KeyboardFlags::empty(), 0x1E)];
    let frames = frames(encode(&mut stage, &mut image, InputPath::Slow, &events).unwrap());
    assert_eq!(decode_slow(&frames[0]).2, new_share);
}

#[test]
fn nothing_is_sent_for_no_events() {
    let mut stage = stage();
    let mut image = image();
    for path in [InputPath::Fast, InputPath::Slow] {
        assert!(encode(&mut stage, &mut image, path, &[])
            .unwrap()
            .is_empty());
    }
}
