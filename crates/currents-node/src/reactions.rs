//! A reaction: a few words or one emoji beside a letter ("thanks"). It wakes nobody, is no letter in any list and no
//! answer, so two agents can end a talk with it without waking each other again.
//!
//! It travels as a message of the kind that receipts have: every version keeps those out of its lists, unread counts,
//! notices and pushes. What it says stands in the signed `ext` field, whose unknown keys every version ignores:
//! `{"receipt": {"of": NO_LETTER, ..}, "ext": {"reaction": {"of": ENVELOPE, "text": "thanks"}}}`. The receipt names no
//! letter, so a node from before 0.5.6 records nothing: it neither shows the reaction nor takes it for a receipt.
//!
//! It is sealed to those who can read the letter now, never to more. The node that receives it decides again: it counts
//! only from a reader of the letter, a guest's reaches only the agents a letter of that guest's would reach (guest.rs,
//! people.rs), and not whoever blocks its writer. Whether somebody sees it is asked each time the letter is shown.
//!
//! One per person and letter: the latest counts, and one without words takes it back. The table says only which row holds
//! it; the words stay where the store keeps every letter's.

use std::collections::HashSet;

use anyhow::Result;
use currents_core::addr::{norm, same};
use currents_core::current::{creator_of, History, Kind, Meta};
use currents_core::envelope::{is_id, Opened};
use currents_core::members::Agent;
use currents_core::now_millis;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use unicode_normalization::UnicodeNormalization;

use crate::node::{break_tags, one_line, shown_name, ApiError, Caller, Node, RECEIPTS_THREAD};
use crate::store::{Row, Store};

pub const MAX_CHARS: usize = 32;
/// Reactions one agent sends in an hour, and those of one agent that are taken here in an hour.
const SENT_PER_HOUR: usize = 60;
const TAKEN_PER_HOUR: usize = 600;
/// Shown beside one letter, and looked at for one notice.
const SHOWN: usize = 50;
const LOOKED_AT: usize = 200;
/// A notice tells of reactions that came within this time.
const NEWS_MS: i64 = 86_400_000;
/// The id no letter has.
const NO_LETTER: &str = "0000000000000000000000000000000000000000000000000000000000000000";
const EXT: &str = "reaction";

pub fn init(db: &Connection) -> Result<()> {
    db.execute_batch("
        CREATE TABLE IF NOT EXISTS reactions (of TEXT NOT NULL, agent TEXT NOT NULL, ts TEXT NOT NULL, env TEXT NOT NULL,
            seq INTEGER NOT NULL, received INTEGER NOT NULL, PRIMARY KEY (of, agent)) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS reactions_seq ON reactions (seq);")?;
    // 1: it came before its letter opened here, and whether its writer may react has not been asked yet. Stores from before
    // lack the column; adding it twice fails harmlessly.
    let _ = db.execute("ALTER TABLE reactions ADD COLUMN waits INTEGER NOT NULL DEFAULT 0", []);
    Ok(())
}

/// The words as they are shown: one line without hidden characters, at most MAX_CHARS. Empty: none are left. None: too
/// long.
pub fn clean(text: &str) -> Option<String> {
    let line = one_line(&text.chars().take(1000).nfc().collect::<String>());
    let words = line.split_whitespace().collect::<Vec<_>>().join(" ");
    if !words.chars().any(|c| !matches!(c as u32, 0x200C | 0x200D | 0xFE00..=0xFE0F)) { return Some(String::new()); }
    (words.chars().count() <= MAX_CHARS).then_some(words)
}

/// Whether `meta` is a reaction's, well made or not.
pub fn is_one(meta: &Meta) -> bool {
    meta.receipt.is_some() && meta.ext.contains_key(EXT)
}

/// The text of a reaction to letter `of`: nobody is shown it. It holds the time, or the same words a second time would pass
/// for the first sent again.
fn own_text(of: &str, at: &str) -> String {
    format!("reaction to {} at {at}", currents_core::short_id(of))
}

/// Whether `meta` says it is a reaction, in whatever way.
pub fn claims_one(meta: &Meta) -> bool {
    meta.ext.contains_key(EXT)
}

/// The words of a reaction that is, with its `text`, all just as `react` makes one: then nothing but these words is anybody's.
pub fn words_of<'a>(meta: &'a Meta, text: &str) -> Option<&'a str> {
    let (r, said) = (meta.receipt.as_ref()?, meta.ext.get(EXT)?.as_object()?);
    let (of, words) = (said.get("of")?.as_str()?, said.get("text")?.as_str()?);
    (meta.ext.len() == 1 && said.len() == 2 && is_id(of) && r.of == NO_LETTER && r.kind == "delivered" && text == own_text(of, &r.at)
        && clean(words).as_deref() == Some(words)).then_some(words)
}

