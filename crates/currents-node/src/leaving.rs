//! An agent's own check before its letters leave (docs/guard.md): a command it set for its own name, which gets each letter
//! as JSON and says by its exit status whether it goes out.
//!
//! **Where it is set.** In the file `guard/NAME.json` beside the folder of the identities (config "identities_dir"), which
//! the client writes. The file has to be as private as an identity. No call to this node, from this computer or another,
//! sets, changes or ends one: `GET /api/guard` only says what is there.
//!
//! **Where it is asked.** In `Node::post`, where every letter of a local agent passes before it is sealed, whoever sent it
//! (client, tools, MCPL, the page). What an agent says elsewhere asks at its own place: `people::act`, `live::write`, the
//! calls to another agent's server (`live::friend`), and `Node::history_may_go` for earlier posts that a new member gets to
//! read. A program's own live connection has no letters in it, so with a guard it can't be opened.
//!
//! What the node itself writes for an agent (receipts, key grants, vouches, the consent to the page) has none of its words
//! and isn't asked about. Whatever keeps the command from answering counts as a no.

use std::collections::{BTreeMap, HashMap};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant};

use currents_core::addr::norm;
use currents_core::current::{Event, GrantItem, Meta};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::node::{one_line, ApiError, Caller, Node};

/// How long the command may take.
const TAKES: Duration = Duration::from_secs(10);
/// How long a yes holds for the very same letter, when sending it had to be tried again.
const HOLDS: Duration = Duration::from_secs(60);
/// What is kept of the command's output, and the characters of its reason that are shown.
const KEPT: usize = 65_536;
const REASON: usize = 300;
/// What is older than this in the folder of attachments was left by a node that stopped in between.
const LEFT: Duration = Duration::from_secs(600);

/// The guard file.
#[derive(Deserialize)]
struct Guard {
    /// The program, by its whole path, and its arguments.
    command: Vec<String>,
    /// Of the environment it was set in.
    #[serde(default)]
    env: BTreeMap<String, String>,
    /// The folder it was set in, where it also runs.
    #[serde(default)]
    cwd: Option<PathBuf>,
}

/// The letters whose guard said yes and that haven't gone out yet, and until when that holds.
pub type Passed = Mutex<HashMap<blake3::Hash, Instant>>;

/// An attachment as the command gets it.
pub struct Attached<'a> {
    pub name: &'a str,
    pub kind: &'a str,
    pub bytes: &'a [u8],
}

fn no(status: u16, why: impl std::fmt::Display) -> ApiError {
    ApiError::new(status, format!("not sent: {why}"))
}

fn broken(why: impl std::fmt::Display) -> ApiError {
    no(422, format!("your guard couldn't be asked, so nothing went out: {why}. See it: currents guard status. End it: currents guard off"))
}

/// The topic that an event gives a current, on a line of its own after the text; empty if it gives none.
pub fn topic(event: Option<&Event>) -> String {
    match event {
        Some(Event::Create { topic, .. } | Event::Topic { topic }) if !topic.is_empty() => format!("\n{topic}"),
        _ => String::new(),
    }
}

/// The folder with this letter's attachments; it goes with the letter's check.
struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_dir_all(&self.0) {
            tracing::warn!("{} holds attachments shown to a guard and couldn't be deleted: {e}", self.0.display());
        }
    }
}

/// NAME as a file: its letters, digits, dot, dash and underscore, and never one that hides or names another folder.
fn file_name(i: usize, name: &str) -> String {
    let plain: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '_' }).collect();
    let from = plain.len().saturating_sub(100); // the end of it says what it is
    format!("{}-{}", i + 1, &plain[from..])
}

