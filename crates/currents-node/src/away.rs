//! A computer that was out of touch for so long that a removal can be missing here for good.
//!
//! `relay_days` after a new key, a letter by the one before counts at no computer that first gets it then, a removal among them, and other
//! computers don't pass it on any more. So whoever comes back after that can lack that somebody was taken out, and nothing says so. A current
//! none of whose other members' computers was reached for that long is held as after a folder was put back from a copy (`put_back`): until
//! every computer of its maker has said who was added and taken out, or one of each member; where the maker's can't be reached, one of each other member.
//! And a removal that comes and doesn't count holds its current by itself (`note_ended_removal`).

use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result};
use currents_core::addr::norm;
use currents_core::current::{creator_of, dm_pair, Event};
use currents_core::envelope::{Envelope, Opened};
use currents_core::keys::{fmt_key, PublicKey};
use currents_core::MemberList;
use currents_core::now_millis;
use rusqlite::{params, OptionalExtension};

use crate::node::Node;
use crate::put_back::Homes;
use crate::store::Store;

const TABLE: &str = "
    -- When this node last had all that another computer had; or, if that is later, when the newest letter of that computer was written that had come
    -- by the end of an exchange with a third one.
    -- `stands`: it wasn't noted, a letter from anywhere stands for it (`begin_exchanges`).
    CREATE TABLE IF NOT EXISTS last_exchange (node TEXT PRIMARY KEY, at INTEGER NOT NULL, stands INTEGER NOT NULL DEFAULT 0) WITHOUT ROWID;
    -- Currents of which a computer has answered that it was out of touch there itself: that answer doesn't count for them (`Node::unsure_of`).
    CREATE TABLE IF NOT EXISTS answered_unsure (node TEXT NOT NULL, current TEXT NOT NULL, PRIMARY KEY (node, current)) WITHOUT ROWID;";
/// When each computer last wrote, for `note_exchange`. Not among the indexes of the store's SCHEMA, without which no node starts.
const WRITERS: &str = "CREATE INDEX IF NOT EXISTS messages_writer ON messages (node, ts) WHERE day != 'local'";
/// What a letter takes in it at most: some 100 were measured.
const WRITER_BYTES: usize = 128;
/// Instead of a current in `answered_unsure`: that computer has a version that doesn't say of which it is unsure.
pub(crate) const SAYS_NOTHING: &str = "";
/// Set once the table has its first rows.
const BEGAN: &str = "last_exchange_began";
/// A sign of this kind is for one current alone.
pub(crate) const AWAY: &str = "away:";
/// One of this kind holds nothing: those in that current are only asked, as they wrote nothing for long and may have been out of touch or not.
pub(crate) const QUIET: &str = "quiet:";
/// A silence that ended longer ago than this (ms) before the first start with a version that notes exchanges holds nothing.
const SILENCE_COUNTS: i64 = 60 * 86_400_000;
/// Whole exchanges come every few seconds: noted is one in so long (ms).
const NOTE_EVERY: i64 = 600_000;

pub(crate) fn init(db: &rusqlite::Connection) -> Result<()> {
    db.execute_batch(TABLE)?;
    // With no room for it the node runs without, and asks as before there was one (`note_exchange`). The next start tries again.
    if let Err(e) = index_writers(db) { tracing::warn!("no index of who wrote when, the next start tries again: {e}"); }
    Ok(())
}

/// Whether the store itself has the index: a start may have found no room for it.
fn has_index(db: &rusqlite::Connection) -> Result<bool> {
    Ok(db.prepare_cached("SELECT 1 FROM sqlite_schema WHERE type = 'index' AND name = 'messages_writer'")?.exists([])?)
}

/// Makes the index if it isn't there. It takes its size twice, in the log and then in the store, and a start that has room for one of them only
/// would make it and then fail for what else it writes. So that both fit is looked at first, and all that the log holds already, as emptying it
/// can make the store longer by as much. Without that room nothing of the store is touched: a nearly full disk may have just enough left for
/// the start.
fn index_writers(db: &rusqlite::Connection) -> Result<()> {
    if has_index(db)? { return Ok(()); }
    if let Some((store, folder)) = db.path().map(std::path::Path::new).and_then(|p| Some((p, p.parent()?))).filter(|(_, f)| f.is_dir()) {
        let letters: i64 = db.query_row("SELECT count(*) FROM messages", [], |r| r.get(0))?;
        let mut log = store.as_os_str().to_owned();
        log.push("-wal");
        let log = std::fs::metadata(log).map_or(0, |m| m.len() as usize);
        let needed = 2 * letters as usize * WRITER_BYTES + log + crate::store::ROOM;
        // Asked first, so that a disk that has too little isn't filled to its end for a moment. A quota or a limit only the file shows.
        if let Some(free) = crate::private_fs::free_space(folder).filter(|free| *free < needed as u64) {
            anyhow::bail!("it needs {needed} bytes of room, and the disk has {free}");
        }
        crate::store::room_for(folder, needed)?;
    }
    // Emptied before as well: if the disk gets full meanwhile, the log holds nothing but what was written of the index, and that is given back
    // without making the store longer.
    let empty = || db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
    empty()?;
    let made = db.execute_batch(WRITERS);
    let emptied = empty();
    made?;
    Ok(emptied?)
}

impl Store {
    fn last_exchange(&self, node: &str) -> Result<Option<i64>> {
        Ok(self.read().prepare_cached("SELECT at FROM last_exchange WHERE node = ?")?.query_row([node], |r| r.get(0)).optional()?)
    }

    /// Whether a whole exchange with `node` itself was noted.
    fn was_reached(&self, node: &str) -> Result<bool> {
        Ok(self.read().prepare_cached("SELECT 1 FROM last_exchange WHERE node = ? AND NOT stands")?.exists([node])?)
    }

    /// The newest exchange with any computer, and the oldest.
    fn exchanges(&self) -> Result<(Option<i64>, Option<i64>)> {
        Ok(self.read().prepare_cached("SELECT max(at), min(at) FROM last_exchange")?.query_row([], |r| Ok((r.get(0)?, r.get(1)?)))?)
    }

    fn was_put_back(&self) -> Result<bool> {
        Ok(self.read().prepare_cached("SELECT 1 FROM put_back WHERE current IS NULL")?.exists([])?)
    }

    /// Whether `node` answered of `current` that it doesn't know for sure itself.
    pub(crate) fn answered_unsure(&self, node: &str, current: &str) -> Result<bool> {
        Ok(self.read().prepare_cached("SELECT 1 FROM answered_unsure WHERE node = ? AND current = ?")?.exists([node, current])?)
    }

