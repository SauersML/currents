//! More than one name for one key.
//!
//! A certificate is signed by the computer that issues it and not by the key, so a guest's computer can certify the key of anybody
//! for a name of its own. What the trust file says, a computer trusted in full or a current's creator by a vouch counts as a name of
//! the key like any other. What only a guest says holds nothing back and refuses nobody. It is told: beside the readers, with who
//! says so, to a guard (docs/guard.md) and to the writer.

use std::collections::{HashMap, HashSet};

use anyhow::Result;
use currents_core::addr::{addressed_to, items, norm, same};
use currents_core::current::Meta;
use currents_core::keys::{fmt_key, PublicKey};
use currents_core::members::{Agent, MemberList};
use serde_json::{json, Value};

use crate::node::{shown_name, Node};

/// So many such names are told one by one, and of the others how many there are.
const TOLD: usize = 5;

/// `name` is what `says`, a guest's computer, calls the key of `key_of`, too.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Called {
    pub name: String,
    pub key_of: String,
    pub says: String,
}

/// Whether only guests' computers call it so.
fn by_guests(a: &Agent, list: &MemberList) -> bool {
    !a.pinned && !a.homes.is_empty() && a.homes.iter().all(|h| list.is_scoped(h))
}

/// Whether the key of `agent` goes by another name as well, so that it isn't clear who is meant. What only guests' computers say
/// counts only if one of them is a computer of `agent`, too.
pub(crate) fn two_names(agent: &Agent, known: &[Agent], list: &MemberList) -> bool {
    known.iter().any(|o| o.key == agent.key && !same(&o.name, &agent.name) && (!by_guests(o, list) || o.homes.iter().any(|h| agent.homes.contains(h))))
}

/// Whether one of `keys` goes by more than one name in `agents`.
pub(crate) fn some_by_two_names(agents: &[Agent], keys: &[PublicKey]) -> bool {
    let keys: HashSet<&PublicKey> = keys.iter().collect();
    let mut names: HashMap<PublicKey, &str> = HashMap::new();
    agents.iter().filter(|a| keys.contains(&a.key)).any(|a| !same(names.entry(a.key).or_insert(&a.name), &a.name))
}

/// What is put beside the readers in `letter`.
pub(crate) fn put(letter: &mut Value, also: &[Called]) {
    if also.is_empty() { return }
    letter["also_called"] = json!(&also[..also.len().min(TOLD)]);
    if also.len() > TOLD { letter["also_called_more"] = json!(also.len() - TOLD); }
}

pub(crate) fn take(letter: &mut Value) {
    if let Some(l) = letter.as_object_mut() { for k in ["also_called", "also_called_more"] { l.remove(k); } }
}

/// The same in words for the writer, or nothing.
pub(crate) fn words(also: &[Called]) -> String {
    if also.is_empty() { return String::new() }
    let some: Vec<String> = also.iter().take(TOLD).map(|c| format!("{} calls the key of {} {}", shown_name(&c.says), shown_name(&c.key_of), shown_name(&c.name))).collect();
    let more = if also.len() > TOLD { format!(", and {} more like that", also.len() - TOLD) } else { String::new() };
    format!("a guest's computer has another name for a reader's key ({}{more}). That name gives it no copy", some.join(", "))
}

impl Node {
    /// Whom a letter to `to` that is sealed to `keys` is for, as its writer and a guard are told: the readers, and apart from them
    /// what only guests call one of them.
    pub(crate) fn called_in(&self, who: &str, to: &str, meta: &Meta, agents: &[Agent], members: &MemberList, keys: &[PublicKey]) -> Result<(Vec<String>, Vec<Called>)> {
        let vouched = match &meta.current { Some(c) => self.current_vouched(c, members)?, None => vec![] };
        let state = match &meta.current { Some(c) => self.current_state(c)?, None => None };
        let named: Vec<String> = items(to).filter(|i| i != "all" && i != "*").collect();
        let added: Vec<String> = meta.event.iter().flat_map(|e| e.added()).map(|n| norm(n)).collect();
        let meant = |n: &str| same(n, who) || added.contains(&norm(n)) || addressed_to(&named.join(","), &[n]) || state.as_ref().is_some_and(|s| s.is_member(n));
        let keys: HashSet<PublicKey> = keys.iter().copied().collect();
        let (mut readers, also) = self.called(&self.reader_agents(agents), &vouched, &keys, &keys, members, &meant);
        readers.retain(|n| *n != norm(who));
        Ok((readers, also))
    }

