//! The followers over in-memory files and a fake `journalctl`, so they run
//! on any system.

use std::collections::HashMap;
use std::io::{self, Cursor};
use std::sync::atomic::AtomicU64;
use std::time::{Duration, Instant};

use senvakara_monitor_core::logline::{Level, LineReader, LineSplitter, Timestamp};
use senvakara_monitor_core::protocol::{
    from_payload, End, EndStatus, ErrorCode, Kind, LogsChunk, LogsSearchParams, Request, Role,
    SecretHash, SeriesReadParams, SourceStatus, SourcesPutParams, TierChoice,
};
use senvakara_monitor_core::security::SecuritySummary;

use super::file::{FileTail, PollNotes};
use super::*;
use crate::clock::ManualClock;
use crate::server::peer::{auth, Desktop, SECRET};
use crate::server::Context;
use crate::store::StoreOptions;

/// 2026-12-11 10:00 UTC, the time of the fixtures.
pub(super) const T0: i64 = 1_796_983_200;
const APP_LOG: &str = "/srv/app/app.log";
const JOURNAL: &str =
    include_str!("../../../../crates/monitor-core/tests/fixtures/logs/journal.jsonl");
const SECURITY: &str =
    include_str!("../../../../crates/monitor-core/tests/fixtures/security/journal-ubuntu.jsonl");

struct FakeFile {
    inode: u64,
    data: Mutex<Vec<u8>>,
}

struct FakeHandle(Arc<FakeFile>);

impl LogFile for FakeHandle {
    fn id(&self) -> FileId {
        (1, self.0.inode)
    }

    fn size(&self) -> io::Result<u64> {
        Ok(self.0.data.lock().unwrap().len() as u64)
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let data = self.0.data.lock().unwrap();
        let start = (offset as usize).min(data.len());
        let n = buf.len().min(data.len() - start);
        buf[..n].copy_from_slice(&data[start..start + n]);
        Ok(n)
    }
}

/// Files by path; a handle keeps reading its file after a rename, as on
/// Linux.
#[derive(Default)]
struct FakeFiles {
    paths: Mutex<HashMap<String, Arc<FakeFile>>>,
    inodes: AtomicU64,
}

impl FakeFiles {
    fn create(&self, path: &str, text: &str) {
        let inode = self.inodes.fetch_add(1, Ordering::SeqCst) + 1;
        let file = Arc::new(FakeFile {
            inode,
            data: Mutex::new(text.as_bytes().to_vec()),
        });
        self.paths.lock().unwrap().insert(path.to_string(), file);
    }

    fn append(&self, path: &str, text: &str) {
        let paths = self.paths.lock().unwrap();
        paths[path]
            .data
            .lock()
            .unwrap()
            .extend_from_slice(text.as_bytes());
    }

    /// `mv path path.1`, as logrotate does.
    fn rotate(&self, path: &str) {
        let mut paths = self.paths.lock().unwrap();
        if let Some(file) = paths.remove(path) {
            paths.insert(format!("{path}.1"), file);
        }
    }

    fn truncate(&self, path: &str) {
        self.paths.lock().unwrap()[path]
            .data
            .lock()
            .unwrap()
            .clear();
    }
}

impl LogFiles for FakeFiles {
    fn open(&self, path: &str) -> io::Result<Box<dyn LogFile>> {
        match self.paths.lock().unwrap().get(path) {
            Some(file) => Ok(Box::new(FakeHandle(Arc::clone(file)))),
            None => Err(io::ErrorKind::NotFound.into()),
        }
    }
}

/// A `journalctl` that prints `output` once, then nothing, and records
/// every command line.
#[derive(Default)]
pub(super) struct FakeSpawn {
    output: Mutex<Option<String>>,
    pub(super) calls: Mutex<Vec<Vec<String>>>,
}

impl FakeSpawn {
    fn printing(output: &str) -> Self {
        Self {
            output: Mutex::new(Some(output.to_string())),
            calls: Mutex::default(),
        }
    }
}

