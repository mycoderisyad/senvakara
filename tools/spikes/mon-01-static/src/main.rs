//! MON-SPIKE-01 hello binary: prints its target and kernel data, proves bundled
//! SQLite works and that a Unix domain socket can be bound and removed.
//! Exits non-zero on any failure.

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("mon-01-static is Linux only");
    std::process::exit(2);
}

#[cfg(target_os = "linux")]
fn main() {
    if let Err(e) = run() {
        eprintln!("FAIL: {e}");
        std::process::exit(1);
    }
    println!("OK");
}

#[cfg(target_os = "linux")]
type Res<T> = Result<T, Box<dyn std::error::Error>>;

#[cfg(target_os = "linux")]
fn run() -> Res<()> {
    println!("target: {}", env!("SPIKE_TARGET"));
    println!("arch (std): {}", std::env::consts::ARCH);
    uname()?;
    let dir = temp_dir()?;
    let result = sqlite(&dir).and_then(|()| socket(&dir));
    // Always clean up, but report the first failure.
    let _ = std::fs::remove_dir_all(&dir);
    result
}

/// What `uname -a` shows, read from /proc without calling libc.
#[cfg(target_os = "linux")]
fn uname() -> Res<()> {
    for (label, file) in [
        ("sysname", "ostype"),
        ("nodename", "hostname"),
        ("release", "osrelease"),
        ("version", "version"),
    ] {
        let v = std::fs::read_to_string(format!("/proc/sys/kernel/{file}"))?;
        println!("uname {label}: {}", v.trim());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn temp_dir() -> Res<std::path::PathBuf> {
    let dir = std::env::temp_dir().join(format!("mon-01-static-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

#[cfg(all(target_os = "linux", feature = "sqlite"))]
fn sqlite(dir: &std::path::Path) -> Res<()> {
    let db = dir.join("hello.db");
    let conn = rusqlite::Connection::open(&db)?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;
         CREATE TABLE samples (ts INTEGER NOT NULL, name TEXT NOT NULL, value REAL NOT NULL);",
    )?;
    conn.execute(
        "INSERT INTO samples (ts, name, value) VALUES (?1, ?2, ?3)",
        (1_i64, "cpu", 0.5_f64),
    )?;
    let (name, value): (String, f64) =
        conn.query_row("SELECT name, value FROM samples WHERE ts = 1", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
    if name != "cpu" || value != 0.5 {
        return Err(format!("unexpected row {name} {value}").into());
    }
    let version: String = conn.query_row("SELECT sqlite_version()", [], |r| r.get(0))?;
    println!("sqlite_version: {version}");
    println!("sqlite row: {name} {value}");
    Ok(())
}

#[cfg(all(target_os = "linux", not(feature = "sqlite")))]
fn sqlite(_dir: &std::path::Path) -> Res<()> {
    println!("sqlite: not built in");
    Ok(())
}

#[cfg(target_os = "linux")]
fn socket(dir: &std::path::Path) -> Res<()> {
    use std::os::unix::net::{UnixListener, UnixStream};
    let path = dir.join("agent.sock");
    let listener = UnixListener::bind(&path)?;
    // A client must be able to reach it, not just bind it.
    let _client = UnixStream::connect(&path)?;
    let (_conn, _) = listener.accept()?;
    drop(listener);
    std::fs::remove_file(&path)?;
    if path.exists() {
        return Err("socket file still there".into());
    }
    println!("unix socket: bound, connected, accepted, removed");
    Ok(())
}
