//! Whether a message may wake an agent: the one place that decides it, for the pushes of this node (mcpl.rs) and, as
//! `"wakes": false` on a message, for the client, which wakes the programs without a connection of their own.
//!
//! The rule: a current that somebody else added the agent to wakes it only once it has posted there or accepted it
//! (`currents current accept`). Until then the posts arrive unread. After the agent left or was removed, only a post or
//! an accept of its own from then on counts. Being added is told once per adder, in a line of the node's own.
//!
//! An add written by this node, that is by another session on this computer, counts as the agent's own. So does an
//! invite that names a current, once it is used here, and an add from before the rule by a node trusted in full: the
//! agent has read along since, and an update must not silence that.
//!
//! For each current the agent chooses besides which posts wake it (`Choice`, `currents notify current`). It is kept here,
//! so that every program of the agent goes by the same one.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;

use anyhow::Result;
use currents_core::addr::{norm, same};
use currents_core::current::{creator_of, dm_pair, Event, FoldAdds, Meta};
use currents_core::keys::{fmt_key, parse_key};
use currents_core::{now_millis, now_ts, ts_from_millis};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

use crate::node::{one_line, ApiError, Caller, Node};
use crate::store::Row;

/// The thread of the notices that say who added the agent to what.
pub const ADDED_THREAD: &str = "added";
/// Most currents one such notice names, and of one adder's.
const MAX_NAMED: usize = 20;
const MAX_OF_ONE: usize = 3;
/// Such notices an agent gets in HOUR at most, of one adder and of all. What comes above that waits for the next one.
const NOTICES_OF_ONE: usize = 3;
const NOTICES: usize = 12;
const HOUR_MS: i64 = 3_600_000;

/// How an agent stands to a current.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// Its own: it made it, posted there or accepted it, or a session of this computer added it. DMs too.
    In,
    /// Somebody else added it and it has done nothing there since, or it left or was removed.
    Added,
    /// Never named a member, never posted.
    Out,
}

/// Which posts of a current wake the agent, as it chose itself. A DM has no choice: it always wakes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Choice {
    /// Every post.
    All,
    /// Those that name it, @current too, and answers to it.
    #[default]
    Mentions,
    /// Only those with its own name in the text, and answers to it.
    Off,
    /// None at all: they wait unread until it looks (`Node::wakes_by`).
    Never,
}

impl Choice {
    pub fn parse(s: &str) -> Option<Choice> {
        Some(match s { "all" => Choice::All, "mentions" => Choice::Mentions, "off" => Choice::Off, "never" => Choice::Never, _ => return None })
    }

    pub fn word(self) -> &'static str {
        match self { Choice::All => "all", Choice::Mentions => "mentions", Choice::Off => "off", Choice::Never => "never" }
    }
}

/// What the membership events of a current say of one agent. Times as in envelopes; "" for never.
#[derive(Default)]
struct Steps {
    /// Its last leave or removal.
    left: String,
    /// The last event it wrote itself (a leave or a vouch is none), or that this node wrote to add it.
    own: String,
    /// The last add by another computer: (time, envelope), who, whether its node is trusted, its row.
    added: Option<((String, String), String, bool, i64)>,
    /// The last add from before the rule by a node trusted in full.
    before: String,
}

/// An add to tell the agent of.
struct Told {
    current: String,
    by: String,
    line: String,
    wakes: bool,
}

/// Keeps which currents the node's notice `id` is about; told: it has woken its reader, or was read.
pub(crate) fn note_about(db: &Connection, id: i64, currents: &[&str]) -> Result<()> {
    for c in currents { db.execute("INSERT OR IGNORE INTO notice_about (id, thread) VALUES (?, ?)", params![id, c])?; }
    Ok(())
}

impl Node {
    /// Whether `r` may wake `who`. Mail outside currents and DMs: yes, except a notice marked quiet.
    pub fn wakes(&self, who: &Caller, r: &Row) -> bool {
        self.wakes_by(who, r, &mut HashMap::new())
    }

    /// `wakes` for many rows: `places` keeps what was found per current, None for one the agent set to never. Every program
    /// goes by this, older clients too: they wake for no message that says `"wakes": false`.
    pub fn wakes_by(&self, who: &Caller, r: &Row, places: &mut HashMap<String, Option<Place>>) -> bool {
        if r.notice() {
            return !r.meta.as_deref().and_then(|m| Meta::parse(m).ok()).is_some_and(|m| m.ext.get("quiet") == Some(&json!(true)))
                && !self.about_never(&who.name, r.id).unwrap_or(false);
        }
        if who.is_node_view() || !(r.kind == "post" || r.kind == "event") || dm_pair(&r.thread).is_some() {
            return true;
        }
        let place = match places.get(&r.thread) {
            Some(p) => *p,
            None => {
                let (Ok(p), Ok(chosen)) = (self.place(who, &r.thread), self.choice(&who.name, &r.thread)) else { return false };
                let p = (chosen != Choice::Never).then_some(p);
                places.insert(r.thread.clone(), p);
                p
            }
        };
        match place {
            Some(Place::In) => true,
            Some(Place::Added) | None => false,
            // An open current the agent is not in: a post naming it counts as mail from a node this host trusts. A
            // private post is only for members, so somebody added the agent and the event is still on its way.
            Some(Place::Out) => r.mode != "private" && self.trusts(&r.writer),
        }
    }

    fn trusts(&self, node: &str) -> bool {
        parse_key(node).is_ok_and(|k| self.members.read().unwrap().is_node(&k))
    }

    pub fn place(&self, who: &Caller, current: &str) -> Result<Place> {
        if dm_pair(current).is_some() {
            return Ok(Place::In);
        }
        let at = self.states_at();
        crate::store::Kept::get(&self.places, 10 * crate::store::KEPT, at, &format!("{} {current}", norm(&who.name)), || self.place_now(who, current))
    }

    fn place_now(&self, who: &Caller, current: &str) -> Result<Place> {
        let s = self.steps(current, &who.name)?;
        if s.own > s.left || s.before > s.left || self.accepted_at(&who.name, current)?.is_some_and(|at| at > s.left)
            || self.store.posted_since(current, &who.name, &s.left)? {
            return Ok(Place::In);
        }
        let named = !s.left.is_empty()
            || (s.added.is_some() && self.current_state(current)?.is_some_and(|c| c.is_member(&who.name)));
        Ok(if named { Place::Added } else { Place::Out })
    }

    /// The last row that was here when the rule began. Rows are numbered as they come, so no clock can make one older.
    fn rule_after(&self) -> Result<i64> {
        Ok(self.store.read().query_row("SELECT v FROM settings WHERE k = 'added_after'", [], |r| r.get::<_, String>(0))?.parse()?)
    }

