//! MON-SPIKE-02 desktop side. Throw-away.
//!
//! `mon02-client <host> <mode> [options]`, `<host>` is a name from
//! `tools/spikes/hosts.local` (fedora, ubuntu-app, ubuntu-empty). Modes:
//!
//! - `probe`  open `direct-streamlocal` to `--socket`, print OK or the exact
//!   error (russh error and the server's CHANNEL_OPEN_FAILURE text), then
//!   HELLO if it opened.
//! - `stream` full suite through `direct-streamlocal`.
//! - `exec`   full suite through one exec of `<--bin> query <--socket>`,
//!   plus the cost of one exec per request.
//! - `all`    probe, stream, exec.
//! - `quick`  probe, then HELLO and one echo through exec (refusal matrix).
//! - `raw`    baseline: russh exec of `head -c <--mb MiB> /dev/zero`, no
//!   spike protocol, three runs.
//! - `drop`   start a live tail (`--via stream|exec`), read 3 lines, exit
//!   without closing anything (a vanished desktop).
//! - `idle`   HELLO, then send nothing and time how long until the agent
//!   closes the channel.
//!
//! Options: `--socket P`, `--bin B`, `--user U --key K` (override the
//! hosts.local sign-in, for a throw-away test user), `--n N` (round trips,
//! default 200), `--mb M` (answer size in MiB, default 1), `--chunk BYTES`
//! (default 65536), `--nodelay`, `--known-hosts F`, `--hosts F`.

mod proto;
mod ssh;

use anyhow::{bail, Context, Result};
use proto::{Hello, Mux, CHUNK, END, ERROR, M_BLOB, M_ECHO, M_SLEEP, M_TAIL};
use russh::client::Msg;
use russh::{ChannelMsg, ChannelStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

const DEFAULT_KNOWN_HOSTS: &str = "D:/LAIN-LAIN/code/senvakara/target/mon-hosts/known_hosts";
const DEFAULT_HOSTS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../hosts.local");

struct Opts {
    host: String,
    mode: String,
    socket: String,
    bin: String,
    n: usize,
    mb: usize,
    chunk: u32,
    via: String,
    nodelay: bool,
    known_hosts: String,
    hosts: String,
    user: Option<String>,
    key: Option<String>,
}

fn opts() -> Result<Opts> {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 3 {
        bail!("usage: mon02-client <host> <probe|stream|exec|all|drop|idle> [--socket P] [--bin B] ...");
    }
    let get = |name: &str| a.iter().position(|x| x == name).and_then(|i| a.get(i + 1).cloned());
    Ok(Opts {
        host: a[1].clone(),
        mode: a[2].clone(),
        socket: get("--socket").unwrap_or_default(),
        bin: get("--bin").unwrap_or_default(),
        n: get("--n").and_then(|s| s.parse().ok()).unwrap_or(200),
        mb: get("--mb").and_then(|s| s.parse().ok()).unwrap_or(1),
        chunk: get("--chunk").and_then(|s| s.parse().ok()).unwrap_or(65536),
        via: get("--via").unwrap_or_else(|| "stream".into()),
        nodelay: a.iter().any(|x| x == "--nodelay"),
        known_hosts: get("--known-hosts").unwrap_or_else(|| DEFAULT_KNOWN_HOSTS.into()),
        hosts: get("--hosts").unwrap_or_else(|| DEFAULT_HOSTS.into()),
        user: get("--user"),
        key: get("--key"),
    })
}

fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// Median and nearest-rank p95 of a sample, in ms.
fn stats(mut v: Vec<Duration>) -> String {
    v.sort();
    let n = v.len();
    let p95 = v[((n * 95).div_ceil(100)).max(1) - 1];
    format!(
        "n={n} min={:.2}ms median={:.2}ms p95={:.2}ms max={:.2}ms",
        ms(v[0]),
        ms(v[n / 2]),
        ms(p95),
        ms(v[n - 1])
    )
}

async fn open_stream(c: &ssh::Conn, socket: &str) -> Result<ChannelStream<Msg>> {
    match c.handle.channel_open_direct_streamlocal(socket).await {
        Ok(ch) => Ok(ch.into_stream()),
        Err(e) => {
            // Give the handler a moment; the failure message is delivered
            // to it right after the waiting call has been woken.
            tokio::time::sleep(Duration::from_millis(50)).await;
            let server = c
                .open_failure
                .lock()
                .unwrap()
                .take()
                .unwrap_or_else(|| "no CHANNEL_OPEN_FAILURE seen".into());
            bail!("channel_open_direct_streamlocal: Display {e:?} -> \"{e}\"; {server}")
        }
    }
}

async fn open_exec(c: &ssh::Conn, bin: &str, socket: &str) -> Result<ChannelStream<Msg>> {
    let ch = c.handle.channel_open_session().await?;
    ch.exec(true, format!("{} query {}", quote(bin), quote(socket))).await?;
    Ok(ch.into_stream())
}

/// Runs `cmd` with stdin closed and returns stdout, stderr and exit status.
async fn exec_diag(c: &ssh::Conn, cmd: &str) -> Result<String> {
    let mut ch = c.handle.channel_open_session().await?;
    ch.exec(true, cmd.to_string()).await?;
    ch.eof().await?;
    let (mut out, mut err, mut code, mut replies) = (Vec::new(), Vec::new(), None, Vec::new());
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(left, ch.wait()).await {
            Err(_) => {
                replies.push("timeout".to_string());
                break;
            }
            Ok(None) => break,
            Ok(Some(ChannelMsg::Data { data })) => out.extend_from_slice(&data),
            Ok(Some(ChannelMsg::ExtendedData { data, .. })) => err.extend_from_slice(&data),
            Ok(Some(ChannelMsg::ExitStatus { exit_status })) => code = Some(exit_status),
            Ok(Some(ChannelMsg::Success)) => replies.push("exec accepted".into()),
            Ok(Some(ChannelMsg::Failure)) => replies.push("exec refused".into()),
            Ok(Some(_)) => {}
        }
    }
    Ok(format!(
        "exit={code:?} replies={replies:?} stdout={:?} stderr={:?}",
        String::from_utf8_lossy(&out[..out.len().min(300)]),
        String::from_utf8_lossy(&err[..err.len().min(300)])
    ))
}

