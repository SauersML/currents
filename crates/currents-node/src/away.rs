//! A computer that was out of touch for so long that a removal can be missing here for good.
//!
//! `relay_days` after a new key, a letter by the one before counts at no computer that first gets it then, a removal among them, and other
//! computers don't pass it on any more. So whoever comes back after that can lack that somebody was taken out, and nothing says so. A current
//! none of whose other members' computers was reached for that long is held as after a folder was put back from a copy (`put_back`): until
//! every computer of its maker has said who was added and taken out, or one of each member; where the maker's can't be reached, one of each other member.
//! And a removal that comes and doesn't count holds its current by itself (`note_ended_removal`).

use std::collections::HashSet;

use anyhow::Result;
use currents_core::addr::norm;
use currents_core::current::{dm_pair, Event};
use currents_core::envelope::{Envelope, Opened};
use currents_core::keys::{fmt_key, PublicKey};
use currents_core::MemberList;
use currents_core::now_millis;
use rusqlite::{params, OptionalExtension};

use crate::node::Node;
use crate::store::Store;

const TABLE: &str = "
    -- When this node last had all that another computer had; or, if that is later, when the newest letter of that computer was written that had come
    -- by the end of an exchange with a third one.
    -- `stands`: it wasn't noted, a letter from anywhere stands for it (`begin_exchanges`).
    CREATE TABLE IF NOT EXISTS last_exchange (node TEXT PRIMARY KEY, at INTEGER NOT NULL, stands INTEGER NOT NULL DEFAULT 0) WITHOUT ROWID;
    -- Currents of which a computer has answered that it was out of touch there itself: that answer doesn't count for them (`Node::unsure_of`).
    CREATE TABLE IF NOT EXISTS answered_unsure (node TEXT NOT NULL, current TEXT NOT NULL, PRIMARY KEY (node, current)) WITHOUT ROWID;";
/// Instead of a current in `answered_unsure`: that computer has a version that doesn't say of which it is unsure.
pub(crate) const SAYS_NOTHING: &str = "";
/// Set once the table has its first rows.
const BEGAN: &str = "last_exchange_began";
/// A silence that ended longer ago than this (ms) before the first start with a version that notes exchanges holds nothing.
const SILENCE_COUNTS: i64 = 60 * 86_400_000;
/// A sign of this kind is for one current alone.
pub(crate) const AWAY: &str = "away:";
/// Whole exchanges come every few seconds: noted is one in so long (ms).
const NOTE_EVERY: i64 = 600_000;

pub(crate) fn init(db: &rusqlite::Connection) -> Result<()> {
    db.execute_batch(TABLE)?;
    Ok(())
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
        let mut db = self.conn();
        let tx = db.transaction()?;
        tx.execute("INSERT INTO last_exchange (node, at) VALUES (?, ?) ON CONFLICT DO UPDATE SET at = excluded.at, stands = 0", params![node, at])?;
        // From here on what is noted counts. One that this computer never reaches itself, as others pass its letters on, would seem away for good.
        tx.execute("DELETE FROM last_exchange WHERE stands", [])?;
        if letters {
            let now = now_millis();
            let first = currents_core::ts_from_millis(now - crate::store::RELAY_DAYS as i64 * 86_400_000);
            let wrote: Vec<(String, String)> = tx.prepare_cached("SELECT node, max(ts) FROM messages WHERE day >= ? AND day != 'local' GROUP BY node")?
                .query_map([&first[..10]], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
            for (of, ts) in wrote {
                let (Ok(of), Some(ts)) = (currents_core::keys::parse_key(&of), currents_core::parse_ts(&ts)) else { continue };
                tx.execute("UPDATE last_exchange SET at = max(at, ?) WHERE node = ?", params![ts.min(now), fmt_key(&of)])?;
            }
        }
        tx.commit()?;
        Ok(())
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
        if self.has_setting(BEGAN)? { return Ok(()); }
        let mut db = self.conn();
        let tx = db.transaction()?;
        let last: Option<i64> = tx.query_row("SELECT max(received) FROM messages WHERE day != 'local' AND NOT reads_as(node, ?)", [me], |r| r.get(0))?;
        if let Some(at) = last { for n in nodes { tx.execute("INSERT OR IGNORE INTO last_exchange (node, at, stands) VALUES (?, ?, 1)", params![n, at])?; } }
        tx.execute("INSERT OR IGNORE INTO settings (k, v) VALUES (?, '1')", [BEGAN])?;
        tx.commit()?;
        Ok(())
    }
}

