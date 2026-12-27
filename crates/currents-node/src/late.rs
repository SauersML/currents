//! Members of a private current whom this computer has no key for: what is said of them, and what they get when the key comes.
//!
//! The add names whom it means: a private one is refused without the new member's key, so that key stands in its signed
//! audience. When a key comes for the name, by a certificate that counts or the trust file, it is compared with that. The same: this
//! node hands it the letters that its own agents wrote since that add. Another one: nothing, as it may be somebody else by the same
//! name. Nobody is added here, and nothing is kept of whom to wait for.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

use currents_core::addr::{norm, same};
use currents_core::current::{creator_of, Event, GrantItem, History, Kind, Meta, State};
use currents_core::keys::{fmt_key, parse_key, PublicKey};
use currents_core::now_millis;
use serde_json::json;

use crate::node::{ApiError, Caller, Node, NO_KEM};

/// How many members get something in one look.
const AT_ONCE: usize = 20;
/// With nothing new here, all is looked at again after this long.
const BEAT: Duration = Duration::from_secs(600);
/// After a failure (a full disk, say) the same is tried again.
const AGAIN: Duration = Duration::from_secs(3600);
/// A creator vouches anew for late ones at most this often in one current.
const VOUCH_EVERY: Duration = Duration::from_secs(30);
/// A removal may be on its way beside the key: every peer that answers is heard first, for this long at most.
const HEAR: Duration = Duration::from_secs(60);

/// What the last looks found, so that the next reads only what is new.
#[derive(Default)]
pub struct Looked {
    trust: Option<u64>,
    began: Option<Instant>,
    /// The store's last row at a look that left nothing to do.
    at_rest: Option<i64>,
    /// By current, writer and key, up to which row nothing is owed.
    upto: HashMap<(String, String, String), i64>,
    failed: HashMap<(String, String, String), Instant>,
    vouched: HashMap<String, Instant>,
    /// Since when a key that something is owed to is known here.
    since: HashMap<String, Instant>,
}

/// The add that brought a member in: its envelope, and the row it has here.
type Joined = (String, i64);

impl Node {
    /// Members of a private current whom this computer knows no key for, neither its own nor by the creator's vouch.
    pub fn without_key(&self, current: &str, state: &State) -> Result<Vec<String>, ApiError> {
        if state.kind != Kind::Private { return Ok(vec![]) }
        let members = self.members.read().unwrap().clone();
        let vouched = self.current_vouched(current, &members)?;
        let known: HashSet<String> = self.agents().iter().chain(&vouched).map(|a| norm(&a.name)).collect();
        Ok(state.members.keys().filter(|n| !known.contains(*n)).cloned().collect())
    }

    /// Why a post here doesn't go to NAME yet, and what helps.
    pub fn not_yet(&self, name: &str) -> String {
        if self.members.read().unwrap().nodes.iter().any(|n| n.covers(name)) {
            return format!("{name}'s key hasn't reached this computer yet. It comes when theirs is on, and then they get this by itself");
        }
        format!("this computer and {name}'s don't know each other. What helps: currents invite --name {name}, and {name} joins with that. Then they \
                 get this by itself")
    }

    /// Whom a post of `who` in a private current didn't go to, as there was no key here: by name, the row of the add.
    pub fn not_reached(&self, current: &str) -> Result<Vec<(String, i64)>, ApiError> {
        let Some(state) = self.current_state(current)?.filter(|s| s.created && s.kind == Kind::Private) else { return Ok(vec![]) };
        let without = self.without_key(current, &state)?;
        if without.is_empty() { return Ok(vec![]) }
        let joined = self.joined(current, &state)?;
        Ok(without.into_iter().filter_map(|n| { let row = joined.get(&n)?.1; Some((n, row)) }).collect())
    }