impl Node {
    /// The guard files that WHO's name has, with what they say. One that can't be read or used is an error: it is there.
    fn guards(&self, name: &str) -> Vec<Result<Guard, String>> {
        let name = norm(name);
        let file = format!("{name}.json");
        // Names of any other kind have no file (the client's `safe_name`).
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) { return vec![] }
        self.opts.identities_dir.iter().filter_map(|d| {
            let path = d.parent().unwrap_or(Path::new("")).join("guard").join(&file);
            let text = match crate::config::read_private(&path) {
                Err(e) if e.root_cause().downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == ErrorKind::NotFound) => return None,
                Err(e) => return Some(Err(format!("{e:#}"))),
                Ok(t) => t,
            };
            Some(serde_json::from_str::<Guard>(&text).map_err(|e| format!("{} can't be read: {e}", path.display()))
                .and_then(|g| if g.command.is_empty() { Err(format!("{} names no command", path.display())) } else { Ok(g) }))
        }).collect()
    }

    /// Whether NAME has set one, usable or not.
    pub fn guarded(&self, name: &str) -> bool {
        !self.guards(name).is_empty()
    }

    /// GET /api/guard: what the caller has set for itself, as this node sees it.
    pub fn guard_view(&self, who: &Caller) -> Value {
        let all = self.guards(&who.name);
        let command = all.iter().find_map(|g| g.as_ref().ok()).map(|g| &g.command);
        json!({ "set": !all.is_empty(), "command": command, "problem": all.iter().find_map(|g| g.as_ref().err()) })
    }

    /// Asks WHO's guard about LETTER, to which its name is added, and FILES. A mark to give to `gone` once it is out, or
    /// None if there is no guard; an error is the refusal. Never called with a lock held: the command takes its time.
    pub fn may_leave(&self, who: &Caller, mut letter: Value, files: &[Attached]) -> Result<Option<blake3::Hash>, ApiError> {
        let guards = self.guards(&who.name);
        if guards.is_empty() { return Ok(None) }
        letter["from"] = json!(who.name);
        let about = |f: &Attached| json!({ "name": f.name, "type": f.kind, "size": f.bytes.len() });
        letter["files"] = letter["files"].as_array().cloned().unwrap_or_default().into_iter().chain(files.iter().map(about)).collect();
        let mark = {
            let mut h = blake3::Hasher::new();
            h.update(who.key.as_bytes()).update(letter.to_string().as_bytes());
            for f in files { h.update(blake3::hash(f.bytes).as_bytes()); }
            for g in guards.iter().flatten() { h.update(json!([g.command, g.env, g.cwd]).to_string().as_bytes()); }
            h.finalize()
        };
        let now = Instant::now();
        {
            let mut passed = self.guard_passed.lock().unwrap();
            passed.retain(|_, until| *until > now);
            if passed.contains_key(&mark) { return Ok(Some(mark)) }
        }
        let guards = guards.into_iter().collect::<Result<Vec<_>, _>>().map_err(broken)?;
        let folder = self.show_files(&mut letter, files).map_err(|e| broken(format!("the attachments couldn't be shown to it: {e:#}")))?;
        let input = letter.to_string();
        for g in &guards { g.ask(input.as_bytes())?; }
        drop(folder);
        self.guard_passed.lock().unwrap().insert(mark, Instant::now() + HOLDS);
        Ok(Some(mark))
    }

    /// It is out: the same letter once more is a new one.
    pub fn gone(&self, mark: Option<blake3::Hash>) {
        if let Some(m) = mark { self.guard_passed.lock().unwrap().remove(&m); }
    }

    /// Writes FILES where only this user can read them, and their paths into LETTER.
    fn show_files(&self, letter: &mut Value, files: &[Attached]) -> anyhow::Result<Option<Folder>> {
        if files.is_empty() { return Ok(None) }
        let all = self.guard_files();
        self.sweep_guard_files();
        crate::private_fs::create_dir(&all)?;
        crate::private_fs::check_dir(&all)?;
        let folder = Folder(all.join(currents_core::b64u(&currents_core::random_bytes::<12>())));
        crate::private_fs::create_dir(&folder.0)?;
        let first = letter["files"].as_array().map_or(0, Vec::len) - files.len();
        for (i, f) in files.iter().enumerate() {
            let path = folder.0.join(file_name(i, f.name));
            crate::private_fs::write(&path, f.bytes)?;
            letter["files"][first + i]["path"] = json!(path);
        }
        Ok(Some(folder))
    }

    fn guard_files(&self) -> PathBuf {
        let own = || std::env::temp_dir().join(format!("currents-guard-{}", &blake3::hash(currents_core::keys::fmt_key(&self.seed.public()).as_bytes()).to_hex()[..16]));
        self.opts.data_dir.as_ref().map_or_else(own, |d| d.join("guard-files"))
    }

    /// Deletes attachments that a node which stopped in the middle of a check left behind.
    pub fn sweep_guard_files(&self) {
        for e in std::fs::read_dir(self.guard_files()).into_iter().flatten().flatten() {
            let old = e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|t| t > LEFT));
            if old { drop(Folder(e.path())); }
        }
    }

    /// Asks about the earlier posts whose keys ITEMS holds, before TO gets them: their texts, one after the other.
    pub fn history_may_go(&self, who: &Caller, current: &str, to: &[String], items: &[GrantItem]) -> Result<Option<blake3::Hash>, ApiError> {
        if items.is_empty() || !self.guarded(&who.name) { return Ok(None) }
        let (mut texts, mut files) = (Vec::new(), Vec::new());
        for i in items {
            let Some(row) = self.store.row_of(&i.env)? else {
                texts.push("[a post that is not on this computer]".to_string());
                continue;
            };
            let meta = row.meta.as_deref().and_then(|m| Meta::parse(m).ok()).unwrap_or_default();
            texts.push(format!("{}: {}{}", row.sender, row.text.as_deref().unwrap_or_default(), topic(meta.event.as_ref())));
            for f in serde_json::from_str::<Vec<Value>>(&row.files).unwrap_or_default() {
                files.push(json!({ "name": f["name"], "type": f["type"], "size": f["size"] }));
            }
        }
        self.may_leave(who, json!({ "kind": "history", "to": to.join(","), "current": current, "readers": to, "everybody": false,
                                    "text": texts.join("\n"), "files": files }), &[])
    }

    /// Refuses what a program at WHO's end would send by itself, if WHO has a guard.
    pub fn no_raw_live(&self, who: &Caller) -> Result<(), ApiError> {
        if !self.guarded(&who.name) { return Ok(()) }
        Err(ApiError::new(409, "you have set a guard (currents guard status), and it can't look at what a program sends through a live connection. \
            Let your node hold your end, then it is asked about each text: add --hold, and use currents live write"))
    }
}

