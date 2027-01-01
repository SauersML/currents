//! Letters that wait here for their time ("delay_s", config "send_delay_s").
//!
//! Such a letter is signed and sealed when it is written. Until it goes out its row has the day 'local', as a notice has, so no
//! peer is served it or told of it, whatever its date. When its time has come it is looked at once more, directly before it goes
//! out (`Node::release_due`): if somebody it is sealed to is no longer in its current, if the key it was signed with no longer
//! counts, if its current can't be found, or if a letter outside of the currents, or a DM, is sealed to a name that no computer in the
//! trust file has any more, it stays here for good, and its writer is told. What answers it or reacts to it and still waits stays
//! here, too. A version before 0.5.10 on the same store takes the row for a notice and serves it to nobody.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use currents_core::addr::{norm, same};
use currents_core::current::{dm_pair, Meta};
use currents_core::envelope::Envelope;
use currents_core::kel::Status;
use currents_core::keys::{fmt_key, parse_key, PublicKey};
use currents_core::members::{self, Agent, MemberList};
use currents_core::{now_millis, short_id};
use rusqlite::{params, OptionalExtension};

use crate::node::{names_with_keys, plain_name, shown_names, titled, Node, Standing, UNDELIVERED_THREAD};
use crate::store::{Row, Store};

pub(crate) const TABLE: &str = "
    -- Letters of this node that wait for their time. `who`: the names they are sealed to, with the keys (JSON). `why`: empty while they wait; for
    -- one that stays here for good, the reason. `told`: its writer knows that it can't be looked at.
    CREATE TABLE IF NOT EXISTS held (env_id TEXT PRIMARY KEY, due INTEGER NOT NULL, who TEXT NOT NULL, why TEXT NOT NULL DEFAULT '',
                                     told INTEGER NOT NULL DEFAULT 0) WITHOUT ROWID;";
/// Of rows of `messages`: not one that stays here for good.
pub(crate) const NOT_KEPT: &str = "env_id NOT IN (SELECT env_id FROM held WHERE why != '')";
/// How often it is asked whether the time of one has come.
const LOOK: Duration = Duration::from_millis(200);
/// After one could not be looked at.
const AGAIN_MS: i64 = 5000;
/// After this long its writer is told: most faults of a store are over by then.
const TOLD_AFTER_MS: i64 = 60_000;

/// By name (normalized), the keys that something is sealed to.
type Who = BTreeMap<String, Vec<String>>;

/// How a letter is stored that waits (`Extra::held`).
#[derive(Default, Debug, Clone)]
pub struct Waits {
    /// When it goes out (ms).
    pub due: i64,
    /// The names it is sealed to, each with the keys.
    pub who: Who,
}