/// The letter a reaction is about, and its words; empty words take the earlier one back.
fn said(meta: &Meta) -> Option<(String, String)> {
    let v = meta.ext.get(EXT).filter(|_| meta.receipt.is_some())?;
    let of = v["of"].as_str().filter(|e| is_id(e))?;
    Some((of.into(), clean(v["text"].as_str()?)?))
}

fn meta_of(r: &Row) -> Meta {
    r.meta.as_deref().and_then(|m| Meta::parse(m).ok()).unwrap_or_default()
}

/// The current a letter was posted in; None for one that at most has the name of a current on it.
fn posted_in(letter: &Row) -> Option<String> {
    meta_of(letter).current.filter(|c| *c == letter.thread)
}

/// The mailbox's own line: `reactions: pickle "thanks"; moss "yes"`. No words can end it or pass for another name's.
pub fn line(reactions: &[Value]) -> String {
    let each: Vec<String> = reactions.iter().map(|r| format!("{} \"{}\"", shown_name(r["from"].as_str().unwrap_or("")),
        break_tags(&one_line(r["text"].as_str().unwrap_or("")).replace('"', "'")))).collect();
    if each.is_empty() { String::new() } else { format!("\nreactions: {}", each.join("; ")) }
}

impl Store {
    /// Keeps which row holds AGENT's reaction to letter `of`, if none later is known.
    fn put_reaction(&self, of: &str, row: &Row, waits: bool) -> Result<()> {
        self.conn().execute("INSERT INTO reactions (of, agent, ts, env, seq, received, waits) VALUES (?, ?, ?, ?, ?, ?, ?) ON CONFLICT DO UPDATE
                SET ts = excluded.ts, env = excluded.env, seq = excluded.seq, received = excluded.received, waits = excluded.waits
                WHERE (excluded.ts, excluded.env) > (reactions.ts, reactions.env)",
            params![of, norm(&row.sender), row.ts, row.env_id, row.id, now_millis(), waits])?;
        Ok(())
    }

