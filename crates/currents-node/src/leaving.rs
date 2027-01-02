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
//! **While it runs** no lock is held. Who can read a letter may change in that time, so `Node::post` works everything out
//! anew after a yes, and asks again if the letter, a reader or a key is another one now.
//!
//! **Whose it is.** Of the name that set it and, unless it said otherwise, of the names under that one (moss.tests under
//! moss): sessions get such names by themselves.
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
use currents_core::keys::{fmt_key, PublicKey};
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

/// How many letters may be with one guard at once, whichever names under it they are from, and with all guards: each holds a
/// thread of this node.
const AT_ONCE: usize = 32;
const ALL_AT_ONCE: usize = 96;
/// Earlier posts are shown in parts, each a question of its own: so many posts and attachments, and bytes of these.
const PART: usize = 30;
const PART_BYTES: u64 = 50_000_000;

/// The guard file.
#[derive(Deserialize)]
struct Guard {
    /// Who set it.
    #[serde(skip)]
    of: String,
    /// It holds for the names under that one as well.
    #[serde(default = "yes")]
    sessions: bool,
    /// The program, by its whole path, and its arguments.
    command: Vec<String>,
    /// Of the environment it was set in.
    #[serde(default)]
    env: BTreeMap<String, String>,
    /// The folder it was set in, where it also runs.
    #[serde(default)]
    cwd: Option<PathBuf>,
}

fn yes() -> bool {
    true
}

/// What the guards of agents here are busy with.
#[derive(Default)]
pub struct Asked {
    /// The letters whose guard said yes and that haven't gone out yet, and until when that holds.
    passed: Mutex<HashMap<blake3::Hash, Instant>>,
    /// How many letters are with each guard now, by the name that set it.
    now: Mutex<HashMap<String, usize>>,
}

/// One letter that is with its sender's guard.
struct Turn<'a>(&'a Asked, Vec<String>);

impl Asked {
    /// A turn with the guards that NAMES set, all of them or none.
    fn turn(&self, names: Vec<String>) -> Result<Turn<'_>, ApiError> {
        let mut now = self.now.lock().unwrap();
        if names.iter().any(|n| now.get(n).is_some_and(|n| *n >= AT_ONCE)) {
            return Err(no(429, format!("{AT_ONCE} letters are with your guard already; try again when it is through with them")));
        }
        if now.values().sum::<usize>() + names.len() > ALL_AT_ONCE {
            return Err(no(429, "the guards of this computer have too many letters to look at just now; try again in a moment"));
        }
        for n in &names { *now.entry(n.clone()).or_default() += 1; }
        Ok(Turn(self, names))
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let mut now = self.0.now.lock().unwrap();
        for name in &self.1 { if let Some(n) = now.get_mut(name) { *n -= 1; } }
        now.retain(|_, n| *n > 0);
    }
}

/// A guard's yes to one letter. `fresh`: the command ran for it just now, so what the letter was made from may have changed.
pub struct Leave {
    mark: blake3::Hash,
    pub fresh: bool,
}

/// An attachment as the command gets it.
pub struct Attached<'a> {
    pub name: &'a str,
    pub kind: &'a str,
    pub bytes: Bytes<'a>,
}

