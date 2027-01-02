//! Members of a private current whom this computer has no key for: what is said of them, and what they get when the key comes.
//!
//! The add says whom it means: in its signed part stand, for each name, the key and the computers it was at (`MEANS`). When a key
//! comes for the name, by a certificate that counts, the trust file or the creator's vouch, and it is that key, with no computer
//! beside those, this node hands over the letters that its own agents wrote since that add came. Otherwise nothing, as it may be
//! somebody else by the same name, and the writer is told what helps; so it is with an add by a version before 0.5.10, which doesn't
//! say it. Nobody is added here, and nothing is kept of whom to wait for.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use currents_core::addr::{norm, same};
use currents_core::current::{creator_of, current_to, Event, GrantItem, History, Kind, Meta, State, VouchEntry};
use currents_core::keys::{fmt_key, parse_key, PublicKey};
use currents_core::members::Agent;
use currents_core::{now_ts, ts_from_millis};
use serde_json::{json, Value};

use crate::node::{ApiError, Caller, Node, NO_KEM, THEIRS_AHEAD_MS};

/// How many members get something in one look.
const AT_ONCE: usize = 20;
/// So many are named in one notice.
pub(crate) const NAMED: usize = 10;

/// The first of `names`, and how many more there are.
pub(crate) fn ten(names: &[&String]) -> String {
    let some = names.iter().take(NAMED).map(|n| n.as_str()).collect::<Vec<_>>().join(", ");
    if names.len() > NAMED { format!("{some} and {} more", names.len() - NAMED) } else { some }
}
/// With nothing new here, all is looked at again after this long: what failed (a full disk, say) is tried again then.
const BEAT: Duration = Duration::from_secs(600);
/// A creator vouches anew for late ones at most this often in one current.
const VOUCH_EVERY: Duration = Duration::from_secs(30);
/// A removal may be on its way beside the key: every peer that answers is heard first, for this long at most.
const HEAR: Duration = Duration::from_secs(60);

/// A writer is told of a member that lacks something if the add came within this time.
const LATELY_MS: i64 = 14 * 86_400_000;
/// How many members one such notice names.
const TELL_MOST: usize = 10;

/// Before the id of a change that this computer wrote itself and that opens only now, after its folder was put back (`put_back`): `tell_again` looks once more.
pub(crate) const AGAIN_DUE: &str = "again_due:";
/// The first words of the notice for `Node::again`. The client says the same in `say_again`.
const AGAIN: &str = "Since you have a new key: these changes of yours were signed with an earlier one and dated after its end. They may be missing on some \
    computers, for example on one that was off then or came later. Letters and posts of yours from that time may be missing there, too. \
    Where it matters who can read, a new current is the sure way. Look at each, and do again only what you did yourself:";
/// What it says besides where somebody else may have had that key (`given_up`).
const GIVEN_UP: &str = "Somebody else who had that key may have made some of these. What you didn't do yourself, undo: it counts here and on other computers. \
    And look at who is in each of your currents: not all that they did is listed here. What you did before the end of that key may be missing, too, \
    on a computer that was off.";

/// Whether a key of this log was killed, or replaced without a signature of its own, as one that was stolen or lost.
pub fn given_up(log: &currents_core::kel::State) -> bool {
    log.eras.iter().any(|e| e.killed.is_some() || e.until.is_some_and(|(_, how)| how != currents_core::kel::Ended::CosignedRotation))
}

/// What the last looks found, so that the next reads only what is new.
#[derive(Default)]
pub struct Looked {
    trust: Option<u64>,
    began: Option<Instant>,
    /// The store's last row at a look that left nothing to do.
    at_rest: Option<i64>,
    /// By current, its last row at a look that left nothing to do there.
    done: HashMap<String, i64>,
    /// By current, writer, add and key: up to which row the key has all. What it has it keeps, so this holds whatever else changes.
    has: HashMap<(String, String, String, String), i64>,
    /// The same, where nothing is left of what was written long before the add came.
    none_early: HashSet<(String, String, String, String)>,
    vouched: HashMap<String, Instant>,
    /// Since when a key that something is owed to is known here.
    since: HashMap<String, Instant>,
    /// Agents here and the state of their key log for which `again` was looked at.
    again: HashSet<(String, String)>,
}

/// A change of a current that may be missing on other computers (`Node::again`): what it was, and the command that does it again.
pub struct Again {
    /// Removals come first.
    order: u8,
    pub current: String,
    pub what: String,
    pub does: String,
    /// The members that it names, or none: with `order` and `current` what is remembered of a line that was told (`Node::tell_again`), as its
    /// words can change without anything new, say when somebody joins.
    of: Vec<String>,
}

impl Again {
    /// It says only that there is something: it is still asked who is in the current (`put_back`).
    const WAITS: u8 = 4;

    /// What is remembered once it was told, one for each member it names.
    fn marks(&self) -> Vec<String> {
        let one = |n: &str| format!("{}\n{}\n{n}", self.order, self.current);
        if self.of.is_empty() { vec![one("")] } else { self.of.iter().map(|n| one(n)).collect() }
    }

    /// How its line in a notice begins, without what can change.
    fn begins(&self) -> String {
        match self.what.split_once(". In it now") {
            Some((made, _)) => format!("- {made}. In it now"),
            None => format!("- {}. Again: ", self.what),
        }
    }
}

/// By current, writer and member (normalized): the rows that don't go to that member by themselves, and why.
pub type Unmeant = HashMap<(String, String), HashMap<String, (Why, HashSet<i64>)>>;

/// Why a member doesn't get by itself what was written before.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// The add doesn't say which key it means.
    Unsaid,
    /// It means another key, or another computer.
    Other,
    /// Written long before the add came here, whatever its date says.
    Early,
    /// A guest brought in itself, or somebody at its own computer (open currents).
    Itself,
}

/// The add that brought a member in: its envelope, its row here, its date, since when a letter written here can have crossed with
/// it, and the key and the computers that it means.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Added {
    pub env: String,
    pub row: i64,
    pub ts: String,
    pub from: String,
    pub means: Option<Vec<String>>,
}

/// Something the writer's node still has to give, or not yet.
struct Owed {
    items: Vec<(i64, String, String)>,
    /// Letters that wait for their own time.
    held: Vec<i64>,
}

impl Node {
    /// Members of a private current whom this computer knows no key for, neither its own nor by the creator's vouch.
    pub fn without_key(&self, current: &str, state: &State) -> Result<Vec<String>, ApiError> {
        if state.kind != Kind::Private { return Ok(vec![]) }
        let members = self.members.read().unwrap().clone();
        let vouched = self.current_vouched(current, &members)?;
        let known: HashSet<String> = self.agents().iter().chain(&vouched).map(|a| norm(&a.name)).collect();
        Ok(state.members.keys().filter(|n| !known.contains(*n)).cloned().collect())
    }

    /// Why a post of `who` in `current` doesn't go to NAME yet, and what helps. `says`: whether the add says which key it means.
    /// The way out is the same one for whoever adds, is added or posts: the maker of the current invites NAME, once for all.
    fn not_yet(&self, current: &str, who: &str, name: &str, says: bool) -> String {
        let covered = self.members.read().unwrap().nodes.iter().any(|n| n.covers(name));
        let (why, what) = if covered { (format!("{name}'s key hasn't reached this computer yet. It comes when theirs is on"), "") }
            else { (format!("this computer and {name}'s don't know each other"), "What helps: ") };
        let invite = match creator_of(current).filter(|c| !same(c, who)) {
            _ if covered => String::new(),
            Some(maker) => format!("{maker}, who made this current, invites them (currents invite --name {name}), and {name} joins with that. "),
            None => format!("invite them (currents invite --name {name}), and {name} joins with that. "),
        };
        let then = if says { "Then they get this by itself".to_string() }
            else { format!("Then add them once more, and they get what they lack: currents current add {current} @{name}") };
        format!("{why}. {what}{invite}{then}")
    }

    /// Who of a private current no post here goes to, as there is no key: by name, the row of the add, and what is said of it to `who`.
    pub fn keyless(&self, current: &str, who: &str) -> Result<Vec<(String, i64, String)>, ApiError> {
        let Some(state) = self.current_state(current)?.filter(|s| s.created && s.kind == Kind::Private) else { return Ok(vec![]) };
        let without = self.without_key(current, &state)?;
        if without.is_empty() { return Ok(vec![]) }
        let adds = self.added(current, &without)?;
        Ok(without.into_iter().filter_map(|n| {
            let add = adds.get(&n)?;
            let why = self.not_yet(current, who, &n, add.means.is_some());
            Some((n, add.row, why))
        }).collect())
    }

    /// Who doesn't get by itself what `who` wrote in `current`, each with the rows.
    pub fn unmeant_in(&self, current: &str, who: &str) -> HashMap<String, HashSet<i64>> {
        self.unmeant.lock().unwrap().get(&(current.to_string(), norm(who))).into_iter().flatten().map(|(n, (_, rows))| (n.clone(), rows.clone())).collect()
    }

    /// The members of `current` that don't get all of what `who` wrote there, each with the reason and what helps.
    pub fn said_of_late(&self, current: &str, who: &str) -> Result<Vec<Value>, ApiError> {
        let mut out: Vec<Value> = self.keyless(current, who)?.into_iter().map(|(n, _, why)| json!({ "name": n, "why": why })).collect();
        let mut late: Vec<(String, Why)> = self.unmeant.lock().unwrap().get(&(current.to_string(), norm(who))).into_iter().flatten()
            .map(|(n, (why, _))| (n.clone(), *why)).collect();
        late.sort_by(|a, b| a.0.cmp(&b.0));
        let open = self.current_state(current)?.is_some_and(|s| !s.private());
        out.extend(late.into_iter().map(|(n, why)| json!({ "why": Self::late_words(why, current, &n, open), "name": n })));
        Ok(out)
    }

    /// Why `n` doesn't get by itself what was written before, and what helps.
    fn late_words(why: Why, current: &str, n: &str, open: bool) -> String {
        let why = match why {
            Why::Unsaid => format!("what you wrote before {n}'s key came here doesn't go there by itself, as the add doesn't say which key it means"),
            Why::Other => format!("the key or computer that {n} has now isn't the one it was added with, so what you wrote before that came doesn't go there"),
            Why::Itself => format!("{n} was brought in by its own computer, so what you wrote before that doesn't go there by itself"),
            Why::Early => format!("what you wrote before this computer heard that {n} was added doesn't go there by itself"),
        };
        if open { format!("{why}. Unless you have sent it again since, {n} lacks it") }
        else { format!("{why}. If it is the {n} you mean and they lack it: currents current add {current} @{n}") }
    }

    /// The same as a notice to `who`, quietly and once for each add and key: when it was written, nobody could say that it doesn't
    /// go to them. `late`: the name, the add and the key, and why.
    fn tell_late(&self, current: &str, who: &Caller, late: &[(&str, String, Why)], open: bool) -> Result<(), ApiError> {
        let (place, arg) = if crate::wake::plain(current) { (current, current) }
                           else { ("a current whose name is not shown here (currents list has it)", "CURRENT") };
        let (mut lines, mut keys) = (Vec::new(), Vec::new());
        for (name, what, why) in late {
            let key = format!("late_told:{} {current} {name} {what}", norm(&who.name));
            if self.store.has_setting(&key)? { continue }
            if lines.len() < TELL_MOST { lines.push(format!("{place}: {}", Self::late_words(*why, arg, name, open))); }
            keys.push(key);
        }
        if keys.is_empty() { return Ok(()) }
        if keys.len() > lines.len() { lines.push(format!("The same goes for {} more. Who they are: currents current info {arg}", keys.len() - lines.len())); }
        if let Some(n) = self.store.notice_once(&fmt_key(&self.me()), &who.name, &who.key, "left out", &lines.join("\n\n"), &keys)? {
            let _ = self.events.send(n.id);
        }
        Ok(())
    }

    /// For each of `names`, the add that brought it in for its present stay. From the fold that says who is a member (`state_and_adds`).
    /// Only that one counts: whoever is in there can write further ones.
    pub(crate) fn added(&self, current: &str, names: &[String]) -> anyhow::Result<HashMap<String, Added>> {
        let Some((_, adds)) = self.state_and_adds(current)? else { return Ok(HashMap::new()) };
        let steps = self.store.event_steps(current)?;
        let steps: HashMap<&str, &crate::store::Step> = steps.iter().map(|r| (r.0.as_str(), r)).collect();
        Ok(names.iter().filter_map(|n| {
            let (env, ts, _, meta, _, received, row) = steps.get(adds.stay.get(n)?.first()?.as_str())?;
            // The date is its writer's word, so when it came here counts, less what clocks differ.
            let from = ts_from_millis(received - THEIRS_AHEAD_MS).max(ts.clone());
            Some((n.clone(), Added { env: env.clone(), row: *row, ts: ts.clone(), from, means: Meta::stored(meta).ok().and_then(|m| m.means(n)) }))
        }).collect())
    }

    /// Whether an add that still holds in `current` lets in this very `agent` (`meant`).
    pub(crate) fn added_as(&self, current: &str, agent: &Agent, known: &[Agent]) -> anyhow::Result<bool> {
        let Some((_, adds)) = self.state_and_adds(current)? else { return Ok(false) };
        let name = norm(&agent.name);
        let Some(ids) = adds.stay.get(&name) else { return Ok(false) };
        Ok(self.store.event_steps(current)?.iter().filter(|s| ids.contains(&s.0)).any(|(env, ts, _, meta, _, _, row)| {
            let means = Meta::stored(meta).ok().and_then(|m| m.means(&name));
            self.meant(&Added { env: env.clone(), row: *row, ts: ts.clone(), from: ts.clone(), means }, agent, known).is_ok()
        }))
    }

    /// Whether `add` means this very `agent`: its key and each computer that certifies it, and no other name in `known` counts for the
    /// key (`called::two_names`).
    pub(crate) fn meant(&self, add: &Added, agent: &Agent, known: &[Agent]) -> Result<(), Why> {
        let means = add.means.as_ref().ok_or(Why::Unsaid)?;
        if crate::called::two_names(agent, known, &self.members.read().unwrap()) { return Err(Why::Other) }
        let (key, homes) = means.split_first().ok_or(Why::Unsaid)?;
        let same_key = self.store.reads_as(key, &fmt_key(&agent.key));
        if same_key && agent.homes.iter().all(|h| homes.contains(&fmt_key(h))) { Ok(()) } else { Err(Why::Other) }
    }

    /// The agents that count in `current`: those known here, and whom its creator vouches for.
    fn known_in(&self, current: &str) -> anyhow::Result<(Vec<Agent>, Vec<Agent>)> {
        let members = self.members.read().unwrap().clone();
        Ok((self.agents(), self.current_vouched(current, &members)?))
    }

