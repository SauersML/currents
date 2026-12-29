//! A current holds 200 names, and any member may bring in more. So that the agents of one computer don't take all the places, a node
//! adds only a few of its own to a current made elsewhere; and whoever made a current hears when another computer has brought in more
//! than that, with the one command that takes them out again. Both are for guests: neither is between two computers that trust each other in
//! full, as somebody's own do. Who counts as a member is the fold's alone (`current::fold_adds`), the
//! same for every version: nothing here changes that.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use currents_core::addr::{norm, same};
use currents_core::current::{creator_of, State, MAX_CURRENT_MEMBERS};
use currents_core::keys::{fmt_key, parse_key};
use currents_core::members::{self, Agent, MemberList};

use crate::node::{ApiError, Caller, Node};
use crate::wake::plain;

/// So many names one computer brings into a current that was made elsewhere, before anybody is asked.
pub const FROM_ONE: usize = 8;
/// With fewer places left than this, the maker hears of it once more.
const FEW_LEFT: usize = 40;

/// Whom `remove --of AGENT` takes out: all, those of them that nobody here knows, and the computers (keys of their nodes) they are of.
/// `stay`: who is at home on one of these and on another one, too, and isn't taken out.
pub(crate) struct Out { pub names: Vec<String>, pub unknown: Vec<String>, pub stay: Vec<String>, nodes: BTreeSet<String> }

/// Under these settings stands that the maker of CURRENT was told of NODE, and that it was once more, with few places left.
fn marks(current: &str, node: &str) -> [String; 2] { [format!("places:{current} {node}"), format!("places_last:{current} {node}")] }

/// Who is in a current, by the computer (key of its node) whose add counts, and who wrote that.
struct Brought { state: State, by: HashMap<String, (String, String)> }

impl Node {
    fn brought(&self, current: &str) -> Result<Option<Brought>, ApiError> {
        let Some((state, adds)) = self.state_and_adds(current)?.filter(|(s, _)| s.created) else { return Ok(None) };
        let steps = self.store.event_steps(current)?;
        let from: HashMap<&str, (&str, &str)> = steps.iter().map(|s| (s.0.as_str(), (s.4.as_str(), s.2.as_str()))).collect();
        let by = state.members.keys().filter_map(|m| {
            let (node, who) = from.get(adds.effective.get(m)?.last()?.as_str())?;
            Some((m.clone(), (node.to_string(), who.to_string())))
        }).collect();
        Ok(Some(Brought { state, by }))
    }

    /// Refuses `names` as an add by an agent here when that would be more than FROM_ONE agents of this computer that it brought in itself.
    /// What the current's maker added isn't counted, nor who is at home elsewhere. A guest trusts the inviting computer in full, too, so
    /// it isn't enough that this one trusts the maker's: that one has said in a sync whether this is only a guest there.
    pub(crate) fn leave_places(&self, current: &str, names: &[String], agents: &[Agent]) -> Result<(), ApiError> {
        let Some(maker) = creator_of(current) else { return Ok(()) };
        let here = |n: &str| members::named(agents, n).any(|a| self.is_here(a));
        if here(maker) { return Ok(()) }
        let list = self.members.read().unwrap().clone();
        let mut unsaid = false;
        for home in members::named(agents, maker).flat_map(|a| a.homes.iter()).filter(|h| list.is_node(h) && !list.is_scoped(h)) {
            match self.store.guest_there(&fmt_key(home))? { Some(false) => return Ok(()), Some(true) => {} None => unsaid = true }
        }
        let new: BTreeSet<String> = names.iter().map(|n| norm(n)).filter(|n| here(n)).collect();
        if new.is_empty() { return Ok(()) }
        let Some(b) = self.brought(current)? else { return Ok(()) };
        let new: Vec<&String> = new.iter().filter(|n| !b.state.is_member(n)).collect();
        let me = fmt_key(&self.me());
        let there = b.by.iter().filter(|(m, (node, _))| *node == me && here(m)).count();
        if new.is_empty() || there + new.len() <= FROM_ONE { return Ok(()) }
        let hint = if unsaid { format!(" If {maker}'s computer is your own and trusts this one in full, there is no such limit: try again once the two have synced.") } else {
            " Only computers of one's own that trust each other in full, joined with an invite made with --full, have no such limit.".into() };
        Err(ApiError::new(403, format!("nobody was added: {current} was made by {maker}, and of the agents on one computer at most {FROM_ONE} go in from there, so that \
            there is room for others. {there} {} in that way, and this would be {} more.{hint} A member on another computer where they are known can add them. \
            {maker} can add them, as many as they like: currents current add {current} {}",
            if there == 1 { "is" } else { "are" }, new.len(), new.iter().map(|n| format!("@{n}")).collect::<Vec<_>>().join(" "))))
    }

    /// The names in a current that belong to the computers `nodes`, taken together: those at home there and nowhere else, and those brought
    /// in from there that nobody here knows.
    fn names_of(&self, b: &Brought, nodes: &BTreeSet<String>, agents: &[Agent]) -> Vec<String> {
        b.state.members.keys().filter(|m| b.state.creator.as_ref() != Some(*m)).filter(|m| {
            let mut known = members::named(agents, m).peekable();
            if known.peek().is_none() { return b.by.get(*m).is_some_and(|(by, _)| nodes.contains(by)) }
            known.all(|a| !a.homes.is_empty() && a.homes.iter().all(|h| nodes.contains(&fmt_key(h))))
        }).cloned().collect()
    }