impl Spawn for FakeSpawn {
    fn spawn(&self, program: &str, args: &[String]) -> io::Result<Spawned> {
        assert_eq!(program, "journalctl");
        self.calls.lock().unwrap().push(args.to_vec());
        let output = self.output.lock().unwrap().take().unwrap_or_default();
        Ok(Spawned {
            output: Box::new(Cursor::new(output.into_bytes())),
            stop: Box::new(|| {}),
        })
    }
}

/// A host: an in-memory store, files, a journal and a clock.
pub(super) struct Host {
    pub(super) store: Arc<Mutex<Store>>,
    files: Arc<FakeFiles>,
    pub(super) spawn: Arc<FakeSpawn>,
    clock: Arc<ManualClock>,
    board: Arc<Board>,
}

impl Host {
    pub(super) fn new(spawn: FakeSpawn) -> Self {
        let store = Store::open_in_memory(StoreOptions::default()).unwrap();
        Self {
            store: Arc::new(Mutex::new(store)),
            files: Arc::new(FakeFiles::default()),
            spawn: Arc::new(spawn),
            clock: Arc::new(ManualClock::new(T0)),
            board: Arc::new(Board::new()),
        }
    }

    fn start(&self, security: bool) -> Followers {
        self.start_with_gate(security, None)
    }

    pub(super) fn start_with_gate(
        &self,
        security: bool,
        gate: Option<Arc<dyn GateConnect>>,
    ) -> Followers {
        Followers::start_with_gate(
            &self.store.lock().unwrap(),
            Arc::clone(&self.files) as Arc<dyn LogFiles>,
            Arc::clone(&self.spawn) as Arc<dyn Spawn>,
            Arc::clone(&self.clock) as Arc<dyn Clock>,
            Arc::clone(&self.board),
            security,
            gate,
        )
        .unwrap()
    }

    /// The sum of a series' raw points.
    pub(super) fn total(&self, name: &str) -> i64 {
        let store = self.store.lock().unwrap();
        let params = SeriesReadParams {
            name: name.into(),
            from: T0 - 3_600,
            to: T0 + 3_600,
            tier: TierChoice::Raw,
        };
        let Ok(plan) = store.plan_read(&params) else {
            return 0;
        };
        let (mut sum, mut after) = (0, None);
        loop {
            let page = store.read_page(&plan, after, 100).unwrap();
            sum += page.points.iter().map(|p| p.mean as i64).sum::<i64>();
            match page.next {
                Some(next) => after = Some(next),
                None => return sum,
            }
        }
    }
}

pub(super) fn status(followers: &Followers, id: &str) -> SourceStatus {
    let all = followers.get().sources;
    all.into_iter().find(|s| s.id == id).expect("a status")
}

pub(super) fn wait_until(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "waited for {what}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn file_source(id: &str, path: &str, access: bool) -> LogSource {
    LogSource {
        id: id.into(),
        app: "shop".into(),
        component: "worker".into(),
        target: SourceTarget::File {
            path: path.into(),
            access,
        },
    }
}

fn unit_source(id: &str, unit: &str) -> LogSource {
    LogSource {
        id: id.into(),
        app: "shop".into(),
        component: "api".into(),
        target: SourceTarget::Journald {
            unit: Some(unit.into()),
            identifiers: Vec::new(),
        },
    }
}

fn line(second: u32, level: &str, text: &str) -> String {
    format!("2026-12-11 10:00:{second:02},000 - worker - {level} - {text}\n")
}

fn poll_all(tail: &mut FileTail, files: &FakeFiles) -> (Vec<String>, PollNotes) {
    let mut lines = Vec::new();
    let notes = tail
        .poll(files, u64::MAX, &mut |raw| {
            lines.push(String::from_utf8_lossy(&raw.bytes).into_owned())
        })
        .unwrap();
    (lines, notes)
}