    pub(crate) fn unsure_currents(&self, node: &str) -> Result<Vec<String>> {
        let db = self.read();
        let mut st = db.prepare_cached("SELECT current FROM answered_unsure WHERE node = ?")?;
        let out = st.query_map([node], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(out)
    }

    /// The last answer of `node` was unsure for `currents`, and for no others. None: it didn't say.
    pub(crate) fn note_unsure(&self, node: &str, currents: Option<&HashSet<String>>) -> Result<()> {
        let mut db = self.conn();
        let tx = db.transaction()?;
        tx.execute("DELETE FROM answered_unsure WHERE node = ?", [node])?;
        let note = |c: &str| tx.execute("INSERT OR IGNORE INTO answered_unsure (node, current) VALUES (?, ?)", [node, c]);
        match currents {
            Some(currents) => for c in currents { note(c)?; },
            None => { note(SAYS_NOTHING)?; }
        }
        tx.commit()?;
        Ok(())
    }

    fn is_refused_removal(&self, id: &str) -> Result<bool> {
        Ok(self.read().prepare_cached("SELECT 1 FROM put_back_refused WHERE env_id = ?")?.exists([id])?)
    }

    /// `letters`: whether that computer is trusted in full, so that the letters it passes on count for those who wrote them. A computer
    /// that this one never reached itself gets no row by them.
    fn note_exchange(&self, node: &str, at: i64, letters: bool) -> Result<()> {
        // It waits for the disk: without the last contact a second absence would look like the first, and that one can be settled.
        self.note_for_sure(|tx| {
            tx.execute("INSERT INTO last_exchange (node, at) VALUES (?, ?) ON CONFLICT DO UPDATE SET at = excluded.at, stands = 0", params![node, at])?;
            // From here on what is noted counts. One that this computer never reaches itself, as others pass its letters on, would seem away for good.
            tx.execute("DELETE FROM last_exchange WHERE stands", [])?;
            // A store that started with the first version of the absence check has now been checked
            // per current. Save that fact with a real exchange, never at the cost of starting the node.
            tx.execute("UPDATE settings SET v = '2' WHERE k = ? AND v = '1'", [BEGAN])?;
            if letters {
                let now = now_millis();
                let first = currents_core::ts_from_millis(now - crate::store::RELAY_DAYS as i64 * 86_400_000);
                if !has_index(tx)? {
                    // Asked for each computer, this would read all it ever wrote. So once for all of them, and only the days that count.
                    let wrote: Vec<(String, String)> = tx.prepare_cached("SELECT node, max(ts) FROM messages WHERE day >= ? AND day != 'local' GROUP BY node")?
                        .query_map([&first[..10]], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
                    for (of, ts) in wrote {
                        let (Ok(of), Some(ts)) = (currents_core::keys::parse_key(&of), currents_core::parse_ts(&ts)) else { continue };
                        tx.execute("UPDATE last_exchange SET at = max(at, ?) WHERE node = ?", params![ts.min(now), fmt_key(&of)])?;
                    }
                    return Ok(());
                }
                let nodes: Vec<String> = tx.prepare_cached("SELECT node FROM last_exchange")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
                let mut newest = tx.prepare_cached("SELECT max(ts) FROM messages WHERE node = ? AND day != 'local'")?;
                for of in nodes {
                    // A letter keeps its writer's key as it was written there: `parse_key` takes it with "=" at the end, too.
                    for key in [&of, &format!("{of}=")] {
                        let ts: Option<String> = newest.query_row([key], |r| r.get(0))?;
                        let Some(ts) = ts.filter(|ts| ts.as_str() >= &first[..10]).and_then(|ts| currents_core::parse_ts(&ts)) else { continue };
                        tx.execute("UPDATE last_exchange SET at = max(at, ?) WHERE node = ?", params![ts.min(now), of])?;
                    }
                }
            }
            Ok(())
        })
    }

    /// The last stretch of `long` ms or more in which no letter came from another computer than `me`, before one that did: its begin and its end.
    fn last_silence(&self, me: &str, long: i64) -> Result<Option<(i64, i64)>> {
        Ok(self.read().prepare("SELECT before, received FROM (SELECT received, lag(received) OVER (ORDER BY received) AS before FROM messages
                WHERE day != 'local' AND NOT reads_as(node, ?1)) WHERE received - before >= ?2 ORDER BY received DESC LIMIT 1")?
            .query_row(params![me, long], |r| Ok((r.get(0)?, r.get(1)?))).optional()?)
    }

    /// When the first change of `current` came.
    fn first_change_came(&self, current: &str) -> Result<Option<i64>> {
        Ok(self.read().prepare_cached("SELECT min(received) FROM messages WHERE thread = ? AND kind = 'event'")?.query_row([current], |r| r.get(0))?)
    }

    /// At the first start with a version that notes exchanges, the newest letter from another computer stands for each of `nodes`.
    fn begin_exchanges(&self, me: &str, nodes: &[String]) -> Result<()> {
        let mut db = self.conn();
        let tx = db.transaction()?;
        let last: Option<i64> = tx.query_row("SELECT max(received) FROM messages WHERE day != 'local' AND NOT reads_as(node, ?)", [me], |r| r.get(0))?;
        if let Some(at) = last { for n in nodes { tx.execute("INSERT OR IGNORE INTO last_exchange (node, at, stands) VALUES (?, ?, 1)", params![n, at])?; } }
        tx.execute("INSERT OR IGNORE INTO settings (k, v) VALUES (?, '2')", [BEGAN])?;
        tx.commit()?;
        Ok(())
    }
}

impl Node {
    /// An earlier version noted no absence. A long time without a letter from any other computer can have been one, also if letters came since:
    /// that holds what was there then.
    fn silence_before(&self, now: i64) -> Result<()> {
        let Some((since, until)) = self.store.last_silence(&fmt_key(&self.me()), self.long_ms())?.filter(|(_, until)| *until >= now - SILENCE_COUNTS) else { return Ok(()) };
        for current in self.store.event_threads()? {
            if self.store.first_change_came(&current)?.is_none_or(|at| at >= until) || self.others_homes(&current)?.is_none() { continue; }
            self.store.away_sign(&current, since, now)?;
        }
        Ok(())
    }

    /// Older nodes recorded the arrival of each letter but not every exchange. Merge the stretches of
    /// contact with the other members' computers. Mail from outside the group cannot fill a gap. Nobody need have been
    /// away in one, so those computers are only asked, until each has answered (`asked_for_quiet`).
    fn quiet_before(&self, now: i64) -> Result<()> {
        let long = self.long_ms();
        let mut times: HashMap<String, Vec<(i64, i64)>> = HashMap::new();
        let mut groups = Vec::new();
        for current in self.store.event_threads()? {
            let Some(first) = self.store.first_change_came(&current)?.filter(|t| self.is_long(*t, now)) else { continue };
            let Some(homes) = self.others_homes(&current)? else { continue };
            let keys: Vec<String> = homes.iter().map(fmt_key).collect();
            for key in &keys { times.entry(key.clone()).or_default(); }
            groups.push((current, first, keys));
        }
        let Some(earliest) = groups.iter().map(|(_, first, _)| *first).min() else { return Ok(()) };
        {
            // Scan the store once. A writer shared by many currents costs one lookup per letter,
            // and keeps at most one new stretch for each relay interval in the history.
            let db = self.store.read();
            let mut st = db.prepare("SELECT node, received FROM messages WHERE day != 'local' AND received >= ? ORDER BY received")?;
            let mut rows = st.query([earliest])?;
            while let Some(row) = rows.next()? {
                let writer = row.get_ref(0)?.as_str()?;
                let Some(spans) = times.get_mut(writer.trim_end_matches('=')) else { continue };
                let at: i64 = row.get(1)?;
                match spans.last_mut() {
                    Some((_, last)) if at.saturating_sub(*last) < long => *last = at,
                    _ => spans.push((at, at)),
                }
            }
        }
        for (current, first, keys) in groups {
            let mut spans: Vec<_> = keys.iter().flat_map(|key| times[key].iter().copied()).collect();
            spans.sort_unstable();
            let (mut last, mut gap) = (first, None);
            for (begin, end) in spans {
                if begin.saturating_sub(last) >= long { gap = Some(last); }
                last = last.max(end);
            }
            if self.is_long(last, now) { gap = Some(last); }
            // While it is held all of them are asked anyway.
            if let Some(since) = gap { if !self.store.is_held_for_a_sign(&current)? { self.store.quiet_sign(&current, since, now)?; } }
        }
        Ok(())
    }

    /// Called before any exchange. A v1 store already records exchanges. Until one takes place,
    /// checking it again is harmless: the same gap is no second sign.
    pub(crate) fn begin_exchanges(&self) -> Result<()> {
        let began: Option<String> = self.store.read().prepare_cached("SELECT v FROM settings WHERE k = ?")?
            .query_row([BEGAN], |r| r.get(0)).optional()?;
        if began.as_deref() == Some("2") { return Ok(()); }
        if began.is_none() { self.silence_before(now_millis())?; }
        self.quiet_before(now_millis())?;
        if began.is_some() { return Ok(()); }
        let me = self.me();
        let nodes: Vec<String> = self.members.read().unwrap().node_keys().iter().filter(|k| **k != me).map(fmt_key).collect();
        self.store.begin_exchanges(&fmt_key(&me), &nodes)
    }

    /// The same at a start, which an error, as of a full disk, doesn't end: then it is tried again (`begin_if_due`).
    pub(crate) fn begin_exchanges_or_later(&self) {
        let Err(e) = self.begin_exchanges() else { return };
        self.begin_due.store(true, std::sync::atomic::Ordering::Relaxed);
        tracing::warn!("whether this computer missed a change of a current before this version can't be looked at now; until it can, nothing goes out in private currents: {e:#}");
    }

    /// Before a contact is noted, before something goes out in a private current, and every half minute: what failed at the start.
    pub(crate) fn begin_if_due(&self) -> Result<()> {
        use std::sync::atomic::Ordering::Relaxed;
        if !self.begin_due.load(Relaxed) { return Ok(()); }
        self.begin_exchanges().context("whether this computer missed a change of a current can't be looked at now")?;
        if self.begin_due.swap(false, Relaxed) { tracing::info!("whether this computer missed a change of a current has been looked at now"); }
        Ok(())
    }

    /// This node has all that `peer` had at `at`, letters and removals of others among it. Before that is noted, each current is judged by the
    /// contact from before. A letter alone notes nothing: it can come before a removal does.
    pub(crate) fn note_exchange(&self, peer: &PublicKey, at: i64) -> Result<()> {
        self.begin_if_due()?;
        let (key, now) = (fmt_key(peer), now_millis());
        let last = self.store.last_exchange(&key)?;
        if last.is_some_and(|l| l <= now && at < l.saturating_add(NOTE_EVERY)) { return Ok(()); }
        if self.store.exchanges()?.1.is_some_and(|l| self.is_long(l, now)) {
            let known = self.known_homes();
            for current in self.store.event_threads()? { self.keep_if_away(&current, self.out_of_touch_by(&current, || &known)?)?; }
        }
        let full = { let list = self.members.read().unwrap(); list.is_node(peer) && !list.is_scoped(peer) };
        self.store.note_exchange(&key, at.min(now), full)
    }

    /// Those of `names`, members of `current`, with none of whose computers a direct connection is known here: no answer can come from them so far.
    pub(crate) fn never_met(&self, current: &str, names: &[String]) -> Result<Vec<String>> {
        let mut out = Vec::new();
        for (name, homes) in self.homes_in(current)?.0 {
            if homes.is_empty() || !names.contains(&name) { continue; }
            let mut reached = false;
            for h in &homes { reached |= self.store.was_reached(&fmt_key(h))?; }
            if !reached { out.push(name); }
        }
        Ok(out)
    }

    /// Whether a removal of `then` can be missing at `now` for good. Also where `relay_days` is set to more than 14: the others may have 14.
    fn is_long(&self, then: i64, now: i64) -> bool {
        now.saturating_sub(then) >= self.long_ms()
    }

    fn long_ms(&self) -> i64 { (self.relay_ms() as i64).min(crate::store::RELAY_DAYS as i64 * 86_400_000) }

    /// The computers of the others in `current` and of its maker, if somebody else than an agent here can take somebody out of it, and that matters.
    fn others_homes(&self, current: &str) -> Result<Option<HashSet<PublicKey>>> {
        let known = self.known_homes();
        let Some(maker) = self.maker_elsewhere(current, &known)? else { return Ok(None) };
        let homes = self.homes_with(current, maker, &known)?;
        Ok((!homes.is_empty()).then_some(homes))
    }

    /// The computers of the maker of `current` besides this one, none if they aren't known. None where nobody elsewhere can take somebody out of it, or where that doesn't matter.
    fn maker_elsewhere(&self, current: &str, known: &Homes) -> Result<Option<HashSet<PublicKey>>> {
        if dm_pair(current).is_some() { return Ok(None); }
        let Some(state) = self.current_state(current)?.filter(|s| s.created) else { return Ok(None) };
        if !state.private() && !self.has_guests_by(current, &state, known)? { return Ok(None); }
        let (me, mut maker) = (self.me(), self.maker_homes_by(current, known)?);
        if maker.remove(&me) && maker.is_empty() { return Ok(None); }
        Ok(Some(maker))
    }

    fn homes_with(&self, current: &str, maker: HashSet<PublicKey>, known: &Homes) -> Result<HashSet<PublicKey>> {
        let me = self.me();
        Ok(self.homes_in_by(current, known)?.0.into_iter().flat_map(|(_, h)| h).chain(maker).filter(|h| *h != me).collect())
    }

    /// Keeps the sign that `current` was out of touch, if it was.
    pub(crate) fn look_if_away(&self, current: &str) -> Result<()> {
        self.keep_if_away(current, self.out_of_touch(current)?)
    }

    fn keep_if_away(&self, current: &str, since: Option<i64>) -> Result<()> {
        if let Some(since) = since {
            if self.store.away_sign(current, since, now_millis())? {
                tracing::warn!("no computer of the others in {current} was reached since {}: it is asked who is in it", currents_core::ts_from_millis(since));
            }
        }
        Ok(())
    }

    /// Since when no computer of the others in `current` was reached and no letter of theirs came, if that is long ago. None where its maker is at home here alone: nobody
    /// else takes somebody out.
    pub(crate) fn out_of_touch(&self, current: &str) -> Result<Option<i64>> {
        let known = std::cell::OnceCell::new();
        self.out_of_touch_by(current, || known.get_or_init(|| self.known_homes()))
    }

    fn out_of_touch_by<'a>(&self, current: &str, known: impl FnOnce() -> &'a Homes) -> Result<Option<i64>> {
        let now = now_millis();
        let (Some(newest), Some(oldest)) = self.store.exchanges()? else { return Ok(None) };
        if !self.is_long(oldest, now) { return Ok(None); }
        let known = known();
        // One that was never reached itself, as others pass its letters on: then whoever was reached last.
        let reached = |h: &PublicKey| -> Result<i64> { Ok(self.store.last_exchange(&fmt_key(h))?.unwrap_or(newest)) };
        // Mostly it takes no look at the current: its maker is an agent here alone, or was reached lately. Whatever else is so, the answer is None then.
        // No word of theirs adds computers to a name that is known here (`vouched_there`).
        let me = self.me();
        if let Some(maker) = creator_of(current).and_then(|m| known.at(&norm(m))) {
            if maker.len() == 1 && maker.contains(&me) { return Ok(None); }
            for h in maker.iter().filter(|h| **h != me) { if !self.is_long(reached(h)?, now) { return Ok(None); } }
        }
        let Some(maker) = self.maker_elsewhere(current, known)? else { return Ok(None) };
        // The latest of all of them decides, so one that was reached lately is enough. Mostly that is the maker's.
        for h in &maker { if !self.is_long(reached(h)?, now) { return Ok(None); } }
        let homes = self.homes_with(current, maker, known)?;
        if homes.is_empty() { return Ok(None); }
        let mut last = i64::MIN;
        for h in &homes {
            last = last.max(reached(h)?);
            if !self.is_long(last, now) { return Ok(None); }
        }
        Ok(Some(last))
    }

    /// Those of the changes `refused` that opened with a key of this computer and don't count, where no folder was put back: they were judged as
    /// they came. A removal is among them only once it is noted (`note_ended_removal`): one refused for something else is asked for again.
    pub(crate) fn judged_already(&self, refused: &std::collections::HashMap<String, Envelope>) -> Result<HashSet<String>> {
        let mut out = HashSet::new();
        if self.store.was_put_back()? { return Ok(out); }
        for (id, env) in refused {
            let Ok(Some(o)) = env.open_by(&self.opening_keys(env.ts_ms())) else { continue };
            if crate::put_back::removal_in(env, &o).is_none() || self.store.is_refused_removal(id)? { out.insert(id.clone()); }
        }
        Ok(out)
    }

    /// What to say to whoever (`by`) adds `names` to `current` and gives them `items`, where some of these can be missing on a computer that came
    /// into the network after them: those by a key that was replaced longer ago than such letters count, unless their writer's own computer gives
    /// them again (`given_again`). "" if there are none.
    pub(crate) fn lost_by_a_new_key(&self, current: &str, by: &str, names: &[String], items: &[currents_core::current::GrantItem]) -> Result<String> {
        let (view, now, relay, me) = (self.kel_view(), now_millis(), self.relay_ms() as i64, fmt_key(&self.me()));
        // Nearly always nobody has had a new key: then no letter is looked at.
        let earlier: HashSet<PublicKey> = view.states.values().flat_map(|log| &log.eras).filter(|e| e.until.is_some()).map(|e| e.key.id()).collect();
        if earlier.is_empty() { return Ok(String::new()); }
        // From when on a computer that gets it first doesn't take it, whether it is the making of the current, whether its writer's computer can
        // give it again, and whether it does so now.
        let mut ended: Vec<(i64, bool, bool, bool)> = Vec::new();
        // Until when a removal, or the letter by which somebody left, counted at a computer that gets it first then, and whom it names.
        let mut gone: Vec<(i64, &str, Vec<String>)> = Vec::new();
        for item in items {
            let Some(key) = self.store.signed_with(&item.env)?.and_then(|k| currents_core::keys::parse_key(&k).ok()).filter(|k| earlier.contains(k)) else { continue };
            let Some(row) = self.store.row_of(&item.env)? else { continue };
            let Some(era) = view.of(&row.sender).and_then(|log| log.era(&key)) else { continue };
            let Some((until, how)) = era.until else { continue };
            let cosigned = how == currents_core::kel::Ended::CosignedRotation;
            let end = (until as i64).saturating_add(if cosigned { relay } else { 0 });
            if end > now { continue; }
            let event = row.meta.as_deref().and_then(|m| currents_core::current::Meta::stored(m).ok()).and_then(|m| m.event);
            let made = matches!(event, Some(Event::Create { .. }));
            let can = cosigned && era.killed.is_none() && currents_core::parse_ts(&row.ts).is_some_and(|t| t < until as i64);
            let now_given = can && currents_core::addr::same(&row.sender, by) && row.writer.trim_end_matches('=') == me;
            ended.push((end, made, can, now_given));
            match event {
                _ if now_given => {}
                Some(Event::Remove { members }) => gone.push((end, item.env.as_str(), members.iter().map(|m| norm(m)).collect())),
                Some(Event::Leave {}) => gone.push((end, item.env.as_str(), vec![norm(&row.sender)])),
                _ => {}
            }
        }
        if ended.is_empty() { return Ok(String::new()); }
        let (mut old, mut again, mut without, mut fewer) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut still_in = std::collections::BTreeSet::new();
        for n in names {
            // Since when their computer is known: its first certificate for them.
            let Some(since) = self.store.certs_at(Some(n), 0)?.iter().filter_map(|c| currents_core::parse_ts(&c.issued)).min() else { continue };
            let lost: Vec<_> = ended.iter().filter(|(end, ..)| *end <= since).collect();
            match lost.iter().find(|l| l.1) {
                Some((_, _, _, true)) => old.push(n.clone()),
                Some((_, _, true, _)) => again.push(n.clone()),
                Some(_) => without.push(n.clone()),
                None if lost.iter().any(|l| !l.3) => fewer.push(n.clone()),
                None => {}
            }
            still_in.extend(self.out_only_by(current, &gone.iter().filter(|(end, ..)| *end <= since).map(|(_, env, names)| (*env, names.as_slice())).collect::<Vec<_>>())?);
        }
        let shown = |n: &[String]| crate::node::shown_names(&n.join(","));
        let maker = crate::node::shown_names(currents_core::current::creator_of(current).unwrap_or_default());
        let since = format!("{maker} has had a new key since this current was made, and a computer that came into the network later");
        let mut out = String::new();
        if !old.is_empty() {
            out += &format!(". But {}: {since} takes what was signed with the earlier one only with version 0.5.23 or later. If this current stays unknown there, \
                             update that computer", shown(&old));
        }
        if !again.is_empty() {
            out += &format!(". But {}: {since} doesn't take what was signed with the earlier one from others. If this current stays unknown there, {maker} adds them \
                             once more, at the computer where it was made; the new one needs version 0.5.23 or later for that", shown(&again));
        }
        if !without.is_empty() {
            out += &format!(". But {}: {since} doesn't take what was signed with the earlier one. So it may stay unknown there. If it does, make a new current \
                             with the same people", shown(&without));
        }
        if !fewer.is_empty() {
            out += &format!(". But {}: earlier messages can be missing there, as their writers have had a new key since, and that computer came into the network later", shown(&fewer));
        }
        if !still_in.is_empty() {
            let still_in: Vec<String> = still_in.into_iter().collect();
            let all: Vec<String> = still_in.iter().map(|n| format!("@{}", crate::node::shown_names(n))).collect();
            out += &format!(". {} went out of this current by a key that has been replaced since, and a computer that came into the network later doesn't count that. \
                             So that nobody there writes to them, {maker} takes them out once more: currents current remove {} {}",
                            shown(&still_in), crate::node::shown_names(current), all.join(" "));
        }
        Ok(out)
    }

    /// Those of whom only the letters `gone` say that they are out of `current`: they aren't in it, and its maker hasn't taken them out again since.
    fn out_only_by(&self, current: &str, gone: &[(&str, &[String])]) -> Result<Vec<String>> {
        if gone.is_empty() { return Ok(vec![]); }
        let Some(state) = self.current_state(current)? else { return Ok(vec![]) };
        let (maker, steps) = (currents_core::current::creator_of(current).map(norm), self.store.event_steps(current)?);
        let again = |name: &str| steps.iter().filter(|s| Some(norm(&s.2)) == maker && !gone.iter().any(|(env, _)| *env == s.0)).any(|s| {
            let event = currents_core::current::Meta::stored(&s.3).ok().and_then(|m| m.event);
            let after = gone.iter().filter(|(_, names)| names.iter().any(|n| n == name)).all(|(env, _)| steps.iter().any(|g| g.0 == *env && g.1 <= s.1));
            after && matches!(event, Some(Event::Remove { members }) if members.iter().any(|m| norm(m) == name))
        });
        let mut names: Vec<String> = gone.iter().flat_map(|(_, names)| names.iter()).filter(|n| !state.is_member(n) && !again(n)).cloned().collect();
        names.sort();
        names.dedup();
        Ok(names)
    }

    /// `env` opened as `o` and doesn't count. Is it a removal, or the letter by which somebody left, that counted when it was written, so that
    /// only its key has ended since? Then those it names are out for the others, and nothing goes to them from here (`refused_removals`). Only
    /// from a computer of whoever wrote it, or if whoever made the current names it: else somebody with a key that was given up could hold up the others.
    pub(crate) fn note_ended_removal(&self, env: &Envelope, o: &Opened, members: &MemberList) -> Result<()> {
        let Some(removal) = crate::put_back::removal_in(env, o) else { return Ok(()) };
        if self.named_by_the_maker(env, o, &removal.current)? { return self.store.note_refused_removal(&env.id, &removal); }
        let (ts, from) = (env.ts_ms(), &o.header.from);
        let writer = currents_core::keys::parse_key(&env.node)?;
        let at_home = self.agents().iter().any(|a| currents_core::addr::same(&a.name, from) && a.homes.contains(&writer));
        if !at_home { return Ok(()); }
        // As it was judged by whoever got it at once.
        let certs = self.store.certs_at(Some(from), ts)?;
        let then = self.kel_agents_at(members, members.agents(&certs, &|_| None, ts), &certs, ts, ts);
        if env.verify_opened(o, members, &then).is_err() { return Ok(()); }
        self.store.note_refused_removal(&env.id, &removal)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use serde_json::json;

    use super::*;
    use crate::node::tests::sealed_net;

    const DAY: i64 = 86_400_000;

    fn create(members: &[&str]) -> Event {
        Event::Create { private: true, history: Default::default(), topic: String::new(), members: members.iter().map(|m| m.to_string()).collect() }
    }

    /// bob's computer has dana's current, in which bob and ops.fig are, and one that bob made. dana's was last reached `days` ago.
    pub(crate) fn after(days: i64) -> (Node, Node, i64) {
        let (mac, pod, _ops, bob) = sealed_net();
        let dana = pod.held().into_iter().find(|(n, _)| n == "dana").unwrap().1;
        let caller = pod.verify(&crate::node::tests::token(&dana, "dana", &pod)).unwrap();
        let row = pod.current_send(&caller, "dana/plum", json!({ "text": "made" }), Some(&create(&["h.bob", "ops.fig"]))).unwrap().row;
        let env: Envelope = serde_json::from_str(&pod.store.env_state(&row.env_id).unwrap().unwrap().0).unwrap();
        mac.ingest(env).unwrap();
        mac.current_send(&bob, "h.bob/pear", json!({ "text": "made" }), Some(&create(&["dana"]))).unwrap();
        let last = now_millis() - days * DAY;
        mac.store.note_exchange(&fmt_key(&pod.me()), last, false).unwrap();
        (mac, pod, last)
    }

    #[test]
    fn after_a_long_absence_a_current_is_held_until_its_makers_computer_has_answered() {
        let (mac, pod, last) = after(15);
        let held = |c: &str| mac.put_back_hold(c).unwrap().map(|h| (h.away, h.since, h.missing));
        assert_eq!(held("dana/plum"), Some((true, last, vec!["dana".to_string(), "ops.fig".to_string()])));
        assert_eq!(held("h.bob/pear"), None, "nobody else takes out of what bob made");
        // An exchange alone doesn't end it: what is refused or not passed on isn't in it. The same process goes on, as after a sleep.
        let stands = mac.store.now();
        let at = now_millis();
        let (all, ()) = mac.store.counts.of(|| mac.note_exchange(&pod.me(), at).unwrap());
        // The sign is there already. Only the contact needs a write.
        let (sign, new) = mac.store.counts.of(|| mac.store.away_sign("dana/plum", last, now_millis()).unwrap());
        // A later time: the same one once more changes nothing in the store, and nothing is written.
        let (contact, ()) = mac.store.counts.of(|| mac.store.note_exchange(&fmt_key(&pod.me()), at + 1, true).unwrap());
        assert_eq!((new, sign.flushes, contact.flushes), (false, 0, 1), "only the contact waits for the disk");
        assert_eq!(all.flushes, sign.flushes + contact.flushes, "nothing else is written");
        assert_eq!(mac.store.now(), stands, "what is kept of the currents isn't made anew for a contact");
        assert!(held("dana/plum").is_some());
        let said = mac.may_seal_in("dana/plum", None, None, &[mac.me()], None, None).unwrap_err().message;
        assert!(said.contains("no contact with the computers of the others in dana/plum for a long time from") && !said.contains("earlier copy") && said.contains("--to-these"), "{said}");
        let n = mac.asks_for_changes(&pod.me()).unwrap().expect("it is asked");
        mac.heard_changes(&pod.me(), n, now_millis(), now_millis()).unwrap();
        assert_eq!(held("dana/plum"), None);
        assert_eq!(mac.asks_for_changes(&pod.me()).unwrap(), None);
    }

    /// The newest letter of each computer counts, however its key is spelled, with the index and without it; not one from before the days that
    /// are passed on, nor a notice of this computer's own.
    #[test]
    fn the_newest_letter_of_each_computer_counts_with_the_index_and_without() {
        let (mac, pod, _) = after(15);
        let others: Vec<String> = (0..6).map(|_| fmt_key(&currents_core::keys::Seed::generate().public())).collect();
        let now = now_millis();
        let id = mac.store.last_id().unwrap();
        for (n, (days, day, end)) in [(3, "", ""), (4, "", "="), (3, "", ""), (crate::store::RELAY_DAYS as i64 + 2, "", ""), (1, "local", ""), (-1, "", "")].into_iter().enumerate() {
            for older in [2, 0, 1] {
                let ts = currents_core::ts_from_millis(now - days * DAY - older * 60_000);
                mac.store.conn().execute("INSERT INTO messages (env_id, day, ts, sender, sender_sub, recipient, thread, mode, parents, node, received)
                    SELECT ?1, ?2, ?3, sender, sender_sub, recipient, thread, mode, '[]', ?4, received FROM messages WHERE id = ?5",
                    params![format!("made up {n} {older}"), if day.is_empty() { &ts[..10] } else { day }, ts, format!("{}{end}", others[n]), id]).unwrap();
            }
        }
        let long_ago = now - 40 * DAY;
        let mut asked = Vec::new();
        for index in [true, false] {
            if !index { mac.store.conn().execute_batch("DROP INDEX messages_writer").unwrap(); }
            for o in &others { mac.store.conn().execute("INSERT OR REPLACE INTO last_exchange (node, at, stands) VALUES (?, ?, 0)", params![o, long_ago]).unwrap(); }
            let plan: String = mac.store.conn().query_row("EXPLAIN QUERY PLAN SELECT max(ts) FROM messages WHERE node = 'x' AND day != 'local'", [], |r| r.get(3)).unwrap();
            assert_eq!(plan.contains("messages_writer"), index, "{plan}");
            // The first one was reached itself, after it wrote.
            mac.store.conn().execute("UPDATE last_exchange SET at = ? WHERE node = ?", params![now - DAY, others[0]]).unwrap();
            asked.push(mac.store.counts.of(|| mac.store.note_exchange(&fmt_key(&pod.me()), now_millis(), true).unwrap()).0.statements);
            let at: Vec<i64> = others.iter().map(|o| mac.store.last_exchange(o).unwrap().unwrap()).collect();
            assert_eq!(at[..5], [now - DAY, now - 4 * DAY, now - 3 * DAY, long_ago, long_ago], "index: {index}");
            assert!((now..=now_millis()).contains(&at[5]), "a clock ahead counts only up to now: {}", at[5]);
        }
        // With the index each computer is asked for in both spellings, without it one question goes for all of them.
        assert!(asked[1] + others.len() as u64 <= asked[0], "{asked:?}");
    }

    /// A store without room for the index opens and works, and the next start makes it.
    #[test]
    fn with_no_room_for_the_index_the_node_goes_on_and_makes_it_later() {
        let (mac, pod, _) = after(15);
        let there = || mac.store.conn().prepare("SELECT 1 FROM sqlite_schema WHERE name = 'messages_writer'").unwrap().exists([]).unwrap();
        assert!(there());
        let db = mac.store.conn();
        // So many letters that a part of the index is in the log before there is no more room.
        db.execute("WITH RECURSIVE n (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 5000)
                    INSERT INTO messages (env_id, day, ts, sender, sender_sub, recipient, thread, mode, parents, node, received)
                    SELECT 'made up ' || i, day, ts, sender, sender_sub, recipient, thread, mode, '[]', node || i, received
                    FROM n, messages WHERE id = (SELECT max(id) FROM messages)", []).unwrap();
        db.execute_batch("DROP INDEX messages_writer; VACUUM; PRAGMA wal_checkpoint(TRUNCATE); PRAGMA cache_size = 5").unwrap();
        let pages: i64 = db.query_row("PRAGMA page_count", [], |r| r.get(0)).unwrap();
        db.query_row(&format!("PRAGMA max_page_count = {}", pages + 40), [], |_| Ok(())).unwrap();
        let log = || std::fs::metadata(format!("{}-wal", db.path().unwrap())).unwrap().len();
        assert!(db.execute_batch(super::WRITERS).is_err(), "there is no room for it");
        assert!(log() > 0, "a part of it was written");
        super::init(&db).unwrap();
        assert_eq!(log(), 0, "what was written of it is given back");
        drop(db);
        assert!(!there());
        mac.store.note_exchange(&fmt_key(&pod.me()), now_millis(), true).unwrap();
        let db = mac.store.conn();
        db.query_row("PRAGMA max_page_count = 1000000", [], |_| Ok(())).unwrap();
        super::init(&db).unwrap();
        let log = std::fs::metadata(format!("{}-wal", db.path().unwrap())).unwrap().len();
        drop(db);
        assert!(there());
        assert_eq!(log, 0, "what it wrote doesn't stay in the log as well");
    }

    /// Emptying the log can make the store longer, and on a nearly full disk that takes what the start needs: v0.5.23 started there.
    #[test]
    fn a_start_with_no_room_for_the_index_leaves_the_store_and_its_log_as_they_are() {
        // In a folder of its own: other tests look for room beside their stores at the same time.
        let dir = std::env::temp_dir().join(format!("currents-left-as-it-is-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let (store, looks) = (dir.join("mail.sqlite"), dir.join("room.tmp"));
        let opened = Store::open(&store).unwrap();
        let db = opened.conn();
        db.execute_batch("DROP INDEX messages_writer; PRAGMA wal_checkpoint(TRUNCATE);
                          CREATE TABLE more (b BLOB); INSERT INTO more VALUES (randomblob(100000))").unwrap();
        let sizes = || (std::fs::metadata(&store).unwrap().len(), std::fs::metadata(format!("{}-wal", store.display())).unwrap().len());
        let before = sizes();
        assert!(before.1 > 100_000, "the log holds pages that the store doesn't have yet: {before:?}");
        // With a folder in its place, the file that looks for room can't be written, as on a full disk.
        std::fs::create_dir(&looks).unwrap();
        super::init(&db).unwrap();
        assert!(!super::has_index(&db).unwrap());
        assert_eq!(sizes(), before);
        std::fs::remove_dir(&looks).unwrap();
        super::init(&db).unwrap();
        assert!(super::has_index(&db).unwrap());
        assert_eq!(sizes().1, 0);
        drop(db);
        drop(opened);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The contact in between makes the second absence another one. Where that contact was lost, the first one stands, and it is settled.
    #[test]
    fn a_second_absence_holds_again_after_the_first_was_settled() {
        for lost in [false, true] {
            let (mac, pod, first) = after(20);
            let held = || mac.put_back_hold("dana/plum").unwrap().map(|h| (h.away, h.since));
            assert_eq!(held(), Some((true, first)));
            let n = mac.asks_for_changes(&pod.me()).unwrap().expect("it is asked");
            mac.heard_changes(&pod.me(), n, now_millis(), now_millis()).unwrap();
            mac.note_exchange(&pod.me(), now_millis()).unwrap();
            assert_eq!(held(), None);
            let second = if lost { first } else { now_millis() - 15 * DAY };
            mac.store.conn().execute("UPDATE last_exchange SET at = ? WHERE node = ?", params![second, fmt_key(&pod.me())]).unwrap();
            assert_eq!(held(), (!lost).then_some((true, second)), "the contact was lost: {lost}");
        }
    }

    /// How it was reckoned up to v0.5.22: each member compared with every agent, and all of their computers looked at.
    mod before {
        use currents_core::addr::norm;
        use currents_core::current::{creator_of, State};
        use currents_core::keys::parse_key;

        use super::*;

        /// Name, id, key and computers of whom the maker's word brings in.
        pub fn vouched_there(n: &Node, current: &str) -> Vec<(String, String, PublicKey, Vec<PublicKey>)> {
            let members = n.members.read().unwrap().clone();
            let (known, trusted) = (n.agents(), members.node_keys());
            n.latest_vouch(current, &members).unwrap().into_iter().filter_map(|v| {
                if known.iter().map(|a| &a.name).chain(members.members.iter().map(|m| &m.name)).any(|n| currents_core::addr::same(n, &v.name))
                    || members.nodes.iter().any(|n| n.covers(&v.name))
                    || known.iter().any(|a| a.sub == v.sub) { return None; }
                let key = parse_key(&v.key).ok()?;
                let homes: Vec<PublicKey> = v.nodes.iter().filter_map(|n| parse_key(n).ok()).collect();
                (!homes.is_empty() && !homes.iter().any(|h| trusted.contains(h))).then_some((v.name, v.sub, key, homes))
            }).collect()
        }

        pub fn maker_homes(n: &Node, current: &str) -> HashSet<PublicKey> {
            let Some(maker) = creator_of(current).map(norm) else { return HashSet::new() };
            let mut agents = n.agents();
            agents.extend(n.current_vouched(current, &n.members.read().unwrap().clone()).unwrap());
            agents.iter().filter(|a| norm(&a.name) == maker).flat_map(|a| a.homes.iter().copied()).collect()
        }

        pub fn homes_in(n: &Node, current: &str) -> (Vec<(String, HashSet<PublicKey>)>, HashSet<String>) {
            let Some(state) = n.current_state(current).unwrap() else { return Default::default() };
            let list = n.members.read().unwrap().clone();
            let mut agents = n.agents();
            agents.extend(n.current_vouched(current, &list).unwrap());
            let me = n.me();
            let keyless = state.members.keys().filter(|n| !agents.iter().any(|a| norm(&a.name) == **n)).cloned().collect();
            let homes = state.members.keys().map(|n| {
                let homes: HashSet<PublicKey> = agents.iter().filter(|a| norm(&a.name) == *n).flat_map(|a| a.homes.iter().copied()).collect();
                (n.clone(), homes)
            }).filter(|(_, homes)| !homes.contains(&me)).collect();
            (homes, keyless)
        }

        pub fn has_guests(n: &Node, current: &str, state: &State) -> bool {
            let (agents, list) = (n.agents(), n.members.read().unwrap().clone());
            agents.iter().any(|a| state.is_member(&a.name) && a.homes.iter().any(|h| list.is_scoped(h))) || !n.current_vouched(current, &list).unwrap().is_empty()
        }

        pub fn others_homes(n: &Node, current: &str) -> Option<HashSet<PublicKey>> {
            if dm_pair(current).is_some() { return None; }
            let state = n.current_state(current).unwrap().filter(|s| s.created)?;
            if !state.private() && !has_guests(n, current, &state) { return None; }
            let (me, maker) = (n.me(), maker_homes(n, current));
            if maker.contains(&me) && maker.len() == 1 { return None; }
            let homes: HashSet<PublicKey> = homes_in(n, current).0.into_iter().flat_map(|(_, h)| h).chain(maker).filter(|h| *h != me).collect();
            (!homes.is_empty()).then_some(homes)
        }

        pub fn out_of_touch(n: &Node, current: &str) -> Option<i64> {
            let now = now_millis();
            let (Some(newest), Some(oldest)) = n.store.exchanges().unwrap() else { return None };
            if !n.is_long(oldest, now) { return None; }
            let last = others_homes(n, current)?.iter().map(|h| n.store.last_exchange(&fmt_key(h)).unwrap().unwrap_or(newest)).max().unwrap();
            n.is_long(last, now).then_some(last)
        }
    }

    /// Who is at home where and which current was out of touch, reckoned in both ways for many states put together at random.
    #[test]
    fn the_quicker_way_gives_the_same_answers() {
        use currents_core::current::{dm_id, VouchEntry};
        use currents_core::keys::Seed;
        let (mac, pod, _) = after(0);
        let dana = pod.caller_for_tests("dana");
        let comes = |row: crate::store::Row| { mac.ingest(serde_json::from_str(&pod.store.env_state(&row.env_id).unwrap().unwrap().0).unwrap()).unwrap(); };
        let open = Event::Create { private: false, history: Default::default(), topic: String::new(), members: vec!["h.bob".into(), "ops.fig".into()] };
        comes(pod.current_send(&dana, "dana/open", json!({ "text": "made" }), Some(&open)).unwrap().row);
        comes(pod.current_send(&dana, "dana/vouched", json!({ "text": "made" }), Some(&create(&["h.bob", "ops.fig"]))).unwrap().row);
        let keys: Vec<PublicKey> = (0..6).map(|_| Seed::generate().public()).collect();
        let entry = |name: &str, homes: &[PublicKey]| VouchEntry { name: name.into(), sub: format!("agent:vouched-{name}"), key: fmt_key(&Seed::generate().public()), nodes: homes.iter().map(fmt_key).collect() };
        for c in ["dana/open", "dana/vouched"] {
            let members = vec![entry("ops.fig", &keys[4..5]), entry("dana", &keys[4..6])];
            comes(pod.current_send(&dana, c, json!({ "text": "vouched" }), Some(&Event::Vouch { members })).unwrap().row);
        }
        let (list, known) = (mac.members.read().unwrap().clone(), mac.agents());
        let ops = list.node_keys().into_iter().find(|k| *k != mac.me() && *k != pod.me()).unwrap();
        // Always the same ones: a small generator with a fixed start.
        let mut x = 0x9e37_79b9_7f4a_7c15_u64;
        let mut any = |n: usize| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; (x % n as u64) as usize };
        let currents = ["dana/plum".to_string(), "h.bob/pear".into(), "dana/open".into(), "dana/vouched".into(), dm_id("h.bob", "dana"), "dana/none".into()];
        let mut brought = [0; 3];
        let (mut held, mut free, mut twice, mut by_word, mut opened, mut missing) = (0, 0, 0, 0, 0, 0);
        for case in 0..600 {
            // The first four are in the trust file, the last two only in what dana says.
            let places = [mac.me(), pod.me(), ops, keys[0], keys[1], keys[4]];
            let mut agents = Vec::new();
            // Now and then nobody here knows dana and ops.fig but by dana's word.
            let by_word_alone = any(4) == 0;
            for name in ["h.bob", "H.Bob", "dana", "Dana", "ops.fig", "OPS.fig", "ops.wren"] {
                if any(5) < 2 || by_word_alone && !name.ends_with("ob") { continue; }
                let mut a = known[any(known.len())].clone();
                // Now and then one with the id that dana's word gives somebody else.
                (a.name, a.sub) = (name.into(), if any(6) == 0 { "agent:vouched-ops.fig".into() } else { format!("agent:{name}") });
                a.homes = (0..any(3)).map(|_| places[any(places.len())]).collect();
                agents.push(a);
            }
            twice += agents.iter().any(|a| agents.iter().filter(|b| currents_core::addr::same(&a.name, &b.name)).count() > 1) as usize;
            let mut l = list.clone();
            if by_word_alone || any(2) == 0 { for n in &mut l.nodes { n.names.clear(); } }
            for k in &places[2..5] { if any(4) == 0 { l.scoped.push(currents_core::ScopedNode { key: fmt_key(k), share: vec![] }); } }
            // The computer that dana's word names is trusted here itself.
            if any(5) == 0 { l.nodes.push(currents_core::NodeEntry { name: "fifth".into(), key: fmt_key(&keys[4]), addrs: vec![], names: vec![] }); }
            *mac.members.write().unwrap() = l;
            mac.know_only(agents);
            // Most were long ago, so that both answers come often. keys[5] is known by dana's word alone, keys[2] is a computer that is gone.
            mac.store.conn().execute_batch("DELETE FROM last_exchange; DELETE FROM put_back").unwrap();
            let lately = any(3) == 0;
            for k in places[1..].iter().chain([&keys[5], &keys[2]]) {
                if any(4) == 0 { continue; }
                let days = if lately && any(3) == 0 { [0, 1, 13][any(3)] } else { [15, 16, 20, 40][any(4)] };
                mac.store.conn().execute("INSERT INTO last_exchange (node, at, stands) VALUES (?, ?, ?)", params![fmt_key(k), now_millis() - days * DAY - any(9) as i64 * 1000, any(2) as i64]).unwrap();
            }
            let mut want = HashSet::new();
            for c in &currents {
                let there: Vec<_> = mac.vouched_there(c, &mac.members.read().unwrap().clone()).unwrap().into_iter().map(|a| (a.name, a.sub, a.key, a.homes)).collect();
                assert_eq!(there, before::vouched_there(&mac, c), "case {case}, {c}: whom dana's word brings in");
                brought[there.len()] += 1;
                let sorted = |(mut homes, keyless): (Vec<(String, HashSet<PublicKey>)>, HashSet<String>)| { homes.sort_by(|a, b| a.0.cmp(&b.0)); (homes, keyless) };
                assert_eq!(sorted(mac.homes_in(c).unwrap()), sorted(before::homes_in(&mac, c)), "case {case}, {c}: who is at home where");
                assert_eq!(mac.maker_homes(c).unwrap(), before::maker_homes(&mac, c), "case {case}, {c}: where the maker is at home");
                assert_eq!(mac.others_homes(c).unwrap(), before::others_homes(&mac, c), "case {case}, {c}: the others' computers");
                if let Some(state) = mac.current_state(c).unwrap() {
                    let guests = before::has_guests(&mac, c, &state);
                    assert_eq!(mac.has_guests(c, &state).unwrap(), guests, "case {case}, {c}: guests");
                    opened += (!state.private() && guests) as usize;
                }
                let since = before::out_of_touch(&mac, c);
                assert_eq!(mac.out_of_touch(c).unwrap(), since, "case {case}, {c}: out of touch since");
                if let Some(since) = since {
                    held += 1;
                    missing += before::others_homes(&mac, c).unwrap().iter().any(|h| mac.store.last_exchange(&fmt_key(h)).unwrap().is_none()) as usize;
                    by_word += before::maker_homes(&mac, c).contains(&keys[5]) as usize;
                    want.insert(format!("{AWAY}{since}:{c}"));
                } else { free += before::others_homes(&mac, c).is_some() as usize; }
            }
            // A contact keeps a sign for just these.
            mac.note_exchange(&Seed::generate().public(), now_millis()).unwrap();
            let signs: HashSet<String> = mac.store.conn().prepare("SELECT sign FROM put_back").unwrap().query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
            assert_eq!(signs, want, "case {case}");
        }
        let all = [held, free, twice, by_word, opened, missing, brought[0], brought[1], brought[2]];
        assert!(all.iter().all(|n| *n >= 20), "each kind of state came often enough: {all:?}");
    }

    #[test]
    fn less_than_relay_days_or_nothing_known_holds_nothing() {
        let (mac, pod, _) = after(13);
        assert_eq!(mac.put_back_hold("dana/plum").unwrap(), None);
        mac.store.conn().execute("DELETE FROM last_exchange", []).unwrap();
        assert_eq!(mac.put_back_hold("dana/plum").unwrap(), None);
        // The first start with this version: the newest letter from elsewhere stands for all.
        mac.store.conn().execute("UPDATE messages SET received = received - ?", [15 * DAY]).unwrap();
        mac.begin_exchanges().unwrap();
        assert!(mac.put_back_hold("dana/plum").unwrap().is_some());
        assert_eq!(mac.asks_for_changes(&pod.me()).unwrap().is_some(), mac.store.has_setting(BEGAN).unwrap());
    }

    /// Two that were out of touch at the same time must not free each other, nor wait for each other where the maker has answered: dana made this
    /// one, so dana's answer counts though dana's computer was away, too.
    #[test]
    fn who_was_away_too_frees_nothing_but_what_they_made() {
        let (mac, pod, _) = after(15);
        let unsure: HashSet<String> = ["dana/plum".to_string()].into();
        let n = mac.asks_for_changes(&pod.me()).unwrap().or_else(|| { mac.put_back_hold("dana/plum").unwrap(); mac.asks_for_changes(&pod.me()).unwrap() }).unwrap();
        // As if that computer were another member's, not the maker's.
        mac.heard_changes_but(&pod.me(), n, now_millis(), now_millis(), Some(&unsure)).unwrap();
        assert!(mac.store.answered_unsure(&fmt_key(&pod.me()), "dana/plum").unwrap());
        assert_eq!(mac.put_back_hold("dana/plum").unwrap(), None, "the maker knows");
        assert_eq!(mac.asks_for_changes(&pod.me()).unwrap(), None, "it is free, so nobody is asked again");
        mac.heard_changes(&pod.me(), n, now_millis(), now_millis()).unwrap();
        assert!(!mac.store.answered_unsure(&fmt_key(&pod.me()), "dana/plum").unwrap());
    }

    /// The first start with this version, after letters have come again: what an earlier one did not note is seen by the silence before them.
    #[test]
    fn a_silence_before_the_first_start_holds_what_was_there_then() {
        for (days, ago, held) in [(15, 0, true), (13, 0, false), (15, 59, true), (15, 61, false)] {
            let (mac, pod, _) = after(0);
            mac.store.conn().execute("DELETE FROM last_exchange", []).unwrap();
            mac.store.conn().execute("UPDATE messages SET received = received - ? WHERE NOT reads_as(node, ?)", params![days * DAY, fmt_key(&mac.me())]).unwrap();
            // Then a letter from there, in a current made after it.
            let dana = pod.caller_for_tests("dana");
            let row = pod.current_send(&dana, "dana/fir", json!({ "text": "made" }), Some(&create(&["h.bob", "ops.fig"]))).unwrap().row;
            mac.ingest(serde_json::from_str(&pod.store.env_state(&row.env_id).unwrap().unwrap().0).unwrap()).unwrap();
            mac.store.conn().execute("UPDATE messages SET received = received - ?", [ago * DAY]).unwrap();
            // From the end of the gap to now there is word from dana at least every ten days.
            for back in (0..ago).step_by(10) {
                let row = pod.current_send(&dana, "dana/fir", json!({ "text": format!("day {back}") }), None).unwrap().row;
                mac.ingest(serde_json::from_str(&pod.store.env_state(&row.env_id).unwrap().unwrap().0).unwrap()).unwrap();
                mac.store.conn().execute("UPDATE messages SET received = received - ? WHERE env_id = ?", params![back * DAY, row.env_id]).unwrap();
            }
            mac.store.note_exchange(&fmt_key(&pod.me()), now_millis(), false).unwrap(); // nothing is silent now
            mac.begin_exchanges().unwrap();
            assert_eq!(mac.put_back_hold("dana/plum").unwrap().is_some(), held, "{days} days, {ago} days ago");
            assert_eq!(mac.asks_for_changes(&pod.me()).unwrap().is_some(), days > 14, "longer ago it is asked all the same");
            assert_eq!(mac.put_back_hold("dana/fir").unwrap(), None, "made after it");
            assert_eq!(mac.put_back_hold("h.bob/pear").unwrap(), None, "made here");
        }
    }

    #[test]
    fn an_old_store_without_a_gap_needs_no_write_until_an_exchange() {
        let (mac, pod, _) = after(0);
        let version = || mac.store.read().query_row("SELECT v FROM settings WHERE k = ?", [BEGAN], |r| r.get::<_, String>(0)).unwrap();
        mac.store.conn().execute("INSERT OR REPLACE INTO settings (k, v) VALUES (?, '1')", [BEGAN]).unwrap();
        mac.store.conn().execute_batch("PRAGMA query_only = ON").unwrap();
        mac.begin_exchanges().unwrap();
        assert_eq!(version(), "1");
        mac.store.conn().execute_batch("PRAGMA query_only = OFF").unwrap();
        mac.store.note_exchange(&fmt_key(&pod.me()), now_millis(), false).unwrap();
        assert_eq!(version(), "2");
    }

    /// Mail from others goes on, and only those in dana/plum wrote nothing: nobody need have been away. So they are asked, and nothing is held.
    #[test]
    fn unrelated_mail_hides_no_quiet_time_even_after_the_first_upgrade() {
        for upgraded in [false, true] {
            let (mac, pod, _) = after(0);
            let now = now_millis();
            {
                let db = mac.store.conn();
                db.execute("UPDATE messages SET received = ? WHERE thread = 'dana/plum'", [now - 15 * DAY]).unwrap();
                db.execute("UPDATE messages SET node = ?, received = ? WHERE thread = 'h.bob/pear'", params![fmt_key(&stranger()), now - 7 * DAY]).unwrap();
                if upgraded { db.execute("INSERT OR REPLACE INTO settings (k, v) VALUES (?, '1')", [BEGAN]).unwrap(); }
            }
            mac.begin_exchanges().unwrap();
            assert_eq!(mac.put_back_hold("dana/plum").unwrap(), None);
            let n = mac.asks_for_changes(&pod.me()).unwrap().expect("it is asked");
            mac.heard_changes(&pod.me(), n, now, now).unwrap();
            mac.store.conn().execute_batch("PRAGMA query_only = ON").unwrap();
            mac.begin_exchanges().unwrap();
            mac.store.conn().execute_batch("PRAGMA query_only = OFF").unwrap();
            assert_eq!(mac.asks_for_changes(&pod.me()).unwrap(), None, "once it has answered it isn't asked again");
        }
    }

    /// Where dana's computer is gone for good, another one gives the changes of dana's current also after `relay_days`: to those it was sealed to,
    /// and nothing else that old.
    #[test]
    fn an_old_change_is_given_to_whom_it_was_sealed() {
        let (mut mac, pod, _) = after(15);
        mac.opts.relay_days = 14;
        let who = mac.caller_for_tests("h.bob");
        let letter = mac.current_send(&who, "h.bob/pear", json!({ "text": "tea?" }), None).unwrap().row.env_id;
        let change: String = mac.store.read().query_row("SELECT env_id FROM messages WHERE thread = 'dana/plum' AND kind = 'event'", [], |r| r.get(0)).unwrap();
        // Both as if another computer had written them long ago.
        let old = currents_core::ts_from_millis(now_millis() - 20 * DAY);
        mac.store.conn().execute("UPDATE messages SET ts = ?1, received = ?2, node = ?3 WHERE env_id IN (?4, ?5)",
                                 params![old, now_millis() - 20 * DAY, fmt_key(&stranger()), letter, change]).unwrap();
        let served = mac.served_for(&pod.me());
        assert!(mac.store.served_envelopes(&[letter.clone(), change.clone()], &served).unwrap().is_empty(), "neither is passed on any more");
        assert!(mac.old_change_for(&pod.me(), &change).unwrap().is_some());
        assert!(mac.old_change_for(&pod.me(), &letter).unwrap().is_none(), "no change");
        assert!(mac.old_change_for(&stranger(), &change).unwrap().is_none(), "not sealed to that one");
    }

    /// bob's computer and dana's know each other only through a third one.
    #[test]
    fn who_is_known_only_through_another_is_not_away() {
        let begun = |days: i64| {
            let (mac, pod, _) = after(0);
            mac.store.conn().execute("DELETE FROM last_exchange", []).unwrap();
            mac.store.conn().execute("UPDATE messages SET received = received - ?", [days * DAY]).unwrap();
            mac.begin_exchanges().unwrap();
            let third = mac.members.read().unwrap().node_keys().into_iter().find(|k| *k != mac.me() && *k != pod.me()).unwrap();
            (mac, pod, third)
        };
        let (mac, pod, third) = begun(1);
        mac.note_exchange(&third, now_millis()).unwrap();
        // Two weeks later: the third one was reached every day.
        mac.store.conn().execute("UPDATE last_exchange SET at = at - ? WHERE node = ?", params![15 * DAY, fmt_key(&pod.me())]).unwrap();
        assert_eq!(mac.out_of_touch("dana/plum").unwrap(), None);
        assert_eq!(mac.put_back_hold("dana/plum").unwrap(), None);
        // Nobody wrote for so long before the update: it is held, no answer comes through the third one, and the word lets one post through.
        let (mac, _pod, third) = begun(15);
        mac.note_exchange(&third, now_millis()).unwrap();
        let who = mac.caller_for_tests("h.bob");
        let n = mac.asks_for_changes(&third).unwrap().unwrap();
        mac.heard_changes(&third, n, now_millis(), now_millis()).unwrap();
        let mut post = json!({ "current": "dana/plum", "text": "tea?" });
        for _ in 0..2 {
            post.as_object_mut().unwrap().remove("to_these");
            let e = mac.from_agent(&who, &post).err().expect("held");
            assert!(e.message.contains("No direct connection from here to the computer of dana is known"), "{}", e.message);
            let held = e.held.unwrap();
            post["to_these"] = held["word"].clone();
            mac.from_agent(&who, &post).unwrap();
        }
        // The first one reached after an absence can be a new one.
        let (mac, _pod, _) = begun(15);
        mac.note_exchange(&stranger(), now_millis()).unwrap();
        assert!(mac.put_back_hold("dana/plum").unwrap().is_some());
    }

    /// A letter by dana, written `days` ago, that comes to bob's computer now, through a third one as well as from dana's.
    fn letter(mac: &Node, pod: &Node, days: i64) {
        let row = pod.post(&pod.caller_for_tests("dana"), &json!({ "to": "h.bob", "mode": "private", "text": currents_core::b64u(&currents_core::random_bytes::<9>()) })).unwrap().row;
        mac.ingest(serde_json::from_str(&pod.store.env_state(&row.env_id).unwrap().unwrap().0).unwrap()).unwrap().expect("it is new");
        let ts = currents_core::ts_from_millis(now_millis() - days * DAY);
        mac.store.conn().execute("UPDATE messages SET ts = ?1, day = ?2 WHERE env_id = ?3", params![ts, &ts[..10], row.env_id]).unwrap();
    }

    /// A computer that is trusted in full and that is no member's.
    fn third(mac: &Node, pod: &Node) -> PublicKey {
        mac.members.read().unwrap().node_keys().into_iter().find(|k| *k != mac.me() && *k != pod.me()).unwrap()
    }

    /// bob's computer started anew with the same folder.
    fn again(mac: Node) -> Node {
        let (list, path) = (mac.members.read().unwrap().clone(), mac.store.read().path().unwrap().to_string());
        let (seed, held) = (mac.own_seed().clone(), mac.held());
        drop(mac); // it has the store for itself
        let node = Node::new(Store::open(std::path::Path::new(&path)).unwrap(), list, seed, Default::default(), tokio::sync::mpsc::channel(32).0);
        node.opts.identities.write().unwrap().extend(held);
        node
    }

    /// Whatever the day on which the letter was written that a third computer passes on: the time before it is seen.
    #[test]
    fn a_letter_after_an_absence_does_not_hide_it() {
        for (days, restart) in [(10, false), (1, false), (10, true), (1, true)] {
            let (mac, pod, last) = after(20);
            letter(&mac, &pod, days);
            let mac = if restart { again(mac) } else { mac };
            mac.note_exchange(&third(&mac, &pod), now_millis()).unwrap();
            assert_eq!(mac.put_back_hold("dana/plum").unwrap().map(|h| (h.away, h.since)), Some((true, last)), "written {days} days ago, restart: {restart}");
        }
    }

    /// The same where the one that passes it on was reached all the time, and only dana's was not.
    #[test]
    fn a_letter_after_an_absence_through_one_reached_every_day_does_not_hide_it() {
        let (mac, pod, last) = after(20);
        let every_day = third(&mac, &pod);
        mac.store.note_exchange(&fmt_key(&every_day), now_millis() - DAY, false).unwrap();
        letter(&mac, &pod, 1);
        mac.note_exchange(&every_day, now_millis()).unwrap();
        assert_eq!(mac.put_back_hold("dana/plum").unwrap().map(|h| (h.away, h.since)), Some((true, last)));
    }

    /// Reached itself once, and since then only through a third computer.
    #[test]
    fn letters_through_a_third_computer_are_contact() {
        for restart in [false, true] {
            let (mac, pod, _) = after(0);
            for day in 1..=20 {
                mac.store.conn().execute("UPDATE last_exchange SET at = at - ?", [DAY]).unwrap();
                letter(&mac, &pod, 0);
                if day < 20 { mac.note_exchange(&third(&mac, &pod), now_millis()).unwrap(); }
            }
            let mac = if restart { again(mac) } else { mac };
            mac.note_exchange(&third(&mac, &pod), now_millis()).unwrap();
            assert_eq!(mac.put_back_hold("dana/plum").unwrap(), None, "restart: {restart}");
            // Then dana writes nothing for so long, though the third one is reached.
            mac.store.conn().execute("UPDATE last_exchange SET at = at - ? WHERE node = ?", params![15 * DAY, fmt_key(&pod.me())]).unwrap();
            assert!(mac.put_back_hold("dana/plum").unwrap().is_some());
        }
    }

    /// A letter can come before a removal that the same computer passes on: only a whole exchange notes it, and only with one trusted in full.
    #[test]
    fn a_letter_alone_is_no_contact() {
        let (mac, pod, last) = after(5);
        let made = currents_core::ts_from_millis(last);
        mac.store.conn().execute("UPDATE messages SET ts = ?1, day = ?2", params![made, &made[..10]]).unwrap();
        let at = |mac: &Node| mac.store.last_exchange(&fmt_key(&pod.me())).unwrap().unwrap();
        letter(&mac, &pod, 1);
        assert_eq!(at(&mac), last);
        mac.note_exchange(&stranger(), now_millis()).unwrap();
        assert_eq!(at(&mac), last);
        mac.note_exchange(&third(&mac, &pod), now_millis()).unwrap();
        assert!((now_millis() - DAY - at(&mac)).abs() < DAY / 2);
    }

    /// A current of dana's with h.bob and `members`, in which nobody wrote for 20 days, though nobody was away. fourth has the agents of a.
    fn quiet_for_20_days(members: &[&str]) -> (Node, Node, Node, PublicKey) {
        let (mac, pod, ops, _) = sealed_net();
        let fourth = currents_core::keys::Seed::generate();
        // pod's doesn't know that one: it has shown no key that a letter could be sealed to.
        mac.members.write().unwrap().nodes.push(currents_core::NodeEntry { name: "fourth".into(), key: fmt_key(&fourth.public()), names: vec!["a.".into()], addrs: vec![] });
        for (by, name) in [(ops.own_seed(), "ops.wren"), (ops.own_seed(), "ops.moss"), (&fourth, "a.fern")] { // ops.fig has no key here
            let cert = currents_core::cert::Cert::issue(by, None, name, &currents_core::keys::Seed::generate().public(), &currents_core::now_ts());
            mac.take_cert(&cert).unwrap();
            if !name.starts_with("a.") { pod.take_cert(&cert).unwrap(); }
        }
        let all: Vec<&str> = std::iter::once("h.bob").chain(members.iter().copied()).collect();
        comes(&mac, &change(&pod, create(&all)));
        mac.store.conn().execute("UPDATE messages SET received = received - ?", [20 * DAY]).unwrap();
        for node in [pod.me(), ops.me(), fourth.public()] { mac.store.note_exchange(&fmt_key(&node), now_millis(), false).unwrap(); }
        assert_eq!(mac.out_of_touch("dana/plum").unwrap(), None, "nobody was away");
        (mac, pod, ops, fourth.public())
    }

    /// What dana does in dana/plum on `pod`.
    fn change(pod: &Node, event: Event) -> Envelope {
        let row = pod.current_send(&pod.caller_for_tests("dana"), "dana/plum", json!({ "text": "x" }), Some(&event)).unwrap().row;
        serde_json::from_str(&pod.store.env_state(&row.env_id).unwrap().unwrap().0).unwrap()
    }

    fn comes(to: &Node, env: &Envelope) { to.ingest(env.clone()).unwrap().expect("it is new"); }

    /// After the update every computer of a quiet current is asked until it has answered, and nothing is held, whoever answers or is gone.
    #[test]
    fn a_quiet_current_is_asked_after_the_update_and_never_held() {
        for (members, answer) in [(&["ops.wren"][..], &["pod"][..]), (&[], &[]), (&["ops.wren"], &["ops"]), (&["ops.wren", "a.fern"], &["ops", "fourth"]),
                                  (&["ops.wren", "ops.moss"], &["ops"]), (&["ops.wren", "a.fern"], &["ops"]), (&["ops.fig"], &["ops"])] {
            let (mac, pod, ops, fourth) = quiet_for_20_days(members);
            mac.begin_exchanges().unwrap();
            let case = format!("besides dana and bob: {members:?}, answered: {answer:?}");
            let free = || {
                assert_eq!(mac.put_back_hold("dana/plum").unwrap(), None, "{case}");
                assert!(mac.may_seal_in("dana/plum", None, None, &[mac.me()], None, None).is_ok(), "{case}: no post takes a word");
            };
            free();
            let computers = [("pod", pod.me()), ("ops", ops.me()), ("fourth", fourth)];
            let n = mac.asks_for_changes(&pod.me()).unwrap().expect("it is asked");
            assert!(computers.iter().all(|(_, key)| mac.asks_for_changes(key).unwrap() == Some(n)), "{case}: all are asked");
            for (name, key) in &computers {
                if answer.contains(name) { mac.heard_changes(key, n, now_millis(), now_millis()).unwrap(); }
                mac.note_exchange(key, now_millis()).unwrap();
            }
            free();
            // However long it takes.
            mac.store.conn().execute("UPDATE put_back SET at = at - ?", [400 * DAY]).unwrap();
            mac.begin_exchanges().unwrap();
            for (name, key) in &computers { assert_eq!(mac.asks_for_changes(key).unwrap().is_none(), answer.contains(name), "{case}: {name}"); }
            free();
        }
    }

    /// The removal that was missed in a quiet time comes with an answer, or before it with the mail: those here who are in that current hear once who
    /// is out, since when, and which posts went to them after it. No post takes a word.
    #[test]
    fn a_removal_missed_in_a_quiet_time_is_told_when_an_answer_brings_it() {
        for answered in [true, false] {
            let (mac, pod, _ops, _) = quiet_for_20_days(&["ops.wren"]);
            let bob = mac.caller_for_tests("h.bob");
            let post = |text: &str| {
                std::thread::sleep(std::time::Duration::from_millis(5));
                let id = mac.current_send(&bob, "dana/plum", json!({ "text": text }), None).unwrap().row.env_id;
                std::thread::sleep(std::time::Duration::from_millis(5));
                id
            };
            let before = post("before it");
            let removal = change(&pod, Event::Remove { members: vec!["ops.wren".into()] });
            let old = post("after it");
            mac.begin_exchanges().unwrap();
            let new = post("after the update");
            let n = mac.asks_for_changes(&pod.me()).unwrap().expect("it is asked");
            comes(&mac, &removal);
            if answered { mac.heard_changes(&pod.me(), n, now_millis(), now_millis()).unwrap(); }
            let waiting = mac.say_late_changes(&[]).unwrap();
            mac.say_late_changes(&waiting).unwrap();
            let told: Vec<String> = mac.store.read().prepare("SELECT text FROM messages WHERE thread = 'put-back' AND recipient = 'h.bob'").unwrap()
                .query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
            assert_eq!(told.len(), 1, "{told:?}");
            let has = |t: &str| told[0].contains(t);
            assert!(has("dana/plum") && has(&format!("No longer in it: ops.wren (since {}Z)", &removal.ts[..16])), "{told:?}");
            assert!(has(&currents_core::short_id(&old)) && has(&currents_core::short_id(&new)) && !has(&currents_core::short_id(&before)), "{told:?}");
            assert_eq!(has("as far as known here"), !answered, "{told:?}");
            assert_eq!(mac.put_back_hold("dana/plum").unwrap(), None);
            post("without a word");
        }
    }

    /// Whoever was away there itself may learn of a removal later. As nothing waits for it, it is asked again once an hour, not at each contact.
    #[test]
    fn who_was_away_in_a_quiet_current_is_asked_again_each_hour_until_its_maker_has_answered() {
        let (mac, pod, ops, _) = quiet_for_20_days(&["ops.wren"]);
        mac.begin_exchanges().unwrap();
        let n = mac.asks_for_changes(&ops.me()).unwrap().unwrap();
        let unsure: HashSet<String> = ["dana/plum".to_string()].into();
        let mut asks = |ago: i64| {
            mac.heard_changes_but(&ops.me(), n, now_millis(), now_millis() - ago, Some(&unsure)).unwrap();
            mac.asks_for_changes(&ops.me()).unwrap().is_some()
        };
        assert_eq!((asks(0), asks(2 * 3_600_000)), (false, true));
        mac.heard_changes(&pod.me(), n, now_millis(), now_millis()).unwrap();
        assert!(!asks(2 * 3_600_000), "the maker knows");
    }

    fn stranger() -> PublicKey { currents_core::keys::Seed::from_bytes([7; 32]).public() }

    /// Two that were out of touch at the same time must not wait for each other.
    #[test]
    fn one_that_was_away_itself_still_answers() {
        let (mac, pod, _) = after(15);
        assert!(mac.put_back_hold("dana/plum").unwrap().is_some());
        mac.synced.lock().unwrap().insert(pod.me(), now_millis());
        let (_, _, whole, unsure) = mac.changes_for(&pod.me(), 0).unwrap().unwrap();
        assert!(whole && unsure == ["dana/plum"], "{unsure:?}");
        mac.sign("test:1").unwrap();
        assert!(!mac.changes_for(&pod.me(), 0).unwrap().unwrap().2, "a folder put back from a copy can lack something");
    }
}
