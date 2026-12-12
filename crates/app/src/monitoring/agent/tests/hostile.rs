//! MON-IMPL-52: a hostile agent answering the desktop. Scripted far ends
//! send what no agent should: a welcome without the magic, a flood of text,
//! a frame that never ends, lying lengths, a slow drip, kinds the agent
//! does not send, a stream that ignores CANCEL or never ends, absurd
//! numbers. The client must end every call in bounded time and memory and
//! the App must fall back to the desktop. Time is paused, so the minutes of
//! the time-outs pass at once; each test prints one `hostile agent ...`
//! record.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use senvakara_monitor_core::protocol::{
    answer_hello, to_payload, AgentInfo, Decoder, Frame, Hello, Kind, Point, Request, SeriesChunk,
    SeriesReadParams, Tier, MAX_FRAME_LEN, SUPPORTED,
};
use tokio::io::{AsyncWriteExt, DuplexStream};
use tokio::sync::watch;
use tokio::time::Instant;

use super::app::world;
use super::{next, send, Mode};
use crate::monitoring::agent::client::{
    AgentClient, AgentError, HANDSHAKE_TIMEOUT, IDLE_PING, PING_GRACE, SAID_BYTES,
};
use crate::monitoring::agent::history::read_series;
use crate::monitoring::agent::sync::sync_host;
use crate::monitoring::agent::{delegated, AgentState};

/// Longer than any bound of the client: a call still open after it hangs.
const HANG: Duration = Duration::from_secs(24 * 3600);

/// The desktop's end of a connection whose far end answers HELLO with a
/// real WELCOME when `welcome` is set, then runs `script`.
fn scripted<F, Fut>(welcome: bool, script: F) -> DuplexStream
where
    F: FnOnce(DuplexStream, Decoder) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let (near, mut far) = tokio::io::duplex(64 * 1024);
    tokio::spawn(async move {
        let mut decoder = Decoder::new();
        let Some(hello) = next(&mut far, &mut decoder).await else {
            return;
        };
        if welcome {
            let hello = Hello::decode(&hello.payload).unwrap();
            send(&mut far, answer_hello(SUPPORTED, "hostile", &hello)).await;
        }
        script(far, decoder).await;
    });
    near
}

async fn connect(stream: DuplexStream) -> Result<AgentClient, AgentError> {
    AgentClient::connect(stream, "senvakara/test").await
}

/// Waits for the next request and gives its id.
async fn request_id(far: &mut DuplexStream, decoder: &mut Decoder) -> Option<u32> {
    loop {
        let frame = next(far, decoder).await?;
        if frame.kind == Kind::Request {
            return Some(frame.id);
        }
    }
}

/// Reads and drops whatever the desktop sends, answering nothing.
async fn deaf(mut far: DuplexStream, mut decoder: Decoder) {
    while next(&mut far, &mut decoder).await.is_some() {}
}

fn info_frame(id: u32) -> Vec<u8> {
    let info = AgentInfo {
        version: "0.0.0".into(),
        protocol: SUPPORTED,
        roles: Vec::new(),
        uptime_secs: u64::MAX,
        sample_interval_secs: 0,
        store: senvakara_monitor_core::protocol::StoreInfo {
            bytes: u64::MAX,
            cap_bytes: 0,
            series: u32::MAX,
        },
    };
    Frame::new(Kind::Response, id, to_payload(&info).unwrap())
        .encode()
        .unwrap()
}

fn chunk_frame(id: u32, points: usize) -> Frame {
    let chunk = SeriesChunk {
        tier: Tier::Raw,
        step_secs: u32::MAX,
        points: (0..points)
            .map(|i| Point {
                ts: i64::MAX - i as i64,
                min: i64::MIN,
                max: i64::MAX,
                mean: f64::MAX,
                count: u32::MAX,
            })
            .collect(),
    };
    Frame::new(Kind::Chunk, id, to_payload(&chunk).unwrap())
}

fn series_request() -> Request {
    Request::SeriesRead(SeriesReadParams {
        name: "host/cpu.percent".into(),
        from: 0,
        to: 3600,
        tier: Default::default(),
    })
}

