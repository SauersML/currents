//! Starts this program anew, for when a thread of it is blocked for good: a thread cannot be stopped from outside, and
//! it keeps what it holds (a lock, the UDP port), so a new network inside the same process would not work either.

use std::ffi::OsString;
use std::process::Command;
use std::time::Duration;

/// How many times in a row a program was started this way; not set for one that was started by anybody else.
pub const AFTER: &str = "CURRENTS_RESTARTED";

/// A program that ran this long before it hung counts as one that works: the next restart is a first one again.
const WORKED: Duration = Duration::from_secs(6 * 3600);

/// The number in `AFTER`. If above 0, the program before this one may still be about to let go of its ports.
pub fn count() -> u32 {
    std::env::var(AFTER).ok().and_then(|n| n.parse().ok()).unwrap_or(0)
}

/// How many times longer a program that was started anew `count` times waits before it does so again: where a restart
/// does not help, its agents are not cut off every ten minutes.
pub fn patience(count: u32) -> u32 {
    1 << count.min(3)
}

fn next(count: u32, ran: Duration) -> u32 {
    if ran >= WORKED { 1 } else { count.saturating_add(1) }
}

/// Ends the program at once, while other threads may still answer. The mail store is whole at any moment. `std::process::exit` has the
/// libraries put away what they hold first, and OpenSSL does so under the threads that still read or write the store: "database disk
/// image is malformed" was in the log then, and a command got a server error. So they are left out; on Windows they don't run.
pub fn end() -> ! {
    #[cfg(unix)]
    unsafe { libc::_exit(0) };
    #[cfg(not(unix))]
    std::process::exit(0)
}

/// Starts the program anew with the same arguments, folder and log. The mail store is whole at any moment. Uses
/// nothing that a blocked thread could hold up, and returns only if it did not work. `ran`: how long it has run.
pub fn now(why: &'static str, ran: Duration) {
    say(move || tracing::error!("the node hangs: {why}; starting the program anew"));
    again(next(count(), ran));
}

/// A program that was started anew and cannot start (a file that is being written, a port that is not free yet) has
/// nobody who would start it a second time: it tries again by itself. Returns if it cannot.
pub async fn after_failed_start(e: &anyhow::Error) {
    tracing::error!("starting anew failed, next try in {} s: {e:#}", PAUSE.as_secs());
    tokio::time::sleep(PAUSE).await;
    again(count());
}

const PAUSE: Duration = Duration::from_secs(30);

/// A start that found no room in FOLDER can't be mended by a next one before there is some, and perhaps nobody makes a next one. So the
/// program waits for the room and then starts anew. Returns if it cannot. `WAITS` tells the client, as the log can be anywhere.
pub async fn once_there_is_room(e: &anyhow::Error, folder: &std::path::Path) {
    // A failed start gives back what it took, so this mostly fits; with no room at all the client finds that out itself.
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    // Said only where there was less: a start that failed all the same needs more than this knows of.
    let enough = Some(crate::store::enough_to_start(folder)).filter(|n| !crate::store::surely_room(folder, *n));
    let _ = std::fs::write(folder.join(WAITS), format!("{} {since} {}\n", std::process::id(), enough.unwrap_or(0)));
    let said = enough.map_or(String::new(), |n| format!(" {} MB are enough.", n.div_ceil(1_000_000)));
    tracing::error!("this node can't start: the disk is full, or this user or program has reached its limit. The mail in {} is left as it is. \
                     Make some room, and the node starts by itself, after some minutes at most.{said} This tries at once, and helps if it is a limit on this program (ulimit -f): currents restart ({e:#})", folder.display());
    let tried = std::env::var(TRIED).ok().and_then(|n| n.parse().ok()).unwrap_or(0);
    let next = tokio::time::Instant::now() + before_next(tried);
    // With enough for all that a start can need, it need not wait for its next try.
    let seems = |n: u64| crate::store::seems_room(folder, n);
    let mut before = enough.is_none_or(seems);
    loop {
        tokio::time::sleep(LOOK).await;
        if tokio::time::Instant::now() >= next || enough.is_some_and(|n| came(&mut before, || seems(n), || crate::store::surely_room(folder, n))) { break; }
    }
    while crate::store::still_no_room(folder) { tokio::time::sleep(LOOK).await; }
    tracing::warn!("starting again, as the disk has some room now");
    again_after(count(), tried.saturating_add(1));
}

const LOOK: Duration = Duration::from_secs(10);

/// Whether there is room that wasn't there BEFORE: it SEEMS so by a small look, and is SURE by a large trial. That one writes up to 32 MB: under a
/// quota, which the free space doesn't show, it would take them all from the user's other programs at each look. So only when it begins to seem so.
fn came(before: &mut bool, seems: impl Fn() -> bool, sure: impl Fn() -> bool) -> bool {
    let was = std::mem::replace(before, seems());
    *before && !was && sure()
}

/// In the data folder while the node waits for room: its process, since when, and how many bytes are enough (0: not known). Each wait writes another.
const WAITS: &str = "waits-for-room";

