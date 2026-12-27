//! Currents: the connection between those in it. Every thread is one: a plain thread name is an open current,
//! `creator/name` is a current its creator made (open or private), and `dm:a+b` is the private current of two agents. A
//! current's facts travel inside message bodies as a signed `meta` object (covered by the sender's digest): membership
//! events, mentions, replies and key grants. Nodes never enforce membership; each folds the events it can read into the
//! state below, the same way everywhere.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{anyhow, bail, ensure, Result};
use serde::{Deserialize, Serialize};

use crate::addr::norm;

/// Most key grants one message carries, and most mentions.
pub const MAX_GRANTS: usize = 1000;
pub const MAX_MENTIONS: usize = 32;
pub const MAX_META: usize = 256 * 1024;
pub const MAX_TOPIC: usize = 300;
pub const MAX_CURRENT_MEMBERS: usize = 200;
/// In `ext` of the creator's Remove: the ids of the adds, by those who go, that its node had then. Of nobody else: whoever
/// leaves could throw out with it those whom it had added.
pub const KNOWN_ADDS: &str = "known_adds";
/// Beside it: the ids of the topics. v0.5.9 writes the adds alone, and says nothing of topics with that.
pub const KNOWN_TOPICS: &str = "known_topics";
/// Most of them: far more than there are, and well below MAX_META.
pub const MAX_KNOWN_ADDS: usize = 2000;
/// In `ext` of a change of members: the ids of the events that its node had then and that are dated too far ahead for it to
/// be dated after them. It comes after those all the same.
pub const AFTER: &str = "after";
pub const MAX_AFTER: usize = 1000;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum History {
    /// A member who joins can read the current's earlier messages (the adder sends key grants).
    #[default]
    #[serde(rename = "full")]
    Full,
    /// Only what is sent after joining.
    #[serde(rename = "since-join")]
    SinceJoin,
}

/// In `ext` of an add or a create: for each name it brings in, the key that is meant and then the computers
/// it was at, as {"fig": [key, computer, ...]}. What was written before a key came goes by this (`late.rs` of the node); an add
/// without it, by a version before 0.5.10, says nothing of it.
pub const MEANS: &str = "means";

impl History {
    pub fn as_str(&self) -> &'static str {
        match self {
            History::Full => "full",
            History::SinceJoin => "since-join",
        }
    }
}

/// A membership event, carried in the meta of a message in a current.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum Event {
    Create {
        #[serde(default)]
        private: bool,
        #[serde(default)]
        history: History,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        topic: String,
        /// Members besides the creator.
        #[serde(default)]
        members: Vec<String>,
    },
    Add { members: Vec<String> },
    Leave {},
    Remove { members: Vec<String> },
    Topic { topic: String },
    /// The creator's word on its members' keys and home nodes, for hosts that do not trust those nodes: such a host
    /// accepts mail in this current (and nowhere else) written by a listed node for its listed agent. The latest vouch
    /// replaces earlier ones; membership still comes from the other events.
    Vouch { members: Vec<VouchEntry> },
}

/// One vouched member: its name, sub and key, and the nodes that write for it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct VouchEntry {
    pub name: String,
    pub sub: String,
    pub key: String,
    pub nodes: Vec<String>,
}

/// Most nodes one vouched member lists.
pub const MAX_VOUCH_NODES: usize = 8;

impl Event {
    /// Names this event brings into the current (they receive the event itself).
    pub fn added(&self) -> &[String] {
        match self {
            Event::Create { members, .. } | Event::Add { members } => members,
            _ => &[],
        }
    }

    fn rank(&self) -> u8 {
        match self {
            Event::Create { .. } => 0,
            Event::Add { .. } | Event::Topic { .. } | Event::Vouch { .. } => 1,
            Event::Leave {} | Event::Remove { .. } => 2,
        }
    }
}

/// One re-wrapped content key: the envelope it opens and the key (b64url, 32 bytes).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct GrantItem {
    pub env: String,
    pub ck: String,
}

/// The signed fields of a current of a message body. Absent fields stay out of the JSON.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct Meta {
    /// The current this message was posted in (equal to the envelope's thread).
    /// Signed as "room", the word for it before Currents had this name.
    #[serde(rename = "room", default, skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<String>,
    /// Envelope id of the message this one answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<Event>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grant: Vec<GrantItem>,
    /// A receipt: the recipient's signed word that message `of` reached its node or was shown to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<Receipt>,
    /// The sender's consent (true) or its withdrawal (false) to show its mail on its node owners' read-only view.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_consent: Option<bool>,
    /// Additive signed fields: covered by the sender's digest like the rest of meta, and keys a reader does not know
    /// are ignored, so a later release adds a field here without a new envelope version.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub ext: std::collections::BTreeMap<String, serde_json::Value>,
}

/// What a receipt says: `delivered` (the message reached the recipient's node) or `read` (it was shown to the
/// recipient: read or fetched by it, or pushed into its host's turn), and when.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub of: String,
    pub kind: String,
    pub at: String,
}

impl Meta {
    pub fn is_empty(&self) -> bool {
        *self == Meta::default()
    }

    /// `KNOWN_ADDS`, if this is a Remove that says so (one by an older node does not).
    pub fn known_adds(&self) -> Option<BTreeSet<String>> {
        let ids = self.ext.get(KNOWN_ADDS).filter(|_| matches!(self.event, Some(Event::Remove { .. })))?.as_array()?;
        Some(ids.iter().filter_map(|i| i.as_str().map(String::from)).collect())
    }

    /// `KNOWN_TOPICS`, if this is a Remove that says so.
    pub fn known_topics(&self) -> Option<BTreeSet<String>> {
        let ids = self.ext.get(KNOWN_TOPICS).filter(|_| matches!(self.event, Some(Event::Remove { .. })))?.as_array()?;
        Some(ids.iter().filter_map(|i| i.as_str().map(String::from)).collect())
    }

    /// `MEANS`, of an add or a create: what it says of `name`.
    pub fn means(&self, name: &str) -> Option<Vec<String>> {
        let name = norm(name);
        if !self.event.as_ref()?.added().iter().any(|m| norm(m) == name) { return None }
        let of: Vec<_> = self.ext.get(MEANS)?.as_object()?.iter().filter(|(n, _)| norm(n) == name).collect();
        let [(_, keys)] = of[..] else { return None };
        let keys: Vec<String> = keys.as_array()?.iter().map(|k| k.as_str().map(String::from)).collect::<Option<_>>()?;
        (2..=MAX_VOUCH_NODES + 1).contains(&keys.len()).then_some(keys)
    }

    /// `AFTER`, of any event but a vouch.
    pub fn after(&self) -> Vec<String> {
        let ids = self.ext.get(AFTER).filter(|_| !matches!(self.event, None | Some(Event::Vouch { .. }))).and_then(|v| v.as_array());
        ids.into_iter().flatten().take(MAX_AFTER).filter_map(|i| i.as_str().map(String::from)).collect()
    }

    /// Parse and bound a meta string (the exact bytes the sender signed). Empty: no meta.
    pub fn parse(raw: &str) -> Result<Meta> {
        Self::read(raw, true)
    }

    /// `parse` for what is in the store, where it came through `parse`: the keys in a vouch, thousands of them, are not checked
    /// again each time that somebody looks at the current.
    pub fn stored(raw: &str) -> Result<Meta> {
        Self::read(raw, false)
    }

