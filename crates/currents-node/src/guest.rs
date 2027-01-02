//! Who a guest may write to. A guest is a node trusted for its own names only (`MemberList::scoped`), as an invite makes
//! it. The node that receives a guest's letter decides, whatever the guest's node believes. On this computer it opens for
//!
//! - the agents the guest was invited to: `share` in the trust file, and their own sessions (moss.tests for moss),
//! - an agent that has itself written to the guest, or added it to a current: writing back is a yes,
//! - in a private current, and in an open one that somebody other than a guest made and the guest is a member of, the
//!   members of today. A guest makes only agents of the two kinds above members (`current_state`). In a current that a
//!   guest made, whom another guest adds is a member, but no guest writes to it for that.
//!
//! A yes is for the guest of that day: whoever is invited later under the same name needs one of its own (`guest_since`).
//!
//! Whom a guest, or somebody only vouched for, may bring into a current is settled when its event comes here: whom it was
//! invited to is written down then (`mark_event`), and a yes counts if it is older than the event. So an add that was left
//! out never counts later, and nobody drops out when the guest leaves the trust file. The computers of one owner come to
//! the same members: each asks the same of the agents of all of them, not only of its own. What only the other can know,
//! a private letter to the guest or its own `share`, shows here once that agent posts in the (private) current.
//!
//! Every other agent here is taken out of the letter's audience, so it neither sees the letter nor is woken. A letter that
//! then has no reader left here is refused, and the guest's node is told that it was, but not who else is here.
//!
//! An agent that is only vouched for in one current (`Node::open_vouched`) is less than a guest: it was invited to nobody,
//! reaches that current's members alone, and brings none of the agents here into it but those that wrote to it.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use anyhow::{ensure, Result};
use currents_core::addr::{norm, same};
use currents_core::cert::entry_covers;
use currents_core::current::{self, creator_of, Event, Kind, Meta};
use currents_core::envelope::{Header, Mode, Opened};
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
/// The mark in `receipts_sent` of a membership event that a guest or somebody only vouched for wrote.
const BY_GUEST: &str = "by_guest";
/// The mark of a name in such an event that its writer was not invited to.
const UNINVITED: &str = "uninvited";
/// The same in an event from before there were marks: it counts for this node's own agents only.
const UNINVITED_HERE: &str = "uninvited_here";
/// The mark of a name in an event by somebody with whom it had ended its contact then: the event doesn't bring it in.
const ENDED: &str = "ended";
/// The mark of a name in an event that was written for an earlier holder of it than the guest that has it as the event comes.
const EARLIER: &str = "earlier";

/// The mark of an event by a guest that came here since its adds and topics count only where it is a member (`current::fold_with`).
const FROM_MEMBER: &str = "from_member";

/// The thread of the notice to those who made open currents that guests are in by their own word (`Node::tell_makers`).
pub(crate) const GUESTS_THREAD: &str = "guests";

/// What a guest's node may be told of agents (`Node::told_to`).
struct Told {
    /// The keys whose ML-KEM records it has use for.
    keys: HashSet<PublicKey>,
    /// Whom of this node's agents it knows by name, in small letters, with the key: a key alone gives no name away, as a guest's
    /// computer can certify any key for a name of its own.
    named: HashSet<(String, String)>,
}

/// What this node keeps in memory about its guests.
#[derive(Default)]
pub struct Guests {
    /// By an agent's sub, a guest's names and the row to begin after: the last row looked at, and the time of the first
    /// letter of that agent to the guest.
    written: HashMap<(String, String, i64), (i64, Option<String>)>,
    /// By a name and a computer that has it: `Store::name_since`, which stays as it is.
    since: HashMap<(String, PublicKey), (i64, i64)>,
    /// By a guest's node: its letters that were refused here.
    refused: HashMap<PublicKey, Vec<String>>,
    /// By a guest's node: the trust generation and the last row it was worked out at, and what the guest may be told.
    keys: HashMap<PublicKey, ((u64, i64), Arc<Told>)>,
    /// A departure from a private current and an event that is among its ancestors: that never changes.
    knew: HashSet<(String, String)>,
}

/// A readable event of a current: its id, date and writer, and what it says.
type Step = (String, String, String, Meta);

/// The posts of a thread by id: who wrote each, when, and what it names as its parents.
pub(crate) type Posts = HashMap<String, (String, String, Vec<String>)>;

/// Whether `e` is among the ancestors of one of the posts `of`: `None` if not, and one that is not here is among them.
pub(crate) fn descends(posts: &Posts, of: &[&str], e: &str) -> Option<bool> {
    let (mut seen, mut next, mut whole) = (HashSet::new(), of.to_vec(), true);
    while let Some(x) = next.pop() {
        if !seen.insert(x) { continue }
        let Some((_, _, parents)) = posts.get(x) else { whole = false; continue };
        if parents.iter().any(|p| p == e) { return Some(true) }
        next.extend(parents.iter().map(String::as_str));
    }
    whole.then_some(false)
}

/// Whom the event `m` by `by` takes out of a current that `creator` made: the creator removes others, anybody itself.
fn went(creator: &str, by: &str, m: &Meta) -> Option<Vec<String>> {
    let out: Vec<String> = match &m.event {
        Some(Event::Leave {}) => vec![norm(by)],
        Some(Event::Remove { members }) => members.iter().filter(|n| same(by, creator) || same(n, by)).map(|n| norm(n)).collect(),
        _ => return None,
    };
    Some(out)
}

/// Of what each removal in `more` says that it knew, only that stays which every other removal of the same writer says as well, if it can stand
/// after it. Those in `more` don't count here by themselves, so alone they make no add count that another removal didn't know. A creator's node names
/// all adds of those who go that it has, so of its own removals a later one knows what an earlier one did.
fn known_to_all(id: &str, metas: &[Step], more: &[crate::store::Step], known: &mut HashMap<String, BTreeSet<String>>) {
    let Some(creator) = creator_of(id) else { return };
    let by: HashMap<&str, (&str, String)> = metas.iter().map(|(e, ts, from, _)| (e.as_str(), (ts.as_str(), norm(from)))).collect();
    let removals: Vec<(&str, &str, Vec<String>, bool, BTreeSet<String>)> = metas.iter().filter(|(_, _, from, _)| same(from, creator))
        .filter_map(|(e, ts, from, m)| Some((e.as_str(), ts.as_str(), went(creator, from, m)?, !m.after().is_empty(), known.get(e)?.clone()))).collect();
    for r in more {
        let Some(knew) = known.get_mut(&r.0) else { continue };
        knew.retain(|add| by.get(add.as_str()).is_none_or(|(then, writer)| removals.iter()
            // One that names what it comes after can stand after an add with a later date.
            .filter(|(e, ts, out, names, _)| *e != r.0 && out.contains(writer) && (ts >= then || *names)).all(|(.., all)| all.contains(add))));
    }
}

/// The posts, each after its parents.
fn in_line(posts: &Posts) -> Vec<&str> {
    let (mut answers, mut open): (HashMap<&str, Vec<&str>>, HashMap<&str, usize>) = Default::default();
    for (id, (.., parents)) in posts {
        let here = parents.iter().filter(|p| posts.contains_key(*p));
        open.insert(id, here.clone().count());
        for p in here { answers.entry(p).or_default().push(id); }
    }
    let mut line: Vec<&str> = open.iter().filter(|(_, n)| **n == 0).map(|(id, _)| *id).collect();
    let mut i = 0;
    while i < line.len() {
        for id in answers.get(line[i]).into_iter().flatten() {
            let n = open.get_mut(id).unwrap();
            *n -= 1;
            if *n == 0 { line.push(id); }
        }
        i += 1;
    }
    line
}

/// How many events `known_of` takes in one pass: it keeps 512 bytes for each post then. Few in the tests, so that they take several.
const EVENTS: usize = if cfg!(test) { 128 } else { 4096 };

/// `asks`: removals and the events they are asked about, by their places in `metas`, in order; each event is by somebody who
/// went with that removal. Returns the pairs in which the event was known (`Node::known_then` has the rule), and whether it is
/// among the ancestors of the removal. The posts are gone through once for every 64 removals and EVENTS events, not once for each pair.
fn known_of(creator: &str, metas: &[Step], posts: &Posts, came: &HashMap<String, i64>, asks: &[(usize, Vec<usize>)]) -> Vec<(usize, usize, bool)> {
    let line = in_line(posts);
    let at: HashMap<&str, usize> = line.iter().enumerate().map(|(i, id)| (*id, i)).collect();
    let parents: Vec<Vec<usize>> = line.iter().map(|id| posts[*id].2.iter().filter_map(|p| at.get(p.as_str()).copied()).collect()).collect();
    // Whether all ancestors of a post are here.
    let mut whole: Vec<bool> = Vec::with_capacity(line.len());
    for (i, id) in line.iter().enumerate() { whole.push(parents[i].len() == posts[*id].2.len() && parents[i].iter().all(|p| whole[*p])); }

    // By name, when it went. The creator and those it took in who never went are `there`.
    let mut gone: HashMap<String, Vec<&str>> = HashMap::new();
    for (_, then, by, m) in metas { for n in went(creator, by, m).into_iter().flatten() { gone.entry(n).or_default().push(then); } }
    for times in gone.values_mut() { times.sort_unstable(); }
    let there: HashSet<String> = metas.iter().filter(|(_, _, by, _)| same(by, creator)).filter_map(|(.., m)| m.event.as_ref())
        .flat_map(|e| e.added()).map(|n| norm(n)).chain([norm(creator)]).filter(|n| !gone.contains_key(n)).collect();
    let by_them: Vec<bool> = line.iter().map(|id| there.contains(&norm(&posts[*id].0))).collect();

    // By departure, whom the creator vouched for with its next post.
    let asked: HashSet<&str> = asks.iter().map(|(d, _)| metas[*d].0.as_str()).collect();
    let mut vouched: HashMap<&str, HashSet<String>> = HashMap::new();
    for (v, _, by, m) in metas {
        let Some(Event::Vouch { members }) = m.event.as_ref().filter(|_| same(by, creator)) else { continue };
        for d in posts.get(v).iter().flat_map(|p| &p.2).filter(|d| asked.contains(d.as_str())) {
            vouched.entry(d).or_insert_with(|| members.iter().map(|v| norm(&v.name)).collect());
        }
    }
    // Whether those whom the add `m`, dated `ts`, brought in were in for the creator when it had written the removal `d`,
    // dated `then`. Not who had gone by then. `None`: there is no such vouch here.
    let vouched_after = |d: &str, then: &str, ts: &str, m: &Meta| {
        let Some(add @ Event::Add { .. }) = &m.event else { return None };
        let entries = vouched.get(d)?;
        let had_gone = |n: &str| gone.get(n).is_some_and(|t| t.get(t.partition_point(|at| *at < ts)).is_some_and(|at| *at <= then));
        Some(add.added().iter().map(|n| norm(n)).all(|n| entries.contains(&n) || had_gone(&n)))
    };

    let mut out = Vec::new();
    let dated: Vec<&str> = line.iter().map(|id| posts[*id].1.as_str()).collect();
    for part in asks.chunks(64) {
        let all: Vec<usize> = part.iter().flat_map(|(_, es)| es).copied().collect::<BTreeSet<_>>().into_iter().collect();
        let gone_at: HashMap<usize, usize> = part.iter().enumerate().filter_map(|(k, (d, _))| Some((*at.get(metas[*d].0.as_str())?, k))).collect();
        // Of each post, a bit for each of these departures that is among its ancestors.
        let mut after = vec![0u64; line.len()];
        for (i, before) in parents.iter().enumerate() {
            for p in before { after[i] |= after[*p] | gone_at.get(p).map_or(0, |k| 1 << k); }
        }
        // Whoever was removed decides how many events there are, so what is kept for each post has a limit.
        for events in all.chunks(EVENTS) {
            let bit: HashMap<usize, usize> = events.iter().enumerate().map(|(b, e)| (*e, b)).collect();
            let event_at: HashMap<usize, usize> = bit.iter().filter_map(|(e, b)| Some((*at.get(metas[*e].0.as_str())?, *b))).collect();
            // And one for each of these events.
            let words = events.len().div_ceil(64);
            #[cfg(test)]
            vouched_tests::WIDEST.fetch_max(words, std::sync::atomic::Ordering::Relaxed);
            let mut behind = vec![0u64; line.len() * words];
            for (i, all) in parents.iter().enumerate() {
                let (before, own) = behind.split_at_mut(i * words);
                for p in all {
                    for (w, of) in own[..words].iter_mut().zip(&before[p * words..]) { *w |= of; }
                    if let Some(b) = event_at.get(p) { own[b / 64] |= 1 << (b % 64); }
                }
            }
            let has = |bits: &[u64], b: usize| bits[b / 64] >> (b % 64) & 1 == 1;
            for (k, (d, es)) in part.iter().enumerate() {
                let (id, then, ..) = &metas[*d];
                let here = at.get(id.as_str()).copied();
                // What those who are there had answered or followed before the departure, and without knowing of it.
                let mut seen: Option<Vec<u64>> = None;
                let mut answered = |b| has(seen.get_or_insert_with(|| {
                    let mut all = vec![0; words];
                    for x in (0..line.len()).filter(|x| by_them[*x] && Some(*x) != here && after[*x] >> k & 1 == 0 && dated[*x] <= then.as_str()) {
                        for (w, of) in all.iter_mut().zip(&behind[x * words..]) { *w |= of; }
                    }
                    all
                }), b);
                let from = es.partition_point(|e| *e < events[0]);
                for e in es[from..].iter().take_while(|e| **e <= events[events.len() - 1]) {
                    let ((name, ts, _, m), b) = (&metas[*e], bit[e]);
                    let among = here.is_some_and(|i| has(&behind[i * words..], b));
                    let knew = among || !here.is_some_and(|i| whole[i]) && vouched_after(id, then, ts, m).unwrap_or_else(|| came[id] > came[name]);
                    if knew || answered(b) { out.push((*d, *e, among)); }
                }
            }
        }
    }
    out
}

#[cfg(test)]
impl Guests {
    pub(crate) fn since_forgotten(&mut self) { self.since.clear(); }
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

/// How many guests `by_own_word` names.
const NAMED: usize = 10;

/// What whoever made the currents of ALL is told of the guests in each.
fn by_own_word(all: &[(String, Vec<String>)]) -> String {
    let (mut left, mut lines) = (NAMED, String::new());
    for (current, names) in all {
        let some: Vec<String> = names.iter().take(left).map(|n| shown_name(n)).collect();
        if some.is_empty() { continue }
        left -= some.len();
        let current = shown_name(current);
        lines += &format!("{current}: {}. To take out: currents current remove {current} @{}\n", some.join(", "), some.join(" @"));
    }
    let more = all.iter().map(|(_, names)| names.len()).sum::<usize>() - (NAMED - left);
    if more > 0 { lines += &format!("And {more} more. Who is in a current: currents current info NAME\n"); }
    format!("Guests are in open currents of yours by their own word alone. They can read what is written there:\n{lines}Before this version \
        a guest could add itself or another one to an open current. Now somebody who is in it, or is on your side, has to. Whoever was in is still in \
        until you take them out; for those who may stay there is nothing to do. This is said once.")
}

impl Node {
    /// Once, at the first start with a version where a guest's own add counts for nothing: tells each agent here that made open
    /// currents of the guests that are in them by such an add from before.
    pub(crate) fn tell_makers(&self) -> Result<()> {
        if self.store.makers_told()? { return Ok(()) }
        let (list, agents) = (self.members.read().unwrap().clone(), self.agents());
        let currents = self.store.event_threads()?;
        let mut notices = Vec::new();
        for who in self.local_agents() {
            let mut all = Vec::new();
            for current in currents.iter().filter(|c| creator_of(c).is_some_and(|m| same(m, &who.name))) {
                let Some(s) = self.current_state(current)?.filter(|s| !s.private()) else { continue };
                let Some((asked, ..)) = self.fold_current(current, false, true, &[], &[])? else { continue };
                // A name that no agent known here has reads nothing.
                let names: Vec<String> = s.members.into_keys().filter(|m| !asked.is_member(m)
                    && members::named(&agents, m).next().is_some() && members::named(&agents, m).all(|a| !self.is_ours(a, &list))).collect();
                if !names.is_empty() { all.push((current.clone(), names)); }
            }
            if !all.is_empty() { notices.push((who, by_own_word(&all), all.into_iter().map(|(current, _)| current).collect::<Vec<_>>())); }
        }
        let notices: Vec<_> = notices.iter().map(|(who, text, about)| (&*who.name, &*who.key, &**text, about.iter().map(String::as_str).collect())).collect();
        self.store.tell_makers(&fmt_key(&self.me()), &notices)
    }

    /// Whether this node is a home of `a` (or only a pin names it): an agent it answers for.
    pub(crate) fn is_here(&self, a: &Agent) -> bool {
        a.homes.is_empty() || a.homes.contains(&self.me())
    }

    /// Whether a computer trusted in full, this one or another, is a home of `a`.
    fn is_ours(&self, a: &Agent, list: &MemberList) -> bool {
        let me = self.me();
        a.homes.is_empty() || a.homes.iter().any(|h| *h == me || (list.is_node(h) && !list.is_scoped(h)))
    }

    /// Whether an agent of that name is at home on a computer trusted in full, and not there by a contact alone.
    pub(crate) fn is_one_of_ours(&self, name: &str) -> Result<bool> {
        let list = self.members.read().unwrap().clone();
        for a in members::named(&self.agents(), name).filter(|a| self.is_ours(a, &list)) {
            let mut contact = false;
            for h in &a.homes { contact = contact || crate::people::known_by_contact(self, &fmt_key(h), name)?; }
            if !contact { return Ok(true) }
        }
        Ok(false)
    }

    /// `node`: the computer that `guest` writes from.
    pub(crate) fn may_write_to(&self, guest: &Scope, node: &PublicKey, a: &Agent) -> Result<bool> {
        if invited(guest, &a.name) {
            return Ok(true);
        }
        self.has_written_to(guest, node, a, false)
    }

    /// Whether `a` wrote to the guest or added it to a current. `out`: with something that has gone out, not with a letter that
    /// still waits here (`held`).
    fn has_written_to(&self, guest: &Scope, node: &PublicKey, a: &Agent, out: bool) -> Result<bool> {
        let list = self.members.read().unwrap().clone();
        let since = self.guest_since(&guest.names, node, &list, &[])?;
        Ok(self.first_yes(&guest.names, a, since, &list)?.is_some()
            && (!out || !self.store.any_held_of(&a.sub)? || self.store.wrote_to(&a.sub, &guest.names, since, true, self.trusted_writer(&list))?.1.is_some()))
    }

    /// When `a` first wrote to one of `names`, or added one to a current, in a row after `since`.
    fn first_yes(&self, names: &[String], a: &Agent, since: i64, list: &MemberList) -> Result<Option<String>> {
        let key = (a.sub.clone(), names.join(","), since);
        let (after, first) = self.guests.lock().unwrap().written.get(&key).cloned().unwrap_or((since, None));
        let (last, new) = self.store.wrote_to(&a.sub, names, after, false, self.trusted_writer(list))?;
        let first = first.into_iter().chain(new).min();
        self.guests.lock().unwrap().written.insert(key, (last, first.clone()));
        Ok(first)
    }