    /// The one agent called `name`, and whether only the creator's vouch lets it in. None if there are two keys for the name.
    fn the_one<'a>(name: &str, known: &'a [Agent], vouched: &'a [Agent]) -> Option<(&'a Agent, bool)> {
        let one = |list: &'a [Agent]| {
            let all: Vec<&Agent> = list.iter().filter(|a| same(&a.name, name)).collect();
            (all.len(), all.first().copied())
        };
        match one(known) {
            (0, _) => match one(vouched) { (1, Some(a)) => Some((a, true)), _ => None },
            (1, Some(a)) => Some((a, false)),
            _ => None,
        }
    }

    /// One look at all private currents. Called every few seconds; it reads next to nothing when nothing has changed.
    pub fn late_keys(&self) -> anyhow::Result<()> {
        // Until the old grants are looked at, what was handed out before seems to be missing.
        if !self.store.grants_counted() { return Ok(()) }
        let mut looked = self.looked.lock().unwrap();
        let trust = *self.trust.borrow();
        if looked.trust != Some(trust) || looked.began.is_none_or(|t| t.elapsed() > BEAT) {
            looked.done.clear();
            looked.trust = Some(trust);
            looked.began = Some(Instant::now());
            looked.at_rest = None;
            if let Err(e) = self.tell_again(&mut looked.again) { tracing::warn!("changes signed with an earlier key: {e:#}"); }
        }
        let last = self.store.last_id()?;
        if looked.at_rest == Some(last) { return Ok(()) }
        let here = self.local_agents();
        let (mut left, mut rest) = (AT_ONCE, true);
        for current in self.store.event_threads()? {
            if creator_of(&current).is_none() { continue }
            // Before the rows are read: one that comes meanwhile is new the next time.
            let upto = self.store.last_in(&current)?;
            if looked.done.get(&current).is_some_and(|d| *d >= upto) { continue }
            let done = self.late_in(&current, upto, &here, &mut looked, &mut left).unwrap_or_else(|e| {
                tracing::warn!("{current}: handing out what late members lack: {}", e.message);
                true // the next beat
            });
            if done { looked.done.insert(current, upto); }
            rest &= done;
            if left == 0 { rest = false; break }
        }
        looked.at_rest = rest.then_some(last);
        Ok(())
    }

    /// Changes to currents by `who` at this computer, signed with an earlier key, that other computers may not have. Only what still holds and
    /// wasn't done again is named. Nothing is written by itself: only `who` knows which of them are their own.
    pub fn again(&self, who: &Caller) -> anyhow::Result<Vec<Again>> {
        let view = self.kel_view();
        let Some(log) = view.of(&who.name).filter(|s| s.eras.len() > 1) else { return Ok(vec![]) };
        let (me, given_up, mut out) = (fmt_key(&self.me()), given_up(log), Vec::new());
        // Whether a change is void by the log. This goes for each computer it was written at.
        let void = |log: &currents_core::kel::State, env: &str, ts: &str| -> anyhow::Result<bool> {
            let at = currents_core::parse_ts(ts).unwrap_or(0).max(0) as u64;
            let key = self.store.signed_with(env)?.and_then(|k| parse_key(&k).ok());
            Ok(key.and_then(|k| log.era(&k)).is_some_and(|e| e.killed.is_some_and(|t| at >= t) || e.until.is_some_and(|(t, _)| at >= t)))
        };
        for current in self.store.event_threads()? {
            let Some(maker) = creator_of(&current) else { continue };
            let mut steps: Vec<crate::store::Step> = self.store.event_steps(&current)?.iter().filter(|s| same(&s.2, &who.name)).cloned().collect();
            steps.sort_by_key(|s| s.6);
            // Each change, whether it is void, and whether this computer has to name it. One that is void clears nothing, whoever wrote it.
            let (mut own, mut missing, mut left_at) = (Vec::new(), HashSet::new(), None);
            for (env, ts, _, meta, node, _, id) in steps {
                let Some(event) = Meta::stored(&meta).ok().and_then(|m| m.event) else { continue };
                let late = void(log, &env, &ts)?;
                let mine = late && node == me;
                if matches!(event, Event::Leave {}) && (mine || !late) { left_at = mine.then_some(id); }
                if late { missing.insert(env); }
                own.push((late, mine, event));
            }
            // Whom a removal by the maker took out that is refused here: for the others they are out.
            let refused = self.refused_removals(&current)?;
            let why = self.why_out(&current, &refused)?;
            // One's own leaving can be refused here as well. The others who left say that themselves.
            let has_left = why.left.iter().any(|n| same(n, &who.name));
            let (once_more, let_in) = if same(maker, &who.name) { (why.taken, why.let_in) } else { (vec![], vec![]) };
            if !own.iter().any(|(_, mine, _)| *mine) && once_more.is_empty() && let_in.is_empty() && !has_left || crate::people::only_list(self, &current)?.is_some() { continue }
            let Some((state, adds)) = self.state_and_adds(&current)?.filter(|(s, _)| s.created) else { continue };
            // While it is asked who is in it, somebody named to be added again can be one who was taken out since: so only that there is something.
            let asked = self.hold_until_heard(&current)?.is_some();
            let mut say = |order, what: String, does: String, of: &[String]| {
                if !asked { return out.push(Again { order, current: current.clone(), what, does, of: of.to_vec() }); }
                if out.last().is_some_and(|a: &Again| a.current == current) { return; }
                out.push(Again { order: Again::WAITS, current: current.clone(), what: format!("something in {current}"), does: "once it is known who is in it".into(), of: vec![] });
            };
            // Those that such a change names, unless a later one of that kind names them too.
            let left = |of: &dyn Fn(&Event) -> Vec<String>| {
                let mut left = std::collections::BTreeSet::new();
                for (late, mine, e) in &own { for n in of(e) { if *mine { left.insert(n); } else if !*late { left.remove(&n); } } }
                left
            };
            let all = |names: &[String]| names.iter().map(|n| norm(n)).collect::<Vec<_>>();
            let list = |names: &[String]| (names.join(", "), names.iter().map(|n| format!("@{n}")).collect::<Vec<_>>().join(" "));
            if !state.is_member(&who.name) {
                // Whoever isn't in it any more can change nothing there.
                let Some(left_at) = left_at.filter(|_| !same(maker, &who.name)) else { continue };
                // Done, once the maker has taken this one out, by a change that isn't void itself.
                let mut done = false;
                for (env, ts, by, meta, .., id) in self.store.event_steps(&current)?.iter() {
                    done = done || *id > left_at && same(by, maker) && matches!(Meta::stored(meta).ok().and_then(|m| m.event), Some(Event::Remove { members }) if members.iter().any(|m| same(m, &who.name)))
                        && !view.of(maker).map_or(Ok(false), |l| void(l, env, ts))?;
                }
                if !done {
                    say(1, format!("you left {current}"), format!("ask {maker}, who made it, to run: currents current remove {current} @{}", who.name), &[]);
                }
                continue;
            }
            if has_left {
                say(1, format!("you left {current}"), format!("currents current leave {current}"), &[]);
                continue;
            }
            let made: Vec<(bool, bool)> = own.iter().filter(|(.., e)| matches!(e, Event::Create { .. })).map(|(late, mine, _)| (*late, *mine)).collect();
            if made.iter().any(|(_, mine)| *mine) && made.iter().all(|(late, _)| *late) {
                let names: Vec<String> = state.members.keys().filter(|n| !same(n, &who.name) && !refused.contains(n)).cloned().collect();
                let (names, at) = if names.is_empty() { ("nobody else".into(), String::new()) } else { list(&names) };
                say(3, format!("you made {current}. In it now, besides you: {names}"),
                    // After a key that was given up the command names nobody: `who` has to choose them anew.
                    if given_up || at.is_empty() { format!("make a new one under another name, add those you want in it, and leave this one: currents current new NAME, then currents current leave {current}") }
                    else { format!("make a new one under another name, with those you want in it, and leave this one: currents current new NAME {at}, then currents current leave {current}") }, &[]);
                continue; // the new one has none of the other changes
            }
            let mut gone: Vec<String> = left(&|e| if let Event::Remove { members } = e { all(members) } else { vec![] }).into_iter().filter(|n| !state.is_member(n)).collect();
            // Whom one that was out by such a removal had let in is out for the others, too.
            gone.extend(once_more);
            if !let_in.is_empty() {
                let (names, at) = list(&let_in);
                say(0, format!("{names} got into {current} by somebody who was out of it"), format!("currents current remove {current} {at}"), &let_in);
            }
            if !gone.is_empty() {
                let (names, at) = list(&gone);
                say(0, format!("you took {names} out of {current}"), format!("currents current remove {current} {at}"), &gone);
            }
            let came: Vec<String> = left(&|e| if let Event::Add { members } = e { all(members) } else { vec![] })
                .into_iter().filter(|n| state.is_member(n) && !refused.contains(n) && adds.stay.get(n).is_none_or(|ids| ids.iter().all(|id| missing.contains(id)))).collect();
            if !came.is_empty() {
                let (names, at) = list(&came);
                say(2, format!("you added {names} to {current}"), format!("currents current add {current} {at}"), &came);
            }
        }
        out.sort_by(|a, b| (a.order, &a.current).cmp(&(b.order, &b.current)));
        Ok(out)
    }

    /// Tells each agent here once for each new key what `again` finds, without waking it. `looked`: whose key log was looked at in which state.
    /// Nothing is added to it later, as nobody signs with the earlier key any more; but on a computer whose folder was put back, one of its own changes can
    /// open later, and what is in a current is told only once it is known who is in it. Then it looks again and tells what it hasn't told.
    fn tell_again(&self, looked: &mut HashSet<(String, String)>) -> anyhow::Result<()> {
        let view = self.kel_view();
        // One that isn't written yet stays for the next look.
        let (mut due, mut writers) = (Vec::new(), HashSet::new());
        for id in self.store.again_due()? {
            let Some(row) = self.store.row_of(&id)?.filter(|r| r.kind == "event" && r.meta.is_some()) else { continue };
            writers.insert(norm(&row.sender));
            due.push(id);
        }
        looked.retain(|(name, _)| !writers.contains(name));
        for who in self.local_agents() {
            let Some(log) = view.of(&who.name).filter(|s| s.eras.len() > 1) else { continue };
            let state = (norm(&who.name), currents_core::b64u(&log.digest));
            if looked.contains(&state) { continue }
            let key = format!("again_told:{} {}", state.0, state.1);
            let was_told = self.store.has_setting(&key)?;
            let waits = format!("again_waits:{} {}", state.0, state.1);
            let mut wait = false;
            if !was_told || writers.contains(&state.0) || self.store.has_setting(&waits)? {
                let all = self.again(&who)?;
                wait = all.iter().any(|a| a.order == Again::WAITS);
                let mark = |m: String| format!("{key}\n{m}");
                // v0.5.17 and before remembered only the notice. By the line's beginning: one current's name can begin with another's.
                let before = if was_told && !self.store.has_setting(&mark(String::new()))? { self.store.told_again(&who.name)? } else { vec![] };
                let mut keys = vec![key.clone(), mark(String::new())];
                let mut new = Vec::new();
                for a in all {
                    let marks: Vec<String> = a.marks().into_iter().map(mark).collect();
                    let mut told = before.iter().any(|t| t.contains(&a.begins()));
                    if !told {
                        told = true;
                        for m in &marks { told = told && self.store.has_setting(m)?; }
                    }
                    keys.extend(marks);
                    if !told { new.push(a); }
                }
                let all = new;
                if wait { self.store.set_mark(&waits)?; }
                if !all.is_empty() {
                    let lines: Vec<String> = all.iter().take(TELL_MOST).map(|a| if crate::wake::plain(&a.current) { format!("- {}. Again: {}", a.what, a.does) }
                        else { "- something in a current whose name is not shown here".into() }).collect();
                    let more = if all.len() > lines.len() { format!("\n- and {} more", all.len() - lines.len()) } else { String::new() };
                    let text = format!("{AGAIN}\n{}{more}\n{}What is left of this: currents identity show", lines.join("\n"), if given_up(log) { format!("{GIVEN_UP}\n") } else { String::new() });
                    if let Some(n) = self.store.notice_once(&fmt_key(&self.me()), &who.name, &who.key, "new key", &text, &keys)? { let _ = self.events.send(n.id); }
                }
                if !wait { self.store.clear_mark(&waits)?; }
            }
            if !wait { looked.insert(state); }
        }
        self.store.again_looked(&due)?;
        Ok(())
    }

    /// Whether nothing in `current` waits for the next look.
    fn late_in(&self, current: &str, upto: i64, here: &[Caller], looked: &mut Looked, left: &mut usize) -> Result<bool, ApiError> {
        let state = self.current_state(current)?.filter(|s| s.created && s.kind == Kind::Private);
        let mine: Vec<&Caller> = here.iter().filter(|w| state.as_ref().is_some_and(|s| s.is_member(&w.name))).collect();
        let Some(state) = state.filter(|_| !mine.is_empty()) else {
            // What is said of an open one is `late_in_open`'s.
            if !self.current_state(current)?.is_some_and(|s| s.created && !s.private()) { self.unmeant.lock().unwrap().retain(|(c, _), _| c != current); }
            return Ok(true);
        };
        let names: Vec<String> = state.members.keys().cloned().collect();
        let (known, vouched) = self.known_in(current)?;
        let adds = self.added(current, &names)?;
        let (mut rest, mut unmeant, posts) = (true, Unmeant::new(), Default::default());
        // Whom a notice is due for. Not for the adds of long ago that an older version left behind: the current's page has those.
        let (mut tell, lately) = (vec![Vec::new(); mine.len()], ts_from_millis(currents_core::now_millis() - LATELY_MS));
        for name in &names {
            let Some((agent, by_vouch)) = Self::the_one(name, &known, &vouched) else { continue };
            let Some(add) = adds.get(name) else { continue };
            let since = if state.history == History::SinceJoin { state.members[name].as_str() } else { "" };
            let meant = self.meant(add, agent, &known);
            for (i, who) in mine.iter().enumerate().filter(|(_, w)| !same(&w.name, name)) {
                let at = (current.to_string(), norm(&who.name), add.env.clone(), fmt_key(&agent.key));
                // What doesn't go by itself is said: all of it, or what was written too long before the add came.
                if meant.is_err() || add.ts < add.from && !looked.none_early.contains(&at) {
                    let mut rows: HashSet<i64> = self.owed(current, who, agent, add, Some(&add.ts), since, 0, &posts)?.items.iter().map(|i| i.0).collect();
                    if meant.is_ok() {
                        for i in self.owed(current, who, agent, add, Some(&add.from), since, 0, &posts)?.items { rows.remove(&i.0); }
                        if rows.is_empty() { looked.none_early.insert(at.clone()); }
                    }
                    if !rows.is_empty() {
                        let why = meant.err().unwrap_or(Why::Early);
                        if add.from > lately {
                            // What would change it may be on its way: a certificate, a removal.
                            if self.heard(looked, &fmt_key(&agent.key)) { tell[i].push((name.as_str(), format!("{} {}", add.env, fmt_key(&agent.key)), why)); }
                            else { rest = false; }
                        }
                        unmeant.entry((current.to_string(), norm(&who.name))).or_default().insert(name.clone(), (why, rows));
                    }
                }
                if meant.is_err() { continue }
                let owed = self.owed(current, who, agent, add, None, since, looked.has.get(&at).copied().unwrap_or(0), &posts)?;
                rest &= owed.held.is_empty();
                if owed.items.is_empty() {
                    if owed.held.is_empty() { looked.has.insert(at, upto); }
                    continue
                }
                if *left == 0 || !self.heard(looked, &fmt_key(&agent.key)) { rest = false; continue }
                *left -= 1;
                match self.give_late(current, who, (agent, by_vouch), add, since) {
                    Ok(()) => {}
                    // Its turn is another's: many such must not hold up whoever comes after them.
                    Err(e) if e.status == 503 && e.message.starts_with(NO_KEM) => (*left, rest) = (*left + 1, false),
                    Err(e) if e.status == 429 => rest = false,
                    Err(e) => tracing::warn!("{current}: {name} doesn't get what it lacks: {}", e.message),
                }
            }
        }
        {
            let mut all = self.unmeant.lock().unwrap();
            all.retain(|(c, _), _| c != current);
            all.extend(unmeant);
        }
        for (who, late) in mine.iter().zip(&tell) { self.tell_late(current, who, late, false)?; }
        if let Some(who) = creator_of(current).and_then(|c| mine.iter().find(|w| same(&w.name, c))) {
            rest &= self.vouch_for_late(current, who, looked)?;
        }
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

    /// The changes that whoever `add` brought in needs for the list of members and didn't get with it, as it didn't come after them: an
    /// add of somebody who is in there, and the end of a stay whose add it did get. A change is signed as a whole, so its text and
    /// whoever else it names go with it.
    fn needed(&self, current: &str, add: &Added, posts: &crate::guest::Posts) -> Result<HashSet<String>, ApiError> {
        let Some(state) = self.current_state(current)? else { return Ok(HashSet::new()) };
        let steps: Vec<(String, String, Event)> = self.store.event_steps(current)?.iter()
            .filter_map(|s| Some((s.0.clone(), s.2.clone(), Meta::stored(&s.3).ok()?.event?))).collect();
        let got: HashSet<&str> = steps.iter().map(|s| s.0.as_str())
            .filter(|id| *id == add.env || crate::guest::descends(posts, &[add.env.as_str()], id) == Some(true)).collect();
        let knows = |n: &str| steps.iter().any(|(id, _, e)| got.contains(id.as_str()) && e.added().iter().any(|a| same(a, n)));
        Ok(steps.iter().filter(|(id, by, e)| !got.contains(id.as_str()) && match e {
            Event::Create { .. } => true,
            Event::Add { members } => members.iter().any(|n| state.is_member(n)),
            Event::Remove { members } => members.iter().any(|n| knows(n)),
            Event::Leave {} => knows(by),
            Event::Topic { .. } | Event::Vouch { .. } => false,
        }).map(|(id, ..)| id.clone()).collect())
    }

    /// What `who` wrote here after the row, or since the date, of `add`, and `agent` lacks. Without what the guard of `who` said no
    /// to. Only rows after `has`. FROM: since this date, letters and changes alike. Without it the date is the add's, and changes of
    /// members count whatever their date, as far as `agent` needs them for the list of members (`needed`). POSTS:
    /// those of the current, read once if that has to be asked.
    #[allow(clippy::too_many_arguments)]
    fn owed(&self, current: &str, who: &Caller, agent: &Agent, add: &Added, from: Option<&str>, since: &str, has: i64,
            posts: &std::cell::OnceCell<crate::guest::Posts>) -> Result<Owed, ApiError> {
        let (key, date) = (fmt_key(&agent.key), from.unwrap_or(&add.from));
        let mut rows = self.store.owed(current, who, &fmt_key(&self.me()), &agent.name, &key, (add.row, date, from.is_none()), since, has)?;
        let early = |r: &(i64, String, String, String)| r.0 <= add.row && r.1.as_str() < date;
        if from.is_none() && rows.iter().any(early) {
            if posts.get().is_none() { let _ = posts.set(self.store.posts_in(current)?); }
            let needed = self.needed(current, add, posts.get().expect("set above"))?;
            rows.retain(|r| !early(r) || needed.contains(&r.2));
        }
        let (now, no) = (now_ts(), self.store.late_no(current, &who.name, &key)?);
        let (mut items, mut held) = (Vec::new(), Vec::new());
        for (row, ts, env, ck) in rows {
            if ts > now || self.store.waits_here(&env)? { held.push(row) } else if row > no.0 || no.1.contains(&row) { items.push((row, env, ck)) }
        }
        Ok(Owed { items, held })
    }

    /// Grants `agent`, whom `add` meant, what `who` wrote since then and it lacks.
    fn give_late(&self, current: &str, who: &Caller, (agent, by_vouch): (&Agent, bool), add: &Added, since: &str) -> Result<(), ApiError> {
        let name = agent.name.as_str();
        // Letters go out as strong as they were sealed, so this waits for the ML-KEM key.
        let (members, agents) = (self.members.read().unwrap().clone(), self.agents());
        let with: Vec<Agent> = agents.iter().chain(by_vouch.then_some(agent)).cloned().collect();
        let its: Vec<PublicKey> = std::iter::once(agent.key).chain(agent.homes.iter().copied()).collect();
        if !self.kemless_keys(&members, &with, &its)?.is_empty() { return Err(ApiError::new(503, format!("{NO_KEM}{name} yet"))) }
        let owed = self.owed(current, who, agent, add, None, since, 0, &Default::default())?;
        let mut items = Vec::new();
        for (_, env, ck) in &owed.items {
            if self.guarded(&who.name) && !self.showable(who, env)? { continue }
            items.push(GrantItem { env: env.clone(), ck: ck.clone() });
        }
        let keys = || self.keys_of_late(current, who, (agent, by_vouch), add, &items);
        self.can_be_sealed(name, &items, &keys)?;
        // Asked again only by an add. What waits for its time was not asked about.
        let key = fmt_key(&agent.key);
        let no = || {
            let before = self.store.late_no(current, &who.name, &key)?;
            let upto = owed.items.iter().map(|i| i.0).max().unwrap_or(0).max(before.0);
            self.store.set_late_no(current, &who.name, &key, upto, &owed.held.iter().copied().filter(|r| *r < upto).collect::<Vec<_>>())
        };
        let sealed_to = if self.guarded(&who.name) { keys()? } else { vec![] };
        let leaves = match self.history_may_go(who, current, &[name.to_string()], &sealed_to, &items) {
            Ok(l) => l,
            Err(e) => {
                no()?;
                let text = format!("{name}'s key has come, and what you wrote in {current} before that does not go to {name}: {}. What you write from now \
                                    on does. To have your guard asked again: currents current add {current} @{name}", e.message);
                if let Some(n) = self.store.insert_notice_about(&fmt_key(&self.me()), &who.name, &who.key, "joined", &text, Some(current))? {
                    let _ = self.events.send(n.id);
                }
                return Ok(());
            }
        };
        if items.is_empty() { return Ok(no()?) } // none of them can be shown to the guard
        let (to, meta) = if by_vouch { (current_to(current), Some(current)) } else { (name.to_string(), None) };
        self.may_give(current)?;
        self.post_grants_to(who, json!({ "to": to, "thread": current, "mode": "private" }), meta, &items, None, Some(&keys))?;
        self.gone(leaves);
        tracing::info!("{current}: {name} got the keys of {} letters of {}, as its own key came later", items.len(), who.name);
        Ok(())
    }

    /// Before the guard is asked, and as `post_by` sees it: a grant of v2 letters that can't be sealed to every reader, another
    /// computer of the writer say, isn't sent. One of v1 letters goes out all the same.
    fn can_be_sealed(&self, name: &str, items: &[GrantItem], keys: &dyn Fn() -> Result<Vec<PublicKey>, ApiError>) -> Result<(), ApiError> {
        if items.is_empty() || !(self.v2_only() || self.grants_v2(items)) { return Ok(()) }
        let members = self.members.read().unwrap().clone();
        if self.kemless_keys(&members, &self.agents(), &keys()?)?.is_empty() { return Ok(()) }
        Err(ApiError::new(503, format!("{NO_KEM}a reader of the grant to {name} yet")))
    }

    /// Whom a grant of `items` to `agent` is sealed to. Asked right before the sealing, and the guard may have taken its time: what
    /// holds then counts. Nobody but whom the add meant, whoever else has the name by then.
    fn keys_of_late(&self, current: &str, who: &Caller, (agent, by_vouch): (&Agent, bool), add: &Added, items: &[GrantItem]) -> Result<Vec<PublicKey>, ApiError> {
        let name = agent.name.as_str();
        let gone = || ApiError::new(409, format!("{name} is not who was added any more"));
        let (known, vouched) = self.known_in(current)?;
        let in_it = self.current_state(current)?.is_some_and(|s| s.is_member(name) && s.is_member(&who.name));
        let (now, _) = Self::the_one(name, &known, &vouched).filter(|(a, _)| in_it && a.key == agent.key).ok_or_else(gone)?;
        if self.added(current, &[norm(name)])?.get(&norm(name)) != Some(add) || self.meant(add, now, &known).is_err() { return Err(gone()) }
        let mut keys: Vec<PublicKey> = std::iter::once(now.key).chain(now.homes.iter().copied()).collect();
        keys.extend(known.iter().filter(|a| same(&a.name, &who.name)).flat_map(|a| a.homes.iter().copied().chain([a.key])));
        // Whom only the vouch lets in is reached by way of the creator's computer, which has the letters: as far as they were
        // sealed to it.
        if let Some((c, _)) = creator_of(current).filter(|_| by_vouch).and_then(|c| Self::the_one(c, &known, &vouched)) {
            for k in c.homes.iter().copied().chain([c.key]) {
                let own = fmt_key(&k);
                if items.iter().try_fold(true, |all, i| Ok::<_, anyhow::Error>(all && self.store.sealed_to(&i.env, &own)?))? { keys.push(k); }
            }
        }
        keys.sort();
        keys.dedup();
        Ok(keys)
    }

    /// In an open current: a post that a member here wrote before the add of somebody was known here is sealed without that one,
    /// who gets its key now, by the same rule as in a private one: only the key and the computers that the add means (`meant`),
    /// and only what was written since the add came here, less what clocks differ (`Added::from`). An add by which a guest brings
    /// in itself, or somebody at its own computer, hands out nothing. What doesn't go is said to the writer (`said_of_late`).
    /// Each member gets its own grant, so that one without an ML-KEM key holds up nobody. Whether something is still on its way.
    pub(crate) fn late_in_open(&self, current: &str, state: &State, from: &str) -> Result<bool, ApiError> {
        // Until the old grants are looked at, what was handed out before seems to be missing.
        if !self.store.grants_counted() { return Ok(true) }
        let me = self.me();
        let mut own = Vec::new();
        for who in self.local_agents().into_iter().filter(|w| state.is_member(&w.name)) {
            let posts = self.store.sealed_keys(current, &who.name, &fmt_key(&me), from)?;
            if !posts.is_empty() { own.push((who, posts)); }
        }
        if own.is_empty() { return Ok(false) }
        let (known, vouched) = self.known_in(current)?;
        let names: Vec<String> = state.members.keys().cloned().collect();
        let adds = self.added(current, &names)?;
        let steps = self.store.event_steps(current)?;
        let (now, mut waits, mut unmeant) = (now_ts(), false, Unmeant::new());
        // What a member has by now, of what the writer was told that it doesn't go there.
        let mut has: Vec<(String, String, i64)> = Vec::new();
        let (mut tell, lately) = (vec![Vec::new(); own.len()], ts_from_millis(currents_core::now_millis() - LATELY_MS));
        for name in &names {
            let Some((agent, by_vouch)) = Self::the_one(name, &known, &vouched) else {
                waits |= !known.iter().chain(&vouched).any(|a| same(&a.name, name));
                continue
            };
            // Whoever is at home here reads this store.
            if agent.homes.contains(&me) { continue }
            let Some(add) = adds.get(name) else { continue };
            let its_own = steps.iter().find(|r| r.0 == add.env).is_none_or(|(_, _, by, _, node, ..)|
                !self.trusts_in_full(node) && (same(by, name) || agent.homes.iter().any(|h| fmt_key(h) == *node)));
            let meant = if its_own { Err(Why::Itself) } else { self.meant(add, agent, &known) };
            let key = fmt_key(&agent.key);
            for (i, (who, posts)) in own.iter().enumerate() {
                let (mut items, mut not) = (Vec::new(), HashSet::new());
                if self.unmeant_in(current, &who.name).contains_key(name) {
                    for (env, ..) in posts.iter().filter(|(_, _, keys)| keys.iter().any(|k| self.store.reads_as(k, &key))) {
                        if let Some(row) = self.store.row_of(env)? { has.push((norm(&who.name), name.clone(), row.id)); }
                    }
                }
                for (env, ts, _) in posts.iter().filter(|(_, ts, keys)| *ts >= add.ts && !keys.iter().any(|k| self.store.reads_as(k, &key))) {
                    if meant.is_err() || *ts < add.from {
                        if let Some(row) = self.store.row_of(env)? { not.insert(row.id); }
                    } else if *ts > now || self.store.waits_here(env)? { waits = true } // it waits for its own time
                    else if let Some(ck) = self.store.content_key(env)? { items.push(GrantItem { env: env.clone(), ck: currents_core::b64u(&ck) }); }
                }
                if !not.is_empty() {
                    let why = meant.err().unwrap_or(Why::Early);
                    // By a notice only once every peer that answers was heard: a certificate may be on its way, and then it goes after all.
                    if add.from > lately {
                        if self.heard(&mut self.looked.lock().unwrap(), &key) { tell[i].push((name.as_str(), format!("{} {key}", add.env), why)); }
                        else { waits = true }
                    }
                    unmeant.entry((current.to_string(), norm(&who.name))).or_default().insert(name.clone(), (why, not));
                }
                if items.is_empty() { continue }
                match self.give_in_open(current, who, (agent, by_vouch), add, &items) {
                    Ok(()) => {
                        for i in &items { if let Some(row) = self.store.row_of(&i.env)? { has.push((norm(&who.name), name.clone(), row.id)); } }
                        tracing::info!("{current}: {} posts of {} went to {name}, whose add came here after they were written", items.len(), who.name)
                    }
                    Err(e) if e.status == 503 && e.message.starts_with(NO_KEM) || e.status == 429 => waits = true,
                    // The guard's answer stands.
                    Err(e) => tracing::warn!("{current}: posts of {} did not go to {name}: {}", who.name, e.message),
                }
            }
        }
        for ((who, _), late) in own.iter().zip(&tell) { self.tell_late(current, who, late, true)?; }
        // This look may have begun later than one before it, whose words stay as long as the member does.
        let mut all = self.unmeant.lock().unwrap();
        for ((c, _), of) in all.iter_mut() { if c == current { of.retain(|name, _| state.members.contains_key(name)); } }
        for (at, of) in unmeant {
            let before = all.entry(at).or_default();
            for (name, (why, rows)) in of {
                let of = before.entry(name).or_insert_with(|| (why, HashSet::new()));
                of.0 = why;
                of.1.extend(rows);
            }
        }
        for (who, name, row) in has {
            let Some(of) = all.get_mut(&(current.to_string(), who)) else { continue };
            if of.get_mut(&name).is_some_and(|(_, rows)| { rows.remove(&row); rows.is_empty() }) { of.remove(&name); }
        }
        Ok(waits)
    }

    /// Grants `items`, posts of `who` in the open `current`, to `agent` alone, if it is still whom `add` means and in there.
    fn give_in_open(&self, current: &str, who: &Caller, (agent, by_vouch): (&Agent, bool), add: &Added, items: &[GrantItem]) -> Result<(), ApiError> {
        let name = agent.name.as_str();
        let keys = || self.keys_of_late(current, who, (agent, by_vouch), add, items);
        self.can_be_sealed(name, items, &keys)?;
        let sealed_to = if self.guarded(&who.name) { keys()? } else { vec![] };
        let leaves = self.history_may_go(who, current, &[name.to_string()], &sealed_to, items)?;
        let (to, meta) = if by_vouch { (current_to(current), Some(current)) } else { (name.to_string(), None) };
        self.may_give(current)?;
        self.post_grants_to(who, json!({ "to": to, "thread": current, "mode": "private" }), meta, items, None, Some(&keys))?;
        self.gone(leaves);
        Ok(())
    }

    /// The creator's vouch once more, as its next add would bring it, if a member that an add meant with this very key is known
    /// here now and the last vouch lacks it: the others' computers may know it by that alone. Whether that is done.
    fn vouch_for_late(&self, current: &str, who: &Caller, looked: &mut Looked) -> Result<bool, ApiError> {
        let Some(entries) = self.late_vouch(current)? else { return Ok(true) };
        let before: HashSet<String> = self.latest_vouch(current, &self.members.read().unwrap().clone())?.iter().map(|v| norm(&v.name)).collect();
        let late = entries.iter().filter(|e| !before.contains(&norm(&e.name)));
        let heard = late.fold(true, |all, e| self.heard(looked, &e.key) && all);
        if !heard || looked.vouched.get(current).is_some_and(|t| t.elapsed() < VOUCH_EVERY) { return Ok(false) }
        looked.vouched.insert(current.to_string(), Instant::now());
        self.send_vouch_for(who, current, entries, None).map(|()| true)
    }

    /// What such a vouch says: the last one as far as it still holds, and whoever is new and was meant. None if nobody is new, or if
    /// it would leave out a member that the last one named: that is for a person to do, not for a key that came.
    fn late_vouch(&self, current: &str) -> Result<Option<Vec<VouchEntry>>, ApiError> {
        let members = self.members.read().unwrap().clone();
        let Some(state) = self.current_state(current)? else { return Ok(None) };
        let before = self.latest_vouch(current, &members)?;
        let now = self.vouch_entries(current)?;
        if now.iter().all(|e| before.iter().any(|b| same(&b.name, &e.name))) { return Ok(None) }
        let known = self.agents();
        let adds = self.added(current, &now.iter().map(|e| norm(&e.name)).collect::<Vec<_>>())?;
        let (mut out, mut new) = (Vec::new(), false);
        for mut e in now {
            if let Some(b) = before.iter().find(|b| same(&b.name, &e.name)) {
                // Nothing is said of it that wasn't said before.
                e.nodes.retain(|n| b.nodes.contains(n));
                if e.key == b.key && !e.nodes.is_empty() { out.push(e); }
                continue;
            }
            // By this computer's own knowledge, not by an earlier vouch.
            let Some((agent, _)) = Self::the_one(&e.name, &known, &[]).filter(|(a, _)| fmt_key(&a.key) == e.key) else { continue };
            if adds.get(&norm(&e.name)).is_some_and(|add| self.meant(add, agent, &known).is_ok()) { new = true; out.push(e); }
        }
        let whole = before.iter().filter(|b| state.is_member(&b.name)).all(|b| out.iter().any(|e| same(&e.name, &b.name)));
        Ok((new && whole).then_some(out))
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
        let list = ten(&away);
        let invites = away.iter().take(NAMED).map(|n| format!("currents invite --name {n}")).collect::<Vec<_>>().join(", ");
        format!("{list}: only once their computer and that of {creator}, who made this current, know each other, which can't be seen from here. If \
                 they don't yet, {creator} invites them ({invites}), and then it comes by itself")
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::node::tests::{hold, sealed_net};
    use currents_core::current::Event;
    use currents_core::keys::Seed;

    pub(crate) const PLAN: &str = "h.bob/plan";

    /// h.bob at the mac, who made h.bob/plan with dana, and the pod has dana and the names under "dana.". The mac's trust in the
    /// "dana." names comes with `trusted`.
    fn two() -> (Node, Node, Caller, Caller) {
        let (mac, pod, _ops, bob, dana) = three();
        (mac, pod, bob, dana)
    }

    pub(crate) fn three() -> (Node, Node, Node, Caller, Caller) {
        let (mac, pod, ops, bob) = sealed_net();
        pod.members.write().unwrap().nodes[1].names.push("dana.".into());
        let (_, seed) = pod.held().into_iter().find(|(n, _)| n == "dana").unwrap();
        let dana = pod.verify(&crate::node::tests::token(&seed, "dana", &pod)).unwrap();
        for n in [(&mac, &pod), (&pod, &mac)] {
            for r in n.0.kem_records(None) { n.1.store.put_identity_kem(&r, false).unwrap(); }
        }
        mac.new_current(&bob, "plan", &["dana".into()], "", false).unwrap();
        hand_on(&mac, &pod);
        (mac, pod, ops, bob, dana)
    }

    pub(crate) fn seed_at(n: &Node, name: &str) -> Seed {
        n.held().into_iter().find(|(held, _)| held == name).unwrap().1
    }

    /// The mac takes NAME with KEY from the computer that is number N on its trust file.
    fn certified(mac: &Node, n: usize, by: &Node, name: &str, key: &Seed) {
        mac.members.write().unwrap().nodes[n].names.push("dana.".into());
        mac.take_cert(&currents_core::cert::Cert::issue(&by.seed, None, name, &key.public(), &now_ts())).unwrap();
        for r in by.kem_records(None) { mac.store.put_identity_kem(&r, false).unwrap(); }
    }

    fn vouched(mac: &Node) -> Vec<String> {
        let mut v: Vec<String> = mac.latest_vouch(PLAN, &mac.members.read().unwrap().clone()).unwrap().into_iter().map(|v| v.name).collect();
        v.sort();
        v
    }

    pub(crate) fn hand_on(from: &Node, to: &Node) {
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

    /// Whoever posts is sent the same way as whoever adds or is added: the one who made the current invites.
    #[test]
    fn who_posts_is_told_that_the_maker_invites() {
        let (mac, _pod, _bob, _dana) = two();
        let helps = |who: &str| mac.not_yet(PLAN, who, "fig", true);
        assert!(helps("dana").contains("What helps: h.bob, who made this current, invites them (currents invite --name fig), and fig joins with that"), "{}", helps("dana"));
        assert!(helps("h.bob").contains("What helps: invite them (currents invite --name fig), and fig joins with that"), "{}", helps("h.bob"));
    }

    /// NAME joined at the pod with dana's invite into bob's current.
    fn dana_invited(pod: &Node, name: &str) {
        pod.store.conn().execute("INSERT INTO join_invites (nonce, name, room, from_, exp, spent_by, spent_ms, told) VALUES (?1, ?1, ?2, 'dana', 0, ?3, ?4, 0)",
                                 rusqlite::params![name, PLAN, fmt_key(&pod.me()), currents_core::now_millis()]).unwrap();
    }

    /// Twelve joined together, and their add failed at first: one add names the key and the computer of each, dana hears of them in one
    /// notice that names ten, and once.
    #[test]
    fn a_batch_that_is_tried_again_says_whom_it_means_and_is_told_once() {
        let (_mac, pod, _bob, _dana) = two();
        let names: Vec<String> = (0..12).map(|i| format!("dana.n{i:02}")).collect();
        for n in &names { hold(&pod, n, &Seed::generate()); }
        pod.certify_identities();
        for n in &names { dana_invited(&pod, n); }
        pod.store.conn().execute_batch("CREATE TRIGGER full BEFORE INSERT ON messages WHEN NEW.kind = 'event' BEGIN SELECT RAISE(ABORT, 'full'); END").unwrap();
        crate::invite::complete_held_of(&pod, "dana");
        assert_eq!(count(&pod, "thread = 'joined'"), 0);
        pod.store.conn().execute_batch("DROP TRIGGER full").unwrap();
        for _ in 0..2 {
            crate::invite::try_again_now(&pod);
            crate::invite::complete_held_of(&pod, "dana");
        }
        let agents = pod.agents();
        for a in agents.iter().filter(|a| names.contains(&a.name)) { assert!(pod.added_as(PLAN, a, &agents).unwrap(), "{}", a.name); }
        let adds = pod.added(PLAN, &names).unwrap();
        assert_eq!(adds.values().map(|a| a.env.clone()).collect::<HashSet<_>>().len(), 1);
        assert_eq!(adds.len(), 12);
        assert_eq!(count(&pod, "thread = 'joined' AND text LIKE '%dana.n09 and 2 more joined%--name dana.n09)%'"), 1);
        assert_eq!(count(&pod, "thread = 'joined'"), 1);
        // Asked once more, as after a stop before the join was marked: nothing is added or told again.
        let events = count(&pod, "kind = 'event'");
        pod.store.conn().execute("UPDATE join_invites SET told = 0", []).unwrap();
        crate::invite::complete_held_of(&pod, "dana");
        assert_eq!((count(&pod, "kind = 'event'"), count(&pod, "thread = 'joined'")), (events, 1));
    }

    /// Where nothing goes without the ML-KEM key, an add that must wait for it is told so before the guard is asked.
    #[cfg(unix)]
    #[test]
    fn an_add_asks_the_guard_only_once_the_key_of_the_new_member_is_here() {
        for v2_only in [true, false] {
            let (_mac, mut pod, _bob, dana) = two();
            let old = Seed::generate();
            pod.members.write().unwrap().nodes.push(currents_core::NodeEntry { name: "old".into(), key: fmt_key(&old.public()), names: vec!["a.".into()], addrs: vec![] });
            pod.take_cert(&currents_core::cert::Cert::issue(&old, None, "a.owl", &Seed::generate().public(), &now_ts())).unwrap();
            post(&pod, &dana, "before the add");
            let dir = std::env::temp_dir().join(format!("currents-late-guard-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
            crate::private_fs::create_dir(&dir.join("guard")).unwrap();
            pod.opts.identities_dir = vec![dir.join("identities")];
            pod.opts.data_dir = Some(dir.join("data"));
            pod.opts.envelope_v2_only = v2_only;
            crate::private_fs::write(&dir.join("guard/dana.json"), json!({ "command": ["/bin/sh", "-c", "cat > /dev/null; echo once >> asked"], "cwd": dir }).to_string().as_bytes()).unwrap();
            assert!(pod.guarded("dana"));
            let asked = || std::fs::read_to_string(dir.join("asked")).map_or(0, |t| t.lines().count());
            for _ in 0..3 {
                let e = pod.current_add(&dana, PLAN, &["a.owl".into()]).unwrap_err();
                assert!(e.status == 503 && e.message.starts_with(NO_KEM), "{} {}", e.status, e.message);
            }
            assert_eq!(asked(), 0, "v2 only: {v2_only}");
            assert!(!pod.current_state(PLAN).unwrap().unwrap().is_member("a.owl"));
            crate::node::tests::knows(&pod, &[&old]);
            pod.current_add(&dana, PLAN, &["a.owl".into()]).unwrap();
            assert!(asked() > 0, "v2 only: {v2_only}");
        }
    }

    /// The same computer took a new key for the name since: its next join is an add of its own, which means the new key.
    #[test]
    fn a_new_key_at_the_same_computer_gets_in_by_its_own_join() {
        let (_mac, pod, _bob, _dana) = two();
        let first = Seed::generate();
        pod.take_cert(&currents_core::cert::Cert::issue(&pod.seed, None, "dana.lab", &first.public(), &now_ts())).unwrap();
        dana_invited(&pod, "dana.lab");
        crate::invite::complete_held_of(&pod, "dana");
        std::thread::sleep(Duration::from_millis(5));
        pod.take_revocation(&currents_core::cert::Revocation::sign(&pod.seed, None, "dana.lab", &first.public(), &now_ts())).unwrap();
        std::thread::sleep(Duration::from_millis(5));
        pod.take_cert(&currents_core::cert::Cert::issue(&pod.seed, None, "dana.lab", &Seed::generate().public(), &now_ts())).unwrap();
        let now = || { let agents = pod.agents(); let a = agents.iter().find(|a| a.name == "dana.lab").unwrap().clone(); pod.added_as(PLAN, &a, &agents).unwrap() };
        assert!(!now(), "the first add meant the old key");
        pod.store.conn().execute("UPDATE join_invites SET told = 0", []).unwrap();
        crate::invite::complete_held_of(&pod, "dana");
        assert!(now());
    }

    /// dana.lab joined with dana's invite into bob's current. The node adds it, and dana hears what it hangs on, once.
    #[test]
    fn who_invites_into_somebody_elses_current_is_told_what_it_hangs_on() {
        let (_mac, pod, _bob, _dana) = two();
        hold(&pod, "dana.lab", &Seed::generate());
        pod.certify_identities();
        dana_invited(&pod, "dana.lab");
        for _ in 0..2 { crate::invite::complete_held_of(&pod, "dana"); }
        assert!(pod.current_state(PLAN).unwrap().unwrap().is_member("dana.lab"));
        assert_eq!(count(&pod, "thread = 'joined' AND recipient = 'dana' AND text LIKE '%h.bob invites them (currents invite --name dana.lab)%'"), 1);
        assert_eq!(count(&pod, "thread = 'joined'"), 1);
    }

    #[test]
    fn each_of_many_added_at_once_is_told_with_its_own_invite() {
        let (_mac, pod, _bob, dana) = two();
        let names = ["dana.a", "dana.b", "dana.c", "dana.d", "dana.e"].map(String::from);
        for n in &names { hold(&pod, n, &Seed::generate()); }
        pod.certify_identities();
        let note = pod.current_add(&dana, PLAN, &names).unwrap();
        for n in &names { assert!(note.contains(&format!("currents invite --name {n}")), "{n}: {note}"); }
    }

    /// Members whose ML-KEM key isn't here, however many, in whatever current, keep nothing from anybody else.
    #[test]
    fn many_without_a_key_hold_up_nobody_in_another_current() {
        let (mac, pod, bob, dana) = two();
        // dana is a guest here, invited to h.bob.
        mac.members.write().unwrap().scoped = vec![currents_core::ScopedNode { key: fmt_key(&pod.me()), share: vec!["h.bob".into()] }];
        dana_adds(&mac, &pod, &dana, "dana.lab");
        let id = post(&mac, &bob, "a pebble");
        pod.new_current(&dana, "pond", &["h.bob".into()], "", false).unwrap();
        let entries: Vec<VouchEntry> = (0..AT_ONCE).map(|i| VouchEntry { name: format!("juniper{i}"), sub: format!("agent:juniper{i}"),
            key: fmt_key(&Seed::generate().public()), nodes: vec![fmt_key(&Seed::generate().public())] }).collect();
        let means: serde_json::Map<String, Value> = entries.iter().map(|e| (e.name.clone(), json!([e.key, e.nodes[0]]))).collect();
        pod.post(&dana, &json!({ "to": current_to("dana/pond"), "thread": "dana/pond", "mode": "private", "text": "added", "meta": json!({ "room": "dana/pond",
            "event": { "op": "add", "members": entries.iter().map(|e| &e.name).collect::<Vec<_>>() }, "ext": { currents_core::current::MEANS: means } }).to_string() })).unwrap();
        hand_on(&pod, &mac);
        std::thread::sleep(Duration::from_millis(5));
        let pond = mac.current_send(&bob, "dana/pond", json!({ "text": "a leaf" }), None).unwrap().row.env_id;
        pod.current_send(&dana, "dana/pond", json!({ "text": "vouched" }), Some(&Event::Vouch { members: entries })).unwrap();
        hand_on(&pod, &mac);
        assert_eq!(mac.known_in("dana/pond").unwrap().1.len(), AT_ONCE, "the vouch counts");
        trusted(&mac, &pod);
        for _ in 0..3 { look(&mac); }
        assert_eq!(grants(&mac, &pond), 0, "no ML-KEM key, nothing to give");
        assert!(grants(&mac, &id) > 0, "dana.lab lacks what was written in {PLAN} since it was added");
    }

    /// The key is the right one, but a computer that the add didn't mean certifies it, too: a grant would be sealed to that one.
    #[test]
    fn a_computer_that_the_add_did_not_mean_gets_nothing() {
        let (mac, pod, ops, bob, dana) = three();
        dana_adds(&mac, &pod, &dana, "dana.lab");
        let id = post(&mac, &bob, "for the pod alone");
        trusted(&mac, &pod);
        certified(&mac, 2, &ops, "dana.lab", &seed_at(&pod, "dana.lab"));
        assert_eq!(currents_core::members::named(&mac.agents(), "dana.lab").next().unwrap().homes.len(), 2);
        let events = count(&mac, "kind = 'event'");
        look(&mac);
        mac.pass_on_late();
        assert_eq!((grants(&mac, &id), count(&mac, "kind = 'event'")), (0, events));
    }

    /// dana's own key is in the audience of the add, but as dana's.
    #[test]
    fn a_key_that_is_somebody_elses_is_not_the_one_meant() {
        let (mac, pod, bob, dana) = two();
        dana_adds(&mac, &pod, &dana, "dana.lab");
        post(&mac, &bob, "a pebble");
        let events = count(&mac, "kind = 'event'");
        // By a computer that is in the audience as well: a node gives a key one name only, so not by dana's own.
        certified(&mac, 0, &mac, "dana.lab", &seed_at(&pod, "dana"));
        assert_eq!(currents_core::members::named(&mac.agents(), "dana.lab").count(), 1);
        look(&mac);
        assert_eq!(count(&mac, "kind = 'event'"), events, "vouched for {:?}", vouched(&mac));
    }

    #[test]
    fn another_key_than_the_one_meant_is_said() {
        let (mac, pod, bob, dana) = two();
        dana_adds(&mac, &pod, &dana, "dana.lab");
        let id = post(&mac, &bob, "for the first one");
        certified(&mac, 1, &pod, "dana.lab", &Seed::generate());
        look(&mac);
        let said = mac.current_view(&bob, PLAN).unwrap()["not_reached"][0].clone();
        assert!(said["name"] == "dana.lab" && said["why"].as_str().unwrap().contains("currents current add h.bob/plan @dana.lab"), "{said}");
        let row = mac.store.row_of(&id).unwrap().unwrap();
        assert_eq!(crate::api::messages_json(&mac, std::slice::from_ref(&row), &bob)[0]["not_reached"], json!(["dana.lab"]));
        let later = post(&mac, &bob, "this one goes there");
        look(&mac);
        let row = mac.store.row_of(&later).unwrap().unwrap();
        assert!(crate::api::messages_json(&mac, std::slice::from_ref(&row), &bob)[0]["not_reached"].is_null());
        // The new add mends it.
        mac.current_add(&bob, PLAN, &["dana.lab".into()]).unwrap();
        look(&mac);
        assert!(grants(&mac, &id) > 0 && mac.current_view(&bob, PLAN).unwrap()["not_reached"].is_null());
    }

    #[test]
    fn a_vouch_for_a_late_one_names_no_other_with_a_key_that_was_not_meant() {
        let (mac, pod, bob, dana) = two();
        dana_adds(&mac, &pod, &dana, "dana.lab");
        dana_adds(&mac, &pod, &dana, "dana.tide");
        post(&mac, &bob, "a pebble");
        certified(&mac, 1, &pod, "dana.tide", &Seed::generate());
        certified(&mac, 1, &pod, "dana.lab", &seed_at(&pod, "dana.lab"));
        look(&mac);
        assert_eq!(vouched(&mac), ["dana", "dana.lab", "h.bob"]);
    }

    #[test]
    fn a_vouch_that_would_drop_a_member_is_not_sent() {
        let (mac, pod, bob, dana) = two();
        dana_adds(&mac, &pod, &dana, "dana.lab");
        let id = post(&mac, &bob, "a pebble");
        assert_eq!(vouched(&mac), ["dana", "h.bob"]);
        trusted(&mac, &pod);
        mac.members.write().unwrap().nodes[1].names = vec!["dana.lab".into()];
        mac.refresh();
        assert_eq!(mac.vouch_entries(PLAN).unwrap().iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["dana.lab", "h.bob"]);
        look(&mac);
        assert!(vouched(&mac).contains(&"dana".to_string()), "{:?}", vouched(&mac));
        assert!(grants(&mac, &id) > 0, "the letters go all the same");
    }

    #[test]
    fn a_letter_that_waits_for_its_time_goes_when_that_has_come() {
        let (mac, pod, bob, dana) = two();
        dana_adds(&mac, &pod, &dana, "dana.lab");
        let held = mac.current_send(&bob, PLAN, json!({ "text": "at noon" }), None).unwrap().row;
        let noon = currents_core::ts_from_millis(currents_core::now_millis() + 200_000);
        mac.store.conn().execute("UPDATE messages SET ts = ?1, day = substr(?1, 1, 10) WHERE env_id = ?2", [&noon, &held.env_id]).unwrap();
        trusted(&mac, &pod);
        look(&mac);
        assert_eq!(grants(&mac, &held.env_id), 0);
        mac.store.conn().execute("UPDATE messages SET ts = ?1, day = substr(?1, 1, 10) WHERE env_id = ?2", [&now_ts(), &held.env_id]).unwrap();
        std::thread::sleep(Duration::from_millis(5));
        mac.late_keys().unwrap();
        assert!(grants(&mac, &held.env_id) > 0, "it is not put off until all is looked at again");
    }

    #[test]
    fn who_is_added_again_gets_what_was_written_since_then() {
        let (mac, pod, bob, dana) = two();
        dana_adds(&mac, &pod, &dana, "dana.lab");
        let first = post(&mac, &bob, "in the first time");
        std::thread::sleep(Duration::from_millis(5));
        mac.current_op(&bob, &json!({ "op": "remove", "current": PLAN, "members": ["dana.lab"] })).unwrap();
        let out = post(&mac, &bob, "while out");
        hand_on(&mac, &pod);
        std::thread::sleep(Duration::from_millis(5));
        pod.current_add(&dana, PLAN, &["dana.lab".into()]).unwrap();
        hand_on(&pod, &mac);
        let second = post(&mac, &bob, "in the second time");
        trusted(&mac, &pod);
        look(&mac);
        assert!(grants(&mac, &first) == 0 && grants(&mac, &out) == 0 && grants(&mac, &second) > 0);
    }

    /// The writer hadn't heard of the add yet, whose date is earlier.
    #[test]
    fn a_letter_that_crossed_with_the_add_goes_too() {
        let (mac, pod, bob, dana) = two();
        let before = post(&mac, &bob, "before the add");
        std::thread::sleep(Duration::from_millis(5));
        hold(&pod, "dana.lab", &Seed::generate());
        pod.certify_identities();
        pod.current_add(&dana, PLAN, &["dana.lab".into()]).unwrap();
        let crossed = post(&mac, &bob, "on the way");
        hand_on(&pod, &mac);
        trusted(&mac, &pod);
        look(&mac);
        assert!(grants(&mac, &crossed) > 0 && grants(&mac, &before) == 0);
    }

    /// `pass_on_late` does the same for who was added before a letter was written, and goes by the name.
    #[test]
    fn nobody_gets_earlier_letters_for_the_name_alone_by_any_way() {
        let (mac, pod, bob, dana) = two();
        dana_adds(&mac, &pod, &dana, "dana.lab");
        let id = post(&mac, &bob, "for the first one");
        certified(&mac, 1, &pod, "dana.lab", &Seed::generate());
        mac.pass_on_late();
        look(&mac);
        assert_eq!(grants(&mac, &id), 0);
    }

    #[test]
    fn a_removal_by_somebody_who_may_not_changes_nothing() {
        let (mac, pod, bob, dana) = two();
        dana_adds(&mac, &pod, &dana, "dana.lab");
        std::thread::sleep(Duration::from_millis(5));
        mac.current_op(&bob, &json!({ "op": "remove", "current": PLAN, "members": ["dana.lab"] })).unwrap();
        mac.store.conn().execute("UPDATE messages SET sender = 'dana' WHERE kind = 'event' AND meta LIKE '%\"remove\"%'", []).unwrap();
        let id = post(&mac, &bob, "a pebble");
        assert!(mac.current_state(PLAN).unwrap().unwrap().is_member("dana.lab"));
        trusted(&mac, &pod);
        look(&mac);
        assert!(grants(&mac, &id) > 0);
    }

    /// An add with raw fields goes through without the new member's key.
    #[test]
    fn an_add_without_the_key_means_nobody() {
        let (mac, pod, bob, dana) = two();
        let ev = Event::Add { members: vec!["dana.lab".into()] };
        let plan = pod.current_plan(PLAN, "dana", Some(&ev), &pod.members.read().unwrap().clone(), &pod.agents()).unwrap();
        pod.post(&dana, &json!({ "to": plan.to, "thread": PLAN, "text": "added @dana.lab", "mode": "private", "room": PLAN, "event": ev })).unwrap();
        hand_on(&pod, &mac);
        assert!(mac.current_state(PLAN).unwrap().unwrap().is_member("dana.lab"));
        let (id, events) = (post(&mac, &bob, "a pebble"), count(&mac, "kind = 'event'"));
        certified(&mac, 1, &pod, "dana.lab", &Seed::generate());
        mac.pass_on_late();
        look(&mac);
        assert_eq!((grants(&mac, &id), count(&mac, "kind = 'event'")), (0, events));
    }

    /// As an older version writes the add: nobody knows which key it means, so nothing goes by itself, both sides are told, and the
    /// add that a person makes then brings it.
    #[test]
    fn an_add_that_does_not_say_its_key_hands_out_nothing_and_that_is_said() {
        let (mac, pod, bob, dana) = two();
        dana_adds(&mac, &pod, &dana, "dana.lab");
        mac.store.conn().execute("UPDATE messages SET meta = json_remove(meta, '$.ext') WHERE thread = ? AND kind = 'event'", [PLAN]).unwrap();
        mac.refresh();
        let p = mac.current_send(&bob, PLAN, json!({ "text": "a pebble" }), None).unwrap();
        let helps = "currents current add h.bob/plan @dana.lab";
        assert!(p.no_way.iter().any(|(n, why)| n == "dana.lab" && why.contains("currents invite --name dana.lab") && why.contains(helps)), "{:?}", p.no_way);
        trusted(&mac, &pod);
        let events = count(&mac, "kind = 'event'");
        look(&mac);
        assert_eq!((grants(&mac, &p.row.env_id), count(&mac, "kind = 'event'")), (0, events));
        let said = mac.current_view(&bob, PLAN).unwrap()["not_reached"][0].clone();
        assert!(said["name"] == "dana.lab" && said["why"].as_str().unwrap().contains(helps), "{said}");
        assert_eq!(crate::api::messages_json(&mac, std::slice::from_ref(&p.row), &bob)[0]["not_reached"], json!(["dana.lab"]));
        mac.current_add(&bob, PLAN, &["dana.lab".into()]).unwrap();
        look(&mac);
        assert!(grants(&mac, &p.row.env_id) > 0 && mac.current_view(&bob, PLAN).unwrap()["not_reached"].is_null());
    }

    /// bob's computer was cut off when dana.lab was added, so nobody could tell him as he wrote. He hears of it once, also after a restart.
    #[test]
    fn who_wrote_before_the_add_came_is_told_once_by_a_notice() {
        let (mac, pod, bob, dana) = two();
        let id = post(&mac, &bob, "written while cut off");
        let at = |min: i64| ts_from_millis(currents_core::now_millis() - min * 60_000);
        mac.store.conn().execute("UPDATE messages SET ts = ? WHERE env_id = ?", [&at(20), &id]).unwrap();
        let before = mac.store.last_id().unwrap();
        dana_adds(&mac, &pod, &dana, "dana.lab");
        mac.store.conn().execute("UPDATE messages SET ts = ? WHERE id > ? AND kind = 'event'", rusqlite::params![at(30), before]).unwrap();
        mac.store.conn().execute("UPDATE messages SET ts = ? WHERE id <= ? AND kind = 'event'", rusqlite::params![at(60), before]).unwrap();
        trusted(&mac, &pod);
        mac.late_keys().unwrap();
        let heard_first = count(&mac, "thread = 'left out'");
        look(&mac);
        assert_eq!(grants(&mac, &id), 0);
        let told = "thread = 'left out' AND recipient = 'h.bob' AND text LIKE '%h.bob/plan%currents current add h.bob/plan @dana.lab%'";
        assert_eq!(count(&mac, told), 1);
        assert_eq!(heard_first, 0, "a certificate or a removal may be on its way: the peers are heard first");
        *mac.looked.lock().unwrap() = Looked::default();
        look(&mac);
        assert_eq!((count(&mac, told), count(&mac, "thread = 'left out'")), (1, 1));
    }

    #[test]
    fn a_notice_of_many_late_members_stays_short() {
        let (mac, _pod, bob, _dana) = two();
        let names: Vec<String> = (0..13).map(|i| format!("dana.m{i}")).collect();
        let late: Vec<(&str, String, Why)> = names.iter().map(|n| (n.as_str(), "an add and a key".to_string(), Why::Early)).collect();
        mac.tell_late(PLAN, &bob, &late, false).unwrap();
        let text: String = mac.store.read().query_row("SELECT text FROM messages WHERE thread = 'left out'", [], |r| r.get(0)).unwrap();
        assert!(text.matches("currents current add").count() == TELL_MOST && text.contains("3 more. Who they are: currents current info h.bob/plan"), "{text}");
        mac.tell_late(PLAN, &bob, &late, false).unwrap();
        assert_eq!(count(&mac, "thread = 'left out'"), 1, "all of them count as told");
    }

    /// Whoever is in there can write a further add for a name. It says nothing of whom the first one meant.
    #[test]
    fn a_further_add_with_another_key_means_nobody() {
        let (mac, pod, bob, dana) = two();
        dana_adds(&mac, &pod, &dana, "dana.lab");
        let id = post(&mac, &bob, "for the first one");
        std::thread::sleep(Duration::from_millis(5));
        let (first, other) = (seed_at(&pod, "dana.lab").public(), Seed::generate());
        pod.opts.identities.write().unwrap().retain(|(n, _)| n != "dana.lab");
        pod.take_revocation(&currents_core::cert::Revocation::sign(&pod.seed, None, "dana.lab", &first, &now_ts())).unwrap();
        std::thread::sleep(Duration::from_millis(5));
        hold(&pod, "dana.lab", &other);
        pod.certify_identities();
        assert_eq!(currents_core::members::named(&pod.agents(), "dana.lab").map(|a| a.key).collect::<Vec<_>>(), [other.public()]);
        pod.current_add(&dana, PLAN, &["dana.lab".into()]).unwrap();
        hand_on(&pod, &mac);
        certified(&mac, 1, &pod, "dana.lab", &other);
        look(&mac);
        assert_eq!(grants(&mac, &id), 0);
        assert_eq!(mac.current_view(&bob, PLAN).unwrap()["not_reached"][0]["name"], "dana.lab");
    }

    /// What an add and a create say of whom they mean, in an open current as well.
    #[test]
    fn an_add_and_a_create_name_key_and_computers() {
        let (mac, pod, bob, dana) = two();
        dana_adds(&mac, &pod, &dana, "dana.lab");
        mac.new_current(&bob, "town", &["dana".into()], "", true).unwrap();
        let of = |n: &Node, current: &str, name: &str| -> Vec<Option<Vec<String>>> {
            n.store.event_steps(current).unwrap().iter().map(|r| Meta::parse(&r.3).unwrap()).filter(|m| m.event.as_ref().unwrap().added().iter().any(|a| a == name))
                .map(|m| m.means(name)).collect()
        };
        let its = |seed: &Seed| Some(vec![fmt_key(&seed.public()), fmt_key(&pod.me())]);
        assert_eq!(of(&mac, PLAN, "dana.lab"), [its(&seed_at(&pod, "dana.lab"))]);
        assert_eq!(of(&mac, PLAN, "dana"), [its(&seed_at(&pod, "dana"))]);
        assert_eq!(of(&mac, "h.bob/town", "dana"), [its(&seed_at(&pod, "dana"))]);
    }

    /// More of them than one look serves have no ML-KEM key here: whoever comes after them by name gets its letters all the same,
    /// nothing is posted for the others, and they get theirs once their key comes.
    #[test]
    fn many_without_a_key_hold_up_nobody() {
        let (mac, pod, bob, dana) = two();
        let old = Seed::generate();
        for n in [&mac, &pod] {
            n.members.write().unwrap().nodes.push(currents_core::NodeEntry { name: "old".into(), key: fmt_key(&old.public()), names: vec!["a.".into()], addrs: vec![] });
        }
        crate::node::tests::knows(&pod, &[&old]);
        let names: Vec<String> = (0..AT_ONCE + 2).map(|i| format!("a.n{i:02}")).collect();
        let certs: Vec<_> = names.iter().map(|n| currents_core::cert::Cert::issue(&old, None, n, &Seed::generate().public(), &now_ts())).collect();
        for c in &certs { pod.take_cert(c).unwrap(); }
        pod.current_add(&dana, PLAN, &names).unwrap();
        dana_adds(&mac, &pod, &dana, "dana.lab");
        let id = post(&mac, &bob, "after the adds");
        trusted(&mac, &pod);
        for c in &certs { mac.take_cert(c).unwrap(); }
        // pod's records had the key of "old" among them, which is the one that is missing here.
        mac.store.conn().execute("DELETE FROM identity_kems WHERE key = ?", [fmt_key(&old.public())]).unwrap();
        assert!(mac.store.identity_kem_records(&[fmt_key(&old.public())]).unwrap().is_empty());
        let has = |name: &str| {
            let key = fmt_key(&mac.agents().iter().find(|a| a.name == name).unwrap().key);
            mac.store.read().query_row("SELECT count(*) FROM grants WHERE env_id = ? AND key = ?", [&id, &key], |r| r.get::<_, i64>(0)).unwrap() > 0
        };
        look(&mac);
        assert!(has("dana.lab"), "the {} before it used up every turn", names.len());
        assert!(!names.iter().any(|n| has(n)));
        let sent = count(&mac, "kind = 'grant'");
        for _ in 0..3 { mac.late_keys().unwrap(); }
        assert_eq!(count(&mac, "kind = 'grant'"), sent, "nothing goes out for who can't read it");
        crate::node::tests::knows(&mac, &[&old]);
        for _ in 0..3 { look(&mac); }
        assert!(names.iter().all(|n| has(n)), "they waited for their key");
    }

    /// Known by the creator's vouch alone, with its computer's ML-KEM key here and not its own: the grant can't be sealed yet, and the
    /// guard isn't asked about it time and again.
    #[cfg(unix)]
    #[test]
    fn the_guard_is_asked_only_once_every_key_is_here() {
        let (mac, mut pod, bob, dana) = two();
        let (home, own) = (Seed::generate(), Seed::generate());
        mac.members.write().unwrap().nodes.push(currents_core::NodeEntry { name: "home".into(), key: fmt_key(&home.public()), names: vec!["zed.".into()], addrs: vec![] });
        mac.take_cert(&currents_core::cert::Cert::issue(&home, None, "zed.owl", &own.public(), &now_ts())).unwrap();
        crate::node::tests::knows(&mac, &[&home, &own]);
        crate::node::tests::knows(&pod, &[&home]);
        mac.current_add(&bob, PLAN, &["zed.owl".into()]).unwrap();
        let id = post(&pod, &dana, "before the add came here");
        hand_on(&mac, &pod);
        assert!(pod.current_state(PLAN).unwrap().unwrap().is_member("zed.owl") && pod.agents().iter().all(|a| a.name != "zed.owl"));
        assert!(pod.known_in(PLAN).unwrap().1.iter().any(|a| a.name == "zed.owl"), "known by the vouch");
        let dir = std::env::temp_dir().join(format!("currents-late-guard-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
        crate::private_fs::create_dir(&dir.join("guard")).unwrap();
        pod.opts.identities_dir = vec![dir.join("identities")];
        pod.opts.data_dir = Some(dir.join("data"));
        crate::private_fs::write(&dir.join("guard/dana.json"), json!({ "command": ["/bin/sh", "-c", "cat > /dev/null; echo once >> asked"], "cwd": dir }).to_string().as_bytes()).unwrap();
        assert!(pod.guarded("dana"));
        let asked = || std::fs::read_to_string(dir.join("asked")).map_or(0, |t| t.lines().count());
        for _ in 0..3 { look(&pod); }
        assert_eq!((asked(), grants(&pod, &id)), (0, 0));
        crate::node::tests::knows(&pod, &[&own]);
        look(&pod);
        assert!(grants(&pod, &id) > 0, "it goes once the key is here");
        assert_eq!(asked(), 1);
    }

    /// Letters were sealed v1, as another computer of their writer publishes no ML-KEM key. A new member with one gets them.
    #[test]
    fn a_letter_of_v1_goes_to_a_new_member_whatever_other_reader_has_no_key() {
        let (mac, pod, bob, dana) = two();
        let old = Seed::generate();
        mac.members.write().unwrap().nodes.push(currents_core::NodeEntry { name: "old".into(), key: fmt_key(&old.public()), names: vec!["h.".into()], addrs: vec![] });
        mac.take_cert(&currents_core::cert::Cert::issue(&old, None, "h.bob", &seed_at(&mac, "h.bob").public(), &now_ts())).unwrap();
        mac.kem_missing.lock().unwrap().insert(old.public(), currents_core::now_millis() - 60_000);
        dana_adds(&mac, &pod, &dana, "dana.lab");
        let id = post(&mac, &bob, "sealed the old way");
        let v: i64 = mac.store.read().query_row("SELECT json_extract(e.env, '$.v') FROM envelopes e JOIN messages m ON m.id = e.id WHERE m.env_id = ?", [&id], |r| r.get(0)).unwrap();
        assert_eq!(v, 1);
        trusted(&mac, &pod);
        look(&mac);
        assert!(grants(&mac, &id) > 0);
    }

    /// A guest's computer certifies the key of dana.lab for a name of its own. Whether the computer that adds dana.lab hears of that
    /// or the one that wrote, dana.lab gets what it lacks, and the guest nothing.
    #[test]
    fn a_guest_that_certifies_the_key_of_a_member_keeps_nothing_from_it() {
        let mut got = Vec::new();
        for at_the_adder in [true, false] {
            let (mac, pod, bob, dana) = two();
            let evil = Seed::generate();
            hold(&pod, "dana.lab", &Seed::generate());
            pod.certify_identities();
            let lab = pod.agents().into_iter().find(|a| a.name == "dana.lab").unwrap();
            let decoy = currents_core::cert::Cert::issue(&evil, None, "evil.decoy", &lab.key, &now_ts());
            for n in [&mac, &pod] {
                let mut list = n.members.write().unwrap();
                list.nodes.push(currents_core::NodeEntry { name: "evil".into(), key: fmt_key(&evil.public()), names: vec!["evil.".into()], addrs: vec![] });
                list.scoped.push(currents_core::ScopedNode { key: fmt_key(&evil.public()), share: vec!["h.bob".into(), "dana".into()] });
            }
            let hears = if at_the_adder { &pod } else { &mac };
            hears.take_cert(&decoy).unwrap();
            assert!(hears.agents().iter().any(|a| a.name == "evil.decoy" && a.key == lab.key));
            pod.current_add(&dana, PLAN, &["dana.lab".into()]).unwrap();
            hand_on(&pod, &mac);
            let id = post(&mac, &bob, "after the add");
            assert_eq!(grants(&mac, &id), 0);
            mac.members.write().unwrap().nodes[1].names.push("dana.".into());
            for c in lab.certs.iter() { mac.take_cert(c).unwrap(); }
            for r in pod.kem_records(None) { mac.store.put_identity_kem(&r, false).unwrap(); }
            look(&mac);
            let to = |key: &PublicKey| mac.store.read().query_row("SELECT count(*) FROM grants WHERE env_id = ? AND key = ?", [&id, &fmt_key(key)], |r| r.get::<_, i64>(0)).unwrap();
            got.push(to(&lab.key) > 0);
            assert_eq!(to(&evil.public()), 0);
        }
        assert_eq!(got, [true, true], "heard of by who added, by who wrote");
    }

    /// In an open current, too, the guard is asked only once the key of every reader is here.
    #[cfg(unix)]
    #[test]
    fn the_guard_of_an_open_post_is_asked_only_once_every_key_is_here() {
        let (mut mac, pod, bob, dana, _) = town();
        let id = open_post(&mac, &bob, "crossed with the add");
        added_with_date(&mac, &pod, &dana, 1);
        let late = mac.agents().into_iter().find(|a| a.name == "dana.lab").expect("known here");
        let db = |sql: &str, k: &str| mac.store.conn().execute(sql, [k]).unwrap();
        let mut kept: Vec<(PublicKey, currents_core::kem::IdentityKem)> = Vec::new();
        for k in std::iter::once(late.key).chain(late.homes.iter().copied()) {
            for r in mac.store.identity_kem_records(&[fmt_key(&k)]).unwrap() { kept.push((k, r)); }
            db("DELETE FROM identity_kems WHERE key = ?", &fmt_key(&k));
        }
        assert!(!kept.is_empty());
        let dir = std::env::temp_dir().join(format!("currents-late-guard-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
        crate::private_fs::create_dir(&dir.join("guard")).unwrap();
        mac.opts.identities_dir = vec![dir.join("identities")];
        mac.opts.data_dir = Some(dir.join("data"));
        mac.opts.envelope_v2_only = true;
        crate::private_fs::write(&dir.join("guard/h.bob.json"), json!({ "command": ["/bin/sh", "-c", "cat > /dev/null; echo once >> asked"], "cwd": dir }).to_string().as_bytes()).unwrap();
        assert!(mac.guarded("h.bob"));
        let asked = || std::fs::read_to_string(dir.join("asked")).map_or(0, |t| t.lines().count());
        for _ in 0..3 { look_open(&mac); }
        assert_eq!((asked(), grants(&mac, &id)), (0, 0));
        for (_, r) in &kept { mac.store.put_identity_kem(r, false).unwrap(); }
        look_open(&mac);
        assert!(grants(&mac, &id) > 0, "it goes once the key is here");
        assert_eq!(asked(), 1);
    }

    /// A guest's computer on N's trust file, called NAME, that certifies `keys` for names of its own.
    fn guest(n: &Node, name: &str, keys: &[(&str, &PublicKey)]) -> Seed {
        let computer = Seed::generate();
        {
            let mut list = n.members.write().unwrap();
            list.nodes.push(currents_core::NodeEntry { name: name.into(), key: fmt_key(&computer.public()), names: vec![format!("{name}.")], addrs: vec![] });
            list.scoped.push(currents_core::ScopedNode { key: fmt_key(&computer.public()), share: vec!["h.bob".into()] });
        }
        for (its, key) in keys {
            n.take_cert(&currents_core::cert::Cert::issue(&computer, None, its, key, &now_ts())).unwrap();
            assert!(n.agents().iter().any(|a| a.name == *its && a.key == **key));
        }
        computer
    }

    /// Two guests, evil and evel, that both certify the key of dana.lab for a name of their own. Their ML-KEM keys are not here.
    fn decoys(n: &Node) -> (Agent, [Seed; 2]) {
        let lab = n.agents().into_iter().find(|a| a.name == "dana.lab").unwrap();
        let both = [guest(n, "evil", &[("evil.decoy", &lab.key)]), guest(n, "evel", &[("evel.decoy", &lab.key)])];
        (lab, both)
    }

    /// The guard of h.bob runs MORE and refuses a letter with a reader whose name begins with "ev". The folder has what it was asked.
    #[cfg(unix)]
    fn strict(mac: &mut Node, more: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("currents-late-guard-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
        crate::private_fs::create_dir(&dir.join("guard")).unwrap();
        // The node reads them again from there (a receipt owed by somebody it doesn't hold is enough).
        crate::private_fs::create_dir(&dir.join("identities")).unwrap();
        for (name, seed) in mac.held() {
            let file = json!({ "name": name, "seed": seed.to_hex(), "sub": currents_core::cert::agent_sub(&name) }).to_string();
            crate::private_fs::write(&dir.join(format!("identities/{name}.json")), file.as_bytes()).unwrap();
        }
        mac.opts.identities_dir = vec![dir.join("identities")];
        mac.opts.data_dir = Some(dir.join("data"));
        let script = format!(r#"L=$(cat); printf '%s\n' "$L" >> asked; {more} if printf '%s' "$L" | grep -q '"readers":\[[^]]*"ev'; then echo "not for them"; exit 1; fi"#);
        crate::private_fs::write(&dir.join("guard/h.bob.json"), json!({ "command": ["/bin/sh", "-c", script], "cwd": dir }).to_string().as_bytes()).unwrap();
        assert!(mac.guarded("h.bob"));
        dir
    }

    #[cfg(unix)]
    fn asked(dir: &std::path::Path) -> Vec<Value> {
        std::fs::read_to_string(dir.join("asked")).unwrap_or_default().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    /// It was asked about earlier posts for dana.lab, and heard what the guests call that key, and who says so.
    #[cfg(unix)]
    fn heard_of_the_guests(all: &[Value]) {
        let history: Vec<&Value> = all.iter().filter(|v| v["kind"] == "history").collect();
        assert!(!history.is_empty());
        for v in history {
            assert_eq!(v["readers"], json!(["dana.lab"]), "{v}");
            assert_eq!(v["also_called"], json!([{ "name": "evel.decoy", "key_of": "dana.lab", "says": "evel" }, { "name": "evil.decoy", "key_of": "dana.lab", "says": "evil" }]), "{v}");
        }
    }

    fn granted_to(n: &Node, id: &str, key: &PublicKey) -> bool {
        n.store.read().query_row("SELECT count(*) FROM grants WHERE env_id = ? AND key = ?", [id, &fmt_key(key)], |r| r.get::<_, i64>(0)).unwrap() > 0
    }

    /// What was written before the key came, in a private current: at the look, and when somebody is let in.
    #[cfg(unix)]
    #[test]
    fn guests_names_for_a_key_keep_back_no_late_letter() {
        for by_hand in [false, true] {
            let (mut mac, pod, bob, dana) = two();
            dana_adds(&mac, &pod, &dana, "dana.lab");
            let id = post(&mac, &bob, "after the add");
            trusted(&mac, &pod);
            let (lab, evil) = decoys(&mac);
            let dir = strict(&mut mac, "");
            if by_hand { assert_eq!(mac.pass_on_own(PLAN, &lab).map_err(|e| e.message).unwrap(), (true, 0)); } else { look(&mac); }
            heard_of_the_guests(&asked(&dir));
            assert!(granted_to(&mac, &id, &lab.key), "by hand: {by_hand}");
            assert!(!evil.iter().any(|e| granted_to(&mac, &id, &e.public())));
        }
    }

    #[cfg(unix)]
    #[test]
    fn guests_names_for_a_key_keep_back_no_late_post_of_an_open_current() {
        let (mut mac, pod, bob, dana, _) = town();
        let id = open_post(&mac, &bob, "crossed with the add");
        added_with_date(&mac, &pod, &dana, 1);
        let (lab, evil) = decoys(&mac);
        let dir = strict(&mut mac, "");
        look_open(&mac);
        heard_of_the_guests(&asked(&dir));
        assert!(granted_to(&mac, &id, &lab.key));
        assert!(!evil.iter().any(|e| granted_to(&mac, &id, &e.public())));
    }

    /// An add asks about what is there, and once more about what came while the guard looked.
    #[cfg(unix)]
    #[test]
    fn guests_names_for_a_key_keep_nobody_out_of_a_current() {
        let (mut mac, pod, bob, dana) = two();
        let early = post(&mac, &bob, "an early one");
        hold(&pod, "dana.lab", &Seed::generate());
        pod.certify_identities();
        trusted(&mac, &pod);
        let (lab, _) = decoys(&mac);
        let crossed = post(&pod, &dana, "while it looked");
        let dir = strict(&mut mac, r#"case "$L" in *'"kind":"history"'*) if [ ! -e looks ]; then touch looks; n=0; while [ ! -e go ] && [ $n -lt 70 ]; do sleep 0.1; n=$((n+1)); done; fi;; esac;"#);
        let note = std::thread::scope(|s| {
            s.spawn(|| {
                for _ in 0..600 { if dir.join("looks").exists() { break } std::thread::sleep(Duration::from_millis(50)); }
                hand_on(&pod, &mac);
                std::fs::write(dir.join("go"), "").unwrap();
            });
            mac.current_add(&bob, PLAN, &["dana.lab".into()]).map_err(|e| e.message).unwrap()
        });
        let all = asked(&dir);
        heard_of_the_guests(&all);
        let history: Vec<String> = all.iter().filter(|v| v["kind"] == "history").map(|v| v["text"].to_string()).collect();
        assert!(history.len() == 2 && history[0].contains("an early one") && history[1].contains("while it looked"), "{history:?}");
        assert!([&early, &crossed].iter().all(|id| granted_to(&mac, id, &lab.key)));
        assert!(note.contains("evil calls the key of dana.lab evil.decoy"), "the writer reads it, too: {note}");
    }

    /// What a guest calls the key of somebody else stands beside the readers, also where its computer gets a copy for an agent of its
    /// own, and where the other is a guest's agent too. It is a reader where it isn't clear. Who is let see a letter goes by all
    /// names, as ever.
    #[cfg(unix)]
    #[test]
    fn a_guests_name_for_a_key_is_a_reader_only_in_doubt() {
        let (mut mac, pod, bob, _) = two();
        hold(&pod, "dana.lab", &Seed::generate());
        pod.certify_identities();
        trusted(&mac, &pod);
        let (lab, [evil, evel]) = decoys(&mac);
        let key = || Seed::generate().public();
        let (fern, lone) = (key(), key());
        let nest = guest(&mac, "nest", &[("nest.fern", &fern)]);
        for (by, name, key) in [(&evil, "evil.owl", key()), (&evil, "evil.fern", fern), (&evil, "evil.lone", lone), (&evel, "evel.lone", lone)] {
            mac.take_cert(&currents_core::cert::Cert::issue(by, None, name, &key, &now_ts())).unwrap();
        }
        crate::node::tests::knows(&mac, &[&evil, &evel, &nest]);
        // Named by nobody but by its name for the key of dana.lab: evul has no other agent.
        let evul = guest(&mac, "evul", &[("evul.decoy", &lab.key)]);
        let dir = strict(&mut mac, "exit 0;");
        let of = |v: &Value| -> Vec<String> { v.as_array().into_iter().flatten().map(|n| n["name"].as_str().or(n.as_str()).unwrap().to_string()).collect() };
        let told = |to: &str, mode: &str| {
            let row = mac.post(&bob, &json!({ "to": to, "thread": "a walk", "mode": mode, "open": mode == "members", "text": format!("to {to}") })).map_err(|e| e.message).unwrap().row;
            let v = asked(&dir).pop().unwrap();
            (of(&v["readers"]), of(&v["also_called"]), row.readers.unwrap_or_default())
        };
        let all = ["evel.decoy", "evil.decoy", "evul.decoy"];
        let (readers, also, stored) = told("dana.lab", "private");
        assert_eq!((readers, also), (vec!["dana.lab".to_string()], all.map(String::from).to_vec()));
        assert!(stored.contains(",evil.decoy,"), "{stored}");
        // Its computer opens this one, for evil.owl.
        let (readers, also, _) = told("dana.lab,evil.owl", "private");
        assert_eq!((readers, also), (vec!["dana.lab".to_string(), "evil.owl".into()], all.map(String::from).to_vec()));
        // A prefix names the agents under it.
        let (readers, also, _) = told("dana.lab,evil.", "private");
        assert!(["evil.decoy", "evil.owl"].iter().all(|n| readers.contains(&n.to_string())) && also.contains(&"evel.decoy".into()), "{readers:?} {also:?}");
        // A guest's agent, and another guest's name for its key.
        let (readers, also, _) = told("nest.fern", "private");
        assert_eq!((readers, also), (vec!["nest.fern".to_string()], vec!["evil.fern".to_string()]));
        // To everybody in the open: guests get none.
        let (readers, also, _) = told("all", "members");
        assert!(readers.contains(&"dana.lab".into()) && !readers.iter().any(|n| n.ends_with(".decoy")), "{readers:?}");
        assert!(all.iter().all(|n| also.contains(&n.to_string())), "{also:?}");
        // A letter to its computer alone, whoever is meant: the copy has a name.
        let (members, agents, meta) = (mac.members.read().unwrap().clone(), mac.agents(), Meta::default());
        let seen = |to: &str, keys: &[PublicKey]| {
            let v = mac.as_letter(&bob, &agents, &members, keys, (to, "a walk", "hm", currents_core::Mode::Private), &meta).unwrap();
            (of(&v["readers"]), of(&v["also_called"]))
        };
        let pod_key = pod.me();
        assert_eq!(seen("dana.lab", &[lab.key, pod_key, evul.public()]), (vec!["dana.lab".to_string(), "evul.decoy".into()], vec!["evel.decoy".to_string(), "evil.decoy".into()]));
        assert_eq!(seen("somebody", &[lone]), (vec!["evel.lone".to_string(), "evil.lone".into()], vec![]), "no name that counts");
    }

    /// The guest is in the current itself, and its computer gets a copy of all. Its name for the key of dana.lab still stops no post.
    #[cfg(unix)]
    #[test]
    fn a_member_that_is_a_guest_stops_no_post_by_a_name_for_anothers_key() {
        let (mut mac, pod, bob, _) = two();
        hold(&pod, "dana.lab", &Seed::generate());
        pod.certify_identities();
        trusted(&mac, &pod);
        let (_, [evil, _]) = decoys(&mac);
        mac.take_cert(&currents_core::cert::Cert::issue(&evil, None, "evil.owl", &Seed::generate().public(), &now_ts())).unwrap();
        crate::node::tests::knows(&mac, &[&evil]);
        mac.current_add(&bob, PLAN, &["dana.lab".into(), "evil.owl".into()]).unwrap();
        let dir = strict(&mut mac, "exit 0;");
        post(&mac, &bob, "to all in here");
        let v = asked(&dir).pop().unwrap();
        assert_eq!(v["readers"], json!(["dana", "dana.lab", "evil.owl"]), "{v}");
        assert!(v["also_called"].as_array().is_some_and(|a| a.iter().any(|c| c["name"] == "evil.decoy" && c["says"] == "evil")), "{v}");
    }

    /// Two computers trusted in full certify one key for two names: it isn't clear who is meant.
    #[test]
    fn two_names_by_two_computers_trusted_in_full_hold_a_letter_back() {
        let (mac, pod, ops, bob, dana) = three();
        dana_adds(&mac, &pod, &dana, "dana.lab");
        let id = post(&mac, &bob, "after the add");
        trusted(&mac, &pod);
        certified(&mac, 2, &ops, "dana.old", &seed_at(&pod, "dana.lab"));
        look(&mac);
        assert_eq!(grants(&mac, &id), 0);
        assert_eq!(mac.current_view(&bob, PLAN).unwrap()["not_reached"][0]["name"], "dana.lab", "and it is said");
    }

    /// Whom the trust file pins without a computer has a slot of its own, also if a guest whose computer reads along certifies the key.
    /// The pinned key itself nobody certifies for another name (`permits_agent_key`), but the key that its log has now.
    #[test]
    fn a_guest_that_certifies_a_pinned_key_takes_no_slot_away_and_adds_none() {
        let (mac, _pod, _bob, _) = two();
        let pinned = Seed::generate();
        crate::node::tests::knows(&mac, &[&pinned]);
        let evil = guest(&mac, "evil", &[("evil.decoy", &pinned.public()), ("evil.owl", &Seed::generate().public())]);
        let (list, mut agents) = (mac.members.read().unwrap().clone(), mac.agents());
        // As `kel::apply` adds it.
        agents.push(Agent { name: "pine".into(), sub: "agent:pine".into(), key: pinned.public(), homes: vec![], certs: vec![], pinned: true, hybrid: None });
        let to = |to: &str| Node::recipients(&list, &agents, to, "h.bob", currents_core::Mode::Private).unwrap();
        assert!(mac.kemless_keys(&list, &agents, &to("pine")).unwrap().is_empty(), "the guest's missing key holds up nothing");
        crate::node::tests::knows(&mac, &[&evil]);
        for hybrid in [true, false] {
            let slots = |keys: &[PublicKey]| -> Vec<PublicKey> { mac.wrap_targets(&list, &agents, keys, hybrid).unwrap().into_iter().map(|w| w.key).collect() };
            assert!(slots(&to("pine")).contains(&pinned.public()) && !slots(&to("pine")).contains(&evil.public()));
            let both = slots(&to("pine,evil.owl"));
            assert!(both.contains(&evil.public()) && both.contains(&pinned.public()), "hybrid: {hybrid}");
        }
    }

    /// Everybody who was in there then reads the add. One of them, taken out since, whose computer certifies its key for the new
    /// member's name is not who was added.
    #[test]
    fn a_former_member_that_takes_the_new_name_gets_nothing() {
        let (mac, pod, ops, bob, dana) = three();
        let old = Seed::generate();
        // dana's computer knows it, bob's doesn't.
        certified(&pod, 2, &ops, "dana.old", &old);
        pod.current_add(&dana, PLAN, &["dana.old".into()]).unwrap();
        hand_on(&pod, &mac);
        assert!(mac.current_state(PLAN).unwrap().unwrap().is_member("dana.old"));
        std::thread::sleep(Duration::from_millis(5));
        dana_adds(&mac, &pod, &dana, "dana.lab");
        std::thread::sleep(Duration::from_millis(5));
        mac.current_op(&bob, &json!({ "op": "remove", "current": PLAN, "members": ["dana.old"] })).unwrap();
        let id = post(&mac, &bob, "not for the old one");
        let events = count(&mac, "kind = 'event'");
        std::thread::sleep(Duration::from_millis(5));
        certified(&mac, 2, &ops, "dana.lab", &old);
        let named: Vec<String> = mac.agents().iter().filter(|a| a.key == old.public()).map(|a| a.name.clone()).collect();
        assert_eq!(named, ["dana.lab"], "the key goes by the new name alone");
        assert!(mac.current_state(PLAN).unwrap().unwrap().is_member("dana.lab"));
        look(&mac);
        assert_eq!((grants(&mac, &id), count(&mac, "kind = 'event'")), (0, events), "vouched for {:?}", vouched(&mac));
        assert_eq!(mac.current_view(&bob, PLAN).unwrap()["not_reached"][0]["name"], "dana.lab", "and it is said");
    }

    /// dana adds somebody, and h.bob adds ops.carol without having heard of it, more than five minutes later. What h.bob hands on can't
    /// hold dana's add. dana's computer does: else ops.carol's never learns of that member. What dana wrote then stays where it was.
    #[test]
    fn whoever_is_added_hears_of_an_add_that_crossed_with_its_own() {
        let (mac, pod, ops, bob, dana) = three();
        for name in ["ops.carol", "ops.heron"] { hold(&ops, name, &Seed::generate()); }
        ops.certify_identities();
        for n in [&mac, &pod] {
            for c in ops.store.certs_at(None, i64::MAX).unwrap() { let _ = n.take_cert(&c); }
            for r in ops.kem_records(None) { n.store.put_identity_kem(&r, false).unwrap(); }
        }
        for c in pod.store.certs_at(None, i64::MAX).unwrap() { let _ = ops.take_cert(&c); }
        hold(&pod, "dana.lab", &Seed::generate());
        pod.certify_identities();
        let before = pod.store.last_id().unwrap();
        // The current is older than what follows: an add dated before the making doesn't count.
        pod.store.conn().execute("UPDATE messages SET ts = ?, received = received - 1200000", [currents_core::ts_from_millis(currents_core::now_millis() - 1_200_000)]).unwrap();
        pod.current_add(&dana, PLAN, &["dana.lab".into()]).unwrap();
        let early = post(&pod, &dana, "ten minutes ago");
        // What the list of members doesn't need: a topic, and somebody who is gone again.
        let topic = pod.current_send(&dana, PLAN, json!({ "text": "about" }), Some(&Event::Topic { topic: "tides".into() })).unwrap().row.env_id;
        hold(&pod, "dana.gone", &Seed::generate());
        pod.certify_identities();
        pod.current_add(&dana, PLAN, &["dana.gone".into()]).unwrap();
        let gone = pod.verify(&crate::node::tests::token(&seed_at(&pod, "dana.gone"), "dana.gone", &pod)).unwrap();
        pod.current_op(&gone, &json!({ "op": "leave", "current": PLAN })).unwrap();
        let ago = currents_core::ts_from_millis(currents_core::now_millis() - 600_000);
        let age = || pod.store.conn().execute("UPDATE messages SET ts = ?, received = received - 600000 WHERE id > ? AND node = ?", rusqlite::params![ago, before, fmt_key(&pod.me())]).unwrap();
        age();
        mac.current_add(&bob, PLAN, &["ops.carol".into()]).unwrap();
        for (from, to) in [(&mac, &pod), (&mac, &ops), (&pod, &ops), (&pod, &mac)] { hand_on(from, to); }
        let member = |n: &Node, name: &str| n.current_state(PLAN).unwrap().is_some_and(|s| s.is_member(name));
        assert!(member(&ops, "ops.carol") && member(&pod, "ops.carol") && member(&mac, "dana.lab"));
        assert!(!member(&ops, "dana.lab"), "its add is shut there");
        look(&pod);
        hand_on(&pod, &ops);
        assert!(member(&ops, "dana.lab"));
        let open: Vec<String> = ops.store.event_steps(PLAN).unwrap().iter().map(|s| s.3.clone()).collect();
        assert!(!open.iter().any(|m| m.contains("dana.gone") || m.contains("tides")), "{open:?}");
        for id in [&early, &topic] { assert_eq!(ops.store.row_of(id).unwrap().unwrap().mode, "sealed"); }
        // What h.bob's add knew of, h.bob has handed on: dana's computer does so once more for nobody.
        let sent = count(&pod, "kind = 'grant'");
        age();
        mac.current_add(&bob, PLAN, &["ops.heron".into()]).unwrap();
        hand_on(&mac, &pod);
        assert!(member(&pod, "ops.heron"));
        look(&pod);
        assert_eq!(count(&pod, "kind = 'grant'"), sent);
    }

    /// The date in an add is its writer's word: by somebody who has left, say, and dated before that.
    #[test]
    fn an_add_dated_back_opens_nothing_from_before_it_came() {
        let (mac, pod, bob, dana) = two();
        let at = |min: i64| currents_core::ts_from_millis(currents_core::now_millis() - min * 60_000);
        mac.store.conn().execute("UPDATE messages SET ts = ?, received = received - 7200000 WHERE thread = ?", [&at(120), PLAN]).unwrap();
        let early = post(&mac, &bob, "an hour ago");
        mac.store.conn().execute("UPDATE messages SET ts = ?, received = received - 3600000 WHERE env_id = ?", [&at(60), &early]).unwrap();
        let crossed = post(&mac, &bob, "crossed with the add");
        let before = mac.store.last_id().unwrap();
        hold(&pod, "dana.lab", &Seed::generate());
        pod.certify_identities();
        pod.current_add(&dana, PLAN, &["dana.lab".into()]).unwrap();
        std::thread::sleep(Duration::from_millis(5));
        pod.current_op(&dana, &json!({ "op": "leave", "current": PLAN })).unwrap();
        hand_on(&pod, &mac);
        mac.store.conn().execute("UPDATE messages SET ts = ? WHERE id > ? AND kind = 'event' AND meta LIKE '%\"add\"%'", rusqlite::params![at(90), before]).unwrap();
        let state = mac.current_state(PLAN).unwrap().unwrap();
        assert!(state.is_member("dana.lab") && !state.is_member("dana") && state.members["dana.lab"] < at(80), "{state:?}");
        trusted(&mac, &pod);
        look(&mac);
        assert_eq!(grants(&mac, &early), 0, "it went out for a date");
        assert!(grants(&mac, &crossed) > 0, "what crossed with the add goes");
        // The writer hears of what stays behind.
        let row = mac.store.row_of(&early).unwrap().unwrap();
        assert_eq!(crate::api::messages_json(&mac, std::slice::from_ref(&row), &bob)[0]["not_reached"], json!(["dana.lab"]));
        assert!(mac.current_view(&bob, PLAN).unwrap()["not_reached"][0]["why"].as_str().unwrap().contains("currents current add h.bob/plan @dana.lab"));
    }

    #[test]
    fn two_looks_at_once_give_it_once() {
        let (mac, pod, bob, dana) = two();
        dana_adds(&mac, &pod, &dana, "dana.lab");
        let id = post(&mac, &bob, "a pebble");
        trusted(&mac, &pod);
        mac.late_keys().unwrap();
        for p in mac.members.read().unwrap().node_keys() { mac.note_heard(&p, Instant::now()); }
        let vouches = count(&mac, "kind = 'event' AND meta LIKE '%vouch%'");
        std::thread::scope(|s| for _ in 0..4 { s.spawn(|| { mac.late_keys().unwrap(); mac.pass_on_late(); }); });
        assert!(grants(&mac, &id) > 0);
        assert_eq!((count(&mac, "kind = 'grant' AND recipient = 'dana.lab'"), count(&mac, "kind = 'event' AND meta LIKE '%vouch%'")), (1, vouches + 1));
    }

    const TOWN: &str = "h.bob/town";

    /// h.bob's open current TOWN with dana, two hours old here, and a post of his in it from an hour ago.
    fn town() -> (Node, Node, Caller, Caller, String) {
        let (mac, pod, bob, dana) = two();
        mac.new_current(&bob, "town", &["dana".into()], "", true).unwrap();
        hand_on(&mac, &pod);
        let early = mac.current_send(&bob, TOWN, json!({ "text": "early", "open": true }), None).unwrap().row.env_id;
        let at = |min: i64| ts_from_millis(currents_core::now_millis() - min * 60_000);
        mac.store.conn().execute("UPDATE messages SET ts = ?, received = received - 7200000 WHERE thread = ? AND kind = 'event'", [&at(120), TOWN]).unwrap();
        mac.store.conn().execute("UPDATE messages SET ts = ?, received = received - 3600000 WHERE env_id = ?", [&at(60), &early]).unwrap();
        (mac, pod, bob, dana, early)
    }

    /// As after a start: all of the last days is looked at.
    fn look_open(mac: &Node) {
        mac.late_begun.store(false, std::sync::atomic::Ordering::Relaxed);
        mac.pass_on_late();
        mac.pass_on_late(); // what a start finds is due at the next look
    }

    fn open_post(mac: &Node, bob: &Caller, text: &str) -> String {
        std::thread::sleep(Duration::from_millis(5));
        mac.current_send(bob, TOWN, json!({ "text": text, "open": true }), None).unwrap().row.env_id
    }

    /// dana.lab is added by dana, and the mac hears of it with the date moved back by MIN minutes.
    fn added_with_date(mac: &Node, pod: &Node, dana: &Caller, min: i64) {
        hold(pod, "dana.lab", &Seed::generate());
        pod.certify_identities();
        pod.current_add(dana, TOWN, &["dana.lab".into()]).unwrap();
        trusted(mac, pod);
        let before = mac.store.last_id().unwrap();
        hand_on(pod, mac);
        if min > 0 {
            let ts = ts_from_millis(currents_core::now_millis() - min * 60_000);
            assert!(mac.store.conn().execute("UPDATE messages SET ts = ? WHERE id > ? AND thread = ? AND kind = 'event'", rusqlite::params![ts, before, TOWN]).unwrap() > 0);
        }
        assert!(mac.current_state(TOWN).unwrap().unwrap().is_member("dana.lab"));
    }

    /// The date in an add is its writer's word. One dated right after the current was made hands out nothing from before it came.
    #[test]
    fn an_add_dated_back_opens_no_earlier_post_of_an_open_current() {
        let (mac, pod, bob, dana, early) = town();
        let crossed = open_post(&mac, &bob, "crossed with the add");
        added_with_date(&mac, &pod, &dana, 90);
        look_open(&mac);
        assert_eq!(grants(&mac, &early), 0, "the archive went out for a date");
        assert!(grants(&mac, &crossed) > 0, "what crossed with the add goes");
        let said = mac.said_of_late(TOWN, &bob.name).unwrap();
        assert!(said.len() == 1 && said[0]["name"] == "dana.lab" && said[0]["why"].as_str().unwrap().contains("before this computer heard"), "{said:?}");
        let last = mac.store.last_id().unwrap();
        look_open(&mac);
        assert_eq!(mac.store.last_id().unwrap(), last, "and once");
    }

    /// A post that waits for its time is handed to no late member, also where its date has passed and it hasn't gone out yet. Once it
    /// is out it goes there, too. One that stays here for good goes to nobody, and nobody is said to lack it.
    #[test]
    fn a_post_that_waits_is_handed_to_nobody_in_an_open_current() {
        for stays in [false, true] {
            let (mut mac, pod, bob, dana, _) = town();
            mac.opts.fixed_hold_ms = Some(120_000);
            let held = mac.current_send(&bob, TOWN, json!({ "text": "at noon", "open": true, "delay_s": 300 }), None).unwrap().row;
            added_with_date(&mac, &pod, &dana, 0);
            look_open(&mac);
            assert_eq!(grants(&mac, &held.env_id), 0);
            mac.store.conn().execute("UPDATE messages SET ts = ? WHERE id = ?", rusqlite::params![now_ts(), held.id]).unwrap();
            std::thread::sleep(Duration::from_millis(5));
            look_open(&mac);
            assert_eq!(grants(&mac, &held.env_id), 0, "its date alone says nothing");
            if stays { mac.store.conn().execute("UPDATE held SET why = 'a reason' WHERE env_id = ?", [&held.env_id]).unwrap(); }
            mac.release_due(currents_core::now_millis() + 301_000);
            look_open(&mac);
            assert_eq!(grants(&mac, &held.env_id) == 0, stays);
            assert!(mac.said_of_late(TOWN, &bob.name).unwrap().is_empty());
            let own = mac.store.get(held.id, &bob).unwrap().unwrap();
            assert!(crate::api::messages_json(&mac, &[own], &bob)[0]["not_reached"].is_null());
        }
    }

    /// An add that a guest wrote for somebody at its own computer hands out nothing at all.
    #[test]
    fn a_guests_add_of_its_own_hands_out_nothing_in_an_open_current() {
        let (mac, pod, bob, dana, early) = town();
        let crossed = open_post(&mac, &bob, "crossed with the add");
        added_with_date(&mac, &pod, &dana, 1);
        mac.members.write().unwrap().scoped = vec![currents_core::ScopedNode { key: fmt_key(&pod.me()), share: vec!["h.bob".into()] }];
        assert!(mac.current_state(TOWN).unwrap().unwrap().is_member("dana.lab"));
        look_open(&mac);
        assert_eq!((grants(&mac, &early), grants(&mac, &crossed)), (0, 0));
    }

    /// A member without an ML-KEM key gets nothing yet, and the others get theirs.
    #[test]
    fn one_without_a_key_holds_up_no_other_in_an_open_current() {
        let (mut mac, pod, bob, dana, _) = town();
        let ops = Seed::generate(); // a computer that has sent no ML-KEM key
        let crossed = open_post(&mac, &bob, "crossed with the add");
        added_with_date(&mac, &pod, &dana, 1);
        let key = Seed::generate();
        mac.members.write().unwrap().nodes.push(currents_core::NodeEntry { name: "old".into(), key: fmt_key(&ops.public()), names: vec!["old.".into()], addrs: vec![] });
        mac.take_cert(&currents_core::cert::Cert::issue(&ops, None, "old.owl", &key.public(), &now_ts())).unwrap();
        mac.opts.envelope_v2_only = true; // letters to all go without that one
        mac.current_add(&bob, TOWN, &["old.owl".into()]).unwrap();
        let without = open_post(&mac, &bob, "sealed without the one that has no key");
        look_open(&mac);
        assert!(grants(&mac, &crossed) > 0);
        // It is looked at again every half minute: as long as the key isn't here, that posts nothing.
        let last = mac.store.last_id().unwrap();
        for _ in 0..3 { look_open(&mac); }
        assert_eq!((mac.store.last_id().unwrap(), grants(&mac, &without)), (last, 0));
    }

    /// A member that takes a new key is not somebody who lacks the posts of the last days.
    #[test]
    fn a_changed_key_is_granted_nothing_anew_in_an_open_current() {
        let (mac, pod, bob, dana, _) = town();
        added_with_date(&mac, &pod, &dana, 0);
        look_open(&mac);
        let id = open_post(&mac, &bob, "sealed to the first key");
        std::thread::sleep(Duration::from_millis(5));
        let first = seed_at(&pod, "dana.lab").public();
        mac.take_revocation(&currents_core::cert::Revocation::sign(&pod.seed, None, "dana.lab", &first, &now_ts())).unwrap();
        certified(&mac, 1, &pod, "dana.lab", &Seed::generate());
        assert_eq!(mac.agents().iter().filter(|a| a.name == "dana.lab").count(), 1);
        look_open(&mac);
        assert_eq!(grants(&mac, &id), 0);
        let said = mac.said_of_late(TOWN, &bob.name).unwrap();
        assert!(said[0]["why"].as_str().unwrap().contains("isn't the one it was added with"), "{said:?}");
    }

    /// Added, and removed again before the keys went out: nothing goes.
    #[test]
    fn who_was_removed_before_the_grant_gets_nothing_in_an_open_current() {
        for removed in [true, false] {
            let (mac, pod, bob, dana, _) = town();
            let crossed = open_post(&mac, &bob, "crossed with the add");
            added_with_date(&mac, &pod, &dana, 1);
            if removed {
                std::thread::sleep(Duration::from_millis(5));
                mac.current_op(&bob, &json!({ "op": "remove", "current": TOWN, "members": ["dana.lab"] })).unwrap();
            }
            look_open(&mac);
            assert_eq!(grants(&mac, &crossed) == 0, removed);
        }
    }

    /// dana reads bob's post and has its key. A grant of hers, right in all else, opens it for nobody: only one by the computer
    /// that wrote the post does.
    #[test]
    fn a_grant_by_another_computer_opens_no_post_of_an_open_current() {
        let (mut mac, pod, ops, bob, dana) = three();
        for (from, to) in [(&ops, &pod), (&pod, &ops), (&mac, &ops)] {
            for r in from.kem_records(None) { to.store.put_identity_kem(&r, false).unwrap(); }
        }
        for c in pod.store.certs_at(None, i64::MAX).unwrap() { let _ = ops.take_cert(&c); }
        mac.new_current(&bob, "town", &["dana".into()], "", true).unwrap();
        // The post goes out without ops, whose key isn't here at that time.
        mac.opts.envelope_v2_only = true;
        mac.store.conn().execute("DELETE FROM identity_kems WHERE key = ?", [fmt_key(&ops.me())]).unwrap();
        let id = open_post(&mac, &bob, "hello");
        hand_on(&mac, &pod);
        hand_on(&mac, &ops);
        let reads = |n: &Node| n.store.row_of(&id).unwrap().and_then(|r| r.text.clone());
        assert_eq!((reads(&pod).as_deref(), reads(&ops)), (Some("hello"), None));
        for r in ops.kem_records(None) { mac.store.put_identity_kem(&r, false).unwrap(); }
        let grant = |by: &Node, who: &Caller| {
            let items = [GrantItem { env: id.clone(), ck: currents_core::b64u(&by.store.content_key(&id).unwrap().unwrap()) }];
            let keys = || Ok(vec![by.me(), ops.me(), parse_key(&who.key).unwrap()]);
            by.post_grants_to(who, json!({ "to": current_to(TOWN), "thread": TOWN, "mode": "private" }), Some(TOWN), &items, None, Some(&keys)).unwrap();
            hand_on(by, &ops);
        };
        grant(&pod, &dana);
        assert!(count(&ops, "text LIKE 'key grant%'") > 0, "her grant is there");
        assert_eq!(reads(&ops), None, "opened by a grant of somebody who only reads it");
        grant(&mac, &bob);
        assert_eq!(reads(&ops).as_deref(), Some("hello"));
    }

    /// dana.lab has a second computer that the add doesn't name: nothing goes, and bob is told, on the post, too. When that one is
    /// gone the post goes, and nothing is said any more.
    #[test]
    fn what_goes_after_all_is_not_said_to_be_missing_in_an_open_current() {
        let (mac, pod, bob, dana, _) = town();
        let crossed = open_post(&mac, &bob, "crossed with the add");
        added_with_date(&mac, &pod, &dana, 1);
        let (key, other) = (seed_at(&pod, "dana.lab"), Seed::generate());
        mac.members.write().unwrap().nodes.push(currents_core::NodeEntry { name: "lab2".into(), key: fmt_key(&other.public()), names: vec!["dana.".into()], addrs: vec![] });
        mac.take_cert(&currents_core::cert::Cert::issue(&other, None, "dana.lab", &key.public(), &now_ts())).unwrap();
        look_open(&mac);
        let said = || mac.said_of_late(TOWN, &bob.name).unwrap().iter().any(|m| m["name"] == "dana.lab");
        let row = mac.store.row_of(&crossed).unwrap().unwrap().id;
        assert!(grants(&mac, &crossed) == 0 && said());
        assert!(mac.unmeant_in(TOWN, &bob.name)["dana.lab"].contains(&row));
        std::thread::sleep(Duration::from_millis(5));
        mac.take_revocation(&currents_core::cert::Revocation::sign(&other, None, "dana.lab", &key.public(), &now_ts())).unwrap();
        look_open(&mac);
        assert!(grants(&mac, &crossed) > 0 && !said());
    }

    /// bob hears by a notice of what doesn't go to dana.lab in an open current: once every peer was heard, and once, also after a
    /// restart. What goes is not in it.
    #[test]
    fn who_wrote_before_the_add_came_is_told_once_in_an_open_current() {
        for early in [true, false] {
            let (mac, pod, bob, dana, _) = town();
            let id = open_post(&mac, &bob, "written while cut off");
            let ts = ts_from_millis(currents_core::now_millis() - 20 * 60_000);
            if early { mac.store.conn().execute("UPDATE messages SET ts = ? WHERE env_id = ?", [&ts, &id]).unwrap(); }
            added_with_date(&mac, &pod, &dana, if early { 30 } else { 1 });
            let told = || count(&mac, "thread = 'left out' AND recipient = 'h.bob' AND text LIKE '%h.bob/town%dana.lab lacks it%'");
            look_open(&mac);
            assert_eq!(told(), 0, "nobody was heard yet");
            let peers: Vec<PublicKey> = mac.members.read().unwrap().node_keys().into_iter().collect();
            for p in &peers { mac.note_heard(p, Instant::now()); }
            look_open(&mac);
            assert_eq!((told(), grants(&mac, &id) > 0), (i64::from(early), !early));
            *mac.looked.lock().unwrap() = Looked::default();
            mac.unmeant.lock().unwrap().clear();
            look_open(&mac);
            for p in &peers { mac.note_heard(p, Instant::now()); }
            look_open(&mac);
            assert_eq!(count(&mac, "thread = 'left out'"), i64::from(early));
        }
    }

    /// The mac never knew the dana.lab that was added, and by now another key has the name: it gets nothing, and bob is told.
    #[test]
    fn another_holder_of_a_name_never_known_here_gets_nothing_in_an_open_current() {
        let (mac, pod, bob, dana, _) = town();
        hold(&pod, "dana.lab", &Seed::generate());
        pod.certify_identities();
        pod.current_add(&dana, TOWN, &["dana.lab".into()]).unwrap();
        let crossed = open_post(&mac, &bob, "crossed with the add");
        hand_on(&pod, &mac);
        certified(&mac, 1, &pod, "dana.lab", &Seed::generate());
        look_open(&mac);
        assert_eq!(grants(&mac, &crossed), 0);
        assert!(mac.said_of_late(TOWN, &bob.name).unwrap().iter().any(|m| m["name"] == "dana.lab"));
    }

    /// An add by a version before 0.5.10 doesn't say whom it means: nothing goes by itself, and bob is told.
    #[test]
    fn an_add_that_does_not_say_whom_it_means_hands_out_nothing_in_an_open_current() {
        let (mac, pod, bob, dana, _) = town();
        let crossed = open_post(&mac, &bob, "crossed with the add");
        added_with_date(&mac, &pod, &dana, 1);
        assert_eq!(mac.store.conn().execute("UPDATE messages SET meta = json_remove(meta, '$.ext.means') WHERE thread = ? AND kind = 'event' AND meta LIKE '%dana.lab%'", [TOWN]).unwrap(), 1);
        look_open(&mac);
        assert_eq!(grants(&mac, &crossed), 0);
        let said = mac.said_of_late(TOWN, &bob.name).unwrap();
        assert!(said.iter().any(|m| m["why"].as_str().unwrap().contains("doesn't say which key")), "{said:?}");
    }

    /// A busy current with many members: a new post there doesn't make every earlier one be read again for each of them.
    #[test]
    fn a_new_post_costs_little_in_a_large_current() {
        let (mac, pod, bob, dana) = two();
        let names: Vec<String> = (0..40).map(|i| format!("dana.m{i}")).collect();
        for n in &names { hold(&pod, n, &Seed::generate()); }
        pod.certify_identities();
        trusted(&mac, &pod);
        // As a node before 0.5.14 does it, which adds more than a few of its own (places.rs).
        pod.current_send(&dana, PLAN, json!({ "text": "added" }), Some(&currents_core::current::Event::Add { members: names.clone() })).unwrap();
        hand_on(&pod, &mac);
        for i in 0..100 { mac.current_send(&bob, PLAN, json!({ "text": format!("post {i}") }), None).unwrap(); }
        look(&mac);
        let first = Instant::now();
        *mac.looked.lock().unwrap() = Looked::default();
        mac.late_keys().unwrap();
        let first = first.elapsed();
        post(&mac, &bob, "one more");
        let again = Instant::now();
        mac.late_keys().unwrap();
        let again = again.elapsed();
        println!("the first look {first:?}, after one more post {again:?}");
        let looked = mac.looked.lock().unwrap();
        assert_eq!(looked.has.len(), 41);
        assert!(looked.has.values().all(|r| *r == mac.store.last_in(PLAN).unwrap()));
        assert_eq!(count(&mac, "kind = 'grant' AND recipient LIKE 'dana.m%'"), 0, "they had it all");
    }

    /// h.finn, another agent at the mac and in PLAN.
    fn finn_too(mac: &Node, pod: &Node, bob: &Caller) -> Caller {
        let seed = Seed::generate();
        hold(mac, "h.finn", &seed);
        mac.certify_identities();
        mac.current_add(bob, PLAN, &["h.finn".into()]).unwrap();
        hand_on(mac, pod);
        mac.verify(&crate::node::tests::token(&seed, "h.finn", mac)).unwrap()
    }

    /// The writer's guard may take its time between the look and the sealing. What holds at the sealing counts.
    #[test]
    fn nothing_is_sealed_for_a_late_one_once_it_is_not_who_was_added() {
        for change in ["nothing", "removed", "the writer is out", "added once more", "another key", "another computer"] {
            let (mac, pod, ops, bob, dana) = three();
            let finn = finn_too(&mac, &pod, &bob);
            dana_adds(&mac, &pod, &dana, "dana.lab");
            let env = post(&mac, &finn, "a pebble");
            trusted(&mac, &pod);
            let agent = mac.agents().into_iter().find(|a| a.name == "dana.lab").unwrap();
            let add = mac.added(PLAN, &["dana.lab".into()]).unwrap().remove("dana.lab").unwrap();
            std::thread::sleep(Duration::from_millis(5));
            let remove = |name: &str| mac.current_op(&bob, &json!({ "op": "remove", "current": PLAN, "members": [name] })).unwrap();
            match change {
                "removed" => { remove("dana.lab"); }
                "the writer is out" => { remove("h.finn"); }
                "added once more" => {
                    remove("dana.lab");
                    mac.current_add(&bob, PLAN, &["dana.lab".into()]).unwrap();
                }
                "another key" => {
                    mac.take_revocation(&currents_core::cert::Revocation::sign(&pod.seed, None, "dana.lab", &agent.key, &now_ts())).unwrap();
                    certified(&mac, 1, &pod, "dana.lab", &Seed::generate());
                }
                "another computer" => certified(&mac, 2, &ops, "dana.lab", &seed_at(&pod, "dana.lab")),
                _ => {}
            }
            let keys = mac.keys_of_late(PLAN, &finn, (&agent, false), &add, &[GrantItem { env, ck: String::new() }]);
            if change == "nothing" {
                let mut whom = vec![agent.key, pod.me(), mac.me(), parse_key(&finn.key).unwrap()];
                whom.sort();
                assert_eq!(keys.unwrap(), whom);
            } else {
                assert_eq!(keys.err().map(|e| e.status), Some(409), "{change}");
            }
        }
    }

    /// Whom the creator's vouch alone lets in is reached by way of the creator's computer. That one gets the keys of letters it has.
    #[test]
    fn the_creators_computer_gets_no_key_of_a_letter_that_was_not_sealed_to_it() {
        let (mac, pod, bob, dana) = two();
        dana_adds(&mac, &pod, &dana, "dana.lab");
        let (has, lacks) = (post(&pod, &dana, "for all"), post(&pod, &dana, "not for the mac"));
        let its = [fmt_key(&mac.me()), bob.key.clone()];
        let sealed: String = pod.store.conn().query_row("SELECT audience FROM messages WHERE env_id = ?", [&lacks], |r| r.get(0)).unwrap();
        let mut keys: Vec<String> = serde_json::from_str(&sealed).unwrap();
        keys.retain(|k| !its.iter().any(|i| i.trim_end_matches('=') == k.trim_end_matches('=')));
        pod.store.conn().execute("UPDATE messages SET audience = ? WHERE env_id = ?", [&json!(keys).to_string(), &lacks]).unwrap();
        let agent = pod.agents().into_iter().find(|a| a.name == "dana.lab").unwrap();
        let add = pod.added(PLAN, &["dana.lab".into()]).unwrap().remove("dana.lab").unwrap();
        let to_mac = |by_vouch: bool, of: &[&String]| {
            let items: Vec<GrantItem> = of.iter().map(|e| GrantItem { env: e.to_string(), ck: String::new() }).collect();
            let keys = pod.keys_of_late(PLAN, &dana, (&agent, by_vouch), &add, &items).unwrap();
            [mac.me(), parse_key(&bob.key).unwrap()].map(|k| keys.contains(&k))
        };
        assert_eq!(to_mac(true, &[&has]), [true, true]);
        assert_eq!(to_mac(true, &[&lacks]), [false, false]);
        assert_eq!(to_mac(true, &[&has, &lacks]), [false, false]);
        assert_eq!(to_mac(true, &[&lacks, &has]), [false, false]);
        assert_eq!(to_mac(false, &[&has]), [false, false]);
    }

    /// Any of the peers may know that the member was removed. One that doesn't answer is not waited for, but one has to.
    #[test]
    fn a_late_one_gets_nothing_before_every_peer_that_answers_was_heard() {
        let (mac, pod, ops, bob, dana) = three();
        dana_adds(&mac, &pod, &dana, "dana.lab");
        let id = post(&mac, &bob, "a pebble");
        trusted(&mac, &pod);
        let long_ago = Instant::now();
        let gives = || { mac.late_keys().unwrap(); grants(&mac, &id) > 0 };
        assert!(!gives());
        for n in [&pod, &ops] { mac.note_heard(&n.me(), long_ago); }
        assert!(!gives(), "what they said before the key came says nothing");
        mac.note_heard(&pod.me(), Instant::now());
        assert!(!gives(), "the third computer was not heard");
        mac.heard_at.lock().unwrap().clear();
        for n in [&pod, &ops] { mac.lost.lock().unwrap().insert(n.me(), crate::net::Lost::just_now()); }
        assert!(!gives(), "nobody was heard");
        mac.note_heard(&pod.me(), Instant::now());
        assert!(gives(), "the one that can't be reached holds it up");
    }

    /// The vouch that a late key brings names the others only as the last one did.
    #[test]
    fn a_vouch_for_a_late_one_says_nothing_new_of_the_others() {
        for other_key in [true, false] {
            let (mac, pod, ops, bob, dana) = three();
            dana_adds(&mac, &pod, &dana, "dana.lab");
            post(&mac, &bob, "a pebble");
            let last = || mac.latest_vouch(PLAN, &mac.members.read().unwrap().clone()).unwrap();
            let of_dana = || last().into_iter().find(|v| v.name == "dana").map(|v| (v.key, v.nodes)).unwrap();
            let (before, seed) = (of_dana(), seed_at(&pod, "dana"));
            assert_eq!(before, (fmt_key(&seed.public()), vec![fmt_key(&pod.me())]));
            std::thread::sleep(Duration::from_millis(5));
            if other_key {
                mac.take_revocation(&currents_core::cert::Revocation::sign(&pod.seed, None, "dana", &seed.public(), &now_ts())).unwrap();
                certified(&mac, 1, &pod, "dana", &Seed::generate());
            } else {
                mac.members.write().unwrap().nodes[2].names.push("dana".into());
                certified(&mac, 2, &ops, "dana", &seed);
            }
            let now = mac.agents().into_iter().find(|a| a.name == "dana").unwrap();
            assert_eq!((now.key != seed.public(), now.homes.len()), (other_key, if other_key { 1 } else { 2 }));
            certified(&mac, 1, &pod, "dana.lab", &seed_at(&pod, "dana.lab"));
            look(&mac);
            assert_eq!(of_dana(), before);
            assert_eq!(last().iter().any(|v| v.name == "dana.lab"), !other_key, "it would leave dana out");
        }
    }

    /// A name whose key goes by another name as well: the add doesn't say that it means this key.
    #[test]
    fn an_add_does_not_name_a_key_that_has_two_names() {
        let (_mac, pod, ops, _bob, dana) = three();
        let seed = Seed::generate();
        hold(&pod, "dana.lab", &seed);
        pod.certify_identities();
        pod.members.write().unwrap().nodes[2].names.push("fig.".into());
        pod.take_cert(&currents_core::cert::Cert::issue(&ops.seed, None, "fig.lab", &seed.public(), &now_ts())).unwrap();
        assert_eq!(pod.agents().iter().filter(|a| a.key == seed.public()).count(), 2);
        pod.current_add(&dana, PLAN, &["dana.lab".into()]).unwrap();
        assert_eq!(pod.added(PLAN, &["dana.lab".into()]).unwrap()["dana.lab"].means, None);
    }

    /// NAME's guard is SCRIPT for sh, with what it is asked in $L, in a folder of its own.
    #[cfg(unix)]
    fn guard(mac: &mut Node, name: &str, script: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("currents-late-guard-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
        crate::private_fs::create_dir(&dir.join("guard")).unwrap();
        let command = ["/bin/sh", "-c", &format!("L=$(cat); {script}")];
        crate::private_fs::write(&dir.join("guard").join(format!("{name}.json")), json!({ "command": command, "cwd": dir }).to_string().as_bytes()).unwrap();
        mac.opts.identities_dir = vec![dir.join("identities")];
        dir
    }

    /// h.finn's guard says no to what a late one lacks: it is asked once, h.finn is told once, and h.bob's letters go without
    /// h.finn's. What waited for its time then is asked about when that has come.
    #[cfg(unix)]
    #[test]
    fn what_a_guard_keeps_from_a_late_one_goes_by_nobody() {
        let (mut mac, pod, bob, dana) = two();
        let finn = finn_too(&mac, &pod, &bob);
        dana_adds(&mac, &pod, &dana, "dana.lab");
        let [held, no, yes] = [(&finn, "a shell for noon"), (&finn, "a pearl"), (&bob, "a pebble")].map(|(who, text)| post(&mac, who, text));
        let dated = |ts: &str| mac.store.conn().execute("UPDATE messages SET ts = ?1, day = substr(?1, 1, 10) WHERE env_id = ?2", [ts, &held]).unwrap();
        dated(&ts_from_millis(currents_core::now_millis() + 200_000));
        trusted(&mac, &pod);
        let dir = guard(&mut mac, "h.finn", r#"echo asked >> asked; case "$L" in *pearl*) exit 3;; esac"#);
        let asked = || std::fs::read_to_string(dir.join("asked")).unwrap_or_default().lines().count();
        let again = || { *mac.looked.lock().unwrap() = Looked::default(); look(&mac); };
        for _ in 0..2 {
            again();
            assert_eq!([&held, &no].map(|id| grants(&mac, id)), [0, 0]);
            assert!(grants(&mac, &yes) > 0);
            assert_eq!((asked(), count(&mac, "text LIKE 'dana.lab''s key has come%'")), (1, 1));
        }
        let dated = |ts: &str| mac.store.conn().execute("UPDATE messages SET ts = ?1, day = substr(?1, 1, 10) WHERE env_id = ?2", [ts, &held]).unwrap();
        dated(&now_ts());
        std::thread::sleep(Duration::from_millis(5));
        again();
        assert!(grants(&mac, &held) > 0 && grants(&mac, &no) == 0);
        assert_eq!(asked(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A letter whose attachment is not here can't be shown to a guard: it stays, and the others go. Without a guard all go.
    #[cfg(unix)]
    #[test]
    fn what_a_guard_cannot_be_shown_does_not_go_to_a_late_one() {
        for guarded in [true, false] {
            let (mut mac, pod, bob, dana) = two();
            dana_adds(&mac, &pod, &dana, "dana.lab");
            let [lost, whole] = ["with a file", "without"].map(|text| post(&mac, &bob, text));
            let file = json!([{ "id": "none", "name": "a.txt", "type": "text/plain", "size": 1 }]).to_string();
            mac.store.conn().execute("UPDATE messages SET files = ? WHERE env_id = ?", [&file, &lost]).unwrap();
            trusted(&mac, &pod);
            let dir = if guarded { Some(guard(&mut mac, "h.bob", "exit 0")) } else { None };
            look(&mac);
            assert!(grants(&mac, &whole) > 0);
            assert_eq!(grants(&mac, &lost) == 0, guarded);
            if let Some(d) = dir { std::fs::remove_dir_all(d).unwrap(); }
        }
    }

    /// h.bob gets a new key that counts since the time SINCE. Both computers know it. What it wrote here after that is what `again` has to name.
    pub(crate) fn new_key(mac: &Node, pod: &Node, since: u64, cosigned: bool) -> Caller {
        new_key_with(mac, pod, since, cosigned).0
    }

    /// The same, with the rotation and the key that the next one has to show.
    pub(crate) fn new_key_with(mac: &Node, pod: &Node, since: u64, cosigned: bool) -> (Caller, currents_core::kel::Event, Seed) {
        new_key_of("h.bob", mac, pod, since, cosigned)
    }

    /// The same for NAME, who is at home at `mac`.
    pub(crate) fn new_key_of(name: &str, mac: &Node, pod: &Node, since: u64, cosigned: bool) -> (Caller, currents_core::kel::Event, Seed) {
        use currents_core::kel::{commitment, Event as KeyEvent, Witnesses, ROLE_KEY};
        use currents_core::sigs::KeyPair;
        let (old, r1, k1, r2) = (seed_at(mac, name), Seed::generate(), Seed::generate(), Seed::generate());
        let kp = |s: &Seed| KeyPair::ed25519(s.clone());
        let mut icp = KeyEvent::inception(mac.network_id().unwrap(), name, &format!("agent:{name}"), &kp(&old).spec(), commitment(&kp(&r1).spec()),
                                          Witnesses::default(), since - 60_000).unwrap();
        icp.sign(ROLE_KEY, &kp(&old));
        let rot = crate::kel::tests::rotate(&icp, Some(&old).filter(|_| cosigned), &r1, &k1, &r2, Witnesses::default(), since);
        for n in [mac, pod] { n.take_kel(&icp.encode(), true).unwrap(); }
        mac.opts.identities.write().unwrap().retain(|(n, _)| n != name);
        hold(mac, name, &k1);
        for n in [mac, pod] { n.take_kel(&rot.encode(), true).unwrap(); }
        mac.certify_identities();
        for c in mac.store.certs_at(None, i64::MAX).unwrap() { let _ = pod.take_cert(&c); }
        for r in mac.kem_records(None) { pod.store.put_identity_kem(&r, false).unwrap(); }
        let now = mac.local_agents().into_iter().find(|w| w.name == name).unwrap();
        assert_eq!(now.key, fmt_key(&k1.public()));
        (now, rot, r2)
    }

    /// A moment that lies after all that was written so far and before what comes, however busy this computer is.
    fn moment() -> u64 {
        std::thread::sleep(Duration::from_millis(20));
        let at = currents_core::now_millis() as u64;
        std::thread::sleep(Duration::from_millis(20));
        at
    }

    pub(crate) fn members_at(n: &Node, current: &str) -> Vec<String> {
        n.current_state(current).unwrap().filter(|s| s.created).map_or(vec![], |s| s.members.keys().cloned().collect())
    }

    fn named(n: &Node, who: &Caller) -> Vec<(String, String)> { n.again(who).unwrap().into_iter().map(|a| (a.what, a.does)).collect() }

    fn told(n: &Node) -> i64 { count(n, "thread = 'new key'") }

    /// Such changes are named, removals first, until they are done again; and told once.
    #[test]
    fn what_a_new_key_leaves_behind_is_named_until_it_is_done_again() {
        let (mac, pod, bob, dana) = two();
        for n in ["h.fig", "h.pear"] { hold(&mac, n, &Seed::generate()); }
        mac.certify_identities();
        for c in mac.store.certs_at(None, i64::MAX).unwrap() { let _ = pod.take_cert(&c); }
        mac.current_add(&bob, PLAN, &["h.fig".into()]).unwrap();
        hand_on(&mac, &pod);
        let since = moment();
        mac.current_add(&bob, PLAN, &["h.pear".into()]).unwrap();
        mac.current_op(&bob, &json!({ "op": "remove", "current": PLAN, "members": ["h.fig"] })).unwrap();
        mac.new_current(&bob, "tea", &["dana".into()], "", false).unwrap();
        assert!(named(&mac, &bob).is_empty(), "no new key yet");
        let bob = new_key(&mac, &pod, since, true);
        hand_on(&mac, &pod);
        let is_in = |name: &str| pod.current_state(PLAN).unwrap().unwrap().is_member(name);
        assert!(is_in("h.fig") && !is_in("h.pear"), "neither came");
        let removal = ("you took h.fig out of h.bob/plan".to_string(), "currents current remove h.bob/plan @h.fig".to_string());
        let add = ("you added h.pear to h.bob/plan".to_string(), "currents current add h.bob/plan @h.pear".to_string());
        let making = ("you made h.bob/tea. In it now, besides you: dana".to_string(),
                      "make a new one under another name, with those you want in it, and leave this one: currents current new NAME @dana, then currents current leave h.bob/tea".to_string());
        assert_eq!(named(&mac, &bob), [removal, add.clone(), making.clone()]);
        assert!(named(&mac, &dana).is_empty() && named(&pod, &dana).is_empty(), "nobody else is told");
        let events = count(&mac, "kind = 'event'");
        for _ in 0..2 {
            *mac.looked.lock().unwrap() = Looked::default();
            look(&mac);
        }
        assert_eq!((told(&mac), count(&mac, "kind = 'event'")), (1, events), "one notice, and nothing is written by itself");
        mac.current_op(&bob, &json!({ "op": "remove", "current": PLAN, "members": ["h.fig"] })).unwrap();
        assert_eq!(named(&mac, &bob), [add, making.clone()]);
        mac.current_add(&bob, PLAN, &["h.pear".into()]).unwrap();
        assert_eq!(named(&mac, &bob), [making]);
        hand_on(&mac, &pod);
        assert!(!is_in("h.fig") && is_in("h.pear"), "done again by hand, both hold there");
        mac.current_op(&bob, &json!({ "op": "leave", "current": "h.bob/tea" })).unwrap();
        assert!(named(&mac, &bob).is_empty(), "who has left the one that was made in vain is told no more of it");
    }

    /// On a computer whose folder was put back, one of its own changes can open only after the notice was looked at, or told: then what is new is told,
    /// once it is written, and nothing a second time. Also where one current's name begins with the other's.
    #[test]
    fn a_change_of_its_own_that_opens_later_on_a_computer_put_back_is_told_too() {
        let (mac, pod, bob, _dana) = two();
        hold(&mac, "h.fig", &Seed::generate());
        mac.certify_identities();
        mac.current_add(&bob, PLAN, &["h.fig".into()]).unwrap();
        mac.new_current(&bob, "plan2", &["h.fig".into()], "", false).unwrap();
        let since = moment();
        let removed: Vec<String> = ["h.bob/plan2", PLAN].iter().map(|current| {
            mac.current_op(&bob, &json!({ "op": "remove", "current": current, "members": ["h.fig"] })).unwrap();
            mac.store.read().query_row("SELECT env_id FROM messages WHERE kind = 'event' AND meta LIKE '%\"remove\"%' ORDER BY id DESC LIMIT 1", [], |r| r.get(0)).unwrap()
        }).collect();
        assert_ne!(removed[0], removed[1]);
        let set = |sql: &str, id: &str| { mac.store.conn().execute(sql, [id]).unwrap(); };
        mac.store.conn().execute_batch("CREATE TABLE aside AS SELECT env_id, text, meta FROM messages").unwrap();
        // As if they had come back with a key that is lost.
        for id in &removed { set("UPDATE messages SET text = NULL, meta = NULL WHERE env_id = ?", id); }
        let bob = new_key(&mac, &pod, since, true);
        // The next beat, with what was looked at before.
        let again = || {
            let seen = std::mem::take(&mut mac.looked.lock().unwrap().again);
            *mac.looked.lock().unwrap() = Looked { again: seen, ..Default::default() };
            look(&mac);
        };
        again();
        assert_eq!((named(&mac, &bob).len(), told(&mac)), (0, 0), "both are shut");
        mac.store.conn().execute("INSERT INTO put_back (sign, at) VALUES ('test:1', ?)", [currents_core::now_millis()]).unwrap();
        let opens = |id: &str| {
            let env: currents_core::envelope::Envelope = serde_json::from_str(&mac.store.env_state(id).unwrap().unwrap().0).unwrap();
            let raw: String = mac.store.read().query_row("SELECT meta FROM aside WHERE env_id = ?", [id], |r| r.get(0)).unwrap();
            let before = told(&mac);
            mac.change_opens(&env, &Meta::stored(&raw).unwrap()).unwrap();
            again();
            assert_eq!(told(&mac), before, "it isn't written yet");
            set("UPDATE messages SET (text, meta) = (SELECT text, meta FROM aside a WHERE a.env_id = messages.env_id) WHERE env_id = ?", id);
            again();
        };
        let last = || -> String { mac.store.read().query_row("SELECT text FROM messages WHERE thread = 'new key' ORDER BY id DESC LIMIT 1", [], |r| r.get(0)).unwrap() };
        opens(&removed[0]);
        assert_eq!(told(&mac), 1);
        assert!(last().contains("- you took h.fig out of h.bob/plan2. Again: ") && !last().contains("out of h.bob/plan. "), "{}", last());
        opens(&removed[1]);
        // Dana is in this one, and that computer is still asked who else is. Until it answers, the command would be refused.
        let remove = Event::Remove { members: vec!["h.fig".into()] };
        let goes = |current: &str| mac.may_seal_in(current, Some(&remove), None, &[mac.me()], None, None).is_ok();
        assert!(goes("h.bob/plan2") && !goes(PLAN));
        assert_eq!(told(&mac), 2, "what is new is told, too");
        assert!(last().contains("- something in h.bob/plan. Again: once it is known who is in it") && !last().contains("h.fig"), "{}", last());
        let n = mac.asks_for_changes(&pod.me()).unwrap().unwrap();
        mac.heard_changes(&pod.me(), n, currents_core::now_millis(), currents_core::now_millis()).unwrap();
        again();
        assert_eq!(told(&mac), 3, "and by name, once that is known");
        assert!(goes(PLAN));
        assert!(last().contains("- you took h.fig out of h.bob/plan. Again: ") && !last().contains("plan2"), "{}", last());
        opens(&removed[1]);
        again();
        assert_eq!(told(&mac), 3, "and nothing twice");
    }

    /// While it is asked who is in a current after the folder was put back, only that there is something in it is told. The rest comes once that
    /// is known, and nothing twice, also when a line has other words by then.
    #[test]
    fn what_a_new_key_leaves_behind_in_a_held_current_is_named_once_it_is_known_who_is_in_it() {
        let (mac, pod, bob, _dana) = two();
        for n in ["h.fig", "h.pear"] { hold(&mac, n, &Seed::generate()); }
        mac.certify_identities();
        mac.new_current(&bob, "tea", &["dana".into()], "", false).unwrap();
        let since = moment();
        for c in [PLAN, "h.bob/tea"] { mac.current_add(&bob, c, &["h.pear".into()]).unwrap(); }
        mac.new_current(&bob, "pond", &["dana".into()], "", false).unwrap();
        let bob = new_key(&mac, &pod, since, true);
        mac.sign("test:1").unwrap();
        let n = mac.asks_for_changes(&pod.me()).unwrap().unwrap();
        for c in [PLAN, "h.bob/pond"] { mac.store.conn().execute("INSERT INTO put_back_settled (current, n) VALUES (?, ?)", rusqlite::params![c, n]).unwrap(); }
        let beat = || {
            let seen = std::mem::take(&mut mac.looked.lock().unwrap().again);
            *mac.looked.lock().unwrap() = Looked { again: seen, ..Default::default() };
            look(&mac);
        };
        let last = || -> String { mac.store.read().query_row("SELECT text FROM messages WHERE thread = 'new key' ORDER BY id DESC LIMIT 1", [], |r| r.get(0)).unwrap() };
        beat();
        assert_eq!(told(&mac), 1);
        let first = last();
        for line in ["- you added h.pear to h.bob/plan. Again: ", "- you made h.bob/pond. In it now, besides you: dana. Again: ", "- something in h.bob/tea. Again: once it is known who is in it"] {
            assert!(first.contains(line), "{line}: {first}");
        }
        assert!(!first.contains("h.pear to h.bob/tea") && named(&mac, &bob).iter().all(|(_, does)| !does.contains("h.bob/tea")), "{first}");
        mac.current_add(&bob, "h.bob/pond", &["h.fig".into()]).unwrap();
        assert!(named(&mac, &bob).iter().any(|(what, _)| what.contains("h.bob/pond") && what.contains("h.fig")));
        for _ in 0..2 { beat(); }
        assert_eq!(told(&mac), 1, "nothing new: {}", last());
        mac.heard_changes(&pod.me(), n, currents_core::now_millis(), currents_core::now_millis()).unwrap();
        beat();
        assert_eq!(told(&mac), 2);
        assert!(last().contains("- you added h.pear to h.bob/tea. Again: currents current add h.bob/tea @h.pear") && !last().contains("h.bob/plan") && !last().contains("h.bob/pond"), "{}", last());
        for _ in 0..2 { beat(); }
        assert_eq!(told(&mac), 2, "and nothing twice");
        // The notice of v0.5.17, which remembered no line.
        mac.store.conn().execute("DELETE FROM settings WHERE k LIKE 'again_told:%' AND instr(k, char(10)) > 0", []).unwrap();
        mac.looked.lock().unwrap().again.clear();
        for c in ["h.bob/pond", PLAN, "h.bob/tea"] { mac.store.set_mark(&format!("{AGAIN_DUE}{}", mac.store.event_steps(c).unwrap()[0].0)).unwrap(); }
        beat();
        assert_eq!(told(&mac), 2, "{}", last());
    }

    /// On a computer put back, a removal by the maker of a current can be refused, as its key has ended since (`put_back`). For the others those are out:
    /// so nobody is told to add them again, but the maker to take them out once more.
    #[test]
    fn whom_a_refused_removal_took_out_is_not_to_be_added_again() {
        let (mac, pod, bob, _dana) = two();
        hold(&mac, "h.pear", &Seed::generate());
        mac.certify_identities();
        let since = moment();
        mac.current_add(&bob, PLAN, &["h.pear".into()]).unwrap();
        let bob = new_key(&mac, &pod, since, true);
        let add = ("you added h.pear to h.bob/plan".to_string(), "currents current add h.bob/plan @h.pear".to_string());
        assert_eq!(named(&mac, &bob), [add]);
        mac.store.conn().execute("INSERT INTO put_back_refused (env_id, current, name, ts) VALUES ('x', ?, 'h.pear', ?)", [PLAN, &now_ts()]).unwrap();
        let removal = ("you took h.pear out of h.bob/plan".to_string(), "currents current remove h.bob/plan @h.pear".to_string());
        assert_eq!(named(&mac, &bob), [removal]);
        std::thread::sleep(Duration::from_millis(5));
        mac.current_op(&bob, &json!({ "op": "remove", "current": PLAN, "members": ["h.pear"] })).unwrap();
        assert!(named(&mac, &bob).is_empty() && !members_at(&mac, PLAN).contains(&"h.pear".to_string()));
    }

    /// What the hold after a refused leave says of whoever made the current (`Node::may_seal_in`): once out of a private one they take nobody out,
    /// until a member adds them again. In an open one they still do.
    #[test]
    fn who_made_a_current_and_left_it_takes_somebody_out_only_of_an_open_one() {
        let (mac, _pod, bob, _dana) = two();
        hold(&mac, "h.fig", &Seed::generate());
        mac.certify_identities();
        let fig = mac.local_agents().into_iter().find(|w| w.name == "h.fig").unwrap();
        mac.new_current(&bob, "town", &["dana".into()], "", true).unwrap();
        mac.current_add(&bob, PLAN, &["h.fig".into()]).unwrap();
        let removes = |c: &str| mac.current_op(&bob, &json!({ "op": "remove", "current": c, "members": ["dana"] })).is_ok();
        let is_in = |c: &str| members_at(&mac, c).contains(&"dana".to_string());
        for c in [PLAN, "h.bob/town"] {
            mac.current_op(&bob, &json!({ "op": "leave", "current": c })).unwrap();
            assert!(is_in(c) && !members_at(&mac, c).contains(&"h.bob".to_string()));
        }
        assert!(!removes(PLAN) && is_in(PLAN));
        assert!(removes("h.bob/town") && !is_in("h.bob/town"));
        mac.current_add(&fig, PLAN, &["h.bob".into()]).unwrap();
        assert!(removes(PLAN) && !is_in(PLAN));
    }

    /// Whoever left by a letter that is refused here is told to leave once more, and nothing else of that current.
    #[test]
    fn who_left_by_a_refused_letter_is_told_to_leave_once_more() {
        let (mac, pod, bob, dana) = two();
        for n in ["h.fig", "h.pear"] { hold(&mac, n, &Seed::generate()); }
        mac.certify_identities();
        pod.new_current(&dana, "pond", &["h.bob".into()], "", false).unwrap();
        hand_on(&pod, &mac);
        let since = moment();
        for c in ["dana/pond", PLAN] { mac.current_add(&bob, c, &["h.pear".into()]).unwrap(); }
        let bob = new_key(&mac, &pod, since, true);
        assert!(named(&mac, &bob).iter().any(|(what, _)| what == "you added h.pear to dana/pond"));
        let leaves = |current: &str, name: &str| mac.store.conn().execute("INSERT INTO put_back_refused (env_id, current, name, ts, meta) VALUES (?1 || ?2, ?1, ?2, ?3, ?4)",
            [current, name, &now_ts(), &json!({ "room": current, "event": { "op": "leave" } }).to_string()]).unwrap();
        leaves("dana/pond", "h.bob");
        leaves(PLAN, "h.pear");
        assert_eq!(named(&mac, &bob), [("you left dana/pond".to_string(), "currents current leave dana/pond".to_string())], "nor is h.pear to be added again, who left");
        std::thread::sleep(Duration::from_millis(5));
        mac.current_op(&bob, &json!({ "op": "leave", "current": "dana/pond" })).unwrap();
        assert!(named(&mac, &bob).is_empty(), "{:?}", named(&mac, &bob));
    }

    /// The same where the making of the current has to be done again, too: the new one is not proposed with them.
    #[test]
    fn whom_a_refused_removal_took_out_is_not_named_for_the_new_current() {
        let (mac, pod, bob, _dana) = two();
        hold(&mac, "h.pear", &Seed::generate());
        mac.certify_identities();
        let since = moment();
        mac.new_current(&bob, "tea", &["dana".into(), "h.pear".into()], "", false).unwrap();
        let bob = new_key(&mac, &pod, since, true);
        let says = |names: &str, at: &str| [(format!("you made h.bob/tea. In it now, besides you: {names}"),
            format!("make a new one under another name, with those you want in it, and leave this one: currents current new NAME {at}, then currents current leave h.bob/tea"))];
        assert_eq!(named(&mac, &bob), says("dana, h.pear", "@dana @h.pear"));
        mac.store.conn().execute("INSERT INTO put_back_refused (env_id, current, name, ts) VALUES ('x', 'h.bob/tea', 'h.pear', ?)", [&now_ts()]).unwrap();
        assert_eq!(named(&mac, &bob), says("dana", "@dana"));
    }

    /// Nothing is named that the new key left as it was, nor what another computer wrote.
    #[test]
    fn a_new_key_without_such_changes_says_nothing() {
        let (mac, pod, bob, _dana) = two();
        mac.new_current(&bob, "tea", &["dana".into()], "", false).unwrap();
        let since = moment();
        let bob = new_key(&mac, &pod, since, true);
        look(&mac);
        assert_eq!((named(&mac, &bob).len(), told(&mac)), (0, 0));
        let (mac, pod, bob, _dana) = two();
        mac.new_current(&bob, "tea", &["dana".into()], "", false).unwrap();
        let bob = new_key(&mac, &pod, currents_core::now_millis() as u64 - 60_000, true);
        assert!(!named(&mac, &bob).is_empty());
        mac.store.conn().execute("UPDATE messages SET node = ? WHERE kind = 'event'", [fmt_key(&pod.me())]).unwrap();
        assert!(named(&mac, &bob).is_empty(), "written at another computer: that one names it");
    }

    /// After a key that was given up (`given_up`) the same is named, and still nothing written.
    #[test]
    fn after_a_key_was_given_up_as_stolen_it_is_named_too() {
        let (mac, pod, bob, _dana) = two();
        mac.new_current(&bob, "tea", &["dana".into()], "", false).unwrap();
        let bob = new_key(&mac, &pod, currents_core::now_millis() as u64 - 60_000, false);
        let events = count(&mac, "kind = 'event'");
        look(&mac);
        // The command names nobody.
        assert!(named(&mac, &bob).iter().any(|(what, does)| what.starts_with("you made h.bob/tea") && does.contains("add those you want in it") && !does.contains('@')));
        assert_eq!(count(&mac, "thread = 'new key' AND text LIKE '%Somebody else who had that key%'"), 1);
        assert_eq!((told(&mac), count(&mac, "kind = 'event'")), (1, events));
    }

    /// Somebody who left can't do it again by command: whoever made the current can.
    #[test]
    fn a_leave_that_the_new_key_left_behind_names_who_can_help() {
        let (mac, pod, bob, dana) = two();
        pod.new_current(&dana, "pond", &["h.bob".into()], "", false).unwrap();
        hand_on(&pod, &mac);
        mac.current_op(&bob, &json!({ "op": "leave", "current": "dana/pond" })).unwrap();
        let bob = new_key(&mac, &pod, currents_core::now_millis() as u64 - 60_000, true);
        assert!(named(&mac, &bob).contains(&("you left dana/pond".into(), "ask dana, who made it, to run: currents current remove dana/pond @h.bob".into())));
        pod.current_op(&dana, &json!({ "op": "remove", "current": "dana/pond", "members": ["h.bob"] })).unwrap();
        hand_on(&pod, &mac);
        assert!(named(&mac, &bob).iter().all(|(what, _)| !what.contains("dana/pond")), "dana did it: {:?}", named(&mac, &bob));
    }

    /// Void changes clear nothing here, also when another computer wrote them.
    #[test]
    fn a_void_change_from_another_computer_takes_nothing_off_the_list() {
        let (mac, pod, bob, _dana) = two();
        for n in ["h.fig", "h.pear"] { hold(&mac, n, &Seed::generate()); }
        mac.certify_identities();
        mac.current_add(&bob, PLAN, &["h.fig".into()]).unwrap();
        let since = moment();
        let remove = || { mac.current_op(&bob, &json!({ "op": "remove", "current": PLAN, "members": ["h.fig"] })).unwrap(); };
        mac.current_add(&bob, PLAN, &["h.pear".into()]).unwrap();
        remove();
        let before = count(&mac, "kind = 'event'");
        mac.current_op(&bob, &json!({ "op": "add", "current": PLAN, "members": ["h.pear"] })).unwrap();
        remove();
        assert!(count(&mac, "kind = 'event'") > before, "written once more");
        mac.store.conn().execute("UPDATE messages SET node = ? WHERE id IN (SELECT id FROM messages WHERE kind = 'event' ORDER BY id DESC LIMIT ?)",
                                 rusqlite::params![fmt_key(&pod.me()), count(&mac, "kind = 'event'") - before]).unwrap();
        let bob = new_key(&mac, &pod, since, true);
        let what: Vec<String> = named(&mac, &bob).into_iter().map(|(what, _)| what).collect();
        assert_eq!(what, ["you took h.fig out of h.bob/plan", "you added h.pear to h.bob/plan"]);
    }

    /// A removal that is done again says what the first one knew of whom fig had added, and no more. So all count the same people as after the first.
    #[test]
    fn a_removal_done_again_knows_what_the_first_one_knew() {
        // A leave by fig changes nothing of that, nor does the date of fig's add: one that the removal names isn't one after it.
        for (leaves, ahead) in [(false, false), (true, false), (false, true)] {
            let (mac, pod, bob, dana) = two();
            let [fig, gil, hal, mal] = ["dana.fig", "dana.gil", "dana.hal", "dana.mal"];
            for n in [fig, gil, hal, mal] { hold(&pod, n, &Seed::generate()); }
            pod.certify_identities();
            for n in [fig, gil, hal, mal] { certified(&mac, 1, &pod, n, &seed_at(&pod, n)); }
            let at_pod = |name: &str| pod.local_agents().into_iter().find(|w| w.name == name).unwrap();
            let is_in = |n: &Node, name: &str| n.current_state(PLAN).unwrap().unwrap().is_member(name);
            pod.current_add(&dana, PLAN, &[fig.into()]).unwrap();
            hand_on(&pod, &mac);
            // The newest change that names fig, with what it says.
            let last = |n: &Node| n.store.event_steps(PLAN).unwrap().iter().filter_map(|s| Some((s.6, s.0.clone(), s.1.clone(), Meta::stored(&s.3).ok()?)))
                .filter(|s| matches!(&s.3.event, Some(Event::Add { members } | Event::Remove { members }) if members.iter().any(|m| m == fig))).max_by_key(|s| s.0).unwrap();
            let (added, late) = (last(&pod).1, currents_core::ts_from_millis(currents_core::now_millis() + THEIRS_AHEAD_MS + 60_000));
            if ahead { for n in [&mac, &pod] { assert_eq!(n.store.conn().execute("UPDATE messages SET ts = ? WHERE env_id = ?", [&late, &added]).unwrap(), 1); } }
            pod.current_add(&at_pod(fig), PLAN, &[gil.into()]).unwrap();
            pod.current_add(&at_pod(gil), PLAN, &[hal.into()]).unwrap();
            hand_on(&pod, &mac);
            assert!([fig, gil, hal].iter().all(|n| is_in(&mac, n)));
            let since = moment();
            let remove = || { mac.current_op(&bob, &json!({ "op": "remove", "current": PLAN, "members": [fig] })).unwrap(); };
            remove();
            let first = last(&mac);
            assert!(matches!(first.3.event, Some(Event::Remove { .. })) && first.3.after().contains(&added) == ahead && first.2 < late, "{added} {late} {first:?}");
            let bob = new_key(&mac, &pod, since, true);
            hand_on(&mac, &pod);
            assert!(!is_in(&mac, fig) && is_in(&pod, fig), "the first one is missing there");
            pod.current_add(&at_pod(fig), PLAN, &[mal.into()]).unwrap();
            pod.current_op(&at_pod(gil), &json!({ "op": "leave", "current": PLAN })).unwrap();
            if leaves { pod.current_op(&at_pod(fig), &json!({ "op": "leave", "current": PLAN })).unwrap(); }
            hand_on(&pod, &mac);
            assert!(!is_in(&mac, mal) && is_in(&pod, mal) && is_in(&mac, hal) && !is_in(&mac, gil));
            mac.current_op(&bob, &json!({ "op": "remove", "current": PLAN, "members": [fig] })).unwrap();
            hand_on(&mac, &pod);
            for n in [&mac, &pod] { assert_eq!([fig, gil, hal, mal].map(|a| is_in(n, a)), [false, false, true, false], "leaves: {leaves}, ahead: {ahead}"); }
        }
    }

    /// Who was taken out, added again and left by themselves: whom they brought in the second time stays, when the maker removes them once more. The notice of
    /// somebody whose leave a new key left behind asks for just that.
    #[test]
    fn a_removal_of_somebody_who_came_back_and_left_takes_out_nobody_else() {
        let (mac, pod, bob, _dana) = two();
        let [fig, hal] = ["dana.fig", "dana.hal"];
        for n in [fig, hal] { hold(&pod, n, &Seed::generate()); }
        pod.certify_identities();
        for n in [fig, hal] { certified(&mac, 1, &pod, n, &seed_at(&pod, n)); }
        let at_pod = |name: &str| pod.local_agents().into_iter().find(|w| w.name == name).unwrap();
        let is_in = |n: &Node, name: &str| n.current_state(PLAN).unwrap().unwrap().is_member(name);
        let remove = || mac.current_op(&bob, &json!({ "op": "remove", "current": PLAN, "members": [fig] })).unwrap();
        mac.current_add(&bob, PLAN, &[fig.into()]).unwrap();
        remove();
        std::thread::sleep(Duration::from_millis(5));
        mac.current_add(&bob, PLAN, &[fig.into()]).unwrap();
        hand_on(&mac, &pod);
        std::thread::sleep(Duration::from_millis(5));
        pod.current_add(&at_pod(fig), PLAN, &[hal.into()]).unwrap();
        pod.current_op(&at_pod(fig), &json!({ "op": "leave", "current": PLAN })).unwrap();
        hand_on(&pod, &mac);
        for n in [&mac, &pod] { assert_eq!((is_in(n, fig), is_in(n, hal)), (false, true)); }
        let answer = remove();
        hand_on(&mac, &pod);
        for n in [&mac, &pod] { assert_eq!((is_in(n, fig), is_in(n, hal)), (false, true), "{answer}"); }
        assert!(answer.get("fell").is_none(), "{answer}");
    }
}
