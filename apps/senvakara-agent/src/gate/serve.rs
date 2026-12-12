//! One gate connection: systemd accepted it (`Accept=yes`) and handed it
//! over as stdin and stdout. The head is read with a deadline and a cap,
//! decided, and only an allowed request reaches Docker; the answer is
//! streamed back until Docker ends it or the client goes away.

use std::io::{self, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use super::head::head_end;
use super::{decide, parse_head, Decision, MAX_HEAD};
use crate::log;

/// A client that has not sent its whole head by then is dropped.
const HEAD_DEADLINE: Duration = Duration::from_secs(10);

/// Connecting to Docker and writing the request may take this long.
const UPSTREAM_DEADLINE: Duration = Duration::from_secs(10);

/// How a connection ended, for the journal and the exit status.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Ended {
    Streamed,
    Refused(String),
    Failed(String),
}

pub(super) fn one_connection(docker: &Path) -> ExitCode {
    // The connection is stdin; a duplicate of it as a socket allows
    // deadlines. Anything but a socket means it was not started by the unit.
    let client = io::stdin()
        .as_fd()
        .try_clone_to_owned()
        .map(UnixStream::from)
        .and_then(|stream| {
            stream
                .set_read_timeout(Some(HEAD_DEADLINE))
                .map(|()| stream)
        });
    let client = match client {
        Ok(client) => client,
        Err(error) => {
            log(format_args!(
                "docker-gate: stdin is not a connection from the socket unit ({error})"
            ));
            return ExitCode::from(2);
        }
    };
    match handle(client, docker, true) {
        Ended::Streamed => ExitCode::SUCCESS,
        Ended::Refused(why) => {
            log(format_args!("docker-gate: refused: {why}"));
            ExitCode::from(1)
        }
        Ended::Failed(why) => {
            log(format_args!("docker-gate: {why}"));
            ExitCode::from(1)
        }
    }
}

/// Serves one client. With `exit_on_close`, the process ends as soon as the
/// client closes its side, so an idle stream (events) does not keep it.
pub(super) fn handle(mut client: UnixStream, docker: &Path, exit_on_close: bool) -> Ended {
    let head = match read_head(&mut client) {
        Ok(head) => head,
        Err(why) => return refuse(&mut client, why),
    };
    let head = match parse_head(&head) {
        Ok(head) => head,
        Err(error) => return refuse(&mut client, error.to_string()),
    };
    let upstream = match decide(&head.method, &head.target) {
        Decision::Allowed(upstream) => upstream,
        Decision::Refused(refusal) => return refuse(&mut client, refusal.to_string()),
    };
    let mut docker_stream = match connect(docker, &upstream.request()) {
        Ok(stream) => stream,
        Err(error) => {
            let why = format!("Docker cannot be reached at {} ({error})", docker.display());
            answer(&mut client, "502 Bad Gateway", "Docker cannot be reached");
            return Ended::Failed(why);
        }
    };
    if client.set_read_timeout(None).is_err() {
        return Ended::Failed("the client connection broke".into());
    }
    if exit_on_close {
        if let Ok(mut watch) = client.try_clone() {
            // Nothing the client sends now is read as a request.
            let _ = thread::Builder::new().name("client".into()).spawn(move || {
                let mut sink = [0u8; 512];
                while matches!(watch.read(&mut sink), Ok(n) if n > 0) {}
                std::process::exit(0);
            });
        }
    }
    match io::copy(&mut docker_stream, &mut client) {
        Ok(_) => Ended::Streamed,
        // The client went away mid-stream: an ordinary end.
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ended::Streamed,
        Err(error) => Ended::Failed(format!("streaming the answer failed ({error})")),
    }
}

