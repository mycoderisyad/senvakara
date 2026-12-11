//! MON-SPIKE-02 host side. Throw-away; not the agent.
//!
//! `mon02-agent serve <socket> [--idle SECS] [--lifetime SECS] [--mode OCTAL]`
//!   binds a Unix socket (mode 0660 by default), answers the spike protocol,
//!   one thread per connection and per request, and removes the socket and
//!   exits after `--lifetime` (default 1800 s) so nothing is left running.
//! `mon02-agent query <socket>`
//!   connects to the socket and copies stdin -> socket and socket -> stdout
//!   unbuffered (the exec fallback). It does not parse frames.
//!
//! Wire format (see ../../MON-SPIKE-02-transport.md, "Framing"):
//! `u32 LE length` of what follows, `u8 kind`, `u32 LE request id`, payload.

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("mon02-agent runs on Linux only");
    std::process::exit(2);
}

#[cfg(target_os = "linux")]
fn main() {
    linux::main();
}

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::HashMap;
    use std::fs::File;
    use std::io::{self, ErrorKind, Read, Write};
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};
    use std::thread;
    use std::time::{Duration, Instant};

    const AGENT_VERSION: &str = concat!("mon02-agent/", env!("CARGO_PKG_VERSION"));
    /// Protocol versions this side speaks.
    const PROTO_MIN: u16 = 1;
    const PROTO_MAX: u16 = 1;
    /// Largest frame body (kind + id + payload) either side accepts.
    const MAX_FRAME: u32 = 1 << 20;
    /// Most requests in flight on one connection.
    const MAX_ACTIVE: usize = 32;
    /// A write that blocks this long means the reader is gone or stuck.
    const WRITE_TIMEOUT: Duration = Duration::from_secs(30);

    // Desktop -> agent.
    const HELLO: u8 = 0x01;
    const REQUEST: u8 = 0x02;
    const CANCEL: u8 = 0x03;
    const PING: u8 = 0x04;
    // Agent -> desktop.
    const WELCOME: u8 = 0x81;
    const RESPONSE: u8 = 0x82;
    const CHUNK: u8 = 0x83;
    const END: u8 = 0x84;
    const ERROR: u8 = 0x85;
    const PONG: u8 = 0x86;
    const MISMATCH: u8 = 0x8E;

    // Spike methods (first payload byte of a REQUEST).
    const M_ECHO: u8 = 1;
    const M_BLOB: u8 = 2;
    const M_TAIL: u8 = 3;
    const M_SLEEP: u8 = 4;

    // ERROR codes.
    const E_PROTOCOL: u16 = 1;
    const E_ID_IN_USE: u16 = 2;
    const E_BUSY: u16 = 3;
    const E_UNKNOWN_METHOD: u16 = 4;
    const E_BAD_ARGS: u16 = 5;

    // END status.
    const END_DONE: u8 = 0;
    const END_CANCELLED: u8 = 1;

    static START: OnceLock<Instant> = OnceLock::new();

    fn log(msg: impl AsRef<str>) {
        let t = START.get_or_init(Instant::now).elapsed().as_secs_f64();
        eprintln!("[{t:9.3}] {}", msg.as_ref());
    }

    pub fn main() {
        START.get_or_init(Instant::now);
        let args: Vec<String> = std::env::args().collect();
        let code = match args.get(1).map(String::as_str) {
            Some("serve") if args.len() >= 3 => serve(&args[2], &args[3..]),
            Some("query") if args.len() == 3 => query(&args[2]),
            Some("--version") => {
                println!("{AGENT_VERSION} protocol {PROTO_MIN}..={PROTO_MAX}");
                0
            }
            _ => {
                eprintln!("usage: mon02-agent serve <socket> [--idle S] [--lifetime S] [--mode OCTAL] | query <socket> | --version");
                2
            }
        };
        std::process::exit(code);
    }

    // ------------------------------------------------------------ framing

    fn encode(kind: u8, id: u32, payload: &[u8]) -> Vec<u8> {
        let len = 5 + payload.len() as u32;
        let mut out = Vec::with_capacity(4 + len as usize);
        out.extend_from_slice(&len.to_le_bytes());
        out.push(kind);
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(payload);
        out
    }

    /// `Ok(None)` on a clean end of stream before a new frame.
    fn read_frame(r: &mut impl Read) -> io::Result<Option<(u8, u32, Vec<u8>)>> {
        let mut len = [0u8; 4];
        let mut got = 0;
        while got < 4 {
            match r.read(&mut len[got..]) {
                Ok(0) if got == 0 => return Ok(None),
                Ok(0) => return Err(io::Error::new(ErrorKind::UnexpectedEof, "eof inside a length")),
                Ok(n) => got += n,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        let n = u32::from_le_bytes(len);
        if !(5..=MAX_FRAME).contains(&n) {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                format!("frame length {n} outside 5..={MAX_FRAME}"),
            ));
        }
        let mut body = vec![0u8; n as usize];
        r.read_exact(&mut body)?;
        let id = u32::from_le_bytes(body[1..5].try_into().unwrap());
        Ok(Some((body[0], id, body[5..].to_vec())))
    }

    fn put_str(out: &mut Vec<u8>, s: &str) {
        let b = &s.as_bytes()[..s.len().min(u16::MAX as usize)];
        out.extend_from_slice(&(b.len() as u16).to_le_bytes());
        out.extend_from_slice(b);
    }

    fn u16_at(p: &[u8], at: usize) -> Option<u16> {
        p.get(at..at + 2).map(|b| u16::from_le_bytes(b.try_into().unwrap()))
    }

    fn u32_at(p: &[u8], at: usize) -> Option<u32> {
        p.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))
    }

    /// One writer per connection; whole frames under the lock, so frames of
    /// different requests never interleave.
    struct Writer(Mutex<UnixStream>);

    impl Writer {
        fn send(&self, kind: u8, id: u32, payload: &[u8]) -> io::Result<()> {
            let frame = encode(kind, id, payload);
            self.0.lock().unwrap().write_all(&frame)
        }

        fn error(&self, id: u32, code: u16, msg: &str) -> io::Result<()> {
            let mut p = code.to_le_bytes().to_vec();
            put_str(&mut p, msg);
            self.send(ERROR, id, &p)
        }

        fn end(&self, id: u32, status: u8, msg: &str) -> io::Result<()> {
            let mut p = vec![status];
            put_str(&mut p, msg);
            self.send(END, id, &p)
        }
    }

    // ------------------------------------------------------------ serve

    fn flag(rest: &[String], name: &str) -> Option<String> {
        rest.iter()
            .position(|a| a == name)
            .and_then(|i| rest.get(i + 1).cloned())
    }

    fn serve(path: &str, rest: &[String]) -> i32 {
        let idle = flag(rest, "--idle").and_then(|s| s.parse().ok()).unwrap_or(60u64);
        let lifetime = flag(rest, "--lifetime").and_then(|s| s.parse().ok()).unwrap_or(1800u64);
        let mode = flag(rest, "--mode")
            .and_then(|s| u32::from_str_radix(&s, 8).ok())
            .unwrap_or(0o660);
        let listener = match UnixListener::bind(path) {
            Ok(l) => l,
            Err(e) => {
                log(format!("bind {path}: {e}"));
                return 3;
            }
        };
        if let Err(e) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)) {
            log(format!("chmod {path}: {e}"));
            let _ = std::fs::remove_file(path);
            return 3;
        }
        log(format!(
            "{AGENT_VERSION} listening on {path} mode {mode:04o}, protocol {PROTO_MIN}..={PROTO_MAX}, idle {idle}s, lifetime {lifetime}s, uid {} gid {}",
            unsafe { libc::getuid() },
            unsafe { libc::getgid() }
        ));
        let owned = path.to_string();
        thread::spawn(move || {
            thread::sleep(Duration::from_secs(lifetime));
            let _ = std::fs::remove_file(&owned);
            log("lifetime over: socket removed, exiting");
            std::process::exit(0);
        });
        for (n, conn) in listener.incoming().enumerate() {
            match conn {
                Ok(s) => {
                    thread::spawn(move || connection(n + 1, s, Duration::from_secs(idle)));
                }
                Err(e) => log(format!("accept: {e}")),
            }
        }
        0
    }

    fn peer(s: &UnixStream) -> String {
        let mut c: libc::ucred = unsafe { std::mem::zeroed() };
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        let r = unsafe {
            libc::getsockopt(
                s.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                &mut c as *mut libc::ucred as *mut libc::c_void,
                &mut len,
            )
        };
        if r != 0 {
            return format!("unknown ({})", io::Error::last_os_error());
        }
        let comm = std::fs::read_to_string(format!("/proc/{}/comm", c.pid))
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|e| format!("? ({e})"));
        format!("pid {} ({comm}) uid {} gid {}", c.pid, c.uid, c.gid)
    }

    fn connection(n: usize, mut s: UnixStream, idle: Duration) {
        log(format!("conn {n}: from {}", peer(&s)));
        let _ = s.set_read_timeout(Some(idle));
        let w = match s.try_clone() {
            Ok(c) => {
                let _ = c.set_write_timeout(Some(WRITE_TIMEOUT));
                Arc::new(Writer(Mutex::new(c)))
            }
            Err(e) => {
                log(format!("conn {n}: clone: {e}"));
                return;
            }
        };

        // Handshake: the first frame must be HELLO with id 0.
        match read_frame(&mut s) {
            Ok(Some((HELLO, 0, p))) => {
                let (Some(min), Some(max)) = (u16_at(&p, 0), u16_at(&p, 2)) else {
                    let _ = w.error(0, E_PROTOCOL, "HELLO too short");
                    return;
                };
                let name_len = u16_at(&p, 4).unwrap_or(0) as usize;
                let name = p
                    .get(6..6 + name_len)
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .unwrap_or_default();
                let lo = min.max(PROTO_MIN);
                let hi = max.min(PROTO_MAX);
                let mut out = Vec::new();
                if lo > hi {
                    out.extend_from_slice(&PROTO_MIN.to_le_bytes());
                    out.extend_from_slice(&PROTO_MAX.to_le_bytes());
                    put_str(&mut out, AGENT_VERSION);
                    let _ = w.send(MISMATCH, 0, &out);
                    log(format!(
                        "conn {n}: {name:?} wants {min}..={max}, we speak {PROTO_MIN}..={PROTO_MAX}: MISMATCH sent, closing"
                    ));
                    return;
                }
                out.extend_from_slice(&hi.to_le_bytes());
                out.extend_from_slice(&PROTO_MIN.to_le_bytes());
                out.extend_from_slice(&PROTO_MAX.to_le_bytes());
                put_str(&mut out, AGENT_VERSION);
                if w.send(WELCOME, 0, &out).is_err() {
                    return;
                }
                log(format!("conn {n}: {name:?} speaks {min}..={max}: version {hi}"));
            }
            Ok(Some((kind, id, _))) => {
                let _ = w.error(0, E_PROTOCOL, "the first frame must be HELLO with id 0");
                log(format!("conn {n}: first frame kind {kind:#x} id {id}: refused"));
                return;
            }
            Ok(None) => {
                log(format!("conn {n}: closed before HELLO"));
                return;
            }
            Err(e) => {
                log(format!("conn {n}: before HELLO: {e}"));
                return;
            }
        }

        let active: Arc<Mutex<HashMap<u32, Arc<AtomicBool>>>> = Arc::default();
        loop {
            match read_frame(&mut s) {
                Ok(None) => {
                    log(format!("conn {n}: peer closed (EOF)"));
                    break;
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    log(format!("conn {n}: no frame for {}s: peer presumed dead, closing", idle.as_secs()));
                    break;
                }
                Err(e) => {
                    log(format!("conn {n}: read: {e}: closing"));
                    let _ = w.error(0, E_PROTOCOL, &e.to_string());
                    break;
                }
                Ok(Some((kind, id, p))) => match kind {
                    PING => {
                        let _ = w.send(PONG, 0, &p);
                    }
                    CANCEL => {
                        if let Some(f) = active.lock().unwrap().get(&id) {
                            f.store(true, Ordering::SeqCst);
                        }
                    }
                    REQUEST if id != 0 => {
                        let flag = Arc::new(AtomicBool::new(false));
                        {
                            let mut map = active.lock().unwrap();
                            if map.contains_key(&id) {
                                let _ = w.error(id, E_ID_IN_USE, "request id already in use");
                                continue;
                            }
                            if map.len() >= MAX_ACTIVE {
                                let _ = w.error(id, E_BUSY, "too many requests in flight");
                                continue;
                            }
                            map.insert(id, flag.clone());
                        }
                        let (w, active) = (w.clone(), active.clone());
                        thread::spawn(move || {
                            if let Err(e) = run(&w, id, &p, &flag) {
                                log(format!("conn {n}: request {id}: write failed: {e} (peer gone)"));
                            }
                            active.lock().unwrap().remove(&id);
                        });
                    }
                    _ => {
                        let _ = w.error(id, E_PROTOCOL, &format!("unexpected frame kind {kind:#x}"));
                    }
                },
            }
        }
        for f in active.lock().unwrap().values() {
            f.store(true, Ordering::SeqCst);
        }
        let _ = s.shutdown(std::net::Shutdown::Both);
    }

    fn run(w: &Writer, id: u32, p: &[u8], cancel: &AtomicBool) -> io::Result<()> {
        match p.first().copied() {
            Some(M_ECHO) => w.send(RESPONSE, id, &p[1..]),
            Some(M_BLOB) => {
                let (Some(total), Some(chunk)) = (u32_at(p, 1), u32_at(p, 5)) else {
                    return w.error(id, E_BAD_ARGS, "BLOB needs u32 total, u32 chunk");
                };
                let chunk = chunk.clamp(1, MAX_FRAME - 5) as usize;
                let data: Vec<u8> = (0..chunk).map(|i| (i % 251) as u8).collect();
                let mut left = total as usize;
                while left > 0 {
                    if cancel.load(Ordering::SeqCst) {
                        return w.end(id, END_CANCELLED, "cancelled");
                    }
                    let n = left.min(chunk);
                    w.send(CHUNK, id, &data[..n])?;
                    left -= n;
                }
                w.end(id, END_DONE, "")
            }
            Some(M_TAIL) => {
                let every = Duration::from_millis(u32_at(p, 1).unwrap_or(100).into());
                let mut i = 0u64;
                loop {
                    if cancel.load(Ordering::SeqCst) {
                        return w.end(id, END_CANCELLED, "cancelled");
                    }
                    let line = format!("tail line {i}\n");
                    w.send(CHUNK, id, line.as_bytes())?;
                    i += 1;
                    thread::sleep(every);
                }
            }
            Some(M_SLEEP) => {
                thread::sleep(Duration::from_millis(u32_at(p, 1).unwrap_or(0).into()));
                w.send(RESPONSE, id, b"slept")
            }
            _ => w.error(id, E_UNKNOWN_METHOD, "unknown method"),
        }
    }

    // ------------------------------------------------------------ query

    /// stdin -> socket, socket -> stdout, unbuffered both ways. Exits when
    /// the socket side ends; stdin EOF half-closes the socket so the agent
    /// sees the end of the request stream.
    fn query(path: &str) -> i32 {
        let sock = match UnixStream::connect(path) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("query: cannot connect to {path}: {e}");
                return 3;
            }
        };
        let mut up = sock.try_clone().expect("clone socket");
        thread::spawn(move || {
            // fd 0 without std's buffering.
            let mut stdin = unsafe { File::from_raw_fd(0) };
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                match stdin.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if up.write_all(&buf[..n]).is_err() {
                            break;
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
            let _ = up.shutdown(std::net::Shutdown::Write);
            std::mem::forget(stdin);
        });
        let mut down = sock;
        // fd 1 without std's line buffering.
        let mut stdout = unsafe { File::from_raw_fd(1) };
        let mut buf = vec![0u8; 64 * 1024];
        let code = loop {
            match down.read(&mut buf) {
                Ok(0) => break 0,
                Ok(n) => {
                    if stdout.write_all(&buf[..n]).is_err() {
                        break 4;
                    }
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => {
                    eprintln!("query: socket read: {e}");
                    break 5;
                }
            }
        };
        std::mem::forget(stdout);
        code
    }
}