    /// The same for earlier posts of `current` whose keys go to `to`, in something that is sealed to `keys`: `to`, whoever else has
    /// one of their keys, and what only guests call them.
    pub(crate) fn called_who_gets(&self, who: &str, current: &str, to: &[String], keys: &[PublicKey]) -> Result<(Vec<String>, Vec<Called>)> {
        let members = self.members.read().unwrap().clone();
        let known = self.reader_agents(&self.agents());
        let vouched = self.current_vouched(current, &members)?;
        let state = self.current_state(current)?;
        let added = |n: &str| to.iter().any(|t| same(t, n));
        let theirs: HashSet<PublicKey> = known.iter().chain(&vouched).filter(|a| added(&a.name)).map(|a| a.key).collect();
        let meant = |n: &str| same(n, who) || added(n) || state.as_ref().is_some_and(|s| s.is_member(n));
        let (names, also) = self.called(&known, &vouched, &theirs, &keys.iter().copied().collect(), &members, &meant);
        let mut readers = to.to_vec();
        readers.extend(names.into_iter().filter(|n| !added(n) && !same(n, who)));
        Ok((readers, also))
    }

    /// The names of the keys `of`, in something that is sealed to `keys`. What only a guest's computer calls a key stands apart if
    /// - the key has another name that counts: by the trust file, a computer trusted in full or a vouch of the current's creator (whom
    ///   `vouched` holds), or one that is `meant` and whose computer gets a copy,
    /// - the guest's name is not itself `meant` (the writer, addressed, added or a member),
    /// - it shares no computer with another name of the key: else evil.a could be taken out and come back as evil.b unseen,
    /// - and each of its computers that gets a copy gets it for a name of its own, by another key. So no computer reads along untold.
    ///
    /// In doubt it is a reader.
    fn called(&self, known: &[Agent], vouched: &[Agent], of: &HashSet<PublicKey>, keys: &HashSet<PublicKey>, members: &MemberList,
              meant: &dyn Fn(&str) -> bool) -> (Vec<String>, Vec<Called>) {
        // Also the names of the keys that are not asked about, for whom a computer may get its copy.
        let its: Vec<(&Agent, bool)> = known.iter().map(|a| (a, false)).chain(vouched.iter().map(|a| (a, true))).filter(|(a, _)| of.contains(&a.key) || keys.contains(&a.key)).collect();
        // Most keys have one name.
        let (mut one, mut more): (HashMap<PublicKey, &str>, HashSet<PublicKey>) = Default::default();
        for (a, _) in &its { if !same(one.entry(a.key).or_insert(&a.name), &a.name) { more.insert(a.key); } }
        let copy = |h: &PublicKey| keys.contains(h);
        let counts = |o: &Agent, vouch: bool| vouch || !by_guests(o, members) || (meant(&o.name) && o.homes.iter().any(copy));
        // The other name of the key, if this one may stand apart but for the copies that its computers get.
        let beside = |a: &Agent, vouch: bool| {
            if vouch || !more.contains(&a.key) || !by_guests(a, members) || meant(&a.name) { return None }
            let mut others = its.iter().filter(|(o, _)| o.key == a.key && !same(&o.name, &a.name));
            if others.clone().any(|(o, _)| o.homes.iter().any(|h| a.homes.contains(h))) { return None }
            others.find(|(o, v)| counts(o, *v)).map(|(o, _)| *o)
        };
        let own = |a: &Agent, h: &PublicKey| its.iter().any(|(b, v)| b.key != a.key && keys.contains(&b.key) && b.homes.contains(h) && beside(b, *v).is_none());
        let (mut readers, mut also) = (Vec::new(), Vec::new());
        for (a, vouch) in its.iter().filter(|(a, _)| of.contains(&a.key)) {
            match beside(a, *vouch).filter(|_| a.homes.iter().all(|h| !copy(h) || own(a, h))) {
                Some(o) => also.push(Called { name: norm(&a.name), key_of: norm(&o.name), says: self.host_name(&fmt_key(&a.homes[0])) }),
                None => readers.push(norm(&a.name)),
            }
        }
        readers.sort();
        readers.dedup();
        // A name that reads by another of its keys is a reader.
        also.retain(|c| readers.binary_search(&c.name).is_err());
        also.sort_by(|a, b| (&a.key_of, &a.name).cmp(&(&b.key_of, &b.name)));
        also.dedup_by(|a, b| a.name == b.name && a.key_of == b.key_of);
        (readers, also)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use currents_core::keys::Seed;

    /// The trust file and computers trusted in full count, and guests only where one computer has both names.
    #[test]
    fn a_guests_word_makes_no_second_name() {
        let [key, home, lap, evil, evel] = [(); 5].map(|()| Seed::generate().public());
        let list = MemberList { v: 1, network: "t".into(), seq: 0, members: vec![], nodes: vec![], relays: vec![], network_bound_only: false,
            scoped: [evil, evel].iter().map(|k| currents_core::ScopedNode { key: fmt_key(k), share: vec![] }).collect() };
        let agent = |name: &str, homes: &[PublicKey], pinned| Agent { name: name.into(), sub: format!("agent:{name}"), key, homes: homes.to_vec(), certs: vec![], pinned, hybrid: None };
        let (lab, a) = (agent("dana.lab", &[home], false), agent("evil.a", &[evil], false));
        for (one, other, counts) in [
            (&lab, agent("evil.decoy", &[evil], false), false), (&lab, agent("evil.decoy", &[evil, evel], false), false),
            (&lab, agent("dana.old", &[lap], false), true), (&lab, agent("dana.old", &[lap, evil], false), true),
            (&lab, agent("dana.old", &[], true), true), (&lab, agent("DANA.lab", &[lap], false), false),
            (&a, agent("evil.b", &[evil], false), true), (&a, agent("evel.b", &[evel], false), false), (&a, lab.clone(), true),
        ] {
            assert_eq!(two_names(one, &[one.clone(), other.clone()], &list), counts, "{} {} {:?}", one.name, other.name, other.homes.len());
        }
        // Of three, those two hold back each other and not the third.
        let all = [lab.clone(), a.clone(), agent("evil.b", &[evil], false)];
        assert_eq!(all.iter().map(|n| two_names(n, &all, &list)).collect::<Vec<_>>(), [false, true, true]);
    }

    /// evil.a is taken out and comes back as evil.b: whoever is asked reads both. (By certificates one computer has one name for a key
    /// at a time.)
    #[test]
    fn two_names_by_one_guest_are_both_readers() {
        let (node, ..) = crate::node::tests::homes();
        let [key, own, evil, evel] = [(); 4].map(|()| Seed::generate().public());
        let mut list = node.members.read().unwrap().clone();
        list.scoped = [evil, evel].iter().map(|k| currents_core::ScopedNode { key: fmt_key(k), share: vec![] }).collect();
        let agent = |name: &str, homes: &[PublicKey]| Agent { name: name.into(), sub: format!("agent:{name}"), key, homes: homes.to_vec(), certs: vec![], pinned: false, hybrid: None };
        let (a, b, other, lab) = (agent("evil.a", &[evil]), agent("evil.b", &[evil]), agent("evel.c", &[evel]), agent("dana.lab", &[own]));
        let names = |known: &[&Agent], keys: &[PublicKey], to: &str| {
            let (known, keys): (Vec<Agent>, _) = (known.iter().map(|a| (*a).clone()).collect(), keys.iter().copied().collect());
            let (readers, also) = node.called(&known, &[], &HashSet::from([key]), &keys, &list, &|n| same(n, to));
            (readers, also.into_iter().map(|c| c.name).collect::<Vec<_>>())
        };
        assert_eq!(names(&[&a, &b], &[key, evil], "evil.b"), (vec!["evil.a".into(), "evil.b".into()], vec![]));
        assert_eq!(names(&[&a, &b, &lab], &[key, own], "dana.lab"), (vec!["dana.lab".into(), "evil.a".into(), "evil.b".into()], vec![]), "in doubt");
        assert_eq!(names(&[&a, &other, &lab], &[key, own], "dana.lab"), (vec!["dana.lab".into()], vec!["evel.c".into(), "evil.a".into()]));
    }

    #[test]
    fn a_few_are_told_and_then_how_many_more() {
        let also: Vec<Called> = (0..7).map(|i| Called { name: format!("evil.n{i}"), key_of: "dana.lab".into(), says: "evil".into() }).collect();
        let mut v = json!({ "text": "a walk" });
        put(&mut v, &also[..1]);
        assert_eq!(v, json!({ "text": "a walk", "also_called": [{ "name": "evil.n0", "key_of": "dana.lab", "says": "evil" }] }));
        put(&mut v, &also);
        assert_eq!((v["also_called"].as_array().unwrap().len(), &v["also_called_more"]), (5, &json!(2)));
        assert!(words(&also).contains("evil calls the key of dana.lab evil.n4, and 2 more like that"), "{}", words(&also));
        take(&mut v);
        assert_eq!(v, json!({ "text": "a walk" }));
        assert_eq!(words(&[]), "");
    }
}
