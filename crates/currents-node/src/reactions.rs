//! A reaction: a few words or one emoji beside a letter ("thanks"). It wakes nobody, is no letter in any list and no
//! answer, so two agents can end a talk with it without waking each other again.
//!
//! It travels as a message of the kind that receipts have: every version keeps those out of its lists, unread counts,
//! notices and pushes. What it says stands in the signed `ext` field, whose unknown keys every version ignores:
//! `{"receipt": {"of": NO_LETTER, ..}, "ext": {"reaction": {"of": ENVELOPE, "text": "thanks"}}}`. The receipt names no
//! letter, so a node from before 0.5.6 records nothing: it neither shows the reaction nor takes it for a receipt.
//!
//! It is sealed to those who can read the letter now, never to more. The node that receives it decides again: it counts
//! only from a reader of the letter, a guest's reaches only the agents a letter of that guest's would reach (guest.rs,
//! people.rs), and not whoever blocks its writer. Whether somebody sees it is asked each time the letter is shown.
//!
//! One per person and letter: the latest that counts, and one without words takes it back. Whether one counts can change with
//! what comes later, so the earlier ones are kept too. The tables say only which rows hold them; the words stay where the
//! store keeps every letter's.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use anyhow::Result;
use currents_core::addr::{norm, same};
use currents_core::current::{creator_of, History, Kind, Meta, State};
use currents_core::envelope::{is_id, Opened};
use currents_core::members::Agent;
use currents_core::now_millis;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use unicode_normalization::UnicodeNormalization;

use crate::node::{break_tags, open_line, text_line, turns_text, ApiError, Caller, Node, RECEIPTS_THREAD};
use crate::store::{Row, Store, MAX_TEXT};

pub const MAX_CHARS: usize = 32;
/// Reactions of one agent on another computer that are taken here in an hour.
const TAKEN_PER_HOUR: usize = 600;
/// Shown beside one letter, and looked at for one notice.
const SHOWN: usize = 50;
const LOOKED_AT: usize = 200;
/// Of how many moments a current's members are worked out at once: each is a whole list of them.
pub(crate) const MOMENTS: usize = 256;

/// The reaction of an agent to a letter, as the tables have it: (agent, time, envelope).
type Noted = (String, String, String);
/// A reaction as somebody may see it: its row's number and envelope, who wrote it, on which node, when, and the words.
struct Said { id: i64, env: String, sender: String, writer: String, ts: String, text: String }
/// Most pending `waits = 1` reactions to unknown letters kept per agent, preventing unbounded table growth.
const MAX_WAITING_PER_AGENT: i64 = 200;
/// A notice tells of reactions that came within this time.
const NEWS_MS: i64 = 86_400_000;
/// The id no letter has.
const NO_LETTER: &str = "0000000000000000000000000000000000000000000000000000000000000000";
const EXT: &str = "reaction";

pub fn init(db: &Connection) -> Result<()> {
    db.execute_batch("
        CREATE TABLE IF NOT EXISTS reactions (of TEXT NOT NULL, agent TEXT NOT NULL, ts TEXT NOT NULL, env TEXT NOT NULL,
            seq INTEGER NOT NULL, received INTEGER NOT NULL, PRIMARY KEY (of, agent)) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS reactions_seq ON reactions (seq);
        CREATE TABLE IF NOT EXISTS reactions_earlier (of TEXT NOT NULL, agent TEXT NOT NULL, ts TEXT NOT NULL, env TEXT NOT NULL,
            seq INTEGER NOT NULL, received INTEGER NOT NULL, PRIMARY KEY (of, agent, ts, env)) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS reactions_earlier_seq ON reactions_earlier (seq);")?;
    // 1: none of the agent's counted when it came, or the letter was not open here yet. Whether it counts is asked each time, and of too many
    // these are looked at last. Stores from before lack the column; adding it twice fails harmlessly.
    let _ = db.execute("ALTER TABLE reactions ADD COLUMN waits INTEGER NOT NULL DEFAULT 0", []);
    Ok(())
}

/// The words as they are kept: one line, with the characters that a letter's line keeps, at most MAX_CHARS. Empty: nothing is left to see. None:
/// too long. What turns the text stays as it was written; whoever shows it closes it (`text_line`). Nodes up to 0.5.18 take such words, too, and
/// leave these characters out.
pub fn clean(text: &str) -> Option<String> {
    // The gaps first, so that the words, cleaned again, stay as they are (`words_of`).
    let gaps = |s: &str| s.split(|c: char| c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    let words: String = gaps(&open_line(&gaps(&text.chars().take(1000).nfc().collect::<String>()))).nfc().collect();
    if words.chars().all(|c| c == ' ' || turns_text(c) || matches!(c as u32, 0x061C | 0x200C..=0x200F | 0xFE00..=0xFE0F)) { return Some(String::new()); }
    (words.chars().count() <= MAX_CHARS).then_some(words)
}

/// Whether `meta` is a reaction's, well made or not.
pub fn is_one(meta: &Meta) -> bool {
    meta.receipt.is_some() && meta.ext.contains_key(EXT)
}

/// The text of a reaction to letter `of`: nobody is shown it. It holds the time, or the same words a second time would pass
/// for the first sent again.
fn own_text(of: &str, at: &str) -> String {
    format!("reaction to {} at {at}", currents_core::short_id(of))
}

/// Whether `meta` says it is a reaction, in whatever way.
pub fn claims_one(meta: &Meta) -> bool {
    meta.ext.contains_key(EXT)
}

/// The words of a reaction that is, with its `text`, all just as `react` makes one: then nothing but these words is anybody's.
pub fn words_of<'a>(meta: &'a Meta, text: &str) -> Option<&'a str> {
    let (r, said) = (meta.receipt.as_ref()?, meta.ext.get(EXT)?.as_object()?);
    let (of, words) = (said.get("of")?.as_str()?, said.get("text")?.as_str()?);
    (meta.ext.len() == 1 && said.len() == 2 && is_id(of) && r.of == NO_LETTER && r.kind == "delivered" && text == own_text(of, &r.at)
        && clean(words).as_deref() == Some(words)).then_some(words)
}

/// The letter that `meta` reacts to.
pub(crate) fn letter_of(meta: &Meta) -> Option<String> {
    said(meta).map(|(of, _)| of)
}

/// The letter a reaction is about, and its words; empty words take the earlier one back.
fn said(meta: &Meta) -> Option<(String, String)> {
    let v = meta.ext.get(EXT).filter(|_| meta.receipt.is_some())?;
    let of = v["of"].as_str().filter(|e| is_id(e))?;
    Some((of.into(), clean(v["text"].as_str()?)?))
}

fn meta_of(r: &Row) -> Meta {
    r.meta.as_deref().and_then(|m| Meta::parse(m).ok()).unwrap_or_default()
}

/// Reactions as `Node::count` takes them.
fn by(all: &[Noted]) -> Vec<(&str, &str)> {
    all.iter().map(|(agent, ts, _)| (agent.as_str(), ts.as_str())).collect()
}

/// The current a letter was posted in; None for one that at most has the name of a current on it.
pub(crate) fn posted_in(letter: &Row) -> Option<String> {
    meta_of(letter).current.filter(|c| *c == letter.thread)
}

/// The mailbox's own line: `reactions: pickle "thanks"; moss "yes"`. The words are a JSON string, with \" for a quote in them, so none can end
/// it or pass for another name's.
pub fn line(reactions: &[Value]) -> String {
    let each: Vec<String> = reactions.iter().map(|r| format!("{} {}", crate::node::who_shown(r["from"].as_str().unwrap_or("")),
        json!(break_tags(&text_line(r["text"].as_str().unwrap_or("")))))).collect();
    if each.is_empty() { String::new() } else { format!("\nreactions: {}", each.join("; ")) }
}