#[tokio::test]
async fn a_welcome_without_the_magic_or_a_flood_of_text_is_not_an_agent() {
    let no_magic = scripted(false, |mut far, _| async move {
        let frame = Frame::new(Kind::Welcome, 0, b"NOT-THE-MAGIC-AT-ALL".to_vec());
        send(&mut far, frame).await;
        tokio::time::sleep(HANG).await;
    });
    let error = connect(no_magic).await.err().unwrap();
    assert!(matches!(error, AgentError::NotAgent { .. }), "{error:?}");

    let flood = scripted(false, |mut far, _| async move {
        let line = b"HTTP/1.1 200 OK\r\nX-Banner: \x1b[31m\x00\xff\r\n".repeat(1024);
        for _ in 0..1024 {
            if far.write_all(&line).await.is_err() {
                return;
            }
        }
    });
    let said = match connect(flood).await.err().unwrap() {
        AgentError::NotAgent { said } | AgentError::Closed { said } => said,
        other => panic!("{other:?}"),
    };
    eprintln!(
        "hostile agent/flood of text: up to 44 MiB offered, {} chars kept",
        said.len()
    );
    assert!(said.len() <= SAID_BYTES, "{}", said.len());
    assert!(!said.chars().any(char::is_control), "{said}");
}

#[tokio::test(start_paused = true)]
async fn a_welcome_that_never_ends_times_out_at_the_handshake_limit() {
    let drip = scripted(false, |mut far, _| async move {
        let _ = far.write_all(&MAX_FRAME_LEN.to_le_bytes()).await;
        let _ = far.write_all(&[Kind::Welcome.byte()]).await;
        loop {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if far.write_all(b"x").await.is_err() {
                return;
            }
        }
    });
    let started = Instant::now();
    let error = connect(drip).await.err().unwrap();
    eprintln!(
        "hostile agent/endless welcome: one byte per 100 ms, ended {:?} after {} s",
        error,
        started.elapsed().as_secs()
    );
    assert_eq!(error, AgentError::Timeout);
    assert!(started.elapsed() <= HANDSHAKE_TIMEOUT + Duration::from_secs(1));
}

#[tokio::test(start_paused = true)]
async fn a_lying_length_or_a_slow_drip_ends_the_call_and_then_the_connection() {
    for (what, drip) in [("lying length", false), ("slow drip", true)] {
        let stream = scripted(true, move |mut far, mut decoder| async move {
            let Some(id) = request_id(&mut far, &mut decoder).await else {
                return;
            };
            if drip {
                // A whole answer, one byte every two seconds.
                for byte in info_frame(id) {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    if far.write_all(&[byte]).await.is_err() {
                        return;
                    }
                }
            } else {
                // A 1 MiB answer announced, 10 bytes of it sent.
                let _ = far.write_all(&MAX_FRAME_LEN.to_le_bytes()).await;
                let _ = far.write_all(&[Kind::Response.byte()]).await;
                let _ = far.write_all(&id.to_le_bytes()).await;
                let _ = far.write_all(&[b'{'; 10]).await;
            }
            deaf(far, decoder).await;
        });
        let client = connect(stream).await.unwrap();
        let started = Instant::now();
        let call = client
            .call::<AgentInfo>(&Request::AgentInfo, Duration::from_secs(5))
            .await;
        assert_eq!(call.err(), Some(AgentError::Timeout), "{what}");
        let limit = IDLE_PING + PING_GRACE + Duration::from_secs(3);
        let waited = tokio::time::timeout(HANG, async {
            while client.ended().is_none() {
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        })
        .await;
        assert!(waited.is_ok(), "{what}: the connection never ended");
        eprintln!(
            "hostile agent/{what}: call ended after 5 s, connection after {} s ({:?})",
            started.elapsed().as_secs(),
            client.ended()
        );
        assert!(
            started.elapsed() <= limit,
            "{what}: {:?}",
            started.elapsed()
        );
        assert_eq!(client.ended(), Some(AgentError::Timeout), "{what}");
    }
}

#[tokio::test]
async fn kinds_the_agent_does_not_send_end_the_connection() {
    for kind in [0x7f_u8, Kind::Hello.byte(), Kind::Request.byte()] {
        let stream = scripted(true, move |mut far, mut decoder| async move {
            let Some(id) = request_id(&mut far, &mut decoder).await else {
                return;
            };
            let mut bytes = 9_u32.to_le_bytes().to_vec();
            bytes.push(kind);
            bytes.extend_from_slice(&id.to_le_bytes());
            bytes.extend_from_slice(b"{}{}");
            let _ = far.write_all(&bytes).await;
            deaf(far, decoder).await;
        });
        let client = connect(stream).await.unwrap();
        let error = client
            .call::<AgentInfo>(&Request::AgentInfo, Duration::from_secs(5))
            .await
            .err()
            .unwrap();
        assert!(
            matches!(error, AgentError::Protocol(_)),
            "{kind:#x}: {error:?}"
        );
        assert!(matches!(client.ended(), Some(AgentError::Protocol(_))));
    }
}

/// A far end that answers a stream with a chunk of `points` points every
/// second forever, whatever it is told.
fn endless_stream(points: usize) -> DuplexStream {
    scripted(true, move |mut far, mut decoder| async move {
        let Some(id) = request_id(&mut far, &mut decoder).await else {
            return;
        };
        let (mut rd, mut wr) = tokio::io::split(far);
        tokio::spawn(async move {
            let mut buf = vec![0u8; 4096];
            while tokio::io::AsyncReadExt::read(&mut rd, &mut buf)
                .await
                .is_ok_and(|n| n > 0)
            {}
        });
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let bytes = chunk_frame(id, points).encode().unwrap();
            if wr.write_all(&bytes).await.is_err() {
                return;
            }
        }
    })
}

