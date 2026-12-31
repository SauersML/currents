//! What the writer of a letter hears when it does not arrive. A node that refuses a letter because its sender doesn't count
//! there says so to the node that wrote it, in the answer to `certs` (`net::Resp`, "refused"): the letter's id and a word
//! for the reason. A guest's node hears it only of the guest's own names. The writer's node keeps what each peer said last, and the notice of a letter that did not arrive goes by
//! it (`Node::check_alarms`). Every other refusal stays unsaid, also one that would show a block. A node from before this
//! says nothing: then the notice only says that the node was reached and has not confirmed the letter.
//!
//! A post with more than MAX_RECEIPT_READERS readers has no receipts. Each home node of its readers is asked at a sync
//! whether it lists the letter (`ids`, which every release answers), until the time for the notice has come.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

use anyhow::Result;
use currents_core::envelope::NotASender;
use currents_core::keys::{fmt_key, parse_key, PublicKey};
use currents_core::members::Agent;

use crate::node::{not_let_in_text, shown_name, Node, OneCopy, MAX_RECEIPT_READERS};
use crate::store::Row;

/// Refused letters a peer is told of, the latest ones, and most taken from one.
const TOLD: usize = 64;
/// The mark in `receipts_sent` of a post with many readers that a node lists.
const LISTED: &str = "listed";
/// Most posts one sync asks a peer for.
const ASKED: usize = 32;
/// Names in the notice of a post with many readers.
const NAMED: usize = 3;
/// For so long nothing is said of further posts to the same readers while only the ones named are missing.
const SAID_FOR: Duration = Duration::from_secs(86_400);

#[derive(Default)]
pub(crate) struct Refusals {
    /// By a peer: its letters that were refused here, and why.
    here: HashMap<PublicKey, Vec<(String, Here)>>,
    /// By a peer: the letters that it says it refuses, and why.
    there: HashMap<PublicKey, BTreeMap<String, String>>,
    /// By a sender and a thread with many readers: whom the last notice was about, and since when.
    said: HashMap<(String, String), (Named, Instant)>,
}

/// Why a letter was refused here: for its sender, with the name it gives, or for lack of room, whoever sent it.
#[derive(Clone)]
enum Here { Sender(NotASender), NoRoom }

/// The word for the last one. A version from before v0.5.26 says of a word that it doesn't know that the log here says why.
const NO_ROOM: &str = "room";
const NO_ROOM_THERE: &str = "has no room for the message now: its disk is full, or the part of it that is for such mail. The message waits here and gets there by itself \
    once there is room; sending it again doesn't help";

/// Readers a notice was about, and whether their computer refused the letter.
pub(crate) type Named = HashSet<(String, bool)>;

/// A reader a letter has not arrived for, and the nodes it is at home on.
pub(crate) type Missing = (String, Vec<String>);

/// Why it has not.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Why {
    /// By its sender's own end, perhaps: that, and the word of the other computer if it gave one.
    Ended(String, Option<String>),
    Refused(String),
    NotLetIn,
    Silent,
    Off,
}

fn word(e: &NotASender) -> &'static str {
    match e {
        NotASender::OtherKey(_) => "key",
        NotASender::Unknown(_) => "unknown",
        NotASender::TooEarly(_) => "early",
    }
}

/// Why a letter from FROM was refused and what to do. `changed`: FROM has another key now than the letter is signed with.
fn reason(word: &str, from: &str, changed: bool) -> String {
    let from = shown_name(from);
    let ask = "Sending it again doesn't help. Ask whoever runs that computer: once this is put right there, the message is taken without being sent again";
    match word {
        "key" | "unknown" if changed => format!("it is signed with the key {from} had before, which no longer counts there. Send it again: then it is signed with the key of now"),
        "key" => format!("the key it is signed with doesn't count as {from}'s there. {ask}"),
        "unknown" => format!("{from} is not known there, or no longer. {ask}"),
        // Beside an end of the contact; alone it has a sentence of its own (NO_ROOM_THERE).
        NO_ROOM => "it has no room for it now".into(),
        "early" => format!("it is older than the certificate of {from} there. Send it again"),
        _ => format!("the log of that computer says why. {ask}"),
    }
}