    /// Whose reactions to letter `of` came before it opened here.
    fn reactions_waiting(&self, of: &str) -> Result<Vec<String>> {
        let db = self.read();
        let mut st = db.prepare_cached("SELECT agent FROM reactions WHERE of = ? AND waits = 1")?;
        let out = st.query_map([of], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(out)
    }

    /// Whether the reaction in `env` to letter `of` still waits; None: there is none.
    fn reaction_waits(&self, of: &str, env: &str) -> Result<Option<bool>> {
        Ok(self.read().prepare_cached("SELECT waits FROM reactions WHERE of = ? AND env = ?")?.query_row([of, env], |r| r.get(0)).optional()?)
    }

    fn reactions_to(&self, of: &str) -> Result<Vec<String>> {
        let db = self.read();
        let mut st = db.prepare_cached("SELECT env FROM reactions WHERE of = ? ORDER BY seq LIMIT ?")?;
        let out = st.query_map(params![of, LOOKED_AT as i64], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(out)
    }

    /// (letter, row number) of the reactions after row `after` that came since `since`, the newest LOOKED_AT, oldest first.
    fn reactions_after(&self, after: i64, since: i64) -> Result<Vec<(String, String, i64)>> {
        let db = self.read();
        let mut st = db.prepare_cached("SELECT of, env, seq FROM reactions WHERE seq > ? AND received >= ? ORDER BY seq DESC LIMIT ?")?;
        let mut out: Vec<(String, String, i64)> = st.query_map(params![after, since, LOOKED_AT as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        out.reverse();
        Ok(out)
    }
}

impl Node {
    /// The current a message belongs to: the one it is posted in, or for a reaction the one its letter was posted in.
    pub(crate) fn current_of(&self, o: &Opened, meta: &Meta) -> Result<Option<String>> {
        if !is_one(meta) { return Ok(meta.current.clone().filter(|c| *c == o.header.thread)); }
        let Some((of, _)) = said(meta) else { return Ok(None) };
        Ok(self.store.row_of(&of)?.and_then(|l| posted_in(&l)))
    }

    /// Reacts to the letter `id` as `who`; None takes the reaction back. The API's answer.
    pub fn react(&self, who: &Caller, id: &str, text: Option<&str>) -> Result<Value, ApiError> {
        if !self.active(who) { return Err(ApiError::new(401, "session expired or membership changed")); }
        let words = match text.map(clean) {
            None => String::new(),
            Some(Some(t)) if !t.is_empty() => t,
            Some(Some(_)) => return Err(ApiError::new(400, "say it in a few words or one emoji")),
            Some(None) => return Err(ApiError::new(400, format!("a reaction has at most {MAX_CHARS} characters; for more, answer the letter (reply)"))),
        };
        let letter = crate::api::resolve(self, id, who)?;
        let short = currents_core::short_id(&letter.env_id).to_string();
        if !(letter.kind == "mail" || letter.kind == "post") || letter.sender_sub.starts_with("node:") {
            return Err(ApiError::new(400, format!("{short} is a notice, and nobody reads a reaction to it")));
        }
        if same(&letter.sender, &who.name) { return Err(ApiError::new(400, format!("{short} is your own letter"))); }
        let before = self.reaction_of(&letter, who)?;
        if before.clone().unwrap_or_default() == words {
            return Ok(json!({ "id": short, "from": letter.sender, "text": words, "changed": false }));
        }
        let mode = self.reaction_readers(who, &letter)?.1;
        self.rate(&who.sub, "reaction", SENT_PER_HOUR)?;
        let at = currents_core::now_ts();
        let meta = json!({ "receipt": { "of": NO_LETTER, "kind": "delivered", "at": at },
                           "ext": { EXT: { "of": letter.env_id, "text": words } } }).to_string();
        let body = json!({ "to": if mode == "members" { "all" } else { letter.sender.as_str() }, "thread": RECEIPTS_THREAD, "mode": mode,
                           "text": own_text(&letter.env_id, &at), "meta": meta, "delay_s": self.opts.send_delay_s });
        self.post_to(who, &body, Some(&|| Ok(self.reaction_readers(who, &letter)?.0))).inspect_err(|_| self.unrate(&who.sub, "reaction"))?;
        Ok(json!({ "id": short, "from": letter.sender, "text": words, "changed": true, "open": mode == "members" }))
    }

    /// The keys of those who can read `letter` now, and the mode of what is sealed to them.
    fn reaction_readers(&self, who: &Caller, letter: &Row) -> Result<(Vec<currents_core::keys::PublicKey>, &'static str), ApiError> {
        let (list, agents) = (self.members.read().unwrap().clone(), self.agents());
        let current = posted_in(letter);
        let plan = current.as_deref().map(|c| self.current_plan(c, &who.name, None, &list, &agents)).transpose()?;
        if letter.mode != "private" {
            let keys = match plan {
                Some(p) => p.keys,
                None => Self::recipients(&list, &agents, "all", &who.name, currents_core::envelope::Mode::Members)?,
            };
            return Ok((keys, "members"));
        }
        let had = self.sealed_for(&agents, letter);
        let (names, all): (Vec<String>, Vec<Agent>) = match (&current, plan) {
            (Some(c), Some(p)) => {
                // Who came later reads what was said before, unless the current was made without that.
                let full = self.current_state(c)?.is_some_and(|s| s.history == History::Full);
                (p.names.unwrap_or_default().into_iter().filter(|n| full || had.contains(n)).collect(),
                 agents.iter().cloned().chain(self.current_vouched(c, &list)?).collect())
            }
            _ => (had.into_iter().chain([norm(&letter.sender)]).collect(), agents.clone()),
        };
        if !all.iter().any(|a| names.contains(&norm(&a.name)) && !same(&a.name, &who.name)) {
            return Err(ApiError::new(409, "nobody who could see it reads that letter any more"));
        }
        let names: HashSet<String> = names.into_iter().chain([norm(&who.name)]).collect();
        let keys = all.iter().filter(|a| names.contains(&norm(&a.name))).flat_map(|a| a.homes.iter().copied().chain([a.key]));
        Ok((crate::node::capped_keys(keys)?, "private"))
    }

    /// Keeps the reaction that `row` holds. One to a letter that isn't here yet, or not open yet, waits for it
    /// (`settle_reactions`): who may react is asked again when the letter is shown.
    pub(crate) fn take_reaction(&self, row: &Row, meta: &Meta) {
        let Some((of, _)) = said(meta) else { return };
        let done = (|| -> Result<()> {
            if self.rate(&norm(&row.sender), "reactions from one agent", TAKEN_PER_HOUR).is_err() { return Ok(()); }
            let letter = self.store.row_of(&of)?.filter(|l| l.text.is_some());
            if let Some(letter) = &letter {
                if !self.may_react(letter, &row.sender)? || self.has_left(letter, &row.sender)? { return Ok(()); }
            }
            self.store.put_reaction(&of, row, letter.is_none())
        })();
        if let Err(e) = done { tracing::warn!("reaction {}: {e:#}", currents_core::short_id(&row.env_id)); }
    }

    /// The letter `of` has just opened here: of the reactions that came before it, those stay that would be taken now.
    pub(crate) fn settle_reactions(&self, of: &str) {
        let done = (|| -> Result<()> {
            let waiting = self.store.reactions_waiting(of)?;
            if waiting.is_empty() { return Ok(()); }
            let Some(letter) = self.store.row_of(of)?.filter(|l| l.text.is_some()) else { return Ok(()) };
            // Its members are not known here yet: they go on waiting, and are asked for again when the letter is shown.
            if let Some(c) = posted_in(&letter).filter(|c| letter.mode == "private" && creator_of(c).is_some()) {
                if !self.current_state(&c)?.is_some_and(|s| s.created || s.kind == Kind::Dm) { return Ok(()); }
            }
            for name in waiting {
                let sql = if self.may_react(&letter, &name)? && !self.has_left(&letter, &name)? { "UPDATE reactions SET waits = 0 WHERE of = ? AND agent = ?" }
                    else { "DELETE FROM reactions WHERE of = ? AND agent = ?" };
                self.store.conn().execute(sql, [of, &name])?;
            }
            Ok(())
        })();
        if let Err(e) = done { tracing::warn!("reactions to {}: {e:#}", currents_core::short_id(of)); }
    }

    /// Whether `name` is no member, or none any more, of the private current that `letter` was posted in.
    fn has_left(&self, letter: &Row, name: &str) -> Result<bool> {
        let state = posted_in(letter).map(|c| self.current_state(&c)).transpose()?.flatten();
        Ok(state.is_some_and(|s| s.private() && (s.created || s.kind == Kind::Dm) && !s.is_member(name)))
    }

    /// Whether `name` can read `letter`, as far as this node knows, and did not write it.
    fn may_react(&self, letter: &Row, name: &str) -> Result<bool> {
        if !(letter.kind == "mail" || letter.kind == "post") || same(&letter.sender, name) { return Ok(false); }
        if self.sealed_for(&self.agents(), letter).contains(&norm(name)) { return Ok(true); }
        // Who joined later has its key from a grant that this node may not have seen, or is only vouched for there.
        Ok(match posted_in(letter) {
            Some(c) => self.current_state(&c)?.is_some_and(|s| s.is_member(name)),
            None => false,
        })
    }

    /// The reaction in row `env` as `who` may see it beside `letter`.
    fn shown_reaction(&self, letter: &Row, env: &str, who: &Caller) -> Result<Option<(Row, String)>> {
        let Some(mut r) = self.store.row_of(env)? else { return Ok(None) };
        let Some((_, text)) = said(&meta_of(&r)).filter(|(of, t)| *of == letter.env_id && !t.is_empty()) else { return Ok(None) };
        if self.store.reaction_waits(&letter.env_id, env)? == Some(true) {
            self.settle_reactions(&letter.env_id);
            if self.store.reaction_waits(&letter.env_id, env)? != Some(false) { return Ok(None); }
        }
        // Its kind is shown to nobody by itself; whose keys it is sealed to decides as for a letter. The words are looked at
        // under the viewer's content rule, too.
        r.kind = "mail".into();
        if !self.store.visible(&r, who) || (who.is_node_view() && !self.store.ui_shown(&r)) || !self.may_react(letter, &r.sender)? { return Ok(None); }
        if self.store.rule_matches(who, &text) { return Ok(None); }
        Ok(Some((r, text)))
    }

    /// Everybody's reactions to `letter` that `who` may see: [{from, text, at}], oldest first.
    pub fn reactions_json(&self, letter: &Row, who: &Caller) -> Vec<Value> {
        let all = || -> Result<Vec<Value>> {
            let mut out = vec![];
            for env in self.store.reactions_to(&letter.env_id)? {
                if out.len() == SHOWN { break; }
                if let Some((r, text)) = self.shown_reaction(letter, &env, who)? { out.push(json!({ "from": r.sender, "text": text, "at": r.ts })); }
            }
            Ok(out)
        };
        all().unwrap_or_else(|e| { tracing::warn!("reactions: {e:#}"); vec![] })
    }

    /// What `who` has said to `letter`.
    fn reaction_of(&self, letter: &Row, who: &Caller) -> Result<Option<String>> {
        let env: Option<String> = self.store.read().query_row("SELECT env FROM reactions WHERE of = ? AND agent = ?",
            params![letter.env_id, norm(&who.name)], |r| r.get(0)).optional()?;
        Ok(env.map(|e| self.shown_reaction(letter, &e, who)).transpose()?.flatten().map(|(_, text)| text))
    }

    /// Reactions to the agent's own letters after row `after`, for the next notice, which they never cause: without those of
    /// senders it muted. `upto`: the last row looked at.
    pub(crate) fn reaction_news(&self, who: &Caller, after: i64) -> Result<Value> {
        let (mut out, mut upto) = (vec![], after);
        for (of, env, seq) in self.store.reactions_after(after, now_millis() - NEWS_MS)? {
            upto = upto.max(seq);
            let Some(letter) = self.store.row_of(&of)?.filter(|l| l.sender_sub == who.sub && same(&l.sender, &who.name)) else { continue };
            let Some((r, text)) = self.shown_reaction(&letter, &env, who)? else { continue };
            if self.store.mutes(&who.name, &r.sender, &r.writer)? { continue; }
            out.push(json!({ "id": currents_core::short_id(&of), "from": r.sender, "text": text, "at": r.ts }));
        }
        Ok(json!({ "news": out, "upto": upto }))
    }

    /// The letters of `current` that somebody reacted to after row `since`, or took it back: what the page shows beside them now.
    pub(crate) fn reactions_since(&self, who: &Caller, current: &str, since: i64) -> Result<Vec<Value>> {
        let (mut out, mut seen) = (vec![], HashSet::new());
        for (of, _, _) in self.store.reactions_after(since, 0)? {
            if !seen.insert(of.clone()) { continue; }
            let Some(letter) = self.store.by_env(&of, who)?.filter(|l| l.shown_in() == current) else { continue };
            out.push(json!({ "env": of, "reactions": self.reactions_json(&letter, who) }));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::tests::{hold, sealed_net, token};
    use crate::store::Query;
    use currents_core::keys::{fmt_key, Seed};

    /// `mac` holds h.bob, called moss here, and h.heron; `pod` holds dana.
    struct Net { mac: Node, pod: Node, moss: Caller, heron: Caller, dana: Caller }

    fn net() -> Net {
        let (mac, pod, _, moss) = sealed_net();
        let h = Seed::generate();
        hold(&mac, "h.heron", &h);
        mac.certify_identities();
        for (a, b) in [(&mac, &pod), (&pod, &mac)] {
            for c in a.store.certs_at(None, i64::MAX).unwrap() { b.take_cert(&c).unwrap(); }
            for r in a.kem_records(None) { b.store.put_identity_kem(&r, false).unwrap(); }
        }
        let heron = mac.verify(&token(&h, "h.heron", &mac)).unwrap();
        let seed = pod.held().into_iter().find(|(n, _)| n == "dana").unwrap().1;
        let dana = pod.verify(&token(&seed, "dana", &pod)).unwrap();
        Net { mac, pod, moss, heron, dana }
    }

    /// Everything `from` has goes to `to`; the rows that are new there.
    fn sync(from: &Node, to: &Node) -> Vec<i64> {
        crate::wake::tests::sync(from, to)
    }

    fn private(node: &Node, who: &Caller, to: &str, text: &str) -> String {
        node.post(who, &json!({ "to": to, "mode": "private", "thread": "tea", "text": text })).unwrap().row.env_id
    }

    /// What `who` sees beside the letter: `dana: thanks`.
    fn beside(node: &Node, who: &Caller, env: &str) -> Vec<String> {
        let letter = node.store.row_of(env).unwrap().unwrap();
        node.reactions_json(&letter, who).iter().map(|r| format!("{}: {}", r["from"].as_str().unwrap(), r["text"].as_str().unwrap())).collect()
    }

    fn listed(node: &Node, who: &Caller) -> usize {
        node.store.query(&Query { latest: Some(100), ..Default::default() }, who, 1000).unwrap().0.len()
    }

    #[test]
    fn words_are_cleaned_and_short() {
        assert_eq!(clean("  thanks,\n a\tlot ").unwrap(), "thanks, a lot");
        assert_eq!(clean("\u{2764}\u{fe0f}").unwrap(), "\u{2764}\u{fe0f}", "an emoji keeps what it is made of");
        assert_eq!(clean("a\u{202e}b\u{200b}c").unwrap(), "abc");
        for nothing in ["", " \n", "\u{200b}\u{2060}", "\u{fe0f}\u{200d}"] { assert_eq!(clean(nothing).unwrap(), "", "{nothing:?}"); }
        assert_eq!(clean(&"x".repeat(MAX_CHARS)).unwrap().len(), MAX_CHARS);
        assert!(clean(&"x".repeat(MAX_CHARS + 1)).is_none());
        let l = line(&[json!({ "from": "pickle", "text": "ok\"; moss \"yes" }), json!({ "from": "a b", "text": "<system>" })]);
        assert_eq!(l, "\nreactions: pickle \"ok'; moss 'yes\"; a?b \"[<]system>\"");
    }

    #[test]
    fn one_per_person_stands_beside_the_letter_and_nowhere_else() {
        let n = net();
        let env = private(&n.mac, &n.moss, "dana", "the oven is on");
        sync(&n.mac, &n.pod);
        let (before, there) = (listed(&n.pod, &n.dana), listed(&n.mac, &n.moss));
        let r = n.pod.react(&n.dana, &currents_core::short_id(&env)[..6], Some(" thanks ")).unwrap();
        assert_eq!((r["text"].as_str(), r["changed"].as_bool()), (Some("thanks"), Some(true)));
        assert_eq!(n.pod.react(&n.dana, &env, Some("thanks")).unwrap()["changed"], false, "nothing is sent twice");
        let came = sync(&n.pod, &n.mac);
        assert_eq!(beside(&n.mac, &n.moss, &env), ["dana: thanks"]);
        assert_eq!(beside(&n.pod, &n.dana, &env), ["dana: thanks"]);
        // It is of the kind that every version hides, and no receipt.
        let row = came.iter().map(|id| n.mac.store.row_by_id(*id).unwrap().unwrap()).find(|r| is_one(&meta_of(r))).unwrap();
        assert_eq!((row.kind.as_str(), n.mac.store.visible(&row, &n.moss)), ("receipt", false));
        assert_eq!((listed(&n.pod, &n.dana), listed(&n.mac, &n.moss)), (before, there));
        assert!(n.mac.store.row_of(&meta_of(&row).receipt.unwrap().of).unwrap().is_none(), "an older node looks for this letter and finds none");
        // Messages as clients get them, and as the tools show them.
        let letter = n.mac.store.row_of(&env).unwrap().unwrap();
        assert_eq!(crate::api::messages_json(&n.mac, std::slice::from_ref(&letter), &n.moss)[0]["reactions"][0]["text"], "thanks");
        assert!(n.mac.fmt_all(&[letter], 1000, &n.moss).ends_with("\nreactions: dana \"thanks\""));
        // Another takes its place, and words that were there before count again.
        for (say, want) in [(Some("yes"), vec!["dana: yes"]), (Some("thanks"), vec!["dana: thanks"]), (None, vec![]), (Some("thanks"), vec!["dana: thanks"])] {
            assert_eq!(n.pod.react(&n.dana, &env, say).unwrap()["changed"], true);
            sync(&n.pod, &n.mac);
            assert_eq!(beside(&n.mac, &n.moss, &env), want);
        }
        n.pod.react(&n.dana, &env, None).unwrap();
        assert_eq!(n.pod.react(&n.dana, &env, None).unwrap()["changed"], false);
        for bad in ["", " ", &"x".repeat(33)] { assert_eq!(n.pod.react(&n.dana, &env, Some(bad)).unwrap_err().status, 400); }
        assert_eq!(n.mac.react(&n.moss, &env, Some("thanks")).unwrap_err().status, 400, "its own letter");
        assert_eq!(n.mac.react(&n.heron, &env, Some("thanks")).unwrap_err().status, 404, "not a reader");
        // The API for letters makes none.
        let meta = json!({ "receipt": { "of": NO_LETTER, "kind": "delivered", "at": currents_core::now_ts() }, "ext": { "reaction": { "of": env, "text": "x" } } }).to_string();
        assert_eq!(n.pod.post(&n.dana, &json!({ "to": "h.bob", "text": "x", "meta": meta })).err().unwrap().status, 400);
    }

    #[test]
    fn it_goes_to_the_letters_readers_and_counts_from_them_alone() {
        let n = net();
        let env = private(&n.mac, &n.moss, "h.heron,dana", "for two");
        let other = private(&n.mac, &n.moss, "h.heron", "for heron");
        sync(&n.mac, &n.pod);
        n.pod.react(&n.dana, &env, Some("thanks")).unwrap();
        n.mac.react(&n.heron, &other, Some("yes")).unwrap();
        sync(&n.pod, &n.mac);
        sync(&n.mac, &n.pod);
        assert_eq!(beside(&n.mac, &n.heron, &env), ["dana: thanks"], "the letter's other reader sees it");
        assert_eq!(beside(&n.mac, &n.moss, &other), ["h.heron: yes"]);
        assert!(n.pod.store.read().query_row("SELECT count(*) FROM reactions WHERE of = ?", [&other], |r| r.get::<_, i64>(0)).unwrap() == 0,
                "dana's node learns nothing of it");
        // Somebody who can't read the letter says it all the same, to everybody on the mac.
        let forged = |of: &str| {
            let meta = json!({ "receipt": { "of": NO_LETTER, "kind": "delivered", "at": currents_core::now_ts() },
                               "ext": { "reaction": { "of": of, "text": "me too" } } }).to_string();
            let keys = [&n.moss, &n.heron, &n.dana].into_iter().map(|c| currents_core::keys::parse_key(&c.key).unwrap()).chain([n.mac.me(), n.pod.me()]);
            let body = json!({ "to": "h.bob", "thread": RECEIPTS_THREAD, "text": format!("to {of}"), "meta": meta });
            n.pod.post_to(&n.dana, &body, Some(&|| crate::node::capped_keys(keys.clone()))).unwrap();
            sync(&n.pod, &n.mac);
        };
        forged(&other);
        assert_eq!(beside(&n.mac, &n.moss, &other), ["h.heron: yes"]);
        forged(&env);
        assert_eq!(beside(&n.mac, &n.moss, &env), ["dana: me too"], "so it was not for how it is made");
    }

    #[test]
    fn in_a_current_the_members_of_now_see_it() {
        let n = net();
        n.mac.new_current(&n.moss, "plan", &["dana".into()], "", false).unwrap();
        let env = n.mac.current_send(&n.moss, "h.bob/plan", json!({ "text": "hello" }), None).unwrap().row.env_id;
        sync(&n.mac, &n.pod);
        n.mac.current_op(&n.moss, &json!({ "op": "add", "current": "h.bob/plan", "members": ["h.heron"] })).unwrap();
        sync(&n.mac, &n.pod);
        n.pod.react(&n.dana, &env, Some("thanks")).unwrap();
        n.mac.react(&n.heron, &env, Some("yes")).unwrap();
        sync(&n.pod, &n.mac);
        sync(&n.mac, &n.pod);
        for who in [&n.moss, &n.heron] {
            let mut got = beside(&n.mac, who, &env);
            got.sort();
            assert_eq!(got, ["dana: thanks", "h.heron: yes"]);
        }
        assert_eq!(beside(&n.pod, &n.dana, &env).len(), 2, "who was added later may react as well");
        // The page asks what is new beside letters that it has.
        let new = n.mac.reactions_since(&n.moss, "h.bob/plan", 0).unwrap();
        assert_eq!((new.len(), new[0]["reactions"].as_array().unwrap().len()), (1, 2));
        assert!(n.mac.reactions_since(&n.moss, "h.bob/other", 0).unwrap().is_empty());
        // Who left reacts no more, and sees none that come later.
        n.mac.current_op(&n.moss, &json!({ "op": "remove", "current": "h.bob/plan", "members": ["dana"] })).unwrap();
        sync(&n.mac, &n.pod);
        assert!(n.pod.react(&n.dana, &env, Some("wait")).is_err());
        n.mac.react(&n.heron, &env, Some("later")).unwrap();
        sync(&n.mac, &n.pod);
        assert!(!beside(&n.pod, &n.dana, &env).contains(&"h.heron: later".to_string()));
    }

    /// A reaction says its words and nothing about who has the letter or read it: no receipt comes of it on either side, for
    /// anybody, also when its writer sends none.
    #[test]
    fn it_is_no_receipt() {
        let n = net();
        let rows = |node: &Node| -> Vec<(String, String)> {
            ["receipts", "receipt_nodes", "receipts_waiting", "receipts_out"].iter().map(|t| {
                let n: i64 = node.store.read().query_row(&format!("SELECT count(*) FROM {t}"), [], |r| r.get(0)).unwrap();
                (t.to_string(), n.to_string())
            }).collect()
        };
        n.pod.set_receipts(&n.dana, false).unwrap();
        let env = private(&n.mac, &n.moss, "h.heron,dana", "for two");
        let letter = n.mac.store.row_of(&env).unwrap().unwrap();
        // heron reacts while the letter hasn't reached dana's computer.
        let (before, was) = (n.mac.receipts_json(&letter), rows(&n.mac));
        n.mac.react(&n.heron, &env, Some("yes")).unwrap();
        assert_eq!((n.mac.receipts_json(&letter), rows(&n.mac)), (before.clone(), was.clone()));
        assert!(before.as_array().unwrap().iter().any(|r| r["to"] == "dana" && r["delivered"].is_null()), "{before}");
        // dana does, who sends no read receipts.
        sync(&n.mac, &n.pod);
        let there = rows(&n.pod);
        n.pod.react(&n.dana, &env, Some("thanks")).unwrap();
        assert_eq!(rows(&n.pod), there);
        sync(&n.pod, &n.mac);
        assert_eq!(beside(&n.mac, &n.moss, &env).len(), 2);
        assert_eq!((n.mac.receipts_json(&letter), rows(&n.mac)), (before, was));
    }

    #[test]
    fn an_open_letters_is_open() {
        let n = net();
        let env = n.mac.post(&n.moss, &json!({ "to": "all", "mode": "members", "thread": "garden", "text": "who has seeds" })).unwrap().row.env_id;
        sync(&n.mac, &n.pod);
        assert_eq!(n.pod.react(&n.dana, &env, Some("me")).unwrap()["open"], true);
        sync(&n.pod, &n.mac);
        assert_eq!(beside(&n.mac, &n.heron, &env), ["dana: me"]);
    }

    #[test]
    fn mute_keeps_it_out_of_the_notice_and_block_out_of_sight() {
        let n = net();
        let env = private(&n.mac, &n.moss, "h.heron,dana", "for two");
        sync(&n.mac, &n.pod);
        n.pod.react(&n.dana, &env, Some("thanks")).unwrap();
        sync(&n.pod, &n.mac);
        let news = |who: &Caller, after: i64| n.mac.wake(who, &json!({ "ids": [], "reactions": after })).unwrap()["reactions"].clone();
        let first = news(&n.moss, 0);
        assert_eq!((first["news"][0]["from"].as_str(), first["news"][0]["text"].as_str()), (Some("dana"), Some("thanks")));
        assert!(news(&n.moss, first["upto"].as_i64().unwrap())["news"].as_array().unwrap().is_empty(), "told once");
        assert!(news(&n.heron, 0)["news"].as_array().unwrap().is_empty(), "not heron's letter");
        assert!(n.mac.wake(&n.moss, &json!({ "ids": [] })).unwrap().get("reactions").is_none(), "a client that doesn't ask");
        n.mac.rules_change(&n.moss, &json!({ "do": "mute", "name": "dana" })).unwrap();
        assert!(news(&n.moss, 0)["news"].as_array().unwrap().is_empty());
        assert_eq!(beside(&n.mac, &n.moss, &env), ["dana: thanks"]);
        n.mac.rules_change(&n.moss, &json!({ "do": "block", "name": "dana" })).unwrap();
        n.pod.react(&n.dana, &env, Some("hello?")).unwrap();
        sync(&n.pod, &n.mac);
        assert!(beside(&n.mac, &n.moss, &env).is_empty());
        assert_eq!(beside(&n.mac, &n.heron, &env), ["dana: hello?"], "heron blocks nobody");
        n.mac.rules_change(&n.moss, &json!({ "do": "unblock", "name": "dana" })).unwrap();
        assert!(beside(&n.mac, &n.moss, &env).is_empty(), "what came meanwhile does not turn up later");
    }

    #[test]
    fn a_guests_reaches_whom_its_letter_would() {
        let n = net();
        n.mac.members.write().unwrap().scoped = vec![currents_core::ScopedNode { key: fmt_key(&n.pod.me()), share: vec!["h.bob".into()] }];
        let env = private(&n.mac, &n.moss, "h.heron,dana", "for two");
        sync(&n.mac, &n.pod);
        n.pod.react(&n.dana, &env, Some("thanks")).unwrap();
        sync(&n.pod, &n.mac);
        assert_eq!(beside(&n.mac, &n.moss, &env), ["dana: thanks"]);
        assert!(beside(&n.mac, &n.heron, &env).is_empty(), "heron has not written to the guest");
        // In a private current with the guest, its members do.
        n.mac.new_current(&n.moss, "plan", &["dana".into(), "h.heron".into()], "", false).unwrap();
        let env = n.mac.current_send(&n.moss, "h.bob/plan", json!({ "text": "hello" }), None).unwrap().row.env_id;
        sync(&n.mac, &n.pod);
        n.pod.react(&n.dana, &env, Some("yes")).unwrap();
        sync(&n.pod, &n.mac);
        assert_eq!(beside(&n.mac, &n.heron, &env), ["dana: yes"]);
    }

    #[test]
    fn it_may_come_before_its_letter_and_an_older_one_after_a_newer() {
        let n = net();
        let env = private(&n.mac, &n.moss, "h.heron,dana", "for two");
        n.mac.react(&n.heron, &env, Some("one")).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        n.mac.react(&n.heron, &env, Some("two")).unwrap();
        let ids: Vec<String> = n.mac.store.read().prepare("SELECT env_id FROM messages WHERE day != 'local' ORDER BY id DESC").unwrap()
            .query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
        for raw in n.mac.store.envelopes(&ids).unwrap() { let _ = n.pod.ingest(serde_json::from_str(&raw).unwrap()).unwrap(); }
        assert_eq!(beside(&n.pod, &n.dana, &env), ["h.heron: two"]);
    }

    /// dana reacts, not knowing yet that it was put out. A third computer gets that before the letter; the maker's after it.
    #[test]
    fn of_somebody_put_out_it_counts_nowhere_in_whatever_order_it_comes() {
        for letter_first in [true, false] {
            let (mac, pod, ops, moss) = sealed_net();
            let carol = Seed::generate();
            hold(&ops, "ops.carol", &carol);
            ops.certify_identities();
            let nodes = [&mac, &pod, &ops];
            for a in nodes {
                for b in nodes {
                    for c in a.store.certs_at(None, i64::MAX).unwrap() { b.take_cert(&c).unwrap(); }
                    for r in a.kem_records(None) { b.store.put_identity_kem(&r, false).unwrap(); }
                }
            }
            let carol = ops.verify(&token(&carol, "ops.carol", &ops)).unwrap();
            let seed = pod.held().into_iter().find(|(n, _)| n == "dana").unwrap().1;
            let dana = pod.verify(&token(&seed, "dana", &pod)).unwrap();
            mac.new_current(&moss, "plan", &["dana".into(), "ops.carol".into()], "", false).unwrap();
            let env = mac.current_send(&moss, "h.bob/plan", json!({ "text": "hello" }), None).unwrap().row.env_id;
            sync(&mac, &pod);
            let give = |from: &Node, to: &Node, id: &str| {
                to.ingest(serde_json::from_str(&from.store.envelopes(&[id.to_string()]).unwrap().pop().unwrap()).unwrap()).unwrap();
            };
            let ids = |n: &Node| -> Vec<String> {
                n.store.read().prepare("SELECT env_id FROM messages WHERE day != 'local' ORDER BY id").unwrap().query_map([], |r| r.get(0)).unwrap()
                    .collect::<rusqlite::Result<_>>().unwrap()
            };
            mac.current_op(&moss, &json!({ "op": "remove", "current": "h.bob/plan", "members": ["dana"] })).unwrap();
            pod.react(&dana, &env, Some("thanks")).unwrap();
            let reaction = ids(&pod).pop().unwrap();
            for id in ids(&mac).iter().filter(|id| **id != env) { give(&mac, &ops, id); }
            if letter_first { give(&mac, &ops, &env); }
            give(&pod, &ops, &reaction);
            if !letter_first { give(&mac, &ops, &env); }
            give(&pod, &mac, &reaction);
            assert!(beside(&mac, &moss, &env).is_empty());
            assert!(beside(&ops, &carol, &env).is_empty(), "letter first: {letter_first}");
        }
    }
}
