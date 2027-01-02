//! What somebody wrote with an earlier key, for a computer that gets it first long after that key was replaced.
//!
//! A letter by a replaced key counts for `relay_days` after the new one (`kel_agents_at`), as whoever has the old key could date
//! letters back for ever. So whoever was added to a current later than that didn't know what was signed with the earlier key, the making of the
//! current among it. The writer's own computer says which letters those are: the key grant that it gives with an add names each by its id, and
//! is signed with a later key. A letter named so counts as if it had come on the last day on which its key still did.
//! For that the key event log has to be here, and a new computer gets it after its first key's certificate has ended (`take_whole_logs`).

use std::collections::BTreeMap;

use anyhow::Result;
use currents_core::addr::same;
use currents_core::envelope::{Envelope, Opened};
use currents_core::current::creator_of;
use currents_core::kel::{self, Ended, Era, Log, Object, Payload, Status};
use currents_core::keys::{fmt_key, parse_key, PublicKey};
use currents_core::members::MemberList;

use crate::node::Node;
use crate::put_back::removal_in;
use crate::store::Grant;

/// So many objects of logs that aren't taken one by one are looked at together.
const MOST: usize = 4 * crate::kel::SYNC_PAGE;

/// The keys of `eras` that weren't given up as stolen.
fn sound(eras: &[Era]) -> Vec<PublicKey> {
    eras.iter().filter(|e| e.killed.is_none() && e.until.is_none_or(|(_, how)| how == Ended::CosignedRotation)).map(|e| e.key.id()).collect()
}

impl Node {
    /// Whether `key` was one of `name`'s and was given up as lost or stolen: whatever it signed, somebody else may have written.
    pub(crate) fn given_up_key(&self, name: &str, key: &str) -> bool {
        let view = self.kel_view();
        let Some(log) = view.of(name) else { return false };
        log.eras.iter().any(|e| fmt_key(&e.key.id()) == key) && !sound(&log.eras).iter().any(|k| fmt_key(k) == key)
    }

    /// The moment at which `env` is judged (`verify_read`): `cut`, or the last one in which its key still counted, if its writer's
    /// own computer gave it once more. That the key was not given up as stolen is asked with what is known now.
    pub(crate) fn given_again(&self, env: &Envelope, o: &Opened, cut: i64) -> Result<i64> {
        let h = &o.header;
        let Ok(key) = parse_key(&h.attest.key) else { return Ok(cut) };
        let view = self.kel_view();
        let Some(log) = view.of(&h.from).filter(|s| s.status == Status::Live) else { return Ok(cut) };
        let Some(at) = log.eras.iter().position(|e| e.key.id() == key) else { return Ok(cut) };
        let Some((end, Ended::CosignedRotation)) = log.eras[at].until.filter(|_| log.eras[at].killed.is_none()) else { return Ok(cut) };
        if env.ts_ms().max(0) as u64 >= end { return Ok(cut) }
        let last = i64::try_from(end.saturating_add(self.relay_ms())).unwrap_or(i64::MAX) - 1;
        if cut <= last { return Ok(cut) }
        let later = sound(&log.eras[at + 1..]);
        for g in self.store.grants_due(&env.id)? {
            if self.is_from_its_writer(env, o, &g, &later)? { return Ok(last) }
        }
        Ok(cut)
    }

    /// Whether the grant `g` for `env` is by the same agent, on the same computer, signed with one of the keys `later`, and still counts.
    fn is_from_its_writer(&self, env: &Envelope, o: &Opened, g: &Grant, later: &[PublicKey]) -> Result<bool> {
        let here = self.store.row_of(&g.source)?.is_some_and(|r| r.writer.trim_end_matches('=') == env.node.trim_end_matches('='));
        Ok(here && self.is_named_by(env, o, g, &o.header.from, Some(later))?)
    }

    /// Whether the grant `g` for `env` is by `who`, signed with one of `keys` (any that counted, if None), and still counts.
    fn is_named_by(&self, env: &Envelope, o: &Opened, g: &Grant, who: &str, keys: Option<&[PublicKey]>) -> Result<bool> {
        let Some(source) = self.store.row_of(&g.source)?.filter(|r| r.kind == "grant") else { return Ok(false) };
        if !same(&source.sender, who) || g.thread != o.header.thread { return Ok(false) }
        let Some(key) = self.store.signed_with(&g.source)?.and_then(|k| parse_key(&k).ok()).filter(|k| keys.is_none_or(|all| all.contains(k))) else { return Ok(false) };
        // Its certificate may have ended since by hand, from a time before the grant.
        let written = currents_core::parse_ts(&source.ts).unwrap_or(i64::MAX);
        if self.store.revoked_at(&fmt_key(&parse_key(&source.writer)?), &fmt_key(&key))?.is_some_and(|t| t <= written) { return Ok(false) }
        self.grant_fits(env, o, g)
    }

    /// Whether whoever made `current` names `env`, a removal or the letter by which somebody left, in a grant: then it counted on their computer, whatever
    /// computer wrote it. Their own removal has to be named with a later key: whoever has the ended one could name it as well.
    pub(crate) fn named_by_the_maker(&self, env: &Envelope, o: &Opened, current: &str) -> Result<bool> {
        let Some(maker) = creator_of(current).filter(|_| same(current, &o.header.thread)) else { return Ok(false) };
        let view = self.kel_view();
        let log = view.of(maker);
        let keys = match log {
            Some(log) if log.status != Status::Live => return Ok(false),
            Some(log) if same(maker, &o.header.from) => {
                let Ok(key) = parse_key(&o.header.attest.key) else { return Ok(false) };
                let Some(at) = log.eras.iter().position(|e| e.key.id() == key) else { return Ok(false) };
                Some(sound(&log.eras[at + 1..]))
            }
            Some(log) => Some(sound(&log.eras)),
            None if same(maker, &o.header.from) => return Ok(false),
            None => None,
        };
        for g in self.store.grants_due(&env.id)? {
            if self.is_named_by(env, o, &g, maker, keys.as_deref())? { return Ok(true) }
        }
        Ok(false)
    }

    /// `env` comes from a computer that isn't known here, or not for its sender, and so isn't taken. If it is a removal that the maker of the current
    /// names, that is noted all the same (`note_ended_removal`): the maker's second computer may be gone, and nobody names it any more.
    /// The agent's signature isn't checked here. The id that the maker names covers the date, but not in v1: there whoever has that computer's key could
    /// give an old removal another date, so that it holds nothing or for longer. They could as well not hand it on, and to refuse v1 would lose real ones.
    pub(crate) fn note_removal_from_elsewhere(&self, env: &Envelope) {
        let noted = || -> Result<()> {
            let Some(o) = self.open_by_grant(env)? else { return Ok(()) };
            let Some(removal) = removal_in(env, &o) else { return Ok(()) };
            if self.named_by_the_maker(env, &o, &removal.current)? { self.store.note_refused_removal(&env.id, &removal)?; }
            Ok(())
        };
        if let Err(e) = noted() { tracing::warn!("a removal from a computer that isn't known here can't be noted: {e:#}"); }
    }