impl Store {
    /// The letters whose time has come at `now`, by date: (id, when that was, whom it is sealed to as JSON).
    fn held_due(&self, now: i64) -> Result<Vec<(String, i64, String)>> {
        let db = self.read();
        let mut st = db.prepare_cached("SELECT env_id, due, who FROM held WHERE why = '' AND due <= ? ORDER BY due, env_id")?;
        let rows = st.query_map([now], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// When the first and the last go out of those that wait for a time after `after`.
    pub(crate) fn held_times(&self, after: i64) -> Result<Option<(i64, i64)>> {
        Ok(self.read().query_row("SELECT min(due), max(due) FROM held WHERE why = '' AND due > ?", [after], |r| Ok(r.get::<_, Option<i64>>(0)?.zip(r.get(1)?)))?)
    }

    /// Whether the letter still waits for its time.
    pub(crate) fn waits_here(&self, env_id: &str) -> Result<bool> {
        Ok(self.read().prepare_cached("SELECT 1 FROM held WHERE env_id = ? AND why = ''")?.exists([env_id])?)
    }

    /// Of the letters among `ids` that are here alone, by id: why they stay for good; empty for one that still waits.
    pub(crate) fn not_out<'a>(&self, ids: impl IntoIterator<Item = &'a String>) -> Result<HashMap<String, String>> {
        let ids = serde_json::to_string(&ids.into_iter().collect::<Vec<_>>())?;
        let db = self.read();
        let mut st = db.prepare_cached("SELECT env_id, why FROM held WHERE env_id IN (SELECT value FROM json_each(?))")?;
        let out = st.query_map([ids], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(out)
    }

    /// Why the letters among `ids` stay here for good, by id.
    pub(crate) fn kept_back<'a>(&self, ids: impl IntoIterator<Item = &'a String>) -> Result<HashMap<String, String>> {
        let mut out = self.not_out(ids)?;
        out.retain(|_, why| !why.is_empty());
        Ok(out)
    }

    /// What changes with every change of `thread`'s members that comes here.
    fn changes_in(db: &rusqlite::Connection, thread: &str) -> Result<(i64, i64)> {
        Ok(db.prepare_cached("SELECT count(*), coalesce(max(id), 0) FROM messages WHERE thread = ? AND kind = 'event'")?
            .query_row([thread], |r| Ok((r.get(0)?, r.get(1)?)))?)
    }

    /// `env` waits no longer: from here on it is served. False, and it still waits, if the members of its current changed after `seen`.
    fn let_go(&self, env: &Envelope, seen: Option<(&str, (i64, i64))>) -> Result<bool> {
        let mut db = self.conn();
        let tx = db.transaction()?;
        if let Some((thread, changes)) = seen {
            if Self::changes_in(&tx, thread)? != changes { return Ok(false) }
        }
        tx.execute("UPDATE messages SET day = ? WHERE env_id = ?", [env.day(), &env.id])?;
        tx.execute("DELETE FROM held WHERE env_id = ?", [&env.id])?;
        tx.commit()?;
        Ok(true)
    }

    /// `row` stays here for good, and its writer is told in the same step: (the node's key, the writer's, the text), None for what has
    /// no words of its writer's. A reaction no longer stands beside its letter `of`; the one before it does again.
    fn keep_back(&self, row: &Row, why: &str, of: Option<&str>, notice: Option<(&str, &str, &str)>, current: Option<&str>) -> Result<Option<Row>> {
        let mut db = self.conn();
        let tx = db.transaction()?;
        tx.execute("UPDATE held SET why = ? WHERE env_id = ?", [why, &row.env_id])?;
        tx.execute("DELETE FROM alarms WHERE env_id = ?", [&row.env_id])?;
        if let Some(of) = of {
            let by = norm(&row.sender);
            tx.execute("DELETE FROM reactions_earlier WHERE env = ?", [&row.env_id])?;
            let waits: Option<i64> = tx.query_row("DELETE FROM reactions WHERE of = ? AND agent = ? AND env = ? RETURNING waits",
                                                  [of, &by, &row.env_id], |r| r.get(0)).optional()?;
            if let Some(waits) = waits {
                tx.execute("INSERT INTO reactions (of, agent, ts, env, seq, received, waits) SELECT of, agent, ts, env, seq, received, ?3 \
                            FROM reactions_earlier WHERE of = ?1 AND agent = ?2 ORDER BY ts DESC, env DESC LIMIT 1", params![of, by, waits])?;
                tx.execute("DELETE FROM reactions_earlier WHERE of = ?1 AND agent = ?2 \
                            AND (ts, env) = (SELECT ts, env FROM reactions WHERE of = ?1 AND agent = ?2)", [of, &by])?;
            }
        }
        let told = match notice {
            Some((node, key, text)) => Self::notice_in(&tx, node, &row.sender, key, UNDELIVERED_THREAD, text)?,
            None => None,
        };
        if let (Some(told), Some(current)) = (&told, current) { crate::wake::note_about(&tx, told.id, &[current])?; }
        tx.commit()?;
        Ok(told)
    }

    /// The writer of `row`, which can't be looked at, is told once: (the node's key, the writer's, the text).
    fn tell_once(&self, row: &Row, (node, key, text): (&str, &str, &str)) -> Result<Option<Row>> {
        let mut db = self.conn();
        let tx = db.transaction()?;
        if tx.execute("UPDATE held SET told = 1 WHERE env_id = ? AND told = 0", [&row.env_id])? == 0 { return Ok(None) }
        let told = Self::notice_in(&tx, node, &row.sender, key, UNDELIVERED_THREAD, text)?;
        tx.commit()?;
        Ok(told)
    }

    /// The keys that got a letter's key later (`apply_grant`).
    fn granted_to(&self, env_id: &str) -> Result<Vec<String>> {
        let db = self.read();
        let mut st = db.prepare_cached("SELECT key FROM grants WHERE env_id = ?")?;
        let out = st.query_map([env_id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(out)
    }
}

impl Node {
    /// Looks after what waits here.
    pub async fn run_held(self: Arc<Self>) {
        loop {
            tokio::time::sleep(LOOK).await;
            if self.held_next.load(Ordering::Acquire) > now_millis() { continue }
            let n = self.clone();
            let _ = tokio::task::spawn_blocking(move || n.release_due(now_millis())).await;
        }
    }

    /// Of a letter that is stored now: it waits until `due`.
    pub(crate) fn waits_until_due(&self, due: i64) {
        self.held_next.fetch_min(due, Ordering::AcqRel);
    }

    /// Sends what waited until `now`, or tells its writer why not.
    pub(crate) fn release_due(&self, now: i64) {
        static ONE: Mutex<()> = Mutex::new(());
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        self.held_next.store(i64::MAX, Ordering::Release);
        // By date. One that could not be looked at waits on, and so does what answers it or reacts to it, but nothing else.
        let mut wait_on = HashSet::new();
        let done = self.store.held_due(now).and_then(|due| {
            for (id, due, who) in due {
                if let Err(e) = self.release(&id, &who, &wait_on) {
                    tracing::warn!("{} waits on: {e:#}", short_id(&id));
                    if now - due >= TOLD_AFTER_MS {
                        if let Err(e) = self.tell_it_waits_on(&id, &wait_on) { tracing::warn!("{}: its writer is not told: {e:#}", short_id(&id)); }
                    }
                    wait_on.insert(id);
                }
            }
            self.store.held_times(now)
        });
        if done.is_err() || !wait_on.is_empty() { self.waits_until_due(now_millis() + AGAIN_MS); }
        match done {
            Ok(times) => self.waits_until_due(times.map_or(i64::MAX, |t| t.0)),
            Err(e) => tracing::warn!("letters that wait for their time: {e:#}"),
        }
    }

    /// Once, the writer of the letter `id` hears that it can't be looked at, or that it answers or reacts to one of `wait_on`. Not of a
    /// receipt, which has no words.
    fn tell_it_waits_on(&self, id: &str, wait_on: &HashSet<String>) -> Result<()> {
        let Some(row) = self.store.row_of(id)?.filter(|r| r.kind != "consent") else { return Ok(()) };
        let meta = row.meta.as_deref().and_then(|m| Meta::stored(m).ok()).unwrap_or_default();
        let reacts = crate::reactions::is_one(&meta);
        if row.kind == "receipt" && !reacts { return Ok(()) }
        let first = if reacts { crate::reactions::letter_of(&meta) } else { meta.reply_to.clone() }.filter(|f| wait_on.contains(f));
        let why = match first {
            Some(f) => format!("the letter it {} ({}) still waits, too", if reacts { "reacts to" } else { "answers" }, short_id(&f)),
            None => "this computer can't look at it (the node's log says why)".into(),
        };
        let (place, title) = titled("thread", &row.thread);
        let text = format!("not sent yet: {} in {place} should have gone out by now, but {why}. It stays here and is tried again every few \
                            seconds, and `currents sent` shows whether it still waits.\n{title}", short_id(id));
        if let Some(told) = self.store.tell_once(&row, (&fmt_key(&self.me()), &self.key_of_writer(&row)?, text.trim_end()))? { let _ = self.events.send(told.id); }
        Ok(())
    }

    /// The key that a notice to the writer of `row` is for: the one it has now, if it is here.
    fn key_of_writer(&self, row: &Row) -> Result<String> {
        let now = self.agents().iter().find(|a| same(&a.name, &row.sender) && a.sub == row.sender_sub).map(|a| fmt_key(&a.key));
        Ok(match now { Some(key) => key, None => self.store.signed_with(&row.env_id)?.unwrap_or_default() })
    }

    /// Not while what it answers or reacts to is one of `wait_on`.
    fn release(&self, id: &str, who: &str, wait_on: &HashSet<String>) -> Result<()> {
        let Some(row) = self.store.row_of(id)? else {
            self.store.conn().execute("DELETE FROM held WHERE env_id = ?", [id])?;
            return Ok(());
        };
        let env: Envelope = serde_json::from_str(&self.store.read().query_row("SELECT env FROM envelopes WHERE id = ?", [row.id], |r| r.get::<_, String>(0))?)?;
        let meta = row.meta.as_deref().map(Meta::stored).transpose()?.unwrap_or_default();
        let of = crate::reactions::is_one(&meta).then(|| crate::reactions::letter_of(&meta)).flatten();
        if let Some(first) = of.as_ref().or(meta.reply_to.as_ref()).filter(|id| wait_on.contains(*id)) {
            anyhow::bail!("{} waits on, and this belongs to it", short_id(first));
        }
        let who: Who = serde_json::from_str(who).context("whom it is sealed to")?;
        loop {
            // The current it belongs to, and what is known of its members before they are looked at.
            let current = match &of {
                Some(of) => self.store.row_of(of)?.and_then(|l| crate::reactions::posted_in(&l)),
                None => meta.current.clone().filter(|c| *c == row.thread),
            };
            let seen = current.as_deref().map(|c| Ok::<_, anyhow::Error>((c, Store::changes_in(&self.store.read(), c)?))).transpose()?;
            let Some(why) = self.stays(&row, &meta, of.as_deref(), current.as_deref(), &who)? else {
                // Its day can be over by now, if this node was off.
                if self.standing(&env)? == Standing::Late { self.store.mark_late(env.day(), std::slice::from_ref(&env.id))?; }
                if !self.store.let_go(&env, seen)? { continue }
                self.forget_told();
                let _ = self.outbound.try_send(env);
                return Ok(());
            };
            tracing::info!("{} stays here: {why}", short_id(id));
            // A receipt has no words, and whoever wrote the letter has done nothing about it.
            let words = row.kind != "receipt" && row.kind != "consent" || of.is_some();
            let key = self.key_of_writer(&row)?;
            let (me, text) = (fmt_key(&self.me()), not_sent(&row, &meta, of.as_deref(), current.as_deref(), &why));
            let told = self.store.keep_back(&row, &why, of.as_deref(), words.then_some((&me, &key, &text)), current.as_deref())?;
            // Nor is it said any more that somebody lacks it.
            for of in self.unmeant.lock().unwrap().values_mut() { of.retain(|_, (_, rows)| { rows.remove(&row.id); !rows.is_empty() }); }
            if let Some(told) = told { let _ = self.events.send(told.id); }
            return Ok(());
        }
    }

    /// Why `row`, sealed to `who`, can't go out as it was written; None: it can.
    fn stays(&self, row: &Row, meta: &Meta, of: Option<&str>, current: Option<&str>, who: &Who) -> Result<Option<String>> {
        let answers = of.map(String::from).or(meta.reply_to.clone());
        if let Some(id) = answers.map(|id| Ok::<_, anyhow::Error>((!self.store.kept_back([&id])?.is_empty()).then_some(id))).transpose()?.flatten() {
            return Ok(Some(format!("the letter it {} ({}) was not sent either", if of.is_some() { "reacts to" } else { "answers" }, short_id(&id))));
        }
        let agents = self.agents();
        if !self.still_signs(row, &agents)? { return Ok(Some("it was signed with a key of yours that no longer counts".into())); }
        if of.map(|of| self.store.row_of(of)).transpose()?.is_some_and(|l| l.is_none()) { return Ok(Some("the letter it reacts to is no longer here".into())); }
        let list = self.members.read().unwrap().clone();
        // Outside of the currents, and between the two of a DM, nobody is taken out but by the trust file.
        let Some(current) = current.filter(|c| dm_pair(c).is_none()) else {
            let here = |n: &str| agents.iter().any(|a| same(&a.name, n)) || list.member_by_name(n).is_some() || list.nodes.iter().any(|c| c.covers(n));
            let out: Vec<&str> = who.keys().map(String::as_str).filter(|n| !here(n)).collect();
            return Ok((!out.is_empty()).then(|| format!("no computer in this one's trust file has the name {} any more", shown_names(&out.join(",")))));
        };
        if let Some(hold) = self.put_back_hold(current)? {
            if !hold.refused.is_empty() { return Ok(Some(format!("{} is out of its current for the others, but that doesn't count on this computer", shown_names(&hold.refused.join(","))))); }
            if hold.away { return Ok(Some("this computer knew of no contact with the computers of the others in its current for a long time, and somebody may have been taken out of it since".into())); }
            return Ok(Some("this computer's mail was put back from an earlier copy, and somebody may have been taken out of its current since".into()));
        }
        let plan = match self.current_plan(current, &row.sender, None, &list, &agents) {
            Ok(plan) => plan,
            Err(e) if e.status >= 500 => anyhow::bail!("{}", e.message),
            Err(_) => return Ok(Some(match self.current_state(current)? {
                Some(s) if s.created && s.private() && !s.is_member(&row.sender) => "you are no longer in its current".into(),
                _ => "its current can't be found here any more".into(),
            })),
        };
        let mut known = agents.clone();
        known.extend(self.current_vouched(current, &list)?);
        let known = self.reader_agents(&known);
        let keys: Vec<String> = plan.keys.iter().map(fmt_key).collect();
        // In a private current its members alone, and not what else somebody calls one of their keys.
        let mut there: HashSet<String> = match plan.names {
            Some(names) => names.into_iter().collect(),
            None => names_with_keys(&known, &keys).into_iter().collect(),
        };
        there.insert(norm(&row.sender));
        // Whoever came in after this was written can be somebody else by the name of one who went. Then the key says it.
        let adds = self.added(current, &there.iter().cloned().collect::<Vec<_>>())?;
        let same_one = |name: &str, key: &str| match adds.get(name).and_then(|a| a.means.as_ref()?.first()) {
            Some(means) => self.store.reads_as(key, means) || self.store.reads_as(means, key),
            None => known.iter().filter(|a| same(&a.name, name)).all(|a| self.store.reads_as(key, &fmt_key(&a.key))),
        };
        let stays_in = |name: &String, keys: &[String]| there.contains(name)
            && (adds.get(name).is_none_or(|a| a.row < row.id) || keys.iter().all(|k| same_one(name, k)));
        let mut out: Vec<String> = who.iter().filter(|(n, keys)| !stays_in(n, keys)).map(|(n, _)| n.clone()).collect();
        // Who came into the current since then and can read it, too.
        let mut unknown = false;
        for key in self.store.granted_to(&row.env_id)?.iter().filter(|k| !keys.contains(k)) {
            let names = names_with_keys(&known, std::slice::from_ref(key));
            unknown |= names.is_empty() && !parse_key(key).is_ok_and(|k| list.is_node(&k));
            // One of its names is enough: whoever is in may have it, and a guest can have given it another.
            if names.iter().any(|n| there.contains(n) && same_one(n, key)) { continue }
            let Ok(k) = parse_key(key) else { unknown = true; continue };
            let readers = self.readers_in((&row.sender, &row.recipient), meta, Some(current), &list, &agents, &[k])?;
            // The writer is not among its readers: a key that has none left still holds it back.
            let some = names.iter().any(|n| readers.contains(n));
            out.extend(names.into_iter().filter(|n| !some || readers.contains(n)));
        }
        out.sort();
        out.dedup();
        Ok(match out.len() {
            0 if unknown => Some("somebody who could read it is no longer in its current".into()),
            0 => None,
            n => Some(format!("{} {} no longer in its current, and could still read it", shown_names(&out.join(",")), if n == 1 { "is" } else { "are" })),
        })
    }

    /// Whether the key `row` was signed with counts at its date.
    fn still_signs(&self, row: &Row, agents: &[Agent]) -> Result<bool> {
        let key = parse_key(&self.store.signed_with(&row.env_id)?.context("it has no key")?)?;
        let view = self.kel_view();
        let Some(log) = view.of(&row.sender) else { return Ok(members::find(agents, &row.sender, &key).is_some()) };
        let at = currents_core::parse_ts(&row.ts).unwrap_or(0).max(0) as u64;
        Ok(log.status == Status::Live && agents.iter().any(|a| same(&a.name, &row.sender))
           && log.era(&key).is_some_and(|e| e.from_ms <= at && e.until.is_none_or(|(t, _)| at < t) && e.killed.is_none_or(|t| at < t)))
    }

    /// Whom a letter of `from` to `to` that is sealed to `keys` goes to, for `Waits::who`: its readers, as its writer is told
    /// (`called_in`), and `from`. In a private current a key goes by those of its names that are members, if it has one: another name
    /// of it, that somebody gave it, can be taken back while the letter waits, and its reader is still in.
    pub(crate) fn sealed_whom(&self, (from, to): (&str, &str), meta: &Meta, current: Option<&str>, list: &MemberList, agents: &[Agent], keys: &[PublicKey]) -> Result<Who> {
        let mut known = agents.to_vec();
        if let Some(c) = current { known.extend(self.current_vouched(c, list)?); }
        let readers = self.readers_in((from, to), meta, current, list, agents, keys)?;
        let state = match current.filter(|c| dm_pair(c).is_none()) { Some(c) => self.current_state(c)?.filter(|s| s.private()), None => None };
        let inside = |n: &str| same(n, from) || state.as_ref().is_some_and(|s| s.is_member(n));
        let (keys, mut out): (HashSet<&PublicKey>, Who) = (keys.iter().collect(), Who::new());
        let its: Vec<Agent> = self.reader_agents(&known).into_iter()
            .filter(|a| keys.contains(&a.key) && (same(&a.name, from) || readers.contains(&norm(&a.name)))).collect();
        let by_member: HashSet<PublicKey> = its.iter().filter(|a| inside(&a.name)).map(|a| a.key).collect();
        for a in its.iter().filter(|a| state.is_none() || inside(&a.name) || !by_member.contains(&a.key)) {
            let its = out.entry(norm(&a.name)).or_default();
            if !its.contains(&fmt_key(&a.key)) { its.push(fmt_key(&a.key)); }
        }
        Ok(out)
    }

    /// The readers that `called_in` finds. A reaction doesn't say itself in which `current` its letter is.
    fn readers_in(&self, (from, to): (&str, &str), meta: &Meta, current: Option<&str>, list: &MemberList, agents: &[Agent], keys: &[PublicKey]) -> Result<Vec<String>> {
        let meta = Meta { current: current.map(String::from), ..meta.clone() };
        Ok(self.called_in(from, to, &meta, agents, list, keys)?.0)
    }
}

/// What the writer is told of a letter that stays here.
fn not_sent(row: &Row, meta: &Meta, of: Option<&str>, current: Option<&str>, why: &str) -> String {
    let (place, mut title) = current.map_or_else(|| titled("thread", &row.thread), |c| titled("current", c));
    let name = |n: &str, other: &str| if plain_name(n) { n.to_string() } else { other.to_string() };
    let id = short_id(&row.env_id);
    let (what, again) = match (of, meta.reply_to.as_deref(), current) {
        (Some(of), ..) => {
            let words = crate::reactions::words_of(meta, row.text.as_deref().unwrap_or("")).unwrap_or("");
            title += &if words.is_empty() { "> taking your reaction back\n".to_string() } else { format!("> reaction: {}\n", crate::node::text_line(words)) };
            (format!("your reaction to {} in {place}", short_id(of)), format!("currents react {} {}", short_id(of), if words.is_empty() { "--none" } else { "WORDS" }))
        }
        (_, Some(e), _) => (format!("your answer {id} in {place}"), format!("currents reply {} TEXT", short_id(e))),
        (_, _, Some(c)) => (format!("your message {id} in {place}"), format!("currents current send {} TEXT", name(c, "NAME"))),
        _ => (format!("your message {id} to {} ({place})", shown_names(&row.recipient)), format!("currents send --to {} TEXT", name(&row.recipient, "NAME"))),
    };
    let to = if current.is_some() { "Sent again it goes to those who are in the current now" } else { "It can be sent again" };
    let read = if of.is_some() { String::new() } else { format!(" Its text: currents get {id}") };
    let title = if title.is_empty() { title } else { format!("\n{}", title.trim_end()) };
    format!("not sent: {what}, which waited here for its time, has not left this computer and won't: {why}. {to}: {again}.{read}{title}")
}

#[cfg(test)]
mod tests {
    use currents_core::current::{Event, History};
    use currents_core::keys::Seed;
    use serde_json::{json, Value};

    use super::*;
    use crate::node::tests::{hold, homes, sealed_net, token};
    use crate::node::{Caller, Opts};

    /// As in every node in use: one with a notice of its own, and with a row that it can't read.
    fn with_notices(node: &Node) {
        for sub in [currents_core::wire::NOTICE_SUB, "agent:from before"] {
            let row = node.store.insert_notice(&fmt_key(&node.me()), "h.bob", "ed25519:any", "joined", "a notice").unwrap().unwrap();
            node.store.conn().execute("UPDATE messages SET sender_sub = ? WHERE id = ?", params![sub, row.id]).unwrap();
        }
    }

    /// The time of all that waits at `from` has come: what it serves then is taken by `at`. The texts of `at`'s letters.
    fn all_arrives(from: &Node, at: &Node) -> Vec<String> {
        from.release_due(now_millis() + 301_000);
        let later = crate::store::Served { now_ms: now_millis() + 301_000, ..from.served() };
        for day in from.store.served_day_hashes(&later).unwrap().into_keys() {
            let ids = from.store.ids_for_day(&day, "", 1000, &later).unwrap();
            for raw in from.store.served_envelopes(&ids, &later).unwrap() { let _ = at.ingest(serde_json::from_str(&raw).unwrap()); }
        }
        let db = at.store.conn();
        let mut st = db.prepare("SELECT text FROM messages WHERE text IS NOT NULL AND day != 'local' AND mode != 'dup' AND kind != 'event' ORDER BY ts").unwrap();
        let texts = st.query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
        texts
    }

    fn told(n: &Node) -> Vec<String> {
        n.store.notices(UNDELIVERED_THREAD).unwrap().into_iter().map(|(_, text)| text).collect()
    }

    fn remove(n: &Node, who: &Caller, current: &str, name: &str) {
        n.current_op(who, &json!({ "op": "remove", "current": current, "members": [name] })).unwrap();
    }

    /// A net in which dana's node is in h.bob/plan, too, and what h.bob writes there waits two minutes.
    fn net() -> (Node, Node, Caller) {
        let (mut mac, pod, _ops, bob) = sealed_net();
        for (a, b) in [(&mac, &pod), (&pod, &mac)] {
            for r in a.kem_records(None) { b.store.put_identity_kem(&r, false).unwrap(); }
        }
        mac.opts.fixed_hold_ms = Some(120_000);
        // As at every start, before any mail: only then does the store take a changed trust file.
        mac.store.bind_roster(&mac.me(), &mac.members.read().unwrap()).unwrap();
        with_notices(&mac);
        mac.new_current(&bob, "plan", &["dana".to_string()], "", false).unwrap();
        (mac, pod, bob)
    }

    fn later(text: &str) -> Value { json!({ "text": text, "delay_s": 300 }) }

    /// Dana is taken out while a post waits: it stays here, whatever is asked later, and its writer is told once and still has it.
    #[test]
    fn a_post_sealed_to_somebody_who_is_out_when_its_time_comes_stays_here() {
        for restart in [false, true] {
            let (mut mac, pod, bob) = net();
            mac.current_send(&bob, "h.bob/plan", json!({ "text": "at once" }), None).unwrap();
            let held = mac.current_send(&bob, "h.bob/plan", later("later"), None).unwrap().row;
            let shown = &crate::api::messages_json(&mac, std::slice::from_ref(&held), &bob)[0];
            assert!(shown["waits_until"] == json!(held.ts) && shown["not_sent"].is_null());
            let answer = mac.current_send(&bob, "h.bob/plan", json!({ "text": "and this", "reply_to": held.env_id }), None).unwrap().row;
            if restart {
                let path = mac.store.conn().path().unwrap().to_string();
                let (list, seed, mine) = (mac.members.read().unwrap().clone(), mac.seed.clone(), mac.held());
                drop(mac);
                mac = Node::new(Store::open(std::path::Path::new(&path)).unwrap(), list, seed, Opts::default(), tokio::sync::mpsc::channel(32).0);
                for (name, seed) in &mine { hold(&mac, name, seed); }
                mac.certify_identities();
                assert!(mac.held_next.load(Ordering::Acquire) > now_millis() + 60_000);
            }
            remove(&mac, &bob, "h.bob/plan", "dana");
            for _ in 0..2 { assert_eq!(all_arrives(&mac, &pod), ["at once"], "{restart}"); }
            let told = told(&mac);
            assert_eq!(told.len(), 2, "{told:?}");
            assert!(told[0].contains(&short_id(&held.env_id)) && told[0].contains("dana is no longer in its current")
                    && told[0].contains("currents current send h.bob/plan TEXT"), "{told:?}");
            assert!(told[1].contains(&short_id(&answer.env_id)) && told[1].contains("was not sent either"), "{told:?}");
            let own = mac.store.get(held.id, &bob).unwrap().expect("bob still has it");
            assert_eq!((own.text.as_deref(), &own.ts), (Some("later"), &held.ts));
            assert!(crate::api::messages_json(&mac, &[own], &bob)[0]["not_sent"].as_str().unwrap().contains("dana"));
            // The same words again are a new letter, to those who are in now.
            let again = mac.current_send(&bob, "h.bob/plan", json!({ "text": "later" }), None).unwrap();
            assert!(!again.repeated && again.row.env_id != held.env_id && !again.row.readers.unwrap().contains("dana"));
            mac.store.check_derived().unwrap();
        }
    }

    /// Who came in since a post was written and got its key is out again.
    #[test]
    fn a_post_stays_here_for_somebody_who_came_and_went_meanwhile() {
        for gone in [false, true] {
            let (mut mac, pod, _ops, bob) = sealed_net();
            for r in pod.kem_records(None) { mac.store.put_identity_kem(&r, false).unwrap(); }
            mac.opts.fixed_hold_ms = Some(120_000);
            mac.new_current(&bob, "plan", &[], "", false).unwrap();
            mac.current_send(&bob, "h.bob/plan", later("later"), None).unwrap();
            mac.current_add(&bob, "h.bob/plan", &["dana".into()]).unwrap();
            if gone { remove(&mac, &bob, "h.bob/plan", "dana"); }
            assert_eq!(all_arrives(&mac, &pod).contains(&"later".to_string()), !gone);
            assert_eq!(told(&mac).len(), usize::from(gone));
        }
    }

    /// Somebody else by the name of one who was taken out came in: the post is sealed to the one who went, so it stays here.
    #[test]
    fn a_name_that_somebody_else_has_now_lets_nothing_out() {
        for other in [false, true] {
            let (mac, pod, bob) = net();
            all_arrives(&mac, &pod);
            mac.current_send(&bob, "h.bob/plan", later("later"), None).unwrap();
            remove(&mac, &bob, "h.bob/plan", "dana");
            if other {
                let old = pod.held().into_iter().find(|(n, _)| n == "dana").unwrap().1.public();
                let new = Seed::generate();
                mac.store.conn().execute("DELETE FROM certs WHERE key = ?", [fmt_key(&old)]).unwrap();
                mac.take_cert(&currents_core::cert::Cert::issue(&pod.seed, None, "dana", &new.public(), &currents_core::now_ts())).unwrap();
                mac.store.put_identity_kem(&new.kem_record(None), false).unwrap();
                assert!(mac.agents().iter().filter(|a| a.name == "dana").all(|a| a.key == new.public()));
            }
            mac.current_add(&bob, "h.bob/plan", &["dana".into()]).unwrap();
            assert_eq!(all_arrives(&mac, &pod).contains(&"later".to_string()), !other);
            assert_eq!(told(&mac).len(), usize::from(other));
        }
    }

    /// What waits is handed to no late member, also where its date has passed and it was not looked at yet, and what stays here is
    /// no longer owed to anybody.
    #[test]
    fn a_late_member_gets_nothing_that_waits() {
        let (mac, _pod, bob) = net();
        let held = mac.current_send(&bob, "h.bob/plan", later("later"), None).unwrap().row;
        let past = currents_core::ts_from_millis(now_millis() - 1000);
        mac.store.conn().execute("UPDATE messages SET ts = ? WHERE id = ?", params![past, held.id]).unwrap();
        assert!(mac.store.waits_here(&held.env_id).unwrap());
        let owed = || mac.store.owed("h.bob/plan", &bob, &fmt_key(&mac.me()), "h.fig", "ed25519:fig", (0, "", false), "", 0).unwrap();
        assert!(owed().iter().any(|o| o.2 == held.env_id));
        remove(&mac, &bob, "h.bob/plan", "dana");
        mac.release_due(now_millis() + 301_000);
        assert!(!owed().iter().any(|o| o.2 == held.env_id));
        assert!(!mac.store.current_keys("h.bob/plan", &bob, false).unwrap().iter().any(|k| k.0 == held.env_id));
    }

    /// Where who joins gets only what is written from then on, that is so for what waited at the join, too.
    #[test]
    fn who_joins_later_gets_what_waited_only_with_the_whole_history() {
        for (history, want) in [(History::Full, true), (History::SinceJoin, false)] {
            let (mut mac, pod, _ops, bob) = sealed_net();
            mac.opts.fixed_hold_ms = Some(120_000);
            for r in pod.kem_records(None) { mac.store.put_identity_kem(&r, false).unwrap(); }
            let event = Event::Create { private: true, history, topic: String::new(), members: vec![] };
            mac.current_send(&bob, "h.bob/plan", json!({ "text": "a current" }), Some(&event)).unwrap();
            let before = mac.current_send(&bob, "h.bob/plan", later("before"), None).unwrap().row;
            std::thread::sleep(Duration::from_millis(5));
            mac.current_add(&bob, "h.bob/plan", &["dana".into()]).unwrap();
            std::thread::sleep(Duration::from_millis(5));
            let after = mac.current_send(&bob, "h.bob/plan", later("after"), None).unwrap().row;
            mac.release_due(now_millis() + 301_000);
            // Its date has come, too.
            mac.store.conn().execute("UPDATE messages SET ts = ? WHERE id = ?", params![currents_core::now_ts(), before.id]).unwrap();
            std::thread::sleep(Duration::from_millis(5));
            mac.late_keys().unwrap();
            for p in mac.members.read().unwrap().node_keys() { mac.note_heard(&p, std::time::Instant::now()); }
            mac.late_keys().unwrap();
            let dana = fmt_key(&pod.held().into_iter().find(|(n, _)| n == "dana").unwrap().1.public());
            assert_eq!(mac.store.granted_to(&before.env_id).unwrap().contains(&dana), want, "{history:?}");
            assert!(mac.store.sealed_to(&after.env_id, &dana).unwrap());
        }
    }

    /// One that can't be looked at holds up what answers it, and nothing else.
    #[test]
    fn one_that_cannot_be_looked_at_holds_up_only_what_answers_it() {
        let (mac, pod, bob) = net();
        let first = mac.current_send(&bob, "h.bob/plan", later("first"), None).unwrap().row;
        mac.current_send(&bob, "h.bob/plan", json!({ "text": "an answer", "reply_to": first.env_id, "delay_s": 300 }), None).unwrap();
        mac.current_send(&bob, "h.bob/plan", later("another"), None).unwrap();
        let who: String = mac.store.conn().query_row("SELECT who FROM held WHERE env_id = ?", [&first.env_id], |r| r.get(0)).unwrap();
        let set = |who: &str| { mac.store.conn().execute("UPDATE held SET who = ? WHERE env_id = ?", [who, &first.env_id]).unwrap(); };
        set("not JSON");
        mac.release_due(now_millis() + 121_000);
        assert!(told(&mac).is_empty(), "it can be over in a moment");
        assert_eq!(all_arrives(&mac, &pod), ["another"]);
        assert!(mac.held_next.load(Ordering::Acquire) > now_millis(), "asked again later, not at once");
        // The writer is told of each once, however often it is tried.
        mac.release_due(now_millis() + 301_000);
        let said = told(&mac);
        assert!(said.len() == 2 && said.iter().all(|t| t.starts_with("not sent yet: ")) && said[0].contains(&short_id(&first.env_id))
                && said[0].contains("can't look at it") && said[1].contains("the letter it answers"), "{said:?}");
        set(&who);
        assert_eq!(all_arrives(&mac, &pod), ["first", "an answer", "another"]);
        assert_eq!(told(&mac).len(), 2);
    }

    /// A thread can have a name that somebody else chose. In the node's own words it stands as a quote.
    #[test]
    fn the_notice_of_one_that_waits_on_quotes_an_odd_thread_name() {
        let (mac, _pod, bob) = net();
        let row = mac.post(&bob, &json!({ "to": "dana", "mode": "private", "thread": "garden", "text": "later", "delay_s": 300 })).unwrap().row;
        mac.store.conn().execute("UPDATE messages SET thread = ? WHERE id = ?", params!["my\ngarden", row.id]).unwrap();
        mac.store.conn().execute("UPDATE held SET who = 'not JSON' WHERE env_id = ?", [&row.env_id]).unwrap();
        mac.release_due(now_millis() + 301_000);
        let told = told(&mac);
        assert!(told.len() == 1 && told[0].contains("a thread with the name quoted below") && !told[0].contains("my\ngarden"), "{told:?}");
        assert_eq!(told[0].lines().filter(|l| l.starts_with("> thread: my")).count(), 1, "{told:?}");
    }

    /// Whoever a letter can go to at once gets it after a delay, too: one pinned by its key alone, a guest, one that `currents people`
    /// brought, one at this computer, and one under a prefix of its computer.
    #[test]
    fn a_delay_changes_nothing_in_whom_a_letter_reaches() {
        let (mut mac, pod, ops, bob) = sealed_net();
        mac.opts.fixed_hold_ms = Some(120_000);
        let (eve, carol, pinned) = (Seed::generate(), Seed::generate(), Seed::generate());
        hold(&mac, "h.eve", &eve);
        mac.certify_identities();
        hold(&ops, "ops.carol", &carol);
        ops.certify_identities();
        mac.take_cert(&ops.store.cert(&fmt_key(&ops.me()), &fmt_key(&carol.public())).unwrap().unwrap()).unwrap();
        let mut list = mac.members.read().unwrap().clone();
        list.seq += 1;
        list.members.push(currents_core::Member { name: "a.finn".into(), sub: "agent:finn".into(), key: fmt_key(&pinned.public()), aid: None, kel_sn: None });
        list.scoped.push(currents_core::ScopedNode { key: fmt_key(&pod.me()), share: vec!["h.bob".into()] });
        assert!(mac.reload_members(&list).unwrap());
        // None of them has sent an ML-KEM key, and that was waited for.
        for key in list.node_keys().into_iter().chain(mac.agents().iter().map(|a| a.key)) { mac.kem_missing.lock().unwrap().insert(key, now_millis() - 60_000); }
        // All without a delay first: what is written while something waits, waits as well.
        for delay in [0, 300] {
            mac.opts.send_delay_s = delay;
            mac.store.conn().execute("DELETE FROM people_nodes", []).unwrap();
            for (to, contact) in [("a.finn", false), ("dana", false), ("dana", true), ("h.eve", false), ("ops.carol", false)] {
                if contact { mac.store.conn().execute("INSERT INTO people_nodes (node) VALUES (?)", [fmt_key(&pod.me())]).unwrap(); }
                for dm in [false, true] {
                    let text = format!("{to} {contact} {delay} {dm}");
                    let sent = if dm { mac.current_send(&bob, &currents_core::current::dm_id(to, "h.bob"), json!({ "text": text }), None) }
                        else { mac.post(&bob, &json!({ "to": to, "mode": "private", "thread": "t", "text": text })) };
                    let row = sent.map_err(|e| e.message).unwrap().row;
                    assert_eq!(mac.store.waits_here(&row.env_id).unwrap(), delay > 0, "{text}");
                    mac.release_due(now_millis() + 301_000);
                    assert!(mac.store.not_out([&row.env_id]).unwrap().is_empty(), "{text}: {:?}", told(&mac));
                }
            }
        }
        assert!(told(&mac).is_empty());
    }

    /// The computer HOST, a guest's or trusted in full, for the names under HOST. It certifies each of `keys` for a name.
    fn calls(n: &Node, host: &str, full: bool, keys: &[(&str, PublicKey)]) -> Seed {
        let home = Seed::generate();
        let mut list = n.members.read().unwrap().clone();
        list.seq += 1;
        list.nodes.push(currents_core::NodeEntry { name: host.into(), key: fmt_key(&home.public()), names: vec![format!("{host}.")], addrs: vec![] });
        if !full { list.scoped.push(currents_core::ScopedNode { key: fmt_key(&home.public()), share: vec!["h.bob".into()] }); }
        assert!(n.reload_members(&list).unwrap());
        crate::node::tests::knows(n, &[&home]);
        for (name, key) in keys {
            n.take_cert(&currents_core::cert::Cert::issue(&home, None, name, key, &currents_core::now_ts())).unwrap();
            assert!(n.agents().iter().any(|a| a.name == *name && a.key == *key));
        }
        home
    }

    /// The key of an agent that can read.
    fn reads(n: &Node) -> PublicKey {
        let s = Seed::generate();
        crate::node::tests::knows(n, &[&s]);
        s.public()
    }

    fn dana_of(pod: &Node) -> PublicKey { pod.held().into_iter().find(|(n, _)| n == "dana").unwrap().1.public() }

    fn takes_back(n: &Node, home: &Seed, name: &str, key: &PublicKey) {
        n.take_revocation(&currents_core::cert::Revocation::sign(home, None, name, key, &currents_core::now_ts())).unwrap();
        assert!(!n.agents().iter().any(|a| a.name == name));
    }

    /// The computer `home` leaves the trust file, and nobody else there has the names of `also`.
    fn leaves(n: &Node, home: &PublicKey, also: &[&str]) {
        let mut list = n.members.read().unwrap().clone();
        list.seq += 1;
        list.nodes.retain(|x| x.key != fmt_key(home));
        list.scoped.retain(|x| x.key != fmt_key(home));
        for x in &mut list.nodes { x.names.retain(|x| !also.contains(&x.as_str())); }
        assert!(n.reload_members(&list).unwrap());
    }

    fn letter(n: &Node, bob: &Caller, to: &str) -> Row {
        n.post(bob, &json!({ "to": to, "mode": "private", "thread": "t", "text": "a letter", "delay_s": 300 })).unwrap().row
    }

    /// How many of `sent` stay here once their time has come.
    fn stay(n: &Node, sent: &[Row]) -> usize {
        std::thread::sleep(Duration::from_millis(5));
        n.release_due(now_millis() + 301_000);
        n.store.not_out(sent.iter().map(|r| &r.env_id)).unwrap().len()
    }

    /// The name that a guest gives to a reader's key counts neither against the reader nor for it, also where the guest reads along: taken
    /// back, it holds up nothing, and once the reader's computer is removed, it lets nothing out.
    #[test]
    fn the_name_that_a_guest_gave_to_a_readers_key_decides_nothing() {
        for (along, removed) in [(false, false), (true, false), (false, true), (true, true)] {
            let (mac, pod, bob) = net();
            let dana = dana_of(&pod);
            let owl = reads(&mac);
            let evil = calls(&mac, "evil", false, &[("evil.decoy", dana), ("evil.owl", owl)]);
            if along { mac.current_add(&bob, "h.bob/plan", &["evil.owl".into()]).unwrap(); }
            let dm = currents_core::current::dm_id("dana", "h.bob");
            let mut sent: Vec<Row> = ["h.bob/plan", dm.as_str()].map(|c| mac.current_send(&bob, c, later(c), None).unwrap().row).into();
            sent.push(letter(&mac, &bob, if along { "dana,evil.owl" } else { "dana" }));
            std::thread::sleep(Duration::from_millis(5));
            if removed {
                remove(&mac, &bob, "h.bob/plan", "dana");
                leaves(&mac, &pod.me(), &["dana"]);
            } else {
                takes_back(&mac, &evil, "evil.decoy", &dana);
            }
            assert_eq!(stay(&mac, &sent), if removed { 3 } else { 0 }, "{along} {removed}: {:?}", told(&mac));
            assert!(!told(&mac).iter().any(|t| t.contains("evil.decoy")), "{:?}", told(&mac));
        }
    }

    /// The guest's computer leaves the trust file. What was for its agent, too, stays here, and what was for the reader alone goes out.
    #[test]
    fn a_guest_who_goes_holds_up_only_what_was_for_the_guest() {
        let (mac, pod, bob) = net();
        let owl = reads(&mac);
        let evil = calls(&mac, "evil", false, &[("evil.decoy", dana_of(&pod)), ("evil.owl", owl)]);
        let sent = [letter(&mac, &bob, "dana"), letter(&mac, &bob, "dana,evil.owl"), mac.current_send(&bob, "h.bob/plan", later("later"), None).unwrap().row];
        leaves(&mac, &evil.public(), &[]);
        assert_eq!(stay(&mac, &sent), 1, "{:?}", told(&mac));
        assert!(mac.store.not_out([&sent[1].env_id]).unwrap().len() == 1 && told(&mac)[0].contains("evil.owl"), "{:?}", told(&mac));
    }

    /// Where the made-up name is the only one of a computer that gets a copy, it was written to by that name. Taken back it holds up nothing;
    /// once the computer is off the trust file, the letter that it has a copy of stays here.
    #[test]
    fn a_letter_to_the_made_up_name_itself_waits_for_no_certificate() {
        for gone in [false, true] {
            let (mac, pod, bob) = net();
            let dana = dana_of(&pod);
            let evil = calls(&mac, "evil", false, &[("evil.decoy", dana)]);
            let sent = [letter(&mac, &bob, "dana"), letter(&mac, &bob, "dana,evil.decoy")];
            if gone { leaves(&mac, &evil.public(), &[]); } else { takes_back(&mac, &evil, "evil.decoy", &dana); }
            assert_eq!(stay(&mac, &sent), usize::from(gone), "{:?}", told(&mac));
            assert!(mac.store.not_out([&sent[0].env_id]).unwrap().is_empty());
        }
    }

    /// A second name for a member's key by a computer trusted in full is no second member.
    #[test]
    fn a_second_name_for_a_members_key_holds_up_nothing() {
        for back in [false, true] {
            let (mac, pod, bob) = net();
            let dana = dana_of(&pod);
            let lab = calls(&mac, "lab", true, &[("lab.dana", dana)]);
            let sent = [mac.current_send(&bob, "h.bob/plan", later("later"), None).unwrap().row];
            if back { takes_back(&mac, &lab, "lab.dana", &dana); }
            assert_eq!(stay(&mac, &sent), 0, "{back}: {:?}", told(&mac));
        }
    }

    /// Two members by one key: the post was for both, and one of them is out. For one who only came in since and went it goes out as of now,
    /// as the key is still a member's. (The computer of the one who went got the post's key by the grant, too, and is not looked at.)
    #[test]
    fn a_member_with_the_same_key_stands_in_for_nobody_who_is_out() {
        let (mac, pod, bob) = net();
        calls(&mac, "evil", false, &[("evil.decoy", dana_of(&pod))]);
        mac.current_add(&bob, "h.bob/plan", &["evil.decoy".into()]).unwrap();
        let sent = [mac.current_send(&bob, "h.bob/plan", later("later"), None).unwrap().row];
        remove(&mac, &bob, "h.bob/plan", "dana");
        assert_eq!(stay(&mac, &sent), 1);
        assert!(told(&mac)[0].contains("dana is no longer in its current"), "{:?}", told(&mac));

        mac.new_current(&bob, "tea", &["evil.decoy".into()], "", false).unwrap();
        let sent = [mac.current_send(&bob, "h.bob/tea", later("tea"), None).unwrap().row];
        mac.current_add(&bob, "h.bob/tea", &["dana".into()]).unwrap();
        remove(&mac, &bob, "h.bob/tea", "dana");
        assert_eq!(stay(&mac, &sent), 0, "{:?}", told(&mac));
    }

    /// Somebody is in the current by another name now, and the old one was taken out: the post stays here, and its writer is told how it goes
    /// to those who are in.
    #[test]
    fn a_post_from_before_a_member_changed_names_is_sent_again() {
        let (mac, pod, bob) = net();
        let sent = [mac.current_send(&bob, "h.bob/plan", later("later"), None).unwrap().row];
        calls(&mac, "lab", true, &[("lab.dana", dana_of(&pod))]);
        mac.current_add(&bob, "h.bob/plan", &["lab.dana".into()]).unwrap();
        remove(&mac, &bob, "h.bob/plan", "dana");
        assert_eq!(stay(&mac, &sent), 1);
        let told = &told(&mac)[0];
        assert!(told.contains("dana is no longer in its current") && told.contains("Sent again it goes to those who are in the current now: currents current send h.bob/plan TEXT"), "{told}");
        let again = mac.current_send(&bob, "h.bob/plan", json!({ "text": "later" }), None).unwrap().row;
        assert!(again.readers.unwrap().contains("lab.dana"));
    }

    /// The same for the key of somebody added since, which their key event log has replaced by now.
    #[test]
    fn the_name_that_a_guest_gave_to_a_replaced_key_holds_up_nothing() {
        let (mut mac, pod, _ops, bob) = sealed_net();
        for r in pod.kem_records(None) { mac.store.put_identity_kem(&r, false).unwrap(); }
        mac.opts.fixed_hold_ms = Some(120_000);
        mac.store.bind_roster(&mac.me(), &mac.members.read().unwrap()).unwrap();
        let (_, dana) = pod.held().into_iter().find(|(n, _)| n == "dana").unwrap();
        let (next, new, after) = (Seed::generate(), Seed::generate(), Seed::generate());
        let icp = crate::kel::tests::incept(&pod, "dana", &pod.agents().iter().find(|a| a.name == "dana").unwrap().sub, &dana, &next, Default::default());
        for n in [&pod, &mac] { n.take_kel(&icp.encode(), true).unwrap(); }
        mac.new_current(&bob, "plan", &[], "", false).unwrap();
        let held = mac.current_send(&bob, "h.bob/plan", later("later"), None).unwrap().row;
        mac.current_add(&bob, "h.bob/plan", &["dana".into()]).unwrap();
        assert!(mac.store.granted_to(&held.env_id).unwrap().contains(&fmt_key(&dana.public())));
        calls(&mac, "evil", false, &[("evil.decoy", dana.public())]);
        let rot = crate::kel::tests::rotate(&icp, Some(&dana), &next, &new, &after, Default::default(), now_millis() as u64);
        hold(&pod, "dana", &new);
        for n in [&pod, &mac] { n.take_kel(&rot.encode(), true).unwrap(); }
        mac.take_cert(&pod.store.cert(&fmt_key(&pod.me()), &fmt_key(&new.public())).unwrap().unwrap()).unwrap();
        assert_eq!(stay(&mac, &[held]), 0, "{:?}", told(&mac));
        assert!(told(&mac).is_empty());
    }

    /// What `currents remove` does, in its order: dana's names leave the currents made here, then the computer leaves the trust file.
    /// Nothing that waits and is sealed to dana goes out then, in a current or not.
    #[test]
    fn nothing_that_waits_goes_to_a_computer_that_was_removed() {
        for removed in [false, true] {
            let (mac, pod, bob) = net();
            mac.new_current(&bob, "town", &["dana".to_string()], "", true).unwrap();
            all_arrives(&mac, &pod);
            let dm = currents_core::current::dm_id("dana", "h.bob");
            for (current, text) in [("h.bob/plan", "private"), ("h.bob/town", "open"), (dm.as_str(), "a DM")] {
                mac.current_send(&bob, current, json!({ "text": text, "open": text == "open", "delay_s": 300 }), None).unwrap();
            }
            mac.post(&bob, &json!({ "to": "dana", "mode": "private", "thread": "t", "text": "a letter", "delay_s": 300 })).unwrap();
            if removed {
                for c in ["h.bob/plan", "h.bob/town"] { remove(&mac, &bob, c, "dana"); }
                let mut list = mac.members.read().unwrap().clone();
                list.seq += 1;
                list.nodes.retain(|n| n.key != fmt_key(&pod.me()));
                for n in &mut list.nodes { n.names.retain(|x| x != "dana"); } // this net gives the name to two computers
                assert!(mac.reload_members(&list).unwrap());
            }
            let came = all_arrives(&mac, &pod);
            for text in ["private", "open", "a DM", "a letter"] { assert_eq!(came.iter().any(|t| t == text), !removed, "{text}: {came:?}"); }
            assert_eq!(told(&mac).len(), if removed { 4 } else { 0 }, "{:?}", told(&mac));
        }
    }

    /// Dana's own new key is no reason: the post goes out as it was. Also before the certificate for it is here.
    #[test]
    fn a_new_key_of_a_reader_keeps_nothing_back() {
        for cert in [true, false] {
            let (mac, pod, bob) = net();
            let (_, dana) = pod.held().into_iter().find(|(n, _)| n == "dana").unwrap();
            let (next, new, after) = (Seed::generate(), Seed::generate(), Seed::generate());
            let icp = crate::kel::tests::incept(&pod, "dana", &pod.agents().iter().find(|a| a.name == "dana").unwrap().sub, &dana, &next, Default::default());
            for n in [&pod, &mac] { n.take_kel(&icp.encode(), true).unwrap(); }
            mac.current_send(&bob, "h.bob/plan", later("later"), None).unwrap();
            mac.current_send(&bob, &currents_core::current::dm_id("dana", "h.bob"), later("a DM"), None).unwrap();
            let rot = crate::kel::tests::rotate(&icp, Some(&dana), &next, &new, &after, Default::default(), now_millis() as u64);
            hold(&pod, "dana", &new);
            for n in [&pod, &mac] { n.take_kel(&rot.encode(), true).unwrap(); }
            if cert { mac.take_cert(&pod.store.cert(&fmt_key(&pod.me()), &fmt_key(&new.public())).unwrap().unwrap()).unwrap(); }
            let came = all_arrives(&mac, &pod);
            assert!(["later", "a DM"].iter().all(|t| came.iter().any(|c| c == t)), "{cert}: {came:?}");
            assert!(told(&mac).is_empty());
        }
    }

    /// The writer has a new key by then, by which no node would take the letter: it is told, though the file of the new key is late.
    #[test]
    fn what_was_signed_with_a_replaced_key_stays_here() {
        let (mut mac, pod, _ops, _list) = homes();
        mac.opts.fixed_hold_ms = Some(120_000);
        let (dana, next, new, after) = (Seed::generate(), Seed::generate(), Seed::generate(), Seed::generate());
        hold(&mac, "dana", &dana);
        mac.certify_identities();
        pod.take_cert(&mac.store.cert(&fmt_key(&mac.me()), &fmt_key(&dana.public())).unwrap().unwrap()).unwrap();
        let icp = crate::kel::tests::incept(&mac, "dana", "agent:dana", &dana, &next, Default::default());
        for n in [&mac, &pod] { n.take_kel(&icp.encode(), true).unwrap(); }
        with_notices(&mac);
        let who = mac.verify(&token(&dana, "dana", &mac)).unwrap();
        mac.post(&who, &json!({ "to": "all", "mode": "members", "thread": "t", "text": "first", "delay_s": 300 })).unwrap();
        let rot = crate::kel::tests::rotate(&icp, Some(&dana), &next, &new, &after, Default::default(), now_millis() as u64);
        for n in [&mac, &pod] { n.take_kel(&rot.encode(), true).unwrap(); }
        assert!(all_arrives(&mac, &pod).is_empty());
        let told = told(&mac);
        assert!(told.len() == 1 && told[0].contains("a key of yours that no longer counts") && told[0].contains("currents send --to all TEXT"), "{told:?}");
    }

    /// A reaction waits as posts do ("send_delay_s"). One that stays here no longer stands beside the letter, so it can be made again.
    #[test]
    fn a_reaction_goes_to_nobody_who_is_out() {
        for removed in [false, true] {
            let (mut mac, pod, bob) = net();
            all_arrives(&mac, &pod);
            let (_, seed) = pod.held().into_iter().find(|(n, _)| n == "dana").unwrap();
            let dana = pod.verify(&token(&seed, "dana", &pod)).unwrap();
            let post = pod.current_send(&dana, "h.bob/plan", json!({ "text": "a pebble" }), None).unwrap().row.env_id;
            assert!(all_arrives(&pod, &mac).contains(&"a pebble".to_string()));
            mac.opts.send_delay_s = 300;
            mac.react(&bob, &post, Some("yes")).unwrap();
            if removed { remove(&mac, &bob, "h.bob/plan", "dana"); }
            all_arrives(&mac, &pod);
            let has = |n: &Node| n.store.read().query_row("SELECT count(*) FROM reactions WHERE of = ?", [&post], |r| r.get::<_, i64>(0)).unwrap();
            assert_eq!((has(&mac), has(&pod)), if removed { (0, 0) } else { (1, 1) });
            let told = told(&mac);
            assert_eq!(told.len(), usize::from(removed), "{told:?}");
            assert!(told.iter().all(|t| t.contains("currents react") && t.contains("> reaction: yes")), "{told:?}");
        }
    }

    /// Who is added while a post waits is in for the others at once.
    #[test]
    fn an_add_waits_for_nothing() {
        let (mac, _pod, bob) = net();
        let eve = Seed::generate();
        hold(&mac, "h.eve", &eve);
        mac.certify_identities();
        let held = mac.current_send(&bob, "h.bob/plan", later("later"), None).unwrap().row;
        mac.current_add(&bob, "h.bob/plan", &["h.eve".into()]).unwrap();
        let waiting: Vec<String> = mac.store.read().prepare("SELECT env_id FROM held").unwrap().query_map([], |r| r.get(0)).unwrap()
            .collect::<rusqlite::Result<_>>().unwrap();
        assert_eq!(waiting, [held.env_id]);
        let now = currents_core::ts_from_millis(now_millis() + 2000);
        assert_eq!(mac.store.read().query_row("SELECT count(*) FROM messages WHERE kind IN ('event', 'grant') AND ts > ?", [now], |r| r.get::<_, i64>(0)).unwrap(), 0);
    }
}
