//! Desktop side of the spike protocol: frame codec and a small multiplexer
//! that routes frames to their request by id. One reader task per channel.

use anyhow::{anyhow, bail, Context, Result};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, WriteHalf};
use tokio::sync::{mpsc, oneshot};

pub const MAX_FRAME: u32 = 1 << 20;

pub const HELLO: u8 = 0x01;
pub const REQUEST: u8 = 0x02;
pub const CANCEL: u8 = 0x03;
pub const PING: u8 = 0x04;
pub const WELCOME: u8 = 0x81;
pub const RESPONSE: u8 = 0x82;
pub const CHUNK: u8 = 0x83;
pub const END: u8 = 0x84;
pub const ERROR: u8 = 0x85;
pub const PONG: u8 = 0x86;
pub const MISMATCH: u8 = 0x8E;

pub const M_ECHO: u8 = 1;
pub const M_BLOB: u8 = 2;
pub const M_TAIL: u8 = 3;
pub const M_SLEEP: u8 = 4;

#[derive(Debug)]
pub struct Frame {
    pub kind: u8,
    pub id: u32,
    pub payload: Vec<u8>,
}

pub fn encode(kind: u8, id: u32, payload: &[u8]) -> Vec<u8> {
    let len = 5 + payload.len() as u32;
    let mut out = Vec::with_capacity(4 + len as usize);
    out.extend_from_slice(&len.to_le_bytes());
    out.push(kind);
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(payload);
    out
}

pub async fn read_frame<R: AsyncRead + Unpin>(r: &mut R) -> Result<Option<Frame>> {
    let mut len = [0u8; 4];
    let mut got = 0;
    while got < 4 {
        let n = r.read(&mut len[got..]).await?;
        if n == 0 {
            if got == 0 {
                return Ok(None);
            }
            bail!("end of stream inside a frame length");
        }
        got += n;
    }
    let n = u32::from_le_bytes(len);
    if !(5..=MAX_FRAME).contains(&n) {
        bail!("frame length {n} outside 5..={MAX_FRAME} (first bytes {len:02x?})");
    }
    let mut body = vec![0u8; n as usize];
    r.read_exact(&mut body).await.context("end of stream inside a frame")?;
    Ok(Some(Frame {
        kind: body[0],
        id: u32::from_le_bytes(body[1..5].try_into().unwrap()),
        payload: body[5..].to_vec(),
    }))
}

pub fn put_str(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u16).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
}

pub fn get_u16(p: &[u8], at: usize) -> u16 {
    p.get(at..at + 2)
        .map(|b| u16::from_le_bytes(b.try_into().unwrap()))
        .unwrap_or(0)
}

pub fn get_str(p: &[u8], at: usize) -> String {
    let n = get_u16(p, at) as usize;
    p.get(at + 2..at + 2 + n)
        .map(|b| String::from_utf8_lossy(b).into_owned())
        .unwrap_or_default()
}

#[derive(Debug)]
pub enum Hello {
    Welcome {
        version: u16,
        agent_min: u16,
        agent_max: u16,
        agent: String,
    },
    Mismatch {
        agent_min: u16,
        agent_max: u16,
        agent: String,
    },
}

type Routes = Arc<Mutex<HashMap<u32, mpsc::UnboundedSender<Frame>>>>;

pub struct Mux<S> {
    writer: tokio::sync::Mutex<WriteHalf<S>>,
    routes: Routes,
    /// Frames with id 0 (WELCOME, MISMATCH, PONG, connection ERROR).
    conn_rx: tokio::sync::Mutex<mpsc::UnboundedReceiver<Frame>>,
    next_id: AtomicU32,
    /// Why the reader stopped; filled when it does.
    pub ended: Arc<Mutex<Option<String>>>,
    ended_rx: tokio::sync::Mutex<Option<oneshot::Receiver<()>>>,
}