impl Node {
    /// At each start, before anything is sent.
    pub(crate) fn begin_exchanges(&self) -> Result<()> {
        let me = self.me();
        if !self.store.has_setting(BEGAN)? {
            // An earlier version noted no absence. A long time without a letter from elsewhere can have been one, also if letters came since.
            if let Some((since, until)) = self.store.last_silence(&fmt_key(&me), self.long_ms())?.filter(|(_, until)| *until >= now_millis() - SILENCE_COUNTS) {
                for current in self.store.event_threads()? {
                    if self.store.first_change_came(&current)?.is_none_or(|at| at >= until) || self.others_homes(&current)?.is_none() { continue; }
                    self.store.away_sign(&current, since, now_millis())?;
                }
            }
        }
        let nodes: Vec<String> = self.members.read().unwrap().node_keys().iter().filter(|k| **k != me).map(fmt_key).collect();
        self.store.begin_exchanges(&fmt_key(&me), &nodes)
    }

    /// This node has all that `peer` had at `at`, letters and removals of others among it. Before that is noted, each current is judged by the
    /// contact from before. A letter alone notes nothing: it can come before a removal does.
    pub(crate) fn note_exchange(&self, peer: &PublicKey, at: i64) -> Result<()> {
        let (key, now) = (fmt_key(peer), now_millis());
        let last = self.store.last_exchange(&key)?;
        if last.is_some_and(|l| l <= now && at < l.saturating_add(NOTE_EVERY)) { return Ok(()); }
        if self.store.exchanges()?.1.is_some_and(|l| self.is_long(l, now)) {
            for current in self.store.event_threads()? { self.look_if_away(&current)?; }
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
        if dm_pair(current).is_some() { return Ok(None); }
        let Some(state) = self.current_state(current)?.filter(|s| s.created) else { return Ok(None) };
        if !state.private() && !self.has_guests(current, &state)? { return Ok(None); }
        let (me, maker) = (self.me(), self.maker_homes(current)?);
        if maker.contains(&me) && maker.len() == 1 { return Ok(None); }
        let homes: HashSet<PublicKey> = self.homes_in(current)?.0.into_iter().flat_map(|(_, h)| h).chain(maker).filter(|h| *h != me).collect();
        Ok((!homes.is_empty()).then_some(homes))
    }

    /// Keeps the sign that `current` was out of touch, if it was.
    pub(crate) fn look_if_away(&self, current: &str) -> Result<()> {
        if let Some(since) = self.out_of_touch(current)? {
            if self.store.away_sign(current, since, now_millis())? {
                tracing::warn!("no computer of the others in {current} was reached since {}: it is asked who is in it", currents_core::ts_from_millis(since));
            }
        }
        Ok(())
    }

    /// Since when no computer of the others in `current` was reached and no letter of theirs came, if that is long ago. None where its maker is at home here alone: nobody
    /// else takes somebody out.
    pub(crate) fn out_of_touch(&self, current: &str) -> Result<Option<i64>> {
        let now = now_millis();
        let (Some(newest), Some(oldest)) = self.store.exchanges()? else { return Ok(None) };
        if !self.is_long(oldest, now) { return Ok(None); }
        let Some(homes) = self.others_homes(current)? else { return Ok(None) };
        let mut last = i64::MIN;
        for h in &homes {
            // One that was never reached itself, as others pass its letters on: then whoever was reached last.
            last = last.max(self.store.last_exchange(&fmt_key(h))?.unwrap_or(newest));
        }
        Ok(self.is_long(last, now).then_some(last))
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
        mac.note_exchange(&pod.me(), now_millis()).unwrap();
        assert!(held("dana/plum").is_some());
        let said = mac.may_seal_in("dana/plum", None, None, &[mac.me()], None, None).unwrap_err().message;
        assert!(said.contains("no contact with the computers of the others in dana/plum for a long time from") && !said.contains("earlier copy") && said.contains("--to-these"), "{said}");
        let n = mac.asks_for_changes(&pod.me()).unwrap().expect("it is asked");
        mac.heard_changes(&pod.me(), n, now_millis(), now_millis()).unwrap();
        assert_eq!(held("dana/plum"), None);
        assert_eq!(mac.asks_for_changes(&pod.me()).unwrap(), None);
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
            mac.store.note_exchange(&fmt_key(&pod.me()), now_millis(), false).unwrap(); // nothing is silent now
            mac.begin_exchanges().unwrap();
            assert_eq!(mac.put_back_hold("dana/plum").unwrap().is_some(), held, "{days} days, {ago} days ago");
            assert_eq!(mac.put_back_hold("dana/fir").unwrap(), None, "made after it");
            assert_eq!(mac.put_back_hold("h.bob/pear").unwrap(), None, "made here");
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
