//! Who a guest may write to. A guest is a node trusted for its own names only (`MemberList::scoped`), as an invite makes
//! it. The node that receives a guest's letter decides, whatever the guest's node believes. On this computer it opens for
//!
//! - the agents the guest was invited to: `share` in the trust file, and their own sessions (moss.tests for moss),
//! - an agent that has itself written to the guest, or added it to a current: writing back is a yes,
//! - in a private current, its members of today. A guest makes only agents of the two kinds above members (`current_state`).
//!
//! Every other agent here is taken out of the letter's audience, so it neither sees the letter nor is woken. A letter that
//! then has no reader left here is refused, and the guest's node is told that it was, but not who else is here.

use std::collections::{HashMap, HashSet};

use anyhow::{ensure, Result};
use currents_core::addr::{norm, same};
use currents_core::cert::entry_covers;
use currents_core::current::{creator_of, Event, Kind, Meta};
use currents_core::envelope::Opened;
use currents_core::keys::{fmt_key, parse_key, PublicKey};
use currents_core::members::{self, Agent, Scope};
use currents_core::{short_id, Envelope, MemberList};

use crate::node::{shown_name, shown_names, Node, UNDELIVERED_THREAD};

/// Why a guest's letter is refused: the same words whoever it was for.
pub const NOT_INVITED: &str = "a guest writes to the agents it was invited to and to those that have written to it; this letter is for none of them";
/// Refused letters a guest's node is told of, the latest ones.
const TOLD: usize = 64;
/// The mark in `receipts_sent` of a letter whose writer was told of its refusal.
const TURNED_AWAY: &str = "turned_away";

/// What this node keeps in memory about its guests.
#[derive(Default)]
pub struct Guests {
    /// By an agent's sub and a guest's names: the last row looked at, and whether that agent had written to the guest.
    written: HashMap<(String, String), (i64, bool)>,
    /// By a guest's node: its letters that were refused here.
    refused: HashMap<PublicKey, Vec<String>>,
    /// By a guest's node: the trust generation and the last row they were worked out at, and the keys it has use for.
    keys: HashMap<PublicKey, ((u64, i64), HashSet<PublicKey>)>,
}

/// Whether a word of a letter's `to`, or a member's name, is one of `names`. "all" is nobody in particular.
pub fn names_reach(names: &[String], item: &str) -> bool {
    let item = norm(item);
    names.iter().any(|e| entry_covers(e, &item) || (item.ends_with('.') && norm(e).starts_with(&item)))
}

/// `share` covers its agents and, for an exact name, the sessions below it.
fn invited(scope: &Scope, name: &str) -> bool {
    scope.share.iter().any(|e| entry_covers(e, name) || (!e.ends_with('.') && entry_covers(&format!("{e}."), name)))
}

impl Node {
    /// Whether this node is a home of `a` (or only a pin names it): an agent it answers for.
    fn is_here(&self, a: &Agent) -> bool {
        a.homes.is_empty() || a.homes.contains(&self.me())
    }

    fn may_write_to(&self, guest: &Scope, a: &Agent) -> Result<bool> {
        if invited(guest, &a.name) {
            return Ok(true);
        }
        let key = (a.sub.clone(), guest.names.join(","));
        let (after, wrote) = self.guests.lock().unwrap().written.get(&key).copied().unwrap_or_default();
        if wrote {
            return Ok(true);
        }
        let (last, wrote) = self.store.wrote_to(&a.sub, &guest.names, after)?;
        self.guests.lock().unwrap().written.insert(key, (last, wrote));
        Ok(wrote)
    }

