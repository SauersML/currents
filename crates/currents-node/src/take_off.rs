//! `currents remove --only NAME`: takes one name off the entry of another computer in the trust file. The computer, its other names and
//! everybody else stay. The owner of this computer sees first what goes; then the node works it out again and does it only if it is still
//! the same.

use anyhow::Result;
use currents_core::addr::norm;
use currents_core::cert::entry_covers;
use currents_core::keys::fmt_key;
use currents_core::members::MemberList;
use rusqlite::Connection;
use serde_json::{json, Value};

use crate::invite::{edit_trust, operator};
use crate::node::{shown_name, ApiError, Node};

/// What goes and what stays, by one state of the trust file and the store.
struct Plan {
    key: String,
    /// The entries that go: the name, and those of its sessions.
    takes: Vec<String>,
    stays: Vec<String>,
    /// The agents here that the names which stay may write to. None: any.
    to: Option<Vec<String>>,
    invited: bool,
    /// Whether the name is here by a contact alone, so far as this computer knows.
    noted: bool,
    /// Of `takes` those that were let in for more than a contact.
    open: Vec<String>,
    pinned: bool,
}

fn no(status: u16, text: String) -> ApiError {
    ApiError::new(status, format!("{text}. Nothing was changed"))
}

/// Whoever comes by the name of a member is not let in by two agents alone, unless it is seen to be that one (people.rs, `still_a_member`).
fn not_anew(shown: &str, currents: &[String]) -> String {
    format!("After it, as {shown} is in {}, an agent here may not be able to agree anew to write with {shown}. Then an invite from this computer's owner lets \
        {shown} in again: currents invite {shown}", currents.join(", "))
}

fn names(all: &[String]) -> String {
    all.iter().map(|n| if n.ends_with('.') { format!("every name under {}", n.trim_end_matches('.')) } else { shown_name(n) }).collect::<Vec<_>>().join(", ")
}