#[test]
fn a_file_tail_hands_over_whole_lines_across_rotation_restart_and_truncation() {
    let files = FakeFiles::default();
    files.create(APP_LOG, "before\n");
    let mut tail = FileTail::new(APP_LOG, None);
    assert!(poll_all(&mut tail, &files).0.is_empty());
    files.append(APP_LOG, "a1\na2\npart");
    assert_eq!(poll_all(&mut tail, &files).0, ["a1", "a2"]);
    let saved = tail.position().unwrap();
    assert_eq!(saved.offset, 13);

    // The agent stops; the writer finishes its line, rotation follows.
    files.append(APP_LOG, "ial\nb1\nlast without newline");
    files.rotate(APP_LOG);
    files.create(APP_LOG, "c1\nc2");
    let mut tail = FileTail::new(APP_LOG, Some(saved));
    let (lines, notes) = poll_all(&mut tail, &files);
    assert_eq!(lines, ["partial", "b1", "last without newline", "c1"]);
    assert!(notes.rotated && !notes.lost);

    // Rotation while following: the old file is read to its end first.
    files.append(APP_LOG, "-end");
    files.rotate(APP_LOG);
    files.create(APP_LOG, "d1\n");
    assert_eq!(poll_all(&mut tail, &files).0, ["c2-end", "d1"]);

    // copytruncate: the file starts again from nothing.
    files.truncate(APP_LOG);
    files.append(APP_LOG, "e1\n");
    let (lines, notes) = poll_all(&mut tail, &files);
    assert_eq!(lines, ["e1"]);
    assert!(notes.truncated);
}

#[test]
fn a_restart_resumes_without_loss_or_duplicates_across_a_log_rotation() {
    let host = Host::new(FakeSpawn::default());
    host.files
        .create(APP_LOG, &line(0, "INFO", "before the agent"));
    let followers = host.start(false);
    followers
        .put(&host.store, 1, vec![file_source("app", APP_LOG, false)])
        .unwrap();
    wait_until("following", || {
        status(&followers, "app").state == SourceState::Following
    });
    host.files.append(
        APP_LOG,
        &[
            line(1, "ERROR", "one"),
            line(2, "WARNING", "two"),
            line(3, "INFO", "three"),
        ]
        .concat(),
    );
    wait_until("three lines", || status(&followers, "app").lines == 3);
    followers.commit(&host.store).unwrap();
    assert_eq!(host.total("source:app/log.errors"), 1);
    assert_eq!(host.total("source:app/log.warnings"), 1);
    let recent = followers.recent("app").unwrap();
    assert_eq!(recent.recent.len(), 3);
    assert_eq!(recent.excerpts.len(), 1);

    // Read but never committed: the agent is killed.
    host.files.append(APP_LOG, &line(4, "ERROR", "four"));
    wait_until("four lines", || status(&followers, "app").lines == 4);
    followers.abandon();
    host.files.append(APP_LOG, &line(5, "ERROR", "five"));
    host.files.rotate(APP_LOG);
    host.files.create(APP_LOG, &line(6, "ERROR", "six"));

    let followers = host.start(false);
    wait_until("the rest", || status(&followers, "app").lines == 3);
    followers.commit(&host.store).unwrap();
    assert_eq!(host.total("source:app/log.errors"), 4);
    assert_eq!(host.total("source:app/log.warnings"), 1);
    followers.stop(&host.store).unwrap();

    // A clean restart with nothing new counts nothing again.
    let followers = host.start(false);
    wait_until("following", || {
        status(&followers, "app").state == SourceState::Following
    });
    followers.commit(&host.store).unwrap();
    assert_eq!(status(&followers, "app").lines, 0);
    assert_eq!(host.total("source:app/log.errors"), 4);
    followers.stop(&host.store).unwrap();
}