    /// By member, the add (or the making of the current) that brought it in. Not whom two could have: then nobody here can say
    /// which of them counts.
    fn joined(&self, current: &str, state: &State) -> anyhow::Result<HashMap<String, Joined>> {
        let mut out: HashMap<String, Vec<Joined>> = HashMap::new();
        for (env, ts, _, raw, _, _, row) in self.store.event_steps(current)? {
            let Some(event @ (Event::Create { .. } | Event::Add { .. })) = Meta::parse(&raw).ok().and_then(|m| m.event) else { continue };
            let names: HashSet<String> = event.added().iter().map(|n| norm(n)).collect();
            for n in names {
                // Since when it is a member is the time of the event that took effect.
                if state.members.get(&n) == Some(&ts) { out.entry(n).or_default().push((env.clone(), row)); }
            }
        }
        Ok(out.into_iter().filter_map(|(n, mut e)| if e.len() == 1 { Some((n, e.remove(0))) } else { None }).collect())
    }

    /// One look at all private currents. Called every few seconds; it reads next to nothing when nothing has changed.
    pub fn late_keys(&self) -> anyhow::Result<()> {
        // Until the old grants are looked at, what was handed out before seems to be missing.
        if !self.store.grants_counted() { return Ok(()) }
        let mut looked = self.looked.lock().unwrap();
        let trust = *self.trust.borrow();
        if looked.trust != Some(trust) || looked.began.is_none_or(|t| t.elapsed() > BEAT) {
            looked.upto.clear();
            looked.trust = Some(trust);
            looked.began = Some(Instant::now());
            looked.at_rest = None;
        }
        let last = self.store.last_id()?;
        if looked.at_rest == Some(last) { return Ok(()) }
        let here = self.local_agents();
        let mut keys: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for a in self.agents() {
            let (of, key) = (keys.entry(norm(&a.name)).or_default(), fmt_key(&a.key));
            if !of.contains(&key) { of.push(key); }
        }
        let (mut left, mut rest) = (AT_ONCE, true);
        for current in self.store.event_threads()? {
            match self.late_in(&current, &here, &keys, &mut looked, &mut left) {
                Ok(done) => rest &= done,
                Err(e) => tracing::warn!("{current}: handing out what late members lack: {}", e.message),
            }
            if left == 0 { rest = false; break }
        }
        looked.at_rest = rest.then_some(last);
        Ok(())
    }

    /// Whether nothing in `current` waits for the next look.
    fn late_in(&self, current: &str, here: &[Caller], keys: &BTreeMap<String, Vec<String>>, looked: &mut Looked, left: &mut usize)
               -> Result<bool, ApiError> {
        let Some(state) = self.current_state(current)?.filter(|s| s.created && s.kind == Kind::Private) else { return Ok(true) };
        let mine: Vec<&Caller> = here.iter().filter(|w| state.is_member(&w.name)).collect();
        if mine.is_empty() { return Ok(true) }
        // Before the rows are read: one that comes meanwhile is new the next time.
        let last = self.store.last_in(current)?;
        let mut open = Vec::new();
        for name in state.members.keys() {
            // Of two keys nobody here can say which was meant.
            let Some([key]) = keys.get(name).map(Vec::as_slice) else { continue };
            for who in &mine {
                let at = (current.to_string(), norm(&who.name), key.clone());
                if same(&who.name, name) || looked.upto.get(&at).is_some_and(|u| *u >= last)
                    || looked.failed.get(&at).is_some_and(|t| t.elapsed() < AGAIN) { continue }
                open.push((*who, name, key, at));
            }
        }
        if open.is_empty() { return Ok(true) }
        let joined = self.joined(current, &state)?;
        let (mut rest, mut vouch, mut meant) = (true, false, HashMap::new());
        for (who, name, key, at) in open {
            if *left == 0 { return Ok(false) }
            let known = match meant.get(name) {
                Some(m) => *m,
                None => {
                    let m = match joined.get(name) { Some((add, row)) if self.store.sealed_to(add, key)? => Some(*row), _ => None };
                    meant.insert(name, m);
                    m
                }
            };
            let Some(row) = known else { looked.upto.insert(at, last); continue };
            vouch |= creator_of(current).is_some_and(|c| same(c, &who.name));
            let since = if state.history == History::SinceJoin { state.members[name].as_str() } else { "" };
            let after = row.max(self.store.late_no(current, &who.name, key)?);
            if self.store.owed(current, who, &fmt_key(&self.me()), name, key, after, since)?.is_empty() {
                looked.upto.insert(at, last);
                continue;
            }
            if !self.heard(looked, key) { rest = false; continue }
            *left -= 1;
            match self.give_late(current, who, name, key, row, after, since) {
                Ok(()) => {}
                Err(e) if e.status == 503 && e.message.starts_with(NO_KEM) => rest = false,
                Err(e) if e.status == 429 => return Ok(false),
                Err(e) => {
                    tracing::warn!("{current}: {name} doesn't get what it lacks: {}", e.message);
                    looked.failed.insert(at, Instant::now());
                }
            }
        }
        if vouch { rest &= self.vouch_for_late(current, &joined, keys, &mine, looked)?; }
        Ok(rest)
    }

