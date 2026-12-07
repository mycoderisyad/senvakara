//! Size caps and timeouts. Every number the helper enforces lives here so the
//! limits can be reviewed in one place.

use std::time::Duration;

/// Longest side of a desktop the helper will decode, in pixels.
pub const MAX_SIDE: u16 = 8192;

/// Most pixels of a desktop the helper will decode (4096 x 4096): 64 MiB of RGBA.
pub const MAX_PIXELS: u32 = 16_777_216;

/// The whole probe: TCP connect, X.224 negotiation and the TLS handshake.
pub const PROBE: Duration = Duration::from_secs(8);

/// TCP connect of a session.
pub const TCP_CONNECT: Duration = Duration::from_secs(10);

/// X.224 negotiation plus the TLS handshake of a session.
pub const NEGOTIATE: Duration = Duration::from_secs(10);

/// CredSSP and the rest of the RDP connection sequence after TLS; also used for
/// a server's deactivation-reactivation sequence.
pub const FINALIZE: Duration = Duration::from_secs(30);

/// Each single write, to the server or to the app on stdout.
pub const WRITE: Duration = Duration::from_secs(5);

/// How long a graceful RDP shutdown may take before the socket is dropped.
pub const SHUTDOWN: Duration = Duration::from_secs(2);

/// Shortest gap between two frames sent to the app (about 30 per second).
pub const FRAME_INTERVAL: Duration = Duration::from_millis(33);

/// Whether a desktop of `width` x `height` may be decoded: each side
/// 1..=[`MAX_SIDE`] and at most [`MAX_PIXELS`] pixels. Checked before every
/// `DecodedImage::new`, because the server picks the size.
pub fn desktop_fits(width: u16, height: u16) -> bool {
    let sides = (1..=MAX_SIDE).contains(&width) && (1..=MAX_SIDE).contains(&height);
    sides && u32::from(width) * u32::from(height) <= MAX_PIXELS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_desktops_fit() {
        assert!(desktop_fits(1, 1));
        assert!(desktop_fits(1920, 1080));
        assert!(desktop_fits(4096, 4096));
        assert!(desktop_fits(8192, 2048));
    }

    #[test]
    fn empty_oversized_or_too_many_pixels_are_refused() {
        assert!(!desktop_fits(0, 768));
        assert!(!desktop_fits(1024, 0));
        assert!(!desktop_fits(8193, 10));
        assert!(!desktop_fits(10, 8193));
        assert!(!desktop_fits(u16::MAX, u16::MAX));
        // Both sides allowed, but 8192 x 2049 is over the pixel cap.
        assert!(!desktop_fits(8192, 2049));
        assert!(!desktop_fits(4097, 4096));
    }
}