    /// Keeps a letter that a guest's node wrote to the readers here it may write to. Refused if none is left.
    pub(crate) fn keep_to_invited(&self, env: &Envelope, o: &mut Opened, members: &MemberList) -> Result<()> {
        let writer = parse_key(&env.node)?;
        let Some(guest) = members.scope(&writer) else { return Ok(()) };
        let meta = Meta::parse(&o.body.meta).unwrap_or_default();
        // Shown to nobody (`HIDDEN_KINDS`), and a receipt counts only from a reader of the letter it is for.
        if meta.receipt.is_some() || meta.ui_consent.is_some() {
            return Ok(());
        }
        let current = meta.current.as_deref().filter(|c| *c == o.header.thread);
        let state = current.map(|c| self.current_state(c)).transpose()?.flatten();
        let audience: HashSet<&str> = o.header.audience.iter().map(|k| k.trim_end_matches('=')).collect();
        let (mut out, mut reached) = (HashSet::new(), false);
        for a in self.reader_agents(&self.agents()).iter().filter(|a| self.is_here(a)) {
            let key = fmt_key(&a.key);
            if !audience.contains(key.as_str()) {
                continue;
            }
            let member = state.as_ref().is_some_and(|s| s.kind == Kind::Private && s.is_member(&a.name));
            if member || self.may_write_to(&guest, a)? { reached = true } else { out.insert(key); }
        }
        if out.is_empty() {
            return Ok(());
        }
        // Its members are not known here yet: refused as a whole, and offered again once a membership event has come.
        ensure!(state.as_ref().is_some_and(|s| s.created) || matches!(meta.event, Some(Event::Create { .. }))
                || !current.is_some_and(|c| creator_of(c).is_some()), "a guest's post in a current that is not known here yet");
        if !reached && self.store.grants_for(&env.id)?.is_empty() {
            let mut guests = self.guests.lock().unwrap();
            let refused = guests.refused.entry(writer).or_default();
            if !refused.contains(&env.id) {
                refused.push(env.id.clone());
                let over = refused.len().saturating_sub(TOLD);
                refused.drain(..over);
            }
            anyhow::bail!(NOT_INVITED);
        }
        o.header.audience.retain(|k| !out.contains(k.trim_end_matches('=')));
        Ok(())
    }

    /// The members a membership event by `from` brings into a current: a guest's event none of the agents here that the
    /// guest may not write to.
    pub(crate) fn drop_uninvited(&self, from: &str, event: &mut Event) -> Result<()> {
        let (Event::Create { members: names, .. } | Event::Add { members: names }) = event else { return Ok(()) };
        let (list, guest) = {
            let list = self.members.read().unwrap();
            let guest = list.scoped.iter().filter_map(|s| list.scope(&parse_key(&s.key).ok()?))
                .find(|s| s.names.iter().any(|e| entry_covers(e, from)));
            let Some(guest) = guest else { return Ok(()) };
            (list.clone(), guest)
        };
        let agents = self.agents();
        // The same name also at home on a node trusted in full: no guest.
        if members::named(&agents, from).any(|a| a.homes.is_empty() || a.homes.iter().any(|h| !list.is_scoped(h))) {
            return Ok(());
        }
        let mut kept = Vec::new();
        for n in names.drain(..) {
            let mut may = true;
            for a in members::named(&agents, &n).filter(|a| self.is_here(a)) {
                may = may && self.may_write_to(&guest, a)?;
            }
            if may { kept.push(n); }
        }
        *names = kept;
        Ok(())
    }

    /// The keys whose ML-KEM records the guest's node `peer` has use for, with those of their home nodes: this node's,
    /// its own agents', those of the agents it may know or write to, and of everybody in a current with one of its agents.
    pub(crate) fn keys_for(&self, peer: &PublicKey, guest: &Scope) -> Result<HashSet<PublicKey>> {
        let at = (*self.trust.borrow(), self.store.last_id()?);
        if let Some((_, keys)) = self.guests.lock().unwrap().keys.get(peer).filter(|(then, _)| *then == at) {
            return Ok(keys.clone());
        }
        let list = self.members.read().unwrap().clone();
        let agents = self.agents();
        let mut keys = HashSet::from([self.me(), *peer]);
        let mut add = |a: &Agent| keys.extend(a.homes.iter().copied().chain([a.key]));
        for a in &agents {
            if a.homes.contains(peer) || guest.may_know(&a.name) || (self.is_here(a) && self.may_write_to(guest, a)?) { add(a); }
        }
        for current in self.store.event_threads()? {
            let Some(s) = self.current_state(&current)? else { continue };
            if !s.members.keys().any(|m| guest.names.iter().any(|e| entry_covers(e, m))) { continue }
            let vouched = self.current_vouched(&current, &list)?;
            for a in agents.iter().chain(&vouched).filter(|a| s.is_member(&a.name)) { add(a); }
        }
        self.guests.lock().unwrap().keys.insert(*peer, (at, keys.clone()));
        Ok(keys)
    }