    /// Whether `node` is this computer or one trusted in full, unless it has said that this one is only a guest there.
    fn one_of_ours(&self, node: &str, list: &MemberList) -> Result<bool, ApiError> {
        let Ok(k) = parse_key(node) else { return Ok(false) };
        Ok(k == self.me() || (list.is_node(&k) && !list.is_scoped(&k) && self.store.guest_there(node)? != Some(true)))
    }

    /// Whom `remove --of AGENT` takes out: AGENT, and the names of its computers in there.
    pub(crate) fn all_of(&self, current: &str, agent: &str) -> Result<Out, ApiError> {
        let agent = agent.trim_start_matches('@');
        let none = || ApiError::new(404, format!("nobody was removed: {agent} is not in {current}, and brought nobody in"));
        let (list, agents) = (self.members.read().unwrap().clone(), self.agents());
        let b = self.brought(current)?.ok_or_else(none)?;
        let mut nodes: BTreeSet<String> = b.by.values().filter(|(_, who)| same(who, agent)).map(|(node, _)| node.clone()).collect();
        // Also of one who has left since, with those that it brought in still there.
        if !nodes.is_empty() || b.state.is_member(agent) { nodes.extend(members::named(&agents, agent).flat_map(|a| a.homes.iter().map(fmt_key))); }
        for n in &nodes {
            if self.one_of_ours(n, &list)? {
                return Err(ApiError::new(400, format!("nobody was removed: {agent} is on a computer of your own. Name whom you mean: currents current remove {current} @NAME")));
            }
        }
        let mut out: BTreeSet<String> = self.names_of(&b, &nodes, &agents).into_iter().collect();
        if b.state.is_member(agent) { out.insert(norm(agent)); }
        if out.is_empty() { return Err(none()) }
        let stay = b.state.members.keys().filter(|m| !out.contains(*m) && b.state.creator.as_ref() != Some(*m)
            && members::named(&agents, m).any(|a| a.homes.iter().any(|h| nodes.contains(&fmt_key(h))))).cloned().collect();
        let names: Vec<String> = out.into_iter().collect();
        Ok(Out { stay, unknown: names.iter().filter(|m| members::named(&agents, m).next().is_none()).cloned().collect(), names, nodes })
    }

    /// They were taken out: if their computer brings in as many again, the maker hears of it again.
    pub(crate) fn places_again(&self, current: &str, out: &Out) -> Result<(), ApiError> {
        Ok(self.store.forget_settings(&out.nodes.iter().flat_map(|n| marks(current, n)).collect::<Vec<_>>())?)
    }

    /// Tells `who`, quietly, of each other computer that has brought more than FROM_ONE names of its own into a current that `who` made:
    /// once, and once more when few places are left.
    pub(crate) fn tell_places(&self, who: &Caller, currents: &[String]) -> Result<(), ApiError> {
        let mine: Vec<&String> = currents.iter().filter(|c| creator_of(c).is_some_and(|m| same(m, &who.name))).collect();
        if mine.is_empty() { return Ok(()) }
        let (list, agents) = (self.members.read().unwrap().clone(), self.agents());
        for current in mine {
            let Some(b) = self.brought(current)?.filter(|b| b.state.members.len() > FROM_ONE) else { continue };
            // By computer, who wrote its adds: that is whom the command names.
            let mut writers: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
            for (node, by) in b.by.values() { writers.entry(node).or_default().insert(by); }
            let left = MAX_CURRENT_MEMBERS.saturating_sub(b.state.members.len());
            for (node, by) in writers {
                if self.one_of_ours(node, &list)? { continue }
                let Some(agent) = by.iter().find(|n| b.state.is_member(n)).or(by.first()).filter(|n| plain(n)) else { continue };
                // Its sessions can be at home on another computer of theirs, too.
                let mut nodes = BTreeSet::from([node.to_string()]);
                for h in members::named(&agents, agent).flat_map(|a| a.homes.iter().map(fmt_key)) { if !self.one_of_ours(&h, &list)? { nodes.insert(h); } }
                let its = self.names_of(&b, &nodes, &agents);
                let brought = its.iter().filter(|m| b.by.get(*m).is_some_and(|(n, _)| n == node)).count();
                if brought <= FROM_ONE { continue }
                let mut keys = marks(current, node).to_vec();
                if left >= FEW_LEFT { keys.pop(); }
                if self.store.has_setting(&keys[keys.len() - 1])? { continue }
                let (place, arg) = if plain(current) { (current.as_str(), current.as_str()) }
                    else { ("a current of yours whose name is not shown here (currents list has it)", "CURRENT") };
                // One of these that has no answer, as where AGENT is on a computer of one's own, too, doesn't keep back the others.
                let all = match self.all_of(current, agent) {
                    Ok(out) => out.names.len(),
                    Err(e) => { tracing::warn!("places in {current}: {}", e.message); continue }
                };
                let too = if b.state.is_member(agent) { format!(", {agent} too") } else { String::new() };
                let text = format!("{agent}'s computer has brought {brought} names into {place} that are at home there or not known here. {} If that is right for you, there is nothing to do. \
                    To take out all {all} of that computer{too}: currents current remove {arg} --of {agent} (it shows them first, and removes nobody without --yes)",
                    if left == 0 { format!("It is full: a current holds {MAX_CURRENT_MEMBERS}.") } else { format!("A current holds {MAX_CURRENT_MEMBERS}, and there is room for {left} more.") });
                if let Some(n) = self.store.notice_once(&fmt_key(&self.me()), &who.name, &who.key, crate::guest::GUESTS_THREAD, &text, &keys)? {
                    let _ = self.events.send(n.id);
                }
            }
        }
        Ok(())
    }
}