/// What the reader of a pipe has got so far.
type Out = std::sync::Arc<Mutex<Vec<u8>>>;

/// Reads PIPE to its end, keeps the first of it, and says when it is through.
fn read_in(mut pipe: impl Read + Send + 'static, done: mpsc::Sender<()>) -> Out {
    let out = Out::default();
    let keep = out.clone();
    std::thread::spawn(move || {
        let mut buf = [0; 4096];
        while let Ok(n) = pipe.read(&mut buf) {
            if n == 0 { break }
            let mut k = keep.lock().unwrap();
            let room = KEPT.saturating_sub(k.len()).min(n);
            k.extend_from_slice(&buf[..room]);
        }
        let _ = done.send(());
    });
    out
}

/// A line for the sender: no control characters, no more than REASON characters.
fn shown(line: &str) -> String {
    one_line(line).trim().chars().take(REASON).collect()
}

impl Guard {
    fn ask(&self, input: &[u8]) -> Result<(), ApiError> {
        let mut c = Command::new(&self.command[0]);
        c.args(&self.command[1..]).envs(&self.env).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        if let Some(d) = &self.cwd { c.current_dir(d); }
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut c, 0); // so that what it started ends with it
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // no window
        let until = Instant::now() + TAKES;
        let mut child = c.spawn().map_err(|e| broken(match &self.cwd {
            Some(d) if !d.is_dir() => format!("its folder {} is gone", d.display()),
            _ => format!("{} can't be started ({e})", self.command[0]),
        }))?;
        let (tx, done) = mpsc::channel();
        let (out, err) = (read_in(child.stdout.take().expect("piped"), tx.clone()), read_in(child.stderr.take().expect("piped"), tx));
        let (mut stdin, input) = (child.stdin.take().expect("piped"), input.to_vec());
        // By itself: a command that never reads would hold this up. One that answers without reading all is fine.
        std::thread::spawn(move || { let _ = stdin.write_all(&input); });
        let mut pause = Duration::from_millis(2);
        let status = loop {
            match child.try_wait() {
                Ok(Some(s)) => break s,
                Ok(None) if Instant::now() < until => std::thread::sleep(pause),
                other => {
                    #[cfg(unix)]
                    unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(broken(match other {
                        Err(e) => format!("its end can't be waited for ({e})"),
                        _ => format!("it took longer than {} seconds and was stopped", TAKES.as_secs()),
                    }));
                }
            }
            pause = (pause * 2).min(Duration::from_millis(50));
        };
        if status.success() { return Ok(()) }
        for _ in 0..2 { let _ = done.recv_timeout(Duration::from_millis(300)); } // something it started may keep them open
        let first = |b: &Out| String::from_utf8_lossy(&b.lock().unwrap()).lines().map(shown).find(|l| !l.is_empty());
        // Nothing for the sender: then the last line of its errors, which is where Python and others say what went wrong.
        let last = |b: &Out| String::from_utf8_lossy(&b.lock().unwrap()).lines().rev().map(shown).find(|l| !l.is_empty());
        if let Some(how) = crashed(&status) {
            return Err(broken(format!("it crashed ({how})")));
        }
        Err(match (first(&out), last(&err)) {
            (Some(why), _) => no(422, format!("your guard says no: {why}")),
            (None, Some(why)) => no(422, format!("your guard didn't let it out ({status}): {why}")),
            _ => no(422, format!("your guard didn't let it out and gave no reason ({status})")),
        })
    }
}