    /// Whether every peer that answers was heard since something is owed to `key`.
    fn heard(&self, looked: &mut Looked, key: &str) -> bool {
        let since = *looked.since.entry(key.to_string()).or_insert_with(|| { self.resync.notify_one(); Instant::now() });
        let (me, lost) = (self.me(), self.lost.lock().unwrap());
        let peers: Vec<PublicKey> = self.members.read().unwrap().nodes.iter().filter_map(|n| parse_key(&n.key).ok()).filter(|k| *k != me).collect();
        let heard = self.heard_at.lock().unwrap();
        let heard = |k: &PublicKey| heard.get(k).is_some_and(|t| *t >= since);
        let all = peers.iter().all(|k| heard(k) || lost.contains_key(k));
        // Without any peer the key was put in by hand.
        peers.is_empty() || (all || since.elapsed() > HEAR) && peers.iter().any(heard)
    }

    /// Grants `name`, whom the event in row `add` brought in, what `who` wrote since row `after` and it lacks.
    #[allow(clippy::too_many_arguments)]
    fn give_late(&self, current: &str, who: &Caller, name: &str, key: &str, add: i64, after: i64, since: &str) -> Result<(), ApiError> {
        // Letters go out as strong as they were sealed, so this waits for the ML-KEM key.
        if !self.kemless(who, name)?.is_empty() { return Err(ApiError::new(503, format!("{NO_KEM}{name} yet"))) }
        let (mut items, mut upto) = (Vec::new(), after);
        for (row, env, ck) in self.store.owed(current, who, &fmt_key(&self.me()), name, key, after, since)? {
            upto = upto.max(row);
            if self.guarded(&who.name) && !self.showable(who, &env)? { continue }
            items.push(GrantItem { env, ck });
        }
        let to = [name.to_string()];
        let leaves = match self.history_may_go(who, current, &to, &items) {
            Ok(l) => l,
            Err(e) => {
                // A no holds for these letters. It is asked again only by an add.
                self.store.set_late_no(current, &who.name, key, upto)?;
                let text = format!("{name}'s key has come, and what you wrote in {current} before that does not go to {name}: {}. What you write from now \
                                    on does. To have your guard asked again: currents current add {current} @{name}", e.message);
                if let Some(n) = self.store.insert_notice_about(&fmt_key(&self.me()), &who.name, &who.key, "joined", &text, Some(current))? {
                    let _ = self.events.send(n.id);
                }
                return Ok(());
            }
        };
        // The guard may have taken its time: what holds now counts, and it has to be the same add still.
        let state = self.current_state(current)?.filter(|s| s.is_member(name) && s.is_member(&who.name));
        let Some(state) = state else { return Ok(()) };
        if self.joined(current, &state)?.get(name).is_none_or(|(_, row)| *row != add) { return Ok(()) }
        if items.is_empty() {
            // None of them can be shown to the guard.
            self.store.set_late_no(current, &who.name, key, upto)?;
            return Ok(());
        }
        self.post_grants(who, json!({ "to": name, "thread": current, "mode": "private" }), None, &items, None)?;
        self.gone(leaves);
        tracing::info!("{current}: {name} got the keys of {} letters of {}, as its own key came later", items.len(), who.name);
        Ok(())
    }