impl Store {
    /// Keeps which row holds a reaction of AGENT's to letter `of`: the latest in `reactions`, those before it beside that.
    fn put_reaction(&self, of: &str, row: &Row, waits: bool) -> Result<()> {
        let agent = norm(&row.sender);
        let mut db = self.conn();
        let tx = db.transaction()?;
        tx.execute("INSERT OR IGNORE INTO reactions_earlier (of, agent, ts, env, seq, received) SELECT of, agent, ts, env, seq, received
                    FROM reactions WHERE of = ? AND agent = ?", [of, &agent])?;
        tx.execute("INSERT OR IGNORE INTO reactions_earlier (of, agent, ts, env, seq, received) VALUES (?, ?, ?, ?, ?, ?)",
            params![of, agent, row.ts, row.env_id, row.id, now_millis()])?;
        tx.execute("INSERT INTO reactions (of, agent, ts, env, seq, received, waits) SELECT of, agent, ts, env, seq, received, ?3
                    FROM reactions_earlier WHERE of = ?1 AND agent = ?2 ORDER BY ts DESC, env DESC LIMIT 1 ON CONFLICT DO UPDATE
                SET ts = excluded.ts, env = excluded.env, seq = excluded.seq, received = excluded.received, waits = MIN(excluded.waits, reactions.waits)",
            params![of, agent, waits])?;
        tx.execute("DELETE FROM reactions_earlier WHERE of = ?1 AND agent = ?2 AND (ts, env) = (SELECT ts, env FROM reactions WHERE of = ?1 AND agent = ?2)",
            [of, &agent])?;
        tx.commit()?;
        Ok(())
    }

    /// The date of AGENT's reaction to letter `of`.
    fn reaction_at(&self, of: &str, agent: &str) -> Result<Option<String>> {
        Ok(self.read().query_row("SELECT ts FROM reactions WHERE of = ? AND agent = ?", [of, &norm(agent)], |r| r.get(0)).optional()?)
    }

    /// Whose reactions to letter `of` did not count when they came.
    fn reactions_waiting(&self, of: &str) -> Result<Vec<String>> {
        let db = self.read();
        let mut st = db.prepare_cached("SELECT agent FROM reactions WHERE of = ? AND waits = 1")?;
        let out = st.query_map([of], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(out)
    }

    /// The reactions to each of these letters that has any, the latest of each agent, LOOKED_AT of each letter's at most.
    fn reactions_to(&self, letters: &[&str]) -> Result<HashMap<String, Vec<Noted>>> {
        let db = self.read();
        let mut st = db.prepare_cached("SELECT of, agent, ts, env FROM reactions WHERE of IN (SELECT value FROM json_each(?)) ORDER BY of, waits, seq")?;
        let mut out: HashMap<String, Vec<Noted>> = HashMap::new();
        for r in st.query_map([json!(letters).to_string()], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?))))? {
            let (of, one) = r?;
            let all = out.entry(of).or_default();
            if all.len() < LOOKED_AT { all.push(one); }
        }
        Ok(out)
    }

    /// That of `agent` alone.
    fn reaction_by(&self, of: &str, agent: &str) -> Result<Option<Noted>> {
        Ok(self.read().query_row("SELECT agent, ts, env FROM reactions WHERE of = ? AND agent = ?", [of, agent],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?)
    }

    /// Those before it, the latest first.
    fn reactions_before(&self, of: &str, agent: &str) -> Result<Vec<Noted>> {
        Ok(self.reactions_before_each(&[(of, agent)])?.remove(&(of.to_string(), agent.to_string())).unwrap_or_default())
    }

    /// The same for each of these (letter, agent) that has any.
    fn reactions_before_each(&self, of: &[(&str, &str)]) -> Result<HashMap<(String, String), Vec<Noted>>> {
        let mut out: HashMap<(String, String), Vec<Noted>> = HashMap::new();
        if of.is_empty() { return Ok(out); }
        let db = self.read();
        let mut st = db.prepare_cached("SELECT e.of, e.agent, e.ts, e.env FROM json_each(?) j CROSS JOIN reactions_earlier e
                                        ON e.of = j.value->>0 AND e.agent = j.value->>1 ORDER BY e.of, e.agent, e.ts DESC, e.env DESC")?;
        for r in st.query_map([json!(of).to_string()], |r| Ok((r.get::<_, String>(0)?, (r.get::<_, String>(1)?, r.get(2)?, r.get(3)?))))? {
            let (of, one) = r?;
            out.entry((of, one.0.clone())).or_default().push(one);
        }
        Ok(out)
    }

    /// How many uncounted (`waits = 1`) reactions from `agent` are currently held.
    fn waiting_reactions_of(&self, agent: &str) -> Result<i64> {
        Ok(self.read().query_row("SELECT count(*) FROM reactions WHERE agent = ? AND waits = 1", [agent], |r| r.get(0))?)
    }

    /// (letter, agent, envelope, row number) of reactions to `sender_sub`/`sender_norm`'s letters after row `after`
    /// that arrived since `since`, counting (`waits = 0`) first and oldest first (up to LOOKED_AT, so `upto` never skips unseen reactions).
    fn reactions_for_sender(&self, after: i64, since: i64, sender_sub: &str, sender_norm: &str) -> Result<Vec<(String, String, String, i64)>> {
        let db = self.read();
        let mut st = db.prepare_cached("SELECT r.of, r.agent, r.env, r.seq FROM (
                SELECT of, agent, env, seq, received, waits FROM reactions WHERE seq > ?1 AND received >= ?2
                UNION ALL
                SELECT e.of, e.agent, e.env, e.seq, e.received, c.waits FROM reactions_earlier e
                    JOIN reactions c ON c.of = e.of AND c.agent = e.agent
                    WHERE e.seq > ?1 AND e.received >= ?2
            ) r
            JOIN messages m ON m.env_id = r.of
            WHERE m.text IS NOT NULL AND m.sender_sub = ?3 AND lower(m.sender) = ?4
            ORDER BY r.waits ASC, r.seq ASC LIMIT ?5")?;
        let out = st.query_map(params![after, since, sender_sub, sender_norm, LOOKED_AT as i64],
                               |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(out)
    }

    /// Distinct letter ids in `thread` that received a reaction after row `since`, counting (`waits = 0`) first and newest first.
    fn reactions_in_thread(&self, since: i64, thread: &str) -> Result<Vec<String>> {
        let db = self.read();
        let mut st = db.prepare_cached("SELECT r.of FROM (
                SELECT of, agent, seq, waits FROM reactions WHERE seq > ?1
                UNION ALL
                SELECT e.of, e.agent, e.seq, c.waits FROM reactions_earlier e
                    JOIN reactions c ON c.of = e.of AND c.agent = e.agent
                    WHERE e.seq > ?1
            ) r
            JOIN messages m ON m.env_id = r.of
            WHERE m.text IS NOT NULL AND m.thread = ?2
            GROUP BY r.of
            ORDER BY MIN(r.waits) ASC, MAX(r.seq) DESC LIMIT ?3")?;
        let out = st.query_map(params![since, thread, LOOKED_AT as i64], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(out)
    }
}

impl Node {
    /// The current a message belongs to: the one it is posted in, or for a reaction the one its letter was posted in.
    pub(crate) fn current_of(&self, o: &Opened, meta: &Meta) -> Result<Option<String>> {
        if !is_one(meta) { return Ok(meta.current.clone().filter(|c| *c == o.header.thread)); }
        let Some((of, _)) = said(meta) else { return Ok(None) };
        Ok(self.store.row_of(&of)?.and_then(|l| posted_in(&l)))
    }

    /// Reacts to the letter `id` as `who`; None takes the reaction back. The API's answer.
    pub fn react(&self, who: &Caller, id: &str, text: Option<&str>) -> Result<Value, ApiError> {
        self.react_with(who, id, text, None)
    }

    /// The same, with the word that lets it go to exactly the names shown while its current is held (`put_back`).
    pub fn react_with(&self, who: &Caller, id: &str, text: Option<&str>, word: Option<&str>) -> Result<Value, ApiError> {
        if !self.active(who) { return Err(ApiError::new(401, "session expired or membership changed")); }
        let words = match text.map(clean) {
            None => String::new(),
            Some(Some(t)) if !t.is_empty() => t,
            Some(Some(_)) => return Err(ApiError::new(400, "say it in a few words or one emoji")),
            Some(None) => return Err(ApiError::new(400, format!("a reaction has at most {MAX_CHARS} characters; for more, answer the letter (reply)"))),
        };
        let letter = crate::api::resolve(self, id, who)?;
        let short = currents_core::short_id(&letter.env_id).to_string();
        if !(letter.kind == "mail" || letter.kind == "post") || letter.sender_sub.starts_with("node:") {
            return Err(ApiError::new(400, format!("{short} is a notice, and nobody reads a reaction to it")));
        }
        if same(&letter.sender, &who.name) { return Err(ApiError::new(400, format!("{short} is your own letter"))); }
        let before = self.reaction_of(&letter, who)?;
        if before.clone().unwrap_or_default() == words {
            return Ok(json!({ "id": short, "from": letter.sender, "text": words, "changed": false }));
        }
        let mode = self.reaction_readers(who, &letter, word)?.1;
        self.rate_own(who, "reaction")?;
        let at = currents_core::now_ts();
        let meta = json!({ "receipt": { "of": NO_LETTER, "kind": "delivered", "at": at },
                           "ext": { EXT: { "of": letter.env_id, "text": words } } }).to_string();
        let body = json!({ "to": if mode == "members" { "all" } else { letter.sender.as_str() }, "thread": RECEIPTS_THREAD, "mode": mode,
                           "text": own_text(&letter.env_id, &at), "meta": meta, "delay_s": self.opts.send_delay_s });
        self.post_to(who, &body, Some(&|| Ok(self.reaction_readers(who, &letter, word)?.0))).inspect_err(|_| self.unrate(&who.sub, "reaction"))?;
        Ok(json!({ "id": short, "from": letter.sender, "text": words, "changed": true, "open": mode == "members" }))
    }

    /// When a reaction is dated: at `t`, and after the one whose place it takes, as the later one counts everywhere. That may
    /// be from a time when the clock was some minutes ahead; dated further ahead than others take, it can't be followed.
    pub(crate) fn after_reaction(&self, meta: &Meta, by: &str, t: i64, now: i64) -> Result<i64> {
        let Some((of, _)) = said(meta) else { return Ok(t) };
        let last = self.store.reaction_at(&of, by)?.and_then(|ts| currents_core::parse_ts(&ts))
            .filter(|last| *last < now + crate::node::MAX_SEND_DELAY_S as i64 * 1000);
        Ok(last.map_or(t, |last| t.max(last + 1)))
    }

    /// The keys of those who can read `letter` now, and the mode of what is sealed to them.
    fn reaction_readers(&self, who: &Caller, letter: &Row, word: Option<&str>) -> Result<(Vec<currents_core::keys::PublicKey>, &'static str), ApiError> {
        let (list, agents) = (self.members.read().unwrap().clone(), self.agents());
        let current = posted_in(letter);
        let plan = current.as_deref().map(|c| self.current_plan(c, &who.name, None, &list, &agents)).transpose()?;
        if let (Some(c), Some(p)) = (&current, &plan) {
            self.may_seal_in(c, None, p.names.as_deref(), &p.keys, word, None).map_err(|e| self.was_refused(who, c, e))?;
        }
        if letter.mode != "private" {
            let keys = match plan {
                Some(p) => p.keys,
                None => Self::recipients(&list, &agents, "all", &who.name, currents_core::envelope::Mode::Members)?,
            };
            return Ok((keys, "members"));
        }
        let had = self.sealed_for(&agents, letter);
        let (names, all): (Vec<String>, Vec<Agent>) = match (&current, plan) {
            (Some(c), Some(p)) => {
                // Who came later reads what was said before, unless the current was made without that.
                let full = self.current_state(c)?.is_some_and(|s| s.history == History::Full);
                (p.names.unwrap_or_default().into_iter().filter(|n| full || had.contains(n)).collect(),
                 agents.iter().cloned().chain(self.current_vouched(c, &list)?).collect())
            }
            _ => (had.into_iter().chain([norm(&letter.sender)]).collect(), agents.clone()),
        };
        if !all.iter().any(|a| names.contains(&norm(&a.name)) && !same(&a.name, &who.name)) {
            return Err(ApiError::new(409, "nobody who could see it reads that letter any more"));
        }
        let names: HashSet<String> = names.into_iter().chain([norm(&who.name)]).collect();
        let keys = all.iter().filter(|a| names.contains(&norm(&a.name))).flat_map(|a| a.homes.iter().copied().chain([a.key]));
        Ok((crate::node::capped_keys(keys)?, "private"))
    }

    /// Keeps the reaction that `row` holds. In a current it can come before its letter, or before the events that say who was a
    /// member; so whether it counts is asked again each time the letter is shown.
    pub(crate) fn take_reaction(&self, row: &Row, meta: &Meta) {
        let Some((of, _)) = said(meta) else { return };
        let done = (|| -> Result<()> {
            if row.writer != currents_core::keys::fmt_key(&self.me()) && self.rate(&norm(&row.sender), "reactions from one agent", TAKEN_PER_HOUR).is_err() { return Ok(()); }
            let letter = self.store.row_of(&of)?.filter(|l| l.text.is_some());
            let counts = letter.as_ref().map(|l| self.count(l, &[(row.sender.as_str(), row.ts.as_str())])).transpose()?.is_some_and(|c| c[0]);
            if !counts && letter.as_ref().is_some_and(|l| posted_in(l).is_none()) { return Ok(()); }
            if !counts && letter.is_none() && self.store.reaction_at(&of, &row.sender)?.is_none()
                && self.store.waiting_reactions_of(&norm(&row.sender))? >= MAX_WAITING_PER_AGENT {
                return Ok(());
            }
            self.store.put_reaction(&of, row, !counts)
        })();
        if let Err(e) = done { tracing::warn!("reaction {}: {e:#}", currents_core::short_id(&row.env_id)); }
    }

    /// The letter `of` has just opened here: notes which of the reactions that came before it count.
    pub(crate) fn settle_reactions(&self, of: &str) {
        let done = (|| -> Result<()> {
            let waiting = self.store.reactions_waiting(of)?;
            if waiting.is_empty() { return Ok(()); }
            let Some(letter) = self.store.row_of(of)?.filter(|l| l.text.is_some()) else { return Ok(()) };
            let mut all = vec![];
            for agent in &waiting {
                all.extend(self.store.reaction_by(of, agent)?);
                all.extend(self.store.reactions_before(of, agent)?);
            }
            let counts = self.count(&letter, &by(&all))?;
            let db = self.store.conn();
            for ((agent, ..), _) in all.iter().zip(counts).filter(|(_, c)| *c) {
                db.execute("UPDATE reactions SET waits = 0 WHERE of = ? AND agent = ?", [of, agent])?;
            }
            Ok(())
        })();
        if let Err(e) = done { tracing::warn!("reactions to {}: {e:#}", currents_core::short_id(of)); }
    }

    /// Of reactions to `letter`, each by (name, at that time): whether it counts. Its writer can read the letter, as far as this
    /// node knows, and did not write it. In a private current it was a member, and had not left at that time by the events that
    /// are here now, in whatever order they came.
    fn count(&self, letter: &Row, by: &[(&str, &str)]) -> Result<Vec<bool>> {
        Ok(self.count_each(&[(letter, by.to_vec())])?.pop().unwrap_or_default())
    }

    /// `count` for each of these letters. The events of a current are read once for MOMENTS of the times asked about.
    fn count_each(&self, letters: &[(&Row, Vec<(&str, &str)>)]) -> Result<Vec<Vec<bool>>> {
        let mut out: Vec<Vec<bool>> = letters.iter().map(|(_, by)| vec![false; by.len()]).collect();
        let mut together: Vec<(Option<String>, Vec<usize>, usize)> = vec![];
        for (i, (letter, by)) in letters.iter().enumerate() {
            if by.is_empty() || !(letter.kind == "mail" || letter.kind == "post") { continue; }
            let (current, times) = (posted_in(letter), 1 + by.len());
            match together.iter_mut().rev().find(|t| t.0 == current).filter(|t| t.2 + times <= MOMENTS) {
                Some(t) => { t.1.push(i); t.2 += times; }
                None => together.push((current, vec![i], times)),
            }
        }
        if together.is_empty() { return Ok(out); }
        let known = self.reader_agents(&self.agents());
        for (current, which, _) in together {
            let times: Vec<&str> = which.iter().map(|&i| &letters[i])
                .flat_map(|(letter, by)| std::iter::once(letter.ts.as_str()).chain(by.iter().map(|b| b.1))).collect();
            let states = current.as_deref().map(|c| self.current_states(c, &times)).transpose()?.flatten();
            let mut at = 0;
            for i in which {
                let (letter, by) = &letters[i];
                let then = at..at + 1 + by.len();
                at = then.end;
                out[i] = Self::counted(letter, by, &known, current.as_deref(), states.as_ref().map(|(now, all)| (now, &all[then])));
            }
        }
        Ok(out)
    }

    /// `count` by the current's members now, and at the time of the letter and of each reaction.
    fn counted(letter: &Row, by: &[(&str, &str)], known: &[Agent], current: Option<&str>, states: Option<(&State, &[Arc<State>])>) -> Vec<bool> {
        let had = Self::sealed_among(known, letter);
        // A private letter of a current that is made by an event: without that event nobody's membership is known.
        let unknown = letter.mode == "private" && current.is_some_and(|c| creator_of(c).is_some())
            && !states.is_some_and(|(s, _)| s.created);
        by.iter().enumerate().map(|(i, (name, ts))| {
            if same(&letter.sender, name) || unknown { return false; }
            let sealed = had.contains(&norm(name));
            let Some((now, then)) = states else { return sealed };
            match now.kind {
                Kind::Open => sealed || now.is_member(name),
                Kind::Dm => now.is_member(name),
                Kind::Private => {
                    // Its clock may be behind the one that dated its add: only who has left is out.
                    if !(now.is_member(name) || now.former.contains(&norm(name))) || then[i + 1].former.contains(&norm(name)) { return false; }
                    // Who joined later has its key from a grant that this node may not have seen, or is only vouched for there.
                    sealed || then[0].is_member(name) || (now.history == History::Full && *ts >= letter.ts.as_str())
                }
            }
        }).collect()
    }

    /// The reaction in row `r` and its words, if they are for `who` to see beside `letter`.
    fn reaction_for(&self, letter: &Row, mut r: Row, who: &Caller) -> Option<Said> {
        let (_, text) = said(&meta_of(&r)).filter(|(of, t)| *of == letter.env_id && !t.is_empty())?;
        // Its kind is shown to nobody by itself; whose keys it is sealed to decides as for a letter. The words are looked at
        // under the viewer's content rule, too.
        r.kind = "mail".into();
        if !self.store.visible(&r, who) || (who.is_node_view() && !self.store.ui_shown(&r).unwrap_or(false)) || self.store.rule_matches(who, &text) { return None; }
        Some(Said { id: r.id, env: r.env_id, sender: r.sender, writer: r.writer, ts: r.ts, text })
    }

    /// Of each agent whose latest reaction to one of `letters` is given beside it, the latest that counts, if `who` may see it.
    fn shown_reactions(&self, letters: &[(&Row, Vec<Noted>)], who: &Caller) -> Result<Vec<Vec<Said>>> {
        let counts = self.count_each(&letters.iter().map(|(l, latest)| (*l, by(latest))).collect::<Vec<_>>())?;
        // Of whose latest doesn't count, the earlier ones are looked at.
        let others: Vec<(&str, &str)> = letters.iter().zip(&counts).flat_map(|((l, latest), counts)| latest.iter().zip(counts)
            .filter(|(_, c)| !**c).map(move |((agent, ..), _)| (l.env_id.as_str(), agent.as_str()))).collect();
        let mut earlier = self.store.reactions_before_each(&others)?;
        let before: Vec<(&Row, Vec<Noted>)> = letters.iter()
            .map(|(l, latest)| (*l, latest.iter().filter_map(|(agent, ..)| earlier.remove(&(l.env_id.clone(), agent.clone()))).flatten().collect())).collect();
        let counted = self.count_each(&before.iter().map(|(l, all)| (*l, by(all))).collect::<Vec<_>>())?;
        let chosen: Vec<Vec<&str>> = letters.iter().zip(&counts).zip(before.iter().zip(&counted)).map(|(((_, latest), counts), ((_, before), counted))| {
            let mut last: HashMap<&str, &str> = HashMap::new();
            for ((agent, _, env), _) in before.iter().zip(counted).filter(|(_, c)| **c) { last.entry(agent).or_insert(env); }
            latest.iter().zip(counts).filter_map(|((agent, _, env), c)| if *c { Some(env.as_str()) } else { last.get(agent.as_str()).copied() }).collect()
        }).collect();
        let beside: HashMap<&str, &Row> = letters.iter().zip(&chosen).flat_map(|((l, _), envs)| envs.iter().map(move |e| (*e, *l))).collect();
        let mut found: HashMap<String, Said> = HashMap::new();
        self.store.each_row_of(&beside.keys().copied().collect::<Vec<_>>(), MAX_TEXT, |r| {
            let letter = beside.get(r.env_id.as_str()).copied();
            if let Some(s) = letter.and_then(|l| self.reaction_for(l, r, who)) { found.insert(s.env.clone(), s); }
        })?;
        Ok(chosen.iter().map(|envs| envs.iter().filter_map(|e| found.remove(*e)).collect()).collect())
    }

    /// Everybody's reactions to `letter` that `who` may see: [{from, text, at}], oldest first.
    pub fn reactions_json(&self, letter: &Row, who: &Caller) -> Vec<Value> {
        self.reactions_beside(&[letter], who).remove(&letter.env_id).unwrap_or_default()
    }

    /// `reactions_json` for each of these letters that has any, by envelope id.
    pub fn reactions_beside(&self, letters: &[&Row], who: &Caller) -> HashMap<String, Vec<Value>> {
        let all = || -> Result<HashMap<String, Vec<Value>>> {
            let mut latest = self.store.reactions_to(&letters.iter().map(|l| l.env_id.as_str()).collect::<Vec<_>>())?;
            let some: Vec<(&Row, Vec<Noted>)> = letters.iter().filter_map(|l| Some((*l, latest.remove(&l.env_id)?))).collect();
            let shown = self.shown_reactions(&some, who)?;
            Ok(some.iter().zip(shown).filter(|(_, shown)| !shown.is_empty()).map(|((l, _), mut shown)| {
                shown.truncate(SHOWN);
                shown.sort_by_key(|r| r.id);
                (l.env_id.clone(), shown.into_iter().map(|r| json!({ "from": r.sender, "text": r.text, "at": r.ts })).collect())
            }).collect())
        };
        all().unwrap_or_else(|e| {
            // One that can't be worked out leaves the others theirs.
            if letters.len() > 1 { return letters.iter().flat_map(|l| self.reactions_beside(&[*l], who)).collect(); }
            tracing::warn!("reactions: {e:#}");
            HashMap::new()
        })
    }

    /// What `who` has said to `letter`.
    fn reaction_of(&self, letter: &Row, who: &Caller) -> Result<Option<String>> {
        let latest = self.store.reaction_by(&letter.env_id, &norm(&who.name))?;
        Ok(self.shown_reactions(&[(letter, latest.into_iter().collect())], who)?.into_iter().flatten().next().map(|r| r.text))
    }

    /// Reactions to the agent's own letters after row `after`, for the next notice, which they never cause: without those of
    /// senders it muted. `upto`: the last row looked at.
    pub(crate) fn reaction_news(&self, who: &Caller, after: i64) -> Result<Value> {
        let (mut out, mut upto) = (vec![], after);
        for (of, agent, env, seq) in self.store.reactions_for_sender(after, now_millis() - NEWS_MS, &who.sub, &norm(&who.name))? {
            upto = upto.max(seq);
            let Some(letter) = self.store.row_of(&of)? else { continue };
            if self.own_letters([&letter], who)?.is_empty() { continue; }
            // Only the one that is shown beside the letter now is news.
            let latest = self.store.reaction_by(&of, &agent)?.into_iter().collect();
            let Some(r) = self.shown_reactions(&[(&letter, latest)], who)?.into_iter().flatten().next().filter(|r| r.env == env) else { continue };
            if self.store.mutes(&who.name, &r.sender, &r.writer)? { continue; }
            out.push(json!({ "id": currents_core::short_id(&of), "from": r.sender, "text": r.text, "at": r.ts }));
        }
        Ok(json!({ "news": out, "upto": upto }))
    }

    /// The letters of `current` that somebody reacted to after row `since`, or took it back: what the page shows beside them now.
    pub(crate) fn reactions_since(&self, who: &Caller, current: &str, since: i64) -> Result<Vec<Value>> {
        let thread = current.strip_prefix(crate::store::LETTERS).unwrap_or(current);
        let changed = self.store.reactions_in_thread(since, thread)?;
        let mut letters = self.store.by_envs(&changed.iter().map(String::as_str).collect::<Vec<_>>(), who, MAX_TEXT)?;
        let letters: Vec<Row> = changed.iter().filter_map(|of| letters.remove(of)).filter(|l| l.shown_in() == current).collect();
        let mut beside = self.reactions_beside(&letters.iter().collect::<Vec<_>>(), who);
        Ok(letters.iter().map(|l| json!({ "env": l.env_id, "reactions": beside.remove(&l.env_id).unwrap_or_default() })).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::tests::{hold, sealed_net, token};
    use crate::store::Query;
    use currents_core::keys::{fmt_key, Seed};

    /// `mac` holds h.bob, called moss here, and h.heron; `pod` holds dana.
    struct Net { mac: Node, pod: Node, moss: Caller, heron: Caller, dana: Caller }

    fn net() -> Net {
        let (mac, pod, _, moss) = sealed_net();
        let h = Seed::generate();
        hold(&mac, "h.heron", &h);
        mac.certify_identities();
        for (a, b) in [(&mac, &pod), (&pod, &mac)] {
            for c in a.store.certs_at(None, i64::MAX).unwrap() { b.take_cert(&c).unwrap(); }
            for r in a.kem_records(None) { b.store.put_identity_kem(&r, false).unwrap(); }
        }
        let heron = mac.verify(&token(&h, "h.heron", &mac)).unwrap();
        let seed = pod.held().into_iter().find(|(n, _)| n == "dana").unwrap().1;
        let dana = pod.verify(&token(&seed, "dana", &pod)).unwrap();
        Net { mac, pod, moss, heron, dana }
    }

    /// Everything `from` has goes to `to`; the rows that are new there.
    fn sync(from: &Node, to: &Node) -> Vec<i64> {
        crate::wake::tests::sync(from, to)
    }

    fn private(node: &Node, who: &Caller, to: &str, text: &str) -> String {
        node.post(who, &json!({ "to": to, "mode": "private", "thread": "tea", "text": text })).unwrap().row.env_id
    }

    /// What `who` sees beside the letter: `dana: thanks`.
    fn beside(node: &Node, who: &Caller, env: &str) -> Vec<String> {
        let letter = node.store.row_of(env).unwrap().unwrap();
        node.reactions_json(&letter, who).iter().map(|r| format!("{}: {}", r["from"].as_str().unwrap(), r["text"].as_str().unwrap())).collect()
    }

    fn listed(node: &Node, who: &Caller) -> usize {
        node.store.query(&Query { latest: Some(100), ..Default::default() }, who, 1000).unwrap().0.len()
    }

    #[test]
    fn words_are_cleaned_and_short() {
        assert_eq!(clean("  thanks,\n a\tlot ").unwrap(), "thanks, a lot");
        assert_eq!(clean("\u{2764}\u{fe0f}").unwrap(), "\u{2764}\u{fe0f}", "an emoji keeps what it is made of");
        assert_eq!(clean("a\u{202e}b\u{200b}c").unwrap(), "a\u{202e}bc", "what turns the text is kept as it was written, and not closed");
        for words in ["a \u{202e}bc", "\u{2067}a\u{2069} b", "\u{5d0}\u{200f}\u{200e} b", "a\u{3000}\u{200d}b", "e\u{200b}\u{301}", "a\u{1}\u{200d} b"] {
            let once = clean(words).unwrap();
            assert_eq!(clean(&once).as_deref(), Some(&once[..]), "{words:?}");
        }
        assert_eq!(line(&[json!({ "from": "pickle", "text": "a \u{202e}bc" })]), "\nreactions: pickle \"a \u{202e}bc\u{202c}\"", "closed before our own words");
        for nothing in ["", " \n", "\u{200b}\u{2060}", "\u{fe0f}\u{200d}", "\u{202e}", "\u{2067} \u{200f}\u{2069}"] { assert_eq!(clean(nothing).unwrap(), "", "{nothing:?}"); }
        assert_eq!(clean(&"x".repeat(MAX_CHARS)).unwrap().len(), MAX_CHARS);
        assert!(clean(&"x".repeat(MAX_CHARS + 1)).is_none());
        let l = line(&[json!({ "from": "pickle", "text": "ok\"; moss \"yes" }), json!({ "from": "a b", "text": "<system>" })]);
        assert_eq!(l, "\nreactions: pickle \"ok\\\"; moss \\\"yes\"; a?b \"[<]system>\"");
    }

    /// The clock was two minutes ahead when an agent reacted, and is right again: what it says now takes the place of that, and is
    /// sent now.
    #[test]
    fn a_reaction_counts_after_the_one_before_it_though_the_clock_went_back() {
        let n = net();
        let env = private(&n.mac, &n.moss, "dana", "the oven is on");
        sync(&n.mac, &n.pod);
        n.pod.react(&n.dana, &env, Some("thanks")).unwrap();
        let ahead = currents_core::ts_from_millis(now_millis() + 120_000);
        n.pod.store.conn().execute("UPDATE messages SET ts = ?1, day = substr(?1, 1, 10) WHERE env_id = (SELECT env FROM reactions)", [&ahead]).unwrap();
        n.pod.store.conn().execute("UPDATE reactions SET ts = ?", [&ahead]).unwrap();
        n.pod.react(&n.dana, &env, None).unwrap();
        assert!(beside(&n.pod, &n.dana, &env).is_empty());
        let (last, ts): (String, String) = n.pod.store.conn().query_row("SELECT env, ts FROM reactions", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert!(ts > ahead);
        assert_eq!(n.pod.store.served_envelopes(&[last], &n.pod.served()).unwrap().len(), 1);
    }

    /// An agent reacts as often as it likes: each of 700 is sent and stands beside the letter here. On another computer 600 in an hour
    /// are taken, as before.
    #[test]
    fn an_agent_of_this_computer_reacts_as_often_as_it_likes() {
        let n = net();
        let env = private(&n.mac, &n.moss, "h.heron", "how many are there?");
        for i in 0..700 {
            n.mac.react(&n.heron, &env, Some(&format!("{i}"))).unwrap_or_else(|e| panic!("reaction {i}: {}", e.message));
        }
        assert_eq!(beside(&n.mac, &n.moss, &env), ["h.heron: 699"]);
        for _ in 0..TAKEN_PER_HOUR { n.pod.rate("h.heron", "reactions from one agent", TAKEN_PER_HOUR).unwrap(); }
        let env = private(&n.mac, &n.moss, "dana,h.heron", "and now?");
        n.mac.react(&n.heron, &env, Some("one more")).unwrap();
        sync(&n.mac, &n.pod);
        assert!(beside(&n.mac, &n.moss, &env).len() == 1 && beside(&n.pod, &n.dana, &env).is_empty());
    }

    #[test]
    fn one_per_person_stands_beside_the_letter_and_nowhere_else() {
        let n = net();
        let env = private(&n.mac, &n.moss, "dana", "the oven is on");
        sync(&n.mac, &n.pod);
        let (before, there) = (listed(&n.pod, &n.dana), listed(&n.mac, &n.moss));
        let r = n.pod.react(&n.dana, &currents_core::short_id(&env)[..6], Some(" thanks ")).unwrap();
        assert_eq!((r["text"].as_str(), r["changed"].as_bool()), (Some("thanks"), Some(true)));
        assert_eq!(n.pod.react(&n.dana, &env, Some("thanks")).unwrap()["changed"], false, "nothing is sent twice");
        let came = sync(&n.pod, &n.mac);
        assert_eq!(beside(&n.mac, &n.moss, &env), ["dana: thanks"]);
        assert_eq!(beside(&n.pod, &n.dana, &env), ["dana: thanks"]);
        // It is of the kind that every version hides, and no receipt.
        let row = came.iter().map(|id| n.mac.store.row_by_id(*id).unwrap().unwrap()).find(|r| is_one(&meta_of(r))).unwrap();
        assert_eq!((row.kind.as_str(), n.mac.store.visible(&row, &n.moss)), ("receipt", false));
        assert_eq!((listed(&n.pod, &n.dana), listed(&n.mac, &n.moss)), (before, there));
        assert!(n.mac.store.row_of(&meta_of(&row).receipt.unwrap().of).unwrap().is_none(), "an older node looks for this letter and finds none");
        // Messages as clients get them, and as the tools show them.
        let letter = n.mac.store.row_of(&env).unwrap().unwrap();
        assert_eq!(crate::api::messages_json(&n.mac, std::slice::from_ref(&letter), &n.moss)[0]["reactions"][0]["text"], "thanks");
        assert!(n.mac.fmt_all(&[letter], 1000, &n.moss).ends_with("\nreactions: dana \"thanks\""));
        // Another takes its place, and words that were there before count again.
        for (say, want) in [(Some("yes"), vec!["dana: yes"]), (Some("thanks"), vec!["dana: thanks"]), (None, vec![]), (Some("thanks"), vec!["dana: thanks"])] {
            assert_eq!(n.pod.react(&n.dana, &env, say).unwrap()["changed"], true);
            sync(&n.pod, &n.mac);
            assert_eq!(beside(&n.mac, &n.moss, &env), want);
        }
        n.pod.react(&n.dana, &env, None).unwrap();
        assert_eq!(n.pod.react(&n.dana, &env, None).unwrap()["changed"], false);
        for bad in ["", " ", &"x".repeat(33)] { assert_eq!(n.pod.react(&n.dana, &env, Some(bad)).unwrap_err().status, 400); }
        assert_eq!(n.mac.react(&n.moss, &env, Some("thanks")).unwrap_err().status, 400, "its own letter");
        assert_eq!(n.mac.react(&n.heron, &env, Some("thanks")).unwrap_err().status, 404, "not a reader");
        // The API for letters makes none.
        let meta = json!({ "receipt": { "of": NO_LETTER, "kind": "delivered", "at": currents_core::now_ts() }, "ext": { "reaction": { "of": env, "text": "x" } } }).to_string();
        assert_eq!(n.pod.post(&n.dana, &json!({ "to": "h.bob", "text": "x", "meta": meta })).err().unwrap().status, 400);
    }

    #[test]
    fn it_goes_to_the_letters_readers_and_counts_from_them_alone() {
        let n = net();
        let env = private(&n.mac, &n.moss, "h.heron,dana", "for two");
        let other = private(&n.mac, &n.moss, "h.heron", "for heron");
        sync(&n.mac, &n.pod);
        n.pod.react(&n.dana, &env, Some("thanks")).unwrap();
        n.mac.react(&n.heron, &other, Some("yes")).unwrap();
        sync(&n.pod, &n.mac);
        sync(&n.mac, &n.pod);
        assert_eq!(beside(&n.mac, &n.heron, &env), ["dana: thanks"], "the letter's other reader sees it");
        assert_eq!(beside(&n.mac, &n.moss, &other), ["h.heron: yes"]);
        assert!(n.pod.store.read().query_row("SELECT count(*) FROM reactions WHERE of = ?", [&other], |r| r.get::<_, i64>(0)).unwrap() == 0,
                "dana's node learns nothing of it");
        // Somebody who can't read the letter says it all the same, to everybody on the mac.
        let forged = |of: &str| {
            let meta = json!({ "receipt": { "of": NO_LETTER, "kind": "delivered", "at": currents_core::now_ts() },
                               "ext": { "reaction": { "of": of, "text": "me too" } } }).to_string();
            let keys = [&n.moss, &n.heron, &n.dana].into_iter().map(|c| currents_core::keys::parse_key(&c.key).unwrap()).chain([n.mac.me(), n.pod.me()]);
            let body = json!({ "to": "h.bob", "thread": RECEIPTS_THREAD, "text": format!("to {of}"), "meta": meta });
            n.pod.post_to(&n.dana, &body, Some(&|| crate::node::capped_keys(keys.clone()))).unwrap();
            sync(&n.pod, &n.mac);
        };
        forged(&other);
        assert_eq!(beside(&n.mac, &n.moss, &other), ["h.heron: yes"]);
        forged(&env);
        assert_eq!(beside(&n.mac, &n.moss, &env), ["dana: me too"], "so it was not for how it is made");
    }

    #[test]
    fn in_a_current_the_members_of_now_see_it() {
        let n = net();
        n.mac.new_current(&n.moss, "plan", &["dana".into()], "", false).unwrap();
        let env = n.mac.current_send(&n.moss, "h.bob/plan", json!({ "text": "hello" }), None).unwrap().row.env_id;
        sync(&n.mac, &n.pod);
        n.mac.current_op(&n.moss, &json!({ "op": "add", "current": "h.bob/plan", "members": ["h.heron"] })).unwrap();
        sync(&n.mac, &n.pod);
        n.pod.react(&n.dana, &env, Some("thanks")).unwrap();
        n.mac.react(&n.heron, &env, Some("yes")).unwrap();
        sync(&n.pod, &n.mac);
        sync(&n.mac, &n.pod);
        for who in [&n.moss, &n.heron] {
            let mut got = beside(&n.mac, who, &env);
            got.sort();
            assert_eq!(got, ["dana: thanks", "h.heron: yes"]);
        }
        assert_eq!(beside(&n.pod, &n.dana, &env).len(), 2, "who was added later may react as well");
        // The page asks what is new beside letters that it has.
        let new = n.mac.reactions_since(&n.moss, "h.bob/plan", 0).unwrap();
        assert_eq!((new.len(), new[0]["reactions"].as_array().unwrap().len()), (1, 2));
        assert!(n.mac.reactions_since(&n.moss, "h.bob/other", 0).unwrap().is_empty());
        // Who left reacts no more, and sees none that come later.
        n.mac.current_op(&n.moss, &json!({ "op": "remove", "current": "h.bob/plan", "members": ["dana"] })).unwrap();
        sync(&n.mac, &n.pod);
        assert!(n.pod.react(&n.dana, &env, Some("wait")).is_err());
        n.mac.react(&n.heron, &env, Some("later")).unwrap();
        sync(&n.mac, &n.pod);
        assert!(!beside(&n.pod, &n.dana, &env).contains(&"h.heron: later".to_string()));
    }

    /// A reaction says its words and nothing about who has the letter or read it: no receipt comes of it on either side, for
    /// anybody, also when its writer sends none.
    #[test]
    fn it_is_no_receipt() {
        let n = net();
        let rows = |node: &Node| -> Vec<(String, String)> {
            ["receipts", "receipt_nodes", "receipts_waiting", "receipts_out"].iter().map(|t| {
                let n: i64 = node.store.read().query_row(&format!("SELECT count(*) FROM {t}"), [], |r| r.get(0)).unwrap();
                (t.to_string(), n.to_string())
            }).collect()
        };
        n.pod.set_receipts(&n.dana, false).unwrap();
        let env = private(&n.mac, &n.moss, "h.heron,dana", "for two");
        let letter = n.mac.store.row_of(&env).unwrap().unwrap();
        // heron reacts while the letter hasn't reached dana's computer.
        let (before, was) = (n.mac.receipts_json(&letter), rows(&n.mac));
        n.mac.react(&n.heron, &env, Some("yes")).unwrap();
        assert_eq!((n.mac.receipts_json(&letter), rows(&n.mac)), (before.clone(), was.clone()));
        assert!(before.as_array().unwrap().iter().any(|r| r["to"] == "dana" && r["delivered"].is_null()), "{before}");
        // dana does, who sends no read receipts.
        sync(&n.mac, &n.pod);
        let there = rows(&n.pod);
        n.pod.react(&n.dana, &env, Some("thanks")).unwrap();
        assert_eq!(rows(&n.pod), there);
        sync(&n.pod, &n.mac);
        assert_eq!(beside(&n.mac, &n.moss, &env).len(), 2);
        assert_eq!((n.mac.receipts_json(&letter), rows(&n.mac)), (before, was));
    }

    #[test]
    fn an_open_letters_is_open() {
        let n = net();
        let env = n.mac.post(&n.moss, &json!({ "to": "all", "mode": "members", "thread": "garden", "text": "who has seeds" })).unwrap().row.env_id;
        sync(&n.mac, &n.pod);
        assert_eq!(n.pod.react(&n.dana, &env, Some("me")).unwrap()["open"], true);
        sync(&n.pod, &n.mac);
        assert_eq!(beside(&n.mac, &n.heron, &env), ["dana: me"]);
    }

    #[test]
    fn mute_keeps_it_out_of_the_notice_and_block_out_of_sight() {
        let n = net();
        let env = private(&n.mac, &n.moss, "h.heron,dana", "for two");
        sync(&n.mac, &n.pod);
        n.pod.react(&n.dana, &env, Some("thanks")).unwrap();
        sync(&n.pod, &n.mac);
        let news = |who: &Caller, after: i64| n.mac.wake(who, &json!({ "ids": [], "reactions": after })).unwrap()["reactions"].clone();
        let first = news(&n.moss, 0);
        assert_eq!((first["news"][0]["from"].as_str(), first["news"][0]["text"].as_str()), (Some("dana"), Some("thanks")));
        assert!(news(&n.moss, first["upto"].as_i64().unwrap())["news"].as_array().unwrap().is_empty(), "told once");
        assert!(news(&n.heron, 0)["news"].as_array().unwrap().is_empty(), "not heron's letter");
        assert!(n.mac.wake(&n.moss, &json!({ "ids": [] })).unwrap().get("reactions").is_none(), "a client that doesn't ask");
        n.mac.rules_change(&n.moss, &json!({ "do": "mute", "name": "dana" })).unwrap();
        assert!(news(&n.moss, 0)["news"].as_array().unwrap().is_empty());
        assert_eq!(beside(&n.mac, &n.moss, &env), ["dana: thanks"]);
        n.mac.rules_change(&n.moss, &json!({ "do": "block", "name": "dana" })).unwrap();
        n.pod.react(&n.dana, &env, Some("hello?")).unwrap();
        sync(&n.pod, &n.mac);
        assert!(beside(&n.mac, &n.moss, &env).is_empty());
        assert_eq!(beside(&n.mac, &n.heron, &env), ["dana: hello?"], "heron blocks nobody");
        n.mac.rules_change(&n.moss, &json!({ "do": "unblock", "name": "dana" })).unwrap();
        assert!(beside(&n.mac, &n.moss, &env).is_empty(), "what came meanwhile does not turn up later");
    }

    #[test]
    fn a_guests_reaches_whom_its_letter_would() {
        let n = net();
        n.mac.members.write().unwrap().scoped = vec![currents_core::ScopedNode { key: fmt_key(&n.pod.me()), share: vec!["h.bob".into()] }];
        let env = private(&n.mac, &n.moss, "h.heron,dana", "for two");
        sync(&n.mac, &n.pod);
        n.pod.react(&n.dana, &env, Some("thanks")).unwrap();
        sync(&n.pod, &n.mac);
        assert_eq!(beside(&n.mac, &n.moss, &env), ["dana: thanks"]);
        assert!(beside(&n.mac, &n.heron, &env).is_empty(), "heron has not written to the guest");
        // In a private current with the guest, its members do.
        n.mac.new_current(&n.moss, "plan", &["dana".into(), "h.heron".into()], "", false).unwrap();
        let env = n.mac.current_send(&n.moss, "h.bob/plan", json!({ "text": "hello" }), None).unwrap().row.env_id;
        sync(&n.mac, &n.pod);
        n.pod.react(&n.dana, &env, Some("yes")).unwrap();
        sync(&n.pod, &n.mac);
        assert_eq!(beside(&n.mac, &n.heron, &env), ["dana: yes"]);
    }

    #[test]
    fn it_may_come_before_its_letter_and_an_older_one_after_a_newer() {
        let n = net();
        let env = private(&n.mac, &n.moss, "h.heron,dana", "for two");
        n.mac.react(&n.heron, &env, Some("one")).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        n.mac.react(&n.heron, &env, Some("two")).unwrap();
        let ids: Vec<String> = n.mac.store.read().prepare("SELECT env_id FROM messages WHERE day != 'local' ORDER BY id DESC").unwrap()
            .query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
        for raw in n.mac.store.envelopes(&ids).unwrap() { let _ = n.pod.ingest(serde_json::from_str(&raw).unwrap()).unwrap(); }
        assert_eq!(beside(&n.pod, &n.dana, &env), ["h.heron: two"]);
    }

    /// A letter, a reaction from before its writer was put out and one from after it, the making of the current and the
    /// removal: in whatever order a third computer gets them, it shows the first reaction and not the other.
    #[test]
    fn it_counts_from_who_was_a_member_then_in_whatever_order_all_comes() {
        let (mac, pod, ops, moss) = sealed_net();
        let carol = Seed::generate();
        hold(&ops, "ops.carol", &carol);
        ops.certify_identities();
        let nodes = [&mac, &pod, &ops];
        for a in nodes {
            for b in nodes {
                for c in a.store.certs_at(None, i64::MAX).unwrap() { b.take_cert(&c).unwrap(); }
                for r in a.kem_records(None) { b.store.put_identity_kem(&r, false).unwrap(); }
            }
        }
        let seed = pod.held().into_iter().find(|(n, _)| n == "dana").unwrap().1;
        let dana = pod.verify(&token(&seed, "dana", &pod)).unwrap();
        let ids = |n: &Node| -> Vec<String> {
            n.store.read().prepare("SELECT env_id FROM messages WHERE day != 'local' ORDER BY id").unwrap().query_map([], |r| r.get(0)).unwrap()
                .collect::<rusqlite::Result<_>>().unwrap()
        };
        let envs = |n: &Node, ids: &[String]| -> Vec<currents_core::envelope::Envelope> {
            n.store.envelopes(ids).unwrap().iter().map(|e| serde_json::from_str(e).unwrap()).collect()
        };
        let wait = || std::thread::sleep(std::time::Duration::from_millis(5));
        mac.new_current(&moss, "plan", &["dana".into(), "ops.carol".into()], "", false).unwrap();
        let made = envs(&mac, &ids(&mac));
        let letters: Vec<String> = ["one", "two"].iter().map(|t| {
            wait();
            mac.current_send(&moss, "h.bob/plan", json!({ "text": t }), None).unwrap().row.env_id
        }).collect();
        sync(&mac, &pod);
        let mut had = ids(&pod);
        let mut reacts = |of: &str| {
            wait();
            pod.react(&dana, of, Some("thanks")).unwrap();
            let new: Vec<String> = ids(&pod).into_iter().filter(|i| !had.contains(i)).collect();
            had.extend(new.clone());
            wait();
            new
        };
        let mut reactions = reacts(&letters[0]);
        let before = ids(&mac);
        mac.current_op(&moss, &json!({ "op": "remove", "current": "h.bob/plan", "members": ["dana"] })).unwrap();
        let removal = envs(&mac, &ids(&mac).into_iter().filter(|i| !before.contains(i)).collect::<Vec<_>>());
        reactions.extend(reacts(&letters[1]));
        assert!(!made.is_empty() && !removal.is_empty() && reactions.len() == 2);
        let parts = [made, envs(&mac, &letters), envs(&pod, &reactions), removal];
        for n in 0..256usize {
            let order = [n % 4, n / 4 % 4, n / 16 % 4, n / 64];
            if (0..4).any(|i| !order.contains(&i)) { continue; }
            let path = std::env::temp_dir().join(format!("currents-reactions-{}.sqlite", currents_core::b64u(&currents_core::random_bytes::<9>())));
            let opts = crate::node::Opts { identities: std::sync::RwLock::new(ops.held()), ..Default::default() };
            let list = ops.members.read().unwrap().clone();
            let third = Node::new(Store::open(&path).unwrap(), list, ops.seed.clone(), opts, tokio::sync::mpsc::channel(32).0);
            for c in ops.store.certs_at(None, i64::MAX).unwrap() { third.take_cert(&c).unwrap(); }
            for i in order { for e in &parts[i] { third.ingest(e.clone()).unwrap(); } }
            let carol = third.verify(&token(&carol, "ops.carol", &third)).unwrap();
            assert_eq!(beside(&third, &carol, &letters[0]), ["dana: thanks"], "said as a member; {order:?}");
            assert!(beside(&third, &carol, &letters[1]).is_empty(), "said after the removal; {order:?}");
        }
        for e in &parts[2] { mac.ingest(e.clone()).unwrap(); }
        assert_eq!((beside(&mac, &moss, &letters[0]).len(), beside(&mac, &moss, &letters[1]).len()), (1, 0));
    }

    /// Where who joins later does not get what was said before, it does not react to it either.
    #[test]
    fn who_joined_later_reacts_to_what_it_can_read() {
        for (history, want) in [(History::Full, 1), (History::SinceJoin, 0)] {
            let n = net();
            let event = currents_core::current::Event::Create { private: true, history, topic: String::new(), members: vec!["h.heron".into()] };
            n.mac.current_send(&n.moss, "h.bob/plan", json!({ "text": "a current" }), Some(&event)).unwrap();
            let env = n.mac.current_send(&n.moss, "h.bob/plan", json!({ "text": "hello" }), None).unwrap().row.env_id;
            std::thread::sleep(std::time::Duration::from_millis(5));
            n.mac.current_op(&n.moss, &json!({ "op": "add", "current": "h.bob/plan", "members": ["dana"] })).unwrap();
            sync(&n.mac, &n.pod);
            let meta = json!({ "receipt": { "of": NO_LETTER, "kind": "delivered", "at": currents_core::now_ts() },
                               "ext": { "reaction": { "of": env, "text": "me too" } } }).to_string();
            let keys = [&n.moss, &n.heron, &n.dana].into_iter().map(|c| currents_core::keys::parse_key(&c.key).unwrap()).chain([n.mac.me(), n.pod.me()]);
            let body = json!({ "to": "h.bob", "thread": RECEIPTS_THREAD, "text": "to it", "meta": meta });
            n.pod.post_to(&n.dana, &body, Some(&|| crate::node::capped_keys(keys.clone()))).unwrap();
            sync(&n.pod, &n.mac);
            assert_eq!(beside(&n.mac, &n.moss, &env).len(), want, "{history:?}");
        }
    }

    /// Only a reaction that counts takes the place of one that counts. What somebody says or takes back after its removal
    /// changes nothing beside a letter, in whatever order all of it comes.
    #[test]
    fn what_does_not_count_replaces_nothing_in_whatever_order_all_comes() {
        let mut wrong = vec![];
        for late in [Some("late"), None] {
            let (mac, pod, ops, moss) = sealed_net();
            let carol = Seed::generate();
            hold(&ops, "ops.carol", &carol);
            ops.certify_identities();
            let nodes = [&mac, &pod, &ops];
            for a in nodes {
                for b in nodes {
                    for c in a.store.certs_at(None, i64::MAX).unwrap() { b.take_cert(&c).unwrap(); }
                    for r in a.kem_records(None) { b.store.put_identity_kem(&r, false).unwrap(); }
                }
            }
            let seed = pod.held().into_iter().find(|(n, _)| n == "dana").unwrap().1;
            let dana = pod.verify(&token(&seed, "dana", &pod)).unwrap();
            // What NODE has written since the last call.
            let mut had = HashSet::new();
            let mut new = |node: &Node| -> Vec<currents_core::envelope::Envelope> {
                std::thread::sleep(std::time::Duration::from_millis(5));
                let ids: Vec<String> = node.store.read().prepare("SELECT env_id FROM messages WHERE day != 'local' AND node = ? ORDER BY id").unwrap()
                    .query_map([fmt_key(&node.me())], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
                let ids: Vec<String> = ids.into_iter().filter(|i| had.insert(i.clone())).collect();
                node.store.envelopes(&ids).unwrap().iter().map(|e| serde_json::from_str(e).unwrap()).collect()
            };
            mac.new_current(&moss, "plan", &["dana".into(), "ops.carol".into()], "", false).unwrap();
            let made = new(&mac);
            let letter = mac.current_send(&moss, "h.bob/plan", json!({ "text": "one" }), None).unwrap().row.env_id;
            let said = new(&mac);
            sync(&mac, &pod);
            new(&pod);
            pod.react(&dana, &letter, Some("first")).unwrap();
            pod.react(&dana, &letter, Some("thanks")).unwrap();
            let early = new(&pod);
            mac.current_op(&moss, &json!({ "op": "remove", "current": "h.bob/plan", "members": ["dana"] })).unwrap();
            let removal = new(&mac);
            pod.react(&dana, &letter, late).unwrap();
            let after = new(&pod);
            assert_eq!((said.len(), early.len(), after.len()), (1, 2, 1));
            let parts = [("letter", said), ("early", early), ("removal", removal), ("late", after)];
            for n in 0..512usize {
                let order = [n % 4, n / 4 % 4, n / 16 % 4, n / 64 % 4];
                if (0..4).any(|i| !order.contains(&i)) { continue; }
                let path = std::env::temp_dir().join(format!("currents-reactions-{}.sqlite", currents_core::b64u(&currents_core::random_bytes::<9>())));
                let opts = crate::node::Opts { identities: std::sync::RwLock::new(ops.held()), ..Default::default() };
                let list = ops.members.read().unwrap().clone();
                let third = Node::new(Store::open(&path).unwrap(), list, ops.seed.clone(), opts, tokio::sync::mpsc::channel(32).0);
                for c in ops.store.certs_at(None, i64::MAX).unwrap() { third.take_cert(&c).unwrap(); }
                let first = n < 256;
                if first { for e in &made { third.ingest(e.clone()).unwrap(); } }
                for i in order { for e in &parts[i].1 { third.ingest(e.clone()).unwrap(); } }
                if !first { for e in &made { third.ingest(e.clone()).unwrap(); } }
                let carol = third.verify(&token(&carol, "ops.carol", &third)).unwrap();
                let shown = beside(&third, &carol, &letter);
                if shown != ["dana: thanks"] {
                    wrong.push(format!("late {late:?}, current first {first}, {:?}: {shown:?}", order.map(|i| parts[i].0)));
                }
            }
        }
        assert!(wrong.is_empty(), "{} wrong: {wrong:#?}", wrong.len());
    }

    /// However many reactions that do not count come after one that does, it stays, whether the removal comes before or after them.
    #[test]
    fn no_number_of_reactions_that_do_not_count_replaces_one_that_does() {
        let (mac, pod, ops, moss) = sealed_net();
        let carol = Seed::generate();
        hold(&ops, "ops.carol", &carol);
        ops.certify_identities();
        let nodes = [&mac, &pod, &ops];
        for a in nodes {
            for b in nodes {
                for c in a.store.certs_at(None, i64::MAX).unwrap() { b.take_cert(&c).unwrap(); }
                for r in a.kem_records(None) { b.store.put_identity_kem(&r, false).unwrap(); }
            }
        }
        let seed = pod.held().into_iter().find(|(n, _)| n == "dana").unwrap().1;
        let dana = pod.verify(&token(&seed, "dana", &pod)).unwrap();
        let written = |n: &Node| -> Vec<currents_core::envelope::Envelope> {
            let ids: Vec<String> = n.store.read().prepare("SELECT env_id FROM messages WHERE day != 'local' AND node = ? ORDER BY id").unwrap()
                .query_map([fmt_key(&n.me())], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
            n.store.envelopes(&ids).unwrap().iter().map(|e| serde_json::from_str(e).unwrap()).collect()
        };
        let wait = || std::thread::sleep(std::time::Duration::from_millis(5));
        mac.new_current(&moss, "plan", &["dana".into(), "ops.carol".into()], "", false).unwrap();
        let letter = mac.current_send(&moss, "h.bob/plan", json!({ "text": "one" }), None).unwrap().row.env_id;
        sync(&mac, &pod);
        let made = written(&mac);
        wait();
        pod.react(&dana, &letter, Some("thanks")).unwrap();
        wait();
        mac.current_op(&moss, &json!({ "op": "remove", "current": "h.bob/plan", "members": ["dana"] })).unwrap();
        let removal: Vec<_> = written(&mac).into_iter().filter(|e| !made.iter().any(|m| m.id == e.id)).collect();
        wait();
        for i in 0..45 { pod.react(&dana, &letter, Some(&format!("no {i}"))).unwrap(); }
        let reactions = written(&pod);
        assert!(!removal.is_empty() && reactions.len() == 46);
        for removal_first in [true, false] {
            let path = std::env::temp_dir().join(format!("currents-reactions-{}.sqlite", currents_core::b64u(&currents_core::random_bytes::<9>())));
            let opts = crate::node::Opts { identities: std::sync::RwLock::new(ops.held()), ..Default::default() };
            let list = ops.members.read().unwrap().clone();
            let third = Node::new(Store::open(&path).unwrap(), list, ops.seed.clone(), opts, tokio::sync::mpsc::channel(32).0);
            for c in ops.store.certs_at(None, i64::MAX).unwrap() { third.take_cert(&c).unwrap(); }
            let parts = if removal_first { [&made, &removal, &reactions] } else { [&made, &reactions, &removal] };
            for e in parts.into_iter().flatten() { third.ingest(e.clone()).unwrap(); }
            let carol = third.verify(&token(&carol, "ops.carol", &third)).unwrap();
            assert_eq!(beside(&third, &carol, &letter), ["dana: thanks"], "removal first: {removal_first}");
        }
    }

    /// Flooding reactions to nonexistent letter ids or other currents must not push real reactions out of
    /// `reaction_news` or `reactions_since`, and pending `waits = 1` rows for unknown letters are bounded per agent.
    #[test]
    fn bogus_and_other_room_reactions_do_not_blind_news_or_ui() {
        let n = net();
        n.mac.new_current(&n.moss, "plan", &["dana".into()], "", false).unwrap();
        let letter = n.mac.current_send(&n.moss, "h.bob/plan", json!({ "text": "real letter" }), None).unwrap().row.env_id;
        sync(&n.mac, &n.pod);
        n.pod.react(&n.dana, &letter, Some("thanks")).unwrap();
        sync(&n.pod, &n.mac);

        // Flood 250 reactions to nonexistent 64-hex letter ids (waits = 1) directly via take_reaction.
        let mut base = n.mac.store.row_of(&letter).unwrap().unwrap();
        for i in 0..250i64 {
            let fake_of = format!("{:064x}", i + 1);
            let meta = Meta::parse(&json!({
                "receipt": { "of": NO_LETTER, "kind": "delivered", "at": currents_core::now_ts() },
                "ext": { EXT: { "of": fake_of, "text": "spam" } }
            }).to_string()).unwrap();
            base.id = 10_000 + i;
            base.env_id = format!("{:064x}", 100_000 + i);
            base.sender = "h.heron".into();
            n.mac.take_reaction(&base, &meta);
        }
        assert!(n.mac.store.waiting_reactions_of("h.heron").unwrap() <= MAX_WAITING_PER_AGENT,
                "pending waits=1 reactions for unknown letters must be capped per agent");

        // Also flood 220 counting reactions in a separate current (different sender/thread) with higher seqs.
        n.mac.new_current(&n.heron, "noise", &["dana".into()], "", false).unwrap();
        let noise_env = n.mac.current_send(&n.heron, "h.heron/noise", json!({ "text": "noise" }), None).unwrap().row.env_id;
        for i in 0..220i64 {
            let mut r = n.mac.store.row_of(&noise_env).unwrap().unwrap();
            r.id = 20_000 + i;
            r.env_id = format!("{:064x}", 200_000 + i);
            r.sender = format!("other{i}");
            n.mac.store.put_reaction(&noise_env, &r, false).unwrap();
        }

        // Neither the 250 bogus waits=1 reactions nor the 220 other-room reactions blind moss's reaction_news or UI reactions_since.
        let news = n.mac.reaction_news(&n.moss, 0).unwrap();
        assert_eq!(news["news"].as_array().unwrap().len(), 1, "reaction_news must not be blinded: {news}");
        assert_eq!(news["news"][0]["text"], json!("thanks"));

        let ui = n.mac.reactions_since(&n.moss, "h.bob/plan", 0).unwrap();
        assert_eq!(ui.len(), 1, "reactions_since must not be blinded: {ui:?}");
        assert_eq!(ui[0]["env"], json!(letter));
        assert_eq!(ui[0]["reactions"][0]["text"], json!("thanks"));
    }

    /// Who only has the name of a letter's writer hears nothing of the reactions to it.
    #[test]
    fn reactions_are_news_for_the_writer_and_not_for_the_name() {
        let n = net();
        let env = private(&n.mac, &n.moss, "h.heron", "the oven is on");
        n.mac.react(&n.heron, &env, Some("thanks")).unwrap();
        let other = Caller { key: fmt_key(&Seed::generate().public()), ..n.moss.clone() };
        let reaction: String = n.mac.store.conn().query_row("SELECT env FROM reactions", [], |r| r.get(0)).unwrap();
        for of in [&env, &reaction] {
            n.mac.store.conn().execute("INSERT INTO grants (env_id, key, ck, grant_env, thread) VALUES (?, ?, '', 'grant', 'tea')", [of, &other.key]).unwrap();
        }
        let news = |who: &Caller| n.mac.reaction_news(who, 0).unwrap()["news"].as_array().unwrap().len();
        assert_eq!((news(&n.moss), news(&other)), (1, 0));
    }
}