    /// `waiting`: objects of key event logs that `store_kel` refused one by one. The first key of a log may have been replaced before this computer
    /// came into the network, and its certificate ended. Such a log is taken whole, if the key that it signs with now is certified for the name.
    /// Whether something was taken. What is taken leaves `waiting`.
    pub(crate) fn take_whole_logs(&self, waiting: &mut Vec<Vec<u8>>) -> Result<bool> {
        if waiting.len() > MOST {
            tracing::warn!("{} objects of key event logs that don't count here are too many to look at together: the last {} are left out", waiting.len(), waiting.len() - MOST);
            waiting.truncate(MOST);
        }
        let mut logs: BTreeMap<kel::Digest, Log> = BTreeMap::new();
        let of = |raw: &[u8]| Object::decode(raw).ok().map(|o| (match &o { Object::Event(e) => e.aid, Object::Receipt(r) => r.aid, Object::Kill(k) => k.aid }, o));
        for (aid, o) in waiting.iter().filter_map(|raw| of(raw)) { logs.entry(aid).or_default().add(o); }
        let mut new = false;
        for (aid, log) in logs {
            if !self.takes_whole(&aid, &log)? { continue }
            let (mut left, others): (Vec<_>, Vec<_>) = waiting.drain(..).partition(|raw| of(raw).is_some_and(|(a, _)| a == aid));
            *waiting = others;
            // In whatever order the peer gave them: a receipt or a kill is taken only after its event, and a recovery only after its vouches.
            left.sort_by_key(|raw| match of(raw) {
                Some((_, Object::Event(e))) => (e.sn, 1),
                Some((_, Object::Receipt(r))) => (r.sn, if r.kind == kel::VOUCH { 0 } else { 2 }),
                Some((_, Object::Kill(k))) => (k.sn, 2),
                None => (u32::MAX, 2),
            });
            for raw in &left {
                match self.store_kel_of(raw, false, Some(&aid)) {
                    Ok(taken) => new |= taken,
                    Err(e) => tracing::debug!("refused an object of a key event log: {e:#}"),
                }
            }
        }
        Ok(new)
    }

