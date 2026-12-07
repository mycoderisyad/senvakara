# senvakara-rdp

The RDP client of Senvakara as a separate helper process (`senvakara-rdp.exe`).
Status: proof of concept. Tested against in-process fakes, and by hand against
one real server (Ubuntu with xrdp, TLS only: certificate pinned, session
connected, picture shown). NLA and Windows are not tested (see "Not verified").

Why a separate process and workspace: IronRDP pins pre-release `picky`, `pkcs1`
and `rsa` versions that conflict with `russh` in the main workspace, so this
crate has its own `[workspace]` and `Cargo.lock`, and the root `Cargo.toml`
excludes it. A side benefit: the decoders that parse server-controlled bitmap
data run outside the app process.

## Build and check

```sh
cd rdp-helper
cargo build                      # target/debug/senvakara-rdp.exe
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

To build the helper and put it next to the app in one step, from any folder:

```sh
node tools/build/rdp-helper.mjs            # target/debug/senvakara-rdp.exe
node tools/build/rdp-helper.mjs --release  # target/release/senvakara-rdp.exe
```

It runs the `cargo build --locked` above and copies the result into the main
workspace's target folder, beside `senvakara.exe` of the same profile.

The build uses the ring crypto provider only: no `aws-lc-sys` (NASM/CMake) and
no `zstd-sys`. One C build remains: `libz-sys` (zlib, built with the C compiler
through `cc`), pulled in by `winscard` through `sspi`'s `scard` feature, which
`ironrdp-connector` enables unconditionally.

## How the app talks to it

The app spawns the helper with no arguments and no extra environment, and talks
over the child's stdin and stdout only: no socket, no listener. stderr carries
only short fixed lines such as `senvakara-rdp: internal error`, never data.

One helper does one job:

- **Probe**: the app sends `Probe`. The helper answers with exactly one
  message, `Cert` or `Ended`, and exits. No credentials are involved and the
  TLS handshake is aborted as soon as the certificate is seen.
- **Session**: the app sends `Connect`, then `Password` as the very next
  message. The helper answers `Connected` once the session runs, then `Frame`
  messages, and finally exactly one `Ended`, then exits. Input messages
  (`Key`, `Pointer`, `ReleaseAll`, `CtrlAltDel`) sent before `Connected` are
  dropped; `Visible` is remembered (the default is visible).

Closing stdin, or sending `Close`, ends the job at any point: a running session
first releases held keys and buttons and asks the server for a graceful
shutdown (at most 2 s). The helper never keeps a session alive on its own. A
malformed message from the app is treated like a closed stdin.

### Frames

Every message, both directions:

```text
u32 LE  length   bytes that follow (tag + payload), at least 1
u8      tag
...     payload  fields in the order below, no padding
```

Field encodings: `u8`; `u16 LE`; `u32 LE`; `bool` = one byte 0 or 1 (other
values are refused); `str` = `u16 LE` byte length + UTF-8 bytes. Bytes left
over after the last field are refused. Frames from the app are capped at
16 KiB (length field <= 16384); a larger length is refused before it is read.

App to helper:

| tag  | message    | payload |
|------|------------|---------|
| 0x01 | Probe      | str host, u16 port |
| 0x02 | Connect    | str host, u16 port, str user, str domain (empty = none), str pin, bool expect_nla, u16 width, u16 height |
| 0x03 | Password   | the password as raw UTF-8, the whole payload, no length prefix (at most 1024 bytes) |
| 0x10 | Key        | u32 keysym (X11), bool down |
| 0x11 | Pointer    | u16 x, u16 y, u8 mask |
| 0x12 | ReleaseAll | (empty) |
| 0x13 | CtrlAltDel | (empty) |
| 0x14 | Visible    | bool visible |
| 0x1F | Close      | (empty) |

Field rules: `host` 1..=255 bytes, no whitespace or control characters; `port`
not 0; `user` 1..=256 bytes; `domain` 0..=256 bytes; `pin` exactly the
fingerprint format below; `width`/`height` within the size limits.
`expect_nla` is true when the host was trusted while it offered NLA.
`mask` bits: 1 left, 2 middle, 4 right, 8 wheel up, 16 wheel down (VNC style:
the app sends the wheel bit set and then cleared; one notch per 0-to-1 edge).
Pointer coordinates are desktop pixels and are clamped to the desktop.

Helper to app:

| tag  | message   | payload |
|------|-----------|---------|
| 0x81 | Cert      | str fingerprint, str subject, str issuer, str not_after, u8 security |
| 0x82 | Connected | u16 width, u16 height, u8 security |
| 0x83 | Frame     | u16 width, u16 height, then width * height * 4 bytes |
| 0x8F | Ended     | u8 code, str message |

- `fingerprint`: `SHA256:` followed by 32 uppercase hex pairs separated by
  colons, the SHA-256 of the leaf certificate's DER. This is the `pin` value.
- `subject`, `issuer`: RFC 4514 strings, control characters removed, at most
  512 bytes. Server-controlled: show them as untrusted text.
- `not_after`: `YYYY-MM-DDTHH:MM:SSZ`.
- `security`: 1 = NLA (CredSSP), 2 = TLS only.
- `Frame`: the whole desktop, RGBA, rows top to bottom, alpha always 255. Sent
  at most every 33 ms, only while visible, only when something changed, and
  never before the previous frame was completely written. The size can change
  after a server reactivation; always use the size in the message.
- `Ended.message`: a fixed English sentence per code, never server text.

End codes:

| code | name                 | meaning |
|------|----------------------|---------|
| 0    | closed               | the app sent Close or closed stdin |
| 1    | not_trusted          | no usable pin for this host |
| 2    | cert_changed         | the host presented another certificate than the pinned one |
| 3    | downgrade            | trusted with NLA, now anything weaker: TLS only or Standard RDP Security |
| 4    | legacy_security_only | the host offers only Standard RDP Security (not trusted with NLA) |
| 5    | auth_failed          | CredSSP refused the user name or password |
| 6    | unreachable          | TCP connect failed, was refused or timed out |
| 7    | timeout              | the negotiation, TLS or the RDP sequence took too long |
| 8    | too_large            | the desktop size is outside the limits |
| 9    | redirect             | the server asked for a redirection (refused) |
| 10   | server_closed        | the server ended the session or closed the connection |
| 11   | protocol             | anything else the helper refuses |

`closed` (0) is an addition to the codes the design asked for, so that every
job ends with an `Ended` message the app can match.

## Security properties

- TLS always. NLA (CredSSP) when the server selects HYBRID or HYBRID_EX; TLS
  only (SSL) is accepted because the certificate is pinned. Standard RDP
  Security is never offered and is refused when selected: an RDP_NEG_FAILURE
  `SSL_NOT_ALLOWED_BY_SERVER`, an RDP_NEG_RSP selecting PROTOCOL_RDP and an
  X.224 Connection Confirm without negotiation data all end with
  `legacy_security_only`. The helper reads the confirm itself before IronRDP
  does, because IronRDP refuses a protocol it did not offer only with a text
  reason. With `expect_nla` the helper offers only HYBRID | HYBRID_EX, and a
  server that answers with anything weaker (TLS only or Standard RDP Security)
  is refused as a downgrade.
- Input goes as fast-path only when the server's Input Capability Set has
  `INPUT_FLAG_FASTPATH_INPUT` or `INPUT_FLAG_FASTPATH_INPUT2`; otherwise as a
  slow-path Input PDU in a Share Data PDU, encoded by IronRDP with the session's
  channel and share ids. The choice is made again after every reactivation.
- The X.224 request carries no user name (no `mstshash` cookie). Bytes the
  server sends ahead of the TLS handshake are refused.
- The certificate is pinned inside the TLS handshake by our own verifier
  (`tls.rs`, `PinVerifier`): SHA-256 of the leaf DER must equal the pin, and
  the handshake signature is verified with rustls' own TLS 1.2/1.3 signature
  checks against that certificate (a server that has the certificate but not
  its key is refused). No session resumption, no key log, ring provider only.
  After the handshake the leaf is checked again, and the public key CredSSP
  binds to is taken from that same certificate.
- Only after the pin check does the connector get the user name and password.
  CredSSP runs with a network client that refuses every Kerberos KDC request,
  so the helper opens no other connection (DNS resolution of the host name is
  the only other lookup).
- Server redirection is refused, auto-reconnect cookies are dropped.
- No virtual channels: no clipboard, drive, smart card or audio. Client name
  `senvakara`, keyboard layout 0x409, 32 bpp, pointer drawn into the image.
- Limits (`limits.rs`): each desktop side 1..=8192 and at most 16,777,216
  pixels, checked before every image is created, also after a reactivation.
  Probe 8 s; TCP connect 10 s; negotiation + TLS 10 s; CredSSP and the rest
  of the sequence 30 s; each write 5 s; graceful shutdown 2 s.
- Secrets: the password arrives in its own message, goes straight into a
  `Zeroizing<String>`, moves into the connector after the pin check and the
  wrapper is dropped right after. It is never logged, never in an error, never
  in argv or the environment. No `tracing`/`log` subscriber is installed.

## Not verified

- Only one real RDP server was connected to (by the owner, by hand, recorded
  2026-12-07): Ubuntu with xrdp, TLS only. The certificate was pinned, the
  session connected and the picture was shown. No Windows host and no NLA:
  CredSSP has only been compiled, not run against a server. Input,
  reactivation and graceful shutdown are not reported for that run. The probe
  was earlier tried against the test host 10.30.30.3:3389, which was
  unreachable from the build machine.
- The fast-path or slow-path choice and the slow-path frames are tested only
  against IronRDP's own decoders, never against a server. The Unicode, mouse X
  and relative mouse flags of the Input Capability Set are not checked yet:
  non-ASCII characters go as Unicode events even to a server that did not set
  `INPUT_FLAG_UNICODE`.
- The Standard RDP Security answers are tested against a fake server sending
  the bytes from MS-RDPBCGR, not against a real old server.
- Copies of the password made inside IronRDP and sspi (the connector's
  configuration, the CredSSP identity, the Client Info PDU) are plain
  `String`s freed without being wiped; the helper cannot reach them. The
  standard library's stdin buffer is not wiped either.
- rustls refuses some older servers: no RSA key exchange and no TLS 1.0/1.1.