    fn read(raw: &str, keys: bool) -> Result<Meta> {
        if raw.is_empty() {
            return Ok(Meta::default());
        }
        ensure!(raw.len() <= MAX_META, "meta is over {MAX_META} bytes");
        let m: Meta = serde_json::from_str(raw).map_err(|e| anyhow!("invalid meta: {e}"))?;
        ensure!(!m.is_empty(), "empty meta must be omitted");
        if let Some(r) = &m.current {
            ensure!(valid_current_id(r), "invalid id of a current");
        }
        ensure!(m.mentions.len() <= MAX_MENTIONS && m.mentions.iter().all(|n| crate::cert::valid_name(n)), "invalid mentions");
        if let Some(r) = &m.reply_to {
            ensure!(crate::envelope::is_id(r), "reply_to must be an envelope id");
        }
        if let Some(r) = &m.receipt {
            ensure!(crate::envelope::is_id(&r.of), "a receipt names an envelope id");
            ensure!(r.kind == "delivered" || r.kind == "read", "a receipt is delivered or read");
            ensure!(crate::parse_ts(&r.at).is_some(), "a receipt has a time");
        }
        let special = usize::from(m.receipt.is_some()) + usize::from(m.ui_consent.is_some());
        ensure!(special == 0 || (special == 1 && m.current.is_none() && m.event.is_none() && m.grant.is_empty()
                                 && m.reply_to.is_none() && m.mentions.is_empty()),
                "a receipt or a consent is a message of its own");
        ensure!(m.ext.keys().all(|k| !k.is_empty() && k.len() <= 64 && k.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')),
                "ext keys are lowercase names");
        ensure!(m.grant.len() <= MAX_GRANTS, "at most {MAX_GRANTS} key grants per message");
        for g in &m.grant {
            ensure!(crate::envelope::is_id(&g.env), "grant names an invalid envelope id");
            ensure!(crate::b64u_decode(&g.ck).is_some_and(|k| k.len() == 32), "grant key must be 32 bytes");
        }
        if let Some(e) = &m.event {
            ensure!(m.current.is_some() && m.grant.is_empty(), "a membership event belongs to a post in a current");
            let names = match e {
                Event::Create { members, topic, .. } => {
                    ensure!(topic.chars().count() <= MAX_TOPIC, "topic is too long");
                    members.as_slice()
                }
                Event::Add { members } | Event::Remove { members } => {
                    ensure!(!members.is_empty(), "name at least one member");
                    members.as_slice()
                }
                Event::Topic { topic } => {
                    ensure!(topic.chars().count() <= MAX_TOPIC, "topic is too long");
                    &[]
                }
                Event::Leave {} => &[],
                Event::Vouch { members } => {
                    ensure!(members.len() <= MAX_CURRENT_MEMBERS, "invalid member names");
                    for v in members.iter().filter(|_| keys) {
                        ensure!(crate::cert::valid_name(&v.name), "invalid member names");
                        ensure!(crate::cert::valid_sub(&v.sub), "invalid vouched sub");
                        ensure!(crate::keys::parse_key(&v.key).is_ok(), "invalid vouched key");
                        ensure!((1..=MAX_VOUCH_NODES).contains(&v.nodes.len())
                                && v.nodes.iter().all(|n| crate::keys::parse_key(n).is_ok()), "invalid vouched nodes");
                    }
                    &[]
                }
            };
            ensure!(names.len() <= MAX_CURRENT_MEMBERS && names.iter().all(|n| crate::cert::valid_name(n)), "invalid member names");
        }
        Ok(m)
    }
}

/// A current's id: a thread name (open current), `creator/name`, or a DM id.
pub fn valid_current_id(id: &str) -> bool {
    !id.is_empty() && id.chars().count() <= 100 && !id.chars().any(|c| c.is_control())
}

/// The DM current of two agents; the same whichever of them asks.
pub fn dm_id(a: &str, b: &str) -> String {
    let (a, b) = (norm(a), norm(b));
    let (x, y) = if a <= b { (a, b) } else { (b, a) };
    format!("dm:{x}+{y}")
}

pub fn dm_pair(id: &str) -> Option<(String, String)> {
    let (a, b) = id.strip_prefix("dm:")?.split_once('+')?;
    (crate::cert::valid_name(a) && crate::cert::valid_name(b) && dm_id(a, b) == id).then(|| (a.to_string(), b.to_string()))
}

/// Whether a letter from FROM to TO is between the two agents of the DM `id`, and for no one else.
pub fn between_the_two(id: &str, from: &str, to: &str) -> bool {
    dm_pair(id).is_some_and(|(a, b)| {
        let named: BTreeSet<String> = crate::addr::items(to).collect();
        !named.is_empty() && named.into_iter().chain([norm(from)]).collect::<BTreeSet<_>>() == BTreeSet::from([a, b])
    })
}

/// The creator part of `creator/name`.
pub fn creator_of(id: &str) -> Option<&str> {
    let (c, name) = id.split_once('/')?;
    (crate::cert::valid_name(c) && crate::cert::valid_name(name)).then_some(c)
}

/// `to` of a post in a current that is not a DM: it addresses no agent, so only mentions wake anyone.
pub fn current_to(id: &str) -> String {
    if id.chars().all(|c| c.is_ascii_alphanumeric() || "._:/+-@".contains(c)) && id.len() <= 100 {
        format!("room:{id}")
    } else {
        "room:".into()
    }
}

/// The words that call everyone in a current, after an @; no agent is meant by them. "room" is the older one.
pub const CALLS: [&str; 2] = ["current", "room"];

/// Whether the text makes a call to the whole current: "@current" or "@room" (any case) at the
/// start of a line, after spaces or tabs, and not the start of a longer name. Written anywhere else ("no need to
/// @current for this") it calls nobody.
pub fn current_call(text: &str) -> bool {
    let name_char = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-';
    text.lines().any(|line| {
        let l = line.trim_start_matches([' ', '\t']);
        let Some(l) = l.strip_prefix('@') else { return false };
        let word: String = l.chars().take_while(|c| name_char(*c)).collect();
        CALLS.contains(&word.trim_end_matches(['.', '-']).to_ascii_lowercase().as_str())
    })
}

/// The mentions of a post with a call to the whole current: the names written directly, then the current's members but
/// the sender, up to MAX_MENTIONS. The words in `CALLS` are never names.
pub fn expand_current_call(direct: Vec<String>, members: &[String], sender: &str) -> Vec<String> {
    let sender = sender.to_lowercase();
    let mut all: Vec<String> = direct.into_iter().filter(|n| !CALLS.contains(&n.as_str())).collect();
    for n in members.iter().map(|n| n.to_lowercase()) {
        if all.len() >= MAX_MENTIONS {
            break;
        }
        if CALLS.contains(&n.as_str()) || n == sender || all.contains(&n) || !crate::cert::valid_name(&n) {
            continue;
        }
        all.push(n);
    }
    all
}

/// The names in the mentions of a post in a current not written in its text ("current_mentions" in message JSON): those
/// a call to the whole current added, and any a sender listed in raw fields. A harness tells them from names written
/// directly. Read from the signed text and mentions, compared case-insensitively; nothing extra goes on the wire.
pub fn current_mentions(meta: &Meta, text: &str) -> Vec<String> {
    if meta.current.is_none() {
        return Vec::new();
    }
    let written = mentions_in(text);
    meta.mentions.iter().filter(|n| !written.contains(&crate::addr::norm(n))).cloned().collect()
}

/// `@name` mentions in text, normalized, at most MAX_MENTIONS.
pub fn mentions_in(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '@' && (i == 0 || !(word(chars[i - 1]) || chars[i - 1] == '@')) {
            let mut j = i + 1;
            while j < chars.len() && (word(chars[j]) || chars[j] == '.' || chars[j] == '-') {
                j += 1;
            }
            let name: String = chars[i + 1..j].iter().collect::<String>().trim_end_matches(['.', '-']).to_lowercase();
            if crate::cert::valid_name(&name) && !out.contains(&name) && out.len() < MAX_MENTIONS {
                out.push(name);
            }
            i = j;
        } else {
            i += 1;
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Open,
    Private,
    Dm,
}

/// What a node knows of a current from the events it can read.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct State {
    pub id: String,
    pub kind: Kind,
    pub creator: Option<String>,
    pub history: History,
    pub topic: String,
    /// Current members (normalized name) and when each (last) joined.
    pub members: BTreeMap<String, String>,
    /// Earlier members who left or were removed.
    pub former: BTreeSet<String>,
    /// Whether a create event was seen (namespaced currents exist only after one).
    pub created: bool,
}

impl State {
    pub fn is_member(&self, name: &str) -> bool {
        self.members.contains_key(&norm(name))
    }

    pub fn private(&self) -> bool {
        self.kind != Kind::Open
    }
}

/// One readable event: (envelope id, ts, sender, event). `known`, of the creator's Remove: what its node knew of what those
/// who go had done here, their adds and topics by id: `Meta::known_adds`, or what else tells it (`Node::known_then`). `after`: `Meta::after`.
#[derive(Clone, Copy)]
pub struct Folded<'a> {
    pub id: &'a str,
    pub ts: &'a str,
    pub from: &'a str,
    pub event: &'a Event,
    pub known: Option<&'a BTreeSet<String>>,
    pub after: &'a [String],
}