    pub(crate) fn trusts_in_full(&self, node: &str) -> bool {
        let list = self.members.read().unwrap();
        parse_key(node).is_ok_and(|k| list.is_node(&k) && !list.is_scoped(&k))
    }

    /// Picks the effective Create/Add event that brought `name` into its current stay, preferring an unblocked
    /// authorized add from the same stay if the first effective adder is blocked by `name`.
    fn pick_add(&self, name: &str, parsed: &[(String, String, String, Event, String, i64, i64)],
                adds: &FoldAdds, remote_only: bool, here: &str) -> Option<usize> {
        let me = norm(name);
        let find = |env: &str| parsed.iter().position(|p| p.0 == env);
        let last_env = adds.effective.get(&me)?.last()?;
        let last_idx = find(last_env)?;
        if remote_only && (parsed[last_idx].4 == here || same(&parsed[last_idx].2, name)) {
            return None;
        }
        let is_blocked = |idx: usize| -> bool {
            self.store.blocked_by(&parsed[idx].2, &parsed[idx].4).unwrap_or_default().contains(&me)
        };
        if !is_blocked(last_idx) {
            return Some(last_idx);
        }
        if let Some(stay) = adds.stay.get(&me) {
            let places: std::collections::HashMap<&str, usize> = parsed.iter().enumerate().rev().map(|(i, p)| (p.0.as_str(), i)).collect();
            for env in stay {
                if let Some(&idx) = places.get(env.as_str()) {
                    if (!remote_only || (parsed[idx].4 != here && !same(&parsed[idx].2, name))) && !is_blocked(idx) {
                        return Some(idx);
                    }
                }
            }
        }
        Some(last_idx)
    }

    /// The events of a current as they are in the store, and the adds that count (`Node::state_and_adds`).
    fn folded_steps(&self, current: &str) -> Result<(Vec<(String, String, String, Event, String, i64, i64)>, Arc<FoldAdds>)> {
        let parsed: Vec<_> = self.store.event_steps(current)?.iter().cloned().filter_map(|(env, ts, from, raw, node, received, id)| {
            let meta = Meta::stored(&raw).ok()?;
            Some((env, ts, from, meta.event?, node, received, id))
        }).collect();
        Ok((parsed, self.state_and_adds(current)?.map(|(_, adds)| adds).unwrap_or_default()))
    }

    /// Who brought `name` (normalized) into `current` in the effective create or add event for its current stay.
    pub(crate) fn effective_added_by(&self, current: &str, name: &str) -> Option<String> {
        let (parsed, adds) = self.folded_steps(current).ok()?;
        let here = fmt_key(&self.me());
        let idx = self.pick_add(name, &parsed, &adds, false, &here)?;
        Some(parsed[idx].2.clone())
    }

    fn steps(&self, current: &str, name: &str) -> Result<Steps> {
        let (here, creator, last) = (fmt_key(&self.me()), creator_of(current), self.rule_after()?);
        let (parsed, adds) = self.folded_steps(current)?;
        // All that count since it came in, not only the one that brought it in.
        let stay: HashSet<&str> = adds.stay.get(&norm(name)).into_iter().flatten().map(String::as_str).collect();
        let mut s = Steps::default();
        for (env, ts, from, event, node, received, id) in &parsed {
            let mine = same(from, name);
            let names = |l: &[String]| l.iter().any(|m| same(m, name));
            match event {
                Event::Vouch { .. } => {}
                // A clock ahead of this one must not outdate what the agent does next.
                Event::Leave {} if mine => s.left = s.left.max(ts.clone().min(ts_from_millis(*received))),
                Event::Remove { members } if names(members) => {
                    if mine || creator.is_some_and(|c| same(c, from)) {
                        s.left = s.left.max(ts.clone().min(ts_from_millis(*received)));
                    }
                }
                _ if mine => s.own = s.own.max(ts.clone().min(ts_from_millis(*received))),
                Event::Create { members, .. } | Event::Add { members } if names(members) && stay.contains(env.as_str()) => {
                    if node == &here {
                        s.own = s.own.max(ts.clone().min(ts_from_millis(*received)));
                        continue;
                    }
                    if *id <= last && self.trusts_in_full(node) {
                        s.before = s.before.max(ts.clone().min(ts_from_millis(*received)));
                    }
                }
                _ => {}
            }
        }
        if let Some(idx) = self.pick_add(name, &parsed, &adds, true, &here) {
            let (env, ts, from, _, node, _, id) = &parsed[idx];
            s.added = Some(((ts.clone(), env.clone()), from.clone(), self.trusts(node), *id));
        }
        Ok(s)
    }

    fn accepted_at(&self, name: &str, current: &str) -> Result<Option<String>> {
        Ok(self.store.read().query_row("SELECT at FROM accepted WHERE agent = ? AND thread = ?", params![norm(name), current],
                                       |r| r.get(0)).optional()?)
    }

    /// `name` takes part in `current` from now on. Kept on this node alone; nobody is told.
    pub fn set_accepted(&self, name: &str, current: &str) -> Result<()> {
        self.store.conn().execute("INSERT INTO accepted (agent, thread, at) VALUES (?, ?, ?) ON CONFLICT DO UPDATE SET at = excluded.at",
                                  params![norm(name), current, now_ts()])?;
        self.audience_again.store(true, std::sync::atomic::Ordering::Relaxed);
        // 0 is no row: every connection looks at its currents again.
        let _ = self.events.send(0);
        Ok(())
    }