/// Error and warning lines of the journal fixture, read as the agent does.
fn journal_levels() -> (u64, u64, u64, String) {
    let mut reader = LineReader::journal(Origin::default());
    let (mut lines, mut errors, mut warnings, mut cursor) = (0, 0, 0, String::new());
    for raw in LineSplitter::new().push(JOURNAL.as_bytes()) {
        let Ok(line) = reader.read(&raw) else {
            continue;
        };
        lines += 1;
        match line.level {
            Level::Error | Level::Fatal => errors += 1,
            Level::Warning => warnings += 1,
            _ => {}
        }
        if let senvakara_monitor_core::logline::Position::Cursor(at) = line.position {
            cursor = at;
        }
    }
    (lines, errors, warnings, cursor)
}

#[test]
fn a_journal_follower_counts_levels_and_resumes_after_its_cursor() {
    let host = Host::new(FakeSpawn::printing(JOURNAL));
    let (lines, errors, warnings, cursor) = journal_levels();
    assert!(errors > 0 && warnings > 0);
    let followers = host.start(false);
    followers
        .put(&host.store, 1, vec![unit_source("api", "app.service")])
        .unwrap();
    wait_until("the journal", || status(&followers, "api").lines == lines);
    followers.stop(&host.store).unwrap();
    assert_eq!(host.total("source:api/log.errors"), errors as i64);
    assert_eq!(host.total("source:api/log.warnings"), warnings as i64);
    let first = host.spawn.calls.lock().unwrap()[0].clone();
    assert!(first.contains(&"--lines=0".to_string()));
    assert!(first.contains(&"--unit=app.service".to_string()));

    let followers = host.start(false);
    wait_until("a second journalctl", || {
        host.spawn.calls.lock().unwrap().len() == 2
    });
    let second = host.spawn.calls.lock().unwrap()[1].clone();
    assert!(second.contains(&format!("--after-cursor={cursor}")));
    followers.stop(&host.store).unwrap();
}

#[test]
fn the_security_follower_reads_five_minutes_back_and_gives_the_failed_logins() {
    let host = Host::new(FakeSpawn::printing(SECURITY));
    let now = T0 + 120;
    host.clock.set(now);
    let mut summary = SecuritySummary::new();
    let mut reader = LineReader::journal(Origin::default());
    let mut lines = 0;
    for raw in LineSplitter::new().push(SECURITY.as_bytes()) {
        if let Ok(line) = reader.read(&raw) {
            summary.observe_line(&line);
            lines += 1;
        }
    }
    let expected = summary.failed_logins_5m(Timestamp::from_unix_secs(now).unwrap());
    assert!(expected > 0);
    let followers = host.start(true);
    wait_until("the security entries", || {
        status(&followers, SECURITY_KEY).lines == lines
    });
    followers.stop(&host.store).unwrap();
    assert_eq!(
        host.total("host/security.ssh_failed_logins_5m"),
        expected as i64
    );
    let seen = host.board.of_signal(SIGNAL_FAILED_LOGINS_5M);
    assert_eq!(seen["host"].1, Value::Number(expected as f64));
    let args = host.spawn.calls.lock().unwrap()[0].clone();
    assert!(args.contains(&format!("--since=@{}", now - 300)));
    assert!(args.contains(&"--identifier=sshd".to_string()));
}

#[test]
fn an_access_log_gives_requests_and_the_share_of_server_errors() {
    let host = Host::new(FakeSpawn::default());
    let path = "/var/log/nginx/access.log";
    host.files.create(path, "");
    let followers = host.start(false);
    followers
        .put(&host.store, 1, vec![file_source("web", path, true)])
        .unwrap();
    wait_until("following", || {
        status(&followers, "web").state == SourceState::Following
    });
    let request = |status: u16| {
        format!(
            "192.0.2.1 - - [11/Dec/2026:10:01:00 +0000] \"GET / HTTP/1.1\" {status} 5 \"-\" \"curl\"\n"
        )
    };
    host.files.append(
        path,
        &[request(200), request(200), request(200), request(502)].concat(),
    );
    wait_until("four requests", || status(&followers, "web").lines == 4);
    host.clock.set(T0 + 90);
    followers.stop(&host.store).unwrap();
    assert_eq!(host.total("source:web/access.requests"), 4);
    // 25 % in hundredths.
    assert_eq!(host.total("source:web/access.server_error_percent"), 2_500);
    assert_eq!(
        host.board.of_signal("access.server_error_percent")["source:web"].1,
        Value::Number(25.0)
    );
}