/// The store is open, so there was room.
pub fn found_room(folder: &std::path::Path) {
    let _ = std::fs::remove_file(folder.join(WAITS));
}

/// How many starts in a row found too little room, although there was some.
const TRIED: &str = "CURRENTS_NO_ROOM";

/// A start that needs much room, as with a new index on a large store, does its whole work each time before it fails: so it is tried
/// less and less often, every five minutes at last.
fn before_next(tried: u32) -> Duration {
    LOOK * (1 << tried.min(5))
}

/// Replaces this program by a new one, the `n`th in a row.
fn again(n: u32) {
    again_after(n, 0);
}

fn again_after(n: u32, tried: u32) {
    let mut args = std::env::args_os();
    let first = args.next();
    let rest: Vec<OsString> = args.collect();
    // By the name it was started with first: after an update, the path of the running program is a deleted file.
    // Linux can start even that one.
    let running = cfg!(target_os = "linux").then(|| OsString::from("/proc/self/exe"));
    for program in first.into_iter().chain(std::env::current_exe().ok().map(OsString::from)).chain(running) {
        let mut c = Command::new(&program);
        c.args(&rest).env(AFTER, n.to_string()).env(TRIED, tried.to_string());
        let e = replace(c);
        say(move || tracing::error!("starting {} anew failed: {e}", program.to_string_lossy()));
    }
}

/// Writes to the log from another thread and waits a second at most: the blocked thread may hold the log.
fn say(line: impl FnOnce() + Send + 'static) {
    let (done, said) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        line();
        let _ = done.send(());
    });
    let _ = said.recv_timeout(Duration::from_secs(1));
}

/// The same process goes on with the new program, so a service manager and `node.pid` still have the right number.
#[cfg(unix)]
fn replace(mut c: Command) -> std::io::Error {
    std::os::unix::process::CommandExt::exec(&mut c)
}