impl Node {
    /// Remembers for the writing node `writer` that its letter `id` was refused here, if that is for its sender. Its signature on
    /// the letter is proven by then (`Node::ingest`: any other is `Unproven`), so nobody fills the list of another node.
    pub(crate) fn keep_refusal(&self, writer: &str, id: &str, e: &anyhow::Error) {
        let room = e.downcast_ref::<crate::guard::NoRoom>().is_some() || crate::store::no_room(e);
        if matches!(e.downcast_ref::<OneCopy>(), Some(OneCopy::Unproven)) || !room && e.downcast_ref::<rusqlite::Error>().is_some() { return; }
        let Ok(writer) = parse_key(writer) else { return };
        if !self.members.read().unwrap().is_node(&writer) { return; }
        let why = if room { Some(Here::NoRoom) } else { e.downcast_ref::<NotASender>().cloned().map(Here::Sender) };
        let mut all = self.refusals.lock().unwrap();
        let list = all.here.entry(writer).or_default();
        list.retain(|(i, _)| i != id);
        if let Some(why) = why { list.push((id.into(), why)); }
        // The many that a full disk puts off push out no other.
        while list.len() > TOLD { let i = list.iter().position(|w| matches!(w.1, Here::NoRoom)).unwrap_or(0); list.remove(i); }
    }

    /// The letters written at `peer` that were refused here and still are. What `peer` is now decides, not what it was when they
    /// were refused. A guest hears it only of its own names: under any other it could try out which names there are here, and
    /// since when. That there is no room says nothing of a name. One that is not trusted any more hears nothing.
    pub(crate) fn refusals_for(&self, peer: &PublicKey) -> BTreeMap<String, String> {
        let list = self.refusals.lock().unwrap().here.get(peer).cloned().unwrap_or_default();
        let scope = {
            let members = self.members.read().unwrap();
            if !members.is_node(peer) { return BTreeMap::new(); }
            members.scope(peer)
        };
        let may_hear = |name: &str| scope.as_ref().is_none_or(|s| s.names.iter().any(|n| currents_core::cert::entry_covers(n, name)));
        list.into_iter().filter(|(id, why)| match why { Here::Sender(w) => may_hear(w.name()), Here::NoRoom => true } && !self.store.has(id).unwrap_or(true))
            .map(|(id, why)| (id, match why { Here::Sender(w) => word(&w), Here::NoRoom => NO_ROOM }.into())).collect()
    }

    /// What `peer` says now of the letters it refuses. It stands for all it said before.
    pub(crate) fn hear_refusals(&self, peer: &PublicKey, said: BTreeMap<String, String>) {
        let said: BTreeMap<_, _> = said.into_iter().filter(|(id, why)| currents_core::envelope::is_id(id) && why.len() <= 32).take(TOLD).collect();
        let mut all = self.refusals.lock().unwrap();
        if said.is_empty() { all.there.remove(peer); } else { all.there.insert(*peer, said); }
    }

    /// Why `peer` refuses the letter `id`, if it says so.
    pub(crate) fn refused_by(&self, peer: &PublicKey, id: &str) -> Option<String> {
        self.refusals.lock().unwrap().there.get(peer)?.get(id).cloned()
    }

    /// Whether one of these home nodes of a reader said that it has no room for the letter `id`.
    pub(crate) fn no_room_at(&self, id: &str, homes: &[String]) -> bool {
        homes.iter().filter_map(|h| parse_key(h).ok()).any(|h| self.refused_by(&h, id).as_deref() == Some(NO_ROOM))
    }

    /// The posts written here with many readers, some of them at home at `peer`, that wait for their notice and that it is not
    /// known to have: day and id.
    pub(crate) fn unlisted(&self, peer: &PublicKey) -> Result<Vec<(String, String)>> {
        let (now, mut agents) = (currents_core::now_ts(), self.agents());
        let at_home: HashSet<String> = agents.iter().filter(|a| a.homes.contains(peer)).map(|a| currents_core::addr::norm(&a.name)).collect();
        if at_home.is_empty() { return Ok(vec![]); }
        // Every key that counts for one of these names, also one that is not at home there.
        agents.retain(|a| at_home.contains(&currents_core::addr::norm(&a.name)));
        let keys: Vec<String> = self.reader_agents(&agents).iter().map(|a| fmt_key(&a.key)).collect();
        let mut out = Vec::new();
        // Only for these few the readers are worked out.
        for id in self.store.alarms_without(&fmt_key(peer), LISTED, &now, MAX_RECEIPT_READERS, &keys, &at_home)? {
            if out.len() == ASKED { break; }
            let Some(row) = self.store.row_of(&id)?.filter(|r| r.ts <= now && r.ts.len() > 10) else { continue };
            let readers = self.named_readers(&row);
            if readers.len() > MAX_RECEIPT_READERS && readers.iter().any(|n| at_home.contains(n)) {
                out.push((row.ts[..10].to_string(), id));
            }
        }
        Ok(out)
    }