fn hello_text(h: &Hello) -> String {
    match h {
        Hello::Welcome {
            version,
            agent_min,
            agent_max,
            agent,
        } => format!("WELCOME version {version} (agent speaks {agent_min}..={agent_max}, {agent})"),
        Hello::Mismatch {
            agent_min,
            agent_max,
            agent,
        } => format!("MISMATCH (agent speaks {agent_min}..={agent_max}, {agent})"),
    }
}

/// What the desktop would offer for a mismatch: the side that is older is
/// the one to update.
fn mismatch_advice(our_min: u16, our_max: u16, h: &Hello) -> String {
    match h {
        Hello::Mismatch { agent_max, .. } if *agent_max < our_min => {
            "agent is older than this desktop: offer 'Update the agent'".into()
        }
        Hello::Mismatch { agent_min, .. } if *agent_min > our_max => {
            "agent is newer than this desktop: offer 'Update Senvakara'".into()
        }
        _ => "no mismatch".into(),
    }
}

async fn suite<S>(label: &str, mux: Arc<Mux<S>>, o: &Opts) -> Result<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + 'static,
{
    println!("[{label}] ping rtt {:.2}ms", ms(mux.ping().await?));

    // Warm up, then N sequential small round trips.
    for _ in 0..5 {
        mux.call(&[M_ECHO, 0]).await?;
    }
    let mut p = vec![M_ECHO];
    p.extend(std::iter::repeat(b'x').take(64));
    let mut lat = Vec::with_capacity(o.n);
    for _ in 0..o.n {
        let t = Instant::now();
        let back = mux.call(&p).await?;
        lat.push(t.elapsed());
        if back.len() != 64 {
            bail!("echo returned {} bytes", back.len());
        }
    }
    println!("[{label}] RESULT latency echo 64 B: {}", stats(lat));

    // Bulk answer, streamed as CHUNK frames + END.
    let total = (o.mb * 1024 * 1024) as u32;
    let mut runs = Vec::new();
    for run in 0..3 {
        let mut req = vec![M_BLOB];
        req.extend_from_slice(&total.to_le_bytes());
        req.extend_from_slice(&o.chunk.to_le_bytes());
        let t = Instant::now();
        let (id, mut rx) = mux.request(&req).await?;
        let (mut got, mut first, mut chunks) = (0usize, None, 0usize);
        loop {
            let f = tokio::time::timeout(Duration::from_secs(60), rx.recv())
                .await
                .context("blob: no frame in 60 s")?
                .context("blob: stream ended")?;
            match f.kind {
                CHUNK => {
                    first.get_or_insert(t.elapsed());
                    got += f.payload.len();
                    chunks += 1;
                }
                END => break,
                k => bail!("blob {id}: kind {k:#x}"),
            }
        }
        let el = t.elapsed();
        if got != total as usize {
            bail!("blob: got {got} of {total} bytes");
        }
        let mbps = got as f64 / el.as_secs_f64() / 1e6;
        println!(
            "[{label}] blob run {run}: {got} B in {chunks} chunks of <= {} B, first byte {:.1}ms, total {:.1}ms, {mbps:.2} MB/s",
            o.chunk,
            ms(first.unwrap_or_default()),
            ms(el)
        );
        runs.push(mbps);
    }
    runs.sort_by(|a, b| a.partial_cmp(b).unwrap());
    println!(
        "[{label}] RESULT throughput {} MiB answer: median {:.2} MB/s (runs {:?})",
        o.mb,
        runs[1],
        runs.iter().map(|r| format!("{r:.2}")).collect::<Vec<_>>()
    );

    // Several requests on one channel: a slow one must not hold up a fast one.
    let mut slow = vec![M_SLEEP];
    slow.extend_from_slice(&800u32.to_le_bytes());
    let t = Instant::now();
    let (slow_id, mut slow_rx) = mux.request(&slow).await?;
    let fast = mux.call(&[M_ECHO, b'f']).await?;
    let fast_at = t.elapsed();
    let slow_f = slow_rx.recv().await.context("slow request")?;
    let slow_at = t.elapsed();
    println!(
        "[{label}] RESULT multiplex: fast echo {:?} answered at {:.1}ms, slow request {slow_id} (800 ms) at {:.1}ms, kind {:#x}",
        String::from_utf8_lossy(&fast),
        ms(fast_at),
        ms(slow_at),
        slow_f.kind
    );

    // Live tail with echoes in between, then cancel.
    let mut tail = vec![M_TAIL];
    tail.extend_from_slice(&50u32.to_le_bytes());
    let (tail_id, mut tail_rx) = mux.request(&tail).await?;
    let mut echo_lat = Vec::new();
    for _ in 0..10 {
        let t = Instant::now();
        mux.call(&p).await?;
        echo_lat.push(t.elapsed());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    mux.cancel(tail_id).await?;
    let (mut lines, mut end) = (0, None);
    while let Some(f) = tokio::time::timeout(Duration::from_secs(5), tail_rx.recv())
        .await
        .context("tail: no END within 5 s after CANCEL")?
    {
        match f.kind {
            CHUNK => lines += 1,
            END | ERROR => {
                end = Some((f.kind, f.payload.first().copied(), proto::get_str(&f.payload, 1)));
                break;
            }
            _ => {}
        }
    }
    println!(
        "[{label}] RESULT tail: {lines} lines while 10 echoes ran ({}), then CANCEL -> {end:?} (END status 1 = cancelled)",
        stats(echo_lat)
    );
    let after = mux.call(&[M_ECHO, b'a']).await?;
    println!("[{label}] echo after cancel: {:?}", String::from_utf8_lossy(&after));
    Ok(())
}

async fn handshake<S>(label: &str, stream: S, opened: Instant) -> Result<Arc<Mux<S>>>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + 'static,
{
    let mux = Mux::start(stream);
    let h = mux.hello(1, 1).await?;
    println!(
        "[{label}] HELLO 1..=1 -> {} ({:.1}ms from channel open request)",
        hello_text(&h),
        ms(opened.elapsed())
    );
    if !matches!(h, Hello::Welcome { .. }) {
        bail!("handshake did not succeed");
    }
    Ok(mux)
}

async fn mismatch<S>(label: &str, stream: S) -> Result<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + 'static,
{
    let mux = Mux::start(stream);
    let h = mux.hello(2, 3).await?;
    let closed = mux.wait_end(Duration::from_secs(5)).await;
    println!(
        "[{label}] RESULT mismatch: HELLO 2..=3 -> {} -> desktop: {}; agent then closed: {closed:?}",
        hello_text(&h),
        mismatch_advice(2, 3, &h)
    );
    Ok(())
}

async fn run_stream(c: &ssh::Conn, o: &Opts) -> Result<()> {
    let label = "streamlocal";
    let t = Instant::now();
    let s = open_stream(c, &o.socket).await?;
    println!("[{label}] channel open {:.1}ms", ms(t.elapsed()));
    let mux = handshake(label, s, t).await?;
    suite(label, mux.clone(), o).await?;
    mux.shutdown().await;

    // Cost of a fresh channel + HELLO + one request, ten times.
    let mut cost = Vec::new();
    for _ in 0..10 {
        let t = Instant::now();
        let m = Mux::start(open_stream(c, &o.socket).await?);
        m.hello(1, 1).await?;
        m.call(&[M_ECHO, 1]).await?;
        cost.push(t.elapsed());
        m.shutdown().await;
    }
    println!("[{label}] RESULT new channel + HELLO + 1 request: {}", stats(cost));
    mismatch(label, open_stream(c, &o.socket).await?).await
}

async fn run_exec(c: &ssh::Conn, o: &Opts) -> Result<()> {
    let label = "exec";
    let t = Instant::now();
    let s = open_exec(c, &o.bin, &o.socket).await?;
    let mux = match handshake(label, s, t).await {
        Ok(m) => m,
        Err(e) => {
            let cmd = format!("{} query {}", quote(&o.bin), quote(&o.socket));
            println!("[{label}] handshake failed: {e:#}; diagnostic run: {}", exec_diag(c, &cmd).await?);
            return Err(e);
        }
    };
    suite(label, mux.clone(), o).await?;
    mux.shutdown().await;

    let mut cost = Vec::new();
    for _ in 0..10 {
        let t = Instant::now();
        let m = Mux::start(open_exec(c, &o.bin, &o.socket).await?);
        m.hello(1, 1).await?;
        m.call(&[M_ECHO, 1]).await?;
        cost.push(t.elapsed());
        m.shutdown().await;
    }
    println!("[{label}] RESULT one exec per request (session + exec + HELLO + 1 request): {}", stats(cost));
    mismatch(label, open_exec(c, &o.bin, &o.socket).await?).await
}

async fn probe(c: &ssh::Conn, o: &Opts) -> Result<()> {
    let t = Instant::now();
    match open_stream(c, &o.socket).await {
        Err(e) => {
            println!("[probe] RESULT streamlocal refused after {:.1}ms: {e:#}", ms(t.elapsed()));
            Ok(())
        }
        Ok(s) => {
            println!("[probe] channel opened in {:.1}ms", ms(t.elapsed()));
            let mux = Mux::start(s);
            match mux.hello(1, 1).await {
                Ok(h) => match mux.call(&[M_ECHO, b'p']).await {
                    Ok(b) => println!(
                        "[probe] RESULT streamlocal OK: {}, echo {:?}",
                        hello_text(&h),
                        String::from_utf8_lossy(&b)
                    ),
                    Err(e) => println!("[probe] RESULT streamlocal HELLO ok, echo failed: {e:#}"),
                },
                Err(e) => println!(
                    "[probe] RESULT channel opened but HELLO failed: {e:#}; reader: {:?}",
                    mux.ended.lock().unwrap()
                ),
            }
            mux.shutdown().await;
            Ok(())
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let o = opts()?;
    let mut target = ssh::target(&o.hosts, &o.host)?;
    if let Some(u) = &o.user {
        target.user = u.clone();
    }
    if let Some(k) = &o.key {
        target.auth = ssh::Auth::Key(k.into());
    }
    let who = if o.user.is_some() { "override user" } else { "hosts.local user" };
    println!(
        "== {} mode {} ({who}, nodelay {}) russh 0.65.2",
        o.host, o.mode, o.nodelay
    );
    let t = Instant::now();
    let c = ssh::connect(&target, &o.known_hosts, o.nodelay).await?;
    println!("connected and signed in in {:.0}ms (host key matched known_hosts)", ms(t.elapsed()));

    match o.mode.as_str() {
        "probe" => probe(&c, &o).await?,
        "stream" => run_stream(&c, &o).await?,
        "exec" => run_exec(&c, &o).await?,
        "all" => {
            probe(&c, &o).await?;
            if let Err(e) = run_stream(&c, &o).await {
                println!("[streamlocal] FAILED: {e:#}");
            }
            if let Err(e) = run_exec(&c, &o).await {
                println!("[exec] FAILED: {e:#}");
            }
        }
        "raw" => {
            // Baseline without the spike protocol: russh exec of `head -c`.
            let bytes = o.mb * 1024 * 1024;
            for run in 0..3 {
                let t = Instant::now();
                let mut ch = c.handle.channel_open_session().await?;
                ch.exec(true, format!("head -c {bytes} /dev/zero")).await?;
                let (mut got, mut first) = (0usize, None);
                while let Some(m) = ch.wait().await {
                    if let ChannelMsg::Data { data } = m {
                        first.get_or_insert(t.elapsed());
                        got += data.len();
                    }
                }
                let el = t.elapsed();
                println!(
                    "[raw] RESULT russh exec head -c {bytes}: run {run} got {got} B, first byte {:.1}ms, total {:.1}ms, {:.2} MB/s",
                    ms(first.unwrap_or_default()),
                    ms(el),
                    got as f64 / el.as_secs_f64() / 1e6
                );
            }
        }
        "quick" => {
            probe(&c, &o).await?;
            let t = Instant::now();
            let s = open_exec(&c, &o.bin, &o.socket).await?;
            match handshake("exec", s, t).await {
                Ok(m) => println!(
                    "[exec] RESULT exec OK, echo {:?}",
                    String::from_utf8_lossy(&m.call(&[M_ECHO, b'q']).await?)
                ),
                Err(e) => {
                    let cmd = format!("{} query {}", quote(&o.bin), quote(&o.socket));
                    println!(
                        "[exec] RESULT exec failed: {e:#}; diagnostic run: {}",
                        exec_diag(&c, &cmd).await?
                    );
                }
            }
        }
        "drop" => {
            let s: Box<dyn AsyncStream> = if o.via == "exec" {
                Box::new(open_exec(&c, &o.bin, &o.socket).await?)
            } else {
                Box::new(open_stream(&c, &o.socket).await?)
            };
            let mux = handshake(&o.via, s, Instant::now()).await?;
            let mut tail = vec![M_TAIL];
            tail.extend_from_slice(&200u32.to_le_bytes());
            let (_, mut rx) = mux.request(&tail).await?;
            for _ in 0..3 {
                rx.recv().await.context("tail line")?;
            }
            println!("[drop] got 3 tail lines; exiting now without closing the channel or the connection");
            std::process::exit(0);
        }
        "idle" => {
            let t = Instant::now();
            let mux = handshake("idle", open_stream(&c, &o.socket).await?, t).await?;
            let t = Instant::now();
            match mux.wait_end(Duration::from_secs(180)).await {
                Some(why) => println!(
                    "[idle] RESULT agent closed the channel {:.1}s after HELLO with no frame sent: {why}",
                    t.elapsed().as_secs_f64()
                ),
                None => println!("[idle] RESULT still open after 180 s"),
            }
        }
        m => bail!("unknown mode {m}"),
    }
    let _ = c
        .handle
        .disconnect(russh::Disconnect::ByApplication, "", "en")
        .await;
    Ok(())
}

trait AsyncStream: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Unpin {}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Unpin> AsyncStream for T {}
