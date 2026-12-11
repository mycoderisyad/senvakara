use super::*;

fn ping(id: u32, payload: &[u8]) -> Frame {
    Frame::new(Kind::Ping, id, payload.to_vec())
}

fn decode_all(decoder: &mut Decoder) -> Result<Vec<Frame>, FrameError> {
    let mut out = Vec::new();
    while let Some(frame) = decoder.next_frame()? {
        out.push(frame);
    }
    Ok(out)
}

/// A small xorshift generator, so the garbage tests need no crate and are
/// the same on every run.
struct Noise(u64);

impl Noise {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

#[test]
fn a_frame_encodes_to_length_kind_id_and_payload() {
    let bytes = Frame::new(Kind::Request, 7, b"{}".to_vec())
        .encode()
        .unwrap();
    assert_eq!(bytes, [7, 0, 0, 0, 0x02, 7, 0, 0, 0, b'{', b'}']);
}

#[test]
fn every_kind_byte_maps_back_to_its_kind() {
    for byte in 0..=u8::MAX {
        if let Some(kind) = Kind::from_byte(byte) {
            assert_eq!(kind.byte(), byte);
            assert_eq!(kind.is_from_desktop(), byte < 0x80);
        }
    }
    assert_eq!(Kind::from_byte(0x00), None);
    assert_eq!(Kind::from_byte(0x7f), None);
}

#[test]
fn a_frame_split_into_single_bytes_is_decoded_once_complete() {
    let frame = ping(3, &42u64.to_le_bytes());
    let bytes = frame.encode().unwrap();
    let mut decoder = Decoder::new();
    for (i, byte) in bytes.iter().enumerate() {
        decoder.push(std::slice::from_ref(byte));
        let got = decoder.next_frame().unwrap();
        if i + 1 < bytes.len() {
            assert_eq!(got, None, "byte {i}");
        } else {
            assert_eq!(got, Some(frame.clone()));
        }
    }
    assert_eq!(decoder.buffered(), 0);
    assert_eq!(decoder.finish(), Ok(()));
}

#[test]
fn frames_joined_in_one_read_come_out_in_order() {
    let frames = [
        ping(1, b""),
        Frame::new(Kind::Request, 2, b"{\"method\":\"agent.info\"}".to_vec()),
        Frame::new(Kind::Cancel, 2, Vec::new()),
    ];
    let mut bytes = Vec::new();
    for frame in &frames {
        bytes.extend(frame.encode().unwrap());
    }
    // Half of the next frame arrives with them.
    let tail = ping(9, b"tail").encode().unwrap();
    bytes.extend_from_slice(&tail[..6]);

    let mut decoder = Decoder::new();
    decoder.push(&bytes);
    assert_eq!(decode_all(&mut decoder).unwrap(), frames);
    assert_eq!(decoder.buffered(), 6);
    decoder.push(&tail[6..]);
    assert_eq!(decode_all(&mut decoder).unwrap(), [ping(9, b"tail")]);
}

#[test]
fn an_oversize_length_is_refused_from_its_four_bytes_alone() {
    let mut decoder = Decoder::new();
    decoder.push(&(MAX_FRAME_LEN + 1).to_le_bytes());
    assert_eq!(
        decoder.next_frame(),
        Err(FrameError::BadLength(MAX_FRAME_LEN + 1))
    );
    // The decoder stays failed and keeps nothing.
    decoder.push(&[0; 64]);
    assert_eq!(decoder.buffered(), 0);
    assert!(decoder.next_frame().is_err());
}

#[test]
fn the_largest_allowed_frame_passes_and_one_byte_more_does_not_encode() {
    let payload = vec![0xAB; MAX_FRAME_LEN as usize - 5];
    let frame = Frame::new(Kind::Chunk, 1, payload);
    let bytes = frame.encode().unwrap();
    let mut decoder = Decoder::new();
    decoder.push(&bytes);
    assert_eq!(decoder.next_frame().unwrap(), Some(frame));

    let too_big = Frame::new(Kind::Chunk, 1, vec![0; MAX_FRAME_LEN as usize - 4]);
    assert_eq!(
        too_big.encode(),
        Err(FrameError::TooLarge(MAX_FRAME_LEN as usize + 1))
    );
}

#[test]
fn a_length_too_short_for_kind_and_id_is_refused() {
    for len in 0..MIN_FRAME_LEN {
        let mut decoder = Decoder::new();
        decoder.push(&len.to_le_bytes());
        assert_eq!(decoder.next_frame(), Err(FrameError::BadLength(len)));
    }
}

#[test]
fn a_truncated_stream_is_reported_when_the_peer_closes() {
    let bytes = ping(1, b"12345678").encode().unwrap();
    let mut decoder = Decoder::new();
    decoder.push(&bytes[..bytes.len() - 3]);
    assert_eq!(decoder.next_frame(), Ok(None));
    assert_eq!(
        decoder.finish(),
        Err(FrameError::Truncated(bytes.len() - 3))
    );
}

#[test]
fn a_forced_command_banner_is_refused_as_a_bad_length() {
    // MON-SPIKE-02: `forced-command` read as a frame length of 1668444006.
    let mut decoder = Decoder::new();
    decoder.push(b"forced-command\n");
    assert_eq!(
        decoder.next_frame(),
        Err(FrameError::BadLength(1_668_444_006))
    );
}

#[test]
fn an_unknown_kind_is_refused_before_the_body_arrives() {
    let mut decoder = Decoder::new();
    decoder.push(&[5, 0, 0, 0, 0x7f]);
    assert_eq!(decoder.next_frame(), Err(FrameError::UnknownKind(0x7f)));
}

#[test]
fn random_garbage_in_random_pieces_never_panics() {
    let mut noise = Noise(0x9E37_79B9_7F4A_7C15);
    for round in 0..2_000 {
        let len = (noise.next() % 64) as usize;
        let mut bytes: Vec<u8> = (0..len).map(|_| noise.next() as u8).collect();
        // Every other round starts with a plausible length so the decoder
        // also reaches the kind and body checks.
        if round % 2 == 0 && bytes.len() >= 4 {
            let plausible = 5 + (noise.next() % 40) as u32;
            bytes[..4].copy_from_slice(&plausible.to_le_bytes());
        }
        let mut decoder = Decoder::new();
        let mut rest = &bytes[..];
        while !rest.is_empty() {
            let take = 1 + (noise.next() as usize % rest.len());
            decoder.push(&rest[..take]);
            rest = &rest[take..];
            if decode_all(&mut decoder).is_err() {
                break;
            }
        }
        let _ = decoder.finish();
    }
}