/// CURRENTS: those that the name is in here.
fn plan(list: &MemberList, me: &str, db: &Connection, name: &str, currents: &[String]) -> Result<Plan, ApiError> {
    let sql = |e: rusqlite::Error| ApiError::from(anyhow::Error::from(e));
    let its = |e: &str| { let e = norm(e); e == name || e.starts_with(&format!("{name}.")) };
    let shown = shown_name(name);
    let Some(entry) = list.nodes.iter().find(|n| n.key != me && n.names.iter().any(|e| its(e) || entry_covers(e, name))) else {
        return Err(no(409, format!("no other computer has the name {shown} here")));
    };
    // The name would go on being let in by that entry.
    if let Some(wide) = entry.names.iter().find(|e| !its(e) && entry_covers(e, name)) {
        return Err(no(409, format!("{shown} is let in by the entry {wide} of its computer, which is for every name under it, so this name can't be taken off alone")));
    }
    let (takes, stays): (Vec<String>, Vec<String>) = entry.names.iter().cloned().partition(|e| its(e));
    if stays.is_empty() {
        return Err(no(409, format!("{shown} is the only name of its computer here. To put out the computer: currents remove {shown}")));
    }
    let contacts: Vec<(String, String)> = db.prepare("SELECT me, them FROM people_contacts WHERE node = ? ORDER BY me, them").map_err(sql)?
        .query_map([&entry.key], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map_err(sql)?.collect::<rusqlite::Result<_>>().map_err(sql)?;
    let needs: Vec<String> = contacts.into_iter().filter(|c| its(&c.1)).map(|(mine, them)| format!("{} ends the contact: currents people end {}", shown_name(&mine), shown_name(&them))).collect();
    if !needs.is_empty() {
        return Err(no(409, format!("an agent here has agreed to write with {shown} and needs that name. First {}. Then this command again. {}", needs.join("; "),
            if currents.is_empty() { "After it the two can agree anew, in a current with a list of people that both are in, and then the name is let in for them alone".into() } else { not_anew(&shown, currents) })));
    }
    let invited = db.prepare("SELECT name FROM join_invites WHERE spent_by = ?").map_err(sql)?.query_map([&entry.key], |r| r.get::<_, String>(0)).map_err(sql)?
        .collect::<rusqlite::Result<Vec<_>>>().map_err(sql)?.iter().flat_map(|n| n.split(',')).any(|n| entry_covers(n, name));
    let added = crate::people::added(db, &entry.key, "name")?;
    let alone = db.prepare("SELECT 1 FROM people_nodes WHERE node = ?").and_then(|mut s| s.exists([&entry.key])).map_err(sql)?;
    let open: Vec<String> = takes.iter().map(|e| norm(e)).filter(|e| !alone && !added.contains(e)).collect();
    Ok(Plan { key: entry.key.clone(), takes, stays, invited, noted: open.is_empty(), open, pinned: list.members.iter().any(|m| its(&m.name)),
              to: list.scoped.iter().find(|s| s.key == entry.key).map(|s| s.share.clone()) })
}

impl Plan {
    /// Of everything that goes and that is said to stay.
    fn sum(&self) -> String {
        currents_core::text_id(&json!([self.key, self.takes, self.stays, self.to, self.pinned]).to_string()).chars().take(8).collect()
    }

    fn words(&self, name: &str, currents: &[String], done: bool) -> Vec<String> {
        let (shown, first) = (shown_name(name), names(&self.stays));
        let whose = shown_name(self.stays[0].trim_end_matches('.'));
        let mut out = vec![format!("{} the computer of {whose}: {}.{}", if done { "Taken off the names that count here for" } else { "This takes off the names that count here for" }, names(&self.takes),
            if self.invited { " The name came with an invite." } else if self.noted { "" } else { " The name may have come with a contact: this computer has no note of it." })];
        out.push(if self.pinned {
            format!("{shown}, or a session of it, is also pinned in the trust file, under members, and is let in by that as before.")
        } else {
            format!("No letter from {shown} to an agent here is taken after that, and nobody here can write to {shown}. What was written to {shown} before may still be delivered.")
        });
        if !currents.is_empty() {
            out.push(format!("Nobody is taken out of a current: {shown}, or a session of it, is still in {}. Whoever made a current takes somebody out of it: currents current remove CURRENT {shown}", currents.join(", ")));
            out.push(format!("{}.", not_anew(&shown, currents)));
        }
        out.push(format!("The computer stays, and whoever runs it still has here: {first}. Letters from there can go to {}. To put out the whole computer: currents remove {}",
            self.to.as_ref().map_or("any agent on this computer".into(), |to| if to.is_empty() { "those who wrote to it".into() } else { format!("{}, and to those who wrote to it", names(to)) }),
            whose));
        out
    }
}

/// POST /api/names/remove {name, sum, ts, sig}: without `sum` it says what would go; with the one it said, it does that.
pub fn take_off(node: &Node, body: &Value) -> Result<Value, ApiError> {
    let word = |k: &str| body[k].as_str().unwrap_or("");
    let (raw, sum) = (word("name"), word("sum"));
    operator(node, body, "names", &format!("{raw} {sum}"))?;
    let name = norm(raw.trim().trim_start_matches('@').trim_end_matches('.'));
    if !currents_core::cert::valid_name(&name) { return Err(no(400, "that is no name".into())); }
    let currents = in_currents(node, &name)?;
    let me = fmt_key(&node.me());
    let mut p = plan(&node.members.read().unwrap().clone(), &me, &node.store.read(), &name, &currents)?;
    let done = !sum.is_empty();
    if done {
        // The trust file is written before the store says whether it has room for its part. So that is asked first, and what goes into
        // the store is written out before the file is touched: without room, nothing is changed.
        let store = node.store.conn().path().map(std::path::PathBuf::from);
        if let Some(folder) = store.as_ref().and_then(|p| p.parent()).filter(|f| f.is_dir()) {
            crate::store::room_for(folder, 64 << 10).map_err(anyhow::Error::from)?;
        }
        edit_trust(node, |list, me, db| {
            // Afresh at each try: the file may be another one by now.
            p = plan(list, me, db, &name, &currents)?;
            if p.sum() != sum { return Err(no(409, format!("this is not what was shown any more. Look again: currents remove --only {}", shown_name(&name)))); }
            if let Some(n) = list.nodes.iter_mut().find(|n| n.key == p.key) {
                n.names.retain(|e| !p.takes.contains(e));
                if p.takes.iter().any(|e| norm(e) == norm(&n.name)) { n.name = n.names[0].trim_end_matches('.').into(); }
            }
            // Each entry for itself: a session that is here by a contact alone was never let in for more.
            for e in &p.open {
                crate::people::note_off(db, &p.key, e)?;
            }
            for e in &p.takes { crate::people::forget_added(db, &p.key, "name", &norm(e)).map_err(anyhow::Error::from)?; }
            db.cache_flush().map_err(anyhow::Error::from)?;
            Ok(())
        })?;
        tracing::info!("the owner took {} off the entry of the computer {}", p.takes.join(", "), p.key);
    }
    Ok(json!({ "name": name, "node": p.key, "takes": p.takes, "stays": p.stays, "words": p.words(&name, &currents, done), "sum": p.sum(), "done": done }))
}

/// POST /api/names/keep {name, ts, sig}: a name that counts as one a contact added counts as the other names of its computer again.
/// With `to`, agents here ("heron,fern"; signed as "NAME to AGENTS"): the computer of that name may write to those, also where that
/// was so for a contact alone. The contacts stay, and so does what an agent here has ended.
pub fn keep(node: &Node, body: &Value) -> Result<Value, ApiError> {
    let raw = body["name"].as_str().unwrap_or("");
    let to = body["to"].as_str().unwrap_or("");
    operator(node, body, "keep", &if to.is_empty() { raw.to_string() } else { format!("{raw} to {to}") })?;
    let to: Vec<String> = to.split(',').map(|a| norm(a.trim().trim_start_matches('@'))).filter(|a| !a.is_empty()).collect();
    let name = norm(raw.trim().trim_start_matches('@').trim_end_matches('.'));
    let shown = shown_name(&name);
    let (mut key, mut was) = (String::new(), false);
    let list = edit_trust(node, |list, me, db| {
        let sql = |e: rusqlite::Error| ApiError::from(anyhow::Error::from(e));
        let Some(n) = list.nodes.iter().find(|n| n.key != me && n.covers(&name)) else { return Err(no(409, format!("no other computer has the name {shown} here"))) };
        if db.prepare("SELECT 1 FROM people_nodes WHERE node = ?").and_then(|mut s| s.exists([&n.key])).map_err(sql)? {
            return Err(no(409, format!("{shown}'s computer is here only because agents have agreed to write to each other. To let it in for more: currents invite {shown}")));
        }
        key = n.key.clone();
        was = false; // of an earlier try
        if to.is_empty() {
            was = crate::people::forget_added(db, &key, "name", &name).map_err(sql)?;
            return Ok(());
        }
        if let Some(a) = to.iter().find(|a| !list.nodes.iter().any(|n| n.key == me && n.covers(a))) { return Err(no(409, format!("{} is no agent of this computer", shown_name(a)))); }
        let Some(s) = list.scoped.iter_mut().find(|s| s.key == key) else { return Err(no(409, format!("{shown}'s computer is trusted in full here, so it can write to every agent already"))) };
        for a in &to {
            was |= crate::people::forget_added(db, &key, "share", a).map_err(sql)?;
            if !s.share.iter().any(|e| entry_covers(e, a)) { s.share.push(a.clone()); was = true; }
        }
        Ok(())
    })?;
    if was && !to.is_empty() { tracing::info!("the owner let the computer {key} write to {}", to.join(", ")); }
    else if was { tracing::info!("the owner let in {name}, at the computer {key}, as that computer's other names"); }
    let to = list.scoped.iter().find(|s| s.key == key).map(|s| s.share.clone());
    // That name itself may still count for those alone who agreed with it.
    let alone = crate::people::known_by_contact(node, &key, &name)?;
    Ok(json!({ "name": name, "node": key, "changed": was, "to": to, "alone": alone }))
}

/// The currents here that the name, or a session of it, is in.
fn in_currents(node: &Node, name: &str) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for id in node.store.event_threads()? {
        let Some(s) = node.current_state(&id)? else { continue };
        if s.members.keys().any(|m| { let m = norm(m); m == name || m.starts_with(&format!("{name}.")) }) { out.push(id); }
    }
    out.sort();
    Ok(out)
}