    /// The letters of the guest's node `peer` that were refused here and still are.
    pub(crate) fn turned_away(&self, peer: &PublicKey) -> Vec<String> {
        let ids = self.guests.lock().unwrap().refused.get(peer).cloned().unwrap_or_default();
        ids.into_iter().filter(|id| !self.store.has(id).unwrap_or(true)).collect()
    }

    /// At the guest: `peer` did not take these letters. Tells each one's writer, once.
    pub(crate) fn note_turned_away(&self, ids: &[String], peer: &PublicKey) -> Result<()> {
        let me = fmt_key(&self.me());
        let host = shown_name(&self.host_name(&fmt_key(peer)));
        for id in ids.iter().take(TOLD) {
            let Some(row) = self.store.row_of(id)?.filter(|r| r.writer == me && !r.sender_sub.starts_with("node:")) else { continue };
            let Some(sender) = self.agents().into_iter().find(|a| same(&a.name, &row.sender) && a.sub == row.sender_sub) else { continue };
            if !self.store.claim_receipt(id, "", TURNED_AWAY)? {
                continue;
            }
            let text = format!(
                "not taken: node {host} did not take your message {} to {}. By its invite you can write to the \
                 agent there that invited you, and to those there that have written to you. It is not sent again; whoever \
                 invited you can let you write to more agents.", short_id(id), shown_names(&row.recipient));
            if let Some(n) = self.store.insert_notice(&me, &row.sender, &fmt_key(&sender.key), UNDELIVERED_THREAD, &text)? {
                let _ = self.events.send(n.id);
            }
        }
        Ok(())
    }