impl<S: AsyncRead + AsyncWrite + Send + 'static> Mux<S> {
    pub fn start(stream: S) -> Arc<Self> {
        let (mut rd, wr) = tokio::io::split(stream);
        let routes: Routes = Arc::default();
        let (conn_tx, conn_rx) = mpsc::unbounded_channel();
        let ended = Arc::new(Mutex::new(None));
        let (done_tx, done_rx) = oneshot::channel();
        let (r2, e2) = (routes.clone(), ended.clone());
        tokio::spawn(async move {
            let why = loop {
                match read_frame(&mut rd).await {
                    Ok(None) => break "end of stream".to_string(),
                    Err(e) => break format!("read error: {e:#}"),
                    Ok(Some(f)) if f.id == 0 => {
                        let _ = conn_tx.send(f);
                    }
                    Ok(Some(f)) => {
                        let last = matches!(f.kind, RESPONSE | END | ERROR);
                        let id = f.id;
                        let mut map = r2.lock().unwrap();
                        if let Some(tx) = map.get(&id) {
                            let _ = tx.send(f);
                        }
                        if last {
                            map.remove(&id);
                        }
                    }
                }
            };
            *e2.lock().unwrap() = Some(why);
            r2.lock().unwrap().clear();
            let _ = done_tx.send(());
        });
        Arc::new(Self {
            writer: tokio::sync::Mutex::new(wr),
            routes,
            conn_rx: tokio::sync::Mutex::new(conn_rx),
            next_id: AtomicU32::new(1),
            ended,
            ended_rx: tokio::sync::Mutex::new(Some(done_rx)),
        })
    }

    async fn send(&self, kind: u8, id: u32, payload: &[u8]) -> Result<()> {
        let frame = encode(kind, id, payload);
        let mut w = self.writer.lock().await;
        w.write_all(&frame).await?;
        w.flush().await?;
        Ok(())
    }

    async fn conn_frame(&self, wait: Duration) -> Result<Frame> {
        let mut rx = self.conn_rx.lock().await;
        match tokio::time::timeout(wait, rx.recv()).await {
            Err(_) => bail!("no answer within {wait:?}"),
            Ok(None) => bail!(
                "stream ended: {}",
                self.ended.lock().unwrap().clone().unwrap_or_default()
            ),
            Ok(Some(f)) => Ok(f),
        }
    }

    pub async fn hello(&self, min: u16, max: u16) -> Result<Hello> {
        let mut p = Vec::new();
        p.extend_from_slice(&min.to_le_bytes());
        p.extend_from_slice(&max.to_le_bytes());
        put_str(&mut p, "mon02-client/0.0.1");
        self.send(HELLO, 0, &p).await?;
        let f = self.conn_frame(Duration::from_secs(10)).await?;
        match f.kind {
            WELCOME => Ok(Hello::Welcome {
                version: get_u16(&f.payload, 0),
                agent_min: get_u16(&f.payload, 2),
                agent_max: get_u16(&f.payload, 4),
                agent: get_str(&f.payload, 6),
            }),
            MISMATCH => Ok(Hello::Mismatch {
                agent_min: get_u16(&f.payload, 0),
                agent_max: get_u16(&f.payload, 2),
                agent: get_str(&f.payload, 4),
            }),
            ERROR => bail!(
                "agent error {}: {}",
                get_u16(&f.payload, 0),
                get_str(&f.payload, 2)
            ),
            k => bail!("unexpected answer to HELLO: kind {k:#x}"),
        }
    }

    pub async fn ping(&self) -> Result<Duration> {
        let t = Instant::now();
        self.send(PING, 0, &7u64.to_le_bytes()).await?;
        let f = self.conn_frame(Duration::from_secs(10)).await?;
        if f.kind != PONG {
            bail!("expected PONG, got {:#x}", f.kind);
        }
        Ok(t.elapsed())
    }

    /// Sends a REQUEST and returns its id and the frames that answer it.
    pub async fn request(&self, payload: &[u8]) -> Result<(u32, mpsc::UnboundedReceiver<Frame>)> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::unbounded_channel();
        self.routes.lock().unwrap().insert(id, tx);
        self.send(REQUEST, id, payload).await?;
        Ok((id, rx))
    }

    pub async fn cancel(&self, id: u32) -> Result<()> {
        self.send(CANCEL, id, &[]).await
    }

    /// One request, one RESPONSE.
    pub async fn call(&self, payload: &[u8]) -> Result<Vec<u8>> {
        let (id, mut rx) = self.request(payload).await?;
        let f = tokio::time::timeout(Duration::from_secs(30), rx.recv())
            .await
            .map_err(|_| anyhow!("request {id}: no answer in 30 s"))?
            .ok_or_else(|| anyhow!("request {id}: stream ended: {:?}", self.ended.lock().unwrap()))?;
        match f.kind {
            RESPONSE => Ok(f.payload),
            ERROR => bail!(
                "request {id}: agent error {}: {}",
                get_u16(&f.payload, 0),
                get_str(&f.payload, 2)
            ),
            k => bail!("request {id}: unexpected kind {k:#x}"),
        }
    }

    /// Waits until the reader stops (peer closed) or `wait` passes.
    pub async fn wait_end(&self, wait: Duration) -> Option<String> {
        let rx = self.ended_rx.lock().await.take()?;
        match tokio::time::timeout(wait, rx).await {
            Ok(_) => self.ended.lock().unwrap().clone(),
            Err(_) => None,
        }
    }

    pub async fn shutdown(&self) {
        let _ = self.writer.lock().await.shutdown().await;
    }
}