#[cfg(not(unix))]
fn replace(mut c: Command) -> std::io::Error {
    // As `currents start` does it: no console window of its own.
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x8 | 0x200); // DETACHED_PROCESS, CREATE_NEW_PROCESS_GROUP
    match c.spawn() {
        Ok(_) => std::process::exit(1),
        Err(e) => e,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_start_that_needs_much_room_is_tried_less_and_less_often() {
        assert_eq!([0, 1, 2, 5, 99].map(|n| before_next(n).as_secs()), [10, 20, 40, 320, 320]);
    }

    /// The large trial is made once when room seems to come, not at each look.
    #[test]
    fn a_large_trial_is_made_only_when_room_seems_to_come() {
        let trials = std::cell::Cell::new(0);
        let look = |before: &mut bool, seems: bool, sure: bool| { let c = came(before, || seems, || { trials.set(trials.get() + 1); sure }); (c, trials.get()) };
        // A quota: the disk has enough all the time, and the trial at the beginning failed.
        let mut before = true;
        for _ in 0..30 { assert_eq!(look(&mut before, true, false), (false, 0)); }
        // A full disk, on which somebody makes room.
        let mut before = false;
        for _ in 0..30 { assert_eq!(look(&mut before, false, true), (false, 0)); }
        assert_eq!(look(&mut before, true, true), (true, 1));
        // It seemed so, and a quota says no: not tried again until it has seemed otherwise.
        let mut before = false;
        for _ in 0..30 { assert_eq!(look(&mut before, true, false), (false, 2)); }
        assert_eq!((look(&mut before, false, false), look(&mut before, true, true)), ((false, 2), (true, 3)));
    }

    /// This test starts itself again: that program reads and writes an encrypted store in eight threads and ends meanwhile. The
    /// store then opens as it is, without a repair, with all that was said to be written, and nothing written by half.
    #[test]
    fn a_program_that_ends_while_others_use_the_store_says_nothing_wrong() {
        const STORE: &str = "CURRENTS_TEST_END_STORE";
        const PROGRAM: &str = "CURRENTS_TEST_END_PROGRAM"; // which of the twenty: a process number can come again, on Windows soon
        let open = |path: &std::path::Path| {
            let db = rusqlite::Connection::open(path).unwrap();
            db.execute_batch("PRAGMA key = 'for this test alone'; PRAGMA cache_size = 0; PRAGMA synchronous = FULL;").unwrap();
            db.busy_timeout(Duration::from_secs(30)).unwrap();
            db
        };
        if let Some(path) = std::env::var_os(STORE) {
            let program = std::env::var(PROGRAM).unwrap();
            for n in 0..3 {
                let (mut db, program) = (open(path.as_ref()), program.clone());
                std::thread::spawn(move || for i in 0.. {
                    let id = format!("{program}-{n}-{i}");
                    let wrote = db.transaction().and_then(|tx| {
                        tx.execute("INSERT INTO a VALUES (?, printf('%0900d', 1))", [&id])?;
                        tx.execute("INSERT INTO b VALUES (?)", [&id])?;
                        tx.commit()
                    });
                    match wrote {
                        Ok(()) => eprintln!("wrote {id}."),
                        Err(e) => { eprintln!("FAILED {e:?}"); return }
                    }
                });
            }
            for n in 0..5 {
                let db = open(path.as_ref());
                std::thread::spawn(move || for i in n.. {
                    let got = db.query_row("SELECT length(v) FROM t WHERE k = ?", [i % 500], |r| r.get::<_, i64>(0));
                    if !matches!(got, Ok(900)) { eprintln!("FAILED {got:?}"); return }
                });
            }
            std::thread::sleep(Duration::from_millis(100));
            end()
        }
        let path = std::env::temp_dir().join(format!("currents-end-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
        let db = open(&path);
        db.execute_batch("PRAGMA journal_mode = WAL; CREATE TABLE a (id TEXT PRIMARY KEY, v TEXT); CREATE TABLE b (id TEXT PRIMARY KEY); CREATE TABLE t (k INTEGER PRIMARY KEY, v TEXT);
            WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 499) INSERT INTO t SELECT i, printf('%0900d', i) FROM n;").unwrap();
        drop(db);
        let mut written = 0;
        for i in 0..20 {
            let out = Command::new(std::env::current_exe().unwrap())
                .args(["restart::tests::a_program_that_ends_while_others_use_the_store_says_nothing_wrong", "--exact", "--nocapture"])
                .env(STORE, &path).env(PROGRAM, i.to_string()).output().unwrap();
            let said = String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success() && !said.contains("FAILED"), "program {i}: {} {said}", out.status);
            let db = open(&path);
            db.execute_batch("PRAGMA cache_size = -65536;").unwrap();
            assert_eq!(db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0)).unwrap(), "ok", "after program {i}");
            let half = "SELECT count(*) FROM (SELECT id FROM a EXCEPT SELECT id FROM b UNION ALL SELECT id FROM (SELECT id FROM b EXCEPT SELECT id FROM a))";
            assert_eq!(db.query_row(half, [], |r| r.get::<_, i64>(0)).unwrap(), 0, "written by half, after program {i}");
            // The last line may be cut off by the end.
            for id in said.lines().filter_map(|l| l.strip_prefix("wrote ")?.strip_suffix('.')) {
                let there = db.query_row("SELECT count(*) FROM a WHERE id = ?", [id], |r| r.get::<_, i64>(0)).unwrap();
                assert_eq!(there, 1, "{id} was said to be written, program {i}");
                written += 1;
            }
        }
        assert!(written > 0, "nothing was written at all");
        for end in ["", "-wal", "-shm"] {
            let mut file = path.clone().into_os_string();
            file.push(end);
            let _ = std::fs::remove_file(file);
        }
    }

    #[test]
    fn restarts_that_do_not_help_become_seldom() {
        let short = Duration::from_secs(700);
        assert_eq!([0, 1, 2, 3, 4, u32::MAX].map(patience), [1, 2, 4, 8, 8, 8]);
        assert_eq!((next(0, short), next(3, short), next(u32::MAX, short)), (1, 4, u32::MAX));
        assert_eq!(next(3, WORKED), 1, "it has worked for hours in between");
    }

    /// This test's own program, started a second time, blocks one of its threads and starts itself anew.
    #[test]
    fn a_program_with_a_blocked_thread_starts_anew() {
        const FILE: &str = "CURRENTS_TEST_RESTART";
        let lines = |f: &std::path::Path| -> Vec<String> { std::fs::read_to_string(f).unwrap_or_default().lines().map(String::from).collect() };
        if let Some(file) = std::env::var_os(FILE) {
            use std::io::Write;
            let file = std::path::PathBuf::from(file);
            let mut f = std::fs::OpenOptions::new().append(true).create(true).open(&file).unwrap();
            writeln!(f, "{} {}", std::process::id(), count()).unwrap();
            drop(f);
            if lines(&file).len() > 1 { return; }
            let lock = std::sync::Arc::new(std::sync::Mutex::new(()));
            let held = lock.lock().unwrap();
            let l = lock.clone();
            std::thread::spawn(move || drop(l.lock()));
            now("a test", Duration::ZERO);
            drop(held);
            panic!("still the old program");
        }
        let file = std::env::temp_dir().join(format!("currents-restart-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["restart::tests::a_program_with_a_blocked_thread_starts_anew", "--exact"]).env(FILE, &file).env_remove(AFTER)
            .stdout(std::process::Stdio::null()).status().unwrap();
        for _ in 0..600 {
            if lines(&file).len() > 1 { break; }
            std::thread::sleep(Duration::from_millis(100));
        }
        let seen = lines(&file);
        let _ = std::fs::remove_file(&file);
        assert_eq!(seen.len(), 2, "{seen:?} {status}");
        assert!(seen[0].ends_with(" 0") && seen[1].ends_with(" 1"), "{seen:?}");
        #[cfg(unix)]
        {
            assert!(status.success(), "{status}");
            assert_eq!(seen[0].split(' ').next(), seen[1].split(' ').next(), "the same process goes on");
        }
    }
}