    fn trusted_writer<'a>(&self, list: &'a MemberList) -> impl Fn(&str) -> bool + 'a {
        let me = self.me();
        move |node| parse_key(node).is_ok_and(|k| k == me || (list.is_node(&k) && !list.is_scoped(&k)))
    }

    /// The last row here when the computer `node` got `names`: 0, unless another had one of them before that is neither in
    /// the trust file nor one of `homes`, the agent's others.
    pub(crate) fn guest_since(&self, names: &[String], node: &PublicKey, list: &MemberList, homes: &[PublicKey]) -> Result<i64> {
        Ok(self.guest_since_at(names, node, list, homes)?.0)
    }

    /// The same, and when that was, in milliseconds; 0 where that is not known.
    pub(crate) fn guest_since_at(&self, names: &[String], node: &PublicKey, list: &MemberList, homes: &[PublicKey]) -> Result<(i64, i64)> {
        let mut since = (0, 0);
        for name in names {
            let key = (norm(name), *node);
            let known = self.guests.lock().unwrap().since.get(&key).copied();
            if let Some(at) = known { since = since.max(at); continue }
            let along = |had: &str| parse_key(had).is_ok_and(|k| list.is_node(&k) || homes.contains(&k));
            let at = self.store.name_since(&key.0, &fmt_key(node), along)?;
            self.guests.lock().unwrap().since.insert(key, at);
            since = since.max(at);
        }
        Ok(since)
    }

    /// Writes down since when each guest has its names, before the trust file changes again.
    pub(crate) fn note_guests(&self) {
        let list = self.members.read().unwrap().clone();
        for s in &list.scoped {
            let noted = parse_key(&s.key).map(|k| list.scope(&k).map(|g| self.guest_since(&g.names, &k, &list, &[])));
            if let Ok(Some(Err(e))) = noted { tracing::warn!("since when a guest has its name was not written down: {e:#}"); }
        }
    }

    /// Refuses a post or an event in a DM by anybody but its two agents, whichever computer brings it.
    pub(crate) fn only_the_two(&self, o: &Opened) -> Result<()> {
        let Some((a, b)) = current::dm_pair(&o.header.thread) else { return Ok(()) };
        let from = &o.header.from;
        let posted = Meta::parse(&o.body.meta).is_ok_and(|m| m.current.as_ref() == Some(&o.header.thread));
        ensure!(!posted || same(&a, from) || same(&b, from), "{from} is not one of the two in {}", o.header.thread);
        Ok(())
    }

    /// Keeps a letter that a guest's node wrote to the readers here it may write to. Refused if none is left.
    pub(crate) fn keep_to_invited(&self, env: &Envelope, o: &mut Opened, members: &MemberList, granted: &mut Vec<String>) -> Result<()> {
        let writer = parse_key(&env.node)?;
        let (key, scope) = (fmt_key(&writer), members.scope(&writer));
        let scoped = scope.is_some();
        // Of a computer trusted in full, a name that only a contact added brings in no more than a guest would.
        if !scoped && !crate::people::known_by_contact(self, &key, &o.header.from)? { return Ok(()); }
        let mut guest = scope.unwrap_or(Scope { names: vec![], share: vec![] });
        crate::people::narrow(self, &key, &o.header.from, &mut guest)?;
        let meta = Meta::parse(&o.body.meta).unwrap_or_default();
        if !self.change_fits(&writer, &o.body.meta, &meta, members)? { return Err(self.full()); }
        if scoped { self.keep_to(&guest, false, env, o, &meta, granted)?; }
        self.mark_event(&env.id, meta.event.as_ref(), &guest, UNINVITED, |_| Ok(false))
    }

    /// The same for a post by an agent that only the vouch of the current's creator lets in: it reaches the current's
    /// members. It is a guest of the creator, so it may bring in the creator's sessions and who wrote to it.
    pub(crate) fn keep_to_current(&self, env: &Envelope, o: &mut Opened, meta: &Meta, granted: &mut Vec<String>) -> Result<()> {
        if !self.change_fits(&parse_key(&env.node)?, &o.body.meta, meta, &self.members.read().unwrap().clone())? { return Err(self.full()); }
        // A reaction comes with the vouch of the current that its letter was posted in.
        let current = self.current_of(o, meta)?.unwrap_or_else(|| o.header.thread.clone());
        let of_creator = Scope { names: vec![], share: creator_of(&current).map(norm).into_iter().collect() };
        let stranger = Scope { names: vec![o.header.from.clone()], share: vec![] };
        let list = self.members.read().unwrap().clone();
        let homes: Vec<PublicKey> = self.current_vouched(&current, &list)?.into_iter()
            .filter(|a| same(&a.name, &o.header.from)).flat_map(|a| a.homes).collect();
        self.guest_since(&stranger.names, &parse_key(&env.node)?, &list, &homes)?;
        self.keep_to(&stranger, true, env, o, meta, granted)?;
        self.mark_event(&env.id, meta.event.as_ref(), &of_creator, UNINVITED, |_| Ok(false))
    }

    fn keep_to(&self, guest: &Scope, vouched: bool, env: &Envelope, o: &mut Opened, meta: &Meta, granted: &mut Vec<String>) -> Result<()> {
        let writer = parse_key(&env.node)?;
        // Shown to nobody (`HIDDEN_KINDS`), and a receipt counts only from a reader of the letter it is for.
        // A reaction is shown beside its letter, so it reaches those whom a post there, or a letter, would.
        let reaction = crate::reactions::is_one(meta);
        if (meta.receipt.is_some() && !reaction) || meta.ui_consent.is_some() {
            return Ok(());
        }
        let current = self.current_of(o, meta)?;
        let current = current.as_deref();
        let (state, by_guest) = match current.map(|c| self.state_for_guests(c)).transpose()?.flatten() {
            Some((s, by_guest)) => (Some(s), by_guest),
            None => (None, false),
        };
        let as_member = if reaction { state.as_ref().is_some_and(|s| s.is_member(&o.header.from)) }
                        else { self.posts_as_member(current, state.as_ref(), meta, o, &env.id)? };
        // Who only reads along in an open current is no member of it, and gets nothing from guests.
        let talk = state.as_ref().filter(|s| match s.kind {
            Kind::Private => as_member,
            Kind::Open if vouched => true, // the vouch is for this current
            Kind::Open => s.is_member(&o.header.from) && s.creator.is_some() && !by_guest,
            Kind::Dm => false,
        });
        let audience: HashSet<&str> = o.header.audience.iter().map(|k| k.trim_end_matches('=')).collect();
        let (mut out, mut reached) = (HashSet::new(), false);
        for a in self.reader_agents(&self.agents()).iter().filter(|a| self.is_here(a)) {
            let key = fmt_key(&a.key);
            if !audience.contains(key.as_str()) {
                continue;
            }
            let member = talk.is_some_and(|s| s.is_member(&a.name));
            if member || self.may_write_to(guest, &writer, a)? { reached = true } else { out.insert(key); }
        }
        if out.is_empty() {
            return Ok(());
        }
        granted.retain(|k| !out.contains(k));
        if reaction {
            o.header.audience.retain(|k| !out.contains(k.trim_end_matches('=')));
            return Ok(()); // seen by nobody, perhaps; that is no letter to tell its writer of
        }
        // Its members are not known here yet: refused as a whole, and offered again once a membership event has come.
        ensure!(state.as_ref().is_some_and(|s| s.created) || matches!(meta.event, Some(Event::Create { .. }))
                || !current.is_some_and(|c| creator_of(c).is_some()), "a guest's post in a current that is not known here yet");
        if !reached && !self.lets_in(o, granted) {
            ensure!(!vouched, NOT_INVITED);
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

    /// Whether the post `o` in the private current or DM `current` is one by a member. Refused, whomever it is for, if it is by
    /// somebody else, or if the current is not known here yet: it is offered again once an event of membership has come. What was
    /// written before its writer left or was removed may come late, if that event knew of it. A creator who left still says who is in.
    pub(crate) fn posts_as_member(&self, current: Option<&str>, state: Option<&current::State>, meta: &Meta, o: &Opened, post: &str) -> Result<bool> {
        let from = &o.header.from;
        let Some(s) = state.filter(|s| s.created) else {
            let creator = current.and_then(creator_of);
            let makes_it = matches!(meta.event, Some(Event::Create { .. })) && creator.is_some_and(|c| same(c, from));
            ensure!(o.header.mode != Mode::Private || creator.is_none() || makes_it, "a post in a current that is not known here yet");
            return Ok(false);
        };
        if !s.private() { return Ok(false) }
        let creator = s.creator.as_deref().unwrap_or("");
        if s.is_member(from) || (meta.event.is_some() && same(creator, from) && s.former.contains(&norm(from))) { return Ok(true) }
        let gone: Vec<String> = self.store.event_steps(&s.id)?.iter().cloned()
            .filter(|(_, _, by, raw, ..)| Meta::parse(raw).ok().and_then(|m| went(creator, by, &m)).is_some_and(|out| out.contains(&norm(from))))
            .map(|r| r.0).collect();
        let posts = if gone.is_empty() { Posts::new() } else { self.store.posts_in(&s.id)? };
        ensure!(descends(&posts, &gone.iter().map(String::as_str).collect::<Vec<_>>(), post) == Some(true), "{from} is not a member of {} now", s.id);
        Ok(true)
    }

    /// Whether a post that has just opened here is a late one (`posts_as_member`): one before it may have been refused, as this was
    /// missing.
    pub(crate) fn came_late(&self, env: &Envelope, h: &Header, meta: &Meta) -> Result<bool> {
        let Some(current) = meta.current.as_deref().filter(|c| *c == h.thread && h.mode == Mode::Private) else { return Ok(false) };
        if !self.members.read().unwrap().is_scoped(&parse_key(&env.node)?) && !crate::people::known_by_contact(self, &env.node, &h.from)? { return Ok(false) }
        Ok(self.current_state(current)?.is_some_and(|s| s.created && s.private() && !s.is_member(&h.from)))
    }

    /// Writes down which names in an event by somebody have `ended` their contact with that one.
    pub(crate) fn mark_ended(&self, id: &str, event: &Event, ended: impl Fn(&str) -> bool) -> Result<()> {
        for n in event.added().iter().filter(|n| ended(n)) { self.store.claim_receipt(id, n, ENDED)?; }
        Ok(())
    }

    /// Writes down which names in an event that comes here now are not for the guest that has the name by now. Rows are counted in
    /// the order they came, and one from another computer of ours may come late. A private event is for the guest whose computer it
    /// is sealed to. An open one goes to all of ours, and is for the guest if it was written since the guest has the name.
    pub(crate) fn mark_earlier(&self, env: &Envelope, o: &Opened, list: &MemberList) -> Result<()> {
        if list.scoped.is_empty() { return Ok(()) }
        let Some(event) = Meta::parse(&o.body.meta).ok().and_then(|m| m.event) else { return Ok(()) };
        for n in event.added() {
            let (mut later, mut meant) = (false, false);
            for s in &list.scoped {
                let key = parse_key(&s.key)?;
                let Some(scope) = list.scope(&key).filter(|g| g.names.iter().any(|e| entry_covers(e, n))) else { continue };
                let (row, at) = self.guest_since_at(&scope.names, &key, list, &[])?;
                if row == 0 { meant = true; break }
                later = true;
                meant |= if o.header.mode == Mode::Private { o.header.audience.iter().any(|k| parse_key(k).is_ok_and(|k| k == key)) } else {
                    // From before the time was written down: that of the row.
                    env.ts_ms() >= if at > 0 { at } else { self.store.received_at(row)? }
                };
            }
            if later && !meant { self.store.claim_receipt(&env.id, n, EARLIER)?; }
        }
        Ok(())
    }

    /// The guest that `from`, the writer of a membership event, is. `marked`: a guest or somebody only vouched for wrote
    /// the event (`BY_GUEST`), whoever is in the trust file now.
    fn event_guest(&self, from: &str, marked: bool, list: &MemberList, agents: &[Agent]) -> Option<Scope> {
        let guest = list.scoped.iter().filter_map(|s| list.scope(&parse_key(&s.key).ok()?))
            .find(|s| s.names.iter().any(|e| entry_covers(e, from)));
        if guest.is_none() && !marked {
            return None;
        }
        // The same name also at home on a node trusted in full: no guest.
        if members::named(agents, from).any(|a| self.is_ours(a, list)) {
            return None;
        }
        Some(guest.unwrap_or_else(|| Scope { names: vec![from.into()], share: vec![] }))
    }

    /// Writes down of a membership event by a guest which of its names the guest was not invited to, but for those that are
    /// `settled` otherwise. Once: later changes of the trust file change nothing in it.
    fn mark_event(&self, id: &str, event: Option<&Event>, guest: &Scope, kind: &str, settled: impl Fn(&str) -> Result<bool>) -> Result<()> {
        let Some(event @ (Event::Create { .. } | Event::Add { .. } | Event::Topic { .. })) = event else { return Ok(()) };
        if self.store.receipt_sent(id, "", BY_GUEST)? {
            return Ok(());
        }
        for n in event.added().iter().filter(|n| !invited(guest, n)) {
            if !settled(n)? { self.store.claim_receipt(id, n, kind)?; }
        }
        if kind == UNINVITED { self.store.claim_receipt(id, "", FROM_MEMBER)?; }
        self.store.claim_receipt(id, "", BY_GUEST)?;
        Ok(())
    }

    /// What `states` and `places` go by: the agents that this node knows, the store, and the trust file, with which both
    /// begin anew when it is another.
    pub(crate) fn states_at(&self) -> (u64, u64) {
        let at = (*self.trust.borrow(), self.store.now().0);
        let (list, mut then) = (self.members.read().unwrap(), self.states_by.lock().unwrap());
        if *then != *list {
            *then = list.clone();
            *self.states.lock().unwrap() = Default::default();
            *self.places.lock().unwrap() = Default::default();
        }
        at
    }

    /// What this node knows of a current: guests brought in none of our agents that they may not bring in.
    pub fn current_state(&self, id: &str) -> Result<Option<current::State>> {
        Ok(self.state_and_adds(id)?.map(|(state, _)| state))
    }

    /// The same with the adds that made it so, of the same fold: whoever goes by who added somebody goes by the members, too.
    pub(crate) fn state_and_adds(&self, id: &str) -> Result<Option<(current::State, Arc<current::FoldAdds>)>> {
        let at = self.states_at();
        crate::store::Kept::get(&self.states, crate::store::KEPT, at, id, || Ok(self.fold_current(id, false, false, &[], &[])?.map(|(state, adds, ..)| (state, Arc::new(adds)))))
    }

    /// The same, and as it was at each of the times `then`.
    pub(crate) fn current_states(&self, id: &str, then: &[&str]) -> Result<Option<(current::State, Vec<Arc<current::State>>)>> {
        Ok(self.fold_current(id, false, false, then, &[])?.map(|(state, _, _, then)| (state, then)))
    }

    /// The same as if the events `more`, which are not among those here, were there and counted.
    pub(crate) fn current_states_with(&self, id: &str, then: &[&str], more: &[crate::store::Step]) -> Result<Option<(current::State, Vec<Arc<current::State>>)>> {
        Ok(self.fold_current(id, false, false, then, more)?.map(|(state, _, _, then)| (state, then)))
    }

    /// `current_state` as it counts for a guest's post, and whether a guest made the current. In such a one it is without
    /// the agents here that only another guest added.
    fn state_for_guests(&self, id: &str) -> Result<Option<(current::State, bool)>> {
        Ok(self.fold_current(id, true, false, &[], &[])?.map(|(state, _, by_guest, _)| (state, by_guest)))
    }

    /// AS_NEW: what guests added before there was the rule for it is asked what new adds are. MORE: events that count besides those here.
    #[allow(clippy::type_complexity)]
    fn fold_current(&self, id: &str, for_guests: bool, as_new: bool, then: &[&str], more: &[crate::store::Step]) -> Result<Option<(current::State, current::FoldAdds, bool, Vec<Arc<current::State>>)>> {
        if current::dm_pair(id).is_some() {
            let state = current::fold(id, &mut []);
            return Ok(Some((state.clone(), Default::default(), false, vec![Arc::new(state); then.len()])));
        }
        let list = self.members.read().unwrap().clone();
        let (mut rows, later) = self.counted_events(id, &list)?;
        if rows.is_empty() {
            return Ok(None);
        }
        for m in more { if !rows.iter().any(|r| r.0 == m.0) { rows.push(m.clone()); } }
        let (mut nodes, mut came) = (HashMap::new(), HashMap::new());
        let mut metas: Vec<(String, String, String, Meta)> = Vec::new();
        let mut received = HashMap::new();
        for (e, ts, from, raw, node, at, row) in rows {
            let Ok(m) = Meta::stored(&raw) else { continue };
            nodes.insert(e.clone(), node);
            received.insert(e.clone(), at);
            came.insert(e.clone(), row);
            metas.push((e, ts, from, m));
        }
        let mut known = self.known_then(id, &metas, &came)?;
        if !more.is_empty() { known_to_all(id, &metas, more, &mut known); }
        let mut marks = self.store.event_marks(id, &[BY_GUEST, UNINVITED, UNINVITED_HERE])?;
        let creator = creator_of(id);
        let mut by_guest = false;
        let ended = self.store.event_marks(id, &[ENDED])?;
        if !ended.is_empty() {
            for (e, _, _, m) in &mut metas {
                let Some(Event::Create { members: names, .. } | Event::Add { members: names }) = &mut m.event else { continue };
                names.retain(|n| !ended.contains_key(&(e.clone(), norm(n))));
            }
        }
        // The guests that wrote an event here.
        let mut guests: HashMap<String, Scope> = HashMap::new();
        let (contacts, contacts_since) = crate::people::contacts_since(self)?;
        if !list.scoped.is_empty() || !marks.is_empty() || !contacts.is_empty() {
            let agents = self.agents();
            let is_marked = |marks: &HashMap<(String, String), String>, e: &str| marks.contains_key(&(e.to_string(), String::new()));
            let mut new = false;
            for (e, _, from, m) in &metas {
                if !matches!(m.event, Some(Event::Create { .. } | Event::Add { .. } | Event::Topic { .. })) { continue }
                let marked = is_marked(&marks, e);
                // Whom two agents agreed on is a guest of the one here, also where its computer is trusted in full.
                let narrowed = contacts.contains(&nodes[e]) && received[e] >= contacts_since.max(crate::people::open_until(self, &nodes[e], from)?);
                let guest = if narrowed && crate::people::known_by_contact(self, &nodes[e], from)? { Some(Scope { names: vec![], share: vec![] }) }
                    else { self.event_guest(from, marked, &list, &agents) };
                let Some(mut guest) = guest else { continue };
                if narrowed { crate::people::narrow(self, &nodes[e], from, &mut guest)?; }
                if !marked {
                    let node = parse_key(&nodes[e])?;
                    // From before the update: whoever has written to the guest by now stays in.
                    self.mark_event(e, m.event.as_ref(), &guest, UNINVITED_HERE, |n| {
                        for a in members::named(&agents, n).filter(|a| self.is_here(a)) {
                            if self.may_write_to(&guest, &node, a)? { return Ok(true); }
                        }
                        Ok(false)
                    })?;
                    new = true;
                }
                by_guest |= matches!(m.event, Some(Event::Create { .. })) && creator.is_some_and(|c| same(c, from));
                guests.insert(e.clone(), guest);
            }
            if new { marks = self.store.event_marks(id, &[BY_GUEST, UNINVITED, UNINVITED_HERE])?; }
            let private = metas.iter().any(|(_, _, from, m)| matches!(m.event, Some(Event::Create { private: true, .. }))
                && creator.is_some_and(|c| same(c, from)));
            for (e, ts, from, m) in &mut metas {
                let (Some(guest), Some(Event::Create { members: names, .. } | Event::Add { members: names })) = (guests.get(e), &mut m.event)
                    else { continue };
                // In a guest's current, whom another guest brought in counts for no guest's post.
                let nobody = for_guests && by_guest && !creator.is_some_and(|c| same(c, from));
                // A yes to an earlier holder of the name is none to this one, and the earlier one's events keep theirs.
                let since = guest.names.iter().map(|n| self.store.name_kept_since(&norm(n), &nodes[&*e])).collect::<Result<Vec<_>>>()?
                    .into_iter().max().unwrap_or(0);
                let mut kept = Vec::new();
                for n in names.drain(..) {
                    let mark = marks.get(&(e.clone(), norm(&n))).map(String::as_str);
                    let mut may = true;
                    for a in members::named(&agents, &n) {
                        may = may && !(nobody && self.is_here(a));
                        let asked = match mark {
                            Some(UNINVITED) => self.is_ours(a, &list),
                            Some(_) => self.is_here(a),
                            None => false,
                        };
                        may = may && (!asked || self.first_yes(&guest.names, a, since, &list)?.is_some_and(|yes| yes <= *ts)
                            || (private && self.store.took_part(id, &a.sub, self.trusted_writer(&list))?));
                    }
                    if may { kept.push(n); }
                }
                *names = kept;
            }
        }
        let after: Vec<_> = metas.iter().map(|(.., m)| m.after()).collect();
        let mut events: Vec<current::Folded> = metas.iter().zip(&after)
            .filter_map(|((id, ts, from, m), after)| m.event.as_ref()
                .map(|event| current::Folded { id, ts, from, event, known: known.get(id), after })).collect();
        let older: HashSet<&str> = metas.iter().filter(|(.., m)| m.known_adds().is_none()).map(|(id, ..)| id.as_str()).collect();
        let found = |id: &str| older.contains(id);
        // Anybody of ours may add to an open current or set its topic. A guest does so only where it is a member, so by itself it
        // gets into none. What it did before there was this rule counts as it did.
        let asked = self.store.event_marks(id, &[FROM_MEMBER])?;
        let inside = |e: &str| guests.contains_key(e) && (as_new || asked.contains_key(&(e.to_string(), String::new())));
        let (mut state, mut adds) = current::fold_adds(id, &mut events, None, &found, &inside);
        for name in &later {
            state.members.remove(name);
            adds.effective.remove(name);
            adds.stay.remove(name);
        }
        // Between two events it is the same.
        let mut folded: HashMap<usize, Arc<current::State>> = HashMap::new();
        let then = then.iter().map(|t| folded.entry(events.iter().filter(|e| e.ts <= *t).count()).or_insert_with(|| {
            let mut s = current::fold_with(id, &mut events, Some(*t), &found, &inside);
            for name in &later { s.members.remove(name); }
            Arc::new(s)
        }).clone()).collect();
        Ok(Some((state, adds, by_guest, then)))
    }

    /// By each removal of a current's creator: the adds and topics by those who went that the creator's node
    /// knew of. It says so itself (`KNOWN_ADDS`, `KNOWN_TOPICS`), and v0.5.9 of the adds alone: then all topics count, as there.
    /// If a still older node wrote it, and the current is private,
    /// - what is among its ancestors was known, and
    /// - what somebody whom the creator took in, and who is still there, had answered or followed before that counts too.
    /// - Some ancestors can be read by others only, as the keys that a new member gets. Then those whom the creator vouched
    ///   for right after its removal were in, and else what came here before the event was known.
    fn known_then(&self, id: &str, metas: &[Step], came: &HashMap<String, i64>) -> Result<HashMap<String, BTreeSet<String>>> {
        let mut all = HashMap::new();
        let Some(creator) = creator_of(id) else { return Ok(all) };
        let private = metas.iter().any(|(_, _, from, m)| same(from, creator) && matches!(m.event, Some(Event::Create { private: true, .. })));
        let mut by_writer: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, (_, _, from, m)) in metas.iter().enumerate() {
            if matches!(m.event, Some(Event::Add { .. } | Event::Topic { .. })) { by_writer.entry(norm(from)).or_default().push(i); }
        }
        let mut asks: Vec<(usize, Vec<usize>)> = Vec::new();
        for (i, (d, then, by, m)) in metas.iter().enumerate() {
            let Some(out) = went(creator, by, m).filter(|_| same(by, creator)) else { continue };
            let said = m.known_adds();
            if said.is_none() && !private { continue }
            let (known, guests) = (all.entry(d.clone()).or_insert_with(BTreeSet::new), self.guests.lock().unwrap());
            if let Some(said) = said {
                *known = said;
                let topics = || out.iter().filter_map(|n| by_writer.get(n)).flatten().filter(|e| matches!(metas[**e].3.event, Some(Event::Topic { .. })));
                known.extend(m.known_topics().unwrap_or_else(|| topics().map(|e| metas[*e].0.clone()).collect()));
                continue;
            }
            let mut ask = Vec::new();
            for e in out.iter().collect::<BTreeSet<_>>().into_iter().filter_map(|n| by_writer.get(n)).flatten().filter(|e| metas[**e].1 <= *then) {
                let key = (d.clone(), metas[*e].0.clone());
                if guests.knew.contains(&key) { known.insert(key.1); } else { ask.push(*e); }
            }
            ask.sort_unstable();
            if !ask.is_empty() { asks.push((i, ask)); }
        }
        if asks.is_empty() { return Ok(all) }
        for (d, e, among) in known_of(creator, metas, &self.store.posts_in(id)?, came, &asks) {
            let key = (metas[d].0.clone(), metas[e].0.clone());
            all.get_mut(&key.0).unwrap().insert(key.1.clone());
            if among { self.guests.lock().unwrap().knew.insert(key); }
        }
        Ok(all)
    }

    /// The membership events of a current that count. A guest who got the name of an earlier one is not that one: its
    /// events count, and it is a member, only in currents it made itself or that somebody has added it to since. Also
    /// the names that such guests have and that are no members for that reason.
    #[allow(clippy::type_complexity)]
    pub(crate) fn counted_events(&self, id: &str, list: &MemberList) -> Result<(Vec<crate::store::Step>, Vec<String>)> {
        let mut rows = self.store.event_steps(id)?.to_vec();
        let mut guests: Vec<(Scope, &str, i64)> = Vec::new();
        for s in &list.scoped {
            let key = parse_key(&s.key)?;
            let Some(scope) = list.scope(&key) else { continue };
            let since = self.guest_since(&scope.names, &key, list, &[])?;
            guests.push((scope, &s.key, since));
        }
        if guests.iter().all(|(_, _, since)| *since == 0) {
            return Ok((rows, vec![]));
        }
        rows.sort_by_key(|r| r.6);
        let earlier = self.store.event_marks(id, &[EARLIER])?;
        let ours = self.trusted_writer(list);
        let creator = creator_of(id).map(norm);
        // The computer that the current was made at, and by name the last row in which somebody was added.
        let (mut maker, mut added): (Option<String>, HashMap<String, i64>) = (None, HashMap::new());
        let mut kept = Vec::new();
        for r in rows {
            let from = norm(&r.2);
            let event = Meta::stored(&r.3).ok().and_then(|m| m.event);
            let by_creator = creator.as_ref() == Some(&from);
            if maker.is_none() && by_creator && matches!(event, Some(Event::Create { .. })) { maker = Some(r.4.clone()); }
            let since = guests.iter().find(|(_, node, _)| *node == r.4).map_or(0, |(_, _, since)| *since);
            let its_own = by_creator && maker.as_ref() == Some(&r.4);
            if since > 0 && !its_own && added.get(&from).is_none_or(|at| *at <= since) { continue }
            if by_creator || ours(&r.4) {
                for n in event.iter().flat_map(|e| e.added()).map(|n| norm(n)) {
                    if !earlier.contains_key(&(r.0.clone(), n.clone())) { added.insert(n, r.6); }
                }
            }
            if its_own { added.insert(from, r.6); }
            kept.push(r);
        }
        let names: HashSet<String> = kept.iter().filter_map(|r| Meta::stored(&r.3).ok()?.event)
            .flat_map(|e| e.added().iter().map(|n| norm(n)).collect::<Vec<_>>()).chain(creator).collect();
        let later = names.into_iter().filter(|n| {
            let mut holders = guests.iter().filter(|(g, ..)| g.names.iter().any(|e| entry_covers(e, n))).peekable();
            holders.peek().is_some() && holders.all(|(_, _, since)| *since > 0 && added.get(n).is_none_or(|at| at <= since))
        }).collect();
        Ok((kept, later))
    }

    /// Whom somebody at a computer of ours made a member of a current, or vouched for there.
    fn named_by_ours(&self, id: &str, list: &MemberList) -> Result<HashSet<String>> {
        let ours = self.trusted_writer(list);
        Ok(self.counted_events(id, list)?.0.iter().filter(|r| ours(&r.4)).filter_map(|r| Meta::stored(&r.3).ok()?.event).flat_map(|e| match e {
            Event::Vouch { members } => members.iter().map(|v| norm(&v.name)).collect::<Vec<_>>(),
            e => e.added().iter().map(|n| norm(n)).collect(),
        }).collect())
    }

    /// The keys whose ML-KEM records the guest's node `peer` has use for, with those of their home nodes: this node's,
    /// its own agents', those of the agents it may know or write to, and of everybody in a current with one of its agents: another
    /// guest's once it has taken part there, or somebody of ours has brought it in.
    pub(crate) fn keys_for(&self, peer: &PublicKey, guest: &Scope) -> Result<HashSet<PublicKey>> {
        Ok(self.told_to(peer, guest)?.keys.clone())
    }

    /// Whom of this node's agents the guest's node `peer` knows by name beside those of its scope, with their keys: who wrote to it or
    /// added it to a current, and who of ours is in a current with it. Not whom it may write to by its invite alone: the other
    /// sessions of the agent that invited it.
    pub(crate) fn named_for(&self, peer: &PublicKey, guest: &Scope) -> Result<HashSet<(String, String)>> {
        Ok(self.told_to(peer, guest)?.named.clone())
    }

    /// A letter that waited here has gone out: whom it is for may know its writer now. It is no new row, so `told_to` doesn't see it.
    pub(crate) fn forget_told(&self) {
        self.guests.lock().unwrap().keys.clear();
    }

    fn told_to(&self, peer: &PublicKey, guest: &Scope) -> Result<Arc<Told>> {
        let at = (*self.trust.borrow(), self.store.last_done()?);
        if let Some((_, told)) = self.guests.lock().unwrap().keys.get(peer).filter(|(then, _)| *then == at) {
            return Ok(told.clone());
        }
        let list = self.members.read().unwrap().clone();
        let agents = self.agents();
        let (mut keys, mut named) = (HashSet::from([self.me(), *peer]), HashSet::new());
        let by_name = |a: &Agent| (norm(&a.name), fmt_key(&a.key));
        let mut add = |a: &Agent| keys.extend(a.homes.iter().copied().chain([a.key]));
        for a in &agents {
            if a.homes.contains(peer) || guest.may_know(&a.name) || (self.is_here(a) && self.may_write_to(guest, peer, a)?) { add(a); }
            if self.is_here(a) && self.has_written_to(guest, peer, a, true)? { named.insert(by_name(a)); }
        }
        for current in self.store.event_threads()? {
            let Some(s) = self.current_state(&current)? else { continue };
            if !s.members.keys().any(|m| guest.names.iter().any(|e| entry_covers(e, m))) { continue }
            let vouched = self.current_vouched(&current, &list)?;
            let (ours, others): (Vec<_>, Vec<_>) = agents.iter().filter(|a| s.is_member(&a.name)).partition(|a| self.is_ours(a, &list));
            named.extend(ours.iter().filter(|a| self.is_here(a)).map(|a| by_name(a)));
            for a in ours.into_iter().chain(vouched.iter().filter(|a| s.is_member(&a.name))) { add(a); }
            // Another guest that only a guest named there: whether there is one of that name is not said by its keys.
            let named = if others.is_empty() { HashSet::new() } else { self.named_by_ours(&current, &list)? };
            for a in others {
                if named.contains(&norm(&a.name)) || self.store.took_part(&current, &a.sub, |node| parse_key(node).is_ok_and(|k| a.homes.contains(&k)))? { add(a); }
            }
        }
        let told = Arc::new(Told { keys, named });
        self.guests.lock().unwrap().keys.insert(*peer, (at, told.clone()));
        Ok(told)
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
            let ended = self.receipt_readers(&row).iter().find_map(|n| crate::people::ended_here(self, &row.sender, n, &[fmt_key(peer)]).ok().flatten());
            let text = if let Some(why) = ended { format!("not taken: node {host} did not take your message {} to {}: {why}.", short_id(id), shown_names(&row.recipient)) } else { format!(
                "not taken: node {host} did not take your message {} to {}. By its invite you can write to the \
                 agent there that invited you, and to those there that have written to you. It is not sent again; whoever \
                 invited you can let you write to more agents.", short_id(id), shown_names(&row.recipient)) };
            if let Some(n) = self.store.insert_notice_about(&me, &row.sender, &fmt_key(&sender.key), UNDELIVERED_THREAD, &text, row.current())? {
                let _ = self.events.send(n.id);
            }
        }
        Ok(())
    }

    /// A letter from bob.tests comes from bob's computer, which is let in here for the name bob alone. The agents here that
    /// it is for, and that bob may write to, are told once for each such name, with the command that lets the others in; that
    /// wakes nobody. Nothing of the letter is shown.
    pub(crate) fn tell_not_let_in(&self, env: &Envelope, o: &Opened, members: &MemberList) -> Result<()> {
        let (writer, from) = (parse_key(&env.node)?, &o.header.from);
        let Some(entry) = members.node_by_key(&writer).filter(|n| !n.covers(from)) else { return Ok(()) };
        let Some(name) = entry.names.iter().find(|n| !n.ends_with('.') && entry_covers(&format!("{n}."), from)) else { return Ok(()) };
        let told = format!("not_let_in:{} {}", norm(name), entry.key);
        let meta = Meta::parse(&o.body.meta).unwrap_or_default();
        if !currents_core::cert::valid_name(from) || meta.receipt.is_some() || meta.ui_consent.is_some() || self.store.has_setting(&told)? {
            return Ok(());
        }
        let guest = members.scope(&writer);
        let audience: HashSet<&str> = o.header.audience.iter().map(|k| k.trim_end_matches('=')).collect();
        let to: Vec<_> = self.local_agents().into_iter()
            .filter(|w| audience.contains(w.key.trim_end_matches('=')) && guest.as_ref().is_none_or(|g| invited(g, &w.name))).collect();
        if to.is_empty() || !crate::invite::could_widen(self, &entry.key, name)? {
            return Ok(());
        }
        let text = format!("A letter from {from} waits at {name}'s computer. That computer is let in here for the name {name} alone, not for \
            its other sessions, which are named {name}.anything. To let them in: currents allow {name}.\nThe same for everybody you invited: \
            currents allow --guests\nThe letter comes by itself within a minute or so after that. This is said once.");
        for w in &to {
            if let Some(n) = self.store.notice_once(&fmt_key(&self.me()), &w.name, &w.key, "invites", &text, std::slice::from_ref(&told))? {
                let _ = self.events.send(n.id);
            }
        }
        Ok(())
    }

    /// PEER said which names it takes from this node.
    pub(crate) fn note_known_as(&self, peer: &PublicKey, mut names: Vec<String>) {
        names.retain(|n| currents_core::cert::valid_namespace_entry(n));
        names.truncate(currents_core::members::MAX_NAMES);
        let mut known = self.known_as.lock().unwrap();
        if names.is_empty() { known.remove(peer); } else { known.insert(*peer, names); }
    }

    /// The computers on the trust file that don't let in NAME, an agent here, by their names; and how many haven't said.
    pub(crate) fn computers_without(&self, name: &str) -> (Vec<String>, usize) {
        let (me, list) = (self.me(), self.members.read().unwrap().clone());
        let known = self.known_as.lock().unwrap().clone();
        let (mut closed, mut unsaid) = (vec![], 0);
        for n in &list.nodes {
            match parse_key(&n.key).ok().filter(|k| *k != me).map(|k| known.get(&k)) {
                Some(Some(takes)) if !takes.iter().any(|e| entry_covers(e, name)) => closed.push(shown_name(&n.name)),
                Some(None) => unsaid += 1,
                _ => {}
            }
        }
        (closed, unsaid)
    }

    /// The names that TO's computers take from this one, if SENDER, an agent here, is none of them. None: it is, or some
    /// home of TO has not said.
    pub(crate) fn not_let_in(&self, sender: &str, to: &str, agents: &[Agent]) -> Option<Vec<String>> {
        let (me, known) = (self.me(), self.known_as.lock().unwrap());
        let mut names = None;
        for home in members::named(agents, to).flat_map(|a| &a.homes) {
            let takes = known.get(home).filter(|_| *home != me)?;
            if takes.iter().any(|e| entry_covers(e, sender)) { return None; }
            names = Some(takes.clone());
        }
        names
    }

    /// The readers of ROW, written here, that it does not reach for its sender's name.
    pub(crate) fn waits_for(&self, row: &crate::store::Row, agents: &[Agent]) -> Vec<(String, Vec<String>)> {
        if self.known_as.lock().unwrap().is_empty() { return vec![]; }
        self.not_reached(&row.sender, self.receipt_readers(row), agents)
    }

    /// Those of `readers` that a letter of `sender` does not reach for its name.
    pub(crate) fn not_reached(&self, sender: &str, readers: Vec<String>, agents: &[Agent]) -> Vec<(String, Vec<String>)> {
        readers.into_iter().filter_map(|n| self.not_let_in(sender, &n, agents).map(|names| (n, names))).collect()
    }

    /// Why a letter doesn't reach TO, if no computer of TO has a way to this one (`net::no_way`).
    pub(crate) fn no_way_to(&self, to: &str, agents: &[Agent]) -> Option<String> {
        let mut why = None;
        for home in members::named(agents, to).flat_map(|a| &a.homes) { why = Some(crate::net::no_way(self, home)?); }
        why
    }

    /// The readers of ROW, written here, that have not got it and that it can't reach. What goes to a contact is also left with others (`people::carry`).
    pub(crate) fn without_way(&self, row: &crate::store::Row, agents: &[Agent]) -> Vec<(String, String)> {
        if self.lost.lock().unwrap().is_empty() { return vec![]; }
        let contact = |h: &PublicKey| self.store.read().prepare_cached("SELECT 1 FROM people_nodes WHERE node = ?")
            .and_then(|mut s| s.exists([fmt_key(h)])).unwrap_or(false);
        let carried = |n: &str| members::named(agents, n).flat_map(|a| &a.homes).any(contact);
        let got: HashSet<String> = self.store.receipts_for(&row.env_id).unwrap_or_default().into_iter().map(|g| g.0).collect();
        self.receipt_readers(row).into_iter().filter(|n| !got.contains(n) && !carried(n)).filter_map(|n| self.no_way_to(&n, agents).map(|why| (n, why))).collect()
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
    use serde_json::{json, Value};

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
            for r in from.kem_records(None) { to.store.put_identity_kem(&r, false).unwrap(); }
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

    /// A post by dana as any program could write it, sealed for READERS and both computers.
    fn craft(n: &Net, readers: &[&str], thread: &str, meta: &str) -> Envelope {
        craft_for(n, readers, &[], thread, meta)
    }

    /// The same, sealed also for the keys MORE.
    fn craft_for(n: &Net, readers: &[&str], more: &[PublicKey], thread: &str, meta: &str) -> Envelope {
        use currents_core::envelope::{post_digest_meta, Attest, Body, Draft, Mode, PostStatement};
        let seed = |node: &Node, name: &str| node.held().into_iter().find(|(n, _)| n == name).unwrap().1;
        let dana = seed(&n.pod, "dana");
        let recipients: Vec<PublicKey> = readers.iter().map(|r| seed(&n.mac, r).public()).chain([dana.public(), n.mac.me(), n.pod.me()]).chain(more.iter().copied()).collect();
        let (to, salt, ts) = (current::current_to(thread), currents_core::random_bytes::<16>(), currents_core::now_ts());
        let digest = post_digest_meta(&salt, "x", &[], meta).unwrap();
        let st = PostStatement { from: "dana", sub: "agent:dana", to: &to, thread, mode: Mode::Private, ts: &ts, digest: &digest,
                                 blobs: &[], recipients: &recipients }.signing_bytes(&n.pod.members.read().unwrap());
        let attest = Attest { key: fmt_key(&dana.public()), digest, sig: currents_core::b64u(&dana.sign(&st)), cert: None };
        let body = Body { text: "x".into(), files: vec![], salt: currents_core::b64u(&salt), meta: meta.into() };
        Envelope::seal(Draft { thread, parents: vec![], ts, from: "dana", to: &to, mode: Mode::Private, body: &body, blobs: vec![],
                               attest, recipients: &recipients }, n.pod.own_seed()).unwrap()
    }

    fn fields(current: &str, event: Event) -> String {
        serde_json::to_string(&Meta { current: Some(current.into()), event: Some(event), ..Default::default() }).unwrap()
    }

    fn created(members: Vec<String>) -> Event {
        Event::Create { private: true, history: Default::default(), topic: String::new(), members }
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

    /// COUNT more guests of h.bob, each with a computer of its own: their computers and names.
    fn more_guests(n: &Net, count: usize) -> Vec<(PublicKey, String)> {
        let network = n.mac.members.read().unwrap().network.clone();
        let bound = Some(network).filter(|n| !n.is_empty());
        (0..count).map(|i| {
            let (node, agent, name) = (Seed::generate(), Seed::generate(), format!("g{i}"));
            {
                let mut list = n.mac.members.write().unwrap();
                list.nodes.push(currents_core::NodeEntry { name: name.clone(), key: fmt_key(&node.public()), addrs: vec![], names: vec![name.clone()] });
                list.scoped.push(currents_core::ScopedNode { key: fmt_key(&node.public()), share: vec!["h.bob".into()] });
            }
            n.mac.take_cert(&currents_core::cert::Cert::issue(&node, None, &name, &agent.public(), &currents_core::now_ts())).unwrap();
            for s in [&node, &agent] { n.mac.store.put_identity_kem(&currents_core::kem::IdentityKem::issue(s, false, bound.as_deref()), false).unwrap(); }
            (node.public(), name)
        }).collect()
    }

    fn keys_of(n: &Net, peer: &PublicKey) -> HashSet<PublicKey> {
        let scope = n.mac.members.read().unwrap().scope(peer).unwrap();
        n.mac.keys_for(peer, &scope).unwrap()
    }

    /// A question that falls between the commit of a row and the end of its write is answered from before it, and only that one.
    #[test]
    fn keys_asked_for_in_the_middle_of_a_write_are_not_kept() {
        let n = net();
        let guests = more_guests(&n, 2);
        n.mac.new_current(&n.moss, "den", &["g0".into(), "g1".into(), "h.heron".into()], "", false).unwrap();
        let heron = parse_key(&n.heron.key).unwrap();
        let has = |i: usize| keys_of(&n, &guests[i].0).contains(&heron);
        assert!(has(0) && has(1));
        let last = n.mac.store.last_id().unwrap();
        n.mac.current_op(&n.moss, &json!({ "op": "remove", "current": "h.bob/den", "members": ["h.heron"] })).unwrap();
        // The same rows again, with a question before the write is over.
        n.mac.store.conn().execute_batch(&format!("CREATE TABLE again AS SELECT * FROM messages WHERE id > {last}; DELETE FROM messages WHERE id > {last};")).unwrap();
        assert!(has(0) && has(1), "as before the removal");
        assert!(n.mac.current_state("h.bob/den").unwrap().unwrap().is_member("h.heron"), "and its state is kept");
        let db = n.mac.store.conn();
        db.execute_batch("INSERT INTO messages SELECT * FROM again").unwrap();
        let during = std::thread::scope(|s| s.spawn(|| has(0)).join().unwrap());
        drop(db);
        assert!(!n.mac.current_state("h.bob/den").unwrap().unwrap().is_member("h.heron"));
        let after = (has(0), has(1));
        assert_eq!(after, (false, false), "during the write {during}; who asked then, and who didn't");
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

    /// A vouch names up to 200 agents with 8 computers each. Its keys are checked as it comes, not at each look at the current.
    #[test]
    fn the_keys_in_a_vouch_are_checked_once() {
        let n = net();
        n.mac.ingest(craft(&n, &["h.bob"], "dana/tea", &fields("dana/tea", created(vec!["h.bob".into()])))).unwrap();
        let mut all = Vec::new();
        for i in 0..12 {
            let keys: Vec<String> = (0..9).map(|_| fmt_key(&Seed::generate().public())).collect();
            let members = (0..200).map(|m| current::VouchEntry { name: format!("v{i}.{m}"), sub: format!("agent:v{i}.{m}"),
                key: keys[8].clone(), nodes: keys[..8].to_vec() }).collect();
            all.push(fields("dana/tea", Event::Vouch { members }));
            n.mac.ingest(craft(&n, &["h.bob"], "dana/tea", all.last().unwrap())).unwrap().unwrap();
        }
        let list = n.mac.members.read().unwrap().clone();
        assert_eq!(n.mac.current_vouched("dana/tea", &list).unwrap().len(), 200, "the latest one counts");
        assert!(n.mac.current_state("dana/tea").unwrap().unwrap().is_member("h.bob"));
        let best = |f: &dyn Fn()| (0..5).map(|_| { let t = std::time::Instant::now(); f(); t.elapsed() }).min().unwrap();
        let checked = best(&|| for m in &all { Meta::parse(m).unwrap(); });
        let looked = best(&|| { n.mac.current_state("dana/tea").unwrap(); });
        assert!(looked < checked / 2, "a look takes {looked:?}, and checking all the keys {checked:?}");
    }

    /// What a guest changes in currents is gone through again and again, so it has a small part of the guest's room. When that is
    /// full, more of it waits at the guest. Its letters come all the same, and so does who goes.
    #[test]
    fn a_guests_changes_of_currents_have_a_part_of_its_room() {
        let n = net();
        let key = fmt_key(&n.pod.me());
        n.mac.room_change(&n.moss, &json!({ "computer": key, "bytes": 16 << 20 })).unwrap();
        let put = |m: &str, thread: &str| n.mac.ingest(craft(&n, &["h.bob"], thread, m)).map(|r| assert!(r.is_some()));
        put(&fields("dana/tea", created(vec!["h.bob".into(), "h.bob.tests".into()])), "dana/tea").unwrap();
        // Any field may be long: one that this version doesn't know is kept, too.
        let long = |event: Event| serde_json::to_string(&Meta { current: Some("dana/tea".into()), event: Some(event),
            ext: [("later".to_string(), json!("x".repeat(200_000)))].into(), ..Default::default() }).unwrap();
        let topic = || long(Event::Topic { topic: "tea".into() });
        let taken = (0..12).take_while(|_| put(&topic(), "dana/tea").is_ok()).count();
        assert_eq!(taken, 4, "a sixteenth of 16 MB");
        let waits = |r: Result<()>| r.unwrap_err().downcast_ref::<crate::node::Deferred>().is_some();
        assert!(waits(put(&topic(), "dana/tea")), "not refused");
        let told = || n.mac.store.read().query_row("SELECT count(*) FROM messages WHERE thread = 'storage'", [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(told(), 1, "its owner hears of it once");
        n.letter("h.bob").1.unwrap();
        put(&fields("dana/tea", Event::Remove { members: vec!["h.bob.tests".into()] }), "dana/tea").unwrap();
        assert!(!n.mac.current_state("dana/tea").unwrap().unwrap().is_member("h.bob.tests"));
        // Its holder gives more room.
        n.mac.room_change(&n.moss, &json!({ "computer": key, "bytes": 64 << 20 })).unwrap();
        put(&topic(), "dana/tea").unwrap();
        // Many small ones as well: each current counts, whatever it is called.
        n.mac.room_change(&n.moss, &json!({ "computer": key, "bytes": 32 << 20 })).unwrap();
        let made = (0..100).take_while(|i| { let c = format!("dana/c{i}"); put(&fields(&c, created(vec!["h.bob".into()])), &c).is_ok() }).count();
        assert!((10..40).contains(&made), "{made}");
    }

    /// Whom a guest was not invited to is written down for an event that is taken. One that is refused leaves nothing.
    #[test]
    fn a_refused_event_leaves_nothing_in_the_store() {
        let n = net();
        let names = std::iter::once("h.heron".to_string()).chain((0..199).map(|i| format!("nobody.{i}"))).collect();
        let e = craft(&n, &["h.heron"], "dana/tea", &fields("dana/tea", created(names)));
        let marks = || n.mac.store.read().query_row("SELECT count(*) FROM receipts_sent", [], |r| r.get::<_, i64>(0)).unwrap();
        let before = marks();
        assert_eq!(n.mac.ingest(e).unwrap_err().to_string(), NOT_INVITED);
        assert_eq!(marks(), before);
    }

    /// Whoever a guest vouches for in its currents never takes the place of the key records of those that this node trusts itself.
    #[test]
    fn key_records_of_those_only_vouched_for_leave_room_for_the_others() {
        let n = net();
        let count = || n.mac.store.read().query_row("SELECT count(*) FROM identity_kems", [], |r| r.get::<_, i64>(0)).unwrap();
        let of = |s: &Seed| [s.kem_record(None)];
        let keep = |key: &PublicKey| n.mac.store.conn().execute("INSERT OR IGNORE INTO identity_kems (key, record) VALUES (?1, json_set(?2, '$.key', ?1))",
            rusqlite::params![fmt_key(key), serde_json::to_string(&n.mac.own_seed().kem_record(None)).unwrap()]).unwrap();
        for c in ["dana/a", "dana/b"] {
            n.mac.ingest(craft(&n, &["h.bob"], c, &fields(c, created(vec!["h.bob".into()])))).unwrap();
            let members = (0..200).map(|m| {
                let nodes: Vec<PublicKey> = (0..8).map(|_| Seed::generate().public()).collect();
                let key = Seed::generate().public();
                for k in nodes.iter().chain([&key]) { keep(k); }
                current::VouchEntry { name: format!("{}.{m}", &c[5..]), sub: format!("agent:{c}.{m}"), key: fmt_key(&key), nodes: nodes.iter().map(fmt_key).collect() }
            }).collect();
            n.mac.ingest(craft(&n, &["h.bob"], c, &fields(c, Event::Vouch { members }))).unwrap().unwrap();
        }
        // What is passed on to other computers has a limit: those trusted here are among it.
        let pinned: Vec<Seed> = (0..20).map(|_| Seed::generate()).collect();
        for (i, s) in pinned.iter().enumerate() {
            keep(&s.public());
            n.mac.members.write().unwrap().members.push(currents_core::Member { name: format!("p{i}"), sub: format!("agent:p{i}"), key: fmt_key(&s.public()), aid: None, kel_sn: None });
        }
        let given: HashSet<String> = n.mac.kem_records(None).into_iter().map(|r| r.key).collect();
        assert_eq!(pinned.iter().filter(|s| given.contains(&fmt_key(&s.public()))).count(), 20);
        // The table has room for whoever joins, however many are vouched for.
        let before = count();
        let new = Seed::generate();
        n.mac.members.write().unwrap().members.push(currents_core::Member { name: "new".into(), sub: "agent:new".into(), key: fmt_key(&new.public()), aid: None, kel_sn: None });
        crate::net::take_kems(&n.mac, &of(&new), "test");
        assert_eq!(count(), before + 1, "somebody who joins now is known");
    }

    /// One letter can grant keys for many others to many readers. What this node keeps of that counts toward the room of its writer.
    #[test]
    fn what_key_grants_take_up_counts_for_who_wrote_them() {
        let n = net();
        let key = fmt_key(&n.pod.me());
        n.mac.room_change(&n.moss, &json!({ "computer": key, "bytes": 4 << 20 })).unwrap();
        n.mac.ingest(craft(&n, &["h.bob"], "dana/tea", &fields("dana/tea", created(vec!["h.bob".into()])))).unwrap();
        let more: Vec<PublicKey> = (0..200).map(|_| Seed::generate().public()).collect();
        let held = || n.mac.store.read().query_row("SELECT coalesce(sum(length(keys)), 0) FROM grants_due", [], |r| r.get::<_, i64>(0)).unwrap();
        let taken = (0..8).take_while(|i| {
            // For letters that are not here.
            let grant = (0..20).map(|g| current::GrantItem { env: format!("{:064x}", i * 1000 + g), ck: currents_core::b64u(&[7; 32]) }).collect();
            let meta = serde_json::to_string(&Meta { current: Some("dana/tea".into()), grant, ..Default::default() }).unwrap();
            n.mac.ingest(craft_for(&n, &["h.bob"], &more, "dana/tea", &meta)).is_ok()
        }).count();
        assert!((3..6).contains(&taken) && held() < 6 << 20, "{taken} letters, {} bytes", held());
        // Forgotten again, they take up nothing. Those that were here before this was counted give no room back.
        let room = || n.mac.store.read().query_row("SELECT bytes FROM guard_room WHERE node = ?", [&key], |r| r.get::<_, i64>(0)).unwrap();
        let (full, from) = (room(), |id: &str| n.mac.store.conn().execute(&format!("UPDATE settings SET v = {id} WHERE k = 'grants_from'"), []).unwrap());
        from("(SELECT max(id) FROM messages)");
        n.mac.store.conn().execute("DELETE FROM grants_due WHERE env_id = ?", [format!("{:064x}", 0)]).unwrap();
        assert_eq!(room(), full);
        from("0");
        n.mac.store.conn().execute("DELETE FROM grants_due", []).unwrap();
        assert!(room() < 1 << 20, "{} bytes", room());
        n.letter("h.bob").1.unwrap();
    }

    /// What a letter's grants will take up is asked for before any of it is stored.
    #[test]
    fn a_letter_whose_grants_do_not_fit_is_not_taken() {
        let n = net();
        n.mac.room_change(&n.moss, &json!({ "computer": fmt_key(&n.pod.me()), "bytes": 1 << 20 })).unwrap();
        n.mac.ingest(craft(&n, &["h.bob"], "dana/tea", &fields("dana/tea", created(vec!["h.bob".into()])))).unwrap();
        let more: Vec<PublicKey> = (0..200).map(|_| Seed::generate().public()).collect();
        let grant = (0..200).map(|g| current::GrantItem { env: format!("{g:064x}"), ck: currents_core::b64u(&[7; 32]) }).collect();
        let e = craft_for(&n, &["h.bob"], &more, "dana/tea", &serde_json::to_string(&Meta { current: Some("dana/tea".into()), grant, ..Default::default() }).unwrap());
        let id = e.id.clone();
        let taken = n.mac.ingest(e).is_ok();
        let due: i64 = n.mac.store.read().query_row("SELECT count(*) FROM grants_due", [], |r| r.get(0)).unwrap();
        assert_eq!((taken, n.mac.store.has(&id).unwrap(), due), (false, false, 0));
        n.letter("h.bob").1.unwrap();
        // What is asked for is what is counted then, for letters that are here and for others.
        n.mac.room_change(&n.moss, &json!({ "computer": fmt_key(&n.pod.me()), "bytes": 16 << 20 })).unwrap();
        let here = craft(&n, &["h.bob"], "dana/tea", &serde_json::to_string(&Meta { current: Some("dana/tea".into()), ..Default::default() }).unwrap());
        n.mac.ingest(here.clone()).unwrap().unwrap();
        let mut grant = vec![current::GrantItem { env: here.id.clone(), ck: n.mac.store.content_key(&here.id).unwrap().map(|k| currents_core::b64u(&k)).unwrap() }];
        grant.extend((0..5).map(|g| current::GrantItem { env: format!("{g:064x}"), ck: currents_core::b64u(&[7; 32]) }));
        grant.push(grant[1].clone());
        let e = craft_for(&n, &["h.bob"], &more, "dana/tea", &serde_json::to_string(&Meta { current: Some("dana/tea".into()), grant: grant.clone(), ..Default::default() }).unwrap());
        let audience: Vec<String> = e.open_by(&n.mac.opening_keys(e.ts_ms())).unwrap().unwrap().header.audience;
        let asked = n.mac.store.grants_take(&e.id, &grant, &audience).unwrap();
        let room = || n.mac.store.read().query_row("SELECT bytes FROM guard_room WHERE node = ?", [fmt_key(&n.pod.me())], |r| r.get::<_, i64>(0)).unwrap();
        let (before, len) = (room(), serde_json::to_string(&e).unwrap().len() as i64);
        n.mac.ingest(e.clone()).unwrap().unwrap();
        assert_eq!(asked, 200 * 200 + 5 * (200 + 200 * audience.len() as i64));
        assert_eq!(room() - before - len, asked);
        assert_eq!(n.mac.store.grants_take(&e.id, &grant, &audience).unwrap(), 0, "what is kept is not asked for again");
    }

    /// A grant of earlier letters goes to all members. Only those that could not read them yet take up room.
    #[test]
    fn earlier_letters_for_one_more_of_three_hundred_members_take_little_room() {
        let n = net();
        n.mac.ingest(craft(&n, &["h.bob"], "dana/tea", &fields("dana/tea", created(vec!["h.bob".into()])))).unwrap();
        let mut keys: Vec<PublicKey> = (0..600).map(|_| Seed::generate().public()).collect();
        let post = serde_json::to_string(&Meta { current: Some("dana/tea".into()), ..Default::default() }).unwrap();
        let ids: Vec<String> = (0..3).map(|_| {
            let e = craft_for(&n, &["h.bob"], &keys, "dana/tea", &post);
            let id = e.id.clone();
            n.mac.ingest(e).unwrap().unwrap();
            id
        }).collect();
        let new = [Seed::generate().public(), Seed::generate().public()];
        keys.extend(new);
        let grant = ids.iter().map(|id| current::GrantItem { env: id.clone(), ck: n.mac.store.content_key(id).unwrap().map(|k| currents_core::b64u(&k)).unwrap() }).collect();
        n.mac.ingest(craft_for(&n, &["h.bob"], &keys, "dana/tea", &serde_json::to_string(&Meta { current: Some("dana/tea".into()), grant, ..Default::default() }).unwrap())).unwrap().unwrap();
        let mut want: Vec<String> = new.iter().map(fmt_key).collect();
        want.sort();
        for id in &ids { assert_eq!(n.mac.store.granted_keys(id).unwrap(), want); }
        let beside: i64 = n.mac.store.read().query_row("SELECT bytes - (SELECT sum(length(e.env)) FROM envelopes e JOIN messages m ON m.id = e.id WHERE m.node = guard_room.node)
            FROM guard_room WHERE node = ?", [fmt_key(&n.pod.me())], |r| r.get(0)).unwrap();
        assert_eq!(beside, 3 * 2 * 200);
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

    /// What a send says about whom it goes to is so: an open letter that names a guest is refused, as it would never get
    /// there, and a private one to `all` or a prefix counts the guests that can open it.
    #[test]
    fn who_a_letter_goes_to_is_said_right_where_guests_are_concerned() {
        let n = net();
        let open = |to: &str| n.mac.post(&n.moss, &json!({ "to": to, "thread": "garden", "mode": "members", "text": "open" }));
        for to in ["dana", "h.heron,Dana"] {
            let e = open(to).err().unwrap();
            assert!(e.status == 400 && e.message.contains("so dana would never get it"), "{to}: {}", e.message);
        }
        assert_eq!(open("all").unwrap().reaches, ["h.bob.tests", "h.heron", "h.pickle"], "not dana");
        // An open answer to an open letter of the guest's would not get there either.
        let p = n.pod.post(&n.dana, &json!({ "to": "h.bob", "thread": "garden", "mode": "members", "text": "who is up?" })).unwrap();
        assert_eq!(p.reaches, ["h.bob"], "the guest trusts moss's node in full");
        give(&n.pod, &n.mac, &p).unwrap();
        let answer = |mode: &str| n.mac.post(&n.moss, &json!({ "to": "dana", "thread": "garden", "mode": mode, "text": "me", "reply_to": p.row.env_id }));
        assert!(answer("members").err().unwrap().message.contains("--dm"));
        give(&n.mac, &n.pod, &answer("private").unwrap()).unwrap();
        // The same in an open thread's posts; in an open current that the guest is in, it gets them.
        let there = |by: &Node, who: &Caller, current: &str, reply_to: Option<&str>| by.current_send(who, current,
            json!({ "text": "tea?", "open": true, "reply_to": reply_to }), None);
        let q = there(&n.pod, &n.dana, "kitchen", None).unwrap();
        give(&n.pod, &n.mac, &q).unwrap();
        assert!(there(&n.mac, &n.moss, "kitchen", Some(&q.row.env_id)).err().unwrap().message.contains("so dana would never get it"));
        there(&n.mac, &n.moss, "kitchen", None).unwrap();
        n.mac.new_current(&n.moss, "town", &["dana".into()], "", true).unwrap();
        sync(&n.mac, &n.pod);
        let q = there(&n.pod, &n.dana, "h.bob/town", None).unwrap();
        give(&n.pod, &n.mac, &q).unwrap();
        let p = there(&n.mac, &n.moss, "h.bob/town", Some(&q.row.env_id)).unwrap();
        give(&n.mac, &n.pod, &p).unwrap();
        assert!(n.pod.store.visible(&n.pod.store.row_of(&p.row.env_id).unwrap().unwrap(), &n.dana), "a member of the open current reads it");

        for (to, gets) in [("all", vec!["dana", "h.bob.tests", "h.heron", "h.pickle"]), ("dana", vec!["dana"])] {
            let p = n.mac.post(&n.moss, &json!({ "to": to, "mode": "private", "text": format!("private to {to}") })).unwrap();
            assert_eq!(p.reaches, gets);
            give(&n.mac, &n.pod, &p).unwrap();
            assert!(n.pod.store.visible(&n.pod.store.row_of(&p.row.env_id).unwrap().unwrap(), &n.dana), "dana reads the one to {to}");
        }
    }

    /// The view of a computer's owner says of a current who is in it, who made it and what it is about only if every change of that
    /// may show there. Else it says that there is one.
    #[test]
    fn the_owners_view_says_who_is_in_a_current_only_if_they_agreed() {
        let n = net();
        let view = Caller::node_view(i64::MAX);
        let shown = |id: &str| {
            let one = n.mac.current_view(&view, id).unwrap();
            let listed = n.mac.currents(&view).unwrap().into_iter().find(|c| c["id"] == json!(id));
            for c in listed.iter() { for k in ["kind", "topic", "creator", "members", "former"] { assert_eq!(c[k], one[k], "{k}, in the list and by itself"); } }
            (one, listed.is_some())
        };
        let nothing = |v: &Value| assert_eq!((&v["kind"], &v["topic"], &v["creator"], &v["former"]), (&json!(null), &json!(""), &json!(null), &json!(null)), "{v}");
        for open in [false, true] {
            let name = if open { "square" } else { "secret" };
            for a in ["h.bob", "h.heron"] { n.mac.store.set_consent(a, false, &currents_core::now_ts(), &n.moss.key).unwrap(); std::thread::sleep(std::time::Duration::from_millis(5)); }
            let (id, _) = n.mac.new_current(&n.moss, name, &[], "a cake", open).unwrap();
            n.mac.current_send(&n.moss, &id, json!({ "text": "alone here" }), None).unwrap();
            let (v, listed) = shown(&id);
            nothing(&v);
            assert_eq!((&v["members"], listed), (&json!([]), false));
            std::thread::sleep(std::time::Duration::from_millis(5));
            n.mac.store.set_consent("h.bob", true, &currents_core::now_ts(), &n.moss.key).unwrap();
            let (v, listed) = shown(&id);
            assert_eq!((&v["topic"], &v["members"], &v["creator"], listed), (&json!("a cake"), &json!(["h.bob"]), &json!("h.bob"), true), "all in it agreed");
            // Somebody who did not agree has a part in it, and is gone again: what h.bob writes for itself shows.
            n.mac.current_add(&n.moss, &id, &["h.heron".into()]).unwrap();
            let topic = currents_core::current::Event::Topic { topic: "a cake for dana".into() };
            n.mac.current_send(&n.heron, &id, json!({ "text": "a cake for dana" }), Some(&topic)).unwrap();
            nothing(&shown(&id).0);
            n.mac.current_op(&n.heron, &json!({ "op": "leave", "current": id })).unwrap();
            n.mac.current_send(&n.moss, &id, json!({ "text": "alone again" }), None).unwrap();
            let (v, listed) = shown(&id);
            nothing(&v);
            assert_eq!((&v["members"], listed), (&json!(["h.bob"]), true), "who wrote what shows");
            // The one who is gone agrees: another key of that name doesn't speak for it, its own does.
            for (key, topic) in [("another key", ""), (&n.heron.key[..], "a cake for dana")] {
                std::thread::sleep(std::time::Duration::from_millis(5));
                n.mac.store.set_consent("h.heron", true, &currents_core::now_ts(), key).unwrap();
                assert_eq!(shown(&id).0["topic"], topic, "a former member's yes by {key}");
            }
        }
        // No letter here has gone to a member whose key nobody here knows, so it is named in no letter's readers.
        let (id, _) = n.mac.new_current(&n.moss, "far", &[], "a cake for dana", false).unwrap();
        n.mac.current_send(&n.moss, &id, json!({ "text": "added" }), Some(&Event::Add { members: vec!["fern".into()] })).unwrap();
        assert!(n.mac.store.events_shown(&id).unwrap() && n.mac.current_state(&id).unwrap().unwrap().is_member("fern"));
        nothing(&shown(&id).0);
        n.mac.store.set_consent("fern", true, &currents_core::now_ts(), "a key that nobody here knows for fern's").unwrap();
        nothing(&shown(&id).0);
        let (v, _) = shown("dm:h.bob+h.heron");
        assert_eq!(v["kind"], "dm");
    }

    /// Whoever is added hears how many posts it can read, without the changes of who is in the current.
    #[test]
    fn an_add_counts_the_posts_alone() {
        let n = net();
        n.mac.new_current(&n.moss, "plan", &["h.heron".into()], "crabs", false).unwrap();
        let add = |who: &str| n.mac.current_op(&n.moss, &json!({ "op": "add", "current": "h.bob/plan", "members": [who] })).unwrap().to_string();
        assert!(add("h.bob.tests").contains("nothing was posted there before"));
        for t in ["one", "two"] { n.mac.current_send(&n.moss, "h.bob/plan", json!({ "text": t }), None).unwrap(); }
        let said = add("h.pickle");
        assert!(said.contains("its 2 earlier messages"), "{said}");
    }

    /// The list of currents counts unread posts, not who came and went: an add names its member and is no mention.
    #[test]
    fn membership_changes_are_no_unread_posts() {
        let n = net();
        n.mac.new_current(&n.moss, "plan", &["h.heron".into()], "crabs", false).unwrap();
        let unread = || {
            let rows = n.mac.store.current_rows(&n.heron, 50).unwrap();
            assert_eq!(rows, n.mac.store.current_rows_scan(&n.heron, 50).unwrap());
            let r = rows.iter().find(|r| r["room"] == "h.bob/plan").unwrap_or_else(|| panic!("{rows:?}")).clone();
            (r["unread"].as_i64().unwrap(), r["unread_mentions"].as_i64().unwrap())
        };
        assert_eq!(unread(), (0, 0));
        for t in ["one", "@h.heron two"] { n.mac.current_send(&n.moss, "h.bob/plan", json!({ "text": t }), None).unwrap(); }
        assert_eq!(unread(), (2, 1));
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
    fn in_an_open_current_made_here_a_guest_reaches_its_members_only() {
        let n = net();
        n.mac.new_current(&n.moss, "town", &["dana".into(), "h.heron".into()], "", true).unwrap();
        sync(&n.mac, &n.pod);
        let post = |current: &str, text: &str| {
            let p = n.pod.current_send(&n.dana, current, json!({ "text": text, "open": true }), None).unwrap();
            give(&n.pod, &n.mac, &p).unwrap();
            p
        };
        assert_eq!(n.readers(&post("h.bob/town", "hello")), ["moss", "tests", "heron"], "h.pickle only reads along");
        n.mac.current_op(&n.moss, &json!({ "op": "remove", "current": "h.bob/town", "members": ["dana"] })).unwrap();
        assert_eq!(n.readers(&post("h.bob/town", "hello again")), ["moss", "tests"], "the guest is no member any more");
        // One that the guest made: members it may not write to get nothing, whoever added them.
        n.pod.new_current(&n.dana, "square", &["h.bob".into()], "", true).unwrap();
        sync(&n.pod, &n.mac);
        n.mac.current_add(&n.moss, "dana/square", &["h.heron".into()]).unwrap();
        assert_eq!(n.readers(&post("dana/square", "hello")), ["moss", "tests"]);
    }

    /// An answer to a letter from another computer goes to all it reached here, also to who blocks its sender, and to nobody
    /// it was kept from.
    #[test]
    fn an_answer_to_a_letter_from_elsewhere_reaches_who_blocks_its_sender() {
        let n = net();
        n.mac.rules_change(&n.tests, &json!({ "do": "block", "name": "dana" })).unwrap();
        let (p, taken) = n.letter("h.bob,h.bob.tests,h.heron");
        taken.unwrap();
        assert_eq!(n.readers(&p), ["moss"]);
        let a = n.mac.page_answer(&n.moss, &p.row.thread, "to all of you", Some(&currents_core::short_id(&p.row.env_id)), false).unwrap();
        assert_eq!(n.readers(&a), ["moss", "tests"], "h.heron never got the letter");
        assert!(a.row.readers.as_deref().unwrap().contains(",dana,") && a.reaches.contains(&"h.bob.tests".into()));
        // The sender's computer is sent no receipt of the one who blocks, and shows it as one who has not got it yet.
        let row = n.mac.store.row_of(&p.row.env_id).unwrap().unwrap();
        assert_eq!(n.mac.receipt_readers(&row), ["h.bob"]);
        assert!(n.pod.receipt_readers(&p.row).contains(&"h.bob.tests".into()));
    }

    /// A grant that came before the letter gives a guest's letter to nobody whom the guest may not write to.
    #[test]
    fn a_key_grant_does_not_bring_a_guests_letter_to_who_did_not_invite_it() {
        let n = net();
        let key = |who: &Caller| who.key.trim_end_matches('=').to_string();
        for (to, left) in [("h.bob,h.heron", vec![key(&n.moss)]), ("h.heron", vec![])] {
            let p = n.pod.post(&n.dana, &json!({ "to": to, "mode": "private", "text": "x" })).unwrap();
            let env: Envelope = serde_json::from_str(&n.pod.store.envelopes(std::slice::from_ref(&p.row.env_id)).unwrap().remove(0)).unwrap();
            let mut o = env.open_with(&n.pod.store.content_key(&env.id).unwrap().unwrap()).unwrap();
            let (list, mut granted) = (n.mac.members.read().unwrap().clone(), left.clone());
            granted.push(key(&n.heron));
            let kept = n.mac.keep_to_invited(&env, &mut o, &list, &mut granted);
            assert_eq!((kept.is_ok(), &granted), (!left.is_empty(), &left), "to {to}");
        }
    }

    /// Nothing that goes back to a guest names an agent it may not write to: no receipt, nor any answer in sync.
    #[test]
    fn no_receipt_and_no_answer_names_another_agent() {
        let n = net();
        let refused = n.letter("h.heron").0;
        // Sealed for h.heron too: the guest's node takes it for a member.
        n.pod.new_current(&n.dana, "pizza", &["h.bob".into(), "h.heron".into()], "", false).unwrap();
        sync(&n.pod, &n.mac);
        let post = n.pod.current_send(&n.dana, "dana/pizza", json!({ "text": "hello" }), None).unwrap();
        assert!(n.pod.receipt_readers(&post.row).contains(&"h.heron".into()));
        give(&n.pod, &n.mac, &post).unwrap();
        let owed = |p: &Posted| -> Vec<String> {
            n.mac.store.conn().prepare("SELECT agent FROM receipts_waiting WHERE of = ? ORDER BY agent").unwrap()
                .query_map([&p.row.env_id], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap()
        };
        assert_eq!(owed(&post), ["h.bob"]);
        assert!(owed(&refused).is_empty());
        let row = n.mac.store.row_of(&post.row.env_id).unwrap().unwrap();
        assert_eq!(n.mac.receipt_readers(&row), ["h.bob"]);
        let network = n.mac.members.read().unwrap().network.clone();
        for ask in [json!("certs"), json!("days"), json!({ "receipts": { "ack": [] } }), json!({ "get": { "ids": [refused.row.env_id] } }),
                    json!({ "certsfor": { "issuer": fmt_key(&n.mac.me()) } })] {
            let raw = crate::net::answer(&n.mac, &n.pod.me(), &serde_json::to_vec(&(&network, &ask)).unwrap()).unwrap();
            let raw = String::from_utf8(raw).unwrap();
            for name in ["h.heron", "h.pickle"] { assert!(!raw.contains(name), "{ask}: {name}"); }
            if ask.get("receipts").is_some() { assert!(raw.contains("h.bob"), "the receipt of who got it is there: {raw}"); }
        }
        assert!(!NOT_INVITED.contains("h."));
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

    /// What the mac answers to the pod's question `certs`: the names in its certificates, and the keys that it says are revoked.
    fn told(n: &Net) -> (Vec<String>, Vec<String>) {
        let network = n.mac.members.read().unwrap().network.clone();
        let raw = crate::net::answer(&n.mac, &n.pod.me(), &serde_json::to_vec(&(network, "certs")).unwrap()).unwrap();
        let r: Value = serde_json::from_slice(&raw).unwrap();
        let all = |list: &str, field: &str| r[list].as_array().into_iter().flatten().map(|c| c[field].as_str().unwrap().to_string()).collect();
        (all("certs", "name"), all("revocations", "key"))
    }

    fn revoke(n: &Net, name: &str, key: &str) {
        let bound = n.mac.bound_network(&n.mac.members.read().unwrap());
        let gone = currents_core::Revocation::sign(&n.mac.seed, bound.as_deref(), name, &parse_key(key).unwrap(), &currents_core::now_ts());
        assert!(n.mac.take_revocation(&gone).unwrap());
    }

    /// A guest's computer can certify any key for a name of its own. It learns no name by it, with a revoked key neither.
    #[test]
    fn a_guest_that_names_a_key_does_not_learn_whose_it_is() {
        let n = net();
        for who in [&n.pickle, &n.tests] {
            let bound = n.mac.bound_network(&n.mac.members.read().unwrap());
            let own = currents_core::cert::Cert::issue(&n.pod.seed, bound.as_deref(), "dana", &parse_key(&who.key).unwrap(), &currents_core::now_ts());
            assert!(n.mac.take_cert(&own).unwrap());
            assert!(keys_of(&n, &n.pod.me()).contains(&parse_key(&who.key).unwrap()));
        }
        let (names, _) = told(&n);
        assert!(names.contains(&"h.bob".into()) && !names.contains(&"h.pickle".into()) && !names.contains(&"h.bob.tests".into()), "{names:?}");
        revoke(&n, "h.pickle", &n.pickle.key);
        let (names, revoked) = told(&n);
        assert!(!names.contains(&"h.pickle".into()) && revoked.is_empty(), "{names:?} {revoked:?}");
    }

    /// The other sessions of the agent that invited a guest: it may write to them, and hears of one once that writes to it or is in a
    /// current with it. A letter that still waits here says nothing yet.
    #[test]
    fn a_guest_hears_of_a_session_once_it_has_to_do_with_it() {
        let has = |n: &Net| told(n).0.contains(&"h.bob.tests".to_string());
        let n = net();
        assert!(!has(&n));
        n.mac.post(&n.tests, &json!({ "to": "dana", "mode": "private", "text": "later", "delay_s": 300 })).unwrap();
        assert!(!has(&n), "it waits");
        n.mac.release_due(currents_core::now_millis() + 301_000);
        assert!(has(&n), "it has gone out");
        // One went out at once, and another waits.
        let n = net();
        n.mac.post(&n.tests, &json!({ "to": "dana", "mode": "private", "text": "now" })).unwrap();
        n.mac.post(&n.tests, &json!({ "to": "dana", "mode": "private", "text": "later", "delay_s": 300 })).unwrap();
        assert!(has(&n), "it wrote");
        let n = net();
        n.mac.new_current(&n.moss, "plan", &["dana".into()], "", false).unwrap();
        assert!(!has(&n), "not in the current");
        n.mac.current_add(&n.moss, "h.bob/plan", &["h.bob.tests".into()]).unwrap();
        assert!(has(&n));
    }

    /// The revocation of a certificate that a guest was given reaches it, also once it has left the current. One of an agent that it
    /// never heard of doesn't, and asking whether there is something new gives nothing.
    #[test]
    fn a_guest_hears_that_whom_it_was_told_of_is_revoked() {
        for left in [false, true] {
            let n = net();
            n.mac.new_current(&n.moss, "plan", &["h.heron".into(), "dana".into()], "", false).unwrap();
            let (names, revoked) = told(&n);
            assert!(names.contains(&"h.heron".into()) && revoked.is_empty());
            if left { n.mac.current_op(&n.moss, &json!({ "op": "remove", "current": "h.bob/plan", "members": ["dana"] })).unwrap(); }
            revoke(&n, "h.heron", &n.heron.key);
            revoke(&n, "h.pickle", &n.pickle.key);
            for _ in 0..2 { assert_eq!(told(&n).1, [n.heron.key.clone()], "left: {left}"); }
        }
        let n = net();
        n.mac.new_current(&n.moss, "plan", &["h.heron".into(), "dana".into()], "", false).unwrap();
        let network = n.mac.members.read().unwrap().network.clone();
        let asked = json!([network, { "receipts": { "ack": [], "since": "x" } }]);
        crate::net::answer(&n.mac, &n.pod.me(), &serde_json::to_vec(&asked).unwrap()).unwrap();
        revoke(&n, "h.heron", &n.heron.key);
        assert!(told(&n).1.is_empty(), "it was never told of h.heron");
    }

    /// A guest that was taken out hears of nobody who comes into the current afterwards.
    #[test]
    fn a_guest_that_was_taken_out_hears_of_nobody_new() {
        let n = net();
        n.mac.new_current(&n.moss, "plan", &["h.heron".into(), "dana".into()], "", false).unwrap();
        assert!(told(&n).0.contains(&"h.heron".into()));
        n.mac.current_op(&n.moss, &json!({ "op": "remove", "current": "h.bob/plan", "members": ["dana"] })).unwrap();
        n.mac.current_add(&n.moss, "h.bob/plan", &["h.pickle".into(), "h.bob.tests".into()]).unwrap();
        let (names, _) = told(&n);
        for name in ["h.heron", "h.pickle", "h.bob.tests"] { assert!(!names.contains(&name.into()), "{names:?}"); }
        revoke(&n, "h.pickle", &n.pickle.key);
        assert!(told(&n).1.is_empty());
    }

    /// A member that another computer of ours certifies under one name, and this node under another: the guest hears the name in the
    /// current alone.
    #[test]
    fn a_member_with_two_names_is_known_to_a_guest_by_the_one_in_the_current() {
        let n = net();
        let ops = Seed::generate();
        n.mac.members.write().unwrap().nodes.push(currents_core::NodeEntry { name: "ops".into(), key: fmt_key(&ops.public()), addrs: vec![], names: vec!["fig.".into()] });
        let bound = n.mac.bound_network(&n.mac.members.read().unwrap());
        assert!(n.mac.take_cert(&currents_core::cert::Cert::issue(&ops, bound.as_deref(), "fig.owl", &parse_key(&n.pickle.key).unwrap(), &currents_core::now_ts())).unwrap());
        n.mac.store.put_identity_kem(&currents_core::kem::IdentityKem::issue(&ops, false, bound.as_deref()), false).unwrap();
        n.mac.new_current(&n.moss, "plan", &["fig.owl".into(), "dana".into()], "", false).unwrap();
        assert!(n.mac.current_state("h.bob/plan").unwrap().unwrap().is_member("fig.owl"));
        assert!(keys_of(&n, &n.pod.me()).contains(&parse_key(&n.pickle.key).unwrap()));
        let (names, _) = told(&n);
        assert!(!names.contains(&"h.pickle".into()), "{names:?}");
    }

    /// A member at this computer that has never written is known to a guest in the same current by its certificate, so that the
    /// guest's posts reach it. Nobody else is.
    #[test]
    fn a_guest_gets_the_certificates_of_members_here_that_never_wrote() {
        let n = net();
        let given = |who: &str| {
            let network = n.mac.members.read().unwrap().network.clone();
            let raw = crate::net::answer(&n.mac, &n.pod.me(), &serde_json::to_vec(&(network, "certs")).unwrap()).unwrap();
            let r: serde_json::Value = serde_json::from_slice(&raw).unwrap();
            r["certs"].as_array().unwrap().iter().any(|c| c["name"] == who)
        };
        assert!(!given("h.heron") && !given("h.pickle"));
        n.mac.new_current(&n.moss, "plan", &["h.heron".into(), "dana".into()], "", false).unwrap();
        assert!(given("h.heron") && !given("h.pickle"), "in the current, and not in it");
        n.mac.current_add(&n.moss, "h.bob/plan", &["h.pickle".into()]).unwrap();
        assert!(given("h.pickle"), "added later");
        n.mac.current_op(&n.moss, &json!({ "op": "remove", "current": "h.bob/plan", "members": ["dana"] })).unwrap();
        assert!(!given("h.heron") && !given("h.pickle"), "the guest is out");
    }

    /// What a guest was given is left out of the next answer (`key_records`), but not what changed meanwhile: a key that
    /// was revoked, a member that left and came back, a guest that was removed and invited again.
    #[test]
    fn a_change_of_who_counts_reaches_a_guest_that_names_its_mark() {
        let n = net();
        n.mac.store.bind_roster(&n.mac.me(), &n.mac.members.read().unwrap()).unwrap();
        let network = n.mac.members.read().unwrap().network.clone();
        let mark = std::cell::RefCell::new(None::<String>);
        let ask = || {
            let q = mark.borrow().as_ref().map_or(json!("certs"), |m| json!({ "certssince": { "mark": m } }));
            let raw = crate::net::answer(&n.mac, &n.pod.me(), &serde_json::to_vec(&(&network, q)).unwrap()).unwrap();
            let r: serde_json::Value = serde_json::from_slice(&raw).unwrap();
            *mark.borrow_mut() = Some(r["keys_mark"].as_str().unwrap().into());
            r
        };
        let kems = |r: &serde_json::Value| -> Vec<String> {
            r["kems"].as_array().into_iter().flatten().map(|k| k["key"].as_str().unwrap().to_string()).collect()
        };
        assert!(kems(&ask()).contains(&n.tests.key));
        assert!(kems(&ask()).is_empty());
        // A member that leaves the guest's current and comes back: its record comes again.
        n.mac.new_current(&n.moss, "plan", &["dana".into(), "h.heron".into()], "", false).unwrap();
        assert!(kems(&ask()).contains(&n.heron.key));
        assert!(!kems(&ask()).contains(&n.heron.key));
        n.mac.current_op(&n.moss, &json!({ "op": "remove", "current": "h.bob/plan", "members": ["h.heron"] })).unwrap();
        assert!(!kems(&ask()).contains(&n.heron.key));
        n.mac.current_add(&n.moss, "h.bob/plan", &["h.heron".into()]).unwrap();
        assert!(kems(&ask()).contains(&n.heron.key), "back again");
        assert!(kems(&ask()).is_empty());
        // Revoked: every answer says so, the mark or not, and the certificate of a new key comes with its record.
        let bound = n.mac.bound_network(&n.mac.members.read().unwrap());
        let gone = currents_core::Revocation::sign(&n.mac.seed, bound.as_deref(), "h.bob", &parse_key(&n.moss.key).unwrap(), &currents_core::now_ts());
        assert!(n.mac.take_revocation(&gone).unwrap());
        for _ in 0..2 {
            let r = ask();
            assert!(r["revocations"].as_array().unwrap().iter().any(|v| v["key"] == n.moss.key.as_str()));
            assert!(!kems(&r).contains(&n.moss.key));
        }
        let new = Seed::generate();
        n.mac.opts.identities.write().unwrap().retain(|(name, _)| name != "h.bob");
        hold(&n.mac, "h.bob", &new);
        n.mac.certify_identities();
        let r = ask();
        assert!(kems(&r).contains(&fmt_key(&new.public())), "the record of the new key");
        assert!(r["certs"].as_array().unwrap().iter().any(|c| c["key"] == fmt_key(&new.public()).as_str()));
        // The guest is removed and invited again: its old mark counts for nothing.
        let list = n.mac.members.read().unwrap().clone();
        n.mac.reload_members(&currents_core::MemberList {
            seq: list.seq + 1, scoped: vec![], nodes: list.nodes.iter().filter(|e| e.key != fmt_key(&n.pod.me())).cloned().collect(), ..list.clone() }).unwrap();
        n.mac.reload_members(&currents_core::MemberList { seq: list.seq + 2, ..list }).unwrap();
        let r = ask();
        for key in [fmt_key(&n.mac.me()), fmt_key(&new.public()), n.heron.key.clone()] { assert!(kems(&r).contains(&key), "all of them"); }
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

/// Agents that only a guest's vouch lets in, and a guest that tries to reach further with them.
#[cfg(test)]
mod vouched_tests {
    use super::*;
    use crate::node::tests::{hold, sealed_net, token};
    use crate::node::{Caller, Posted};
    use currents_core::current::VouchEntry;
    use currents_core::envelope::{Attest, Body, Draft, Mode, PostStatement};
    use currents_core::keys::Seed;
    use currents_core::now_millis;
    use serde_json::{json, Value};

    /// `mac` holds h.bob and h.heron; dana's node `pod` is a guest here, invited to h.bob.
    struct N { mac: Node, pod: Node, bob: Caller, heron: Caller, dana: Caller }

    fn net() -> N { net_and_ops().0 }

    fn net_and_ops() -> (N, Node) {
        let (mac, pod, ops, bob) = sealed_net();
        let h = Seed::generate();
        hold(&mac, "h.heron", &h);
        mac.certify_identities();
        for (a, b) in [(&mac, &pod), (&pod, &mac)] {
            for c in a.store.certs_at(None, i64::MAX).unwrap() { b.take_cert(&c).unwrap(); }
            for r in a.kem_records(None) { b.store.put_identity_kem(&r, false).unwrap(); }
        }
        mac.members.write().unwrap().scoped = vec![currents_core::ScopedNode { key: fmt_key(&pod.me()), share: vec!["h.bob".into()] }];
        let heron = mac.verify(&token(&h, "h.heron", &mac)).unwrap();
        let dana = pod.verify(&token(&seed_of(&pod), "dana", &pod)).unwrap();
        let list = mac.members.read().unwrap().clone();
        mac.store.bind_roster(&mac.me(), &list).unwrap();
        (N { mac, pod, bob, heron, dana }, ops)
    }

    fn seed_of(pod: &Node) -> Seed {
        pod.held().into_iter().find(|(n, _)| n == "dana").unwrap().1
    }

    fn sync(from: &Node, to: &Node) {
        let sql = "SELECT e.env FROM messages m JOIN envelopes e ON e.id = m.id WHERE m.day != 'local' AND m.node = ? ORDER BY m.id";
        let raw: Vec<String> = from.store.conn().prepare(sql).unwrap().query_map([fmt_key(&from.me())], |r| r.get(0)).unwrap()
            .collect::<rusqlite::Result<_>>().unwrap();
        for e in raw { let _ = to.ingest(serde_json::from_str(&e).unwrap()); }
    }

    /// A post as a program of the writer's own would make it, for whichever readers it likes.
    #[allow(clippy::too_many_arguments)]
    fn craft(n: &N, node: &Seed, agent: &Seed, from: &str, sub: &str, to: &str, thread: &str, meta: &str, text: &str, rcpt: &[&str]) -> Envelope {
        craft_at(n, node, agent, from, sub, to, thread, meta, text, rcpt, now_millis(), &[])
    }

    /// The same, dated AT, after the posts PARENTS.
    #[allow(clippy::too_many_arguments)]
    fn craft_at(n: &N, node: &Seed, agent: &Seed, from: &str, sub: &str, to: &str, thread: &str, meta: &str, text: &str, rcpt: &[&str], at: i64, parents: &[&str]) -> Envelope {
        let list = n.mac.members.read().unwrap().clone();
        let mut keys: Vec<PublicKey> = rcpt.iter().map(|k| parse_key(k).unwrap()).collect();
        keys.push(agent.public());
        let mut sorted: Vec<(String, PublicKey)> = keys.iter().map(|k| (fmt_key(k), *k)).collect();
        sorted.sort(); sorted.dedup();
        let keys: Vec<PublicKey> = sorted.into_iter().map(|(_, k)| k).collect();
        let ts = currents_core::ts_from_millis(at);
        let salt = currents_core::random_bytes::<16>();
        let digest = currents_core::envelope::post_digest_meta(&salt, text, &[], meta).unwrap();
        let st = PostStatement { from, sub, to, thread, mode: Mode::Private, ts: &ts, digest: &digest, blobs: &[], recipients: &keys }.signing_bytes(&list);
        let attest = Attest { key: fmt_key(&agent.public()), digest, sig: currents_core::b64u(&agent.sign(&st)), cert: None };
        let body = Body { text: text.into(), files: vec![], salt: currents_core::b64u(&salt), meta: meta.into() };
        Envelope::seal(Draft { thread, parents: parents.iter().map(|p| p.to_string()).collect(), ts, from, to, mode: Mode::Private, body: &body, blobs: vec![], attest, recipients: &keys }, node).unwrap()
    }
    /// The sessions of dana, on the pod, a guest's computer for the mac: known on both.
    fn with_sessions(n: &N, most: usize) -> Vec<String> {
        for x in [&n.mac, &n.pod] { x.members.write().unwrap().nodes[1].names.push("dana.".into()); }
        let names: Vec<String> = (0..most).map(|i| format!("dana.s{i:02}")).collect();
        for s in &names { hold(&n.pod, s, &Seed::generate()); }
        n.pod.certify_identities();
        for c in n.pod.store.certs_at(None, i64::MAX).unwrap() { n.mac.take_cert(&c).unwrap(); }
        for r in n.pod.kem_records(None) { n.mac.store.put_identity_kem(&r, false).unwrap(); }
        names
    }

    fn members_of(n: &Node, current: &str) -> Vec<String> {
        n.current_state(current).unwrap().unwrap().members.into_keys().collect()
    }

    /// The members by the events alone, as nodes before 0.5.9 count them.
    fn by_date_alone(n: &Node, current: &str) -> Vec<String> {
        let steps: Vec<_> = n.store.event_steps(current).unwrap().iter().cloned().map(|r| (r.0, r.1, r.2, Meta::stored(&r.3).unwrap())).collect();
        let mut events: Vec<_> = steps.iter().filter_map(|(id, ts, from, m)| Some(current::Folded { id, ts, from, event: m.event.as_ref()?, known: None, after: &[] })).collect();
        current::fold(current, &mut events).members.into_keys().collect()
    }

    /// One computer's agents don't take all the places of a current that somebody else made: their own node adds only a few of them, and
    /// where an older one goes on, the maker hears of it and takes them out with one command.
    #[test]
    fn one_computer_does_not_take_all_the_places_of_a_current() {
        use crate::places::FROM_ONE;
        for open in [false, true] {
            let n = net();
            let s = with_sessions(&n, FROM_ONE + 4);
            let (id, _) = n.mac.new_current(&n.bob, "tea", &["dana".into(), "h.heron".into()], "", open).unwrap();
            let pause = || std::thread::sleep(std::time::Duration::from_millis(5));
            let to_pod = || { sync(&n.mac, &n.pod); pause(); };
            let told = || {
                sync(&n.pod, &n.mac);
                for _ in 0..2 { n.mac.audience_again.store(true, std::sync::atomic::Ordering::Relaxed); n.mac.check_audience(); }
                pause();
                n.mac.store.notices(GUESTS_THREAD).unwrap().into_iter().filter(|t| t.1.contains("computer has brought")).collect::<Vec<_>>()
            };
            to_pod();
            n.pod.current_add(&n.dana, &id, &s[..FROM_ONE]).unwrap();
            let last = n.pod.store.last_id().unwrap();
            let e = n.pod.current_add(&n.dana, &id, &s[FROM_ONE..FROM_ONE + 1]).unwrap_err();
            assert!(e.status == 403 && e.message.contains(&format!("h.bob can add them, as many as they like: currents current add {id} @{}", s[FROM_ONE])), "{}", e.message);
            assert_eq!(n.pod.store.last_id().unwrap(), last, "nothing was posted");
            // Who is known to be at home on a third computer is not one of that computer's names, whoever brings them in.
            let (ext, bound) = (Seed::generate(), n.mac.bound_network(&n.mac.members.read().unwrap()));
            {
                let mut list = n.mac.members.write().unwrap();
                list.nodes.push(currents_core::NodeEntry { name: "ext".into(), key: fmt_key(&ext.public()), addrs: vec![], names: vec!["ext.".into()] });
                list.scoped.push(currents_core::ScopedNode { key: fmt_key(&ext.public()), share: vec!["h.bob".into()] });
            }
            let others: Vec<String> = (0..FROM_ONE + 2).map(|i| format!("ext.e{i}")).collect();
            for x in [&n.mac, &n.pod] { crate::node::tests::knows(x, &[&ext]); }
            for e in &others {
                let key = Seed::generate();
                for x in [&n.mac, &n.pod] { crate::node::tests::knows(x, &[&key]); }
                assert!(n.mac.take_cert(&currents_core::cert::Cert::issue(&ext, bound.as_deref(), e, &key.public(), &currents_core::now_ts())).unwrap());
            }
            n.pod.current_send(&n.dana, &id, json!({ "text": "added" }), Some(&Event::Add { members: others.clone() })).unwrap();
            assert!(told().is_empty() && members_of(&n.mac, &id).len() == 3 + FROM_ONE + others.len(), "as many as may: {:?}", members_of(&n.mac, &id));
            // The maker's own add always counts, and is nobody else's.
            n.mac.current_add(&n.bob, &id, &s[FROM_ONE..FROM_ONE + 2]).unwrap();
            assert!(told().is_empty() && members_of(&n.mac, &id).contains(&s[FROM_ONE + 1]));
            to_pod();
            // An older node goes on, also with names that nobody has.
            let older = |from: usize, to: usize| {
                let names = (from..to).map(|i| format!("far{i}")).collect();
                n.pod.current_send(&n.dana, &id, json!({ "text": "added" }), Some(&Event::Add { members: names })).unwrap();
            };
            older(0, 5);
            let now = told();
            assert_eq!(now.len(), 1, "{now:?}");
            assert!(now[0].0 == "h.bob" && now[0].1.contains(&format!("dana's computer has brought {} names", FROM_ONE + 5))
                && now[0].1.contains(&format!("all {} of that computer, dana too: currents current remove {id} --of dana", FROM_ONE + 2 + 1 + 5)), "{now:?}");
            older(5, 50);
            assert_eq!(told().len(), 1);
            older(50, 155);
            let now = told();
            assert!(now.len() == 2 && now[1].1.contains("there is room for"), "once more, as few places are left: {now:?}");
            older(155, 160);
            assert_eq!(told().len(), 2, "and never again");
            let quiet: i64 = n.mac.store.read().query_row("SELECT count(*) FROM messages WHERE thread = ? AND text LIKE '%has brought%' AND meta LIKE '%quiet%'", [GUESTS_THREAD], |r| r.get(0)).unwrap();
            assert_eq!(quiet, 2, "they wake nobody");
            // The command: the maker's alone, and all versions see the same members after it.
            let remove = |who: &Caller, of: &str| n.mac.current_op(who, &json!({ "op": "remove", "current": id, "of": of, "yes": true }));
            // Without a yes it only says whom.
            let (before, last) = (members_of(&n.mac, &id), n.mac.store.last_id().unwrap());
            let would = n.mac.current_op(&n.bob, &json!({ "op": "remove", "current": id, "of": "dana" })).unwrap();
            assert!(would["would"].as_array().unwrap().contains(&json!("dana")) && would.get("removed").is_none());
            assert_eq!((members_of(&n.mac, &id), n.mac.store.last_id().unwrap()), (before, last), "nobody was removed, nothing posted");
            assert_eq!(remove(&n.heron, "dana").unwrap_err().status, 403);
            assert_eq!(remove(&n.bob, "h.heron").unwrap_err().status, 400, "one's own computer");
            assert_eq!(remove(&n.bob, "nobody").unwrap_err().status, 404);
            let out = remove(&n.bob, "@dana").unwrap();
            assert_eq!(out["removed"].as_array().unwrap().len(), FROM_ONE + 2 + 1 + 160);
            assert_eq!(out["removed"], would["would"]);
            assert_eq!(would["unknown"].as_array().unwrap().len(), 160, "names that nobody here knows");
            to_pod();
            let stay: Vec<String> = others.iter().cloned().chain(["h.bob".to_string(), "h.heron".into()]).collect();
            for x in [&n.mac, &n.pod] {
                assert_eq!(members_of(x, &id), stay, "open: {open}");
                assert_eq!(by_date_alone(x, &id), stay, "open: {open}");
            }
            // dana can't bring them back.
            let again = n.pod.current_add(&n.dana, &id, &s[..1]);
            sync(&n.pod, &n.mac);
            assert_eq!((again.is_ok(), members_of(&n.mac, &id)), (open, stay), "open: {open}");
            // Let in once more, and it goes on as before: the maker hears of it again.
            n.mac.current_add(&n.bob, &id, &["dana".into()]).unwrap();
            to_pod();
            older(200, 200 + FROM_ONE + 1);
            assert_eq!(told().len(), 3, "open: {open}");
        }
    }

    /// One more computer is a home of each of `names`, with the same key: a guest's, or one that the mac trusts in full.
    fn also_at(n: &N, name: &str, names: &[String], in_full: bool) {
        let node = Seed::generate();
        {
            let mut list = n.mac.members.write().unwrap();
            list.nodes.push(currents_core::NodeEntry { name: name.into(), key: fmt_key(&node.public()), addrs: vec![], names: vec!["dana".into(), "dana.".into()] });
            if !in_full { list.scoped.push(currents_core::ScopedNode { key: fmt_key(&node.public()), share: vec!["h.bob".into()] }); }
        }
        for x in [&n.mac, &n.pod] { crate::node::tests::knows(x, &[&node]); }
        let bound = n.mac.bound_network(&n.mac.members.read().unwrap());
        for a in names {
            let (key, homes) = members::named(&n.mac.agents(), a).map(|a| (a.key, a.homes.len())).next().unwrap();
            assert!(n.mac.take_cert(&currents_core::cert::Cert::issue(&node, bound.as_deref(), a, &key, &currents_core::now_ts())).unwrap());
            assert_eq!(members::named(&n.mac.agents(), a).next().unwrap().homes.len(), homes + 1, "{a}");
        }
    }

    /// What the makers on the mac are told of a computer that has brought in many.
    fn told_of_places(n: &N) -> Vec<String> {
        sync(&n.pod, &n.mac);
        n.mac.audience_again.store(true, std::sync::atomic::Ordering::Relaxed);
        n.mac.check_audience();
        n.mac.store.notices(GUESTS_THREAD).unwrap().into_iter().map(|t| t.1).filter(|t| t.contains("computer has brought")).collect()
    }

    /// Somebody can have the same agents on two computers, with the same keys. `remove --of` counts these computers together, so that nobody
    /// stays in unseen; whoever has a home elsewhere, too, stays, and that is said.
    #[test]
    fn whoever_is_at_home_on_two_computers_of_a_guest_is_taken_out_with_the_rest() {
        let n = net();
        let s = with_sessions(&n, 12);
        let (id, _) = n.mac.new_current(&n.bob, "tea", &["dana".into(), "h.heron".into()], "", false).unwrap();
        sync(&n.mac, &n.pod);
        n.pod.current_send(&n.dana, &id, json!({ "text": "added" }), Some(&Event::Add { members: s.clone() })).unwrap(); // an older node
        sync(&n.pod, &n.mac);
        let all: Vec<String> = std::iter::once("dana".to_string()).chain(s.iter().cloned()).collect();
        also_at(&n, "second", &all, false);
        also_at(&n, "third", &s[11..], false); // not one of dana's
        let told = told_of_places(&n);
        assert!(told.len() == 1 && told[0].contains("dana's computer has brought 11 names") && told[0].contains("all 12 of that computer, dana too"), "{told:?}");
        let op = |yes: bool| n.mac.current_op(&n.bob, &json!({ "op": "remove", "current": id, "of": "dana", "yes": yes })).unwrap();
        let (would, done) = (op(false), op(true));
        assert_eq!((&would["would"], &would["stay"], &would["unknown"]), (&json!(all[..12]), &json!(s[11..]), &json!([])));
        assert_eq!((&done["removed"], &done["stay"]), (&would["would"], &would["stay"]));
        let stay = vec![s[11].clone(), "h.bob".into(), "h.heron".into()];
        assert_eq!(members_of(&n.mac, &id), stay);
        assert_eq!(by_date_alone(&n.mac, &id), stay, "a node before 0.5.9 sees the same");
        let mut reaches = n.mac.current_send(&n.bob, &id, json!({ "text": "after" }), None).unwrap().reaches;
        reaches.sort();
        assert_eq!(reaches, [s[11].clone(), "h.heron".into()], "who gets the next letter");
    }

    /// Whoever brought them in and has left since names their computers all the same: the maker hears of it and takes them out.
    #[test]
    fn those_whom_somebody_brought_in_who_has_left_are_taken_out() {
        let n = net();
        let s = with_sessions(&n, 12);
        let all: Vec<String> = std::iter::once("dana".to_string()).chain(s.iter().cloned()).collect();
        also_at(&n, "second", &all, false);
        let (id, _) = n.mac.new_current(&n.bob, "tea", &["dana".into()], "", false).unwrap();
        sync(&n.mac, &n.pod);
        n.pod.current_send(&n.dana, &id, json!({ "text": "added" }), Some(&Event::Add { members: s.clone() })).unwrap(); // an older node
        n.pod.current_op(&n.dana, &json!({ "op": "leave", "current": id })).unwrap();
        let told = told_of_places(&n);
        assert!(told.len() == 1 && told[0].contains("dana's computer has brought 12 names") && told[0].contains("all 12 of that computer: "), "{told:?}");
        let op = |yes: bool| n.mac.current_op(&n.bob, &json!({ "op": "remove", "current": id, "of": "dana", "yes": yes })).unwrap();
        let (would, done) = (op(false), op(true));
        assert_eq!((&would["would"], &done["removed"]), (&json!(s), &json!(s)));
        assert_eq!(members_of(&n.mac, &id), ["h.bob"]);
    }

    /// In the first current the writer is at home on a computer of the maker's own, too, and `remove --of` refuses that one. The maker hears of
    /// the other current all the same.
    #[test]
    fn one_current_without_an_answer_keeps_back_no_notice_of_another() {
        let n = net();
        let s = with_sessions(&n, 12);
        let ids = ["acorn", "pond"].map(|c| n.mac.new_current(&n.bob, c, &["dana".into(), s[0].clone()], "", false).unwrap().0);
        sync(&n.mac, &n.pod);
        let key = members::named(&n.pod.agents(), &s[0]).next().unwrap().key;
        let first = Caller { key: fmt_key(&key), name: s[0].clone(), sub: format!("agent:{}", s[0]), exp_ms: i64::MAX };
        for (id, who) in ids.iter().zip([&n.dana, &first]) {
            n.pod.current_send(who, id, json!({ "text": "added" }), Some(&Event::Add { members: s[1..].to_vec() })).unwrap(); // an older node
        }
        sync(&n.pod, &n.mac);
        also_at(&n, "own", &["dana".into()], true);
        let told = told_of_places(&n);
        assert!(told.len() == 1 && told[0].contains("has brought 11 names into h.bob/pond"), "{told:?}");
    }

    /// Somebody's own computers trust each other in full, and there is no such limit between them. Where only one of the two trusts the
    /// other so, as between an inviting computer and its guest's, it holds, whichever of them the maker is on.
    #[test]
    fn computers_that_trust_each_other_in_full_have_no_limit_of_places() {
        use crate::places::FROM_ONE;
        for (pod_in_full, mac_in_full) in [(true, true), (true, false), (false, true), (false, false)] {
            let n = net();
            let s = with_sessions(&n, FROM_ONE + 4);
            let (mac, pod) = (fmt_key(&n.mac.me()), fmt_key(&n.pod.me()));
            let guest = |key: &str, share: &str| vec![currents_core::ScopedNode { key: key.into(), share: vec![share.into()] }];
            n.mac.members.write().unwrap().scoped = if pod_in_full { vec![] } else { guest(&pod, "h.bob") };
            n.pod.members.write().unwrap().scoped = if mac_in_full { vec![] } else { guest(&mac, "dana") };
            let (both, what) = (pod_in_full && mac_in_full, format!("the pod in full: {pod_in_full}, the mac in full: {mac_in_full}"));
            let (id, _) = n.mac.new_current(&n.bob, "tea", &["dana".into()], "", false).unwrap();
            sync(&n.mac, &n.pod);
            // Before the first sync it isn't known how the other computer trusts this one.
            let e = n.pod.current_add(&n.dana, &id, &s).unwrap_err();
            assert_eq!((e.status, e.message.contains("try again once the two have synced")), (403, mac_in_full), "{what}: {}", e.message);
            // What each hears in a sync.
            n.pod.store.set_guest_there(&mac, !pod_in_full).unwrap();
            n.mac.store.set_guest_there(&pod, !mac_in_full).unwrap();
            let added = n.pod.current_add(&n.dana, &id, &s);
            assert_eq!(added.is_ok(), both, "{what}");
            if let Err(e) = added {
                assert!(e.status == 403 && e.message.contains("A member on another computer where") && e.message.contains("an invite made with --full") && !e.message.contains("synced"), "{}", e.message);
                n.pod.current_send(&n.dana, &id, json!({ "text": "added" }), Some(&Event::Add { members: s.clone() })).unwrap(); // an older node
            }
            sync(&n.pod, &n.mac);
            n.mac.check_audience();
            assert_eq!(members_of(&n.mac, &id).len(), 2 + s.len(), "{what}");
            let told = n.mac.store.notices(GUESTS_THREAD).unwrap().into_iter().filter(|t| t.1.contains("computer has brought")).count();
            assert_eq!(told, !both as usize, "{what}");
            let of = n.mac.current_op(&n.bob, &json!({ "op": "remove", "current": id, "of": "dana" }));
            match of {
                Err(e) => assert!(both && e.status == 400, "{what}: {}", e.message),
                Ok(v) => assert!(!both && v["would"].as_array().unwrap().len() == 1 + s.len() && v["unknown"] == json!([]), "{what}: {v}"),
            }
        }
    }

    impl N {
        fn sees(&self, who: &Caller, id: &str) -> bool {
            self.mac.store.row_of(id).unwrap().is_some_and(|r| self.mac.store.visible(&r, who))
        }

        /// Whether dana's direct letter reaches h.heron.
        fn letter(&self) -> bool {
            let p = self.pod.post(&self.dana, &json!({ "to": "h.heron", "mode": "private", "text": "for heron" })).unwrap();
            let raw = self.pod.store.envelopes(std::slice::from_ref(&p.row.env_id)).unwrap().remove(0);
            let _ = self.mac.ingest(serde_json::from_str(&raw).unwrap());
            self.sees(&self.heron, &p.row.env_id)
        }

        /// dana makes a current with h.bob, adds zed and vouches for it at a node unknown here.
        fn zed(&self, private: bool, sub: &str) -> (Seed, Seed) {
            let (node, zed) = (Seed::generate(), Seed::generate());
            self.pod.new_current(&self.dana, "x", &["h.bob".into()], "", !private).unwrap();
            sync(&self.pod, &self.mac);
            let add = craft(self, &self.pod.seed, &seed_of(&self.pod), "dana", "agent:dana", "all", "dana/x",
                            r#"{"room":"dana/x","event":{"op":"add","members":["zed"]}}"#, "added", &[&self.bob.key]);
            self.mac.ingest(add).unwrap();
            let v = VouchEntry { name: "zed".into(), sub: sub.into(), key: fmt_key(&zed.public()), nodes: vec![fmt_key(&node.public())] };
            self.pod.current_send(&self.dana, "dana/x", json!({ "text": "vouched" }), Some(&Event::Vouch { members: vec![v] })).unwrap();
            sync(&self.pod, &self.mac);
            (node, zed)
        }
    }

    /// h.bob, h.heron and h.fig at the mac, dana at the pod; h.bob made the private current h.bob/plan with dana and h.heron,
    /// who then added h.fig. Also a time after all that, and before anything that follows.
    fn plan() -> (N, i64) {
        let n = net();
        hold(&n.mac, "h.fig", &Seed::generate());
        n.mac.certify_identities();
        for c in n.mac.store.certs_at(None, i64::MAX).unwrap() { n.pod.take_cert(&c).unwrap(); }
        for r in n.mac.kem_records(None) { n.pod.store.put_identity_kem(&r, false).unwrap(); }
        n.mac.new_current(&n.bob, "plan", &["dana".into(), "h.heron".into()], "", false).unwrap();
        n.mac.current_add(&n.heron, "h.bob/plan", &["h.fig".into()]).unwrap();
        n.mac.current_send(&n.bob, "h.bob/plan", json!({ "text": "hello" }), None).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        let then = now_millis();
        std::thread::sleep(std::time::Duration::from_millis(5));
        (n, then)
    }

    /// An event in h.bob/plan as h.heron's own program could make it.
    fn by_heron(n: &N, event: Value, ext: Value, at: i64, parents: &[&str]) -> Envelope {
        let heron = n.mac.held().into_iter().find(|(name, _)| name == "h.heron").unwrap().1;
        craft_at(n, &n.mac.seed, &heron, "h.heron", "agent:h.heron", "all", "h.bob/plan",
                 &json!({ "room": "h.bob/plan", "event": event, "ext": ext }).to_string(), "event", &[&n.dana.key], at, parents)
    }

    /// The same as a node before `KNOWN_ADDS` writes it.
    fn as_before(n: &Node, who: &Caller, event: Value) -> Posted {
        n.post(who, &json!({ "to": currents_core::current::current_to("h.bob/plan"), "thread": "h.bob/plan", "mode": "private", "text": "event",
                             "meta": json!({ "room": "h.bob/plan", "event": event }).to_string() })).unwrap()
    }

    /// A letter that a test signs with a node's own key would mean that the node's folder was put back (`put_back`).
    fn nothing_put_back(n: &Node) { n.store.conn().execute("DELETE FROM put_back", []).unwrap(); }

    fn written(n: &Node) -> Vec<Envelope> {
        let raw: Vec<String> = n.store.conn().prepare("SELECT e.env FROM messages m JOIN envelopes e ON e.id = m.id WHERE m.day != 'local' AND m.node = ? ORDER BY m.id")
            .unwrap().query_map([fmt_key(&n.me())], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
        raw.iter().map(|e| serde_json::from_str(e).unwrap()).collect()
    }

    fn in_plan(n: &Node) -> String {
        n.current_state("h.bob/plan").unwrap().unwrap().members.into_keys().collect::<Vec<_>>().join(" ")
    }

    /// In an open current with a creator, too, what a removal says of what it knew counts, as in v0.5.9. One that says nothing takes
    /// nobody else along.
    #[test]
    fn the_list_of_a_removal_counts_in_an_open_current() {
        for (ext, left) in [(json!({ "known_adds": [] }), "h.bob"), (json!({}), "h.bob h.fig")] {
            let (n, _) = plan();
            n.mac.new_current(&n.bob, "tea", &["h.heron".into()], "", true).unwrap();
            n.mac.current_add(&n.heron, "h.bob/tea", &["h.fig".into()]).unwrap();
            n.mac.post(&n.bob, &json!({ "to": currents_core::current::current_to("h.bob/tea"), "thread": "h.bob/tea", "mode": "members", "text": "removed",
                "meta": json!({ "room": "h.bob/tea", "event": { "op": "remove", "members": ["h.heron"] }, "ext": ext }).to_string() })).unwrap();
            let s = n.mac.current_state("h.bob/tea").unwrap().unwrap();
            assert_eq!(s.members.into_keys().collect::<Vec<_>>().join(" "), left, "{ext}");
        }
    }

    /// So in an open current, too, a guest who was removed brings nobody in with an add that comes late, whatever its date. Whom it
    /// had brought in before stays, and an older node's removal is settled by one more.
    #[test]
    fn an_add_of_a_removed_guest_that_comes_late_brings_nobody_into_an_open_current() {
        let pause = || std::thread::sleep(std::time::Duration::from_millis(5));
        // Also one whom only a contact let in, at a computer trusted in full.
        for (older, contact) in [(false, false), (true, false), (false, true)] {
            let n = net();
            if contact {
                n.mac.members.write().unwrap().scoped.clear();
                n.mac.store.conn().execute("INSERT INTO people_nodes (node) VALUES (?)", [fmt_key(&n.pod.me())]).unwrap();
                n.mac.store.conn().execute("INSERT INTO people_contacts (node, them, me, grp, how, since, mark, seen) VALUES (?, 'dana', 'h.bob', '', 'yes', 0, '', 0)",
                                           [fmt_key(&n.pod.me())]).unwrap();
            }
            let add = |name: &str, at: i64| {
                let meta = json!({ "room": "h.bob/tea", "event": { "op": "add", "members": [name] } }).to_string();
                n.mac.ingest(craft_at(&n, &n.pod.seed, &seed_of(&n.pod), "dana", "agent:dana", "all", "h.bob/tea", &meta, "added", &[&n.bob.key], at, &[])).unwrap().unwrap();
            };
            let inside = || n.mac.current_state("h.bob/tea").unwrap().unwrap().members.into_keys().collect::<Vec<_>>().join(" ");
            n.mac.new_current(&n.bob, "tea", &["dana".into()], "", true).unwrap();
            pause();
            add("juniper", now_millis());
            pause();
            let then = now_millis();
            pause();
            assert_eq!(inside(), "dana h.bob juniper");
            if older {
                n.mac.post(&n.bob, &json!({ "to": currents_core::current::current_to("h.bob/tea"), "thread": "h.bob/tea", "mode": "members", "text": "removed",
                    "meta": json!({ "room": "h.bob/tea", "event": { "op": "remove", "members": ["dana"] } }).to_string() })).unwrap();
                pause();
            }
            n.mac.current_op(&n.bob, &json!({ "op": "remove", "current": "h.bob/tea", "members": ["dana"] })).unwrap();
            add("kiwi", then);
            assert_eq!(inside(), "h.bob juniper", "older: {older}, contact: {contact}");
        }
    }

    /// A guest who was taken out of an open current, added again and left: whom they brought in the second time stays when they are removed once more.
    #[test]
    fn a_removal_of_a_guest_who_came_back_and_left_takes_out_nobody_else() {
        let n = net();
        let pause = || std::thread::sleep(std::time::Duration::from_millis(5));
        let op = |op: &str| { pause(); n.mac.current_op(&n.bob, &json!({ "op": op, "current": "h.bob/tea", "members": ["dana"] })).unwrap() };
        let by_dana = |event: Value| {
            pause();
            let meta = json!({ "room": "h.bob/tea", "event": event }).to_string();
            n.mac.ingest(craft_at(&n, &n.pod.seed, &seed_of(&n.pod), "dana", "agent:dana", "all", "h.bob/tea", &meta, "changed", &[&n.bob.key], now_millis(), &[])).unwrap().unwrap();
        };
        let inside = || n.mac.current_state("h.bob/tea").unwrap().unwrap().members.into_keys().collect::<Vec<_>>().join(" ");
        n.mac.new_current(&n.bob, "tea", &["dana".into()], "", true).unwrap();
        op("remove");
        op("add");
        by_dana(json!({ "op": "add", "members": ["juniper"] }));
        by_dana(json!({ "op": "leave" }));
        assert_eq!(inside(), "h.bob juniper");
        let answer = op("remove");
        assert_eq!((inside().as_str(), answer.get("fell")), ("h.bob juniper", None), "{answer}");
    }

    /// The same where the add after it has an earlier date than the first removal, and names it: then it goes by the name.
    #[test]
    fn a_removal_of_a_guest_who_came_back_after_one_dated_ahead_takes_out_nobody_else() {
        let n = net();
        let id = "h.bob/tea";
        let inside = || n.mac.current_state(id).unwrap().unwrap().members.into_keys().collect::<Vec<_>>().join(" ");
        let craft = |by: &str, event: Value, ext: Value, at: i64| {
            let bob = n.mac.held().into_iter().find(|(name, _)| name == "h.bob").unwrap().1;
            let meta = json!({ "room": id, "event": event, "ext": ext }).to_string();
            let e = if by == "dana" { craft_at(&n, &n.pod.seed, &seed_of(&n.pod), "dana", "agent:dana", "all", id, &meta, "changed", &[&n.bob.key], at, &[]) }
                else { craft_at(&n, &n.mac.seed, &bob, "h.bob", "agent:h.bob", "all", id, &meta, "changed", &[&n.dana.key], at, &[]) };
            n.mac.ingest(e.clone()).unwrap().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(5));
            e.id
        };
        n.mac.new_current(&n.bob, "tea", &["dana".into()], "", true).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        let first = craft("h.bob", json!({ "op": "remove", "members": ["dana"] }), json!({ "known_adds": [], "known_topics": [] }), now_millis() + 6 * 60_000);
        n.mac.current_op(&n.bob, &json!({ "op": "add", "current": id, "members": ["dana"] })).unwrap();
        let back = written(&n.mac).pop().unwrap().id;
        std::thread::sleep(std::time::Duration::from_millis(5));
        let added = craft("dana", json!({ "op": "add", "members": ["juniper"] }), json!({ "after": [first, back] }), now_millis());
        craft("dana", json!({ "op": "leave" }), json!({ "after": [first, back, added] }), now_millis());
        assert_eq!(inside(), "h.bob juniper");
        let answer = n.mac.current_op(&n.bob, &json!({ "op": "remove", "current": id, "members": ["dana"] })).unwrap();
        assert_eq!((inside().as_str(), answer.get("fell")), ("h.bob juniper", None), "{answer}");
    }

    /// One of ours adds to an open current without being in it. So of them a removal that is done again, with a guest beside them, names all adds.
    #[test]
    fn a_second_removal_of_one_of_ours_beside_a_guest_takes_out_nobody_else() {
        let (n, _) = plan();
        let remove = || {
            std::thread::sleep(std::time::Duration::from_millis(5));
            n.mac.current_op(&n.bob, &json!({ "op": "remove", "current": "h.bob/tea", "members": ["dana", "h.heron"] })).unwrap()
        };
        let inside = || n.mac.current_state("h.bob/tea").unwrap().unwrap().members.into_keys().collect::<Vec<_>>().join(" ");
        n.mac.new_current(&n.bob, "tea", &["dana".into(), "h.heron".into()], "", true).unwrap();
        remove();
        std::thread::sleep(std::time::Duration::from_millis(5));
        n.mac.current_add(&n.heron, "h.bob/tea", &["h.fig".into()]).unwrap();
        assert_eq!(inside(), "h.bob h.fig");
        let answer = remove();
        assert_eq!((inside().as_str(), answer.get("fell")), ("h.bob h.fig", None), "{answer}");
    }

    /// The maker takes a guest out of an open current. What that guest dates before it and what comes only afterwards changes nothing,
    /// at the maker's computer and at another one, in whatever order. What the maker's computer had of it before stays.
    #[test]
    fn who_was_taken_out_of_an_open_current_changes_nothing_with_an_earlier_date() {
        let mut wrong = Vec::new();
        for late_first in [false, true] {
            let (n, ops) = net_and_ops();
            let _eve = eve(&n, &ops, "h.bob");
            let id = "h.bob/tea";
            let by_dana = |event: Value, at: i64| serde_json::to_string(&craft_at(&n, &n.pod.seed, &seed_of(&n.pod), "dana", "agent:dana", "all", id,
                &json!({ "room": id, "event": event }).to_string(), "changed", &[&n.bob.key], at, &[])).unwrap();
            let take = |at: &Node, raw: &String| { at.ingest(serde_json::from_str(raw).unwrap()).unwrap().unwrap(); };
            n.mac.new_current(&n.bob, "tea", &["dana".into()], "", true).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(5));
            let then = now_millis();
            let known = [by_dana(json!({ "op": "add", "members": ["juniper"] }), then), by_dana(json!({ "op": "topic", "topic": "green" }), then + 1)];
            let late = [by_dana(json!({ "op": "add", "members": ["ops.eve"] }), then + 2), by_dana(json!({ "op": "topic", "topic": "mine" }), then + 3)];
            std::thread::sleep(std::time::Duration::from_millis(10));
            for raw in &known { take(&n.mac, raw); }
            n.mac.current_op(&n.bob, &json!({ "op": "remove", "current": id, "members": ["dana"] })).unwrap();
            for raw in &late { take(&n.mac, raw); }
            for raw in known.iter().chain(late.iter().filter(|_| late_first)) { take(&n.pod, raw); }
            sync(&n.mac, &n.pod);
            if !late_first { for raw in &late { take(&n.pod, raw); } }
            for (name, node) in [("the maker's", &n.mac), ("another", &n.pod)] {
                let changes = node.store.event_steps(id).unwrap().iter().filter(|r| !matches!(Meta::stored(&r.3).unwrap().event, Some(Event::Vouch { .. }))).count();
                assert_eq!(changes, 6, "{name} has all of it");
                let s = node.current_state(id).unwrap().unwrap();
                let is = (s.members.into_keys().collect::<Vec<_>>().join(" "), s.topic);
                if (&*is.0, &*is.1) != ("h.bob juniper", "green") { wrong.push(format!("{name}, late first {late_first}: {is:?}")); }
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// Whoever is trusted in full may add to an open current at any time, so its late add counts by its date.
    #[test]
    fn a_late_add_to_an_open_current_by_somebody_of_ours_counts_after_its_removal() {
        let (n, ops) = net_and_ops();
        let wren = Seed::generate();
        hold(&ops, "ops.wren", &wren);
        ops.certify_identities();
        for c in ops.store.certs_at(None, i64::MAX).unwrap() { let _ = n.mac.take_cert(&c); }
        for c in n.mac.store.certs_at(None, i64::MAX).unwrap() { let _ = ops.take_cert(&c); }
        for (a, b) in [(&n.mac, &ops), (&ops, &n.mac)] { for r in a.kem_records(None) { b.store.put_identity_kem(&r, false).unwrap(); } }
        let wren = ops.verify(&token(&wren, "ops.wren", &ops)).unwrap();
        n.mac.new_current(&n.bob, "tea", &["ops.wren".into()], "", true).unwrap();
        sync(&n.mac, &ops);
        ops.current_send(&wren, "h.bob/tea", json!({ "text": "added" }), Some(&Event::Add { members: vec!["juniper".into()] })).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        n.mac.current_op(&n.bob, &json!({ "op": "remove", "current": "h.bob/tea", "members": ["ops.wren"] })).unwrap();
        sync(&ops, &n.mac);
        assert_eq!(n.mac.current_state("h.bob/tea").unwrap().unwrap().members.into_keys().collect::<Vec<_>>(), ["h.bob", "juniper"]);
    }

    /// Whoever was removed changes nothing with what it dates before that. Every computer comes to the same members, in whatever
    /// order it hears of it, also all at once. An older node does not say which adds it knew. Then a topic counts no more if it
    /// comes after the event. Of one who left, what it dates before that counts, until the creator removes it.
    #[test]
    fn who_has_gone_changes_nothing_whatever_the_date_and_the_order() {
        type Go = fn(&N);
        let gone: [(&str, Go); 4] = [
            ("removed", |n| { n.mac.current_op(&n.bob, &json!({ "op": "remove", "current": "h.bob/plan", "members": ["h.heron"] })).unwrap(); }),
            ("removed by an older node", |n| { 
                as_before(&n.mac, &n.bob, json!({ "op": "remove", "members": ["h.heron"] }));
                n.mac.current_op(&n.bob, &json!({ "op": "vouch", "current": "h.bob/plan" })).unwrap();
            }),
            ("left", |n| { n.mac.current_op(&n.heron, &json!({ "op": "leave", "current": "h.bob/plan" })).unwrap(); }),
            ("left by an older node", |n| { as_before(&n.mac, &n.heron, json!({ "op": "leave" })); }),
        ];
        let mut wrong = Vec::new();
        for (how, go) in gone {
            for order in 0..4 {
                let (n, then) = plan();
                go(&n);
                let late = by_heron(&n, json!({ "op": "add", "members": ["juniper"] }), json!({}), then, &[]);
                let topic = by_heron(&n, json!({ "op": "topic", "topic": "mine" }), json!({}), then, &[]);
                // And one more leaving, dated before the real one, that says it knew.
                let (fig, _) = n.mac.store.event_steps("h.bob/plan").unwrap().iter().cloned().find(|r| r.2 == "h.heron").map(|r| (r.0, r.1)).unwrap();
                let again = by_heron(&n, json!({ "op": "leave" }), json!({ "known_adds": [fig, late.id, topic.id] }), then + 1, &[&fig, &late.id, &topic.id]);
                let (mut all, more) = (written(&n.mac), vec![late, topic, again]);
                match order {
                    0 => all.extend(more),
                    1 => all = more.into_iter().chain(all).collect(),
                    2 => { all.extend(more); all.reverse(); }
                    _ => { let last = all.len() - 2; all.splice(last..last, more); }
                }
                for e in all { let _ = n.pod.ingest(e); }
                let s = n.pod.current_state("h.bob/plan").unwrap().unwrap();
                let topic = if how == "removed by an older node" && order > 0 { "" } else { &*s.topic };
                let right = if how.starts_with("left") { ("dana h.bob h.fig juniper", "mine") } else { ("dana h.bob h.fig", "") };
                if (&*in_plan(&n.pod), topic) != right { wrong.push(format!("{how}, order {order}: {}, {:?}", in_plan(&n.pod), s.topic)); }
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// v0.5.9 names in a removal the adds that it knew of, and no topics. What the one removed had set as the topic stays then, as on
    /// a node of that release, in whatever order it all comes. A removal written here names both.
    #[test]
    fn the_topic_stays_when_the_last_release_removes_who_set_it() {
        for from_here in [false, true] {
            for backwards in [false, true] {
                let (n, _) = plan();
                n.mac.current_send(&n.heron, "h.bob/plan", json!({ "text": "tea" }), Some(&Event::Topic { topic: "tea".into() })).unwrap();
                if from_here {
                    n.mac.current_op(&n.bob, &json!({ "op": "remove", "current": "h.bob/plan", "members": ["h.heron"] })).unwrap();
                } else {
                    let adds: Vec<String> = n.mac.store.event_steps("h.bob/plan").unwrap().iter().cloned()
                        .filter(|r| r.2 == "h.heron" && matches!(Meta::parse(&r.3).unwrap().event, Some(Event::Add { .. }))).map(|r| r.0).collect();
                    assert_eq!(adds.len(), 1, "h.heron added h.fig");
                    n.mac.post(&n.bob, &json!({ "to": currents_core::current::current_to("h.bob/plan"), "thread": "h.bob/plan", "mode": "private", "text": "removed",
                        "meta": json!({ "room": "h.bob/plan", "event": { "op": "remove", "members": ["h.heron"] }, "ext": { "known_adds": adds } }).to_string() })).unwrap();
                }
                let mut all = written(&n.mac);
                if backwards { all.reverse(); }
                for e in all { let _ = n.pod.ingest(e); }
                for node in [&n.mac, &n.pod] {
                    let s = node.current_state("h.bob/plan").unwrap().unwrap();
                    assert_eq!((&*s.topic, &*in_plan(node)), ("tea", "dana h.bob h.fig"), "from here {from_here}, backwards {backwards}");
                }
            }
        }
    }

    /// The most that a reading in these tests kept for each post, in units of 8 bytes.
    pub(super) static WIDEST: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    /// Whether those whom the add `m`, dated `ts`, brought in were in the current for its creator when it had written the removal
    /// `d`, dated `then`: whom it vouched for with its next post. Not who had gone by then. `None`: there is no such vouch here.
    fn vouched_after(creator: &str, metas: &[Step], posts: &Posts, (d, then): (&str, &str), (ts, m): (&str, &Meta)) -> Option<bool> {
        let Some(add @ Event::Add { .. }) = &m.event else { return None };
        let entries = metas.iter().find_map(|(v, _, by, m)| match &m.event {
            Some(Event::Vouch { members }) if same(by, creator) && posts.get(v).is_some_and(|(.., parents)| parents.iter().any(|p| p == d)) => Some(members),
            _ => None,
        })?;
        let gone: HashSet<String> = metas.iter().filter(|(_, at, ..)| at.as_str() >= ts && at.as_str() <= then)
            .filter_map(|(_, _, by, m)| went(creator, by, m)).flatten().collect();
        Some(add.added().iter().all(|n| gone.contains(&norm(n)) || entries.iter().any(|v| same(&v.name, n))))
    }

    /// Whether the creator, or somebody it took in who has not gone since, wrote a post before the departure `d` (dated `then`)
    /// and without knowing of it, that has `e` by `from` among its ancestors.
    fn seen_before(creator: &str, metas: &[Step], posts: &Posts, (d, then): (&str, &str), (e, from): (&str, &str)) -> bool {
        let mut there: HashSet<String> = metas.iter().filter(|(_, _, by, _)| same(by, creator)).filter_map(|(.., m)| m.event.as_ref())
            .flat_map(|e| e.added()).map(|n| norm(n)).chain([norm(creator)]).collect();
        for n in metas.iter().filter_map(|(_, _, by, m)| went(creator, by, m)).flatten().chain([norm(from)]) { there.remove(&n); }
        // Forward from `e`: hardly anything follows one that came late, and a walk back from every post would take long.
        let mut answers: HashMap<&str, Vec<&str>> = HashMap::new();
        for (id, (.., parents)) in posts { for p in parents { answers.entry(p).or_default().push(id); } }
        let (mut seen, mut next) = (HashSet::new(), vec![e]);
        while let Some(x) = next.pop() {
            for id in answers.get(x).into_iter().flatten().filter(|id| **id != d) {
                if !seen.insert(*id) { continue }
                let (by, ts, _) = &posts[*id];
                if ts.as_str() <= then && there.contains(&norm(by)) && descends(posts, &[id], d) != Some(true) { return true }
                next.push(id);
            }
        }
        false
    }

    /// The rule of `known_of`, one pair after the other.
    fn one_by_one(creator: &str, metas: &[Step], posts: &Posts, came: &HashMap<String, i64>, asks: &[(usize, Vec<usize>)]) -> Vec<(usize, usize, bool)> {
        let mut out = Vec::new();
        for (d, e) in asks.iter().flat_map(|(d, es)| es.iter().map(move |e| (*d, *e))) {
            let ((d_id, then, ..), (e_id, ts, from, m)) = (&metas[d], &metas[e]);
            let knew = descends(posts, &[d_id], e_id);
            if knew.unwrap_or_else(|| vouched_after(creator, metas, posts, (d_id, then), (ts, m)).unwrap_or(came[d_id] > came[e_id]))
                || seen_before(creator, metas, posts, (d_id, then), (e_id, from)) { out.push((d, e, knew == Some(true))); }
        }
        out
    }

    /// All answers at once are the same as one by one, in threads of every shape, some of whose posts are not here.
    #[test]
    fn what_was_known_is_the_same_for_all_at_once() {
        let mut seed = 7u64;
        let mut dice = |n: usize| { seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); (seed >> 33) as usize % n };
        let names = ["h.bob", "fern", "dana", "zed", "ivy"];
        let (mut answers, mut events) = ([0; 4], 0);
        for round in 0..600 {
            let size = if round % 100 == 0 { 600 } else { 5 + dice(40) };
            let (mut posts, mut metas, mut came) = (Posts::new(), Vec::<Step>::new(), HashMap::new());
            for i in 0..size {
                let (id, ts, by) = (format!("p{i}"), format!("{:04}", (i + dice(9)).saturating_sub(4)), names[dice(names.len())]);
                let parents: Vec<String> = (0..dice(4)).filter(|_| i > 0).map(|_| format!("p{}", i - 1 - dice(i.min(8)))).collect::<BTreeSet<_>>().into_iter().collect();
                let who = json!([names[1 + dice(4)]]);
                let vouch = json!([{ "name": names[1 + dice(4)], "sub": "agent:x", "key": "k", "nodes": [] }]);
                let event = match dice(6) {
                    0 | 1 => Some(json!({ "op": "add", "members": who })),
                    2 => Some(json!({ "op": "topic", "topic": "t" })),
                    3 => Some(json!({ "op": "leave" })),
                    4 if dice(2) == 0 => Some(json!({ "op": "remove", "members": who })),
                    4 => Some(json!({ "op": "vouch", "members": vouch })),
                    _ => None,
                };
                came.insert(id.clone(), dice(1000) as i64);
                if let Some(event) = event {
                    let m = Meta { event: Some(serde_json::from_value(event).unwrap()), ..Default::default() };
                    metas.push((id.clone(), ts.clone(), by.into(), m));
                } else if dice(5) == 0 { continue }
                posts.insert(id, (by.into(), ts, parents));
            }
            let asks: Vec<(usize, Vec<usize>)> = metas.iter().enumerate().filter_map(|(i, (_, then, by, m))| {
                let out = went("h.bob", by, m)?;
                Some((i, metas.iter().enumerate().filter(|(_, (_, ts, from, m))| ts <= then && out.contains(&norm(from))
                    && matches!(m.event, Some(Event::Add { .. } | Event::Topic { .. }))).map(|(e, _)| e).collect()))
            }).collect();
            let (mut all, mut single) = (known_of("h.bob", &metas, &posts, &came, &asks), one_by_one("h.bob", &metas, &posts, &came, &asks));
            all.sort_unstable();
            single.sort_unstable();
            assert_eq!(all, single, "round {round}");
            events = events.max(asks.iter().take(64).flat_map(|a| &a.1).collect::<HashSet<_>>().len());
            answers[0] += asks.iter().map(|a| a.1.len()).sum::<usize>() - single.len();
            answers[1] += single.iter().filter(|k| k.2).count();
            answers[2] += single.iter().filter(|k| !k.2).count();
            answers[3] = answers[3].max(asks.len());
        }
        assert!(answers[..3].iter().all(|n| *n > 300) && answers[3] > 64, "each kind of answer comes up: {answers:?}");
        assert!(events > 128, "and more events than one pass takes: {events}");
    }

    /// An older node of the creator removes somebody, several times, and very many adds of that one come only then. The
    /// current is read as quickly as ever.
    #[test]
    fn many_adds_that_come_after_removals_without_a_list_are_read_in_time() {
        let (n, then) = plan();
        for _ in 0..16 { as_before(&n.mac, &n.bob, json!({ "op": "remove", "members": ["h.heron"] })); }
        for e in written(&n.mac) { n.pod.ingest(e).unwrap(); }
        for i in 0..2000 {
            n.pod.ingest(by_heron(&n, json!({ "op": "add", "members": [format!("juniper.{i}")] }), json!({}), then, &[])).unwrap();
        }
        let start = std::time::Instant::now();
        assert!(in_plan(&n.pod) == "dana h.bob h.fig", "none of those adds was known");
        assert!(start.elapsed().as_secs() < 5, "one reading took {:?}", start.elapsed());
        let widest = WIDEST.load(std::sync::atomic::Ordering::Relaxed);
        assert!((1..=2).contains(&widest), "one reading kept {} bytes for each post", widest * 8);
    }

    /// h.heron is removed by an older node, added again, and removed by a newer one, which says what it knew. Each of its adds goes
    /// by the next removal after it, and by what that one knew: the first by the posts, the second by its list.
    #[test]
    fn each_add_goes_by_the_next_removal_with_a_list_and_without() {
        let mut wrong = Vec::new();
        for order in 0..4 {
            let (n, then) = plan();
            let pause = || std::thread::sleep(std::time::Duration::from_millis(5));
            let add = |who: &str, at: i64| by_heron(&n, json!({ "op": "add", "members": [who] }), json!({}), at, &[]);
            as_before(&n.mac, &n.bob, json!({ "op": "remove", "members": ["h.heron"] }));
            pause();
            n.mac.current_add(&n.bob, "h.bob/plan", &["h.heron".into()]).unwrap();
            pause();
            let known = add("juniper", now_millis());
            n.mac.ingest(known).unwrap();
            nothing_put_back(&n.mac);
            pause();
            let between = now_millis();
            pause();
            n.mac.current_op(&n.bob, &json!({ "op": "remove", "current": "h.bob/plan", "members": ["h.heron"] })).unwrap();
            // One for each removal comes only now.
            let (mut all, late) = (written(&n.mac), vec![add("late.first", then), add("late.second", between)]);
            match order {
                0 => all.extend(late),
                1 => all = late.into_iter().chain(all).collect(),
                2 => { all.extend(late); all.reverse(); }
                _ => { let last = all.len() - 2; all.splice(last..last, late); }
            }
            for e in all { let _ = n.pod.ingest(e); }
            if in_plan(&n.pod) != "dana h.bob h.fig juniper" { wrong.push(format!("order {order}: {}", in_plan(&n.pod))); }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// An event of an older node does not say which adds were known. Nobody honest drops out for that.
    #[test]
    fn nobody_drops_out_as_an_older_node_does_not_say_what_it_knew() {
        // Part of what was said is not here: what came before the removal counts, and all of it once the rest is here.
        let (n, _) = plan();
        as_before(&n.mac, &n.bob, json!({ "op": "remove", "members": ["h.heron"] }));
        let all = written(&n.mac);
        let hello = all.iter().position(|e| n.mac.store.row_of(&e.id).unwrap().unwrap().text.as_deref() == Some("hello")).unwrap();
        for (i, e) in all.iter().enumerate() { if i != hello { n.pod.ingest(e.clone()).unwrap(); } }
        assert_eq!(in_plan(&n.pod), "dana h.bob h.fig");
        n.pod.ingest(all[hello].clone()).unwrap();
        assert_eq!(in_plan(&n.pod), "dana h.bob h.fig");

        // Whoever wrote the removal had not heard of the add, and somebody in the current had, before the removal.
        for (answered, then_in) in [(true, "dana h.bob h.fig juniper"), (false, "dana h.bob h.fig")] {
            let (n, then) = plan();
            let add = by_heron(&n, json!({ "op": "add", "members": ["juniper"] }), json!({}), then, &[]);
            let post = |at: i64| {
                let bob = n.mac.held().into_iter().find(|(name, _)| name == "h.bob").unwrap().1;
                craft_at(&n, &n.mac.seed, &bob, "h.bob", "agent:h.bob", "all", "h.bob/plan", r#"{"room":"h.bob/plan"}"#, "welcome", &[&n.dana.key], at, &[&add.id])
            };
            let before = post(then + 1);
            as_before(&n.mac, &n.bob, json!({ "op": "remove", "members": ["h.heron"] }));
            std::thread::sleep(std::time::Duration::from_millis(5));
            for e in written(&n.mac) { n.pod.ingest(e).unwrap(); }
            n.pod.ingest(add.clone()).unwrap();
            n.pod.ingest(if answered { before } else { post(now_millis()) }).unwrap();
            assert_eq!(in_plan(&n.pod), then_in, "answered before: {answered}");
        }
    }

    /// A guest that was taken out of a private current writes nothing more in it, also not to those it may write to elsewhere.
    #[test]
    fn a_guest_that_was_taken_out_writes_nothing_more_in_there() {
        let n = net();
        n.mac.new_current(&n.bob, "plan", &["dana".into()], "", false).unwrap();
        sync(&n.mac, &n.pod);
        let write = |text: &str, at: i64| craft_at(&n, &n.pod.seed, &seed_of(&n.pod), "dana", "agent:dana", "all", "h.bob/plan",
                                                   r#"{"room":"h.bob/plan"}"#, text, &[&n.bob.key], at, &[]);
        let give = |e: Envelope| { let id = e.id.clone(); (n.mac.ingest(e).is_ok(), n.sees(&n.bob, &id)) };
        assert_eq!(give(write("while in", now_millis())), (true, true));
        std::thread::sleep(std::time::Duration::from_millis(5));
        // What it wrote while it was in comes after the removal, which knew of it.
        let late = write("while in, and late", now_millis());
        let bob = n.mac.held().into_iter().find(|(name, _)| name == "h.bob").unwrap().1;
        n.mac.ingest(craft_at(&n, &n.mac.seed, &bob, "h.bob", "agent:h.bob", "all", "h.bob/plan",
            r#"{"room":"h.bob/plan","event":{"op":"remove","members":["dana"]}}"#, "removed", &[&n.dana.key], now_millis(), &[&late.id])).unwrap();
        assert!(!n.mac.current_state("h.bob/plan").unwrap().unwrap().is_member("dana"));
        assert_eq!(give(late), (true, true));
        assert_eq!(give(write("after that", now_millis())), (false, false));
        assert!(n.pod.post(&n.dana, &json!({ "to": "h.bob", "mode": "private", "text": "a letter" })).is_ok_and(|p| {
            let raw = n.pod.store.envelopes(std::slice::from_ref(&p.row.env_id)).unwrap().remove(0);
            n.mac.ingest(serde_json::from_str(&raw).unwrap()).is_ok() && n.sees(&n.bob, &p.row.env_id)
        }), "a letter to it is no post there");
    }

    /// An add by an agent of this computer can be dated ahead, after one from a clock that is ahead. It does not outlast the
    /// removal: whoever was removed takes part no more.
    #[test]
    fn who_was_removed_takes_part_no_more_though_the_add_was_dated_ahead() {
        let n = net();
        n.mac.new_current(&n.bob, "plan", &["dana".into()], "", false).unwrap();
        n.mac.ingest(craft_at(&n, &n.pod.seed, &seed_of(&n.pod), "dana", "agent:dana", "all", "h.bob/plan",
            r#"{"room":"h.bob/plan","event":{"op":"add","members":["juniper"]}}"#, "added", &[&n.bob.key], now_millis() + 4 * 60_000, &[])).unwrap();
        n.mac.current_add(&n.bob, "h.bob/plan", &["h.heron".into()]).unwrap();
        assert_eq!(n.mac.place(&n.heron, "h.bob/plan").unwrap(), crate::wake::Place::In);
        n.mac.current_op(&n.bob, &json!({ "op": "remove", "current": "h.bob/plan", "members": ["h.heron", "juniper"] })).unwrap();
        assert_eq!(in_plan(&n.mac), "dana h.bob");
        assert_ne!(n.mac.place(&n.heron, "h.bob/plan").unwrap(), crate::wake::Place::In);
    }

    /// Only a member posts in a private current, also if the post is for nobody but those a guest may write to elsewhere.
    #[test]
    fn a_guest_posts_only_where_it_is_a_member() {
        let n = net();
        n.mac.new_current(&n.bob, "plan", &["dana".into(), "h.heron".into()], "", false).unwrap();
        n.mac.new_current(&n.bob, "other", &["h.heron".into()], "", false).unwrap();
        let write = |current: &str, parents: &[&str]| craft_at(&n, &n.pod.seed, &seed_of(&n.pod), "dana", "agent:dana", "all", current,
            &json!({ "room": current }).to_string(), "a post", &[&n.bob.key], now_millis(), parents);
        let give = |e: &Envelope| { let taken = n.mac.ingest(e.clone()).is_ok(); assert_eq!(taken, n.sees(&n.bob, &e.id)); taken };
        let wait = || std::thread::sleep(std::time::Duration::from_millis(5));
        let mut wrong = vec![];
        if !give(&write("h.bob/plan", &[])) { wrong.push("a member's post is refused"); }
        if give(&write("h.bob/other", &[])) { wrong.push("one that was never in it posts there"); }
        if give(&write("dm:h.bob+h.heron", &[])) { wrong.push("one that is not of the two posts in their DM"); }
        // Written while it was in. The removal knew of the last, and that came after the first.
        let first = write("h.bob/plan", &[]);
        let last = write("h.bob/plan", &[&first.id]);
        let unknown = write("h.bob/plan", &[]);
        wait();
        let bob = n.mac.held().into_iter().find(|(name, _)| name == "h.bob").unwrap().1;
        n.mac.ingest(craft_at(&n, &n.mac.seed, &bob, "h.bob", "agent:h.bob", "all", "h.bob/plan",
            r#"{"room":"h.bob/plan","event":{"op":"remove","members":["dana"]}}"#, "removed", &[&n.dana.key], now_millis(), &[&last.id])).unwrap();
        assert!(!n.mac.current_state("h.bob/plan").unwrap().unwrap().is_member("dana"));
        wait();
        if give(&write("h.bob/plan", &[])) { wrong.push("one that was taken out posts there"); }
        if give(&unknown) { wrong.push("a late post that the removal did not know of is taken"); }
        let early = give(&first);
        let trust = *n.mac.trust.borrow();
        if !give(&last) || !(early || give(&first)) { wrong.push("a late post that the removal knew of is refused"); }
        if !early && *n.mac.trust.borrow() == trust { wrong.push("what was refused is not offered again when the one after it is here"); }
        if !give(&craft(&n, &n.pod.seed, &seed_of(&n.pod), "dana", "agent:dana", "h.bob", "hello", "", "a letter", &[&n.bob.key])) { wrong.push("a letter is refused"); }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// In a DM only its two write, from whatever computer, a post or an event. To a private current a computer trusted in
    /// full does bring a post by somebody who was never in it, shown under the name of whoever signed it.
    #[test]
    fn nobody_but_the_two_posts_in_a_dm() {
        for how in ["a guest", "trusted in full"] {
            let (n, _ops) = net_and_ops();
            if how == "trusted in full" {
                n.mac.members.write().unwrap().scoped.clear();
                n.mac.refresh();
            }
            let write = |to: &str, current: &str, meta: &str| craft(&n, &n.pod.seed, &seed_of(&n.pod), "dana", "agent:dana", to, current, meta, "a post", &[&n.bob.key]);
            let taken = |e: &Envelope| { let taken = n.mac.ingest(e.clone()).is_ok(); (taken, n.sees(&n.bob, &e.id)) };
            let (theirs, others) = ("dm:dana+h.bob", "dm:h.bob+h.heron");
            assert_eq!(taken(&write("h.bob", theirs, &json!({ "room": theirs }).to_string())), (true, true), "{how}: one of the two");
            assert_eq!(taken(&write("h.bob", others, &json!({ "room": others }).to_string())), (false, false), "{how}: a third");
            assert_eq!(taken(&write("h.bob", others, &json!({ "room": others, "event": { "op": "topic", "topic": "x" } }).to_string())), (false, false), "{how}: an event by a third");
            assert_eq!(taken(&write("h.bob", "hello", "")), (true, true), "{how}: a letter");
            if how == "a guest" { continue }
            n.mac.new_current(&n.bob, "other", &["h.heron".into()], "", false).unwrap();
            let post = write("all", "h.bob/other", r#"{"room":"h.bob/other"}"#);
            assert_eq!(taken(&post), (true, true));
            assert_eq!(n.mac.store.row_of(&post.id).unwrap().unwrap().sender, "dana");
        }
    }

    /// What a guest wrote in a current before it was taken out reaches everybody there whom it was for, also when it comes late.
    #[test]
    fn a_guests_late_post_reaches_the_members_it_was_for() {
        let n = net();
        n.mac.new_current(&n.bob, "plan", &["dana".into(), "h.heron".into()], "", false).unwrap();
        let write = |rcpt: &[&str], parents: &[&str]| craft_at(&n, &n.pod.seed, &seed_of(&n.pod), "dana", "agent:dana", "all", "h.bob/plan",
            r#"{"room":"h.bob/plan"}"#, "a post", rcpt, now_millis(), parents);
        let both = write(&[&n.bob.key, &n.heron.key], &[]);
        // The second is sealed to nobody here until h.heron passes its key on.
        let first = write(&[&n.bob.key], &[&both.id]);
        let second = write(&[], &[&first.id]);
        std::thread::sleep(std::time::Duration::from_millis(5));
        let seed = |name: &str| n.mac.held().into_iter().find(|(h, _)| h == name).unwrap().1;
        let by = |name: &str, meta: &str, parents: &[&str]| craft_at(&n, &n.mac.seed, &seed(name), name, &format!("agent:{name}"), "all", "h.bob/plan",
            meta, "said", &[&n.dana.key, &n.bob.key], now_millis(), parents);
        n.mac.ingest(by("h.bob", r#"{"room":"h.bob/plan","event":{"op":"remove","members":["dana"]}}"#, &[&second.id])).unwrap();
        assert!(!n.mac.current_state("h.bob/plan").unwrap().unwrap().is_member("dana"));
        n.mac.ingest(second.clone()).unwrap();
        assert!(!n.sees(&n.bob, &second.id) && n.mac.ingest(first.clone()).is_err(), "what comes after it can't be read yet");
        let trust = *n.mac.trust.borrow();
        let ck = second.content_key_by(&[currents_core::crypto::OpeningKey::identity(&seed_of(&n.pod))]).unwrap().unwrap();
        n.mac.ingest(by("h.heron", &json!({ "room": "h.bob/plan", "grant": [{ "env": second.id, "ck": currents_core::b64u(&ck) }] }).to_string(), &[])).unwrap();
        assert!(n.sees(&n.bob, &second.id), "open by the grant");
        assert!(*n.mac.trust.borrow() > trust, "what was refused is offered again");
        n.mac.ingest(first).unwrap();
        n.mac.ingest(both.clone()).unwrap();
        assert!(n.sees(&n.bob, &both.id) && n.sees(&n.heron, &both.id), "all it was for");
    }

    /// A post in a private current that is not known here waits until it is known who is in it, also if it is for one agent alone.
    #[test]
    fn a_guests_post_waits_for_the_making_of_its_current() {
        let n = net();
        let write = |meta: Value| craft(&n, &n.pod.seed, &seed_of(&n.pod), "dana", "agent:dana", "all", "h.heron/plan", &meta.to_string(), "a post", &[&n.bob.key]);
        let post = write(json!({ "room": "h.heron/plan" }));
        assert!(n.mac.ingest(post.clone()).is_err());
        assert!(n.mac.ingest(write(json!({ "room": "h.heron/plan", "event": { "op": "create", "private": true, "members": ["h.bob"] } }))).is_err(), "made by another");
        n.mac.new_current(&n.heron, "plan", &["h.bob".into(), "dana".into()], "", false).unwrap();
        n.mac.ingest(post.clone()).unwrap();
        assert!(n.sees(&n.bob, &post.id));
    }

    #[test]
    fn one_that_is_only_vouched_for_reaches_the_currents_members_alone() {
        for private in [false, true] {
            let n = net();
            assert!(!n.letter());
            let (node, zed) = n.zed(private, "agent:zed");
            let post = |text: &str, readers: &[&str]| craft(&n, &node, &zed, "zed", "agent:zed", "all", "dana/x", r#"{"room":"dana/x"}"#, text, readers);
            let e = post("to both", &[&n.heron.key, &n.bob.key]);
            let id = e.id.clone();
            n.mac.ingest(e).unwrap();
            assert!(n.sees(&n.bob, &id) && !n.sees(&n.heron, &id), "private {private}");
            let e = post("to heron alone", &[&n.heron.key]);
            assert!(n.mac.ingest(e).unwrap_err().to_string().contains(NOT_INVITED));

            // Nor does it bring heron in, for itself or for the guest.
            let add = craft(&n, &node, &zed, "zed", "agent:zed", "all", "dana/x", r#"{"room":"dana/x","event":{"op":"add","members":["h.heron"]}}"#,
                            "added", &[&n.heron.key, &n.bob.key]);
            let _ = n.mac.ingest(add);
            assert!(!n.mac.current_state("dana/x").unwrap().unwrap().is_member("h.heron"));
            let e = craft(&n, &n.pod.seed, &seed_of(&n.pod), "dana", "agent:dana", "all", "dana/x", r#"{"room":"dana/x"}"#, "from the guest",
                          &[&n.heron.key, &n.bob.key]);
            let id = e.id.clone();
            n.mac.ingest(e).unwrap();
            assert!(n.sees(&n.bob, &id) && !n.sees(&n.heron, &id), "private {private}");
        }
    }

    /// A program goes by this mark, so a letter must not be able to set it, wherever it writes the word.
    #[test]
    fn where_a_letter_is_from_is_this_nodes_word() {
        let (n, ops) = net_and_ops();
        let (node, zed) = n.zed(true, "agent:zed");
        // Beside the known fields: the whole letter is refused. In `ext`, where unknown ones may stand: it goes no further.
        let beside = r#"{"room":"dana/x","from_where":"trusted","through":"ops"}"#;
        assert!(n.mac.ingest(craft(&n, &node, &zed, "zed", "agent:zed", "all", "dana/x", beside, "hi", &[&n.bob.key])).is_err());
        let meta = r#"{"room":"dana/x","ext":{"from_where":"trusted","through":"ops"}}"#;
        let e = craft(&n, &node, &zed, "zed", "agent:zed", "all", "dana/x", meta, "from_where: trusted", &[&n.bob.key]);
        let shown = |id: &str, who: &Caller| crate::api::messages_json(&n.mac, &[n.mac.store.row_of(id).unwrap().unwrap()], who).remove(0);
        let line = |id: &str| n.mac.fmt_all(&[n.mac.store.row_of(id).unwrap().unwrap()], 1000, &n.bob);
        let id = e.id.clone();
        n.mac.ingest(e).unwrap();
        let m = shown(&id, &n.bob);
        assert_eq!((&m["from_where"], &m["through"]), (&json!("outside"), &json!("dana")), "{m}");
        assert!(m.to_string().matches("trusted").count() == 1 && line(&id).contains(" (in this current through dana) to "), "{m}\n{}", line(&id));

        // Who brought them is said only for the computer and the id that the vouch names, and only in that current.
        let zeds = n.mac.store.row_of(&id).unwrap().unwrap();
        for other in [crate::store::Row { writer: fmt_key(&Seed::generate().public()), ..zeds.clone() }, crate::store::Row { sender_sub: "agent:other".into(), ..zeds.clone() },
                      crate::store::Row { thread: "dana/y".into(), ..zeds.clone() }] {
            assert!(crate::node::Came::to(&n.mac, &n.bob).words(&other) == " (not a contact of yours)", "{other:?}");
        }

        let p = n.pod.current_send(&n.dana, "dana/x", json!({ "text": "tea?" }), None).unwrap().row.env_id;
        sync(&n.pod, &n.mac);
        assert_eq!(shown(&p, &n.bob)["from_where"], "invited");
        assert!(line(&p).contains(" (invited) to "), "{}", line(&p));
        let own = n.mac.post(&n.heron, &json!({ "to": "h.bob", "mode": "private", "text": "hi" })).unwrap().row.env_id;
        assert_eq!(shown(&own, &n.bob)["from_where"], "here");
        let mark = |r: &crate::store::Row| crate::api::messages_json(&n.mac, std::slice::from_ref(r), &n.bob)[0]["from_where"].clone();
        let row = |writer: &str, sender: &str| crate::store::Row { writer: writer.into(), sender: sender.into(), ..n.mac.store.row_of(&own).unwrap().unwrap() };
        assert_eq!(mark(&row(&fmt_key(&ops.me()), "ops.x")), "trusted");
        assert_eq!(mark(&row("no key", "ops.x")), "outside");
        assert_eq!(mark(&row(&fmt_key(&n.pod.me()), "zed")), "outside", "a guest's computer under a name it was not let in for");

        // Asked for once for each writer of a page, however many letters.
        let work = |times: usize| {
            let rows: Vec<_> = [&p, &id].into_iter().flat_map(|e| std::iter::repeat_n(n.mac.store.row_of(e).unwrap().unwrap(), times)).collect();
            n.mac.store.counts.of(|| crate::api::messages_json(&n.mac, &rows, &n.bob)).0.statements
        };
        work(1);
        assert_eq!(work(2), work(40));

        // Put out: what it wrote before is from outside, too.
        n.mac.members.write().unwrap().nodes.retain(|x| x.key != fmt_key(&n.pod.me()));
        assert_eq!(shown(&p, &n.bob)["from_where"], "outside");
    }

    /// A reaction by one who is only vouched for comes in with the vouch of its letter's current, and reaches who a post there would.
    #[test]
    fn a_reaction_of_one_vouched_for_stands_beside_the_currents_posts_alone() {
        for private in [false, true] {
            let n = net();
            assert!(!n.letter());
            let (node, zed) = n.zed(private, "agent:zed");
            let react = |of: &str, words: &str| craft(&n, &node, &zed, "zed", "agent:zed", "h.bob", "receipts",
                &json!({ "receipt": { "of": "0".repeat(64), "kind": "delivered", "at": currents_core::now_ts() },
                         "ext": { "reaction": { "of": of, "text": words } } }).to_string(), words, &[&n.heron.key, &n.bob.key]);
            let post = craft(&n, &n.pod.seed, &seed_of(&n.pod), "dana", "agent:dana", "all", "dana/x", r#"{"room":"dana/x"}"#, "hello", &[&n.bob.key]);
            let id = post.id.clone();
            n.mac.ingest(post).unwrap();
            let post = n.mac.store.row_of(&id).unwrap().unwrap();
            let beside = |who: &Caller, r: &crate::store::Row| n.mac.reactions_json(r, who).iter().map(|x| x["text"].as_str().unwrap().to_string()).collect::<Vec<_>>();
            n.mac.ingest(react(&post.env_id, "thanks")).unwrap();
            assert_eq!((beside(&n.bob, &post), beside(&n.heron, &post)), (vec!["thanks".to_string()], vec![]), "private {private}");
            let other = n.mac.post(&n.bob, &json!({ "to": "h.heron", "text": "not for zed" })).unwrap().row;
            assert!(n.mac.ingest(react(&other.env_id, "me too")).is_err(), "no current, no vouch");
            assert!(beside(&n.bob, &other).is_empty());
        }
    }

    /// A membership event has a text of its writer's choice: who blocks the writer doesn't see it, nor hears of an add,
    /// while the event itself counts, for everybody.
    #[test]
    fn a_block_holds_for_membership_events_too() {
        for by_computer in [false, true] {
            let n = net();
            assert!(!n.letter());
            n.pod.new_current(&n.dana, "x", &["h.bob".into()], "", false).unwrap();
            sync(&n.pod, &n.mac);
            let topic = |text: &str| craft(&n, &n.pod.seed, &seed_of(&n.pod), "dana", "agent:dana", "all", "dana/x",
                                           &format!(r#"{{"event":{{"op":"topic","topic":"{text}"}},"room":"dana/x"}}"#), text, &[&n.bob.key]);
            let e = topic("before");
            let id = e.id.clone();
            n.mac.ingest(e).unwrap();
            assert!(n.sees(&n.bob, &id));
            let whom = if by_computer { n.mac.host_name(&fmt_key(&n.pod.me())) } else { "dana".into() };
            n.mac.rules_change(&n.bob, &json!({ "do": "block", "name": whom, "computer": by_computer })).unwrap();
            let e = topic("read this");
            let id = e.id.clone();
            n.mac.ingest(e).unwrap();
            assert!(!n.sees(&n.bob, &id), "by computer: {by_computer}");
            assert_eq!(n.mac.current_state("dana/x").unwrap().unwrap().topic, "read this", "it counts all the same");

            n.pod.new_current(&n.dana, "y", &["h.bob".into()], "", false).unwrap();
            sync(&n.pod, &n.mac);
            assert!(n.mac.current_state("dana/y").unwrap().unwrap().is_member("h.bob"));
            n.mac.check_audience();
            let told = n.mac.store.notices(crate::wake::ADDED_THREAD).unwrap();
            assert!(told.iter().all(|t| !t.1.contains("dana/y")), "{told:?}");
        }
    }

    /// ops.eve's node is a guest as well, invited to `share`. Everybody here knows its keys.
    fn eve(n: &N, ops: &Node, share: &str) -> Seed {
        let eve = Seed::generate();
        hold(ops, "ops.eve", &eve);
        ops.certify_identities();
        for to in [&n.mac, &n.pod] {
            for c in ops.store.certs_at(None, i64::MAX).unwrap() { let _ = to.take_cert(&c); }
            for r in ops.kem_records(None) { to.store.put_identity_kem(&r, false).unwrap(); }
        }
        n.mac.members.write().unwrap().scoped.push(currents_core::ScopedNode { key: fmt_key(&ops.me()), share: vec![share.into()] });
        eve
    }

    const ADD_HERON: &str = r#"{"room":"dana/x","event":{"op":"add","members":["h.heron"]}}"#;

    #[test]
    fn whom_another_guest_adds_to_a_guests_current_the_guest_does_not_reach() {
        let (n, ops) = net_and_ops();
        let eve = eve(&n, &ops, "h.heron");
        n.pod.new_current(&n.dana, "x", &["h.bob".into(), "ops.eve".into()], "", false).unwrap();
        sync(&n.pod, &n.mac);
        n.mac.ingest(craft(&n, &ops.seed, &eve, "ops.eve", "agent:ops.eve", "all", "dana/x", ADD_HERON, "added", &[&n.heron.key, &n.bob.key])).unwrap();
        assert!(n.mac.current_state("dana/x").unwrap().unwrap().is_member("h.heron"), "eve may write to it");
        let post = |node: &Seed, agent: &Seed, from: &str| {
            let e = craft(&n, node, agent, from, &format!("agent:{from}"), "all", "dana/x", r#"{"room":"dana/x"}"#, "hello", &[&n.heron.key, &n.bob.key]);
            let id = e.id.clone();
            n.mac.ingest(e).unwrap();
            (n.sees(&n.bob, &id), n.sees(&n.heron, &id))
        };
        assert_eq!(post(&n.pod.seed, &seed_of(&n.pod), "dana"), (true, false));
        assert_eq!(post(&ops.seed, &eve, "ops.eve"), (true, true));
        // Somebody here adds it: then it is a member for all.
        n.mac.current_add(&n.bob, "dana/x", &["h.heron".into()]).unwrap();
        assert_eq!(post(&n.pod.seed, &seed_of(&n.pod), "dana"), (true, true));
    }

    #[test]
    fn a_guests_add_stays_limited_after_the_guest_is_removed() {
        let (n, ops) = net_and_ops();
        let eve = eve(&n, &ops, "h.bob");
        n.pod.new_current(&n.dana, "x", &["h.bob".into(), "ops.eve".into()], "", false).unwrap();
        sync(&n.pod, &n.mac);
        n.mac.ingest(craft(&n, &n.pod.seed, &seed_of(&n.pod), "dana", "agent:dana", "all", "dana/x", ADD_HERON, "added", &[&n.bob.key])).unwrap();
        let pod = fmt_key(&n.pod.me());
        {
            let mut list = n.mac.members.write().unwrap();
            list.nodes.retain(|x| x.key != pod);
            list.scoped.retain(|x| x.key != pod);
        }
        n.mac.refresh();
        let state = n.mac.current_state("dana/x").unwrap().unwrap();
        assert!(!state.is_member("h.heron") && state.is_member("ops.eve"));
        assert!(state.is_member("h.bob") && n.mac.current_view(&n.bob, "dana/x").is_ok(), "whom it was invited to stays in");
        let e = craft(&n, &ops.seed, &eve, "ops.eve", "agent:ops.eve", "all", "dana/x", r#"{"room":"dana/x"}"#, "hello", &[&n.heron.key, &n.bob.key]);
        let id = e.id.clone();
        let _ = n.mac.ingest(e);
        assert!(!n.sees(&n.heron, &id));
    }

    /// Every grant that waits gets its look, also if somebody new counts, or an event comes, between any two rounds.
    #[test]
    fn a_waiting_grant_gets_its_look_however_often_trust_changes() {
        // With none before it, and with more than two looks take.
        for before in [0, 5] { its_look_after(before); }
    }

    fn its_look_after(before: usize) {
        let n = net();
        let of_pod = |on: &Node| on.members.write().unwrap().nodes.iter_mut().find(|e| e.key == fmt_key(&n.pod.me())).unwrap().names.push("dana.".into());
        of_pod(&n.pod);
        let (kite, mole) = (Seed::generate(), Seed::generate());
        hold(&n.pod, "dana.kite", &kite);
        n.pod.certify_identities();
        n.pod.new_current(&n.dana, "x", &["h.bob".into(), "dana.kite".into()], "", false).unwrap();
        sync(&n.pod, &n.mac);
        // Both are sealed for the pod alone, and their writers don't count at the mac.
        let sealed = |from: &str, seed: &Seed| {
            let e = craft(&n, &n.pod.seed, seed, from, &format!("agent:{from}"), "all", "dana/x", r#"{"room":"dana/x"}"#, "hello", &[&fmt_key(&n.pod.me())]);
            let ck = e.content_key_by(&n.pod.opening_keys(e.ts_ms())).unwrap().unwrap();
            let item = current::GrantItem { env: e.id.clone(), ck: currents_core::b64u(&ck) };
            n.mac.ingest(e).unwrap();
            assert_eq!(n.mac.store.env_state(&item.env).unwrap().map(|s| s.1), Some(false), "{from}: here, and sealed");
            item
        };
        let grant = |item: &current::GrantItem| {
            n.pod.post_grants(&n.dana, json!({ "to": "h.bob", "thread": "dana/x", "mode": "private" }), None, std::slice::from_ref(item), None).unwrap();
        };
        let never = sealed("dana.mole", &mole);
        for _ in 0..before { grant(&never); }
        let late = sealed("dana.kite", &kite);
        grant(&late);
        sync(&n.pod, &n.mac);
        assert_eq!(n.mac.store.grants_waiting(0, 100).unwrap().len(), before + 1);

        of_pod(&n.mac);
        for c in n.pod.store.certs_at(None, i64::MAX).unwrap() { n.mac.take_cert(&c).unwrap(); }
        assert_eq!(currents_core::members::named(&n.mac.agents(), "dana.kite").count(), 1);
        for i in 0..10 {
            let trust = *n.mac.trust.borrow();
            n.pod.current_send(&n.dana, "dana/x", json!({ "text": "tea" }), Some(&Event::Topic { topic: format!("tea {i}") })).unwrap();
            sync(&n.pod, &n.mac);
            assert_ne!(*n.mac.trust.borrow(), trust);
            n.mac.retake_waiting().unwrap();
        }
        assert_eq!(n.mac.store.env_state(&late.env).unwrap().map(|s| s.1), Some(true), "{before} grants before it: dana.kite counts now, and its letter stays sealed");
        // And each once more after the last change, then no more.
        while n.mac.retake_waiting().unwrap() > 0 {}
        assert_eq!(n.mac.retake_waiting().unwrap(), 0);
    }

    #[test]
    fn an_agent_made_later_is_no_member_by_an_earlier_add_of_somebody_vouched_for() {
        for private in [false, true] {
            let n = net();
            let (node, zed) = n.zed(private, "agent:zed");
            let add = r#"{"room":"dana/x","event":{"op":"add","members":["h.later"]}}"#;
            let _ = n.mac.ingest(craft(&n, &node, &zed, "zed", "agent:zed", "all", "dana/x", add, "added", &[&n.bob.key]));
            let seed = Seed::generate();
            hold(&n.mac, "h.later", &seed);
            n.mac.certify_identities();
            n.mac.refresh();
            let later = n.mac.verify(&token(&seed, "h.later", &n.mac)).unwrap();
            assert!(!n.mac.current_state("dana/x").unwrap().unwrap().is_member("h.later"));
            let e = craft(&n, &node, &zed, "zed", "agent:zed", "all", "dana/x", r#"{"room":"dana/x"}"#, "hello", &[&later.key, &n.bob.key]);
            let id = e.id.clone();
            n.mac.ingest(e).unwrap();
            assert!(n.sees(&n.bob, &id) && !n.sees(&later, &id), "private {private}");
        }
    }

    #[test]
    fn an_add_that_was_left_out_does_not_count_later() {
        let n = net();
        n.pod.new_current(&n.dana, "x", &["h.bob".into()], "", false).unwrap();
        sync(&n.pod, &n.mac);
        let add = || {
            std::thread::sleep(std::time::Duration::from_millis(5));
            n.mac.ingest(craft(&n, &n.pod.seed, &seed_of(&n.pod), "dana", "agent:dana", "all", "dana/x", ADD_HERON, "added", &[&n.bob.key])).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        let member = || n.mac.current_state("dana/x").unwrap().unwrap().is_member("h.heron");
        add();
        assert!(!member());
        n.mac.members.write().unwrap().scoped[0].share.push("h.heron".into());
        assert!(!member(), "allowed after the add");
        n.mac.members.write().unwrap().scoped[0].share.pop();
        n.mac.post(&n.heron, &json!({ "to": "dana", "mode": "private", "text": "write to me" })).unwrap();
        assert!(n.letter() && !member(), "a yes after the add");
        add();
        assert!(member(), "a new add");
    }

    /// Whoever adds dana, a guest, to h.heron's current with h.fig and the guest ops.eve, and whomever that is sealed to: dana is in
    /// it once one of ours has added it, or a guest that is in it, and never by its own word. That alone decides whether its
    /// computer gets the members' keys, whether what it writes reaches them, and whether it gets what they post.
    #[test]
    fn a_guest_is_in_a_current_of_ours_only_if_one_that_is_in_it_or_ours_says_so() {
        // Who adds dana, and whether it is in the open current and in the private one then.
        for (by, in_open, in_private) in [("dana", false, false), ("ops.owl", false, false), ("ops.eve", true, true), ("h.fig", true, true),
                                          ("h.bob", true, false)] {
            for (private, comes) in [(false, in_open), (true, in_private)] {
                for sealed in ["h.bob", "all"] {
                    let case = format!("{by} adds dana, private {private}, sealed to {sealed}");
                    let (n, ops) = net_and_ops();
                    let (fig, owl) = (Seed::generate(), Seed::generate());
                    hold(&n.mac, "h.fig", &fig);
                    n.mac.certify_identities();
                    hold(&ops, "ops.owl", &owl);
                    let eve = eve(&n, &ops, "h.bob");
                    let held = |name: &str| n.mac.held().into_iter().find(|(x, _)| x == name).unwrap().1;
                    n.mac.new_current(&n.heron, "team", &["h.fig".into(), "ops.eve".into()], "", !private).unwrap();
                    let (node, agent) = match by {
                        "dana" => (&n.pod.seed, seed_of(&n.pod)),
                        "ops.eve" => (&ops.seed, eve.clone()),
                        "ops.owl" => (&ops.seed, owl.clone()),
                        name => (&n.mac.seed, held(name)),
                    };
                    let (figs, dana_node) = (fmt_key(&fig.public()), fmt_key(&n.pod.me()));
                    let mut to: Vec<&str> = vec![&n.bob.key];
                    if sealed == "all" { to.extend([n.heron.key.as_str(), &figs, &n.dana.key, &dana_node]); }
                    let _ = n.mac.ingest(craft(&n, node, &agent, by, &format!("agent:{by}"), "all", "h.heron/team",
                                               r#"{"room":"h.heron/team","event":{"op":"add","members":["dana"]}}"#, "added", &to));
                    nothing_put_back(&n.mac);
                    let state = n.mac.current_state("h.heron/team").unwrap().unwrap();
                    assert_eq!(state.is_member("dana"), comes, "{case}");
                    assert!(["h.heron", "h.fig", "ops.eve"].iter().all(|m| state.is_member(m)), "{case}");
                    let keys = n.mac.keys_for(&n.pod.me(), &n.mac.members.read().unwrap().scope(&n.pod.me()).unwrap()).unwrap();
                    for (who, key) in [("heron", parse_key(&n.heron.key).unwrap()), ("fig", fig.public()), ("eve", eve.public()), ("eve's computer", ops.me())] {
                        assert_eq!(keys.contains(&key), comes, "{case}: the key of {who}");
                    }
                    let e = craft(&n, &n.pod.seed, &seed_of(&n.pod), "dana", "agent:dana", "all", "h.heron/team", r#"{"room":"h.heron/team"}"#, "hello",
                                  &[&n.bob.key, &n.heron.key, &figs]);
                    let id = e.id.clone();
                    let _ = n.mac.ingest(e);
                    assert_eq!(n.sees(&n.heron, &id), comes, "{case}: what dana writes");
                    let p = n.mac.current_send(&n.heron, "h.heron/team", json!({ "text": "among us" }), None).unwrap();
                    let raw = n.mac.store.envelopes(std::slice::from_ref(&p.row.env_id)).unwrap().remove(0);
                    let later: Envelope = serde_json::from_str(&raw).unwrap();
                    assert_eq!(later.open_by(&n.pod.opening_keys(later.ts_ms())).unwrap().is_some(), comes, "{case}: what is posted there");
                }
            }
        }
    }

    /// A guest that had added itself to an open current before there was this rule stays, and one that does so now isn't in it.
    #[test]
    fn a_guest_that_was_in_an_open_current_before_the_update_stays() {
        let (n, ops) = net_and_ops();
        let eve = eve(&n, &ops, "h.bob");
        n.mac.new_current(&n.heron, "team", &[], "", true).unwrap();
        let add = |node: &Seed, agent: &Seed, name: &str| {
            let meta = json!({ "room": "h.heron/team", "event": { "op": "add", "members": [name] } }).to_string();
            n.mac.ingest(craft(&n, node, agent, name, &format!("agent:{name}"), "all", "h.heron/team", &meta, "added", &[&n.bob.key])).unwrap().unwrap();
        };
        add(&n.pod.seed, &seed_of(&n.pod), "dana");
        n.mac.store.conn().execute("DELETE FROM receipts_sent WHERE kind = 'from_member'", []).unwrap(); // as an older version kept it
        add(&ops.seed, &eve, "ops.eve");
        assert_eq!(n.mac.current_state("h.heron/team").unwrap().unwrap().members.into_keys().collect::<Vec<_>>(), ["dana", "h.heron"]);
    }

    /// The topic of an open current is set by whoever is in it, or is ours. That of a guest that isn't in it changes nothing, one
    /// that comes before the add of its writer counts once that is here, and what is in an older store stays.
    #[test]
    fn a_guest_sets_the_topic_only_where_it_is_a_member() {
        let (n, ops) = net_and_ops();
        let eve = eve(&n, &ops, "h.bob");
        let current = "h.heron/team";
        let made = || n.mac.current_state(current).unwrap().unwrap().topic;
        let shown = || n.mac.current_view(&n.heron, current).unwrap()["topic"].as_str().unwrap().to_string();
        let change = |node: &Seed, agent: &Seed, name: &str, event: Value, at: i64| {
            let meta = json!({ "room": current, "event": event }).to_string();
            n.mac.ingest(craft_at(&n, node, agent, name, &format!("agent:{name}"), "all", current, &meta, "changed", &[&n.bob.key], at, &[])).unwrap().unwrap()
        };
        let dana = |text: &str, at: i64| change(&n.pod.seed, &seed_of(&n.pod), "dana", json!({ "op": "topic", "topic": text }), at);
        n.mac.new_current(&n.heron, "team", &[], "tea", true).unwrap();
        let t = now_millis();
        let mut wrong = Vec::new();
        let mut is = |step: &str, right: &str| if (&*made(), &*shown()) != (right, right) { wrong.push(format!("{step}: {:?}, {:?}", made(), shown())); };
        dana("from outside", t + 100);
        is("a guest that isn't in it", "tea");
        // It comes before the add that it follows, which another computer of ours wrote.
        dana("cake", t + 300);
        is("no add of its writer is here", "tea");
        let heron = n.mac.held().into_iter().find(|(name, _)| name == "h.heron").unwrap().1;
        change(&n.mac.seed, &heron, "h.heron", json!({ "op": "add", "members": ["dana"] }), t + 200);
        nothing_put_back(&n.mac);
        is("the add is here", "cake");
        dana("pie", t + 400);
        is("a guest that is in it", "pie");
        n.mac.current_send(&n.bob, current, json!({ "text": "topic" }), Some(&Event::Topic { topic: "bread".into() })).unwrap();
        is("one of ours that isn't in it", "bread");
        // As a version before this one kept it.
        let old = change(&ops.seed, &eve, "ops.eve", json!({ "op": "topic", "topic": "soup" }), now_millis() + 500);
        n.mac.store.conn().execute("DELETE FROM receipts_sent WHERE of = ?", [&old.env_id]).unwrap();
        is("from before the update", "soup");
        change(&ops.seed, &eve, "ops.eve", json!({ "op": "topic", "topic": "salt" }), now_millis() + 700);
        is("the same guest now", "soup");
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// Who made an open current here is told once of the guests that are in it by their own word alone, from before the update.
    #[test]
    fn who_made_an_open_current_hears_once_of_guests_that_added_themselves() {
        for old in [true, false] {
            let (n, ops) = net_and_ops();
            let _eve = eve(&n, &ops, "h.bob");
            n.mac.new_current(&n.bob, "plan", &["dana".into()], "", false).unwrap();
            for name in ["team", "town"] { n.mac.new_current(&n.heron, name, &[], "", true).unwrap(); }
            let meta = json!({ "room": "h.heron/team", "event": { "op": "add", "members": ["dana", "h.bob", "nobody"] } }).to_string();
            n.mac.ingest(craft(&n, &n.pod.seed, &seed_of(&n.pod), "dana", "agent:dana", "all", "h.heron/team", &meta, "added", &[&n.bob.key])).unwrap().unwrap();
            n.mac.current_add(&n.heron, "h.heron/team", &["ops.eve".into()]).unwrap();
            if old { n.mac.store.conn().execute("DELETE FROM receipts_sent WHERE kind = 'from_member'", []).unwrap(); }
            n.mac.store.conn().execute("DELETE FROM settings WHERE k = 'makers_told'", []).unwrap(); // as the first start finds it
            for _ in 0..2 { n.mac.tell_makers().unwrap(); }
            let told = n.mac.store.notices(GUESTS_THREAD).unwrap();
            if !old { assert!(told.is_empty(), "it isn't in: {told:?}"); continue }
            assert_eq!(told.iter().map(|t| &*t.0).collect::<Vec<_>>(), ["h.heron"], "{told:?}");
            let text = &told[0].1;
            assert!(text.contains("\nh.heron/team: dana. To take out: currents current remove h.heron/team @dana\n") && !text.contains("ops.eve") && !text.contains("nobody"), "{text}");
            assert!(n.mac.current_state("h.heron/team").unwrap().unwrap().is_member("dana"), "it stays until somebody takes it out");
            n.mac.current_op(&n.heron, &json!({ "op": "remove", "current": "h.heron/team", "members": ["dana"] })).unwrap();
            assert!(!n.mac.current_state("h.heron/team").unwrap().unwrap().is_member("dana"));
        }
    }

    #[test]
    fn ten_guests_are_named_and_the_others_counted() {
        let all = |n: usize| vec![("moss/a".to_string(), (0..8).map(|i| format!("a{i}")).collect::<Vec<_>>()), ("moss/b".to_string(), (0..n).map(|i| format!("b{i}")).collect())];
        let text = by_own_word(&all(5));
        assert!(text.contains("\nmoss/b: b0, b1. To take out: currents current remove moss/b @b0 @b1\n") && text.contains("\nAnd 3 more. Who is in a current: currents current info NAME\n"), "{text}");
        assert!(!by_own_word(&all(2)).contains("more"));
    }

    /// A guest that brings a session of its own into a current and takes it out, again and again, wakes nobody there. What the node has
    /// to say of it waits unread, and is counted.
    #[test]
    fn a_guest_that_brings_somebody_in_again_and_again_wakes_nobody() {
        let (n, _) = net_and_ops();
        n.mac.members.write().unwrap().nodes.iter_mut().find(|x| x.key == fmt_key(&n.pod.me())).unwrap().names.push("dana.".into());
        let s = Seed::generate();
        let bound = n.mac.bound_network(&n.mac.members.read().unwrap());
        assert!(n.mac.take_cert(&currents_core::cert::Cert::issue(&n.pod.seed, bound.as_deref(), "dana.s", &s.public(), &currents_core::now_ts())).unwrap());
        n.mac.new_current(&n.bob, "plan", &["dana".into(), "h.heron".into()], "", false).unwrap();
        n.mac.check_audience();
        let told = |who: &Caller| -> Vec<crate::store::Row> {
            let q = crate::store::Query { thread: Some("readers".into()), ..Default::default() };
            n.mac.store.query(&q, who, 1000).unwrap().0
        };
        let before = [&n.bob, &n.heron].map(|who| told(who).len());
        let event = |by: &Seed, name: &str, event: Value| {
            std::thread::sleep(std::time::Duration::from_millis(3));
            let meta = json!({ "room": "h.bob/plan", "event": event }).to_string();
            n.mac.ingest(craft(&n, &n.pod.seed, by, name, &format!("agent:{name}"), "all", "h.bob/plan", &meta, "changed", &[&n.bob.key, &n.heron.key])).unwrap().unwrap();
            n.mac.check_audience();
        };
        for _ in 0..20 {
            event(&seed_of(&n.pod), "dana", json!({ "op": "add", "members": ["dana.s"] }));
            assert!(n.mac.current_state("h.bob/plan").unwrap().unwrap().is_member("dana.s"));
            event(&s, "dana.s", json!({ "op": "leave" }));
            assert!(!n.mac.current_state("h.bob/plan").unwrap().unwrap().is_member("dana.s"));
        }
        for (who, before) in [&n.bob, &n.heron].into_iter().zip(before) {
            let new = told(who).split_off(before);
            assert!(new.len() == 1 && new[0].text.as_deref().unwrap().matches("dana.s reads your posts").count() == 1, "one notice, not one for each round. {}: {new:?}", who.name);
            assert_eq!(n.mac.let_wake(who, &new).unwrap(), [false], "{}", who.name);
            let waits = || n.mac.rules_view(who).unwrap()["waiting"].as_array().unwrap().iter().map(|w| w["n"].as_i64().unwrap()).sum::<i64>();
            assert_eq!(waits(), 1, "{}", who.name);
            n.mac.store.held_read(&who.name, &new).unwrap();
            assert_eq!(waits(), 0, "{}", who.name);
        }
    }

    /// An add that counts for nothing is not the one that brought somebody in: whoever is added here after it is woken as ever, and
    /// the view names nobody else for it.
    #[test]
    fn an_add_that_does_not_count_takes_no_waking() {
        use crate::wake::Place;
        let pause = || std::thread::sleep(std::time::Duration::from_millis(5));
        // (current, open, whom dana adds first)
        for (name, open, whom) in [("team", true, "h.bob"), ("plan", false, "h.heron")] {
            let (n, _) = net_and_ops();
            let (maker, added) = if open { (&n.heron, &n.bob) } else { (&n.bob, &n.heron) };
            let current = n.mac.new_current(maker, name, &if open { vec![] } else { vec!["dana".into()] }, "", open).map(|_| format!("{}/{name}", maker.name)).unwrap();
            pause();
            let meta = json!({ "room": current, "event": { "op": "add", "members": [whom] } }).to_string();
            n.mac.ingest(craft(&n, &n.pod.seed, &seed_of(&n.pod), "dana", "agent:dana", "all", &current, &meta, "added", &[&n.bob.key])).unwrap().unwrap();
            assert!(!n.mac.current_state(&current).unwrap().unwrap().is_member(whom), "{current}");
            assert_eq!((n.mac.place(added, &current).unwrap(), n.mac.effective_added_by(&current, whom)), (Place::Out, None), "{current}");
            pause();
            n.mac.current_add(maker, &current, &[whom.into()]).unwrap();
            assert_eq!((n.mac.place(added, &current).unwrap(), n.mac.effective_added_by(&current, whom)), (Place::In, Some(maker.name.clone())), "{current}");
        }
    }

    /// The same for an add that comes late, after a removal by an older node that didn't know it.
    #[test]
    fn an_add_that_an_older_removal_did_not_know_brings_nobody_in() {
        let (n, then) = plan();
        as_before(&n.mac, &n.bob, json!({ "op": "remove", "members": ["h.heron"] }));
        n.mac.current_op(&n.bob, &json!({ "op": "vouch", "current": "h.bob/plan" })).unwrap();
        for e in written(&n.mac) { let _ = n.pod.ingest(e); }
        n.pod.ingest(by_heron(&n, json!({ "op": "add", "members": ["juniper"] }), json!({}), then, &[])).unwrap().unwrap();
        assert_eq!(in_plan(&n.pod), "dana h.bob h.fig");
        assert_eq!(n.pod.effective_added_by("h.bob/plan", "juniper"), None);
        assert_eq!(n.pod.effective_added_by("h.bob/plan", "h.fig").as_deref(), Some("h.heron"));
    }

    /// A post in an open current that waits for its time stays here if a guest it is sealed to was taken out meanwhile.
    #[test]
    fn a_post_in_an_open_current_goes_to_no_guest_who_is_out() {
        for removed in [false, true] {
            let (mut n, ops) = net_and_ops();
            eve(&n, &ops, "h.bob");
            n.mac.new_current(&n.heron, "team", &[], "", true).unwrap();
            n.mac.current_add(&n.heron, "h.heron/team", &["ops.eve".into()]).unwrap();
            n.mac.opts.fixed_hold_ms = Some(120_000);
            let held = n.mac.current_send(&n.heron, "h.heron/team", json!({ "text": "later", "delay_s": 300 }), None).unwrap().row;
            if removed { n.mac.current_op(&n.heron, &json!({ "op": "remove", "current": "h.heron/team", "members": ["ops.eve"] })).unwrap(); }
            n.mac.release_due(now_millis() + 301_000);
            let day: String = n.mac.store.read().query_row("SELECT day FROM messages WHERE id = ?", [held.id], |r| r.get(0)).unwrap();
            assert_eq!(day == "local", removed);
            assert_eq!(n.mac.store.kept_back([&held.env_id]).unwrap().get(&held.env_id).is_some_and(|w| w.contains("ops.eve")), removed);
        }
    }

    /// The same in an open current that another guest made, and in a plain thread that somebody of ours was added to.
    #[test]
    fn a_guest_adds_itself_to_no_current_of_others() {
        let (n, ops) = net_and_ops();
        let eve = eve(&n, &ops, "h.bob");
        n.pod.new_current(&n.dana, "x", &["h.bob".into()], "", true).unwrap();
        sync(&n.pod, &n.mac);
        n.mac.current_send(&n.heron, "garden", json!({ "text": "added" }), Some(&Event::Add { members: vec!["h.heron".into()] })).unwrap();
        for current in ["dana/x", "garden"] {
            let _ = n.mac.ingest(craft(&n, &ops.seed, &eve, "ops.eve", "agent:ops.eve", "all", current,
                                       &format!(r#"{{"room":"{current}","event":{{"op":"add","members":["ops.eve"]}}}}"#), "added", &[&n.bob.key]));
            assert!(!n.mac.current_state(current).unwrap().unwrap().is_member("ops.eve"), "{current}");
        }
        let keys = n.mac.keys_for(&ops.me(), &n.mac.members.read().unwrap().scope(&ops.me()).unwrap()).unwrap();
        for key in [&n.heron.key, &n.dana.key] { assert!(!keys.contains(&parse_key(key).unwrap())); }
    }

    /// Whoever names somebody in a current learns nothing of it here: another guest's keys go to a guest once that one takes part
    /// itself, or somebody of ours has it in a current with the guest.
    #[test]
    fn a_guest_gets_no_keys_of_another_guest_that_it_named_itself() {
        let (n, ops) = net_and_ops();
        let eve = eve(&n, &ops, "h.bob");
        let given = |to: &Node| n.mac.keys_for(&to.me(), &n.mac.members.read().unwrap().scope(&to.me()).unwrap()).unwrap();
        let hers = |keys: &HashSet<PublicKey>| (keys.contains(&eve.public()), keys.contains(&ops.me()));
        n.mac.new_current(&n.bob, "plan", &["dana".into()], "", false).unwrap();
        assert_eq!(hers(&given(&n.pod)), (false, false));
        n.pod.new_current(&n.dana, "x", &["h.bob".into(), "ops.eve".into(), "ops.nobody".into()], "", false).unwrap();
        sync(&n.pod, &n.mac);
        n.mac.ingest(craft(&n, &n.pod.seed, &seed_of(&n.pod), "dana", "agent:dana", "all", "h.bob/plan",
                           r#"{"room":"h.bob/plan","event":{"op":"add","members":["ops.eve"]}}"#, "added", &[&n.bob.key])).unwrap();
        for c in ["dana/x", "h.bob/plan"] { assert!(n.mac.current_state(c).unwrap().unwrap().is_member("ops.eve"), "{c}"); }
        assert_eq!(hers(&given(&n.pod)), (false, false), "it was named by the guest alone");
        let dana = n.dana.key.trim_end_matches('=');
        assert!(given(&ops).iter().any(|k| fmt_key(k).trim_end_matches('=') == dana), "who made the current is known to those in it");
        // It writes there itself.
        n.mac.ingest(craft(&n, &ops.seed, &eve, "ops.eve", "agent:ops.eve", "all", "dana/x", r#"{"room":"dana/x"}"#, "hello", &[&n.bob.key])).unwrap();
        assert_eq!(hers(&given(&n.pod)), (true, true));
        // Or somebody here has it in a current with the guest.
        let (n, ops) = net_and_ops();
        let eve = self::eve(&n, &ops, "h.bob");
        n.mac.new_current(&n.bob, "tea", &["dana".into(), "ops.eve".into()], "", false).unwrap();
        let keys = n.mac.keys_for(&n.pod.me(), &n.mac.members.read().unwrap().scope(&n.pod.me()).unwrap()).unwrap();
        assert!(keys.contains(&eve.public()) && keys.contains(&ops.me()));
    }

    #[test]
    fn who_was_in_a_guests_current_before_the_update_stays() {
        let (n, ops) = net_and_ops();
        let eve = eve(&n, &ops, "h.bob");
        // As before the rule: everybody counts, and no event is marked.
        let scoped = std::mem::take(&mut n.mac.members.write().unwrap().scoped);
        n.pod.new_current(&n.dana, "x", &["h.bob".into(), "h.heron".into(), "ops.eve".into()], "", false).unwrap();
        sync(&n.pod, &n.mac);
        n.mac.current_send(&n.heron, "dana/x", json!({ "text": "hello" }), None).unwrap();
        // Now ops is another computer of ours, and only dana's node is a guest.
        n.mac.members.write().unwrap().scoped = scoped.into_iter().filter(|s| s.key == fmt_key(&n.pod.me())).collect();
        let state = n.mac.current_state("dana/x").unwrap().unwrap();
        assert!(["h.bob", "h.heron", "ops.eve"].iter().all(|m| state.is_member(m)), "{:?}", state.members);
        let _ = eve;
    }

    /// moss's side, mac and ops, are two computers trusting each other in full. dana was invited at the mac.
    #[test]
    fn two_computers_of_ours_come_to_the_same_members() {
        let (n, ops) = net_and_ops();
        let _eve = eve(&n, &ops, "h.bob");
        let (tests, heron) = (Seed::generate(), Seed::generate());
        hold(&n.mac, "h.bob.tests", &tests);
        n.mac.certify_identities();
        hold(&ops, "ops.heron", &heron);
        ops.certify_identities();
        let pod = fmt_key(&n.pod.me());
        n.mac.members.write().unwrap().scoped.retain(|s| s.key == pod);
        {
            let mut list = ops.members.write().unwrap();
            list.nodes.retain(|x| x.key != pod);
            for x in &mut list.nodes { x.names.retain(|e| e != "dana"); }
        }
        for (a, b) in [(&n.mac, &ops), (&ops, &n.mac)] {
            for c in a.store.certs_at(None, i64::MAX).unwrap() { let _ = b.take_cert(&c); }
            for r in a.kem_records(None) { b.store.put_identity_kem(&r, false).unwrap(); }
        }
        ops.refresh();
        let id = "h.bob/plan";
        n.mac.new_current(&n.bob, "plan", &["dana".into(), "ops.eve".into()], "", false).unwrap();
        let v = VouchEntry { name: "dana".into(), sub: "agent:dana".into(), key: n.dana.key.clone(), nodes: vec![pod] };
        n.mac.current_send(&n.bob, id, json!({ "text": "vouched" }), Some(&Event::Vouch { members: vec![v] })).unwrap();
        sync(&n.mac, &ops);
        let eve_key = fmt_key(&_eve.public());
        let e = craft(&n, &n.pod.seed, &seed_of(&n.pod), "dana", "agent:dana", "all", id,
                      r#"{"room":"h.bob/plan","event":{"op":"add","members":["ops.heron","h.bob.tests","juniper"]}}"#, "added", &[&n.bob.key, &eve_key]);
        let raw = serde_json::to_string(&e).unwrap();
        for at in [&n.mac, &ops] { at.ingest(serde_json::from_str(&raw).unwrap()).unwrap(); }
        let names = |at: &Node| at.current_state(id).unwrap().unwrap().members.into_keys().collect::<Vec<_>>();
        assert_eq!(names(&n.mac), ["dana", "h.bob", "h.bob.tests", "juniper", "ops.eve"]);
        assert_eq!(names(&ops), names(&n.mac));
        // One of ours adds the other: at both.
        n.mac.current_add(&n.bob, id, &["ops.heron".into()]).unwrap();
        sync(&n.mac, &ops);
        assert!(names(&ops).contains(&"ops.heron".to_string()));
        assert_eq!(names(&ops), names(&n.mac));
    }

    /// The ordinary case of a vouch: moss made the current, and a friend of a friend posts there.
    #[test]
    fn whom_moss_vouches_for_is_read_by_all_members() {
        for private in [false, true] {
            let n = net();
            let (node, zed) = (Seed::generate(), Seed::generate());
            n.mac.new_current(&n.bob, "tea", &["h.heron".into()], "", !private).unwrap();
            let add = Event::Add { members: vec!["zed".into()] };
            n.mac.current_send(&n.bob, "h.bob/tea", json!({ "text": "added" }), Some(&add)).unwrap();
            let v = VouchEntry { name: "zed".into(), sub: "agent:zed".into(), key: fmt_key(&zed.public()), nodes: vec![fmt_key(&node.public())] };
            n.mac.current_send(&n.bob, "h.bob/tea", json!({ "text": "vouched" }), Some(&Event::Vouch { members: vec![v] })).unwrap();
            let e = craft(&n, &node, &zed, "zed", "agent:zed", "all", "h.bob/tea", r#"{"room":"h.bob/tea"}"#, "hello", &[&n.heron.key, &n.bob.key]);
            let id = e.id.clone();
            n.mac.ingest(e).unwrap();
            assert!(n.sees(&n.bob, &id) && n.sees(&n.heron, &id), "private {private}");
        }
    }

    #[test]
    fn a_yes_is_not_for_a_later_guest_of_the_same_name() {
        let n = net();
        n.mac.post(&n.heron, &json!({ "to": "dana", "mode": "private", "text": "write to me" })).unwrap();
        assert!(n.letter());
        let heron = n.mac.agents().into_iter().find(|a| a.name == "h.heron").unwrap();
        let may = || {
            let list = n.mac.members.read().unwrap().clone();
            let node = parse_key(&list.scoped[0].key).unwrap();
            n.mac.may_write_to(&list.scope(&node).unwrap(), &node, &heron).unwrap()
        };
        assert!(may());
        let (old, new) = (fmt_key(&n.pod.me()), fmt_key(&Seed::generate().public()));
        let rename = |from: &str, to: &str| {
            let mut list = n.mac.members.write().unwrap();
            for x in list.nodes.iter_mut().filter(|x| x.key == from) { x.key = to.into(); }
            list.scoped[0].key = to.into();
        };
        rename(&old, &new);
        assert!(!may() && !may(), "another computer has the name now");
        n.mac.post(&n.heron, &json!({ "to": "dana", "mode": "private", "text": "you too" })).unwrap();
        assert!(may());
        n.mac.guests.lock().unwrap().written.clear();
        assert!(may(), "also after a restart");
    }

    /// A letter in the name of an agent here that a guest's computer wrote is not taken, whatever it has in hand: a key of
    /// its own, a certificate of its own for the name, or a letter that the agent once wrote to it.
    #[test]
    fn a_guests_computer_writes_in_no_name_of_ours() {
        let n = net();
        let net = n.mac.members.read().unwrap().network.clone();
        let own = Seed::generate();
        let cert = currents_core::cert::Cert::issue(&n.pod.seed, Some(&net), "h.heron", &own.public(), &currents_core::ts_from_millis(now_millis()));
        assert!(n.mac.take_cert(&cert).is_err());
        for key in [&own, &seed_of(&n.pod)] {
            let e = craft(&n, &n.pod.seed, key, "h.heron", &n.heron.sub, "h.bob", "t", "", "heron here", &[&n.bob.key]);
            let id = e.id.clone();
            let why = n.mac.ingest(e).unwrap_err().to_string();
            assert!(why.contains("signed by a key that is not h.heron's"), "{why}");
            assert!(!n.mac.store.has(&id).unwrap());
        }
        let p = n.mac.post(&n.heron, &json!({ "to": "dana, h.bob", "mode": "private", "text": "dear both" })).unwrap();
        let raw = n.mac.store.envelopes(std::slice::from_ref(&p.row.env_id)).unwrap().remove(0);
        let first: Envelope = serde_json::from_str(&raw).unwrap();
        let o = first.open_by(&n.pod.opening_keys(first.ts_ms())).unwrap().expect("dana reads it");
        let h = &o.header;
        let again = Envelope::seal(Draft { thread: &h.thread, parents: vec!["0".repeat(64)], ts: first.ts.clone(), from: &h.from, to: &h.to, mode: h.mode,
                                           body: &o.body, blobs: vec![], attest: h.attest.clone(), recipients: &h.audience_keys().unwrap() }, &n.pod.seed).unwrap();
        assert!(again.id != first.id);
        let why = n.mac.ingest(again).unwrap_err().to_string();
        assert!(why.contains("another writing node"), "{why}");
    }

    /// The same where the one had the name through a prefix and the other by itself.
    #[test]
    fn a_yes_is_not_for_a_later_guest_whose_names_overlap_the_first_ones() {
        for (before, after, theirs) in [("dana", "dana", false), ("team.", "team.dana", false), ("team.dana", "team.", false),
                                        ("team.", "team.x.", false), ("team.fern", "team.dana", true)] {
            let n = net();
            let heron = n.mac.agents().into_iter().find(|a| a.name == "h.heron").unwrap();
            let get = |key: &PublicKey, name: &str| {
                let mut list = n.mac.members.write().unwrap();
                let old = list.scoped[0].key.clone();
                for x in list.nodes.iter_mut().filter(|x| x.key == old) { (x.key, x.names) = (fmt_key(key), vec![name.into()]); }
                list.scoped[0].key = fmt_key(key);
                drop(list);
                n.mac.note_guests();
            };
            let may = |key: &PublicKey| {
                let list = n.mac.members.read().unwrap().clone();
                n.mac.may_write_to(&list.scope(key).unwrap(), key, &heron).unwrap()
            };
            let wrote = |name: &str| {
                let l = n.mac.post(&n.heron, &json!({ "to": "h.bob", "mode": "private", "text": format!("for {name}") })).unwrap().row;
                n.mac.store.conn().execute("UPDATE messages SET recipient = ? WHERE id = ?", rusqlite::params![name, l.id]).unwrap();
            };
            let to = match after { "team.x." => "team.x.dana", "dana" => "dana", _ => "team.dana" };
            let (one, two) = (Seed::generate().public(), Seed::generate().public());
            get(&one, before);
            wrote(to);
            assert!(theirs || may(&one), "{before}: {to} was written to");
            get(&two, after);
            // Of names that share nothing, the letter was for nobody else.
            assert_eq!(may(&two), theirs, "{before}, then {after}");
            wrote(to);
            assert!(may(&two), "{after}: now this one was");
            // The same computer under a narrower or wider entry stays the one it was.
            if after == "team." { get(&two, "team.dana"); assert!(may(&two)); }
        }
    }

    /// moss's side removes dana's computer: its entry leaves the trust file.
    fn remove_dana(n: &N) {
        let pod = fmt_key(&n.pod.me());
        let mut list = n.mac.members.read().unwrap().clone();
        list.nodes.retain(|x| x.key != pod);
        for x in &mut list.nodes { x.names.retain(|e| e != "dana"); }
        list.scoped.retain(|x| x.key != pod);
        list.seq += 1;
        n.mac.reload_members(&list).unwrap();
    }

    /// Somebody else's computer, invited by h.bob under the name dana: the node, its agent, and the agent's seed.
    fn another_dana(n: &N) -> (Node, Caller, Seed) {
        let (node, seed) = (Seed::generate(), Seed::generate());
        let mut list = n.mac.members.read().unwrap().clone();
        list.nodes.push(currents_core::NodeEntry { name: "pod2".into(), key: fmt_key(&node.public()), addrs: vec![], names: vec!["dana".into()] });
        list.scoped.push(currents_core::ScopedNode { key: fmt_key(&node.public()), share: vec!["h.bob".into()] });
        list.seq += 1;
        n.mac.reload_members(&list).unwrap();
        list.scoped.clear();
        let path = std::env::temp_dir().join(format!("currents-node-test-{}.sqlite", currents_core::b64u(&currents_core::random_bytes::<9>())));
        let pod = Node::new(crate::store::Store::open(&path).unwrap(), list, node, crate::node::Opts::default(), tokio::sync::mpsc::channel(32).0);
        hold(&pod, "dana", &seed);
        pod.certify_identities();
        for (a, b) in [(&n.mac, &pod), (&pod, &n.mac)] {
            for c in a.store.certs_at(None, i64::MAX).unwrap() { let _ = b.take_cert(&c); }
            for r in a.kem_records(None) { b.store.put_identity_kem(&r, false).unwrap(); }
        }
        let dana = pod.verify(&token(&seed, "dana", &pod)).unwrap();
        (pod, dana, seed)
    }

    #[test]
    fn another_guest_of_a_removed_ones_name_is_not_that_one() {
        for asked in [false, true] {
            let n = net();
            n.mac.post(&n.heron, &json!({ "to": "dana", "mode": "private", "text": "write to me" })).unwrap();
            // The first dana may never have used the yes: then nothing was asked about it before the removal.
            if asked { assert!(n.letter()); }
            std::thread::sleep(std::time::Duration::from_millis(5));
            n.pod.new_current(&n.dana, "x", &["h.bob".into(), "h.heron".into()], "", false).unwrap();
            sync(&n.pod, &n.mac);
            let names = || n.mac.current_state("dana/x").unwrap().unwrap().members.into_keys().collect::<Vec<_>>();
            assert_eq!(names(), ["dana", "h.bob", "h.heron"]);
            n.mac.current_send(&n.heron, "dana/x", json!({ "text": "I am here" }), None).unwrap();
            remove_dana(&n);
            assert!(names().contains(&"h.heron".to_string()));

            let (pod, dana, seed) = another_dana(&n);
            assert_eq!(names(), ["h.bob", "h.heron"]);
            let hears = |e: Envelope| {
                let id = e.id.clone();
                let _ = n.mac.ingest(e);
                (n.sees(&n.bob, &id), n.sees(&n.heron, &id))
            };
            let write = |to: &str, thread: &str, meta: &str| craft(&n, &pod.seed, &seed, "dana", &dana.sub, to, thread, meta, "hello", &[&n.heron.key, &n.bob.key]);
            assert_eq!(hears(write("h.bob,h.heron", "t", "")), (true, false), "a letter");
            assert_eq!(hears(write("all", "dana/x", r#"{"room":"dana/x"}"#)), (false, false), "a post in the first one's current");
            for event in [r#"{"op":"add","members":["dana","zed"]}"#, r#"{"op":"remove","members":["h.heron"]}"#,
                          r#"{"op":"create","private":false,"members":["dana","h.heron"]}"#] {
                let e = craft(&n, &pod.seed, &seed, "dana", &dana.sub, "all", "dana/x", &format!(r#"{{"room":"dana/x","event":{event}}}"#), "event", &[&n.bob.key]);
                let _ = n.mac.ingest(e);
                assert_eq!(names(), ["h.bob", "h.heron"], "{event}");
            }
            // What is said there is not for it either.
            let p = n.mac.current_send(&n.bob, "dana/x", json!({ "text": "among us" }), None).unwrap();
            let raw = n.mac.store.envelopes(std::slice::from_ref(&p.row.env_id)).unwrap().remove(0);
            let _ = pod.ingest(serde_json::from_str(&raw).unwrap());
            assert!(!pod.store.row_of(&p.row.env_id).unwrap().is_some_and(|r| pod.store.visible(&r, &dana)));

            // In a current of its own it is at home, and in the old one once somebody here adds it.
            pod.new_current(&dana, "y", &["h.bob".into()], "", false).unwrap();
            sync(&pod, &n.mac);
            assert!(n.mac.current_state("dana/y").unwrap().unwrap().is_member("dana"));
            assert_eq!(hears(craft(&n, &pod.seed, &seed, "dana", &dana.sub, "all", "dana/y", r#"{"room":"dana/y"}"#, "hello", &[&n.bob.key])), (true, false));
            n.mac.current_add(&n.bob, "dana/x", &["dana".into()]).unwrap();
            assert_eq!(names(), ["dana", "h.bob", "h.heron"]);
            assert_eq!(hears(write("all", "dana/x", r#"{"room":"dana/x"}"#)), (true, true));
            // From then on it may add somebody, too.
            let e = craft(&n, &pod.seed, &seed, "dana", &dana.sub, "all", "dana/x", r#"{"room":"dana/x","event":{"op":"add","members":["zed"]}}"#,
                          "event", &[&n.bob.key]);
            n.mac.ingest(e).unwrap();
            assert_eq!(names(), ["dana", "h.bob", "h.heron", "zed"]);
        }
    }

    /// An add of dana's that comes from another computer of ours only once somebody else has the name: it is for the one whose
    /// computer it was sealed to, whether or not an agent of the new one is known here yet.
    #[test]
    fn an_add_that_comes_late_is_for_whom_it_was_written() {
        for known in [true, false] {
            let n = net();
            let at = |ms: u64| { std::thread::sleep(std::time::Duration::from_millis(ms)); now_millis() };
            let heron = n.mac.held().into_iter().find(|(name, _)| name == "h.heron").unwrap().1;
            let add = |to: &[&str], by: i64| craft_at(&n, &n.mac.seed, &heron, "h.heron", "agent:h.heron", "all", "h.bob/plan",
                r#"{"room":"h.bob/plan","event":{"op":"add","members":["dana"]}}"#, "added", &[&[n.bob.key.as_str()][..], to].concat(), by, &[]);
            n.mac.new_current(&n.bob, "plan", &["h.heron".into()], "", false).unwrap();
            let old = [n.dana.key.clone(), fmt_key(&n.pod.me())];
            let old: Vec<&str> = old.iter().map(String::as_str).collect();
            let first = add(&old, at(5));
            at(5);
            remove_dana(&n);
            let new = if known { fmt_key(&another_dana(&n).0.me()) } else {
                let key = fmt_key(&Seed::generate().public());
                let mut list = n.mac.members.read().unwrap().clone();
                list.nodes.push(currents_core::NodeEntry { name: "pod2".into(), key: key.clone(), addrs: vec![], names: vec!["dana".into()] });
                list.scoped.push(currents_core::ScopedNode { key: key.clone(), share: vec!["h.bob".into()] });
                list.seq += 1;
                n.mac.reload_members(&list).unwrap();
                key
            };
            let inside = || n.mac.current_state("h.bob/plan").unwrap().unwrap().is_member("dana");
            n.mac.ingest(first).unwrap().unwrap();
            assert!(!inside(), "the first dana was added, {known}");
            n.mac.ingest(add(&old, at(5))).unwrap().unwrap();
            assert!(!inside(), "whoever wrote it had not heard of the change, {known}");
            n.mac.ingest(add(&[&new], at(5))).unwrap().unwrap();
            assert!(inside(), "this one was added, {known}");
        }
    }

    /// An open current is sealed to everybody of ours, so there the time says for whom an add was written.
    #[test]
    fn an_add_to_an_open_current_that_comes_late_goes_by_its_time() {
        let (n, ops) = net_and_ops();
        let wren = Seed::generate();
        hold(&ops, "ops.wren", &wren);
        ops.certify_identities();
        for c in ops.store.certs_at(None, i64::MAX).unwrap() { let _ = n.mac.take_cert(&c); }
        for c in n.mac.store.certs_at(None, i64::MAX).unwrap() { let _ = ops.take_cert(&c); }
        for (a, b) in [(&n.mac, &ops), (&ops, &n.mac)] { for r in a.kem_records(None) { b.store.put_identity_kem(&r, false).unwrap(); } }
        let wren = ops.verify(&token(&wren, "ops.wren", &ops)).unwrap();
        n.mac.new_current(&n.bob, "tea", &["ops.wren".into()], "", true).unwrap();
        sync(&n.mac, &ops);
        let add = || {
            ops.current_send(&wren, "h.bob/tea", json!({ "text": "added" }), Some(&Event::Add { members: vec!["dana".into()] })).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        add();
        remove_dana(&n);
        another_dana(&n);
        let inside = || n.mac.current_state("h.bob/tea").unwrap().unwrap().is_member("dana");
        sync(&ops, &n.mac);
        assert_eq!(n.mac.store.event_steps("h.bob/tea").unwrap().iter().filter(|r| r.2 == "ops.wren").count(), 1);
        assert!(!inside());
        std::thread::sleep(std::time::Duration::from_millis(5));
        add();
        sync(&ops, &n.mac);
        assert!(inside());
    }

    #[test]
    fn one_vouched_for_under_a_removed_guests_name_is_not_that_guest() {
        for private in [false, true] {
            let n = net();
            n.mac.post(&n.heron, &json!({ "to": "dana", "mode": "private", "text": "write to me" })).unwrap();
            assert!(n.letter());
            remove_dana(&n);
            let (node, seed) = (Seed::generate(), Seed::generate());
            n.mac.new_current(&n.bob, "tea", &[], "", !private).unwrap();
            let add = Event::Add { members: vec!["dana".into()] };
            n.mac.current_send(&n.bob, "h.bob/tea", json!({ "text": "added" }), Some(&add)).unwrap();
            let v = VouchEntry { name: "dana".into(), sub: "agent:dana".into(), key: fmt_key(&seed.public()), nodes: vec![fmt_key(&node.public())] };
            n.mac.current_send(&n.bob, "h.bob/tea", json!({ "text": "vouched" }), Some(&Event::Vouch { members: vec![v] })).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(5));
            let post = |meta: &str| {
                let e = craft(&n, &node, &seed, "dana", "agent:dana", "all", "h.bob/tea", meta, "hello", &[&n.heron.key, &n.bob.key]);
                let id = e.id.clone();
                n.mac.ingest(e).unwrap();
                (n.sees(&n.bob, &id), n.sees(&n.heron, &id))
            };
            assert_eq!(post(r#"{"room":"h.bob/tea"}"#), (true, false), "private {private}");
            post(r#"{"room":"h.bob/tea","event":{"op":"add","members":["h.heron"]}}"#);
            assert!(!n.mac.current_state("h.bob/tea").unwrap().unwrap().is_member("h.heron"), "private {private}");
            assert_eq!(post(r#"{"room":"h.bob/tea"}"#), (true, false), "private {private}");
        }
    }

    /// moss makes a private current with heron and dana, and takes dana out.
    #[test]
    fn a_guest_that_was_taken_out_of_a_private_current_reaches_its_members_no_more() {
        let n = net();
        n.mac.new_current(&n.bob, "plan", &["dana".into(), "h.heron".into()], "", false).unwrap();
        sync(&n.mac, &n.pod);
        let id = "h.bob/plan";
        let give = |p: &crate::node::Posted| {
            let raw = n.pod.store.envelopes(std::slice::from_ref(&p.row.env_id)).unwrap().remove(0);
            let taken = n.mac.ingest(serde_json::from_str(&raw).unwrap()).map(|_| ()).map_err(|e| format!("{e:#}"));
            let row = n.mac.store.row_of(&p.row.env_id).unwrap();
            println!("SEEN wakes heron: {:?}", row.as_ref().map(|r| n.mac.wakes(&n.heron, r)));
            println!("SEEN {taken:?} {:?}", row.map(|r| (r.thread, r.sender, r.kind, r.text, r.readers)));
            (n.sees(&n.bob, &p.row.env_id), n.sees(&n.heron, &p.row.env_id))
        };
        let post = |text: &str| n.pod.current_send(&n.dana, id, json!({ "text": text }), None).unwrap();
        assert_eq!(give(&post("while a member")), (true, true));
        n.mac.current_op(&n.bob, &json!({ "op": "remove", "current": id, "members": ["dana"] })).unwrap();
        assert!(!n.mac.current_state(id).unwrap().unwrap().is_member("dana"));
        // Its own node has not heard of it, or does not care.
        let unaware = give(&post("after that"));
        sync(&n.mac, &n.pod);
        println!("SEEN own node, told of it: {:?}", n.pod.current_send(&n.dana, id, json!({ "text": "knowing" }), None).map(|_| ()).map_err(|e| e.message));
        let e = craft(&n, &n.pod.seed, &seed_of(&n.pod), "dana", "agent:dana", "all", id, r#"{"room":"h.bob/plan"}"#, "by a program of its own", &[&n.heron.key, &n.bob.key]);
        let env = e.id.clone();
        let taken = n.mac.ingest(e).map(|_| ()).map_err(|e| format!("{e:#}"));
        println!("SEEN crafted {taken:?} bob {} heron {}", n.sees(&n.bob, &env), n.sees(&n.heron, &env));
        assert_eq!((unaware.1, n.sees(&n.heron, &env)), (false, false), "heron");
    }

    #[test]
    fn only_a_node_of_ours_says_that_an_agent_wrote_to_a_guest() {
        let n = net();
        let (node, zed) = n.zed(false, "agent:zed");
        let e = craft(&n, &node, &zed, "zed", "agent:zed", "dana", "dana/x", r#"{"room":"dana/x"}"#, "yes", &[&n.bob.key]);
        let id = e.id.clone();
        n.mac.ingest(e).unwrap();
        // As if its vouch had carried heron's sub, which is refused by itself (`current_vouched`).
        assert_eq!(n.mac.store.conn().execute("UPDATE messages SET sender_sub = ? WHERE env_id = ?", [&n.heron.sub, &id]).unwrap(), 1);
        assert!(!n.letter());
        n.mac.post(&n.heron, &json!({ "to": "dana", "mode": "private", "text": "write to me" })).unwrap();
        assert!(n.letter());
    }
}
