//! A fake HTTP server on 127.0.0.1 for this crate's tests: it answers each
//! connection with the next queued reply and records the raw request, so
//! the real ureq client runs end to end without reaching the network.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

/// What the server does with one connection.
pub(crate) enum Reply {
    /// Writes these bytes, then closes.
    Raw(Vec<u8>),
    /// Reads the request, then says nothing for this long.
    Silent(Duration),
    /// Writes these bytes, then keeps the connection open this long.
    Hold(Vec<u8>, Duration),
}

/// A running fake server. The thread ends after its last reply.
pub(crate) struct FakeServer {
    /// `http://127.0.0.1:<port>`.
    pub(crate) base: String,
    seen: Arc<Mutex<Vec<String>>>,
}

impl FakeServer {
    pub(crate) fn start(replies: Vec<Reply>) -> FakeServer {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a free loopback port");
        let base = format!(
            "http://{}",
            listener.local_addr().expect("the bound address")
        );
        let seen = Arc::new(Mutex::new(Vec::new()));
        let record = seen.clone();
        thread::spawn(move || {
            for reply in replies {
                let Ok((stream, _)) = listener.accept() else {
                    return;
                };
                let mut reader = BufReader::new(stream);
                let request = read_request(&mut reader);
                record
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(request);
                let mut stream = reader.into_inner();
                match reply {
                    Reply::Raw(bytes) => {
                        let _ = stream.write_all(&bytes);
                        let _ = stream.flush();
                    }
                    Reply::Silent(wait) => thread::sleep(wait),
                    Reply::Hold(bytes, wait) => {
                        let _ = stream.write_all(&bytes);
                        let _ = stream.flush();
                        thread::sleep(wait);
                    }
                }
            }
        });
        FakeServer { base, seen }
    }

    /// The raw requests received so far, head and body.
    pub(crate) fn seen(&self) -> Vec<String> {
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// A full HTTP/1.1 response with a `Content-Length` and `Connection: close`.
pub(crate) fn reply(status: u16, headers: &[(&str, &str)], body: &str) -> Reply {
    let mut text = format!("HTTP/1.1 {status} Fake\r\n");
    for (name, value) in headers {
        text.push_str(&format!("{name}: {value}\r\n"));
    }
    text.push_str(&format!(
        "content-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    ));
    Reply::Raw(text.into_bytes())
}

/// The request head and, when it names a length, its body.
fn read_request(reader: &mut impl BufRead) -> String {
    let mut text = String::new();
    let mut length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return text;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().unwrap_or(0);
            }
        }
        let end = line == "\r\n";
        text.push_str(&line);
        if end {
            break;
        }
    }
    let mut body = vec![0u8; length];
    if reader.read_exact(&mut body).is_ok() {
        text.push_str(&String::from_utf8_lossy(&body));
    }
    text
}