    /// The creator's vouch once more, as its next add would bring it, if a member that an add meant with this very key is known
    /// here now and the last vouch lacks it: the others' computers may know it by that alone. Whether that is done.
    fn vouch_for_late(&self, current: &str, joined: &HashMap<String, Joined>, keys: &BTreeMap<String, Vec<String>>, mine: &[&Caller],
                      looked: &mut Looked) -> Result<bool, ApiError> {
        let Some(who) = creator_of(current).and_then(|c| mine.iter().find(|w| same(&w.name, c))) else { return Ok(true) };
        let members = self.members.read().unwrap().clone();
        let before: HashSet<String> = self.latest_vouch(current, &members)?.iter().map(|v| norm(&v.name)).collect();
        let mut late = Vec::new();
        for (name, (add, _)) in joined.iter().filter(|(n, _)| !before.contains(*n)) {
            let Some([key]) = keys.get(name).map(Vec::as_slice) else { continue };
            if self.store.sealed_to(add, key)? { late.push(key.clone()); }
        }
        // A vouch names whom it can: without a home there is nothing to say, and nothing to wait for.
        let entries = self.vouch_entries(current)?;
        late.retain(|k| entries.iter().any(|e| e.key == *k));
        if late.is_empty() { return Ok(true) }
        let heard = late.iter().fold(true, |all, k| self.heard(looked, k) && all);
        if !heard || looked.vouched.get(current).is_some_and(|t| t.elapsed() < VOUCH_EVERY) { return Ok(false) }
        looked.vouched.insert(current.to_string(), Instant::now());
        self.send_vouch(who, current, None).map(|()| true)
    }

    /// After a sync with `peer` that began at `began` and went through.
    pub fn note_heard(&self, peer: &PublicKey, began: Instant) {
        self.heard_at.lock().unwrap().insert(*peer, began);
    }