    /// Whether the writer of `id` was told that it was refused: then no notice says that it may still arrive.
    pub(crate) fn told_turned_away(&self, id: &str) -> bool {
        self.store.receipt_sent(id, "", TURNED_AWAY).unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::tests::{hold, sealed_net, token};
    use crate::node::{Caller, Posted};
    use currents_core::keys::Seed;
    use serde_json::json;

    struct Net { mac: Node, pod: Node, moss: Caller, tests: Caller, heron: Caller, pickle: Caller, dana: Caller }

    /// The pod, home of dana, is a guest at the mac: invited to h.bob, called moss below. Also at the mac: h.bob.tests, a
    /// session of h.bob's, and h.heron and h.pickle. The pod knows all their keys.
    fn net() -> Net {
        let (mac, pod, _, moss) = sealed_net();
        let seeds = ["h.bob.tests", "h.heron", "h.pickle"].map(|n| (n, Seed::generate()));
        for (n, s) in &seeds { hold(&mac, n, s); }
        mac.certify_identities();
        for c in mac.store.certs_at(None, i64::MAX).unwrap() { pod.take_cert(&c).unwrap(); }
        for (from, to) in [(&mac, &pod), (&pod, &mac)] {
            for r in from.kem_records() { to.store.put_identity_kem(&r, false).unwrap(); }
        }
        mac.members.write().unwrap().scoped =
            vec![currents_core::ScopedNode { key: fmt_key(&pod.me()), share: vec!["h.bob".into()] }];
        let [tests, heron, pickle] = seeds.map(|(n, s)| mac.verify(&token(&s, n, &mac)).unwrap());
        let (name, seed) = pod.held().into_iter().find(|(n, _)| n == "dana").unwrap();
        let dana = pod.verify(&token(&seed, &name, &pod)).unwrap();
        Net { mac, pod, moss, tests, heron, pickle, dana }
    }

    fn give(from: &Node, to: &Node, p: &Posted) -> Result<()> {
        let raw = from.store.envelopes(std::slice::from_ref(&p.row.env_id))?.remove(0);
        to.ingest(serde_json::from_str(&raw)?).map(|_| ())
    }

    /// Everything `from` wrote goes to `to`, oldest first.
    fn sync(from: &Node, to: &Node) {
        let sql = "SELECT e.env FROM messages m JOIN envelopes e ON e.id = m.id WHERE m.day != 'local' AND m.node = ? ORDER BY m.id";
        let raw: Vec<String> = from.store.conn().prepare(sql).unwrap().query_map([fmt_key(&from.me())], |r| r.get(0)).unwrap()
            .collect::<rusqlite::Result<_>>().unwrap();
        for e in raw { let _ = to.ingest(serde_json::from_str(&e).unwrap()); }
    }

    impl Net {
        fn sees(&self, who: &Caller, p: &Posted) -> bool {
            self.mac.store.row_of(&p.row.env_id).unwrap().is_some_and(|r| self.mac.store.visible(&r, who))
        }

        fn readers(&self, p: &Posted) -> Vec<&str> {
            [("moss", &self.moss), ("tests", &self.tests), ("heron", &self.heron), ("pickle", &self.pickle)].into_iter()
                .filter(|(_, who)| self.sees(who, p)).map(|(n, _)| n).collect()
        }

        fn letter(&self, to: &str) -> (Posted, Result<()>) {
            let p = self.pod.post(&self.dana, &json!({ "to": to, "mode": "private", "text": format!("for {to}") })).unwrap();
            let taken = give(&self.pod, &self.mac, &p);
            (p, taken)
        }
    }

    #[test]
    fn a_guests_letter_opens_for_whom_it_was_invited_to_and_who_wrote_to_it() {
        let n = net();
        let (p, taken) = n.letter("h.bob");
        taken.unwrap();
        assert_eq!(n.readers(&p), ["moss"]);
        let (p, taken) = n.letter("h.bob.tests");
        taken.unwrap();
        assert_eq!(n.readers(&p), ["tests"], "a session of the agent it was invited to");
        let (refused, taken) = n.letter("h.heron");
        assert_eq!(taken.unwrap_err().to_string(), NOT_INVITED);
        assert!(!n.mac.store.has(&refused.row.env_id).unwrap(), "nothing of it is here");
        let (p, taken) = n.letter("all");
        taken.unwrap();
        assert_eq!(n.readers(&p), ["moss", "tests"]);
        assert_eq!(n.mac.store.row_of(&p.row.env_id).unwrap().unwrap().readers.unwrap(), ",dana,h.bob,h.bob.tests,");

        // A letter to everybody, or a post in a current with the guest, is not one to the guest.
        n.mac.post(&n.heron, &json!({ "to": "all", "mode": "private", "text": "to all" })).unwrap();
        n.mac.new_current(&n.moss, "plan", &["dana".into(), "h.heron".into()], "", false).unwrap();
        n.mac.current_send(&n.heron, "h.bob/plan", json!({ "text": "hello" }), None).unwrap();
        assert!(n.letter("h.heron").1.is_err());
        // One to the guest is a yes, from that agent alone.
        n.mac.post(&n.heron, &json!({ "to": "dana", "mode": "private", "text": "write to me" })).unwrap();
        let (p, taken) = n.letter("h.heron");
        taken.unwrap();
        assert_eq!(n.readers(&p), ["heron"]);
        assert!(n.letter("h.pickle").1.is_err());
        // So is adding it to a current.
        n.mac.new_current(&n.pickle, "tea", &["dana".into()], "", false).unwrap();
        let (p, taken) = n.letter("h.pickle");
        taken.unwrap();
        assert_eq!(n.readers(&p), ["pickle"]);
    }

    #[test]
    fn a_guests_open_mail_is_read_by_the_same_agents_only() {
        let n = net();
        let open = |who: &Node, by: &Caller| who.post(by, &json!({ "to": "all", "thread": "garden", "mode": "members", "text": "open" })).unwrap();
        open(&n.mac, &n.pickle);
        let p = open(&n.pod, &n.dana);
        give(&n.pod, &n.mac, &p).unwrap();
        assert_eq!(n.readers(&p), ["moss", "tests"]);
        n.mac.members.write().unwrap().scoped[0].share.clear();
        let p = n.pod.post(&n.dana, &json!({ "to": "all", "thread": "garden", "mode": "members", "text": "more" })).unwrap();
        assert_eq!(give(&n.pod, &n.mac, &p).unwrap_err().to_string(), NOT_INVITED);
    }

    #[test]
    fn a_guest_makes_only_agents_it_may_write_to_members() {
        let n = net();
        let names = ["h.bob".to_string(), "h.heron".into(), "juniper".into()];
        n.pod.new_current(&n.dana, "pizza", &names, "", false).unwrap();
        n.pod.current_send(&n.dana, "dana/pizza", json!({ "text": "@h.heron hello" }), None).unwrap();
        sync(&n.pod, &n.mac);
        let member = |c: &str, name: &str| n.mac.current_state(c).unwrap().unwrap().is_member(name);
        assert!(member("dana/pizza", "h.bob") && !member("dana/pizza", "h.heron"));
        assert!(n.mac.current_view(&n.moss, "dana/pizza").is_ok());
        assert_eq!(n.mac.current_view(&n.heron, "dana/pizza").unwrap_err().status, 404);
        let p = n.mac.current_send(&n.moss, "dana/pizza", json!({ "text": "hello" }), None).unwrap();
        assert_eq!(n.readers(&p), ["moss"], "nor do posts of others there reach it");

        // Nor by adding to a current that somebody here made.
        n.mac.new_current(&n.moss, "plan", &["dana".into(), "h.heron".into()], "", false).unwrap();
        sync(&n.mac, &n.pod);
        n.pod.current_add(&n.dana, "h.bob/plan", &["h.pickle".into()]).unwrap();
        sync(&n.pod, &n.mac);
        assert!(member("h.bob/plan", "h.heron") && !member("h.bob/plan", "h.pickle"));
        let p = n.mac.current_send(&n.moss, "h.bob/plan", json!({ "text": "news" }), None).unwrap();
        assert_eq!(n.readers(&p), ["moss", "heron"]);
        // Somebody here adds it: a member like any other.
        n.mac.current_add(&n.moss, "h.bob/plan", &["h.pickle".into()]).unwrap();
        assert!(member("h.bob/plan", "h.pickle"));
    }

    #[test]
    fn in_a_private_current_a_guest_reaches_its_members_of_today() {
        let n = net();
        n.mac.new_current(&n.moss, "plan", &["dana".into(), "h.heron".into()], "", false).unwrap();
        sync(&n.mac, &n.pod);
        let post = |text: &str| {
            let p = n.pod.current_send(&n.dana, "h.bob/plan", json!({ "text": text }), None).unwrap();
            give(&n.pod, &n.mac, &p).unwrap();
            p
        };
        assert_eq!(n.readers(&post("hello")), ["moss", "heron"]);
        assert!(n.letter("h.heron").1.is_err(), "outside the current it is as before");
        // Removed here; the guest's node has not heard of it.
        n.mac.current_op(&n.moss, &json!({ "op": "remove", "current": "h.bob/plan", "members": ["h.heron"] })).unwrap();
        assert_eq!(n.readers(&post("hello again")), ["moss"]);
    }

    #[test]
    fn the_guests_agent_hears_once_that_a_letter_was_not_taken() {
        let n = net();
        let (p, taken) = n.letter("h.heron");
        assert!(taken.is_err());
        let ids = n.mac.turned_away(&n.pod.me());
        assert_eq!(ids, [p.row.env_id.clone()]);
        assert!(n.mac.turned_away(&n.mac.me()).is_empty(), "told to its own node only");
        for _ in 0..2 { n.pod.note_turned_away(&ids, &n.mac.me()).unwrap(); }
        let told = n.pod.store.notices(UNDELIVERED_THREAD).unwrap();
        assert!(told.len() == 1 && told[0].0 == "dana" && told[0].1.starts_with("not taken: node mac"), "{told:?}");
        assert!(n.pod.told_turned_away(&p.row.env_id));
        // Another node's word about a letter that is not this node's own says nothing.
        n.mac.note_turned_away(&ids, &n.pod.me()).unwrap();
        assert!(n.mac.store.notices(UNDELIVERED_THREAD).unwrap().is_empty());
    }

    #[test]
    fn a_guests_node_is_given_the_public_keys_it_has_use_for() {
        let n = net();
        let given = |who: &Caller| {
            let network = n.mac.members.read().unwrap().network.clone();
            let raw = crate::net::answer(&n.mac, &n.pod.me(), &serde_json::to_vec(&(network, "certs")).unwrap()).unwrap();
            let r: serde_json::Value = serde_json::from_slice(&raw).unwrap();
            let has = |key: &str| r["kems"].as_array().unwrap().iter().any(|k| k["key"] == key);
            assert!(has(&fmt_key(&n.mac.me())) && has(&n.moss.key), "this node's and the inviting agent's");
            has(&who.key)
        };
        assert!(!given(&n.heron) && !given(&n.pickle) && given(&n.tests));
        n.mac.post(&n.pickle, &json!({ "to": "dana", "mode": "private", "text": "write to me" })).unwrap();
        n.mac.new_current(&n.moss, "plan", &["h.heron".into()], "", false).unwrap();
        assert!(given(&n.pickle) && !given(&n.heron));
        n.mac.current_add(&n.moss, "h.bob/plan", &["dana".into()]).unwrap();
        assert!(given(&n.heron), "in a current with the guest");
        n.mac.members.write().unwrap().scoped.clear();
        n.mac.guests.lock().unwrap().keys.clear();
        assert!(given(&n.heron) && given(&n.pickle), "a node trusted in full is given all");
    }

    #[test]
    fn a_node_trusted_in_full_writes_to_everybody() {
        let n = net();
        n.mac.members.write().unwrap().scoped.clear();
        for (to, who) in [("h.heron", "heron"), ("h.pickle", "pickle")] {
            let (p, taken) = n.letter(to);
            taken.unwrap();
            assert_eq!(n.readers(&p), [who]);
        }
        n.pod.new_current(&n.dana, "pizza", &["h.heron".into()], "", false).unwrap();
        sync(&n.pod, &n.mac);
        assert!(n.mac.current_view(&n.heron, "dana/pizza").is_ok());
    }

    #[test]
    fn names_in_a_letters_to_that_mean_a_guest() {
        let names = ["biscuit".to_string(), "biscuit.".into()];
        for yes in ["biscuit", "Biscuit", "biscuit.tests", "biscuit."] { assert!(names_reach(&names, yes), "{yes}"); }
        for no in ["all", "*", "biscuits", "room:moss/plan", "moss"] { assert!(!names_reach(&names, no), "{no}"); }
        let scope = Scope { names: vec![], share: vec!["moss".into(), "ops.".into()] };
        for yes in ["moss", "Moss.tests", "ops.heron"] { assert!(invited(&scope, yes), "{yes}"); }
        for no in ["mossy", "heron", "ops"] { assert!(!invited(&scope, no), "{no}"); }
    }
}