#[tokio::test(start_paused = true)]
async fn a_stream_that_ignores_cancel_ends_after_a_grace() {
    let client = Arc::new(connect(endless_stream(1)).await.unwrap());
    let (stop, cancel) = watch::channel(false);
    let reader = {
        let client = client.clone();
        tokio::spawn(async move {
            let mut chunks = 0u32;
            let end = client
                .stream(&series_request(), cancel, |_: SeriesChunk| {
                    chunks += 1;
                    true
                })
                .await;
            (end, chunks)
        })
    };
    tokio::time::sleep(Duration::from_secs(3)).await;
    let started = Instant::now();
    stop.send_replace(true);
    let outcome = tokio::time::timeout(HANG, reader).await;
    let Ok(joined) = outcome else {
        panic!("the stream never ended after CANCEL");
    };
    let (end, chunks) = joined.unwrap();
    eprintln!(
        "hostile agent/stream ignoring CANCEL: {chunks} chunks, ended {:?} {} s after the cancel",
        end.as_ref().err(),
        started.elapsed().as_secs()
    );
    assert_eq!(end.err(), Some(AgentError::Cancelled));
    assert!(started.elapsed() <= Duration::from_secs(10));
}

#[tokio::test(start_paused = true)]
async fn a_series_of_endless_empty_chunks_ends_in_bounded_time() {
    let client = connect(endless_stream(0)).await.unwrap();
    let started = Instant::now();
    let read = tokio::time::timeout(HANG, read_series(&client, "host/cpu.percent", 0, 3600)).await;
    let Ok(read) = read else {
        panic!("the series read never ended");
    };
    eprintln!(
        "hostile agent/endless empty chunks: ended after {} s with {:?}",
        started.elapsed().as_secs(),
        read.as_ref().err()
    );
    assert!(read.is_err());
}

#[tokio::test]
async fn an_absurd_rules_version_does_not_break_the_push() {
    let w = world();
    // The agent claims the last possible version and a set unlike ours.
    w.fake.rules.lock().unwrap().0 = u64::MAX;
    let pushed = sync_host(&w.app, &w.host, true).await;
    eprintln!(
        "hostile agent/rules version u64::MAX: sync {}",
        match &pushed {
            Ok(status) => format!("{:?}", status.state),
            Err(status) => format!("refused, {:?}", status.state),
        }
    );
    let status = pushed.unwrap_or_else(|status| *status);
    assert_eq!(status.state, AgentState::Installed);
    assert!(!delegated(&w.app).is_empty());
}

#[tokio::test]
async fn a_hostile_agent_leaves_the_rules_on_this_computer() {
    let w = world();
    *w.fake.mode.lock().unwrap() = Mode::Oversize;
    let status = sync_host(&w.app, &w.host, true).await;
    eprintln!(
        "hostile agent/oversized answers through the App: {:?}",
        status.as_ref().map_or_else(|s| s.state, |s| s.state)
    );
    assert!(
        delegated(&w.app).is_empty(),
        "the desktop keeps judging them"
    );
}