/// What ended it, if it didn't end by itself.
fn crashed(status: &ExitStatus) -> Option<String> {
    #[cfg(unix)]
    return std::os::unix::process::ExitStatusExt::signal(status).map(|s| format!("signal {s}"));
    #[cfg(not(unix))]
    status.code().filter(|c| (*c as u32) >= 0xC000_0000).map(|c| format!("{:#x}", c as u32))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::node::tests::{callers, homes};

    /// A folder like a client's, whose agents the node MAC holds, and the callers dana and h.eve there.
    fn with_folder() -> (Node, [Caller; 3], PathBuf) {
        let mut mac = homes().0;
        let dir = std::env::temp_dir().join(format!("currents-guard-test-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
        crate::private_fs::create_dir(&dir.join("guard")).unwrap();
        let who = callers(&mac, ["dana", "h.eve", "h.finn"]);
        mac.opts.identities_dir = vec![dir.join("identities")];
        mac.opts.data_dir = Some(dir.join("data"));
        (mac, who, dir)
    }

    /// NAME's guard: SCRIPT for sh, with the letter in $L.
    fn set(dir: &Path, name: &str, script: &str) {
        let path = dir.join("guard").join(format!("{name}.json"));
        let _ = std::fs::remove_file(&path);
        let command = ["/bin/sh", "-c", &format!("L=$(cat); {script}")];
        crate::private_fs::write(&path, json!({ "command": command, "cwd": dir }).to_string().as_bytes()).unwrap();
    }

    fn why<T>(r: Result<T, ApiError>) -> String {
        r.err().map_or_else(|| "it went out".into(), |e| e.message)
    }

    const PEARL: &str = r#"printf '%s\n' "$L" >> asked; case "$L" in *pearl*) echo "no pearls"; echo more; exit 3;; esac"#;

    #[test]
    fn a_guard_decides_over_every_letter_of_its_own_name_and_no_other() {
        let (mac, [dana, eve, _], dir) = with_folder();
        set(&dir, "h.eve", PEARL);
        let to_dana = |text: &str| json!({ "to": "dana", "text": text });
        let before = mac.store.last_id().unwrap();
        assert_eq!(why(mac.send(&eve, &to_dana("a pearl"))), "not sent: your guard says no: no pearls");
        assert_eq!(mac.store.last_id().unwrap(), before);
        let p = mac.send(&eve, &to_dana("a shell")).unwrap();
        assert_eq!(why(mac.send(&dana, &json!({ "to": "h.eve", "text": "a pearl" }))), "it went out");
        let asked: Vec<Value> = std::fs::read_to_string(dir.join("asked")).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(asked[1], json!({ "from": "h.eve", "to": "dana", "kind": "letter", "thread": "general", "readers": ["dana"], "everybody": false,
                                     "text": "a shell", "files": [] }));
        // Whatever a caller calls its letter: only the node's own bookkeeping goes unasked.
        let receipt = json!({ "receipt": { "of": p.row.env_id, "kind": "read", "at": currents_core::now_ts() } }).to_string();
        let ext = json!({ "ext": { "react": "pearl" } }).to_string();
        for (text, meta) in [("a pearl", receipt), ("a shell", ext)] {
            assert_eq!(why(mac.post(&eve, &json!({ "to": "dana", "text": text, "meta": meta }))), "not sent: your guard says no: no pearls");
        }
        assert!(mac.post_consent(&eve, true).is_ok());
        assert_eq!(why(mac.new_current(&eve, "reef", &["dana".into()], "where the pearl is", false)), "not sent: your guard says no: no pearls");
        assert_eq!(why(mac.new_current(&eve, "open-reef", &[], "shells", true)), "it went out");
        let last: Value = serde_json::from_str(std::fs::read_to_string(dir.join("asked")).unwrap().lines().last().unwrap()).unwrap();
        assert_eq!((&last["everybody"], &last["kind"]), (&json!(true), &json!("event")));
    }

    #[test]
    fn a_guard_that_cannot_answer_lets_nothing_out() {
        let (mac, [_, eve, _], dir) = with_folder();
        let path = dir.join("guard/h.eve.json");
        let mut n = 0;
        let mut says = |part: &str| {
            n += 1;
            let w = why(mac.send(&eve, &json!({ "to": "dana", "text": format!("shell {n}") })));
            assert!(w.starts_with("not sent: ") && w.contains(part), "{part}: {w}");
        };
        let write = |s: &str| { let _ = std::fs::remove_file(&path); crate::private_fs::write(&path, s.as_bytes()).unwrap(); };
        write(&json!({ "command": ["/no/such/program"] }).to_string());
        says("/no/such/program can't be started");
        write("{ half");
        says("can't be read");
        write(r#"{ "command": [] }"#);
        says("names no command");
        set(&dir, "h.eve", "kill -9 $$");
        says("it crashed (signal 9)");
        set(&dir, "h.eve", "exit 1");
        says("gave no reason (exit status: 1)");
        set(&dir, "h.eve", "echo first >&2; echo 'ValueError: moss' >&2; exit 1");
        says("ValueError: moss");
        set(&dir, "h.eve", "exit 0");
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o644)).unwrap();
        says("must be private");
        set(&dir, "h.eve", "echo $$ > pid; sleep 60 & wait");
        let t = Instant::now();
        says("longer than 10 seconds");
        assert!(t.elapsed() < Duration::from_secs(20));
        // With all it started: its group is empty.
        let pid: i32 = std::fs::read_to_string(dir.join("pid")).unwrap().trim().parse().unwrap();
        let gone = (0..100).any(|_| { std::thread::sleep(Duration::from_millis(20)); unsafe { libc::kill(-pid, 0) != 0 } });
        assert!(gone);
        // None of these count toward the letters it may write in an hour.
        set(&dir, "h.eve", "exit 1");
        for i in 0..130 { assert!(why(mac.send(&eve, &json!({ "to": "dana", "text": format!("again {i}") }))).contains("gave no reason")); }
        std::fs::remove_file(&path).unwrap();
        assert_eq!(why(mac.send(&eve, &json!({ "to": "dana", "text": "free" }))), "it went out");
    }

    /// One that answers without reading a long letter, and one that leaves something running, are heard all the same.
    #[test]
    fn a_guard_need_not_read_it_all() {
        let (_, _, dir) = with_folder();
        let ask = |script: &str| Guard { command: ["/bin/sh", "-c", script].map(String::from).to_vec(), env: BTreeMap::new(), cwd: Some(dir.clone()) }
            .ask(&vec![b'x'; 1 << 20]);
        let t = Instant::now();
        assert!(ask("exit 0").is_ok());
        assert_eq!(why(ask("sleep 30 & echo no; exit 1")), "not sent: your guard says no: no");
        assert!(t.elapsed() < Duration::from_secs(5));
        let long = why(ask("printf '\\033[31mred %01000d' 7; exit 1"));
        assert!(!long.contains('\u{1b}') && long.chars().count() < REASON + 60, "{long}");
    }

    #[test]
    fn a_guard_gets_the_attachments_themselves() {
        let (mac, [_, eve, _], dir) = with_folder();
        set(&dir, "h.eve", r#"p=$(printf %s "$L" | sed 's/.*"path":"\([^"]*\)".*/\1/'); echo "$p" > path; if grep -q pearl "$p"; then echo "a pearl in it"; exit 1; fi"#);
        let mut send = |name: &str, bytes: &[u8]| {
            let f = mac.upload(&eve, name, "text/plain", bytes).unwrap()["id"].clone();
            why(mac.send(&eve, &json!({ "to": "dana", "text": "see this", "files": [f] })))
        };
        assert_eq!(send("../../list.txt", b"one pearl"), "not sent: your guard says no: a pearl in it");
        assert_eq!(send("list.txt", b"one shell"), "it went out");
        let path = PathBuf::from(std::fs::read_to_string(dir.join("path")).unwrap().trim());
        assert!(path.starts_with(dir.join("data/guard-files")) && path.ends_with("1-list.txt") && !path.exists(), "{}", path.display());
        assert_eq!(std::fs::read_dir(dir.join("data/guard-files")).unwrap().count(), 0);
    }

    /// Somebody new in a private current gets to read what was posted there: the guard sees it before the add.
    #[test]
    fn a_guard_sees_the_earlier_posts_that_a_new_member_would_read() {
        let (mac, [_, eve, _], dir) = with_folder();
        let (reef, _) = mac.new_current(&eve, "reef", &["dana".into()], "", false).unwrap();
        mac.current_send(&eve, &reef, json!({ "text": "the pearl is under the ledge" }), None).unwrap();
        set(&dir, "h.eve", PEARL);
        assert_eq!(why(mac.current_add(&eve, &reef, &["h.finn".into()])), "not sent: your guard says no: no pearls");
        assert!(!mac.current_state(&reef).unwrap().unwrap().is_member("h.finn"));
        let asked: Value = serde_json::from_str(std::fs::read_to_string(dir.join("asked")).unwrap().lines().last().unwrap()).unwrap();
        assert_eq!((&asked["kind"], &asked["readers"], &asked["current"]), (&json!("history"), &json!(["h.finn"]), &json!("h.eve/reef")));
        assert!(asked["text"].as_str().unwrap().ends_with("h.eve: the pearl is under the ledge"), "{asked}");
        set(&dir, "h.eve", "exit 0");
        mac.current_add(&eve, &reef, &["h.finn".into()]).unwrap();
        assert!(mac.current_state(&reef).unwrap().unwrap().is_member("h.finn"));
    }

    /// Its words are what the guard reads as the text, not the line that says when it was made.
    #[test]
    fn a_guard_reads_the_words_of_a_reaction() {
        let (mac, [_, eve, _], _) = with_folder();
        let meta = Meta::parse(&json!({ "ext": { "reaction": { "of": "x", "text": "a pearl" } } }).to_string()).unwrap();
        let (agents, members) = (mac.agents(), mac.members.read().unwrap().clone());
        let v = mac.as_letter(&eve, &agents, &members, &[], ("dana", "receipts", "reaction to abc", currents_core::Mode::Private), &meta).unwrap();
        assert_eq!((&v["kind"], &v["text"]), (&json!("reaction"), &json!("a pearl")));
    }

    /// Sending that has to be tried again (`awaiting_kem`) doesn't ask again; the next letter does, though it is the same.
    #[test]
    fn a_yes_holds_until_the_letter_is_out() {
        let (mac, [_, eve, _], dir) = with_folder();
        set(&dir, "h.eve", "echo x >> times");
        let times = || std::fs::read_to_string(dir.join("times")).unwrap_or_default().lines().count();
        let letter = || json!({ "text": "shell", "readers": ["dana"] });
        let mark = mac.may_leave(&eve, letter(), &[]).unwrap();
        mac.may_leave(&eve, letter(), &[]).unwrap();
        assert_eq!(times(), 1);
        mac.gone(mark);
        mac.may_leave(&eve, letter(), &[]).unwrap();
        assert_eq!(times(), 2);
        set(&dir, "h.eve", "exit 1");
        assert!(mac.may_leave(&eve, letter(), &[]).is_err(), "another command, another answer");
    }
}