/// Reads until the blank line that ends the head, at most [`MAX_HEAD`]
/// bytes. Bytes after it in the same read are kept, so the parser refuses
/// them as a body or a second request.
fn read_head(client: &mut UnixStream) -> Result<Vec<u8>, String> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    loop {
        let read = match client.read(&mut chunk) {
            Ok(0) => return Err("the client closed before the head ended".into()),
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(format!("no complete head in time ({error})")),
        };
        buf.extend_from_slice(&chunk[..read]);
        if head_end(&buf).is_some() {
            return Ok(buf);
        }
        if buf.len() > MAX_HEAD {
            return Err(format!("the request head is longer than {MAX_HEAD} bytes"));
        }
    }
}

fn connect(docker: &Path, request: &str) -> io::Result<UnixStream> {
    let mut stream = UnixStream::connect(docker)?;
    stream.set_write_timeout(Some(UPSTREAM_DEADLINE))?;
    stream.write_all(request.as_bytes())?;
    stream.set_write_timeout(None)?;
    Ok(stream)
}

fn refuse(client: &mut UnixStream, why: String) -> Ended {
    answer(client, "403 Forbidden", &why);
    Ended::Refused(why)
}

fn answer(client: &mut UnixStream, status: &str, text: &str) {
    let body = format!("{text}\n");
    let reply = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = client.set_write_timeout(Some(UPSTREAM_DEADLINE));
    let _ = client.write_all(reply.as_bytes());
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::Shutdown;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::thread;

    use super::*;

    /// A stand-in for Docker: records the one request it gets and answers
    /// with `reply`.
    fn fake_docker(reply: &'static [u8]) -> (std::path::PathBuf, thread::JoinHandle<Vec<u8>>) {
        let dir = std::env::temp_dir().join(format!(
            "sv-gate-{}-{:?}",
            std::process::id(),
            thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("docker.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut got = vec![0u8; 4096];
            let n = stream.read(&mut got).unwrap();
            got.truncate(n);
            stream.write_all(reply).unwrap();
            got
        });
        (path, handle)
    }

    #[test]
    fn an_allowed_request_reaches_docker_rebuilt_and_the_answer_comes_back() {
        let (docker, seen) = fake_docker(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n[]");
        let (mut client, server) = UnixStream::pair().unwrap();
        client
            .write_all(b"GET /v1.47/containers/json?all=1 HTTP/1.1\r\nHost: x\r\nX-Evil: 1\r\n\r\n")
            .unwrap();
        let ended = handle(server, &docker, false);
        assert_eq!(ended, Ended::Streamed);
        let mut answer = String::new();
        client.read_to_string(&mut answer).unwrap();
        assert!(answer.ends_with("[]"), "{answer}");
        let request = String::from_utf8(seen.join().unwrap()).unwrap();
        assert!(request.starts_with("GET /v1.47/containers/json?all=1 HTTP/1.1\r\n"));
        assert!(!request.contains("X-Evil"), "{request}");
    }

    #[test]
    fn a_refused_request_gets_403_and_never_connects_to_docker() {
        let missing = std::path::Path::new("/nonexistent/sv-gate/docker.sock");
        let (mut client, server) = UnixStream::pair().unwrap();
        client
            .write_all(b"GET /containers/abcdefabcdef/json HTTP/1.1\r\n\r\n")
            .unwrap();
        client.shutdown(Shutdown::Write).unwrap();
        let ended = handle(server, missing, false);
        assert!(matches!(ended, Ended::Refused(_)), "{ended:?}");
        let mut answer = String::new();
        client.read_to_string(&mut answer).unwrap();
        assert!(answer.starts_with("HTTP/1.1 403 Forbidden\r\n"), "{answer}");
    }

    #[test]
    fn a_body_after_the_head_is_refused() {
        let missing = std::path::Path::new("/nonexistent/sv-gate/docker.sock");
        let (mut client, server) = UnixStream::pair().unwrap();
        client
            .write_all(
                b"GET /containers/json HTTP/1.1\r\n\r\nGET /containers/x/json HTTP/1.1\r\n\r\n",
            )
            .unwrap();
        assert!(matches!(handle(server, missing, false), Ended::Refused(_)));
    }
}