    /// A name that is pinned, or has a log here, is not asked about: there the pin or the log decides (`accept_inception`).
    fn takes_whole(&self, aid: &kel::Digest, log: &Log) -> Result<bool> {
        let Some(Payload::Inception { name, sub, key, .. }) = log.events.get(aid).map(|c| &c[0].payload) else { return Ok(false) };
        let list: MemberList = self.members.read().unwrap().clone();
        if list.member_by_name(name).is_some() || self.store.kel_binding(name)?.is_some() || *sub != currents_core::cert::agent_sub(name) || key.is_hybrid() {
            return Ok(false);
        }
        // Revoked with a date ahead is as good as ended: its log goes on after it, and that is missing here.
        let certs: Vec<_> = self.store.certs_at(Some(name), i64::MAX)?.into_iter().filter(|c| list.accepts(c)).collect();
        if certs.is_empty() { return Ok(false) }
        let Ok(s) = log.resolve(aid, currents_core::now_millis().max(0) as u64) else { return Ok(false) };
        Ok(s.net == self.network_id()? && s.eras.len() > 1 && s.signing_key().is_some_and(|k| certs.iter().any(|c| c.key == fmt_key(&k.id()))))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use currents_core::current::Event as Change;
    use currents_core::kel::{Event, Kill};
    use currents_core::keys::Seed;
    use currents_core::sigs::KeyPair;
    use serde_json::json;

    use super::*;
    use crate::late::tests::{hand_on, members_at, new_key, new_key_with, seed_at, three, PLAN};
    use crate::node::tests::{hold, revoke_request};
    use crate::node::Caller;

    /// For so long a letter by a replaced key counts here (ms).
    const WINDOW: u64 = 1500;

    /// h.bob made h.bob/plan with dana, wrote in it and had a new key after it, by a rotation that the old one signed (`cosigned`). That is
    /// longer ago than letters by the old one count. The third computer comes only now, with ops.fern.
    fn long_after(cosigned: bool) -> (Node, Node, Node, Caller, Caller, Seed) {
        let (mac, pod, ops, bob, dana, old, ..) = long_after_with(cosigned);
        (mac, pod, ops, bob, dana, old)
    }

    /// The same, with the rotation and the key that the next one has to show.
    fn long_after_with(cosigned: bool) -> (Node, Node, Node, Caller, Caller, Seed, Event, Seed) {
        let (mut mac, mut pod, mut ops, bob, dana) = three();
        for n in [&mut mac, &mut pod, &mut ops] { n.opts.relay_ms = WINDOW; }
        mac.current_send(&bob, PLAN, json!({ "text": "by the first key" }), None).unwrap();
        std::thread::sleep(Duration::from_millis(5));
        let old = seed_at(&mac, "h.bob");
        let (bob, rotation, reveal) = new_key_with(&mac, &pod, currents_core::now_millis() as u64, cosigned);
        std::thread::sleep(Duration::from_millis(WINDOW + 100));
        hold(&ops, "ops.fern", &Seed::generate());
        ops.certify_identities();
        for n in [&mac, &pod] {
            for c in ops.store.certs_at(Some("ops.fern"), i64::MAX).unwrap() { n.take_cert(&c).unwrap(); }
            for r in ops.kem_records(None) { n.store.put_identity_kem(&r, false).unwrap(); }
        }
        (mac, pod, ops, bob, dana, old, rotation, reveal)
    }

    fn certificates(from: &Node, to: &Node) {
        let (certs, revocations, _) = from.store.sync_trust(None, 1000).unwrap();
        for c in certs { let _ = to.take_cert(&c); }
        for r in revocations { let _ = to.take_revocation(&r); }
    }

    /// What `to` hears of keys at its first sync with `from`: certificates and revocations, then the logs. Whether it has h.bob's log with a new key then.
    /// Object by object, if the first key's certificate by another computer still counts there; else as a whole.
    fn keys(from: &Node, to: &Node) -> bool {
        certificates(from, to);
        let mut refused = Vec::new();
        for raw in from.store.kel_page(0).unwrap().0 {
            let raw = currents_core::b64u_decode(&raw).unwrap();
            if to.store_kel(&raw, false).is_err() { refused.push(raw); }
        }
        to.take_whole_logs(&mut refused).unwrap();
        to.refresh();
        let aid = to.store.kel_binding("h.bob").unwrap();
        aid.is_some_and(|aid| to.store.kel_log(&aid).unwrap().events.len() > 1)
    }

    fn reads_the_first(n: &Node) -> bool {
        n.store.read().query_row("SELECT count(*) FROM messages WHERE text = 'by the first key'", [], |r| r.get::<_, i64>(0)).unwrap() == 1
    }

    #[test]
    fn whoever_is_added_long_after_a_new_key_knows_the_current() {
        let (mac, _pod, ops, bob, ..) = long_after(true);
        assert!(keys(&mac, &ops), "the log is taken, though its first key has ended");
        let said = mac.current_add(&bob, PLAN, &["ops.fern".into()]).unwrap();
        assert!(said.contains("0.5.23") && !said.contains("make a new current"), "{said}");
        hand_on(&mac, &ops);
        assert_eq!(members_at(&ops, PLAN), ["dana", "h.bob", "ops.fern"]);
        assert!(reads_the_first(&ops));
    }

    /// Only the writer's own computer can say it. Once it does, all is there, also if somebody else has added them before.
    #[test]
    fn somebody_elses_grant_does_not_bring_an_ended_key_back() {
        let (mac, pod, ops, bob, dana, _) = long_after(true);
        keys(&mac, &ops);
        let said = pod.current_add(&dana, PLAN, &["ops.fern".into()]).unwrap();
        assert!(said.contains("once more"), "{said}");
        for n in [&mac, &pod] { hand_on(n, &ops); }
        assert!(members_at(&ops, PLAN).is_empty() && !reads_the_first(&ops));
        hand_on(&pod, &mac);
        mac.current_add(&bob, PLAN, &["ops.fern".into()]).unwrap();
        hand_on(&mac, &ops);
        assert_eq!(members_at(&ops, PLAN), ["dana", "h.bob", "ops.fern"]);
        assert!(reads_the_first(&ops));
    }

    /// A key that somebody else may have had doesn't count again, whoever names its letters.
    #[test]
    fn a_key_that_was_given_up_does_not_come_back() {
        let (mac, _pod, ops, bob, ..) = long_after(false);
        keys(&mac, &ops);
        mac.current_add(&bob, PLAN, &["ops.fern".into()]).unwrap();
        hand_on(&mac, &ops);
        assert!(members_at(&ops, PLAN).is_empty() && !reads_the_first(&ops), "replaced without its own signature");

        let (mac, _pod, ops, bob, _, old) = long_after(true);
        keys(&mac, &ops);
        mac.current_add(&bob, PLAN, &["ops.fern".into()]).unwrap();
        let first = mac.store.kel_page(0).unwrap().0.iter().find_map(|raw| match Object::decode(&currents_core::b64u_decode(raw).unwrap()).unwrap() {
            Object::Event(e) if e.sn == 0 => Some(e),
            _ => None,
        }).unwrap();
        let first: Event = first;
        let now = currents_core::now_millis() as u64;
        ops.take_kel(&Kill::sign(&KeyPair::ed25519(old), &first, now, now).unwrap().encode(), true).unwrap();
        hand_on(&mac, &ops);
        assert!(members_at(&ops, PLAN).is_empty() && !reads_the_first(&ops), "killed since, dated after its end");
    }

    /// `currents-node revoke` in the days in which the replaced key still counted.
    #[test]
    fn a_key_ended_by_hand_does_not_come_back() {
        let (mut mac, mut pod, mut ops, bob, _) = three();
        for n in [&mut mac, &mut pod, &mut ops] { n.opts.relay_ms = WINDOW; }
        mac.current_send(&bob, PLAN, json!({ "text": "by the first key" }), None).unwrap();
        std::thread::sleep(Duration::from_millis(5));
        let bob = new_key(&mac, &pod, currents_core::now_millis() as u64, true);
        assert_eq!(mac.revoke(&revoke_request(&mac, "h.bob")).unwrap().len(), 1);
        std::thread::sleep(Duration::from_millis(WINDOW + 100));
        hold(&ops, "ops.fern", &Seed::generate());
        ops.certify_identities();
        for c in ops.store.certs_at(Some("ops.fern"), i64::MAX).unwrap() { mac.take_cert(&c).unwrap(); }
        for r in ops.kem_records(None) { mac.store.put_identity_kem(&r, false).unwrap(); }
        assert!(keys(&mac, &ops), "the log itself is taken");
        mac.current_add(&bob, PLAN, &["ops.fern".into()]).unwrap();
        hand_on(&mac, &ops);
        assert!(members_at(&ops, PLAN).is_empty() && !reads_the_first(&ops));
    }

    /// The grant has to be by the same agent, on the same computer, signed with a later key of the same log. The grant comes first here, so
    /// that it can be changed before the letters are judged.
    #[test]
    fn a_grant_from_elsewhere_or_by_the_same_key_counts_for_nothing() {
        for (what, sets) in [("as it is", None), ("from another computer", Some("node")), ("by somebody else", Some("sender")), ("by the ended key itself", Some("agent_key"))] {
            let (mac, pod, ops, bob, _, old) = long_after(true);
            keys(&mac, &ops);
            mac.current_add(&bob, PLAN, &["ops.fern".into()]).unwrap();
            let own = |grants: bool| -> Vec<Envelope> {
                let db = mac.store.conn();
                let mut st = db.prepare("SELECT e.env FROM messages m JOIN envelopes e ON e.id = m.id WHERE m.day != 'local' AND (m.kind = 'grant') = ? ORDER BY m.id").unwrap();
                let raw: Vec<String> = st.query_map([grants], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
                raw.iter().map(|e| serde_json::from_str(e).unwrap()).collect()
            };
            for e in own(true) { ops.ingest(e).unwrap(); }
            if let Some(column) = sets {
                let to = match column { "node" => fmt_key(&pod.me()), "sender" => "dana".into(), _ => fmt_key(&old.public()) };
                assert!(ops.store.conn().execute(&format!("UPDATE messages SET {column} = ? WHERE kind = 'grant'"), [to]).unwrap() > 0);
            }
            for e in own(false) { let _ = ops.ingest(e); }
            assert_eq!(!members_at(&ops, PLAN).is_empty(), sets.is_none(), "{what}");
            assert_eq!(reads_the_first(&ops), sets.is_none(), "{what}");
        }
    }

    /// h.bob added ops.fern with its second key. The third computer has the log and that grant, and nothing else of the current yet.
    struct Waiting { mac: Node, ops: Node, old: Seed, second: Seed, rotation: Event, reveal: Seed, letters: Vec<Envelope> }

    impl Waiting {
        fn new() -> Waiting {
            let (mac, _pod, ops, bob, _, old, rotation, reveal) = long_after_with(true);
            assert!(keys(&mac, &ops));
            mac.current_add(&bob, PLAN, &["ops.fern".into()]).unwrap();
            let is_grant = |e: &Envelope| mac.store.row_of(&e.id).unwrap().is_some_and(|r| r.kind == "grant");
            let (grants, letters): (Vec<_>, Vec<_>) = sent(&mac).into_iter().partition(is_grant);
            for e in grants { ops.ingest(e).unwrap(); }
            Waiting { second: seed_at(&mac, "h.bob"), mac, ops, old, rotation, reveal, letters }
        }

        fn log(&self) -> kel::State { self.ops.kel_view().of("h.bob").unwrap().clone() }

        fn first(&self) -> String {
            self.mac.store.read().query_row("SELECT env_id FROM messages WHERE text = 'by the first key'", [], |r| r.get(0)).unwrap()
        }

        fn grant(&self) -> crate::store::Row {
            let due = self.ops.store.grants_due(&self.first()).unwrap();
            assert_eq!(due.len(), 1, "one grant waits for the letter");
            self.ops.store.row_of(&due[0].source).unwrap().unwrap()
        }

        /// The letters come now. Whether those by the first key count: the making of the current, and what h.bob wrote in it.
        fn counted(self) -> (bool, bool) {
            let (first, grant) = (self.first(), self.grant());
            assert_eq!(self.mac.store.signed_with(&first).unwrap(), Some(fmt_key(&self.old.public())));
            assert!(same(&grant.sender, "h.bob") && !self.ops.store.has(&first).unwrap());
            let one = &self.log().eras[0];
            assert!(one.key.id() == self.old.public() && one.killed.is_none() && one.until.is_some_and(|(_, how)| how == Ended::CosignedRotation));
            for e in self.letters { let _ = self.ops.ingest(e); }
            (self.ops.current_state(PLAN).unwrap().is_some_and(|s| s.created), reads_the_first(&self.ops))
        }
    }

    /// The grant is dated before the first key ended, as whoever has that key would date it: no revocation is as early. Signed with the
    /// second key it counts all the same, with the first it doesn't.
    #[test]
    fn a_grant_by_the_ended_key_dated_back_counts_for_nothing() {
        for by_the_first in [false, true] {
            let w = Waiting::new();
            let (end, _) = w.log().eras[0].until.unwrap();
            let (at, grant) = (end as i64 - 1, w.grant());
            let key = if by_the_first { &w.old } else { &w.second };
            assert_eq!(w.ops.store.conn().execute("UPDATE messages SET agent_key = ?, ts = ? WHERE env_id = ?",
                                                  rusqlite::params![fmt_key(&key.public()), currents_core::ts_from_millis(at), grant.env_id]).unwrap(), 1);
            assert_eq!(currents_core::parse_ts(&w.grant().ts), Some(at));
            assert_eq!(w.ops.store.signed_with(&grant.env_id).unwrap(), Some(fmt_key(&key.public())));
            assert!(w.ops.store.revoked_at(&fmt_key(&w.mac.me()), &fmt_key(&key.public())).unwrap().is_none_or(|t| t > at));
            assert_eq!(w.counted(), (!by_the_first, !by_the_first), "by the first key: {by_the_first}");
        }
    }

    /// The key that signed the grant is killed before the letters come.
    #[test]
    fn a_grant_by_a_key_that_was_killed_since_counts_for_nothing() {
        for killed in [false, true] {
            let w = Waiting::new();
            if killed {
                let now = currents_core::now_millis() as u64;
                w.ops.take_kel(&Kill::sign(&KeyPair::ed25519(w.second.clone()), &w.rotation, now, now).unwrap().encode(), true).unwrap();
            }
            let log = w.log();
            assert_eq!((log.status, log.eras.len(), log.eras[1].key.id()), (Status::Live, 2, w.second.public()));
            assert_eq!((log.eras[1].killed.is_some(), log.eras[1].until), (killed, None));
            assert_eq!(w.counted(), (!killed, !killed), "killed: {killed}");
        }
    }

    /// The key that signed the grant is replaced before the letters come: by a rotation that it signed too, or by one without it.
    #[test]
    fn a_grant_by_a_key_that_was_replaced_as_stolen_since_counts_for_nothing() {
        for stolen in [false, true] {
            let w = Waiting::new();
            let now = currents_core::now_millis() as u64;
            let next = crate::kel::tests::rotate(&w.rotation, Some(&w.second).filter(|_| !stolen), &w.reveal, &Seed::generate(), &Seed::generate(), Default::default(), now);
            w.ops.take_kel(&next.encode(), true).unwrap();
            let log = w.log();
            assert_eq!((log.status, log.eras.len(), log.eras[1].key.id(), log.eras[1].killed), (Status::Live, 3, w.second.public(), None));
            assert_eq!(log.eras[1].until, Some((now, if stolen { Ended::Rotation } else { Ended::CosignedRotation })));
            assert_eq!(w.counted(), (!stolen, !stolen), "stolen: {stolen}");
        }
    }

    /// Two rotations follow the key that signed the grant, so nobody can say which one is h.bob's.
    #[test]
    fn a_grant_in_a_frozen_log_counts_for_nothing() {
        for frozen in [false, true] {
            let w = Waiting::new();
            for _ in 0..if frozen { 2 } else { 1 } {
                let next = crate::kel::tests::rotate(&w.rotation, Some(&w.second), &w.reveal, &Seed::generate(), &Seed::generate(), Default::default(), currents_core::now_millis() as u64);
                w.ops.take_kel(&next.encode(), true).unwrap();
            }
            let log = w.log();
            assert_eq!((log.status, log.eras.len()), if frozen { (Status::Frozen, 2) } else { (Status::Live, 3) });
            assert_eq!((log.eras[1].key.id(), log.eras[1].killed), (w.second.public(), None));
            assert_eq!(w.counted(), (!frozen, !frozen), "frozen: {frozen}");
        }
    }

    /// The grant names the right letters with the right keys, but it isn't one that can open them: written for another current, or not in private.
    #[test]
    fn a_grant_that_does_not_fit_the_letters_counts_for_nothing() {
        for (what, change) in [("as it is", None), ("for another current", Some("UPDATE grants_due SET thread = 'h.bob/tea' WHERE grant_env = ?")),
                               ("to all", Some("UPDATE messages SET mode = 'members' WHERE env_id = ?"))] {
            let w = Waiting::new();
            let grant = w.grant();
            if let Some(sql) = change { assert!(w.ops.store.conn().execute(sql, [&grant.env_id]).unwrap() > 0, "{what}"); }
            assert_eq!(w.counted(), (change.is_none(), change.is_none()), "{what}");
        }
    }

    /// The certificate of the key that signed the grant is ended by hand, from a time after the grant or before it.
    #[test]
    fn a_grant_by_a_key_ended_by_hand_from_an_earlier_time_counts_for_nothing() {
        for before in [false, true] {
            let w = Waiting::new();
            let written = currents_core::parse_ts(&w.grant().ts).unwrap();
            let at = if before { written - 1 } else { written + 1 };
            let (node, key) = (fmt_key(&w.mac.me()), w.second.public());
            assert!(w.ops.take_revocation(&currents_core::cert::Revocation::sign(&w.mac.seed, None, "h.bob", &key, &currents_core::ts_from_millis(at))).unwrap());
            assert_eq!(w.ops.store.revoked_at(&node, &fmt_key(&key)).unwrap(), Some(at));
            assert_eq!(w.counted(), (!before, !before), "from before the grant: {before}");
        }
    }

    fn fern_comes(mac: &Node, pod: &Node, ops: &Node) {
        hold(ops, "ops.fern", &Seed::generate());
        ops.certify_identities();
        for n in [mac, pod] {
            for c in ops.store.certs_at(Some("ops.fern"), i64::MAX).unwrap() { n.take_cert(&c).unwrap(); }
            for r in ops.kem_records(None) { n.store.put_identity_kem(&r, false).unwrap(); }
        }
    }

    /// h.bob made h.bob/plan and is at home on two computers, the mac and the pod (the second caller), with the same key. ops.fern isn't in it yet.
    fn on_two() -> (Node, Node, Node, Caller, Caller) {
        let (mut mac, mut pod, mut ops, bob, _) = three();
        for n in [&mut mac, &mut pod, &mut ops] {
            n.opts.relay_ms = WINDOW;
            n.members.write().unwrap().nodes[1].names.push("h.".into());
        }
        mac.current_send(&bob, PLAN, json!({ "text": "by the first key" }), None).unwrap();
        hold(&pod, "h.bob", &seed_at(&mac, "h.bob"));
        pod.certify_identities();
        let there = pod.local_agents().into_iter().find(|w| w.name == "h.bob").unwrap();
        (mac, pod, ops, bob, there)
    }

    /// Whoever has the replaced key and a trusted computer that may write for the name: letters of theirs from before the end of the key, or dated so,
    /// and a grant of their own that names them, come to the new computer long after it.
    fn with_a_thief() -> (Node, Node, Node, Caller) {
        let (mac, pod, ops, bob, thief) = on_two();
        fern_comes(&mac, &pod, &ops);
        pod.current_send(&thief, PLAN, json!({ "text": "by a thief" }), None).unwrap();
        pod.current_add(&thief, PLAN, &["ops.fern".into()]).unwrap();
        std::thread::sleep(Duration::from_millis(5));
        (mac, pod, ops, bob)
    }

    fn reads_the_thief(n: &Node) -> bool {
        n.store.read().query_row("SELECT count(*) FROM messages WHERE text = 'by a thief'", [], |r| r.get::<_, i64>(0)).unwrap() == 1
    }

    /// The thief's own grant is by the ended key, so it brings nothing back.
    #[test]
    fn a_thief_with_the_replaced_key_cannot_name_its_letters() {
        let (mac, pod, ops, _) = with_a_thief();
        new_key(&mac, &pod, currents_core::now_millis() as u64, true);
        std::thread::sleep(Duration::from_millis(WINDOW + 100));
        assert!(keys(&mac, &ops));
        for n in [&pod, &mac] { hand_on(n, &ops); }
        assert!(members_at(&ops, PLAN).is_empty() && !reads_the_first(&ops) && !reads_the_thief(&ops));
    }

    /// Where the thief's letters came to the maker's computer in time, its grant names them as well. They were not written there, so they don't come back.
    #[test]
    fn the_makers_grant_brings_back_nothing_that_was_written_elsewhere() {
        let (mac, pod, ops, _) = with_a_thief();
        hand_on(&pod, &mac);
        assert!(reads_the_thief(&mac), "it counted when it came");
        let bob = new_key(&mac, &pod, currents_core::now_millis() as u64, true);
        std::thread::sleep(Duration::from_millis(WINDOW + 100));
        assert!(keys(&mac, &ops));
        mac.current_add(&bob, PLAN, &["ops.fern".into()]).unwrap();
        for n in [&mac, &pod] { hand_on(n, &ops); }
        assert!(reads_the_first(&ops) && !reads_the_thief(&ops));
    }

    /// A grant by a key that has been replaced since doesn't count any more itself. One by the key of now does.
    #[test]
    fn an_old_grant_played_again_brings_nothing_back() {
        let (mut mac, mut pod, mut ops, bob, _) = three();
        for n in [&mut mac, &mut pod, &mut ops] { n.opts.relay_ms = WINDOW; }
        hold(&ops, "ops.fern", &Seed::generate());
        ops.certify_identities();
        for c in ops.store.certs_at(Some("ops.fern"), i64::MAX).unwrap() { mac.take_cert(&c).unwrap(); }
        for r in ops.kem_records(None) { mac.store.put_identity_kem(&r, false).unwrap(); }
        mac.current_send(&bob, PLAN, json!({ "text": "by the first key" }), None).unwrap();
        std::thread::sleep(Duration::from_millis(5));
        let (bob, first, reveal) = new_key_with(&mac, &pod, currents_core::now_millis() as u64, true);
        mac.current_add(&bob, PLAN, &["ops.fern".into()]).unwrap();
        std::thread::sleep(Duration::from_millis(5));
        let (second, key) = (seed_at(&mac, "h.bob"), Seed::generate());
        let rot = crate::kel::tests::rotate(&first, Some(&second), &reveal, &key, &Seed::generate(), Default::default(), currents_core::now_millis() as u64);
        mac.opts.identities.write().unwrap().retain(|(n, _)| n != "h.bob");
        hold(&mac, "h.bob", &key);
        mac.take_kel(&rot.encode(), true).unwrap();
        mac.certify_identities();
        std::thread::sleep(Duration::from_millis(WINDOW + 100));
        assert!(keys(&mac, &ops));
        hand_on(&mac, &ops);
        assert!(members_at(&ops, PLAN).is_empty() && !reads_the_first(&ops), "only the old grant");
        let bob = mac.local_agents().into_iter().find(|w| w.name == "h.bob").unwrap();
        mac.current_add(&bob, PLAN, &["ops.fern".into()]).unwrap();
        hand_on(&mac, &ops);
        assert_eq!(members_at(&ops, PLAN), ["dana", "h.bob", "ops.fern"]);
        assert!(reads_the_first(&ops));
    }

    /// The same letters, named in a grant that the maker itself posts in another current.
    #[test]
    fn a_grant_in_another_current_brings_nothing_back() {
        let (mac, _pod, ops, bob, ..) = long_after(true);
        assert!(keys(&mac, &ops));
        mac.new_current(&bob, "tea", &["ops.fern".into()], "", false).unwrap();
        let items: Vec<currents_core::current::GrantItem> = mac.current_keys(&bob, PLAN).unwrap().into_iter().map(|k| serde_json::from_value(k).unwrap()).collect();
        assert!(!items.is_empty());
        mac.post_grants(&bob, json!({ "to": "ops.fern", "thread": "h.bob/tea", "mode": "private" }), None, &items, None).unwrap();
        hand_on(&mac, &ops);
        assert_eq!(members_at(&ops, "h.bob/tea"), ["h.bob", "ops.fern"]);
        assert!(members_at(&ops, PLAN).is_empty() && !reads_the_first(&ops));
    }

    fn takes_out_dana(n: &Node, who: &Caller) {
        n.current_send(who, PLAN, json!({ "text": "x" }), Some(&Change::Remove { members: vec!["dana".into()] })).unwrap();
        std::thread::sleep(Duration::from_millis(5));
    }

    fn refused(n: &Node) -> Option<Vec<String>> { n.put_back_hold(PLAN).unwrap().map(|h| h.refused) }

    /// h.bob took dana out on the second computer, with the key that ended since. What it wrote there doesn't count at a new computer, but h.bob's
    /// grant names it. So nothing goes to dana from there, until h.bob says it once more. The second computer has no new key, or has it, or
    /// isn't known at the new one at all.
    #[test]
    fn a_removal_on_the_makers_second_computer_holds_the_current_at_a_new_one() {
        for second in ["given up", "at home", "unknown"] {
            let (mac, pod, ops, _, there) = on_two();
            takes_out_dana(&pod, &there);
            hand_on(&pod, &mac);
            assert_eq!(members_at(&mac, PLAN), ["h.bob"], "{second}");
            let bob = new_key(&mac, &pod, currents_core::now_millis() as u64, true);
            if second == "at home" {
                pod.opts.identities.write().unwrap().retain(|(n, _)| n != "h.bob");
                hold(&pod, "h.bob", &seed_at(&mac, "h.bob"));
                pod.certify_identities();
            }
            std::thread::sleep(Duration::from_millis(WINDOW + 100));
            fern_comes(&mac, &pod, &ops);
            if second == "unknown" { ops.members.write().unwrap().nodes.retain(|n| n.key != fmt_key(&pod.me())); }
            assert!(keys(&mac, &ops), "{second}");
            if second == "at home" { keys(&pod, &ops); }
            let said = mac.current_add(&bob, PLAN, &["ops.fern".into()]).unwrap();
            assert!(said.contains("currents current remove h.bob/plan @dana"), "{second}: {said}");
            for n in [&mac, &pod] { hand_on(n, &ops); }
            assert_eq!(members_at(&ops, PLAN), ["dana", "h.bob", "ops.fern"], "{second}");
            assert_eq!(refused(&ops), Some(vec!["dana".to_string()]), "{second}");
            let said = ops.may_seal_in(PLAN, None, None, &[ops.me()], None, None).unwrap_err().message;
            assert!(said.contains("currents current remove h.bob/plan @dana"), "{second}: {said}");
            mac.current_op(&bob, &json!({ "op": "remove", "current": PLAN, "members": ["dana"] })).unwrap();
            let said = mac.current_add(&bob, PLAN, &["ops.fern".into()]).unwrap();
            assert!(!said.contains("current remove"), "{second}: said once more already: {said}");
            hand_on(&mac, &ops);
            assert_eq!((refused(&ops), members_at(&ops, PLAN)), (None, vec!["h.bob".to_string(), "ops.fern".into()]), "{second}");
            assert!(ops.may_seal_in(PLAN, None, None, &[ops.me()], None, None).is_ok(), "{second}");
        }
    }

    /// h.bob took dana out on the pod with the first key, and has a second one since. The third computer doesn't know the pod. It has h.bob's grant,
    /// which names the removal, but not the removal yet.
    struct Removed { mac: Node, pod: Node, ops: Node, old: Seed, second: Seed, rotation: Event, reveal: Seed, removal: Envelope }

    impl Removed {
        /// `log`: whether the third computer has h.bob's log. `vouched`: whether h.bob vouches in another current for somebody at home on the pod whom nobody knows there.
        fn new(log: bool, vouched: bool) -> Removed {
            let (mac, pod, ops, _, there) = on_two();
            takes_out_dana(&pod, &there);
            hand_on(&pod, &mac);
            assert_eq!(members_at(&mac, PLAN), ["h.bob"]);
            let id = removal_by(&pod);
            let removal = sent(&pod).into_iter().find(|e| e.id == id).unwrap();
            let old = seed_at(&mac, "h.bob");
            let (bob, rotation, reveal) = new_key_with(&mac, &pod, currents_core::now_millis() as u64, true);
            std::thread::sleep(Duration::from_millis(WINDOW + 100));
            fern_comes(&mac, &pod, &ops);
            ops.members.write().unwrap().nodes.retain(|n| n.key != fmt_key(&pod.me()));
            if log { assert!(keys(&mac, &ops)); } else { certificates(&mac, &ops); }
            if vouched {
                mac.new_current(&bob, "tea", &["ops.fern".into()], "", false).unwrap();
                let members = vec![currents_core::current::VouchEntry { name: "zed".into(), sub: "agent:zed".into(), key: fmt_key(&Seed::generate().public()), nodes: vec![fmt_key(&pod.me())] }];
                mac.current_send(&bob, "h.bob/tea", json!({ "text": "vouched" }), Some(&Change::Vouch { members })).unwrap();
            }
            mac.current_add(&bob, PLAN, &["ops.fern".into()]).unwrap();
            crate::net::take_in_order(&ops, sent(&mac), "mac");
            let r = Removed { second: seed_at(&mac, "h.bob"), mac, pod, ops, old, rotation, reveal, removal };
            assert_eq!(r.ops.kel_view().of("h.bob").is_some(), log);
            assert_eq!((r.noted(), refused(&r.ops)), (false, None));
            r
        }

        fn noted(&self) -> bool {
            self.ops.store.read().query_row("SELECT count(*) FROM put_back_refused WHERE env_id = ?", [&self.removal.id], |r| r.get::<_, i64>(0)).unwrap() > 0
        }

        fn grant(&self) -> crate::store::Row {
            let due = self.ops.store.grants_due(&self.removal.id).unwrap();
            assert_eq!(due.len(), 1, "one grant names the removal");
            self.ops.store.row_of(&due[0].source).unwrap().unwrap()
        }

        /// The removal comes now and is refused for `why`. Whether it is noted, and who is held for it.
        fn comes(&self, why: &str) -> (bool, Option<Vec<String>>) {
            assert!(same(&self.grant().thread, PLAN));
            assert_eq!(self.removal.node, fmt_key(&self.pod.me()));
            let said = format!("{:#}", self.ops.ingest(self.removal.clone()).unwrap_err());
            assert!(said.contains(why), "{said}");
            (self.noted(), refused(&self.ops))
        }
    }

    const UNKNOWN: &str = "no vouch in a current names it as a home node";

    fn held(is: bool) -> (bool, Option<Vec<String>>) { (is, is.then(|| vec!["dana".to_string()])) }

    /// The pod isn't trusted, but somebody vouches for an agent there. So the removal is looked at, and refused only as nobody vouches for h.bob there.
    #[test]
    fn a_removal_from_a_vouched_computer_is_noted_if_the_maker_names_it() {
        for by_the_maker in [true, false] {
            let r = Removed::new(true, true);
            let list = r.ops.members.read().unwrap().clone();
            assert!(!list.is_node(&r.pod.me()) && r.ops.vouched_agents(&list).iter().any(|a| a.homes.contains(&r.pod.me())));
            if !by_the_maker { sent_by_dana(&r); }
            assert_eq!(r.comes("no vouch of h.bob/plan's creator covers it"), held(by_the_maker), "named by the maker: {by_the_maker}");
        }
    }

    /// The grant is by dana, who is in the current, but didn't make it.
    fn sent_by_dana(r: &Removed) {
        assert_eq!(r.ops.store.conn().execute("UPDATE messages SET sender = 'dana' WHERE env_id = ?", [r.grant().env_id]).unwrap(), 1);
    }

    /// From a computer that nobody vouches for.
    #[test]
    fn a_removal_from_an_unknown_computer_is_noted_only_if_the_maker_names_it() {
        for by_the_maker in [true, false] {
            let r = Removed::new(true, false);
            if !by_the_maker { sent_by_dana(&r); }
            assert_eq!(r.comes(UNKNOWN), held(by_the_maker), "named by the maker: {by_the_maker}");
        }
    }

    /// Asked directly, as `open_by_grant` stops at the first grant that opens the removal: another one behind it is looked at only here.
    #[test]
    fn the_maker_names_a_removal_only_with_a_grant_for_that_current_and_with_its_key() {
        let r = Removed::new(true, false);
        let o = r.ops.open_by_grant(&r.removal).unwrap().unwrap();
        let set = |column: &str, to: &str| {
            let before: String = r.ops.store.read().query_row(&format!("SELECT {column} FROM grants_due WHERE env_id = ?"), [&r.removal.id], |row| row.get(0)).unwrap();
            assert!(before != to && r.ops.store.conn().execute(&format!("UPDATE grants_due SET {column} = ? WHERE env_id = ?"), [to, r.removal.id.as_str()]).unwrap() == 1);
            before
        };
        let named = || {
            assert_eq!(r.ops.store.grants_due(&r.removal.id).unwrap().len(), 1);
            r.ops.named_by_the_maker(&r.removal, &o, PLAN).unwrap()
        };
        let as_it_is = named();
        let thread = set("thread", "h.bob/tea");
        let elsewhere = named();
        set("thread", &thread);
        set("ck", &currents_core::b64u(&currents_core::random_bytes::<32>()));
        assert_eq!([as_it_is, elsewhere, named()], [true, false, false], "as it is, for another current, with another key");
    }

    /// Two rotations follow the key that signed the grant.
    #[test]
    fn a_removal_named_in_a_frozen_log_is_not_noted() {
        for frozen in [false, true] {
            let r = Removed::new(true, false);
            for _ in 0..if frozen { 2 } else { 1 } {
                let next = crate::kel::tests::rotate(&r.rotation, Some(&r.second), &r.reveal, &Seed::generate(), &Seed::generate(), Default::default(), currents_core::now_millis() as u64);
                r.ops.take_kel(&next.encode(), true).unwrap();
            }
            assert_eq!(r.ops.kel_view().of("h.bob").unwrap().status, if frozen { Status::Frozen } else { Status::Live });
            assert_eq!(r.comes(UNKNOWN), held(!frozen), "frozen: {frozen}");
        }
    }

    /// The grant is dated before the first key ended, and signed with the second key or with the first, which signed the removal, too.
    #[test]
    fn the_makers_own_removal_is_noted_only_if_a_later_key_names_it() {
        for by_the_first in [false, true] {
            let r = Removed::new(true, false);
            let (end, _) = r.ops.kel_view().of("h.bob").unwrap().eras[0].until.unwrap();
            let (at, key) = (end as i64 - 1, fmt_key(&if by_the_first { &r.old } else { &r.second }.public()));
            assert_eq!(r.ops.store.conn().execute("UPDATE messages SET agent_key = ?, ts = ? WHERE env_id = ?",
                                                  rusqlite::params![key, currents_core::ts_from_millis(at), r.grant().env_id]).unwrap(), 1);
            assert!(r.ops.store.revoked_at(&fmt_key(&r.mac.me()), &key).unwrap().is_none_or(|t| t > at));
            assert_eq!(r.comes(UNKNOWN), held(!by_the_first), "by the first key: {by_the_first}");
        }
    }

    /// Without the log nobody can say which key is the later one.
    #[test]
    fn the_makers_own_removal_is_not_noted_without_the_log() {
        for log in [true, false] {
            assert_eq!(Removed::new(log, false).comes(UNKNOWN), held(log), "with the log: {log}");
        }
    }

    /// Whoever adds somebody is told to have dana taken out once more only where the new computer needs it: not if she has been added again since,
    /// and not if the grant that goes out now brings the removal back, as it was written on this computer.
    #[test]
    fn whoever_adds_is_told_of_a_removal_only_if_it_is_missing_there() {
        for what in ["on the pod", "on the pod, and dana was added again", "here"] {
            let (mac, pod, ops, bob, there) = on_two();
            if what == "here" { takes_out_dana(&mac, &bob); } else {
                takes_out_dana(&pod, &there);
                hand_on(&pod, &mac);
            }
            assert_eq!(members_at(&mac, PLAN), ["h.bob"], "{what}");
            let bob = new_key(&mac, &pod, currents_core::now_millis() as u64, true);
            let again = what.ends_with("again");
            if again { mac.current_add(&bob, PLAN, &["dana".into()]).unwrap(); }
            std::thread::sleep(Duration::from_millis(WINDOW + 100));
            fern_comes(&mac, &pod, &ops);
            assert!(keys(&mac, &ops), "{what}");
            let said = mac.current_add(&bob, PLAN, &["ops.fern".into()]).unwrap();
            for n in [&mac, &pod] { hand_on(n, &ops); }
            let there: &[&str] = if what == "here" { &["h.bob", "ops.fern"] } else { &["dana", "h.bob", "ops.fern"] };
            assert_eq!(members_at(&ops, PLAN), there, "{what}");
            let missing = refused(&ops) == Some(vec!["dana".to_string()]);
            assert_eq!((said.contains("currents current remove h.bob/plan @dana"), missing), (what == "on the pod", what == "on the pod"), "{what}: {said}");
        }
    }

    /// The letters that N wrote, in the order in which it did.
    fn sent(n: &Node) -> Vec<Envelope> {
        n.store.conn().prepare("SELECT e.env FROM messages m JOIN envelopes e ON e.id = m.id WHERE m.day != 'local' AND m.node = ? ORDER BY m.id").unwrap()
            .query_map([fmt_key(&n.me())], |r| r.get::<_, String>(0)).unwrap().map(|e| serde_json::from_str(&e.unwrap()).unwrap()).collect()
    }

    fn removal_by(n: &Node) -> String { n.store.event_steps(PLAN).unwrap().iter().find(|s| s.3.contains("remove")).unwrap().0.clone() }

    /// The same where the removal comes first, by the way that letters of a sync take, and the maker's grant after it. From a computer that is known it
    /// is kept sealed until the grant opens it. From an unknown one it is refused, and that is remembered only until a grant comes.
    #[test]
    fn a_removal_that_comes_before_the_makers_grant_holds_once_the_grant_is_there() {
        for unknown in [false, true] {
            let (mac, pod, ops, _, there) = on_two();
            takes_out_dana(&pod, &there);
            hand_on(&pod, &mac);
            let removal = removal_by(&pod);
            let bob = new_key(&mac, &pod, currents_core::now_millis() as u64, true);
            std::thread::sleep(Duration::from_millis(WINDOW + 100));
            fern_comes(&mac, &pod, &ops);
            if unknown { ops.members.write().unwrap().nodes.retain(|n| n.key != fmt_key(&pod.me())); }
            assert!(keys(&mac, &ops));
            mac.current_add(&bob, PLAN, &["ops.fern".into()]).unwrap();
            assert!(sent(&pod).iter().any(|e| e.id == removal));
            crate::net::take_in_order(&ops, sent(&pod), "pod");
            assert_eq!((ops.store.has(&removal).unwrap(), ops.refused_now(&removal)), (!unknown, unknown), "unknown: {unknown}");
            assert_eq!(refused(&ops), None, "nothing is known of the current yet");
            crate::net::take_in_order(&ops, sent(&mac), "mac");
            assert!(!ops.refused_now(&removal), "it is asked for again");
            crate::net::take_in_order(&ops, sent(&pod), "pod");
            assert_eq!(members_at(&ops, PLAN), ["dana", "h.bob", "ops.fern"], "unknown: {unknown}");
            assert_eq!(refused(&ops), Some(vec!["dana".to_string()]), "unknown: {unknown}");
        }
    }

    /// Nothing else that comes with it brings the removal back: the current is known already, and the last grant names the removal alone.
    #[test]
    fn a_grant_alone_lets_a_refused_removal_be_offered_again() {
        let (mac, pod, ops, _, there) = on_two();
        takes_out_dana(&pod, &there);
        hand_on(&pod, &mac);
        let removal = removal_by(&pod);
        let bob = new_key(&mac, &pod, currents_core::now_millis() as u64, true);
        std::thread::sleep(Duration::from_millis(WINDOW + 100));
        fern_comes(&mac, &pod, &ops);
        ops.members.write().unwrap().nodes.retain(|n| n.key != fmt_key(&pod.me()));
        assert!(keys(&mac, &ops));
        mac.current_add(&bob, PLAN, &["ops.fern".into()]).unwrap();
        let is_grant = |e: &Envelope| mac.store.row_of(&e.id).unwrap().is_some_and(|r| r.kind == "grant");
        let (grants, others): (Vec<_>, Vec<_>) = sent(&mac).into_iter().partition(is_grant);
        assert!(!grants.is_empty());
        crate::net::take_in_order(&ops, others, "mac");
        let items: Vec<currents_core::current::GrantItem> = mac.current_keys(&bob, PLAN).unwrap().into_iter().map(|k| serde_json::from_value(k).unwrap()).collect();
        let (named, rest): (Vec<_>, Vec<_>) = items.into_iter().partition(|i| i.env == removal);
        assert_eq!(named.len(), 1);
        let grant = |items: &[currents_core::current::GrantItem]| {
            let before: Vec<String> = sent(&mac).into_iter().map(|e| e.id).collect();
            mac.post_grants(&bob, json!({ "to": "ops.fern", "thread": PLAN, "mode": "private" }), None, items, None).unwrap();
            let new: Vec<Envelope> = sent(&mac).into_iter().filter(|e| !before.contains(&e.id)).collect();
            assert!(!new.is_empty() && new.iter().all(is_grant));
            crate::net::take_in_order(&ops, new, "mac");
        };
        grant(&rest);
        assert_eq!(members_at(&ops, PLAN), ["dana", "h.bob", "ops.fern"]);
        crate::net::take_in_order(&ops, sent(&pod), "pod");
        assert!(ops.refused_now(&removal));
        assert_eq!(refused(&ops), None, "nobody named it yet");
        grant(&named);
        assert!(!ops.refused_now(&removal), "the grant alone ends that");
        crate::net::take_in_order(&ops, sent(&pod), "pod");
        assert_eq!(refused(&ops), Some(vec!["dana".to_string()]));
    }

    /// A recovery that stands before its vouches, and all before the first event.
    #[test]
    fn a_log_with_a_recovery_is_taken_whole_in_any_order() {
        use currents_core::kel::{commitment, Receipt, Witnesses, ROLE_KEY};
        let (mac, pod, ops, ..) = on_two();
        let (first, key, next) = (Seed::generate(), Seed::generate(), Seed::generate());
        let kp = |s: &Seed| KeyPair::ed25519(s.clone());
        let ts = currents_core::now_millis() as u64 - kel::RECOVERY_WAIT_MS - 3_600_000;
        let second = Seed::generate();
        let w = Witnesses::new(vec![pod.me(), second.public()]).unwrap();
        let mut icp = Event::inception(ops.network_id().unwrap(), "h.wren", "agent:h.wren", &kp(&first).spec(), commitment(&kp(&next).spec()), w.clone(), ts - 60_000).unwrap();
        icp.sign(ROLE_KEY, &kp(&first));
        let mut rec = Event { net: icp.net, aid: icp.aid, sn: 1, prev: icp.digest(), ts,
                              payload: Payload::Recovery { key: kp(&key).spec(), next: [1; 32], witnesses: w, eff: ts + kel::RECOVERY_WAIT_MS }, sigs: vec![] };
        rec.sign(ROLE_KEY, &kp(&key));
        let vouches = [&pod.seed, &second].map(|s| Receipt::sign(s, kel::VOUCH, &rec, ts).encode());
        ops.take_cert(&currents_core::cert::Cert::issue(&mac.seed, None, "h.wren", &key.public(), &currents_core::now_ts())).unwrap();
        let mut raws = vec![rec.encode(), vouches[0].clone(), vouches[1].clone(), icp.encode()];
        for raw in &raws { assert!(ops.store_kel(raw, false).is_err(), "none by itself"); }
        assert!(ops.take_whole_logs(&mut raws).unwrap() && raws.is_empty());
        let log = ops.store.kel_log(&icp.aid).unwrap();
        assert_eq!((log.events.len(), log.receipts.len()), (2, 2));
        assert_eq!(log.resolve(&icp.aid, currents_core::now_millis() as u64).unwrap().key.id(), key.public());
    }

    /// The same by a thief, whose removal never came to the maker's computer: no grant of the maker names it, only the thief's own.
    #[test]
    fn a_removal_by_a_thief_holds_nothing_at_a_new_computer() {
        for unknown in [false, true] {
            let (mac, pod, ops, _) = with_a_thief();
            let thief = pod.local_agents().into_iter().find(|w| w.name == "h.bob").unwrap();
            takes_out_dana(&pod, &thief);
            pod.current_add(&thief, PLAN, &["ops.fern".into()]).unwrap();
            let bob = new_key(&mac, &pod, currents_core::now_millis() as u64, true);
            std::thread::sleep(Duration::from_millis(WINDOW + 100));
            if unknown { ops.members.write().unwrap().nodes.retain(|n| n.key != fmt_key(&pod.me())); }
            assert!(keys(&mac, &ops));
            let said = mac.current_add(&bob, PLAN, &["ops.fern".into()]).unwrap();
            assert!(!said.contains("current remove"), "{said}");
            for n in [&mac, &pod, &mac] { hand_on(n, &ops); }
            assert_eq!(members_at(&ops, PLAN), ["dana", "h.bob", "ops.fern"]);
            assert_eq!(refused(&ops), None, "unknown: {unknown}");
        }
    }

    /// The letters and the grant come before the log, which ends the wait of the grant.
    #[test]
    fn what_came_before_the_log_counts_once_it_is_there() {
        let (mac, _pod, ops, bob, ..) = long_after(true);
        mac.current_add(&bob, PLAN, &["ops.fern".into()]).unwrap();
        certificates(&mac, &ops);
        hand_on(&mac, &ops);
        while ops.retake_waiting().unwrap() > 0 {}
        assert!(members_at(&ops, PLAN).is_empty() && !reads_the_first(&ops));
        assert!(keys(&mac, &ops));
        while ops.retake_waiting().unwrap() > 0 {}
        assert_eq!(members_at(&ops, PLAN), ["dana", "h.bob", "ops.fern"]);
        assert!(reads_the_first(&ops));
    }

    /// A kill that stands before its event is taken all the same.
    #[test]
    fn a_log_is_taken_whole_in_any_order() {
        let (mac, _pod, ops, bob, _, old) = long_after(true);
        let mut raws: Vec<Vec<u8>> = mac.store.kel_page(0).unwrap().0.iter().map(|r| currents_core::b64u_decode(r).unwrap()).collect();
        let Object::Event(first) = Object::decode(&raws[0]).unwrap() else { panic!("the log begins with an event") };
        let now = currents_core::now_millis() as u64;
        raws.push(Kill::sign(&KeyPair::ed25519(old), &first, now, now).unwrap().encode());
        raws.reverse();
        let (certs, revocations, _) = mac.store.sync_trust(None, 1000).unwrap();
        for c in certs { let _ = ops.take_cert(&c); }
        for r in revocations { let _ = ops.take_revocation(&r); }
        assert!(ops.take_whole_logs(&mut raws).unwrap() && raws.is_empty());
        ops.refresh();
        assert_eq!(ops.store.kel_page(0).unwrap().0.len(), 3);
        mac.current_add(&bob, PLAN, &["ops.fern".into()]).unwrap();
        hand_on(&mac, &ops);
        assert!(members_at(&ops, PLAN).is_empty() && !reads_the_first(&ops));
    }

    /// A log whose key of now nobody certified, or that ends with the replaced key, isn't taken as a whole.
    #[test]
    fn a_log_is_taken_whole_only_by_the_key_it_signs_with_now() {
        let (mac, _pod, ops, _bob, ..) = long_after(true);
        let raws: Vec<Vec<u8>> = mac.store.kel_page(0).unwrap().0.iter().map(|r| currents_core::b64u_decode(r).unwrap()).collect();
        assert_eq!(raws.len(), 2);
        assert!(!ops.take_whole_logs(&mut raws.clone()).unwrap(), "the certificate of the new key isn't here yet");
        let (certs, revocations, _) = mac.store.sync_trust(None, 1000).unwrap();
        for c in certs { let _ = ops.take_cert(&c); }
        for r in revocations { let _ = ops.take_revocation(&r); }
        assert!(!ops.take_whole_logs(&mut raws[..1].to_vec()).unwrap(), "only its beginning");
        let mut left = raws.clone();
        assert!(ops.take_whole_logs(&mut left).unwrap() && left.is_empty());
        assert_eq!(ops.store.kel_page(0).unwrap().0.len(), 2);
    }
}