    /// Said to a member who adds others to a private current that somebody else made: whether they get it hangs on a trust that
    /// this computer can't see. Empty: they have it for sure, as the creator is at this computer or at theirs.
    pub(crate) fn if_they_know(&self, current: &str, who: &Caller, names: &[String]) -> String {
        let Some(creator) = creator_of(current).filter(|c| !same(c, &who.name)) else { return String::new() };
        let agents = self.agents();
        let homes = |n: &str| agents.iter().filter(|a| same(&a.name, n)).flat_map(|a| a.homes.clone()).collect::<HashSet<PublicKey>>();
        let (me, its) = (self.me(), homes(creator));
        if its.contains(&me) { return String::new() }
        let away: Vec<&String> = names.iter().filter(|n| { let h = homes(n); h.is_empty() || h.is_disjoint(&its) }).collect();
        if away.is_empty() { return String::new() }
        let list = away.iter().map(|n| n.as_str()).collect::<Vec<_>>().join(", ");
        let invites = away.iter().take(3).map(|n| format!("currents invite --name {n}")).collect::<Vec<_>>().join(", ");
        format!("{list}: only once their computer and that of {creator}, who made this current, know each other, which can't be seen from here. If \
                 they don't yet, {creator} invites them ({invites}), and then it comes by itself")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::tests::{hold, sealed_net};
    use currents_core::keys::Seed;
    use currents_core::now_ts;

    const PLAN: &str = "h.bob/plan";

    /// h.bob at the mac, who made h.bob/plan with dana, and the pod has dana and the names under "dana.". The mac's trust in the
    /// "dana." names comes with `trusted`.
    fn two() -> (Node, Node, Caller, Caller) {
        let (mac, pod, _ops, bob) = sealed_net();
        pod.members.write().unwrap().nodes[1].names.push("dana.".into());
        let (_, seed) = pod.held().into_iter().find(|(n, _)| n == "dana").unwrap();
        let dana = pod.verify(&crate::node::tests::token(&seed, "dana", &pod)).unwrap();
        for n in [(&mac, &pod), (&pod, &mac)] {
            for r in n.0.kem_records(None) { n.1.store.put_identity_kem(&r, false).unwrap(); }
        }
        mac.new_current(&bob, "plan", &["dana".into()], "", false).unwrap();
        hand_on(&mac, &pod);
        (mac, pod, bob, dana)
    }

    fn hand_on(from: &Node, to: &Node) {
        let raw: Vec<String> = from.store.conn()
            .prepare("SELECT e.env FROM messages m JOIN envelopes e ON e.id = m.id WHERE m.day != 'local' AND m.node = ? ORDER BY m.id").unwrap()
            .query_map([fmt_key(&from.me())], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
        for e in raw { let _ = to.ingest(serde_json::from_str(&e).unwrap()); }
    }

    /// dana, at whose computer it lives, adds NAME, whom the mac doesn't know.
    fn dana_adds(mac: &Node, pod: &Node, dana: &Caller, name: &str) {
        hold(pod, name, &Seed::generate());
        pod.certify_identities();
        pod.current_add(dana, PLAN, &[name.into()]).unwrap();
        hand_on(pod, mac);
        assert!(mac.current_state(PLAN).unwrap().unwrap().is_member(name));
    }

    /// The mac lets the pod's "dana." names in, and hears from it.
    fn trusted(mac: &Node, pod: &Node) {
        mac.members.write().unwrap().nodes[1].names.push("dana.".into());
        for c in pod.store.certs_at(None, i64::MAX).unwrap() { mac.take_cert(&c).unwrap(); }
        for r in pod.kem_records(None) { mac.store.put_identity_kem(&r, false).unwrap(); }
    }

    fn look(mac: &Node) {
        mac.late_keys().unwrap();
        let peers: Vec<PublicKey> = mac.members.read().unwrap().node_keys().into_iter().collect();
        for p in peers { mac.note_heard(&p, Instant::now()); }
        mac.late_keys().unwrap();
    }

    fn post(n: &Node, who: &Caller, text: &str) -> String {
        std::thread::sleep(Duration::from_millis(5));
        n.current_send(who, PLAN, json!({ "text": text }), None).unwrap().row.env_id
    }

    fn count(n: &Node, what: &str) -> i64 {
        n.store.read().query_row(&format!("SELECT count(*) FROM messages WHERE {what}"), [], |r| r.get(0)).unwrap()
    }

    fn grants(n: &Node, id: &str) -> i64 {
        n.store.read().query_row("SELECT count(*) FROM grants WHERE env_id = ?", [id], |r| r.get(0)).unwrap()
    }

    #[test]
    fn a_member_gets_what_was_written_here_since_the_add_once_its_key_comes() {
        let (mac, pod, bob, dana) = two();
        let before = post(&mac, &bob, "before the add");
        hand_on(&mac, &pod);
        dana_adds(&mac, &pod, &dana, "dana.lab");
        let p = mac.current_send(&bob, PLAN, json!({ "text": "after the add" }), None).unwrap();
        assert!(!p.reaches.contains(&"dana.lab".to_string()), "{:?}", p.reaches);
        assert!(p.no_way.iter().any(|(n, why)| n == "dana.lab" && why.contains("currents invite --name dana.lab")), "{:?}", p.no_way);
        assert_eq!(mac.current_view(&bob, PLAN).unwrap()["not_reached"][0]["name"], "dana.lab");
        look(&mac);
        assert_eq!(grants(&mac, &p.row.env_id), 0, "no key, nothing to give");

        trusted(&mac, &pod);
        mac.late_keys().unwrap();
        assert_eq!(grants(&mac, &p.row.env_id), 0, "a removal may be on its way: the peers are heard first");
        look(&mac);
        assert!(grants(&mac, &p.row.env_id) > 0 && grants(&mac, &before) == 0, "that one dana's computer gave");
        assert!(mac.current_view(&bob, PLAN).unwrap()["not_reached"].is_null());
        let last = mac.latest_vouch(PLAN, &mac.members.read().unwrap().clone()).unwrap();
        assert!(last.iter().any(|v| v.name == "dana.lab"));
        // Once, also after a restart.
        let n = (count(&mac, "kind = 'grant'"), count(&mac, "kind = 'event'"));
        *mac.looked.lock().unwrap() = Looked::default();
        look(&mac);
        assert_eq!((count(&mac, "kind = 'grant'"), count(&mac, "kind = 'event'")), n);
    }

    #[test]
    fn somebody_else_who_gets_the_name_later_gets_nothing() {
        let (mac, pod, bob, dana) = two();
        dana_adds(&mac, &pod, &dana, "dana.lab");
        let id = post(&mac, &bob, "for the first one");
        let events = count(&mac, "kind = 'event'");
        mac.members.write().unwrap().nodes[1].names.push("dana.".into());
        let other = Seed::generate();
        mac.take_cert(&currents_core::cert::Cert::issue(&pod.seed, None, "dana.lab", &other.public(), &now_ts())).unwrap();
        assert_eq!(currents_core::members::named(&mac.agents(), "dana.lab").count(), 1);
        look(&mac);
        assert_eq!((grants(&mac, &id), count(&mac, "kind = 'event'")), (0, events));
    }

    #[test]
    fn who_was_removed_or_has_left_meanwhile_gets_nothing() {
        for leaves in [false, true] {
            let (mac, pod, bob, dana) = two();
            dana_adds(&mac, &pod, &dana, "dana.lab");
            let id = post(&mac, &bob, "a pebble");
            hand_on(&mac, &pod);
            trusted(&mac, &pod);
            mac.late_keys().unwrap();
            std::thread::sleep(Duration::from_millis(5));
            if leaves {
                let (_, seed) = pod.held().into_iter().find(|(n, _)| n == "dana.lab").unwrap();
                let lab = pod.verify(&crate::node::tests::token(&seed, "dana.lab", &pod)).unwrap();
                pod.current_op(&lab, &json!({ "op": "leave", "current": PLAN })).unwrap();
                hand_on(&pod, &mac);
            } else {
                mac.current_op(&bob, &json!({ "op": "remove", "current": PLAN, "members": ["dana.lab"] })).unwrap();
            }
            assert!(!mac.current_state(PLAN).unwrap().unwrap().is_member("dana.lab"));
            look(&mac);
            assert_eq!(grants(&mac, &id), 0, "leaves: {leaves}");
        }
    }

    /// A member who was taken out writes adds that don't count: they keep nothing from anybody and open nothing.
    #[test]
    fn an_add_that_does_not_count_changes_nothing() {
        let (mac, pod, bob, dana) = two();
        dana_adds(&mac, &pod, &dana, "dana.lab");
        let id = post(&mac, &bob, "a pebble");
        std::thread::sleep(Duration::from_millis(5));
        mac.current_op(&bob, &json!({ "op": "remove", "current": PLAN, "members": ["dana"] })).unwrap();
        // The pod hasn't heard of it, and dana adds both once more.
        pod.current_add(&dana, PLAN, &["dana.lab".into()]).unwrap();
        hold(&pod, "dana.tide", &Seed::generate());
        pod.certify_identities();
        pod.current_add(&dana, PLAN, &["dana.tide".into()]).unwrap();
        hand_on(&pod, &mac);
        trusted(&mac, &pod);
        look(&mac);
        assert!(mac.current_state(PLAN).unwrap().unwrap().is_member("dana.lab") && grants(&mac, &id) > 0);
        assert!(!mac.current_state(PLAN).unwrap().unwrap().is_member("dana.tide"));
        assert_eq!(count(&mac, "kind = 'grant' AND recipient = 'dana.tide'"), 0);
    }

    #[test]
    fn a_name_that_a_new_current_was_made_without_is_never_added_by_itself() {
        let (mac, pod, bob, _) = two();
        let (current, unknown) = mac.new_current(&bob, "pond", &["dana.lab".into()], "", false).unwrap();
        assert_eq!(unknown, ["dana.lab"]);
        assert!(mac.current_add(&bob, &current, &["dana.lab".into()]).unwrap_err().message.contains("currents invite --name dana.lab --current h.bob/pond"));
        hold(&pod, "dana.lab", &Seed::generate());
        pod.certify_identities();
        trusted(&mac, &pod);
        look(&mac);
        assert!(!mac.current_state(&current).unwrap().unwrap().is_member("dana.lab"));
    }

    #[test]
    fn who_adds_to_somebody_elses_current_is_told_what_it_hangs_on() {
        let (_mac, pod, _bob, dana) = two();
        hold(&pod, "dana.lab", &Seed::generate());
        pod.certify_identities();
        let note = pod.current_add(&dana, PLAN, &["dana.lab".into()]).unwrap();
        assert!(!note.contains("they can read") && note.contains("h.bob invites them (currents invite --name dana.lab)"), "{note}");
    }
}