/// The order in which events count: by their dates, at the same date a leave or remove after an add, and each after those
/// that it names itself (`AFTER`), as far as they are here. So a removal counts against what its writer knew, also where that
/// is dated days ahead.
fn in_order(events: &mut [Folded<'_>]) {
    events.sort_by(|x, y| (x.ts, x.event.rank(), x.id).cmp(&(y.ts, y.event.rank(), y.id)));
    if events.iter().all(|e| e.after.is_empty()) { return }
    let at: BTreeMap<&str, usize> = events.iter().enumerate().map(|(i, e)| (e.id, i)).collect();
    // How many of those that it names are still to come, and who waits for each. All is looked at once, however much is named.
    let mut open = vec![0; events.len()];
    let mut waiting: Vec<Vec<usize>> = vec![Vec::new(); events.len()];
    for (i, e) in events.iter().enumerate() {
        for j in e.after.iter().filter_map(|a| at.get(a.as_str())).collect::<BTreeSet<_>>() {
            waiting[*j].push(i);
            open[i] += 1;
        }
    }
    let mut out = Vec::with_capacity(events.len());
    for i in 0..events.len() {
        if open[i] > 0 { continue }
        let mut next = vec![i];
        while let Some(i_now) = next.pop() {
            out.push(events[i_now]);
            for k in waiting[i_now].iter().rev() {
                open[*k] -= 1;
                if open[*k] == 0 && *k < i { next.push(*k); }
            }
        }
    }
    // An id is the hash of what names the others, so no two name each other and none is left.
    if out.len() < events.len() { return }
    events.copy_from_slice(&out);
}

/// Fold a current's events in their order (`in_order`).
/// Unauthorized events are skipped: any member adds (anyone, in an open current), a member leaves, the creator
/// removes others, a member sets the topic.
///
/// The date of an event is its writer's word, and one can come late. So an add or a topic counts no more once the creator has
/// removed who wrote it and did not know of it then (`Folded::known`), whenever it comes and in whatever order. If that one is
/// added again, its adds count from then on: it could add the same anew.
///
/// An add can stand later than its date, as it waits for its writer or for what it names. It undoes no removal and no leave that
/// came after it: one that stands after the add's own place, or that is dated no earlier than the add and isn't named by it.
pub fn fold(id: &str, events: &mut [Folded<'_>]) -> State {
    fold_until(id, events, None)
}

/// The adds that count, as `fold_adds` finds them: for each normalized member, `effective` holds the envelope ids
/// that transitioned it from non-member to member (in fold order), and `stay` holds every authorized,
/// non-voided Create/Add naming it during its current stay (starting with its last effective add).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FoldAdds {
    pub effective: BTreeMap<String, Vec<String>>,
    pub stay: BTreeMap<String, Vec<String>>,
}

/// The same as it was at the time `until`. All events are given: the later ones say which of the earlier count.
pub fn fold_until(id: &str, events: &mut [Folded<'_>], until: Option<&str>) -> State {
    fold_with(id, events, until, &|_| false, &|_| false)
}

/// The same with two questions about an event, by its id.
/// - `found`: a removal that does not say itself what was known, this node found it out. Such a list lets nothing count that the
///   next removal with a list of its own leaves out, as v0.5.9 asks that one alone.
/// - `inside`: an add or a topic that counts only if its writer is a member then, in an open current too.
pub fn fold_with(id: &str, events: &mut [Folded<'_>], until: Option<&str>, found: &dyn Fn(&str) -> bool, inside: &dyn Fn(&str) -> bool) -> State {
    fold_adds(id, events, until, found, inside).0
}

/// `fold_with`, together with the effective and current-stay Create/Add envelope ids for each member.
pub fn fold_adds(id: &str, events: &mut [Folded<'_>], until: Option<&str>, found: &dyn Fn(&str) -> bool, inside: &dyn Fn(&str) -> bool) -> (State, FoldAdds) {
    if let Some((a, b)) = dm_pair(id) {
        let members = [(a, String::new()), (b, String::new())].into_iter().collect();
        return (State { id: id.into(), kind: Kind::Dm, creator: None, history: History::Full, topic: String::new(),
                        members, former: BTreeSet::new(), created: true }, FoldAdds::default());
    }
    let creator = creator_of(id).map(norm);
    let mut s = State { id: id.into(), kind: Kind::Open, creator: creator.clone(), history: History::Full,
                        topic: String::new(), members: BTreeMap::new(), former: BTreeSet::new(), created: creator.is_none() };
    let mut adds = FoldAdds::default();
    in_order(events);
    // By name, the creator's removals of it: where each stands, and what was known. All, and those that say it themselves.
    let mut removed: [BTreeMap<String, Vec<(usize, &BTreeSet<String>)>>; 2] = Default::default();
    for (at, e) in events.iter().enumerate() {
        let (Some(known), Event::Remove { members }) = (e.known, e.event) else { continue };
        let from = norm(e.from);
        if creator.as_ref() != Some(&from) { continue }
        for m in members.iter().map(|m| norm(m)).filter(|m| *m != from).collect::<BTreeSet<_>>() {
            if !found(e.id) { removed[1].entry(m.clone()).or_default().push((at, known)); }
            removed[0].entry(m).or_default().push((at, known));
        }
    }
    // Whether `e`, taken to stand at `at`, was known when its writer was removed after that: the creator's next removal decides.
    // Whoever leaves takes only itself out. What it dates before that counts until the creator removes it.
    let counts = |e: &Folded, at: usize| removed.iter().all(|removed| {
        let next = removed.get(&norm(e.from)).and_then(|r| r.get(r.partition_point(|(then, _)| *then <= at)));
        next.is_none_or(|(_, known)| known.contains(e.id))
    });
    // By writer, adds that count once it is added again, and where they stand.
    let mut waiting: BTreeMap<String, Vec<(usize, &Folded)>> = BTreeMap::new();
    // Of each whom the creator removed or who left, in there then or not: where the last of these stands, and all by date and id.
    let mut gone: BTreeMap<String, (usize, BTreeSet<(&str, &str)>)> = BTreeMap::new();
    for (at, e) in events.iter().enumerate() {
        if until.is_some_and(|t| e.ts > t) { continue }
        let from = norm(e.from);
        let member = s.members.contains_key(&from);
        let may_write = member || s.kind == Kind::Open;
        match e.event {
            Event::Create { private, history, topic, members } => {
                if s.created || creator.as_deref() != Some(from.as_str()) {
                    continue;
                }
                s.created = true;
                s.kind = if *private { Kind::Private } else { Kind::Open };
                s.history = *history;
                s.topic.clone_from(topic);
                for m in std::iter::once(&from).chain(members.iter()) {
                    let m = norm(m);
                    if !s.members.contains_key(&m) {
                        adds.effective.entry(m.clone()).or_default().push(e.id.to_string());
                        adds.stay.insert(m.clone(), vec![e.id.to_string()]);
                        s.members.insert(m, e.ts.to_string());
                    }
                }
            }
            _ if !s.created => {}
            Event::Add { .. } => {
                if !may_write || (!member && inside(e.id)) {
                    continue;
                }
                let mut todo = vec![(at, e)];
                while let Some((own, add)) = todo.pop() {
                    if !counts(add, at) {
                        waiting.entry(norm(add.from)).or_default().push((own, add));
                        continue;
                    }
                    for m in add.event.added().iter().map(|m| norm(m)) {
                        if gone.get(&m).is_some_and(|(last, all)| *last > own || all.range((add.ts, "")..).any(|(_, id)| !add.after.iter().any(|a| a == id))) { continue }
                        s.former.remove(&m);
                        if !s.members.contains_key(&m) {
                            todo.extend(waiting.remove(&m).unwrap_or_default());
                            adds.effective.entry(m.clone()).or_default().push(add.id.to_string());
                            adds.stay.insert(m.clone(), vec![add.id.to_string()]);
                            s.members.insert(m, e.ts.to_string());
                        } else {
                            let list = adds.stay.entry(m).or_default();
                            if list.last().is_none_or(|id| id != add.id) { list.push(add.id.to_string()); } // an add that names somebody twice
                        }
                    }
                }
            }
            Event::Leave {} => {
                let went = gone.entry(from.clone()).or_default();
                went.0 = at;
                went.1.insert((e.ts, e.id));
                if s.members.remove(&from).is_some() {
                    adds.stay.remove(&from);
                    s.former.insert(from);
                }
            }
            Event::Remove { members } => {
                for m in members {
                    let m = norm(m);
                    if m != from && s.creator.as_deref() != Some(from.as_str()) { continue }
                    let went = gone.entry(m.clone()).or_default();
                    went.0 = at;
                    went.1.insert((e.ts, e.id));
                    if s.members.remove(&m).is_some() {
                        adds.stay.remove(&m);
                        s.former.insert(m);
                    }
                }
            }
            Event::Topic { topic } => {
                if may_write && (member || !inside(e.id)) && counts(e, at) {
                    s.topic.clone_from(topic);
                }
            }
            // Read by the node (`vouched`), not part of membership.
            Event::Vouch { .. } => {}
        }
    }
    (s, adds)
}

/// Whether NAMES still fit into the current. The limit is that of a vouch, one letter with
/// the key and nodes of every member: above it, nobody hears who was added or removed (a plain thread has no creator who vouches, so no limit). A current that is larger
/// already (made by an older node, or two adds at once) takes nobody new, and everything else goes on in it.
pub fn fits(state: &State, names: &[String]) -> Result<()> {
    let State { id, members, creator, .. } = state;
    let new: BTreeSet<String> = names.iter().map(|n| norm(n)).filter(|n| !members.contains_key(n)).collect();
    let (now, max) = (members.len(), MAX_CURRENT_MEMBERS);
    if creator.is_none() || new.is_empty() || now + new.len() <= max {
        return Ok(());
    }
    let room = match max.saturating_sub(now) {
        0 => "no room for anybody else".to_string(),
        left => format!("room for {left} more, not for {}", new.len()),
    };
    bail!("{id} has {now} members and a current holds at most {max}: {room}. Nobody was added")
}

/// Who a new post in a current goes to. `state`: the current as this node folds it (None: no events here). Returns
/// (private, member names to wrap to; None means every member key of the network).
pub fn plan(id: &str, state: Option<&State>, from: &str, event: Option<&Event>) -> Result<(bool, Option<Vec<String>>)> {
    ensure!(valid_current_id(id), "invalid id of a current");
    if let Some((a, b)) = dm_pair(id) {
        ensure!(event.is_none(), "a DM has no membership events");
        ensure!(norm(from) == a || norm(from) == b, "this DM belongs to {a} and {b}");
        return Ok((true, Some(vec![a, b])));
    }
    if id.starts_with("dm:") {
        bail!("a DM id is dm:NAME+NAME, sorted and in lower case");
    }
    let from_n = norm(from);
    if let Some(Event::Create { private, members, .. }) = event {
        let creator = creator_of(id).ok_or_else(|| anyhow!("a new current is named CREATOR/NAME"))?;
        ensure!(norm(creator) == from_n, "only {creator} can create {id}");
        ensure!(state.is_none_or(|s| !s.created), "{id} already exists");
        let mut names: Vec<String> = std::iter::once(from_n).chain(members.iter().map(|m| norm(m))).collect();
        names.sort();
        names.dedup();
        ensure!(names.len() <= MAX_CURRENT_MEMBERS, "a current holds at most {MAX_CURRENT_MEMBERS} members, you included, and this one \
                would have {}. Nothing was created", names.len());
        return Ok((*private, private.then_some(names)));
    }
    let state = match state {
        Some(s) if s.created => s,
        _ if creator_of(id).is_some() => bail!("no current {id} here (private currents are invite-only)"),
        _ if id.contains('/') => bail!("a current is named CREATOR/NAME with letters, digits, dots, underscores or hyphens"),
        // A plain thread: an open current that needs no create event.
        _ => return Ok((false, None)),
    };
    if let Some(Event::Vouch { .. }) = event {
        ensure!(state.creator.as_deref() == Some(from_n.as_str()), "only the current's creator vouches for its members");
    }
    if state.private() {
        ensure!(state.is_member(from), "you are not a member of {id}");
    }
    if let Some(Event::Add { members }) = event {
        fits(state, members)?;
    }
    if !state.private() {
        return Ok((false, None));
    }
    if let Some(Event::Remove { members }) = event {
        let creator = state.creator.as_deref() == Some(from_n.as_str());
        ensure!(creator || members.iter().all(|m| norm(m) == from_n), "only the creator removes others; use leave");
    }
    let mut names: Vec<String> = state.members.keys().cloned().collect();
    if let Some(e) = event {
        names.extend(e.added().iter().map(|m| norm(m)));
    }
    names.sort();
    names.dedup();
    Ok((true, Some(names)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev<'a>(id: &'a str, ts: &'a str, from: &'a str, event: &'a Event) -> Folded<'a> {
        Folded { id, ts, from, event, known: None, after: &[] }
    }

    #[test]
    fn dm_ids_are_symmetric() {
        assert_eq!(dm_id("dana", "Ops.Bob"), dm_id("ops.bob", "DANA"));
        assert_eq!(dm_id("b", "a"), "dm:a+b");
        assert_eq!(dm_pair("dm:a+b"), Some(("a".into(), "b".into())));
        assert_eq!(dm_pair("dm:b+a"), None);
        assert!(current_to("dana/plan") == "room:dana/plan" && current_to("a b") == "room:");
    }

    #[test]
    fn current_calls() {
        // The six example texts from #31: line start, later line, indented, mid-sentence, beside a real name, capitals.
        assert!(current_call("@room meeting in five"));
        assert!(current_call("first line\n@room look at this"));
        assert!(current_call("  @room indented"));
        assert!(!current_call("no need to @room for this"));
        assert!(current_call("@bob see this\n@room too"));
        assert!(current_call("@ROOM caps"));
        // and its edges
        assert!(!current_call("write at-room, not @room"), "only at the start of a line");
        assert!(current_call("@room."), "a full stop ends the word");
        assert!(current_call("@current meeting in five") && current_call("hi\n  @Current: look") && current_call("@current."));
        assert!(!current_call("the @current one") && !current_call("@currents") && !current_call("@"));
        assert!(!current_call("@roomy"), "a longer name is not a call");
        assert!(!current_call("@ro"), "short text");
        assert!(current_call("x\r\n\t@room tab"), "a tab before it");
        let members: Vec<String> = ["alice", "bob", "carol", "room", "current"].iter().map(|s| s.to_string()).collect();
        let all = expand_current_call(vec!["bob".into(), "room".into()], &members, "Alice");
        assert_eq!(all, vec!["bob", "carol"], "direct names first; the sender and \"room\" are never added");
        let many: Vec<String> = (0..40).map(|i| format!("m{i}")).collect();
        let all = expand_current_call(vec!["x".into()], &many, "alice");
        assert_eq!((all.len(), all[0].as_str()), (MAX_MENTIONS, "x"), "the cap holds, direct names kept");
        let meta = Meta { current: Some("dana/x".into()), mentions: vec!["bob".into(), "carol".into()], ..Default::default() };
        assert_eq!(current_mentions(&meta, "hi @bob\n@room too"), vec!["carol"], "a name written directly is not a current mention");
        assert!(current_mentions(&meta, "hi @bob and @carol, no @room").is_empty(), "names written in the text are direct");
        let raw = Meta { current: Some("dana/x".into()), mentions: vec!["Bob".into(), "carol".into()], ..Default::default() };
        assert_eq!(current_mentions(&raw, "hi @bob"), vec!["carol"], "case-insensitive; listed but not written is not direct");
        let plain = Meta { current: None, ..meta };
        assert!(current_mentions(&plain, "@room x").is_empty(), "outside a current there is no call");
    }

    /// A field a later release adds under `ext` parses here and is kept, so the sender's digest still matches; any
    /// change to it breaks that digest; only lowercase names are keys.
    #[test]
    fn ext_fields_from_a_later_release_parse_and_stay_signed() {
        let raw = r#"{"room":"dana/x","ext":{"kel_sn":7,"wake":{"after":"2027-01-01T00:00:00Z"}}}"#;
        let m = Meta::parse(raw).unwrap();
        assert_eq!((m.current.as_deref(), m.ext["kel_sn"].clone()), (Some("dana/x"), serde_json::json!(7)));
        assert_eq!(serde_json::to_string(&m).unwrap(), raw, "kept as sent");
        Meta::parse(r#"{"ext":{"only":true}}"#).unwrap();
        let salt = [7u8; 16];
        let digest = |meta: &str| crate::envelope::post_digest_meta(&salt, "hi", &[], meta).unwrap();
        assert_ne!(digest(raw), digest(&raw.replace("7", "8")), "the digest covers ext");
        for bad in [r#"{"ext":{"Kel":1}}"#, r#"{"ext":{"":1}}"#, r#"{"ext":{"a-b":1}}"#, r#"{"other":1}"#] {
            assert!(Meta::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn mentions() {
        assert_eq!(mentions_in("hi @Alice and @ops.bob. mail a@b.c @@x @a_1-"), vec!["alice", "ops.bob", "a_1"]);
        assert_eq!(dm_pair(&dm_id("p.bob", "fable")), Some(("fable".into(), "p.bob".into())));
        assert_eq!(creator_of("fable/plan"), Some("fable"));
    }

    #[test]
    fn membership_folds_with_rights_and_leave_wins_ties() {
        let create = Event::Create { private: true, history: History::Full, topic: "t".into(), members: vec!["bob".into()] };
        let add_carol = Event::Add { members: vec!["carol".into()] };
        let leave = Event::Leave {};
        let remove_bob = Event::Remove { members: vec!["bob".into()] };
        let add_eve = Event::Add { members: vec!["eve".into()] };
        let mut events = vec![
            ev("2", "2026-01-01T00:00:02.000Z", "bob", &add_carol),
            ev("1", "2026-01-01T00:00:01.000Z", "dana", &create),
            // carol leaves at the same time someone re-adds her: the leave wins.
            ev("3", "2026-01-01T00:00:03.000Z", "carol", &leave),
            ev("4", "2026-01-01T00:00:03.000Z", "bob", &add_carol),
            // eve is not a member: her add does nothing. bob cannot remove others... but may remove himself.
            ev("5", "2026-01-01T00:00:04.000Z", "eve", &add_eve),
        ];
        let s = fold("dana/plan", &mut events);
        assert_eq!(s.kind, Kind::Private);
        assert_eq!(s.members.keys().collect::<Vec<_>>(), ["bob", "dana"]);
        assert!(s.former.contains("carol"));
        let mut events = vec![ev("1", "2026-01-01T00:00:01.000Z", "dana", &create),
                              ev("2", "2026-01-01T00:00:02.000Z", "dana", &remove_bob)];
        let s = fold("dana/plan", &mut events);
        assert_eq!(s.members.keys().collect::<Vec<_>>(), ["dana"]);
        for (until, there) in [("2026-01-01T00:00:00.999Z", false), ("2026-01-01T00:00:01.999Z", true), ("2026-01-01T00:00:02.000Z", false)] {
            assert_eq!(fold_until("dana/plan", &mut events, Some(until)).is_member("bob"), there, "{until}");
        }
        // A create by someone other than the id's creator is ignored.
        let mut events = vec![ev("1", "2026-01-01T00:00:01.000Z", "eve", &create)];
        assert!(!fold("dana/plan", &mut events).created);
    }

    #[test]
    fn a_current_takes_nobody_above_its_limit_and_a_larger_one_still_lets_go() {
        let names = |n: usize| (0..n).map(|i| format!("m{i}")).collect::<Vec<String>>();
        for private in [true, false] {
            let create = |n| Event::Create { private, history: History::Full, topic: String::new(), members: names(n) };
            let add = |m: &[&str]| Event::Add { members: m.iter().map(|m| m.to_string()).collect() };
            // The creator counts, and a name said twice counts once.
            let e = plan("dana/x", None, "dana", Some(&create(200))).unwrap_err().to_string();
            assert!(e.contains("at most 200") && e.contains("would have 201"), "{e}");
            let mut twice = names(199);
            twice.push("M1".into());
            let made = Event::Create { private, history: History::Full, topic: String::new(), members: twice };
            plan("dana/x", None, "dana", Some(&made)).unwrap();

            let first = create(198);
            let s = fold("dana/x", &mut [ev("1", "2026-01-01T00:00:01.000Z", "dana", &first)]);
            assert_eq!(s.members.len(), 199);
            plan("dana/x", Some(&s), "m1", Some(&add(&["eve"]))).unwrap();
            let e = plan("dana/x", Some(&s), "m1", Some(&add(&["eve", "finn", "m2"]))).unwrap_err().to_string();
            assert!(e.contains("has 199 members") && e.contains("room for 1 more, not for 2"), "{e}");

            // Larger already: nobody new, but everything else.
            let more = Event::Add { members: (0..8).map(|i| format!("late{i}")).collect() };
            let s = fold("dana/x", &mut [ev("1", "2026-01-01T00:00:01.000Z", "dana", &first), ev("2", "2026-01-01T00:00:02.000Z", "dana", &more)]);
            assert_eq!(s.members.len(), 207);
            let e = plan("dana/x", Some(&s), "dana", Some(&add(&["eve"]))).unwrap_err().to_string();
            assert!(e.contains("has 207 members") && e.contains("no room"), "{e}");
            for event in [Some(add(&["m1"])), Some(Event::Remove { members: vec!["m1".into()] }), Some(Event::Leave {}), None,
                          Some(Event::Vouch { members: vec![] })] {
                plan("dana/x", Some(&s), "dana", event.as_ref()).unwrap();
            }
            if private {
                let e = plan("dana/x", Some(&s), "eve", Some(&add(&["finn"]))).unwrap_err().to_string();
                assert!(e.contains("not a member"), "who is outside learns no number: {e}");
            }
        }
    }

    #[test]
    fn plans_follow_membership() {
        let create = Event::Create { private: true, history: History::Full, topic: String::new(), members: vec!["bob".into()] };
        assert_eq!(plan("dana/x", None, "dana", Some(&create)).unwrap(), (true, Some(vec!["bob".into(), "dana".into()])));
        assert!(plan("dana/x", None, "bob", Some(&create)).is_err());
        assert!(plan("dana/x", None, "dana", None).is_err());
        let mut events = vec![ev("1", "2026-01-01T00:00:01.000Z", "dana", &create)];
        let s = fold("dana/x", &mut events);
        assert!(plan("dana/x", Some(&s), "eve", None).is_err());
        let add = Event::Add { members: vec!["carol".into()] };
        assert_eq!(plan("dana/x", Some(&s), "bob", Some(&add)).unwrap().1.unwrap(), ["bob", "carol", "dana"]);
        assert!(plan("dana/x", Some(&s), "bob", Some(&Event::Remove { members: vec!["dana".into()] })).is_err());
        assert_eq!(plan("general", None, "eve", None).unwrap(), (false, None));
        assert_eq!(plan(&dm_id("a", "b"), None, "a", None).unwrap(), (true, Some(vec!["a".into(), "b".into()])));
        assert!(plan(&dm_id("a", "b"), None, "c", None).is_err());
        // Only the creator vouches, and a vouch changes no membership.
        let vouch = Event::Vouch { members: vec![] };
        assert!(plan("dana/x", Some(&s), "bob", Some(&vouch)).is_err());
        assert_eq!(plan("dana/x", Some(&s), "dana", Some(&vouch)).unwrap().1.unwrap(), ["bob", "dana"]);
        let mut events = vec![ev("1", "2026-01-01T00:00:01.000Z", "dana", &create), ev("2", "2026-01-01T00:00:02.000Z", "dana", &vouch)];
        assert_eq!(fold("dana/x", &mut events).members.keys().collect::<Vec<_>>(), ["bob", "dana"]);
    }

    #[test]
    fn meta_is_bounded() {
        assert!(Meta::parse("").unwrap().is_empty());
        assert!(Meta::parse("{}").is_err());
        assert!(Meta::parse(r#"{"room":"x","extra":1}"#).is_err());
        let m = Meta::parse(r#"{"room":"dana/x","event":{"op":"add","members":["bob"]}}"#).unwrap();
        assert_eq!(m.event, Some(Event::Add { members: vec!["bob".into()] }));
        assert!(Meta::parse(r#"{"event":{"op":"leave"}}"#).is_err());
        assert!(Meta::parse(r#"{"grant":[{"env":"x","ck":"y"}]}"#).is_err());
        let k = crate::keys::fmt_key(&crate::keys::Seed::generate().public());
        let vouch = |name: &str, nodes: &str| format!(r#"{{"room":"dana/x","event":{{"op":"vouch","members":[{{"name":"{name}","sub":"agent:{name}","key":"{k}","nodes":[{nodes}]}}]}}}}"#);
        assert!(Meta::parse(&vouch("bob", &format!("\"{k}\""))).is_ok());
        assert!(Meta::parse(&vouch("bob", "")).is_err(), "a vouched member names at least one node");
        assert!(Meta::parse(&vouch("bob", "\"x\"")).is_err(), "nodes are keys");
        assert!(Meta::parse(&vouch("a b", &format!("\"{k}\""))).is_err());
        for sub in [crate::wire::NOTICE_SUB, "node:x", "Node:x"] {
            assert!(Meta::parse(&vouch("bob", &format!("\"{k}\"")).replace("agent:bob", sub)).is_err(), "{sub} is a node's own");
        }
    }

    #[test]
    fn malformed_fields_of_a_letter_are_refused() {
        let (id, ck, key) = ("ab".repeat(32), crate::b64u(&[7; 32]), crate::keys::fmt_key(&crate::keys::Seed::generate().public()));
        let ok = |raw: String| Meta::parse(&raw).is_ok();
        let grant = |env: &str, ck: &str| ok(format!(r#"{{"room":"a/x","grant":[{{"env":"{env}","ck":"{ck}"}}]}}"#));
        assert!(grant(&id, &ck));
        assert!(!grant("ab", &ck) && !grant(&id.to_uppercase(), &ck) && !grant(&id, &crate::b64u(&[7; 31])) && !grant(&id, "?"));
        let receipt = |of: &str, kind: &str, at: &str, more: &str| ok(format!(r#"{{"receipt":{{"of":"{of}","kind":"{kind}","at":"{at}"}}{more}}}"#));
        let now = crate::now_ts();
        assert!(receipt(&id, "delivered", &now, "") && receipt(&id, "read", &now, ""));
        assert!(!receipt("ab", "read", &now, "") && !receipt(&id, "answered", &now, "") && !receipt(&id, "read", "now", ""));
        assert!(!receipt(&id, "read", &now, r#","room":"a/x""#) && !receipt(&id, "read", &now, r#","ui_consent":true"#), "a message of its own");
        let event = |e: &str| ok(format!(r#"{{"room":"a/x","event":{e}}}"#));
        let vouch = |name: &str, key: &str| event(&format!(r#"{{"op":"vouch","members":[{{"name":"{name}","sub":"agent:x","key":"{key}","nodes":["{key}"]}}]}}"#));
        assert!(event(r#"{"op":"add","members":["bob"]}"#) && vouch("bob", &key));
        assert!(!event(r#"{"op":"add","members":[]}"#) && !event(r#"{"op":"add","members":["all"]}"#) && !event(r#"{"op":"remove","members":["b b"]}"#));
        assert!(!vouch("all", &key) && !vouch("bob", "ed25519:x"));
        assert!(!ok(r#"{"room":"a\nb"}"#.into()) && !ok(r#"{"reply_to":"ab"}"#.into()) && !ok(r#"{"mentions":["b b"]}"#.into()));
    }

    /// An add that the creator did not know when it removed its writer counts for nobody, until that one is added again; what
    /// it knew stays, with all that followed. The order in which the events come changes nothing.
    #[test]
    fn a_removal_settles_which_adds_of_the_removed_count() {
        let ts = |n: u32| format!("2026-01-01T00:00:{n:02}.000Z");
        let names = |m: &[&str]| m.iter().map(|m| m.to_string()).collect::<Vec<_>>();
        let add = |m: &[&str]| Event::Add { members: names(m) };
        let remove = |m: &[&str]| Event::Remove { members: names(m) };
        let known = |ids: &[&str]| Some(ids.iter().map(|i| i.to_string()).collect::<BTreeSet<_>>());
        let create = Event::Create { private: true, history: History::Full, topic: String::new(), members: names(&["bob"]) };
        // (id, second, by, event, known adds)
        type Step<'a> = (&'a str, u32, &'a str, Event, Option<BTreeSet<String>>);
        let members = |steps: &[Step]| {
            let mut all = Vec::new();
            for turn in 0..steps.len() {
                let times: Vec<String> = steps.iter().map(|s| ts(s.1)).collect();
                let mut events: Vec<Folded> = steps.iter().zip(&times)
                    .map(|((id, _, from, event, known), ts)| Folded { id, ts, from, event, known: known.as_ref(), after: &[] }).collect();
                events.rotate_left(turn);
                if turn % 2 == 1 { events.reverse(); }
                all.push(fold("dana/plan", &mut events));
            }
            assert!(all.windows(2).all(|w| w[0] == w[1]), "the same in any order");
            (all[0].members.keys().cloned().collect::<Vec<_>>().join(" "), all[0].former.iter().cloned().collect::<Vec<_>>().join(" "))
        };
        let said = |a: &str, b: &str| (a.to_string(), b.to_string());
        let start: Vec<Step> = vec![("c", 1, "dana", create, None), ("k", 2, "Bob", add(&["carol"]), None), ("k2", 3, "carol", add(&["erin"]), None),
                                    ("late", 4, "bob", add(&["eve"]), None)];
        let with = |more: Vec<Step<'static>>| { let mut all = start.clone(); all.extend(more); all };
        assert_eq!(members(&with(vec![("r", 9, "dana", remove(&["bob"]), None)])), said("carol dana erin eve", "bob"), "an older node's removal");
        assert_eq!(members(&with(vec![("r", 9, "dana", remove(&["BOB"]), known(&["k"]))])), said("carol dana erin", "bob"));
        assert_eq!(members(&with(vec![("r", 9, "dana", remove(&["bob"]), known(&[]))])), said("dana", "bob"));
        // Nobody but the creator says it of others, and whom somebody unknown added adds nobody either.
        assert_eq!(members(&with(vec![("r", 9, "carol", remove(&["bob"]), known(&[]))])), said("bob carol dana erin eve", ""));
        assert_eq!(members(&with(vec![("e", 5, "eve", add(&["finn"]), None), ("r", 9, "dana", remove(&["bob"]), known(&["k"]))])), said("carol dana erin", "bob"));
        // Whoever goes by itself says nothing of others: whom it had added stays. One more such event, dated earlier, changes nothing.
        assert_eq!(members(&with(vec![("l", 8, "bob", Event::Leave {}, known(&["k"]))])), said("carol dana erin eve", "bob"));
        assert_eq!(members(&with(vec![("r", 8, "bob", remove(&["bob"]), known(&["k"]))])), said("carol dana erin eve", "bob"));
        assert_eq!(members(&with(vec![("l", 8, "bob", Event::Leave {}, known(&["k"])), ("l2", 5, "bob", Event::Leave {}, known(&[]))])),
                   said("carol dana erin eve", "bob"));
        assert_eq!(members(&with(vec![("r", 9, "dana", remove(&["bob"]), known(&["k"])), ("l2", 5, "bob", Event::Leave {}, known(&["k", "late"]))])),
                   said("carol dana erin", "bob"));
        // Said later about somebody an older node removed, or who left: the same.
        assert_eq!(members(&with(vec![("l", 8, "bob", Event::Leave {}, None), ("r", 9, "dana", remove(&["bob"]), known(&["k"]))])), said("carol dana erin", "bob"));
        // Added again: what waited counts, as far as the next removal knows it. The first removal decides for what came before it.
        let again = |more: Vec<Step<'static>>| {
            let mut all = with(vec![("r", 9, "dana", remove(&["bob"]), known(&["k"])), ("a", 11, "carol", add(&["bob"]), None), ("n", 12, "bob", add(&["gus"]), None)]);
            all.extend(more);
            all
        };
        assert_eq!(members(&again(vec![])), said("bob carol dana erin eve gus", ""));
        assert_eq!(members(&again(vec![("r2", 20, "dana", remove(&["bob"]), known(&["n"]))])), said("carol dana erin gus", "bob"));
        assert_eq!(members(&again(vec![("r2", 20, "dana", remove(&["bob"]), known(&["k", "late"]))])), said("carol dana erin eve", "bob"));
        // But not whom the creator removed since that add was written, or who left since, known to be in then or not.
        let twice = |known_then: &[&str], gone: Step<'static>, more: Vec<Step<'static>>| {
            let mut all: Vec<Step> = start.iter().filter(|s| s.0 != "late").cloned().collect();
            all.extend([("late", 4, "bob", add(&["carol", "eve"]), None), ("r", 9, "dana", remove(&["bob"]), known(known_then)), gone, ("a", 11, "dana", add(&["bob"]), None)]);
            all.extend(more);
            members(&all)
        };
        let removed: Step = ("rc", 10, "dana", remove(&["carol"]), known(&["k2"]));
        assert_eq!(twice(&["k"], removed.clone(), vec![]), said("bob dana erin eve", "carol"));
        assert_eq!(twice(&["k"], ("lc", 10, "carol", Event::Leave {}, None), vec![]), said("bob dana erin eve", "carol"));
        assert_eq!(twice(&[], removed.clone(), vec![]), said("bob dana eve", ""), "nobody had heard that carol was in");
        // Only the creator removes others, and an add written after the removal brings her in.
        assert_eq!(twice(&["k"], ("rc", 10, "erin", remove(&["carol"]), None), vec![]), said("bob carol dana erin eve", ""));
        assert_eq!(twice(&["k"], removed.clone(), vec![("n", 12, "bob", add(&["carol"]), None)]), said("bob carol dana erin eve", ""));
        assert_eq!(twice(&["k"], removed, vec![("n", 12, "erin", add(&["carol"]), None)]), said("bob carol dana erin eve", ""));
        // The list is read from a Remove alone, and only as a list.
        let id = "a".repeat(64);
        let raw = |event: &str, known: &str| format!(r#"{{"room":"dana/plan","event":{event},"ext":{{"known_adds":{known}}}}}"#);
        let gone = r#"{"op":"remove","members":["bob"]}"#;
        assert_eq!(Meta::parse(&raw(gone, &format!("[\"{id}\"]"))).unwrap().known_adds(), known(&[&id]));
        assert_eq!(Meta::parse(&raw(gone, "3")).unwrap().known_adds(), None);
        assert_eq!(Meta::parse(&raw(r#"{"op":"leave"}"#, "[]")).unwrap().known_adds(), None);
        assert_eq!(Meta::parse(&raw(r#"{"op":"add","members":["bob"]}"#, "[]")).unwrap().known_adds(), None);
    }

    /// A removal comes after what it names, also a creation and an add dated days ahead, and what is added after that comes
    /// after the removal. The order in which the events come changes nothing.
    #[test]
    fn a_change_comes_after_what_it_names_whatever_the_dates() {
        let names = |m: &[&str]| m.iter().map(|m| m.to_string()).collect::<Vec<_>>();
        let create = Event::Create { private: true, history: History::Full, topic: String::new(), members: names(&["bob", "carol"]) };
        let (add, remove) = (Event::Add { members: names(&["bob"]) }, Event::Remove { members: names(&["bob"]) });
        let (far, now, later, last) = ("2026-02-01T00:00:00.000Z", "2026-01-01T00:00:01.000Z", "2026-01-01T00:00:02.000Z", "2026-01-01T00:00:03.000Z");
        let (c, ca, gone) = (names(&["c"]), names(&["c", "a"]), names(&["not here", "c"]));
        let e = |id: &'static str, ts, event, after| Folded { id, ts, from: "dana", event, known: None, after };
        let members = |steps: &[Folded]| {
            let mut all = Vec::new();
            for turn in 0..steps.len() {
                let mut events = steps.to_vec();
                events.rotate_left(turn);
                all.push(fold("dana/plan", &mut events));
                events.reverse();
                assert_eq!(all[turn], fold("dana/plan", &mut events));
            }
            assert!(all.windows(2).all(|w| w[0] == w[1]), "the same in any order");
            all[0].members.keys().cloned().collect::<Vec<_>>().join(" ")
        };
        assert_eq!(members(&[e("c", far, &create, &[]), e("r", now, &remove, &[])]), "bob carol dana", "by the dates alone");
        assert_eq!(members(&[e("c", far, &create, &[]), e("r", now, &remove, &c)]), "carol dana");
        assert_eq!(members(&[e("c", far, &create, &[]), e("r", now, &remove, &gone)]), "carol dana", "one that is not here is passed over");
        assert_eq!(members(&[e("c", far, &create, &[]), e("r", now, &remove, &c), e("a", later, &add, &c)]), "bob carol dana");
        assert_eq!(members(&[e("c", far, &create, &[]), e("r", now, &remove, &c), e("a", later, &add, &c), e("r2", last, &remove, &ca)]), "carol dana");
        // Each names all those that are dated after it.
        let ids: Vec<String> = (0..1500).map(|i| format!("{i:04}")).collect();
        let dates: Vec<String> = (0..1500).map(|i| format!("2026-01-02T00:00:00.{i:04}Z")).collect();
        let mut many: Vec<Folded> = (0..1500).map(|i| Folded { id: &ids[i], ts: &dates[i], from: "dana", event: &add, known: None, after: &ids[i + 1..] }).collect();
        in_order(&mut many);
        assert!(many.iter().map(|e| e.id).eq(ids.iter().rev().map(String::as_str)));
        // What waited for the same one counts by its date, though one of them has another waiting for it.
        let topic = Event::Topic { topic: "tea".into() };
        let (f, t) = (names(&["f"]), names(&["t"]));
        assert_eq!(members(&[e("c", "2026-01-01T00:00:00.000Z", &create, &[]), e("f", far, &topic, &[]), e("t", now, &topic, &f), e("a", later, &add, &f),
                             e("r", last, &remove, &t)]), "carol dana");
        let raw = |event: &str| Meta::parse(&format!(r#"{{"room":"dana/plan","event":{event},"ext":{{"after":["c"]}}}}"#)).unwrap().after();
        assert_eq!(raw(r#"{"op":"leave"}"#), c);
    }

    /// Whoever leaves takes only itself out, whatever its leaving says of what it had done, and however often it comes. The
    /// creator's removal says who of those that it added stays, also if a leaving is dated between the two.
    #[test]
    fn whoever_leaves_takes_nobody_along() {
        let create = Event::Create { private: true, history: History::Full, topic: String::new(), members: vec!["bob".into()] };
        let (carol, dave, leave) = (Event::Add { members: vec!["carol".into()] }, Event::Add { members: vec!["dave".into()] }, Event::Leave {});
        let remove = Event::Remove { members: vec!["bob".into()] };
        let (none, knew) = (BTreeSet::new(), BTreeSet::from(["a1".to_string()]));
        let e = |id: &'static str, ts, from, event, known| Folded { id, ts, from, event, known, after: &[] };
        let there = |more: &[Folded]| {
            let mut steps = vec![e("c", "2026-12-26T10:00:00.000Z", "alice", &create, None), e("a1", "2026-12-26T10:02:00.000Z", "bob", &carol, None),
                                 e("a2", "2026-12-26T10:03:00.000Z", "carol", &dave, None)];
            steps.extend_from_slice(more);
            fold("alice/secret", &mut steps).members.into_keys().collect::<Vec<_>>().join(" ")
        };
        let (l1, l2) = (e("l1", "2026-12-26T10:04:00.000Z", "bob", &leave, Some(&none)), e("l2", "2026-12-26T10:05:00.000Z", "bob", &leave, Some(&none)));
        let first = e("l0", "2026-12-26T10:04:00.000Z", "bob", &leave, Some(&knew));
        let gone = |known| e("r", "2026-12-26T10:06:00.000Z", "alice", &remove, Some(known));
        assert_eq!(there(&[l1]), "alice carol dave");
        assert_eq!(there(&[first, l2]), "alice carol dave");
        assert_eq!(there(&[l1, gone(&knew)]), "alice carol dave");
        assert_eq!(there(&[first, gone(&none)]), "alice", "the creator had not heard of them");
    }

    /// An add that counts only from a member waits like any other while its writer is out. It counts again once somebody else has
    /// brought its writer back, and not by the writer's own word.
    #[test]
    fn an_add_that_only_a_member_may_make_waits_for_its_writer() {
        let names = |m: &[&str]| m.iter().map(|m| m.to_string()).collect::<Vec<_>>();
        let (carol, bob, remove) = (Event::Add { members: names(&["carol"]) }, Event::Add { members: names(&["bob"]) }, Event::Remove { members: names(&["bob"]) });
        let none = BTreeSet::new();
        for private in [false, true] {
            let create = Event::Create { private, history: History::Full, topic: String::new(), members: names(&["bob"]) };
            let e = |id: &'static str, ts, from, event, known| Folded { id, ts, from, event, known, after: &[] };
            let steps = [e("c", "2026-12-26T10:00:00.000Z", "alice", &create, None), e("a", "2026-12-26T10:01:00.000Z", "bob", &carol, None),
                         e("r", "2026-12-26T10:02:00.000Z", "alice", &remove, Some(&none))];
            let there = |by: Option<&'static str>| {
                let back = by.map(|by| e("b", "2026-12-26T10:03:00.000Z", by, &bob, None));
                let mut all: Vec<Folded> = steps.iter().copied().chain(back).collect();
                fold_with("alice/tea", &mut all, None, &|_| false, &|id| id == "a" || (id == "b" && by == Some("bob"))).members.into_keys().collect::<Vec<_>>().join(" ")
            };
            assert_eq!(there(None), "alice", "private {private}");
            assert_eq!(there(Some("bob")), "alice", "private {private}: it adds itself");
            assert_eq!(there(Some("alice")), "alice bob carol", "private {private}");
        }
    }

    /// An add that names a later change, which comes late, stands after that one and after a removal dated between the two. It brings
    /// back nobody whom that removal took out, unless it names the removal or is dated after it. Whom else it adds is in.
    #[test]
    fn an_add_that_waits_for_another_change_undoes_no_removal() {
        let names = |m: &[&str]| m.iter().map(|m| m.to_string()).collect::<Vec<_>>();
        let create = Event::Create { private: true, history: History::Full, topic: String::new(), members: names(&["bob", "mallory"]) };
        let (add, topic) = (Event::Add { members: names(&["mallory", "carol"]) }, Event::Topic { topic: "tea".into() });
        let (remove, leave) = (Event::Remove { members: names(&["mallory"]) }, Event::Leave {});
        let (t, tr) = (names(&["t"]), names(&["t", "r"]));
        let at = |s: u32| format!("2026-01-01T00:00:{s:02}.000Z");
        let (one, two, three, four, late) = (at(1), at(2), at(3), at(4), at(30));
        for (by, out) in [("dana", &remove), ("mallory", &leave)] {
            let (c, r) = (Folded { id: "c", ts: &one, from: "dana", event: &create, known: None, after: &[] }, Folded { id: "r", ts: &three, from: by, event: out, known: None, after: &[] });
            let a = |ts, after| Folded { id: "a", ts, from: "bob", event: &add, known: None, after };
            let tea = Folded { id: "t", ts: &late, from: "bob", event: &topic, known: None, after: &[] };
            let members = |steps: &[Folded]| fold("dana/plan", &mut steps.to_vec()).members.into_keys().collect::<Vec<_>>().join(" ");
            assert_eq!(members(&[c, a(&two, &t), r]), "bob carol dana", "before the later change comes");
            assert_eq!(members(&[c, a(&two, &t), r, tea]), "bob carol dana", "and after it");
            assert_eq!(members(&[c, a(&four, &t), r, tea]), "bob carol dana mallory", "added after the removal");
            assert_eq!(members(&[c, a(&two, &tr), r, tea]), "bob carol dana mallory", "it knew of the removal, by a clock that is behind");
            let ids: Vec<String> = (0..2000).map(|i| format!("a{i:04}")).collect();
            let mut many: Vec<Folded> = ids.iter().map(|id| Folded { id, ..a(&two, &t) }).collect();
            many.extend([c, r, tea]);
            assert_eq!(members(&many), "bob carol dana");
            // Taken out twice, the second time by a clock that was set back: the add has to know of both.
            let five = at(5);
            let first = Folded { id: "r1", ts: &five, ..r };
            let (tr1, all) = (names(&["t", "r1"]), names(&["t", "r", "r1"]));
            assert_eq!(members(&[c, a(&two, &tr1), r, first, tea]), "bob carol dana", "it names only the one with the later date");
            assert_eq!(members(&[c, a(&two, &all), r, first, tea]), "bob carol dana mallory");
        }
    }

    /// The order and the fold of v0.5.9, word for word. Nodes of that release stand in the same currents.
    mod as_in_059 {
        use super::super::*;

        fn in_order(events: &mut [Folded<'_>]) {
            events.sort_by(|x, y| (x.ts, x.event.rank(), x.id).cmp(&(y.ts, y.event.rank(), y.id)));
            if events.iter().all(|e| e.after.is_empty()) { return }
            let at: BTreeMap<&str, usize> = events.iter().enumerate().map(|(i, e)| (e.id, i)).collect();
            // How many of those that it names are still to come, and who waits for each. All is looked at once, however much is named.
            let mut open = vec![0; events.len()];
            let mut waiting: Vec<Vec<usize>> = vec![Vec::new(); events.len()];
            for (i, e) in events.iter().enumerate() {
                for j in e.after.iter().filter_map(|a| at.get(a.as_str())).collect::<BTreeSet<_>>() {
                    waiting[*j].push(i);
                    open[i] += 1;
                }
            }
            let mut out = Vec::with_capacity(events.len());
            for i in 0..events.len() {
                if open[i] > 0 { continue }
                let mut next = vec![i];
                while let Some(i_now) = next.pop() {
                    out.push(events[i_now]);
                    for k in waiting[i_now].iter().rev() {
                        open[*k] -= 1;
                        if open[*k] == 0 && *k < i { next.push(*k); }
                    }
                }
            }
            // An id is the hash of what names the others, so no two name each other and none is left.
            if out.len() < events.len() { return }
            events.copy_from_slice(&out);
        }

        fn went<'a>(gone: &mut BTreeMap<String, (usize, &'a str, &'a str)>, name: &str, at: usize, e: &Folded<'a>) {
            let latest = gone.get(name).map_or((e.ts, e.id), |(_, ts, id)| (*ts, *id).max((e.ts, e.id)));
            gone.insert(name.to_string(), (at, latest.0, latest.1));
        }

        pub fn fold_until(id: &str, events: &mut [Folded<'_>], until: Option<&str>) -> State {
            if let Some((a, b)) = dm_pair(id) {
                let members = [(a, String::new()), (b, String::new())].into_iter().collect();
                return State { id: id.into(), kind: Kind::Dm, creator: None, history: History::Full, topic: String::new(),
                               members, former: BTreeSet::new(), created: true };
            }
            let creator = creator_of(id).map(norm);
            let mut s = State { id: id.into(), kind: Kind::Open, creator: creator.clone(), history: History::Full,
                                topic: String::new(), members: BTreeMap::new(), former: BTreeSet::new(), created: creator.is_none() };
            in_order(events);
            // By name, the creator's removals of it that say what was known: where they stand, and the adds.
            let mut removals: BTreeMap<String, Vec<(usize, &BTreeSet<String>)>> = BTreeMap::new();
            for (at, e) in events.iter().enumerate() {
                let (Event::Remove { members }, Some(known)) = (e.event, e.known) else { continue };
                if creator.is_none() || creator != Some(norm(e.from)) { continue }
                for m in members.iter().map(|m| norm(m)).filter(|m| Some(m) != creator.as_ref()) {
                    removals.entry(m).or_default().push((at, known));
                }
            }
            // Whether the add `e`, taken to stand at `at`, was known at the next removal of its writer.
            let counts = |e: &Folded, at: usize| removals.get(&norm(e.from)).and_then(|r| r.iter().find(|(then, _)| *then > at))
                .is_none_or(|(_, known)| known.contains(e.id));
            // By writer, adds that count once it is added again, and where they stand.
            let mut waiting: BTreeMap<String, Vec<(usize, &Folded)>> = BTreeMap::new();
            // Of each whom the creator removed or who left, in there then or not: where the last of these stands, and the latest date
            // of one with its id.
            let mut gone: BTreeMap<String, (usize, &str, &str)> = BTreeMap::new();
            for (at, e) in events.iter().enumerate() {
                if until.is_some_and(|t| e.ts > t) { continue }
                let from = norm(e.from);
                let member = s.members.contains_key(&from);
                let may_write = member || s.kind == Kind::Open;
                match e.event {
                    Event::Create { private, history, topic, members } => {
                        if s.created || creator.as_deref() != Some(from.as_str()) {
                            continue;
                        }
                        s.created = true;
                        s.kind = if *private { Kind::Private } else { Kind::Open };
                        s.history = *history;
                        s.topic.clone_from(topic);
                        for m in std::iter::once(&from).chain(members.iter()) {
                            s.members.insert(norm(m), e.ts.to_string());
                        }
                    }
                    _ if !s.created => {}
                    Event::Add { .. } => {
                        if !may_write {
                            continue;
                        }
                        let mut todo = vec![(at, e)];
                        while let Some((own, add)) = todo.pop() {
                            if !counts(add, at) {
                                waiting.entry(norm(add.from)).or_default().push((own, add));
                                continue;
                            }
                            for m in add.event.added().iter().map(|m| norm(m)) {
                                if gone.get(&m).is_some_and(|(last, ts, id)| *last > own || (*ts >= add.ts && !add.after.iter().any(|a| a == id))) { continue }
                                s.former.remove(&m);
                                if !s.members.contains_key(&m) {
                                    todo.extend(waiting.remove(&m).unwrap_or_default());
                                    s.members.insert(m, e.ts.to_string());
                                }
                            }
                        }
                    }
                    Event::Leave {} => {
                        went(&mut gone, &from, at, e);
                        if s.members.remove(&from).is_some() {
                            s.former.insert(from);
                        }
                    }
                    Event::Remove { members } => {
                        for m in members {
                            let m = norm(m);
                            if m != from && s.creator.as_deref() != Some(from.as_str()) { continue }
                            went(&mut gone, &m, at, e);
                            if s.members.remove(&m).is_some() {
                                s.former.insert(m);
                            }
                        }
                    }
                    Event::Topic { topic } => {
                        if may_write {
                            s.topic.clone_from(topic);
                        }
                    }
                    // Read by the node (`vouched`), not part of membership.
                    Event::Vouch { .. } => {}
                }
            }
            s
        }
    }

    /// Of the same events, whoever is out on a node of v0.5.9 is out here too, and the members are the same but for two reasons:
    /// - an add names one departure of somebody and not an earlier one that is dated after the add (v0.5.9 keeps the latest alone),
    /// - a removal by a node before v0.5.9 has no list, and `Node::known_then` found out what it knew.
    /// The topic can differ also as v0.5.9 does not ask the lists about topics.
    #[test]
    fn nobody_is_in_whom_the_last_release_keeps_out() {
        let mut seed = 59u64;
        let mut dice = move |n: usize| { seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); (seed >> 33) as usize % n };
        let names = ["dana", "bob", "carol", "erin", "finn"];
        let (mut same, mut twice, mut no_list, mut waited, mut late_topic) = (0, 0, 0, 0, 0);
        for round in 0..60_000 {
            // (id, date, by, event, the list of a removal, what a node finds out where there is none, what it names)
            type Made = (String, String, &'static str, Event, Option<BTreeSet<String>>, Option<BTreeSet<String>>, Vec<String>);
            let private = dice(4) > 0;
            let mut all: Vec<Made> = vec![("c".into(), "2026-12-26T10:00:01.000Z".into(), "dana", Event::Create { private, history: History::Full, topic: String::new(),
                members: (1..5).filter(|_| dice(2) == 0).map(|i| names[i].to_string()).collect() }, None, None, vec![])];
            for i in 0..3 + dice(12) {
                let id = format!("{:03}{i:02}", dice(1000));
                let ts = format!("2026-12-26T10:00:{:02}.000Z", dice(8));
                let who = names[1 + dice(4)].to_string();
                let by = if dice(3) == 0 { "dana" } else { names[1 + dice(4)] };
                let (by, event) = match dice(12) {
                    0..=4 => (by, Event::Add { members: std::iter::once(who).chain((dice(3) == 0).then(|| names[1 + dice(4)].to_string())).collect() }),
                    5..=8 => ("dana", Event::Remove { members: vec![who] }),
                    9 => (by, Event::Remove { members: vec![if dice(2) == 0 { by.to_string() } else { who }] }),
                    10 => (by, Event::Leave {}),
                    _ => (by, Event::Topic { topic: id.clone() }),
                };
                // Only what was there can be named: an id is the hash of what it names.
                let after = if dice(2) == 0 { vec![] } else { (0..1 + dice(3)).map(|_| all[dice(all.len())].0.clone()).collect() };
                let (mut said, mut found) = (None, None);
                if by == "dana" && matches!(event, Event::Remove { .. }) {
                    let list = Some(all.iter().filter(|_| dice(3) > 0).map(|e| e.0.clone()).collect());
                    match dice(6) { 0 => {}, 1 => found = list, _ => said = list }
                }
                all.push((id, ts, by, event, said, found, after));
            }
            let events = |found_too: bool| all.iter().map(|(id, ts, from, event, said, found, after)|
                Folded { id, ts, from, event, known: said.as_ref().or(found.as_ref().filter(|_| found_too)), after }).collect::<Vec<_>>();
            let until = (dice(3) == 0).then(|| format!("2026-12-26T10:00:{:02}.000Z", dice(8)));
            let until = until.as_deref();
            let (before, now) = (as_in_059::fold_until("dana/plan", &mut events(false), until), fold_with("dana/plan", &mut events(true), until, &|id| all.iter().any(|e| e.0 == id && e.4.is_none()), &|_| false));
            let case = || format!("round {round}, until {until:?}, {all:#?}\nin v0.5.9 {before:#?}\nnow {now:#?}");
            assert!(now.members.keys().all(|m| before.members.contains_key(m)), "somebody is in who is out in v0.5.9: {}", case());
            assert_eq!((now.created, now.kind), (before.created, before.kind), "{}", case());
            // Also if some adds count only from a member (`inside`).
            let today = as_in_059::fold_until("dana/plan", &mut events(false), None);
            let inside = |id: &str| all.iter().any(|e| e.0 == id && e.2 != "dana" && id.as_bytes()[4] % 2 == 0);
            let guests = fold_with("dana/plan", &mut events(true), None, &|id| all.iter().any(|e| e.0 == id && e.4.is_none()), &inside);
            assert!(guests.members.keys().all(|m| today.members.contains_key(m)), "somebody is in now who is out in v0.5.9: {}", case());
            waited += usize::from({ let (mut a, mut b) = (events(false), events(false)); in_order(&mut a); b.sort_by(|x, y| (x.ts, x.event.rank(), x.id).cmp(&(y.ts, y.event.rank(), y.id)));
                                    !a.iter().map(|e| e.id).eq(b.iter().map(|e| e.id)) });
            same += usize::from(now == before);
            // What is due to the lists found out alone, and what is without them.
            let without = fold_until("dana/plan", &mut events(false), until);
            no_list += usize::from(now != without);
            if without == before { continue }
            // Of somebody's departures an add names one, and not another that is dated between the add and that one.
            let went = |m: &str| all.iter().filter(|e| match &e.3 {
                Event::Remove { members } => (e.2 == "dana" || e.2 == m) && members.iter().any(|x| x == m),
                Event::Leave {} => e.2 == m,
                _ => false,
            }).map(|e| (e.1.as_str(), e.0.as_str())).collect::<BTreeSet<_>>();
            let named_a_later_alone = all.iter().filter(|e| matches!(e.3, Event::Add { .. })).any(|e| e.3.added().iter().any(|m| {
                let (gone, named) = (went(m), |g: &(&str, &str)| e.6.iter().any(|a| a == g.1));
                gone.iter().filter(|g| named(g)).any(|g| gone.range(..*g).any(|h| h.0 >= e.1.as_str() && !named(h)))
            }));
            if without.members == before.members && without.former == before.former && all.iter().any(|e| e.4.is_some()) { late_topic += 1; }
            else if named_a_later_alone { twice += 1; }
            else { panic!("not explained: {}", case()); }
        }
        println!("the same {same}, several departures {twice}, no list {no_list}, only the topic {late_topic}, not in the order of the dates {waited}");
        assert!(same > 40_000 && twice > 20 && no_list > 20 && late_topic > 20 && waited > 5_000, "each comes up: {same} {twice} {no_list} {late_topic} {waited}");
    }

    /// A current is made once: its creator can't open a private one later by making it again.
    #[test]
    fn a_second_create_changes_nothing() {
        let made = Event::Create { private: true, history: History::SinceJoin, topic: "t".into(), members: vec!["bob".into()] };
        let again = Event::Create { private: false, history: History::Full, topic: "u".into(), members: vec!["eve".into()] };
        let s = fold("ann/plan", &mut [ev("1", "2026-01-01T00:00:01.000Z", "ann", &made), ev("2", "2026-01-01T00:00:02.000Z", "ann", &again)]);
        assert!(s.private() && s.history == History::SinceJoin && s.topic == "t");
        assert_eq!(s.members.into_keys().collect::<Vec<_>>(), ["ann", "bob"]);
    }

    /// What was meant for few and is written wrong is refused. As a plain thread it would go to everybody.
    #[test]
    fn a_wrong_id_of_a_dm_or_a_current_is_no_open_thread() {
        for id in ["dm:bob+ann", "dm:Ann+bob", "dm:ann", "dm:ann+", "ann/", "ann/my plan", "ann/plan/b", "/plan", ""] {
            assert!(plan(id, None, "ann", None).is_err(), "{id:?}");
        }
        assert_eq!(plan("general", None, "ann", None).unwrap(), (false, None));
    }
}