/// What is in an attachment: at hand, or that of an earlier letter, by its id and size, read when its turn comes.
pub enum Bytes<'a> {
    Here(&'a [u8]),
    Kept(&'a str, u64),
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

/// What stands beside the text of an earlier post: its topic, then the rest but for where it was posted, which is asked with it,
/// and the keys of posts before it. As it was sent, if this version understands less of it or it says something twice.
fn beside(raw: &str) -> String {
    let Ok(m) = Meta::parse(raw) else { return format!("\n{raw}") };
    if m.is_empty() { return String::new() }
    let (mut inside, mut escaped) = (false, false);
    let signs = raw.chars().filter(|c| {
        let blank = !inside && c.is_ascii_whitespace();
        if *c == '"' && !escaped { inside = !inside; }
        escaped = inside && *c == '\\' && !escaped;
        !blank
    }).count();
    let known = serde_json::to_string(&m).unwrap_or_default();
    let whole = signs == known.chars().count() && serde_json::from_str::<Value>(raw).ok() == serde_json::from_str(&known).ok();
    let mut out = topic(m.event.as_ref());
    if !whole { return format!("{out}\n{raw}") }
    if !m.grant.is_empty() { out += &format!("\n[the keys of {} earlier posts]", m.grant.len()); }
    let rest = Meta { current: None, grant: vec![], ..m };
    if !rest.is_empty() { out += &format!("\n{}", serde_json::to_string(&rest).unwrap_or_default()); }
    out
}

/// What somebody reads whose guard couldn't be shown N earlier posts; empty for none.
pub fn unseen(n: usize) -> String {
    match n {
        0 => String::new(),
        1 => "; 1 earlier post was not passed on, because your guard can't be shown all of it".into(),
        n => format!("; {n} earlier posts were not passed on, because your guard can't be shown all of them"),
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
    /// The guards that hold for NAME: its own, then those of the names it is under. One that can't be read or used is an
    /// error: it is there.
    fn guards(&self, name: &str) -> Vec<Result<Guard, String>> {
        let name = norm(name);
        // Names of any other kind have no file (the client's `safe_name`).
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) { return vec![] }
        let over = name.rmatch_indices('.').map(|(i, _)| &name[..i]).filter(|n| !n.is_empty());
        self.guards_of(&name).into_iter()
            .chain(over.flat_map(|n| self.guards_of(n)).filter(|g| g.as_ref().map_or(true, |g| g.sessions))).collect()
    }

    /// Those that NAME itself has set.
    fn guards_of(&self, name: &str) -> Vec<Result<Guard, String>> {
        let file = format!("{name}.json");
        self.opts.identities_dir.iter().filter_map(|d| {
            let folder = d.parent().unwrap_or(Path::new("")).join("guard");
            let path = folder.join(&file);
            let text = match crate::config::read_private(&path) {
                Err(e) if e.root_cause().downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == ErrorKind::NotFound) => return None,
                Err(e) => return Some(Err(format!("{e:#}"))),
                Ok(t) => t,
            };
            // Whoever can write its folder can put another one there.
            if let Err(e) = crate::private_fs::check_dir(&folder) { return Some(Err(format!("{e:#}"))) }
            Some(serde_json::from_str::<Guard>(&text).map(|g| Guard { of: name.to_string(), ..g }).map_err(|e| format!("{} can't be read: {e}", path.display()))
                .and_then(|g| if g.command.is_empty() { Err(format!("{} names no command", path.display())) } else { Ok(g) }))
        }).collect()
    }

    /// Whether NAME has set one, usable or not.
    pub fn guarded(&self, name: &str) -> bool {
        !self.guards(name).is_empty()
    }

    /// GET /api/guard: what holds for the caller, as this node sees it; `command` is what it has set itself.
    pub fn guard_view(&self, who: &Caller) -> Value {
        let all = self.guards(&who.name);
        let all_of: Vec<&Guard> = all.iter().flatten().collect();
        let own = all_of.iter().find(|g| g.of == norm(&who.name)).map(|g| &g.command);
        let list: Vec<Value> = all_of.iter().map(|g| json!({ "of": g.of, "command": g.command, "sessions": g.sessions })).collect();
        json!({ "set": !all.is_empty(), "command": own, "guards": list, "problem": all.iter().find_map(|g| g.as_ref().err()) })
    }

    /// `may_leave_to` where the letter's names say all about who reads it.
    pub fn may_leave(&self, who: &Caller, letter: Value, files: &[Attached]) -> Result<Option<Leave>, ApiError> {
        self.may_leave_to(who, letter, files, &[])
    }

    /// Asks WHO's guard about LETTER, to which its name is added, and FILES; it will be sealed to KEYS. What it gives goes to
    /// `gone` once the letter is out, or is None if there is no guard; an error is the refusal. Never called with a lock held:
    /// the command takes its time.
    pub fn may_leave_to(&self, who: &Caller, mut letter: Value, files: &[Attached], keys: &[PublicKey]) -> Result<Option<Leave>, ApiError> {
        let guards = self.guards(&who.name);
        if guards.is_empty() { return Ok(None) }
        // Before any yes of before: with one that can't be asked nothing goes out.
        let guards = guards.into_iter().collect::<Result<Vec<_>, _>>().map_err(broken)?;
        letter["from"] = json!(who.name);
        let about = |f: &Attached| json!({ "name": f.name, "type": f.kind, "size": match f.bytes { Bytes::Here(b) => b.len() as u64, Bytes::Kept(_, size) => size } });
        letter["files"] = letter["files"].as_array().cloned().unwrap_or_default().into_iter().chain(files.iter().map(about)).collect();
        let mark = {
            let mut h = blake3::Hasher::new();
            // A reaction that is tried again is made anew, with another time.
            let mut same = letter.clone();
            if same["kind"] == "reaction" { if let Some(r) = same.get_mut("receipt").and_then(Value::as_object_mut) { r.remove("at"); } }
            // It says nothing of who reads, and a guest's computer could have each letter asked about anew.
            crate::called::take(&mut same);
            h.update(who.key.as_bytes()).update(same.to_string().as_bytes());
            for f in files {
                match f.bytes { Bytes::Here(b) => h.update(blake3::hash(b).as_bytes()), Bytes::Kept(id, _) => h.update(json!(id).to_string().as_bytes()) };
            }
            let mut keys: Vec<String> = keys.iter().map(fmt_key).collect();
            keys.sort();
            h.update(json!(keys).to_string().as_bytes());
            for g in &guards { h.update(json!([g.of, g.command, g.env, g.cwd]).to_string().as_bytes()); }
            h.finalize()
        };
        let now = Instant::now();
        {
            let mut passed = self.guard_asked.passed.lock().unwrap();
            passed.retain(|_, until| *until > now);
            if passed.contains_key(&mark) { return Ok(Some(Leave { mark, fresh: false })) }
        }
        let _turn = self.guard_asked.turn(guards.iter().map(|g| g.of.clone()).collect())?;
        let folder = self.show_files(who, &mut letter, files).map_err(|e| broken(format!("the attachments couldn't be shown to it: {e:#}")))?;
        let input = letter.to_string();
        for g in &guards { g.ask(input.as_bytes())?; }
        drop(folder);
        self.guard_asked.passed.lock().unwrap().insert(mark, Instant::now() + HOLDS);
        Ok(Some(Leave { mark, fresh: true }))
    }

    /// It is out: the same letter once more is a new one.
    pub fn gone(&self, leaves: impl IntoIterator<Item = Leave>) {
        for l in leaves { self.guard_asked.passed.lock().unwrap().remove(&l.mark); }
    }

    /// Writes FILES where only this user can read them, and their paths into LETTER.
    fn show_files(&self, who: &Caller, letter: &mut Value, files: &[Attached]) -> anyhow::Result<Option<Folder>> {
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
            match f.bytes {
                Bytes::Here(b) => crate::private_fs::write(&path, b)?,
                Bytes::Kept(id, _) => crate::private_fs::write(&path, &self.download(id, who).map_err(|e| anyhow::anyhow!("{}: {}", f.name, e.message))?.1)?,
            }
            letter["files"][first + i]["path"] = json!(path);
        }
        Ok(Some(folder))
    }

    fn guard_files(&self) -> PathBuf {
        let own = || std::env::temp_dir().join(format!("currents-guard-{}", &blake3::hash(fmt_key(&self.seed.public()).as_bytes()).to_hex()[..16]));
        self.opts.data_dir.as_ref().map_or_else(own, |d| d.join("guard-files"))
    }

    /// Deletes attachments that a node which stopped in the middle of a check left behind.
    pub fn sweep_guard_files(&self) {
        for e in std::fs::read_dir(self.guard_files()).into_iter().flatten().flatten() {
            let old = e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|t| t > LEFT));
            if old { drop(Folder(e.path())); }
        }
    }

    /// Whether WHO's guard can be shown the post ENV: its text is on this computer, and each of its attachments opens.
    pub fn showable(&self, who: &Caller, env: &str) -> Result<bool, ApiError> {
        let Some(row) = self.store.row_of(env)?.filter(|r| r.text.is_some()) else { return Ok(false) };
        for f in serde_json::from_str::<Vec<Value>>(&row.files)? {
            if self.download(f["id"].as_str().unwrap_or(""), who).is_err() { return Ok(false) }
        }
        Ok(true)
    }

    /// Asks about the earlier posts whose keys ITEMS holds, before TO gets them in something that is sealed to KEYS: their texts, one after the other, each with
    /// what stands beside it, and their attachments; in parts, and with a no to one of them nothing goes. One that can't be shown
    /// doesn't go.
    pub fn history_may_go(&self, who: &Caller, current: &str, to: &[String], keys: &[PublicKey], items: &[GrantItem]) -> Result<Vec<Leave>, ApiError> {
        if items.is_empty() || !self.guarded(&who.name) { return Ok(vec![]) }
        let (readers, also) = self.called_who_gets(&who.name, current, to, keys)?;
        let ask = |texts: &[String], files: &[Value]| {
            let files: Vec<Attached> = files.iter().map(|f| Attached { name: f["name"].as_str().unwrap_or(""), kind: f["type"].as_str().unwrap_or(""),
                bytes: Bytes::Kept(f["id"].as_str().unwrap_or(""), f["size"].as_u64().unwrap_or(0)) }).collect();
            let mut letter = json!({ "kind": "history", "to": to.join(","), "current": current, "readers": readers, "everybody": false, "text": texts.join("\n") });
            crate::called::put(&mut letter, &also);
            self.may_leave(who, letter, &files)
        };
        let size = |files: &[Value]| files.iter().fold(0u64, |n, f| n.saturating_add(f["size"].as_u64().unwrap_or(0)));
        let (mut leaves, mut texts, mut files) = (Vec::new(), Vec::new(), Vec::new());
        for i in items {
            let row = self.store.row_of(&i.env)?.filter(|_| self.showable(who, &i.env).unwrap_or(false)).ok_or_else(|| no(409, format!(
                "your guard can't be shown the earlier post {}: it or an attachment of it is not on this computer, or doesn't open", currents_core::short_id(&i.env))))?;
            let its = serde_json::from_str::<Vec<Value>>(&row.files)?;
            let full = texts.len() + files.len() + 1 + its.len() > PART || size(&files).saturating_add(size(&its)) > PART_BYTES;
            if full && !texts.is_empty() {
                leaves.extend(ask(&texts, &files)?);
                texts.clear();
                files.clear();
            }
            texts.push(format!("{}: {}{}", row.sender, row.text.as_deref().unwrap_or_default(), beside(row.meta.as_deref().unwrap_or_default())));
            files.extend(its);
        }
        leaves.extend(ask(&texts, &files)?);
        // The first yes was given before the last question: they hold together.
        let until = Instant::now() + HOLDS;
        for l in &leaves { self.guard_asked.passed.lock().unwrap().insert(l.mark, until); }
        Ok(leaves)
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
    crate::node::cut(one_line(line).trim(), REASON)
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
        let ask = |script: &str| Guard { of: "moss".into(), sessions: true, command: ["/bin/sh", "-c", script].map(String::from).to_vec(), env: BTreeMap::new(), cwd: Some(dir.clone()) }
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
        let send = |name: &str, bytes: &[u8]| {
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

    /// What stands beside the text of an earlier post goes to a new member as well, and so do its attachments.
    #[test]
    fn a_guard_sees_all_of_the_earlier_posts() {
        let (mac, [_, eve, finn], dir) = with_folder();
        let look = r#"printf '%s\n' "$L" >> asked; for p in $(printf %s "$L" | grep -o '"path":"[^"]*"' | cut -d'"' -f4); do cat "$p" >> asked; done; if grep -q pearl asked; then echo "no pearls"; exit 3; fi"#;
        let add = |reef: &str| {
            let _ = std::fs::remove_file(dir.join("asked"));
            set(&dir, "h.eve", look);
            let said = why(mac.current_add(&eve, reef, &["h.finn".into()]));
            std::fs::remove_file(dir.join("guard/h.eve.json")).unwrap();
            assert_eq!(said == "it went out", mac.current_state(reef).unwrap().unwrap().is_member("h.finn"), "{said}");
            said
        };
        let file = |bytes: &[u8]| mac.upload(&eve, "list.txt", "text/plain", bytes).unwrap()["id"].clone();
        for (i, (more, goes)) in [
            (json!({ "meta": { "mentions": ["pearl"] } }), false),
            (json!({ "meta": { "ext": { "note": ["pearl"] } } }), false),
            (json!({ "files": [file(b"one shell"), file(b"one pearl")] }), false),
            (json!({ "meta": { "ext": { "note": ["shell"] } }, "files": [file(b"two shells")] }), true),
        ].into_iter().enumerate() {
            let (reef, _) = mac.new_current(&eve, &format!("reef{i}"), &["dana".into()], "", false).unwrap();
            let mut body = json!({ "to": currents_core::current::current_to(&reef), "thread": reef, "text": "a shell", "mode": "private" });
            let mut meta = more["meta"].as_object().cloned().unwrap_or_default();
            meta.insert("room".into(), json!(reef));
            body["meta"] = json!(json!(meta).to_string());
            if more["files"].is_array() { body["files"] = more["files"].clone(); }
            mac.post(&eve, &body).map_err(|e| e.message).unwrap();
            assert_eq!(add(&reef), if goes { "it went out" } else { "not sent: your guard says no: no pearls" }, "{more}");
        }
        assert_eq!(std::fs::read_dir(dir.join("data/guard-files")).unwrap().count(), 0);
        // One whose attachment is not here can't be shown: it is kept from the new one, who gets the rest.
        let (reef, _) = mac.new_current(&eve, "cove", &["dana".into()], "", false).unwrap();
        let f = file(b"three shells");
        let post = |text: &str, files: Value| {
            let row = mac.post(&eve, &json!({ "to": currents_core::current::current_to(&reef), "thread": reef, "text": text, "mode": "private",
                                              "meta": json!({ "room": reef }).to_string(), "files": files })).map_err(|e| e.message).unwrap().row.clone();
            (row.env_id.clone(), serde_json::from_str::<Vec<Value>>(&row.files).unwrap())
        };
        let ((gone, files), (there, _)) = (post("a far shell", json!([f])), post("a near shell", json!([])));
        // The letter has it under an id of its own.
        assert_eq!(mac.store.conn().execute("DELETE FROM blobs WHERE id = ?", [files[0]["id"].as_str().unwrap()]).unwrap(), 1);
        std::fs::remove_file(dir.join("asked")).unwrap(); // it has what was in the attachments, too
        set(&dir, "h.eve", PEARL);
        let note = mac.current_add(&eve, &reef, &["h.finn".into()]).map_err(|e| e.message).unwrap();
        assert!(note.contains("1 earlier post was not passed on"), "{note}");
        let reads: Vec<String> = mac.store.query(&crate::store::Query { latest: Some(50), ..Default::default() }, &finn, 50).unwrap().0.iter()
            .map(|r| r.env_id.clone()).collect();
        assert!(reads.contains(&there) && !reads.contains(&gone), "{reads:?}");
        let texts: Vec<String> = asked(&dir).iter().map(|v| v["text"].to_string()).collect();
        assert!(texts.iter().any(|t| t.contains("a near shell")) && !texts.iter().any(|t| t.contains("a far shell")), "{texts:?}");
        let item = GrantItem { env: gone, ck: currents_core::b64u(&[7u8; 32]) };
        assert_eq!(mac.history_may_go(&eve, &reef, &["h.finn".into()], &[], &[item]).err().map(|e| e.status), Some(409));
    }

    /// Made by the tool of MCPL, which calls this itself, as by the client: the name of such a current is all that goes out.
    #[test]
    fn a_guard_sees_the_name_of_a_current_for_finding_people() {
        let (mac, [_, eve, _], dir) = with_folder();
        set(&dir, "h.eve", PEARL);
        assert_eq!(why(crate::people::new_only(&mac, &eve, "pearl", &["dana".into()])), "not sent: your guard says no: no pearls");
        assert!(crate::people::only_list(&mac, "h.eve/pearl").unwrap().is_none());
        crate::people::new_only(&mac, &eve, "shells", &["dana".into()]).map_err(|e| e.message).unwrap();
        let v = asked(&dir).pop().unwrap();
        assert_eq!((&v["kind"], &v["current"], &v["readers"]), (&json!("event"), &json!("h.eve/shells"), &json!(["dana"])));
    }

    /// All that lets anything out of this computer. Whoever adds a route, a tool or a place that writes to another node says
    /// here how the guard sees what an agent puts into it.
    #[test]
    fn every_way_out_is_known() {
        let code = |s: &'static str| s.split("\n#[cfg(test)]\nmod tests").next().unwrap();
        // The words of an agent go out by these, and the guard is asked.
        let asked = [
            ("/api/messages", "every letter and post: Node::post"),
            ("/api/reactions", "Node::react, by Node::post"),
            ("/api/current-ops", "posts, the earlier posts for a new member, and a current for finding people"),
            ("/api/room-ops", "the same"),
            ("/api/people", "people::act: a card and an ask"),
            ("/api/live/open", "its letter to the other agent; a program's own is refused"),
            ("/api/live/join", "the name of what is joined; a program's own is refused"),
            ("/api/live/write", "each text"),
            ("/api/live/mcpl", "the name of what is joined, and each call"),
            ("/mcpl", "its tools (below) and its channels: Node::post"),
            ("/ui/api/x", "the page: the calls of this list"),
        ];
        // These need a signature with an agent's or the owner's own key, and have no words but a name.
        let signed = [
            ("/api/agents", "a name and a key, signed with that key"),
            ("/api/revocations", "the same"),
            ("/api/kel", "events signed with an agent's keys"),
            ("/api/kel/vouches", "signed by the owner"),
            ("/api/invites", "signed by the owner"),
            ("/api/invites/open", "signed by the owner"),
            ("/api/invites/widen", "signed by the owner"),
            ("/api/invites/revoke", "signed by the owner"),
            ("/api/names/remove", "signed by the owner"),
            ("/api/names/keep", "signed by the owner"),
            ("/api/accepts", "signed by the owner"),
            ("/api/joins", "signed by the owner"),
            ("/api/stop", "signed by the owner; the node ends"),
            ("/api/exchange", "letters that are sealed already, in a file for the owner"),
        ];
        // Nothing an agent says here goes to another computer; at most a yes or no of its own does (ui-consent, receipts, live/close).
        let stay = [
            "/", "/api/again", "/api/check", "/api/current", "/api/current-read", "/api/currents", "/api/files", "/api/files/{id}", "/api/files/{id}/name",
            "/api/guard", "/api/invites/joined", "/api/live", "/api/live/close", "/api/live/read", "/api/me",
            "/api/messages/{id}", "/api/names", "/api/node", "/api/one-computer", "/api/questions", "/api/readers", "/api/receipts", "/api/room",
            "/api/room-read", "/api/rooms", "/api/rules", "/api/search", "/api/storage", "/api/stream", "/api/sync", "/api/ui-consent",
            "/api/ui-sessions", "/api/wake", "/api/welcome", "/ui",
        ];
        let mut known: Vec<&str> = asked.iter().chain(&signed).map(|(r, _)| *r).chain(stay).collect();
        let mut routes: Vec<&str> = code(include_str!("api.rs")).split(".route(").skip(1).map(|r| r.split('"').nth(1).unwrap()).collect();
        for l in [&mut known, &mut routes] { l.sort(); l.dedup(); }
        assert_eq!(routes, known);

        // The tools of MCPL and `currents mcp`: these ask, by the same functions, and the others say nothing to anybody.
        let ask = ["send", "current_send", "room_send", "current_new", "room_new", "current_accept", "current_leave", "react", "resend", "people", "live_open", "live_join", "live_write"];
        let quiet = [
            "inbox", "thread", "threads", "who", "search", "sent", "check", "waiting", "get", "currents", "ui_consent", "receipts", "readers",
            "mute", "block", "wake_from", "wake_in", "live", "live_read", "live_wake", "live_close",
        ];
        let tools: Vec<Value> = crate::mcpl::tools("moss");
        for t in &tools {
            let name = t["name"].as_str().unwrap();
            assert!(ask.contains(&name) != quiet.contains(&name), "{name}");
        }

        // The page of `currents ui`, whose calls come through /ui/api/x: a post, and a current.
        let page = ["/ui/api/messages", "/ui/api/currents/new", "/ui/api/rooms/new"];
        let mut page: Vec<&str> = page.into_iter().chain(["/ui/api/ping", "/ui/api/me", "/ui/api/currents", "/ui/api/rooms", "/ui/api/files", "/ui/api/files/{id}", "/ui/api/read", "/ui/api/search"]).collect();
        let ui = include_str!("ui.rs").split("mod tests {").next().unwrap();
        let mut routes: Vec<&str> = ui.split(".route(").skip(1).map(|r| r.split('"').nth(1).unwrap()).collect();
        for l in [&mut page, &mut routes] { l.sort(); l.dedup(); }
        assert_eq!(routes, page);

        // Every place in the node's code that may write to another computer, or to a file or program here. live.rs: the ask and the
        // answers when somebody joins, and what a held end puts in (`checked_write`) or a program does (`no_raw_live`). net.rs: ids,
        // days and keys to ask by, sealed letters, the calls of people.rs (its `What`: a card and an ask have words), the reply to
        // an invite, gossip of sealed letters and certificates, and empty datagrams (`gone`). relay_tls.rs: a look at a relay's certificate, with a key made for that
        // alone. port.rs: this node's own address on this computer, to see whether anybody listens there (one of the two writes nothing).
        // ways.rs: what iroh asks of this network's web proxy, the same with a relay's name written as lists of hosts have it.
        // client.rs: currents.exe on Windows starts the client, with what was typed. The others write here (invite.rs: the trust file, and how its lock is opened; store.rs: a file of ones that shows
        // whether there is room).
        let known = [
            ("client.rs", "Command::new(", 1),
            ("config.rs", ".write(", 1),
            ("config.rs", "write_all(", 1),
            ("invite.rs", ".write(", 2),
            ("invite.rs", "write_all(", 1),
            ("leaving.rs", "Command::new(", 1),
            ("leaving.rs", "write_all(", 1),
            ("live.rs", ".connect(", 1),
            ("live.rs", ".write(", 1),
            ("live.rs", "open_bi()", 1),
            ("live.rs", "write_all(", 3),
            ("live.rs", "write_head(&mut", 8),
            ("live/held.rs", ".write(", 1),
            ("live/tools.rs", ".write(", 1),
            ("main.rs", "TcpStream::connect", 1),
            ("net.rs", ".broadcast(", 1),
            ("net.rs", ".connect(", 5),
            ("net.rs", ".write(", 1),
            ("net.rs", "open_bi()", 3),
            ("net.rs", "send_datagram", 1),
            ("net.rs", "write_all(", 5),
            ("port.rs", "Command::new(", 3),
            ("port.rs", "TcpStream::connect", 2),
            ("port.rs", "write_all(", 1),
            ("private_fs.rs", ".write(", 1),
            ("private_fs.rs", "write_all(", 1),
            ("relay_tls.rs", ".connect(", 1),
            ("restart.rs", "Command::new(", 1),
            ("store.rs", ".write(", 3),
            ("store.rs", "Command::new(", 1),
            ("store.rs", "write_all(", 1),
            ("ways.rs", "TcpStream::connect", 1),
            ("ways.rs", "write_all(", 2),
        ];
        let (src, mut found, mut folders) = (Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), Vec::new(), vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("src")]);
        let what: std::collections::BTreeSet<&str> = known.iter().map(|k| k.1).chain([".write_chunk", "open_uni()"]).collect();
        while let Some(d) = folders.pop() {
            for p in std::fs::read_dir(d).unwrap().map(|e| e.unwrap().path()) {
                if p.is_dir() { folders.push(p); continue }
                if p.extension().is_none_or(|e| e != "rs") { continue }
                let text = std::fs::read_to_string(&p).unwrap();
                let code = text.split("mod tests {").next().unwrap();
                let name = p.strip_prefix(&src).unwrap().to_str().unwrap().to_string();
                for w in &what {
                    let n = code.matches(w).count() - if *w == ".write(" { code.matches(".write()").count() } else { 0 }; // those are locks
                    if n > 0 { found.push((name.clone(), *w, n)); }
                }
            }
        }
        found.sort();
        assert_eq!(found, known.map(|(f, w, n)| (f.to_string(), w, n)));
    }

    /// A yes that still holds for a letter doesn't let it out once there is a further guard that can't be asked.
    #[test]
    fn a_broken_guard_stands_before_a_yes_of_before() {
        let (mac, _, dir) = with_folder();
        let [tests] = callers(&mac, ["h.eve.tests"]);
        set(&dir, "h.eve", "exit 0");
        let ask = || mac.may_leave(&tests, json!({ "kind": "letter", "text": "a shell" }), &[]);
        assert!(ask().unwrap().unwrap().fresh && !ask().unwrap().unwrap().fresh);
        crate::private_fs::write(&dir.join("guard/h.eve.tests.json"), b"{ half").unwrap();
        assert!(why(ask()).contains("couldn't be asked"), "{}", why(ask()));
    }

    /// Many sessions under one name share its guard's room, and all guards together leave the node threads to work with.
    #[test]
    fn sessions_do_not_multiply_the_room_of_a_guard() {
        let asked = Asked::default();
        let of = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let mut held: Vec<_> = (0..AT_ONCE).map(|i| asked.turn(of(&["moss", &format!("moss.s{i}")])).ok().unwrap()).collect();
        assert_eq!(asked.turn(of(&["moss.s99", "moss"])).err().map(|e| e.status), Some(429));
        assert!(!asked.now.lock().unwrap().contains_key("moss.s99"), "none is counted if one has no room");
        held.extend((0..ALL_AT_ONCE - 2 * AT_ONCE).map(|i| asked.turn(of(&[&format!("fern{i}")])).ok().unwrap()));
        assert_eq!(asked.turn(of(&["bun"])).err().map(|e| e.status), Some(429));
        held.pop();
        assert!(asked.turn(of(&["bun"])).is_ok());
        drop(held);
        assert!(asked.now.lock().unwrap().is_empty());
    }

    /// A member's node can name an attachment that never opens. That post stays behind, and somebody can be added all the same.
    #[test]
    fn an_attachment_that_does_not_open_keeps_nobody_out() {
        let (mac, [_, eve, _], dir) = with_folder();
        let (reef, _) = mac.new_current(&eve, "reef", &["dana".into()], "", false).unwrap();
        let f = mac.upload(&eve, "list.txt", "text/plain", b"one shell").unwrap()["id"].clone();
        let env = mac.current_send(&eve, &reef, json!({ "text": "a far shell", "files": [f] }), None).unwrap().row.env_id.clone();
        assert_eq!(mac.store.conn().execute("UPDATE messages SET files = json_set(files, '$[0].size', 10) WHERE env_id = ?", [&env]).unwrap(), 1);
        set(&dir, "h.eve", PEARL);
        let note = mac.current_add(&eve, &reef, &["h.finn".into()]).map_err(|e| e.message).unwrap();
        assert!(note.contains("1 earlier post was not passed on") && mac.current_state(&reef).unwrap().unwrap().is_member("h.finn"), "{note}");
        assert!(!asked(&dir).iter().any(|v| v["text"].as_str().unwrap().contains("a far shell")));
    }

    /// The same for somebody who is let in later: the posts that can be shown go, and it is done.
    #[test]
    fn who_is_let_in_later_gets_what_a_guard_can_be_shown() {
        let (mac, [_, eve, _], dir) = with_folder();
        let (reef, _) = mac.new_current(&eve, "reef", &["dana".into(), "h.finn".into()], "", false).unwrap();
        let f = mac.upload(&eve, "list.txt", "text/plain", b"one shell").unwrap()["id"].clone();
        let env = mac.current_send(&eve, &reef, json!({ "text": "a far shell", "files": [f] }), None).unwrap().row.env_id.clone();
        mac.current_send(&eve, &reef, json!({ "text": "a near shell" }), None).unwrap();
        assert_eq!(mac.store.conn().execute("UPDATE messages SET files = json_set(files, '$[0].size', 10) WHERE env_id = ?", [&env]).unwrap(), 1);
        set(&dir, "h.eve", PEARL);
        let finn = mac.agents().into_iter().find(|a| a.name == "h.finn").unwrap();
        assert_eq!(mac.pass_on_own(&reef, &finn).map_err(|e| e.message).unwrap(), (true, 1));
        let texts: String = asked(&dir).iter().map(|v| v["text"].to_string()).collect();
        assert!(texts.contains("a near shell") && !texts.contains("a far shell"), "{texts}");
        assert_eq!(mac.pass_on_own(&reef, &finn).map_err(|e| e.message).unwrap(), (false, 0), "once");
    }

    /// A guard gets a long history in parts, none of them larger than it can read in its time, and all of it.
    #[test]
    fn a_long_history_is_shown_in_parts() {
        let (mac, [_, eve, _], dir) = with_folder();
        let (reef, _) = mac.new_current(&eve, "reef", &["dana".into()], "", false).unwrap();
        let files: Vec<Value> = (0..5).map(|k| mac.upload(&eve, &format!("{k}.txt"), "text/plain", b"a shell").unwrap()["id"].clone()).collect();
        for i in 0..9 {
            mac.current_send(&eve, &reef, json!({ "text": format!("shells {i}"), "files": files }), None).unwrap();
        }
        set(&dir, "h.eve", r#"printf '%s\n' "$L" >> asked; for p in $(printf %s "$L" | grep -o '"path":"[^"]*"' | cut -d'"' -f4); do cat "$p" > /dev/null || exit 1; done"#);
        let note = mac.current_add(&eve, &reef, &["h.finn".into()]).map_err(|e| e.message).unwrap();
        assert!(!note.contains("not passed on"), "{note}");
        let parts: Vec<Value> = asked(&dir).into_iter().filter(|v| v["kind"] == "history").collect();
        let files = |v: &Value| v["files"].as_array().unwrap().len();
        let sizes: Vec<_> = parts.iter().map(|v| (v["text"].as_str().unwrap().matches("shells ").count(), files(v))).collect();
        assert!(sizes.len() > 1 && sizes.iter().all(|(posts, files)| posts + files <= PART), "{sizes:?}");
        assert_eq!(sizes.iter().fold((0, 0), |n, s| (n.0 + s.0, n.1 + s.1)), (9, 45), "{sizes:?}");
        let all: String = parts.iter().map(|v| v["text"].as_str().unwrap()).collect::<Vec<_>>().join("\n");
        assert!((0..9).all(|i| all.contains(&format!("shells {i}"))), "{all}");
    }

    /// A letter takes its place with the guard, not with the session it is from.
    #[test]
    fn a_letter_of_a_session_waits_for_room_with_its_guard() {
        let (mac, _, dir) = with_folder();
        let [tests] = callers(&mac, ["h.eve.tests"]);
        set(&dir, "h.eve", "exit 0");
        let ask = || mac.may_leave(&tests, json!({ "kind": "letter", "text": "a shell" }), &[]);
        let held: Vec<_> = (0..AT_ONCE).map(|_| mac.guard_asked.turn(vec!["h.eve".into()]).ok().unwrap()).collect();
        assert_eq!(ask().err().map(|e| e.status), Some(429));
        drop(held);
        assert!(ask().is_ok());
    }

    /// Another member's program may have said more beside a post than this version knows. That goes to a new member as well.
    #[test]
    fn what_is_not_understood_beside_an_earlier_post_is_shown_as_it_is() {
        for raw in [r#"{"room":"moss/reef","event":{"op":"topic","topic":"shells","more":"pearl"}}"#, r#"{"ext":{"a":"pearl","a":"shell"}}"#,
                    r#"{"room":"moss/reef","grant":[{"env":"x","ck":"y","more":"pearl"}]}"#, r#"{"later":"pearl"}"#, "a pearl"] {
            assert!(beside(raw).contains("pearl"), "{raw}: {}", beside(raw));
        }
        assert_eq!(beside(""), "");
        assert_eq!(beside(r#" { "room": "moss/reef" }  "#), "");
        let keys = json!({ "grant": [{ "env": "a".repeat(64), "ck": currents_core::b64u(&[7u8; 32]) }], "room": "moss/reef" }).to_string();
        assert_eq!(beside(&keys), "\n[the keys of 1 earlier posts]");
        assert_eq!(beside(r#"{"room":"moss/reef","ext":{"a":"b \" \\"}}"#), r#"
{"ext":{"a":"b \" \\"}}"#);
    }

    /// The command isn't through before all the others are. Meanwhile they write, their names are looked after, and letters come in.
    #[test]
    fn a_slow_guard_holds_up_nobody_else() {
        let (mac, [dana, eve, finn], dir) = with_folder();
        set(&dir, "h.eve", "touch begun; while [ ! -e go ]; do sleep 0.05; done");
        std::thread::scope(|s| {
            let slow = s.spawn(|| why(mac.send(&eve, &json!({ "to": "dana", "text": "a shell" }))));
            while !dir.join("begun").exists() { std::thread::sleep(Duration::from_millis(10)); }
            let others: Vec<_> = (0..10).map(|i| {
                let (mac, dana) = (&mac, &dana);
                s.spawn(move || why(mac.send(dana, &json!({ "to": "h.finn", "text": format!("lantern {i}") }))))
            }).collect();
            assert!(others.into_iter().all(|o| o.join().unwrap() == "it went out"));
            mac.refresh();
            mac.certify_identities();
            let (reef, _) = mac.new_current(&dana, "reef", &["h.eve".into()], "", false).unwrap();
            mac.current_add(&dana, &reef, &["h.finn".into()]).unwrap();
            mac.current_send(&finn, &reef, json!({ "text": "hello" }), None).unwrap();
            assert!(!slow.is_finished(), "they waited for the guard");
            std::fs::write(dir.join("go"), "").unwrap();
            assert_eq!(slow.join().unwrap(), "it went out");
        });
    }

    /// GO writes as h.eve in the current of dana, h.eve and h.finn or in the one with bun missing; while its guard looks at it,
    /// MEANWHILE happens. Gives what came of it and what the guard was asked.
    fn meanwhile(members: &[&str], script: &str, change: impl Fn(&Node, &[Caller; 3], &str)) -> (Node, [Caller; 3], String, Vec<Value>) {
        let (mac, who, dir) = with_folder();
        let (reef, _) = mac.new_current(&who[0], "reef", &members.iter().map(|m| m.to_string()).collect::<Vec<_>>(), "", false).unwrap();
        set(&dir, "h.eve", &format!(r#"printf '%s\n' "$L" >> asked; {script}; while [ ! -e go ]; do sleep 0.05; done"#));
        let out = std::thread::scope(|s| {
            let slow = s.spawn(|| why(mac.current_send(&who[1], &reef, json!({ "text": "a shell" }), None)));
            while !dir.join("asked").exists() { std::thread::sleep(Duration::from_millis(10)); }
            change(&mac, &who, &reef);
            std::fs::write(dir.join("go"), "").unwrap();
            slow.join().unwrap()
        });
        let asked = std::fs::read_to_string(dir.join("asked")).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        (mac, who, out, asked)
    }

    fn has_it(mac: &Node, who: &Caller) -> bool {
        let q = crate::store::Query { latest: Some(50), ..Default::default() };
        mac.store.query(&q, who, 50).unwrap().0.iter().any(|r| r.text.as_deref() == Some("a shell"))
    }

    #[test]
    fn whoever_comes_or_goes_while_the_guard_looks_is_asked_about() {
        let add = |mac: &Node, who: &[Caller; 3], reef: &str| { mac.current_add(&who[0], reef, &["h.finn".into()]).unwrap(); };
        let (mac, who, out, asked) = meanwhile(&["h.eve"], ":", add);
        assert_eq!(out, "it went out");
        assert_eq!(asked.iter().map(|v| &v["readers"]).collect::<Vec<_>>(), [&json!(["dana"]), &json!(["dana", "h.finn"])]);
        assert!(has_it(&mac, &who[2]));
        // The one who came is one it says no to: then it doesn't go out to anybody.
        let (mac, who, out, asked) = meanwhile(&["h.eve"], r#"case "$L" in *'"readers":["dana","h.finn"]'*) echo "not for finn"; exit 1;; esac"#, add);
        assert_eq!((out.as_str(), asked.len()), ("not sent: your guard says no: not for finn", 2));
        assert!(!has_it(&mac, &who[0]) && !has_it(&mac, &who[2]));
        // Who was put out meanwhile doesn't get it.
        let (mac, who, out, asked) = meanwhile(&["h.eve", "h.finn"], ":", |mac, who, reef| {
            mac.current_op(&who[0], &json!({ "op": "remove", "current": reef, "members": ["h.finn"] })).unwrap();
        });
        assert_eq!((out.as_str(), asked.len()), ("it went out", 2));
        assert!(has_it(&mac, &who[0]) && !has_it(&mac, &who[2]));
    }

    /// moss.tests is a session of moss.
    #[test]
    fn a_guard_holds_for_the_names_under_its_own() {
        let (mac, [_, _, _], dir) = with_folder();
        let [tests] = callers(&mac, ["h.eve.tests"]);
        let [other] = callers(&mac, ["h.evelyn"]);
        set(&dir, "h.eve", PEARL);
        let pearl = |who: &Caller, n: u32| why(mac.send(who, &json!({ "to": "dana", "text": format!("pearl {n}") })));
        assert_eq!(pearl(&tests, 1), "not sent: your guard says no: no pearls");
        assert_eq!(pearl(&other, 1), "it went out");
        // Its own is asked too, and doesn't put the other one off.
        set(&dir, "h.eve.tests", "exit 0");
        assert_eq!(pearl(&tests, 2), "not sent: your guard says no: no pearls");
        let v = mac.guard_view(&tests);
        assert_eq!(v["guards"].as_array().unwrap().iter().map(|g| &g["of"]).collect::<Vec<_>>(), ["h.eve.tests", "h.eve"]);
        // Said to be for the one name only.
        let path = dir.join("guard/h.eve.json");
        let mut only: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        only["sessions"] = json!(false);
        std::fs::write(&path, only.to_string()).unwrap();
        assert_eq!(pearl(&tests, 3), "it went out");
        // One that can't be read may be for them as well.
        std::fs::write(&path, "{ half").unwrap();
        assert!(pearl(&tests, 4).contains("can't be read"));
        std::fs::remove_file(&path).unwrap();
        std::fs::set_permissions(dir.join("guard"), std::os::unix::fs::PermissionsExt::from_mode(0o777)).unwrap();
        assert!(pearl(&tests, 5).contains("must be private"), "whoever can write the folder can put another one there");
    }

    fn asked(dir: &Path) -> Vec<Value> {
        std::fs::read_to_string(dir.join("asked")).unwrap_or_default().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    /// Its words are what the guard reads as the text, not the line that says when it was made.
    #[test]
    fn a_guard_reads_the_words_of_a_reaction() {
        let (mac, [dana, eve, _], dir) = with_folder();
        let env = mac.send(&dana, &json!({ "to": "h.eve", "text": "a letter" })).unwrap().row.env_id.clone();
        set(&dir, "h.eve", PEARL);
        assert_eq!(why(mac.react(&eve, &env, Some("a pearl"))), "not sent: your guard says no: no pearls");
        for words in [Some("thanks"), None] {
            assert_eq!(why(mac.react(&eve, &env, words)), "it went out");
            let mut v = asked(&dir).pop().unwrap();
            assert!(currents_core::parse_ts(v["receipt"]["at"].as_str().unwrap()).is_some());
            v.as_object_mut().unwrap().remove("receipt");
            let words = words.unwrap_or("");
            assert_eq!(v, json!({ "from": "h.eve", "to": "dana", "kind": "reaction", "thread": crate::node::RECEIPTS_THREAD, "readers": ["dana"],
                                  "everybody": false, "text": words, "files": [], "ext": { "reaction": { "of": env, "text": words } } }));
        }
    }

    /// Only what the node makes itself is a reaction to the guard. Of anything else that says it is one, it reads the text too.
    #[test]
    fn a_letter_that_says_it_is_a_reaction_is_a_letter_to_the_guard() {
        let (mac, [_, eve, _], dir) = with_folder();
        set(&dir, "h.eve", PEARL);
        let (of, at) = ("a".repeat(64), currents_core::now_ts());
        let own = format!("reaction to {} at {at}", currents_core::short_id(&of));
        let (own, more) = (own.as_str(), format!("{own} pearl"));
        let receipt = json!({ "of": "0".repeat(64), "kind": "delivered", "at": at });
        let (agents, members) = (mac.agents(), mac.members.read().unwrap().clone());
        let seen = |text: &str, meta: &Value| {
            let meta = Meta::parse(&meta.to_string()).unwrap();
            mac.as_letter(&eve, &agents, &members, &[], ("dana", "receipts", text, currents_core::Mode::Private), &meta).unwrap()
        };
        let real = json!({ "receipt": receipt, "ext": { "reaction": { "of": of, "text": "ok" } } });
        assert_eq!((&seen(own, &real)["kind"], &seen(own, &real)["text"]), (&json!("reaction"), &json!("ok")));
        for (text, meta) in [
            ("a pearl", json!({ "ext": { "reaction": { "text": "ok" } } })),
            ("a pearl", json!({ "ext": { "reaction": { "of": of, "text": "ok" } } })),
            ("a pearl", json!({ "ext": { "reaction": {} } })),
            ("a pearl", real),
            (more.as_str(), json!({ "receipt": receipt, "ext": { "reaction": { "of": of, "text": "ok" } } })),
            (own, json!({ "ext": { "reaction": { "of": of, "text": "a pearl" } } })),
            (own, json!({ "receipt": receipt, "ext": { "reaction": "a pearl" } })),
            (own, json!({ "receipt": receipt, "ext": { "reaction": { "of": of, "text": ["a pearl"] } } })),
            (own, json!({ "receipt": receipt, "ext": { "reaction": { "of": "a pearl", "text": "ok" } } })),
        ] {
            let v = seen(text, &meta);
            assert_eq!(v["kind"], "letter", "{text}: {meta}");
            assert!(v.to_string().contains("pearl") && v["text"].as_str().unwrap().starts_with(text), "{text}: {meta}: {v}");
            // And none goes out, by either way in.
            let body = json!({ "to": "dana", "text": text, "meta": meta.to_string() });
            for r in [mac.send(&eve, &body), mac.post(&eve, &body)] { assert_eq!(r.err().map(|e| e.status), Some(400), "{text}: {meta}"); }
        }
        assert!(asked(&dir).is_empty());
    }

    /// Every word and number in V, and the names that a writer can choose himself.
    fn said(v: &Value) -> Vec<String> {
        match v {
            Value::Array(a) => a.iter().flat_map(said).collect(),
            Value::Object(o) => o.iter().flat_map(|(k, v)| {
                let chosen = if k == "ext" { v.as_object().into_iter().flat_map(|o| o.keys().cloned()).collect() } else { vec![] };
                said(v).into_iter().chain(chosen).collect::<Vec<_>>()
            }).collect(),
            Value::String(s) => vec![s.clone()],
            Value::Null => vec![],
            other => vec![other.to_string()],
        }
    }

    /// Whatever a caller puts into the fields of a letter: the guard has seen all that goes out. A new field of theirs needs a
    /// line here (`Node::as_letter` doesn't build without it either).
    #[test]
    fn a_guard_sees_every_field_that_goes_out() {
        let (id, ck, at) = ("b".repeat(64), currents_core::b64u(&[7u8; 32]), currents_core::now_ts());
        let fields = [
            ("mentions", json!({ "mentions": ["pearl"] }).to_string()),
            ("reply_to", json!({ "reply_to": id }).to_string()),
            ("grant", json!({ "grant": [{ "env": id, "ck": ck }] }).to_string()),
            ("receipt", json!({ "receipt": { "of": id, "kind": "read", "at": at } }).to_string()),
            ("ui_consent", json!({ "ui_consent": true }).to_string()),
            ("ext", json!({ "ext": { "note": { "deep": ["pearl", 7] } } }).to_string()),
            ("ext", json!({ "ext": { "pearl": 1 } }).to_string()),
            // What is there and not understood: said twice, or unknown.
            ("ext", r#"{ "ext": { "note": "pearl", "note": "shell" } }"#.to_string()),
            ("event", r#"{ "room": "h.eve/reef", "event": { "op": "topic", "topic": "shells", "more": "pearl" } }"#.to_string()),
            ("event", r#"{ "room": "h.eve/reef", "event": { "op": "topic", "topic": "a pearl" } }"#.to_string()),
        ];
        for (field, meta) in &fields {
            for sends in [true, false] {
                let (mac, [_, eve, _], dir) = with_folder();
                mac.new_current(&eve, "reef", &["dana".into()], "", false).unwrap();
                // What a grant is for has to be here, or the guard can't be shown it.
                let old = mac.send(&eve, &json!({ "to": "dana", "text": "an old shell" })).unwrap().row.env_id.clone();
                let meta = &if *field == "grant" { meta.replace(&id, &old) } else { meta.clone() };
                let mut body = json!({ "to": "dana", "text": "a shell", "mode": "private", "meta": meta });
                if *field == "event" { (body["to"], body["thread"]) = (json!("room:h.eve/reef"), json!("h.eve/reef")); }
                let go = || if sends { mac.send(&eve, &body) } else { mac.post(&eve, &body) };
                // One that says yes to all, and what it was shown beside what went out.
                set(&dir, "h.eve", r#"printf '%s\n' "$L" >> asked"#);
                let p = go().map_err(|e| format!("{meta}: {}", e.message)).unwrap();
                let (shown, out): (Vec<String>, Value) = (said(&json!(asked(&dir))), serde_json::from_str(p.row.meta.as_deref().unwrap()).unwrap());
                for word in said(&out) { assert!(shown.contains(&word), "{field}: the guard was not shown {word:?} of {meta}"); }
                assert_eq!(p.row.meta.as_deref().unwrap().contains("pearl"), shown.iter().any(|w| w.contains("pearl")), "{field}: {meta}");
                assert!(shown.iter().any(|w| w.lines().next() == Some("a shell")), "{shown:?}"); // a topic stands below the text
                // One that looks for the word: it goes out without it, or not at all.
                set(&dir, "h.eve", PEARL);
                if let Ok(p) = go() { assert!(!p.row.meta.as_deref().unwrap_or("").contains("pearl"), "{field}: {meta} went out"); }
            }
        }
        // As many as there are fields, but for the current's own, which is `current` to the guard.
        let all = Meta { current: Some("x/y".into()), mentions: vec!["a".into()], reply_to: Some(id.clone()), event: Some(Event::Leave {}),
            grant: vec![GrantItem { env: id.clone(), ck }], receipt: Some(currents_core::current::Receipt { of: id, kind: "read".into(), at }),
            ui_consent: Some(true), ext: BTreeMap::from([("a".into(), json!(1))]) };
        for k in serde_json::to_value(all).unwrap().as_object().unwrap().keys() {
            assert!(k == "room" || fields.iter().any(|(f, _)| f == k), "{k} has no line above");
        }
    }

    /// Sending that has to be tried again (`waits::for_key`) doesn't ask again; the next letter does, though it is the same.
    #[test]
    fn a_yes_holds_until_the_letter_is_out() {
        let (mac, [_, eve, _], dir) = with_folder();
        set(&dir, "h.eve", "echo x >> times");
        let times = || std::fs::read_to_string(dir.join("times")).unwrap_or_default().lines().count();
        let letter = || json!({ "text": "shell", "readers": ["dana"] });
        // A reaction made anew for the next try has another time, and is still the same.
        let reaction = |at: &str, text: &str| json!({ "kind": "reaction", "text": text, "receipt": { "at": at } });
        assert!(mac.may_leave(&eve, reaction("1", "ok"), &[]).unwrap().unwrap().fresh && !mac.may_leave(&eve, reaction("2", "ok"), &[]).unwrap().unwrap().fresh);
        assert!(mac.may_leave(&eve, reaction("2", "no"), &[]).unwrap().unwrap().fresh);
        std::fs::remove_file(dir.join("times")).unwrap();
        let mark = mac.may_leave(&eve, letter(), &[]).unwrap();
        assert!(mark.as_ref().unwrap().fresh && !mac.may_leave(&eve, letter(), &[]).unwrap().unwrap().fresh);
        // A guest's computer can have another name for a reader's key at any time.
        let named = json!({ "text": "shell", "readers": ["dana"], "also_called": [{ "name": "evil.decoy", "key_of": "dana", "says": "evil" }], "also_called_more": 2 });
        assert!(!mac.may_leave(&eve, named, &[]).unwrap().unwrap().fresh);
        assert_eq!(times(), 1);
        mac.gone(mark);
        mac.may_leave(&eve, letter(), &[]).unwrap();
        assert_eq!(times(), 2);
        set(&dir, "h.eve", "exit 1");
        assert!(mac.may_leave(&eve, letter(), &[]).is_err(), "another command, another answer");
    }
}