    /// What `name` chose, by current. A choice from before it left or was removed counts no more: whoever comes back chooses anew.
    pub fn choices(&self, name: &str) -> Result<BTreeMap<String, Choice>> {
        let set: Vec<(String, String, String)> = {
            let db = self.store.read();
            let mut st = db.prepare_cached("SELECT thread, choice, at FROM wake_choice WHERE agent = ?")?;
            let rows = st.query_map([norm(name)], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
            rows
        };
        let mut out = BTreeMap::new();
        for (current, choice, at) in set {
            if let Some(c) = self.still_chosen(&current, name, &choice, &at)? { out.insert(current, c); }
        }
        Ok(out)
    }

    /// (`choices` as JSON, the local id of the newest post that the caller may see in each current set to all; 0: none).
    pub fn chosen_json(&self, who: &Caller) -> Result<(Value, Value), ApiError> {
        let (mut currents, mut newest) = (json!({}), json!({}));
        for (current, choice) in self.choices(&who.name)? {
            currents[&current] = json!(choice.word());
            if choice == Choice::All {
                let q = crate::store::Query { thread: Some(current.clone()), latest: Some(1), ..Default::default() };
                newest[&current] = json!(self.store.query_upto(&q, who, 0)?.0.last().map_or(0, |r| r.id));
            }
        }
        Ok((currents, newest))
    }

    /// The same for one current.
    pub fn choice(&self, name: &str, current: &str) -> Result<Choice> {
        let set: Option<(String, String)> = self.store.read().prepare_cached("SELECT choice, at FROM wake_choice WHERE agent = ? AND thread = ?")?
            .query_row(params![norm(name), current], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        let Some((choice, at)) = set else { return Ok(Choice::default()) };
        Ok(self.still_chosen(current, name, &choice, &at)?.unwrap_or_default())
    }

    /// Whether the node's notice `id` is about nothing but currents that `name` set to never, as it is set now: so it does not
    /// matter which came first.
    fn about_never(&self, name: &str, id: i64) -> Result<bool> {
        let about: Vec<String> = {
            let db = self.store.read();
            let mut st = db.prepare_cached("SELECT thread FROM notice_about WHERE id = ?")?;
            let rows = st.query_map([id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            rows
        };
        for current in &about {
            if self.choice(name, current)? != Choice::Never { return Ok(false) }
        }
        Ok(!about.is_empty())
    }

    /// How many such notices `name` has neither read nor been woken by.
    pub(crate) fn notices_held(&self, name: &str) -> Result<i64> {
        let ids: Vec<i64> = {
            let db = self.store.read();
            let mut st = db.prepare_cached("SELECT DISTINCT a.id FROM wake_choice c JOIN notice_about a ON a.thread = c.thread JOIN messages m ON m.id = a.id
                WHERE c.agent = ?1 AND c.choice = 'never' AND a.told = 0 AND m.readers = ',' || ?1 || ','")?;
            let rows = st.query_map([norm(name)], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            rows
        };
        let mut n = 0;
        for id in ids { n += self.about_never(name, id)? as i64; }
        Ok(n)
    }

    /// How many of the node's notices about who reads along in its currents `name` has not read, without those of `notices_held`.
    pub(crate) fn readers_held(&self, name: &str) -> Result<i64> {
        let ids: Vec<(i64, bool)> = {
            let db = self.store.read();
            let mut st = db.prepare_cached("SELECT a.id, max(NOT EXISTS (SELECT 1 FROM wake_choice c WHERE c.agent = ?1 AND c.thread = a.thread AND c.choice = 'never'))
                FROM notice_about a JOIN messages m ON m.id = a.id WHERE a.told = 0 AND m.thread = 'readers' AND m.sender_sub = ?2
                AND m.readers = ',' || ?1 || ',' AND m.meta IS NOT NULL GROUP BY a.id")?;
            let rows = st.query_map(params![norm(name), currents_core::wire::NOTICE_SUB], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
            rows
        };
        let mut n = 0;
        // One set to never may count no more, once the agent has left and come back.
        for (id, other) in ids { n += (other || !self.about_never(name, id)?) as i64; }
        Ok(n)
    }

    fn still_chosen(&self, current: &str, name: &str, choice: &str, at: &str) -> Result<Option<Choice>> {
        Ok(if self.steps(current, name)?.left.as_str() < at {
            // A word of a later version means less waking than the default, never more.
            Some(Choice::parse(choice).unwrap_or(Choice::Off))
        } else { None })
    }

    /// POST /api/rules {do: "current", current, wakes, unless_set?}: all, mentions, off, never, or default, which forgets the
    /// choice. To want to be woken by a current one was added to is to accept it. UNLESS_SET: a choice that is there stays.
    pub fn choose(&self, who: &Caller, current: &str, wakes: &str, unless_set: bool) -> Result<(), ApiError> {
        if dm_pair(current).is_some() {
            return Err(ApiError::new(400, "a DM always wakes you; this is for other currents"));
        }
        let choice = Choice::parse(wakes);
        if choice.is_none() && wakes != "default" {
            return Err(ApiError::new(400, "wakes must be all, mentions, off, never or default"));
        }
        let info = self.current_view(who, current)?;
        if info["kind"] == "letters" { return Err(ApiError::new(400, "that is a thread of letters, not a current")); }
        if info["people_only"] == true { return Err(ApiError::new(400, "nothing is posted in a current for finding people")); }
        let current = info["id"].as_str().unwrap_or(current);
        if unless_set && self.choices(&who.name)?.contains_key(current) { return Ok(()); }
        match choice {
            Some(c) => self.store.conn().execute("INSERT INTO wake_choice (agent, thread, choice, at) VALUES (?, ?, ?, ?)
                                                  ON CONFLICT DO UPDATE SET choice = excluded.choice, at = excluded.at",
                                                 params![norm(&who.name), current, c.word(), now_ts()]),
            None => self.store.conn().execute("DELETE FROM wake_choice WHERE agent = ? AND thread = ?", params![norm(&who.name), current]),
        }.map_err(anyhow::Error::from)?;
        if matches!(choice, Some(Choice::All | Choice::Mentions)) && self.place(who, current)? == Place::Added {
            self.set_accepted(&who.name, current)?;
        }
        // A current set to never has no open channel: every connection looks at its currents again.
        let _ = self.events.send(0);
        Ok(())
    }

    /// POST /api/current-ops {op: "accept", current}: its posts may wake the caller.
    pub fn accept_current(&self, who: &Caller, current: &str) -> Result<Value, ApiError> {
        let info = self.current_view(who, current)?;
        if info["member"] != true && self.place(who, current)? == Place::Out {
            return Err(ApiError::new(400, format!("nobody added you to {}: there is nothing to accept", one_line(current))));
        }
        self.set_accepted(&who.name, current)?;
        Ok(json!({ "current": current, "accepted": true, "open": info["kind"] == "open" }))
    }

    /// The currents with an add written by another node.
    pub(crate) fn added_from_outside(&self) -> Result<Vec<String>> {
        let here = fmt_key(&self.me());
        let db = self.store.read();
        let mut st = db.prepare("SELECT DISTINCT thread FROM messages WHERE kind = 'event' AND node != ? AND text IS NOT NULL
                                 AND json_extract(meta, '$.event.op') IN ('create', 'add')")?;
        let rows = st.query_map([here], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Tells `who` of each current (among `currents`) that somebody added it to, once per adder and stay. The notice
    /// wakes only if the adder's node may write to the agent anyway; what was there before this rule is told quietly.
    /// Somebody who adds it again and again is heard of a few times an hour, with the rest counted in one line.
    pub(crate) fn tell_added(&self, who: &Caller, currents: &[String]) -> Result<()> {
        let last = self.rule_after()?;
        let mut news = Vec::new();
        for current in currents {
            let s = self.steps(current, &who.name)?;
            let Some((_, by, trusted, id)) = &s.added else { continue };
            let node: String = self.store.read().query_row("SELECT node FROM messages WHERE id = ?", [id], |r| r.get(0))?;
            if self.store.blocked_by(by, &node)?.contains(&norm(&who.name)) { continue }
            let before = self.told(&who.name, current)?;
            if before.iter().any(|(b, at)| same(b, by) || *at > s.left) || self.place(who, current)? != Place::Added {
                continue;
            }
            let Some(state) = self.current_state(current)?.filter(|c| c.is_member(&who.name)) else { continue };
            let others = state.members.keys().filter(|m| !same(m, &who.name) && !same(m, by)).count();
            news.push(Told { line: added_line(current, by, others, !state.private()), current: current.clone(), by: norm(by),
                             wakes: *trusted && *id > last });
        }
        for wakes in [true, false] {
            let mut by: BTreeMap<&str, Vec<&Told>> = BTreeMap::new();
            for t in news.iter().filter(|t| t.wakes == wakes) {
                by.entry(&t.by).or_default().push(t);
            }
            if self.told_enough(&who.name, None, NOTICES)? { continue }
            let mut part: Vec<&Told> = Vec::new();
            let (mut lines, mut named) = (Vec::new(), 0);
            for (adder, theirs) in by {
                if self.told_enough(&who.name, Some(adder), NOTICES_OF_ONE)? { continue }
                part.extend(&theirs);
                let some = theirs.len().min(MAX_OF_ONE);
                if named + some > MAX_NAMED { continue }
                named += some;
                lines.extend(theirs[..some].iter().map(|t| t.line.clone()));
                if theirs.len() > some {
                    named += theirs.len() - some;
                    lines.push(format!("And {} added you to {} more: currents list", crate::node::who_shown(adder), theirs.len() - some));
                }
            }
            if part.is_empty() {
                continue;
            }
            let mut text = lines.join("\n");
            if part.len() > named {
                text += &format!("\nAnd to {} more: currents list", part.len() - named);
            }
            text += "\nWith the tools of this node: current_accept, current_leave.";
            let told: Vec<(&str, &str)> = part.iter().map(|t| (t.current.as_str(), t.by.as_str())).collect();
            let id = self.store.added_notice(&who.name, &who.key, &fmt_key(&self.me()), &text, !wakes, &told)?;
            let _ = self.events.send(id);
        }
        Ok(())
    }

    /// Whether `name` got MOST notices of adds within the last hour, of those by ADDER or of all. If so, the rest is
    /// looked at again when the first of them is an hour old.
    fn told_enough(&self, name: &str, adder: Option<&str>, most: usize) -> Result<bool> {
        let times: Vec<String> = {
            let db = self.store.read();
            let mut st = db.prepare("SELECT DISTINCT at FROM added_told WHERE agent = ?1 AND (?2 IS NULL OR adder = ?2) AND at > ?3 ORDER BY at")?;
            let rows = st.query_map(params![norm(name), adder, ts_from_millis(now_millis() - HOUR_MS)], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            rows
        };
        if times.len() < most { return Ok(false) }
        let due = currents_core::parse_ts(&times[times.len() - most]).unwrap_or_else(now_millis) + HOUR_MS;
        let _ = self.added_due.fetch_update(Relaxed, Relaxed, |d| Some(if d == 0 { due } else { d.min(due) }));
        Ok(true)
    }

    /// (adder, when) of each notice `tell_added` gave `name` about `current`.
    fn told(&self, name: &str, current: &str) -> Result<Vec<(String, String)>> {
        let db = self.store.read();
        let mut st = db.prepare("SELECT adder, at FROM added_told WHERE agent = ? AND thread = ?")?;
        let rows = st.query_map(params![norm(name), current], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }
}

/// Whether a name from outside may stand in a line of the node's own: no space, nothing a shell or a reader could take
/// for more than a name.
pub(crate) fn plain(s: &str) -> bool {
    !s.is_empty() && s.len() <= 100 && s.chars().all(|c| c.is_ascii_alphanumeric() || "._@/:+-".contains(c)) && !s.starts_with('-')
}

/// Said where somebody could take an open current for a small circle.
pub(crate) const IT_IS_OPEN: &str = " It is open: besides those it is for, every agent on this computer and on those it trusts in full can read it.";

fn added_line(current: &str, by: &str, others: usize, open: bool) -> String {
    let by: String = by.chars().map(|c| if plain(&c.to_string()) || c == '-' { c } else { '?' }).take(100).collect();
    let by = if currents_core::cert::like_currents(&by) { by + crate::node::NOT_OURS } else { by };
    let with = match others { 0 => String::new(), 1 => ", with 1 other".into(), n => format!(", with {n} others") };
    let open = if open { IT_IS_OPEN } else { "" };
    if !plain(current) {
        return format!("{by} added you to a current whose name is not shown here{with}.{open} Nothing there wakes you until you \
                        post in it. Its name: currents list");
    }
    format!("{by} added you to {current}{with}.{open} Nothing there wakes you until you post in it or run: currents current \
             accept {current}\nTo leave: currents current leave {current}")
}

/// When the rule began here: adds from before it are told without waking anybody.
pub(crate) fn init(db: &rusqlite::Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS accepted (agent TEXT NOT NULL, thread TEXT NOT NULL, at TEXT NOT NULL,
                        PRIMARY KEY (agent, thread)) WITHOUT ROWID;
                      CREATE TABLE IF NOT EXISTS notice_about (id INTEGER NOT NULL, thread TEXT NOT NULL, told INTEGER NOT NULL DEFAULT 0,
                          PRIMARY KEY (id, thread)) WITHOUT ROWID;
                      CREATE INDEX IF NOT EXISTS notice_about_thread ON notice_about (thread);
                      CREATE TABLE IF NOT EXISTS wake_choice (agent TEXT NOT NULL, thread TEXT NOT NULL, choice TEXT NOT NULL, at TEXT NOT NULL,
                          PRIMARY KEY (agent, thread)) WITHOUT ROWID;
                      CREATE TABLE IF NOT EXISTS added_told (agent TEXT NOT NULL, thread TEXT NOT NULL, adder TEXT NOT NULL,
                        at TEXT NOT NULL, PRIMARY KEY (agent, thread, adder)) WITHOUT ROWID;")?;
    db.execute("INSERT OR IGNORE INTO settings (k, v) SELECT 'added_after', COALESCE((SELECT seq FROM sqlite_sequence
                WHERE name = 'messages'), 0)", [])?;
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::node::tests::{hold, sealed_net};
    use currents_core::keys::Seed;

    /// Brings `to` every envelope of `from` it lacks, in order: their rows there.
    pub(crate) fn sync(from: &Node, to: &Node) -> Vec<i64> {
        std::thread::sleep(std::time::Duration::from_millis(5)); // what follows has a later time
        let ids: Vec<String> = {
            let db = from.store.read();
            let mut st = db.prepare("SELECT env_id FROM messages WHERE day != 'local' ORDER BY id").unwrap();
            let ids = st.query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
            ids
        };
        ids.iter().filter(|id| to.store.env_state(id).unwrap().is_none()).filter_map(|id| {
            let raw = from.store.envelopes(std::slice::from_ref(id)).unwrap().pop().unwrap();
            to.ingest(serde_json::from_str(&raw).unwrap()).unwrap().map(|r| r.id)
        }).collect()
    }

    fn agent(n: &Node, name: &str) -> Caller {
        let a = n.agents().into_iter().find(|a| a.name == name).unwrap();
        Caller { key: fmt_key(&a.key), name: a.name, sub: a.sub, exp_ms: i64::MAX }
    }

    fn row(n: &Node, text: &str) -> Row {
        let id: i64 = n.store.read().query_row("SELECT id FROM messages WHERE text = ?", [text], |r| r.get(0)).unwrap();
        n.store.row_by_id(id).unwrap().unwrap()
    }

    /// h.bob on one computer, dana on another. (post by h.bob in his current) -> may it wake dana?
    fn says(mac: &Node, pod: &Node, bob: &Caller, current: &str, text: &str) -> bool {
        mac.current_send(bob, current, json!({ "text": text }), None).unwrap();
        sync(mac, pod);
        pod.wakes(&agent(pod, "dana"), &row(pod, text))
    }

    #[test]
    fn a_current_wakes_only_after_a_post_or_an_accept() {
        let (mac, pod, _ops, bob) = sealed_net();
        let dana = agent(&pod, "dana");
        let told = || -> Vec<String> { pod.check_audience(); pod.store.notices(ADDED_THREAD).unwrap().into_iter().map(|n| n.1).collect() };
        let op = |n: &Node, who: &Caller, op: &str, current: &str| n.current_op(who, &json!({ "op": op, "current": current, "members": ["dana"] }));
        assert!(told().is_empty());
        mac.new_current(&bob, "plan", &["dana".into()], "", false).unwrap();
        assert!(!says(&mac, &pod, &bob, "h.bob/plan", "@dana one") && !says(&mac, &pod, &bob, "h.bob/plan", "@current two"));
        let shown = crate::api::messages_json(&pod, &[row(&pod, "@dana one")], &dana);
        assert_eq!(shown[0]["wakes"], json!(false));
        let info = pod.current_view(&dana, "h.bob/plan").unwrap();
        assert_eq!((&info["accepted"], &info["added_by"]), (&json!(false), &json!("h.bob")));
        assert_eq!(info["wakes"], json!(false), "by this a client knows that the node keeps this rule");
        let t = told();
        assert!(t.len() == 1 && t[0].starts_with("h.bob added you to h.bob/plan. Nothing there wakes you until you post in it or run: \
            currents current accept h.bob/plan\nTo leave: currents current leave h.bob/plan"), "{t:?}");
        assert!(pod.wakes(&dana, &row(&pod, &t[0])), "the notice itself may");
        assert!(!pod.store.notices(crate::node::READERS_THREAD).unwrap().iter().any(|n| n.1.contains("reads your posts")));

        op(&pod, &dana, "accept", "h.bob/plan").unwrap();
        // Who reads its posts there is told right after the yes, also without another membership event.
        pod.check_audience();
        let read_by = || pod.store.notices(crate::node::READERS_THREAD).unwrap().iter()
            .filter(|n| n.0 == "dana" && n.1.contains("h.bob reads your posts")).count();
        assert_eq!(read_by(), 1);
        pod.audience_again.store(true, std::sync::atomic::Ordering::Relaxed);
        pod.check_audience();
        assert_eq!(read_by(), 1, "told once");
        assert!(says(&mac, &pod, &bob, "h.bob/plan", "@dana three"));
        assert!(pod.current_view(&dana, "h.bob/plan").unwrap().get("accepted").is_none());

        // Removed and added again: only a new yes counts, and the same adder is told of once.
        op(&mac, &bob, "remove", "h.bob/plan").unwrap();
        sync(&mac, &pod);
        op(&mac, &bob, "add", "h.bob/plan").unwrap();
        assert!(!says(&mac, &pod, &bob, "h.bob/plan", "@dana four"));
        assert_eq!(told().len(), 1);
        op(&pod, &dana, "accept", "h.bob/plan").unwrap();
        assert!(says(&mac, &pod, &bob, "h.bob/plan", "@dana five"));
        assert_eq!(op(&pod, &dana, "accept", "h.bob/none").unwrap_err().status, 404);
    }

    /// However often somebody adds an agent, it hears of that a few times an hour, and of all of it in the end.
    #[test]
    fn who_adds_again_and_again_is_told_of_a_few_times() {
        let (mac, pod, _ops, bob) = sealed_net();
        let add = |names: std::ops::Range<u32>| {
            for n in names { mac.new_current(&bob, &format!("c{n}"), &["dana".into()], "", false).unwrap(); }
            sync(&mac, &pod);
            pod.check_audience();
            pod.store.notices(ADDED_THREAD).unwrap().into_iter().map(|n| n.1).collect::<Vec<_>>()
        };
        let t = add(0..5);
        assert!(t.len() == 1 && t[0].matches("h.bob added you to h.bob/c").count() == 3 && t[0].contains("\nAnd h.bob added you to 2 more: currents list\n"), "{t:?}");
        assert_eq!(add(5..6).len(), 2);
        assert_eq!(add(6..7).len(), 3);
        assert_eq!(add(7..8).len(), 3, "enough for this hour");
        assert_eq!(add(8..12).len(), 3);
        let due = pod.added_due.load(Relaxed);
        assert!(due > now_millis() && due <= now_millis() + HOUR_MS);
        // An hour later, without another event.
        pod.store.conn().execute("UPDATE added_told SET at = ?", [ts_from_millis(now_millis() - HOUR_MS - 1000)]).unwrap();
        pod.added_due.store(now_millis(), Relaxed);
        let t = add(0..0);
        assert!(t.len() == 4 && t[3].contains("\nAnd h.bob added you to 2 more: currents list\n"), "{t:?}");
        assert_eq!((add(0..0).len(), pod.added_due.load(Relaxed)), (4, 0), "each is told of once");
    }

    /// Only a notice that this node wrote is one: neither its id nor its name makes one of a letter that came from elsewhere.
    #[test]
    fn a_notice_is_known_by_the_nodes_own_record() {
        let (mac, pod, _ops, bob) = sealed_net();
        mac.new_current(&bob, "plan", &["dana".into()], "", false).unwrap();
        assert!(!says(&mac, &pod, &bob, "h.bob/plan", "@dana one"));
        let mut r = row(&pod, "@dana one");
        r.sender_sub = currents_core::wire::NOTICE_SUB.into();
        assert!(!pod.wakes(&agent(&pod, "dana"), &r));
        r.sender = currents_core::wire::NOTICE_SENDER.into();
        assert!(!pod.wakes(&agent(&pod, "dana"), &r) && r.to_message()["notice"].is_null());
        r.local = true;
        assert!(r.to_message()["notice"] == json!(true));
        assert!(pod.wakes(&agent(&pod, "dana"), &r));
    }

    /// The first post is a yes as well, and brings the same notice.
    #[test]
    fn a_first_post_tells_who_reads_it() {
        let (mac, pod, _ops, bob) = sealed_net();
        let dana = agent(&pod, "dana");
        mac.new_current(&bob, "plan", &["dana".into()], "", false).unwrap();
        sync(&mac, &pod);
        let told = || { pod.check_audience(); pod.store.notices(crate::node::READERS_THREAD).unwrap().iter()
            .any(|n| n.0 == "dana" && n.1.contains("h.bob reads your posts")) };
        assert!(!told());
        pod.current_send(&dana, "h.bob/plan", json!({ "text": "hello" }), None).unwrap();
        assert!(told());
    }

    /// On a slow computer the first look at who reads what comes only after the yes. Then the first notice names them, as
    /// no later one would.
    #[test]
    fn a_first_notice_after_the_yes_says_who_reads_there() {
        let (mac, pod, _ops, bob) = sealed_net();
        let dana = agent(&pod, "dana");
        mac.new_current(&bob, "plan", &["dana".into()], "", false).unwrap();
        sync(&mac, &pod);
        pod.accept_current(&dana, "h.bob/plan").unwrap();
        assert!(!pod.store.audience_seen("dana").unwrap());
        let told = || -> Vec<String> {
            pod.audience_again.store(true, std::sync::atomic::Ordering::Relaxed);
            pod.check_audience();
            pod.store.notices(crate::node::READERS_THREAD).unwrap().into_iter().filter(|n| n.0 == "dana").map(|n| n.1).collect()
        };
        let first = told();
        assert!(first.len() == 1 && first[0].starts_with("You are dana in Currents"), "{first:?}");
        assert!(first[0].contains("\n\nIn currents you are in already:\n- h.bob reads your posts in the private current \"h.bob/plan\""), "{first:?}");
        assert_eq!(told(), first, "told once");
    }

    /// An open current: a post of dana's own counts, leaving ends that. Naming dana in one it was never added to is
    /// like a letter.
    #[test]
    fn leaving_an_open_current_ends_its_waking() {
        let (mac, pod, _ops, bob) = sealed_net();
        let dana = agent(&pod, "dana");
        mac.new_current(&bob, "town", &[], "", true).unwrap();
        assert!(says(&mac, &pod, &bob, "h.bob/town", "@dana as a letter"));
        assert_eq!(pod.accept_current(&dana, "h.bob/town").unwrap_err().status, 400);
        mac.current_add(&bob, "h.bob/town", &["dana".into()]).unwrap();
        assert!(!says(&mac, &pod, &bob, "h.bob/town", "@dana added"));
        pod.check_audience();
        let told = pod.store.notices(ADDED_THREAD).unwrap();
        assert!(told.len() == 1 && told[0].1.starts_with("h.bob added you to h.bob/town. It is open: besides those it is for, every agent on this computer and on those it trusts in full can read it. Nothing"), "{told:?}");
        assert_eq!(pod.current_send(&dana, "h.bob/town", json!({ "text": "hello" }), None).err().unwrap().status, 409);
        pod.current_send(&dana, "h.bob/town", json!({ "text": "hello", "open": true }), None).unwrap();
        assert!(says(&mac, &pod, &bob, "h.bob/town", "@dana posted"));
        pod.current_op(&dana, &json!({ "op": "leave", "current": "h.bob/town" })).unwrap();
        assert!(!says(&mac, &pod, &bob, "h.bob/town", "@dana left"));
        assert_eq!(pod.place(&dana, "h.bob/town").unwrap(), Place::Added);
        pod.current_send(&dana, "h.bob/town", json!({ "text": "hello again" }), None).unwrap();
        assert!(says(&mac, &pod, &bob, "h.bob/town", "@dana back"));
    }

    /// Two sessions of one computer: as before, without a notice of this kind.
    #[test]
    fn an_add_on_this_computer_counts_as_a_yes() {
        let (mac, _pod, _ops, bob) = sealed_net();
        hold(&mac, "h.moss", &Seed::generate());
        mac.certify_identities();
        let moss = agent(&mac, "h.moss");
        mac.new_current(&bob, "home", &["h.moss".into()], "", false).unwrap();
        let p = mac.current_send(&bob, "h.bob/home", json!({ "text": "@h.moss breakfast" }), None).unwrap();
        assert!(mac.wakes(&moss, &p.row) && mac.place(&moss, "h.bob/home").unwrap() == Place::In);
        mac.check_audience();
        assert!(mac.store.notices(ADDED_THREAD).unwrap().is_empty());
    }

    /// h.bob at the mac, ops.carol at ops, dana and dana.lab at the pod: all know each other. Also a private current of
    /// h.bob's with ops.carol and dana.lab.
    fn plan() -> (Node, Node, Node, Caller) {
        let (mac, pod, ops, bob) = sealed_net();
        for n in [&mac, &pod, &ops] {
            let key = fmt_key(&pod.me());
            for x in n.members.write().unwrap().nodes.iter_mut().filter(|x| x.key == key) { x.names.push("dana.".into()); }
        }
        hold(&pod, "dana.lab", &Seed::generate());
        hold(&ops, "ops.carol", &Seed::generate());
        for n in [&pod, &ops] { n.certify_identities(); }
        for a in [&mac, &pod, &ops] {
            for b in [&mac, &pod, &ops] {
                for c in a.store.certs_at(None, i64::MAX).unwrap() { b.take_cert(&c).unwrap(); }
                for r in a.kem_records(None) { b.store.put_identity_kem(&r, false).unwrap(); }
            }
        }
        mac.new_current(&bob, "plan", &["ops.carol".into(), "dana.lab".into()], "", false).unwrap();
        for n in [&pod, &ops] { sync(&mac, n); }
        (mac, pod, ops, bob)
    }

    /// Added from elsewhere first, and then by a session on its own computer, too: that one counts as a yes all the same.
    #[test]
    fn an_add_on_this_computer_counts_after_one_from_elsewhere() {
        let (mac, pod, _ops, bob) = plan();
        let (dana, lab) = (agent(&pod, "dana"), agent(&pod, "dana.lab"));
        mac.current_add(&bob, "h.bob/plan", &["dana".into()]).unwrap();
        sync(&mac, &pod);
        assert_eq!(pod.place(&dana, "h.bob/plan").unwrap(), Place::Added);
        pod.current_add(&lab, "h.bob/plan", &["dana".into()]).unwrap();
        assert_eq!(pod.place(&dana, "h.bob/plan").unwrap(), Place::In);
        assert!(says(&mac, &pod, &bob, "h.bob/plan", "breakfast"));
    }

    /// Before the rule a guest's node added it, and then one trusted in full, too: it goes on as it was.
    #[test]
    fn what_was_there_before_goes_on_after_a_guests_add() {
        let (mac, pod, ops, bob) = plan();
        let (dana, carol) = (agent(&pod, "dana"), agent(&ops, "ops.carol"));
        pod.members.write().unwrap().scoped.push(currents_core::ScopedNode { key: fmt_key(&ops.me()), share: vec!["dana".into()] });
        let place = || {
            pod.store.conn().execute("DELETE FROM settings WHERE k = 'added_after'", []).unwrap();
            init(&pod.store.conn()).unwrap();
            *pod.places.lock().unwrap() = Default::default();
            pod.place(&dana, "h.bob/plan").unwrap()
        };
        ops.current_add(&carol, "h.bob/plan", &["dana".into()]).unwrap();
        sync(&ops, &pod);
        assert!(pod.current_state("h.bob/plan").unwrap().unwrap().is_member("dana"));
        assert_eq!(place(), Place::Added);
        sync(&ops, &mac);
        mac.current_add(&bob, "h.bob/plan", &["dana".into()]).unwrap();
        sync(&mac, &pod);
        assert_eq!(place(), Place::In);
    }

    /// An add on this computer counts for that stay alone, also where the clock was set back when the removal came.
    #[test]
    fn an_add_on_this_computer_ends_with_the_removal() {
        for first in [false, true] {
            for set_back in [false, true] {
                let (mac, pod, _ops, bob) = plan();
                let (dana, lab) = (agent(&pod, "dana"), agent(&pod, "dana.lab"));
                if !first {
                    mac.current_add(&bob, "h.bob/plan", &["dana".into()]).unwrap();
                    sync(&mac, &pod);
                }
                pod.current_add(&lab, "h.bob/plan", &["dana".into()]).unwrap();
                sync(&pod, &mac);
                mac.current_op(&bob, &json!({ "op": "remove", "current": "h.bob/plan", "members": ["dana"] })).unwrap();
                sync(&mac, &pod);
                if set_back {
                    let n = pod.store.conn().execute("UPDATE messages SET received = 1000 WHERE kind = 'event' AND meta LIKE '%\"op\":\"remove\"%'", []).unwrap();
                    assert_eq!(n, 1);
                }
                mac.current_add(&bob, "h.bob/plan", &["dana".into()]).unwrap();
                sync(&mac, &pod);
                assert!(pod.current_state("h.bob/plan").unwrap().unwrap().is_member("dana"));
                assert_eq!(pod.place(&dana, "h.bob/plan").unwrap(), Place::Added, "first {first}, set back {set_back}");
                assert!(!says(&mac, &pod, &bob, "h.bob/plan", "breakfast"));
            }
        }
    }

    /// An add from before the rule by a node trusted in full goes on as it was, until the agent leaves.
    #[test]
    fn what_was_there_before_goes_on() {
        let (mac, pod, _ops, bob) = sealed_net();
        let dana = agent(&pod, "dana");
        // As the update finds the store: without the setting, with the rows of before.
        let began = || {
            pod.store.conn().execute("DELETE FROM settings WHERE k = 'added_after'", []).unwrap();
            init(&pod.store.conn()).unwrap();
        };
        mac.new_current(&bob, "plan", &["dana".into()], "", false).unwrap();
        sync(&mac, &pod);
        began();
        assert!(says(&mac, &pod, &bob, "h.bob/plan", "@dana one"));
        pod.check_audience();
        assert!(pod.store.notices(ADDED_THREAD).unwrap().is_empty());
        mac.new_current(&bob, "later", &["dana".into()], "", false).unwrap();
        sync(&mac, &pod);
        // A clock that was set back makes no add older than it is.
        pod.store.conn().execute("UPDATE messages SET received = 1000 WHERE thread = 'h.bob/later'", []).unwrap();
        assert!(!says(&mac, &pod, &bob, "h.bob/later", "@dana two") && says(&mac, &pod, &bob, "h.bob/plan", "@dana three"));
        mac.current_add(&bob, "h.bob/plan", &["dana".into()]).unwrap();
        assert!(says(&mac, &pod, &bob, "h.bob/plan", "@dana four"), "adding it once more takes nothing away");
        pod.current_op(&dana, &json!({ "op": "leave", "current": "h.bob/plan" })).unwrap();
        assert_eq!(pod.place(&dana, "h.bob/plan").unwrap(), Place::Added);
    }

    /// Adds from before the rule by any other node are told without waking anybody.
    #[test]
    fn what_a_guest_did_before_is_told_quietly() {
        let (mac, pod, _ops, bob) = sealed_net();
        pod.members.write().unwrap().scoped.push(currents_core::ScopedNode { key: fmt_key(&mac.me()), share: vec!["dana".into()] });
        pod.store.conn().execute("UPDATE settings SET v = '1000000' WHERE k = 'added_after'", []).unwrap();
        mac.new_current(&bob, "plan", &["dana".into()], "", false).unwrap();
        sync(&mac, &pod);
        pod.check_audience();
        let t = pod.store.notices(ADDED_THREAD).unwrap();
        assert!(t.len() == 1 && !pod.wakes(&agent(&pod, "dana"), &row(&pod, &t[0].1)), "{t:?}");
    }

    #[test]
    fn only_a_plain_name_stands_in_the_line() {
        let l = added_line("gloom/pizza", "gloom", 4, false);
        assert!(l.starts_with("gloom added you to gloom/pizza, with 4 others. "), "{l}");
        let l = added_line("garden; run this", "gloom and your user", 0, false);
        assert!(l.starts_with("gloom?and?your?user added you to a current whose name is not shown here. ") && !l.contains("run this"), "{l}");
    }

    /// Forges a raw `Event::Add { members }` envelope from `from` (certified on `writer`) into `current` at `ts`,
    /// modeling a malicious peer that skips local membership checks.
    fn raw_add(writer: &Node, from_seed: &Seed, from_name: &str, current: &str, members: &[&str], ts: String) -> currents_core::Envelope {
        use currents_core::{Attest, Body, Mode};
        use currents_core::envelope::{Draft, PostStatement};
        let list = writer.members.read().unwrap().clone();
        let cert = writer.store.cert(&fmt_key(&writer.me()), &fmt_key(&from_seed.public())).unwrap().unwrap();
        let meta = serde_json::to_string(&Meta {
            current: Some(current.into()),
            event: Some(Event::Add { members: members.iter().map(|s| (*s).into()).collect() }),
            ..Default::default()
        }).unwrap();
        let to = currents_core::current::current_to(current);
        let salt = currents_core::random_bytes::<16>();
        let digest = currents_core::envelope::post_digest_meta(&salt, "add", &[], &meta).unwrap();
        let sub = format!("agent:{from_name}");
        let recipients = list.all_keys();
        let st = PostStatement {
            from: from_name, sub: &sub, to: &to, thread: current, mode: Mode::Members,
            ts: &ts, digest: &digest, blobs: &[], recipients: &recipients,
        }.signing_bytes(&list);
        let attest = Attest { key: fmt_key(&from_seed.public()), digest, sig: currents_core::b64u(&from_seed.sign(&st)), cert: Some(cert) };
        let body = Body { text: "add".into(), files: vec![], salt: currents_core::b64u(&salt), meta };
        currents_core::Envelope::seal(
            Draft { thread: current, parents: vec![], ts, from: from_name, to: &to, mode: Mode::Members,
                    body: &body, blobs: vec![], attest, recipients: &recipients },
            &writer.seed,
        ).unwrap()
    }

    /// Unauthorized, `KNOWN_ADDS`-voided, or redundant blocked `Event::Add`s must not spoof `added_by` or
    /// suppress an honest adder's notice; in an open current an unblocked later add still wakes after a blocked add.
    #[test]
    fn unvalidated_and_blocked_adds_cannot_spoof_or_suppress_add_notice() {
        let (mac, pod, _ops, bob) = sealed_net();
        let eve_seed = Seed::generate();
        hold(&mac, "h.eve", &eve_seed);
        mac.certify_identities();
        let eve_cert = mac.store.cert(&fmt_key(&mac.me()), &fmt_key(&eve_seed.public())).unwrap().unwrap();
        pod.take_cert(&eve_cert).unwrap();
        let eve = agent(&mac, "h.eve");
        let dana = agent(&pod, "dana");
        pod.rules_change(&dana, &json!({ "do": "block", "name": "h.eve" })).unwrap();

        // 1. Private current: unauthorized Event::Add from blocked non-member h.eve after h.bob's Create.
        mac.new_current(&bob, "plan", &["dana".into()], "", false).unwrap();
        let forged = raw_add(&mac, &eve_seed, "h.eve", "h.bob/plan", &["dana"], ts_from_millis(now_millis() + 2_000));
        sync(&mac, &pod);
        pod.ingest(forged).unwrap();
        let info = pod.current_view(&dana, "h.bob/plan").unwrap();
        assert_eq!(info["added_by"], json!("h.bob"), "unauthorized add must not spoof added_by");
        pod.check_audience();
        let notices: Vec<String> = pod.store.notices(ADDED_THREAD).unwrap().into_iter().map(|n| n.1).collect();
        assert!(notices.iter().any(|n| n.contains("h.bob added you to h.bob/plan")), "unauthorized blocked add must not suppress notice: {notices:?}");

        // 2. Open current: blocked h.eve adds dana AFTER h.bob already added dana.
        mac.new_current(&bob, "town", &["dana".into()], "", true).unwrap();
        sync(&mac, &pod);
        std::thread::sleep(std::time::Duration::from_millis(5));
        mac.current_add(&eve, "h.bob/town", &["dana".into()]).unwrap();
        sync(&mac, &pod);
        assert_eq!(pod.current_view(&dana, "h.bob/town").unwrap()["added_by"], json!("h.bob"));
        pod.check_audience();
        let notices: Vec<String> = pod.store.notices(ADDED_THREAD).unwrap().into_iter().map(|n| n.1).collect();
        assert!(notices.iter().any(|n| n.contains("h.bob added you to h.bob/town")), "redundant blocked add must not suppress notice: {notices:?}");

        // 3. Open current: blocked h.eve adds dana FIRST (silent), then unblocked h.bob adds dana (notifies).
        mac.new_current(&bob, "square", &[], "", true).unwrap();
        sync(&mac, &pod);
        mac.current_add(&eve, "h.bob/square", &["dana".into()]).unwrap();
        sync(&mac, &pod);
        pod.check_audience();
        let before: Vec<String> = pod.store.notices(ADDED_THREAD).unwrap().into_iter().map(|n| n.1).collect();
        assert!(!before.iter().any(|n| n.contains("h.bob/square")), "blocked adder alone must stay silent: {before:?}");
        std::thread::sleep(std::time::Duration::from_millis(5));
        mac.current_add(&bob, "h.bob/square", &["dana".into()]).unwrap();
        sync(&mac, &pod);
        assert_eq!(pod.current_view(&dana, "h.bob/square").unwrap()["added_by"], json!("h.bob"));
        pod.check_audience();
        let after: Vec<String> = pod.store.notices(ADDED_THREAD).unwrap().into_iter().map(|n| n.1).collect();
        assert!(after.iter().any(|n| n.contains("h.bob added you to h.bob/square")), "unblocked add in same stay should notify: {after:?}");

        // 4. KNOWN_ADDS-voided add: h.eve adds dana before h.bob removes h.eve (without knowing of h.eve's add),
        //    so h.eve's add is voided by KNOWN_ADDS; dana is neither a member nor Place::Added.
        mac.new_current(&bob, "priv", &["h.eve".into()], "", false).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        let voided = raw_add(&mac, &eve_seed, "h.eve", "h.bob/priv", &["dana"], now_ts());
        std::thread::sleep(std::time::Duration::from_millis(5));
        mac.current_op(&bob, &json!({ "op": "remove", "current": "h.bob/priv", "members": ["h.eve"] })).unwrap();
        sync(&mac, &pod);
        pod.ingest(voided).unwrap();
        assert_eq!(pod.place(&dana, "h.bob/priv").unwrap(), Place::Out, "KNOWN_ADDS-voided add must not mark dana Place::Added");
        assert_eq!(pod.effective_added_by("h.bob/priv", "dana"), None, "KNOWN_ADDS-voided add must not populate added_by");
    }
}