    /// A note: without it the peer is asked once more.
    pub(crate) fn note_listed(&self, peer: &PublicKey, id: &str) -> Result<()> {
        self.store.note_mark(id, &fmt_key(peer), LISTED)
    }

    pub(crate) fn forget_listed(&self, id: &str) -> Result<()> {
        self.store.drop_marks(id, LISTED)
    }

    /// Whether one of these home nodes of a reader has the letter: this one, or one that listed it.
    pub(crate) fn has_listed(&self, id: &str, homes: &[String]) -> bool {
        let me = fmt_key(&self.me());
        homes.iter().any(|h| *h == me || self.store.receipt_sent(id, h, LISTED).unwrap_or(false))
    }

    fn why_missing(&self, row: &Row, (name, homes): &Missing, agents: &[Agent]) -> Why {
        if self.not_let_in(&row.sender, name, agents).is_some() { return Why::NotLetIn; }
        let ended = crate::people::ended_here(self, &row.sender, name, homes).unwrap_or_default();
        let homes: Vec<PublicKey> = homes.iter().filter_map(|h| parse_key(h).ok()).collect();
        if let Some(word) = homes.iter().find_map(|h| self.refused_by(h, &row.env_id)) { return match ended { Some(e) => Why::Ended(e, Some(word)), None => Why::Refused(word) }; }
        let written = currents_core::parse_ts(&row.ts).unwrap_or(i64::MAX);
        let (synced, lost) = (self.synced.lock().unwrap(), self.lost.lock().unwrap());
        if homes.iter().any(|h| !lost.contains_key(h) && synced.get(h).is_some_and(|at| *at >= written)) { ended.map_or(Why::Silent, |e| Why::Ended(e, None)) } else { Why::Off }
    }

    /// That the sender of ROW has ended the contact with the reader NAME itself, as the end of a sentence; empty if not.
    fn own_end(&self, row: &Row, name: &str, missing: &[Missing]) -> String {
        let homes = missing.iter().find(|m| m.0 == name).map(|m| m.1.as_slice()).unwrap_or_default();
        crate::people::ended_here(self, &row.sender, name, homes).unwrap_or_default().map_or(String::new(), |e| format!(". Also, {e}"))
    }

    /// Whether the letter is signed with another key than its sender has now.
    fn key_changed(&self, row: &Row, sender: &Agent) -> bool {
        self.store.signed_with(&row.env_id).ok().flatten().is_some_and(|k| k.trim_end_matches('=') != fmt_key(&sender.key))
    }

    /// The notice of a letter that `missing`, few enough for receipts, have not got.
    pub(crate) fn few_missing(&self, row: &Row, missing: Vec<Missing>, sender: &Agent, agents: &[Agent]) -> String {
        let names = missing.iter().map(|(n, homes)| format!("{} (node {})", shown_name(n), self.hosts_of(homes))).collect::<Vec<_>>().join(", ");
        let (mut how, missing) = self.reached_without(row, missing, sender, agents);
        let off: HashSet<String> = missing.iter().flat_map(|m| m.1.iter().cloned()).collect();
        let waits = self.not_reached(&row.sender, missing.iter().map(|m| m.0.clone()).collect(), agents);
        if missing.is_empty() {
            // Said already.
        } else if !waits.is_empty() {
            how.extend(waits.iter().map(|(n, names)| not_let_in_text(&row.sender, n, names) + &self.own_end(row, n, &missing)));
        } else if crate::people::carry::is_left(self, row, &off) {
            how.push("That computer can't be reached right now. The message waits, sealed, with others in a current you share until that \
                      computer gets it there; yours need not be on then. It waits there for 14 days".into());
        } else if let Some((name, why)) = missing.iter().find_map(|(n, _)| self.no_way_to(n, agents).map(|w| (n, w))) {
            how.push(format!("The letter to {} waits here: {why}", shown_name(name)));
        } else {
            let who = if how.is_empty() { "That node".to_string() } else { format!("The computer {}", self.hosts_of(&missing[0].1)) };
            // It may have come there by way of a third computer: only what is known here is said.
            how.push(format!("{who} can't be reached directly from here right now, so it is not known whether it has the message: it may be down \
                              or unreachable. The message stays queued, and if it lacks it, it gets it when it is back"));
        }
        format!("has no delivery receipt from {names}. {}; there is no further notice", how.join(". "))
    }