#[test]
fn search_reads_files_and_journals_at_the_source_and_writes_need_the_secret() {
    let host = Host::new(FakeSpawn::printing(JOURNAL));
    host.files.create(
        APP_LOG,
        &[
            line(1, "ERROR", "one"),
            line(2, "INFO", "two"),
            line(3, "ERROR", "three"),
        ]
        .concat(),
    );
    let followers = Arc::new(host.start(false));
    let ctx = Context::new(
        Arc::clone(&host.store),
        Arc::clone(&host.clock) as Arc<dyn Clock>,
        vec![Role::Collector],
    )
    .with_secret(SecretHash::of_secret_hex(SECRET).unwrap())
    .with_follow(Arc::clone(&followers));
    let mut desktop = Desktop::connect(Arc::new(ctx));
    let put = |secret: &str| {
        Request::SourcesPut(SourcesPutParams {
            auth: auth(secret),
            version: 1,
            sources: vec![
                file_source("app", APP_LOG, false),
                unit_source("api", "app.service"),
            ],
        })
    };
    let wrong = "00".repeat(32);
    assert_eq!(desktop.refused(1, &put(&wrong)), ErrorCode::Unauthorized);
    assert!(followers.sources().is_empty());
    let _: SourcesPutAnswer = desktop.call(2, &put(SECRET));

    let search = |query: &str, sources: Vec<String>| {
        Request::LogsSearch(LogsSearchParams {
            query: query.into(),
            sources,
            from: T0,
            to: T0 + 60,
            max_lines: 100,
        })
    };
    desktop.send(&search("level>=error", vec!["app".into()]).to_frame(3));
    let mut found = Vec::new();
    loop {
        let frame = desktop.next();
        if frame.kind == Kind::End {
            assert_eq!(
                End::decode(&frame.payload).unwrap().status,
                EndStatus::Complete
            );
            break;
        }
        assert_eq!(frame.kind, Kind::Chunk, "{frame:?}");
        let chunk: LogsChunk = from_payload(&frame.payload).unwrap();
        found.extend(chunk.lines.into_iter().map(|l| l.message));
    }
    assert_eq!(found.len(), 2);
    assert!(found[0].contains("one") && found[1].contains("three"));

    assert_eq!(
        desktop.refused(4, &search("level>=", Vec::new())),
        ErrorCode::BadParams
    );
    assert_eq!(
        desktop.refused(5, &search("", vec!["nope".into()])),
        ErrorCode::NotFound
    );
    desktop.leave();
    followers.stop(&host.store).unwrap();
}

#[test]
fn a_source_list_is_checked_before_anything_changes() {
    let host = Host::new(FakeSpawn::default());
    let followers = host.start(false);
    let bad = [
        file_source("Upper", APP_LOG, false),
        file_source("app", "relative.log", false),
        file_source("app", "/var/log/../../etc/shadow", false),
        file_source("app", "/proc/self/environ", false),
        unit_source("app", "--help"),
    ];
    for source in bad {
        let refused = followers.put(&host.store, 1, vec![source]);
        assert!(
            matches!(refused, Err(FollowError::Invalid(_))),
            "{refused:?}"
        );
    }
    let twice = vec![file_source("app", APP_LOG, false); 2];
    assert!(followers.put(&host.store, 1, twice).is_err());
    followers.put(&host.store, 3, Vec::new()).unwrap();
    assert!(matches!(
        followers.put(&host.store, 2, Vec::new()),
        Err(FollowError::Older { .. })
    ));
    followers.stop(&host.store).unwrap();
}