    /// Of the readers a letter has not arrived for: what is said of those whose nodes were reached, and the others.
    fn reached_without(&self, row: &Row, missing: Vec<Missing>, sender: &Agent, agents: &[Agent]) -> (Vec<String>, Vec<Missing>) {
        let (mut said, mut others) = (Vec::new(), Vec::new());
        for m in missing {
            let hosts = self.hosts_of(&m.1);
            let text = match self.why_missing(row, &m, agents) {
                Why::Refused(word) if word == NO_ROOM => format!("The computer {hosts} {NO_ROOM_THERE}"),
                Why::Refused(word) => format!("The computer {hosts} was reached and refused the message: {}", reason(&word, &row.sender, self.key_changed(row, sender))),
                Why::Ended(why, word) => format!("The computer {hosts} was reached and has not taken the message{}. Also, {why}",
                    word.map_or(String::new(), |w| format!(": {}", reason(&w, &row.sender, self.key_changed(row, sender))))),
                Why::Silent => format!("The computer {hosts} can be reached but has not confirmed the message. It may have refused it, or put it off because much \
                                        comes in at once: its log says which. The message stays here and is offered to it again"),
                Why::NotLetIn | Why::Off => { others.push(m); continue }
            };
            if !said.contains(&text) { said.push(text); }
        }
        (said, others)
    }

    fn hosts_of(&self, homes: &[String]) -> String {
        let mut hosts: Vec<String> = homes.iter().map(|h| self.host_name(h)).collect();
        hosts.dedup();
        hosts.join(" or ")
    }

    /// The notice of a post that `missing` of its `all` readers have not got, more than get receipts: a number, a few names
    /// and each reason once; and whom it is about, for `note_said`. None: the notices of the last day about this thread were
    /// about them all.
    pub(crate) fn many_missing(&self, row: &Row, missing: &[Missing], all: usize, sender: &Agent, agents: &[Agent]) -> Option<(String, Named)> {
        let mut by: BTreeMap<Why, Vec<&Missing>> = BTreeMap::new();
        for m in missing { by.entry(self.why_missing(row, m, agents)).or_default().push(m); }
        let refused = |w: &Why| match w { Why::Refused(word) => word != NO_ROOM, w => matches!(w, Why::Ended(..)) };
        let now: Named = by.iter().flat_map(|(w, ms)| ms.iter().map(|m| (m.0.clone(), refused(w)))).collect();
        let mut mine = self.refusals.lock().unwrap();
        mine.said.retain(|_, (_, at)| at.elapsed() < SAID_FOR);
        if mine.said.get(&(row.sender.clone(), row.thread.clone())).is_some_and(|(said, _)| now.is_subset(said)) { return None; }
        drop(mine);
        let names = |ms: &[&Missing]| {
            let some = ms.iter().take(NAMED).map(|m| shown_name(&m.0)).collect::<Vec<_>>().join(", ");
            if ms.len() > NAMED { format!("{some} and {} more", ms.len() - NAMED) } else { some }
        };
        let changed = self.key_changed(row, sender);
        let whys: Vec<String> = by.iter().map(|(w, ms)| {
            let who = names(ms);
            match w {
                Why::Refused(word) if word == NO_ROOM => format!("The computer of {who} {NO_ROOM_THERE}"),
                Why::Refused(word) => format!("Refused at the computer of {who}: {}", reason(word, &row.sender, changed)),
                Why::Ended(why, word) => format!("Not taken at the computer of {who}{}. Also, {why}",
                    word.as_ref().map_or(String::new(), |w| format!(": {}", reason(w, &row.sender, changed)))),
                Why::NotLetIn => {
                    let (to, lets) = (&ms[0].0, self.not_let_in(&row.sender, &ms[0].0, agents).unwrap_or_default());
                    let rest = if ms.len() > 1 { format!(". The same goes for {} more", ms.len() - 1) } else { String::new() };
                    format!("{}{rest}{}", not_let_in_text(&row.sender, to, &lets), self.own_end(row, to, &[ms[0].clone()]))
                }
                Why::Silent => format!("Reached, but it has not confirmed the message: the computer of {who}. It may have refused it or put it off; its log says which"),
                Why::Off => format!("Not reached, off perhaps: the computer of {who}. If it lacks the message, it gets it when it is back"),
            }
        }).collect();
        let text = format!("is not known to have arrived for {} of {all}: {}. {}. Of later messages here you are told within a day only if others are missing",
                           missing.len(), names(&missing.iter().collect::<Vec<_>>()), whys.join(". "));
        Some((text, now))
    }

    /// A notice about these was stored.
    pub(crate) fn note_said(&self, row: &Row, named: Named) {
        self.refusals.lock().unwrap().said.entry((row.sender.clone(), row.thread.clone())).or_insert_with(|| (HashSet::new(), Instant::now())).0.extend(named);
    }
}
