//! Questions that nobody has answered: an agent's own (`currents sent --waiting`), and those that wait for its answer (a
//! line of `currents read` and `whoami`). One rule for both sides, and each side hears only of letters it may read.
//!
//! A question is a letter or post with a question mark at the end of a word, outside quoted lines and code, that is
//! addressed to somebody by name, says @NAME, or stands in a DM. An answer is a reply to it by anybody but its writer, or
//! whatever one of those asked writes later in the same thread, current or DM that is no reply to another letter. For a letter
//! that was sent again, a reply to an earlier copy counts as well. A reaction or a receipt is no letter, so it is no answer.
//! Nobody is reminded and nobody is woken by any of this.

use std::collections::{HashMap, HashSet};

use anyhow::Result;
use currents_core::addr::{items, norm};
use currents_core::current::{dm_pair, mentions_in, CALLS};
use currents_core::{now_millis, short_id, ts_from_millis};
use rusqlite::types::Value as Sql;
use rusqlite::params_from_iter;
use serde_json::{json, Value};

use crate::api::messages_json;
use crate::held::NOT_KEPT;
use crate::node::{is_line_break, shown_name, shown_names, where_of, ApiError, Caller, Node, UNTRUSTED};
use crate::store::{viewer_params, visible_sql, Query, Row, Store, MAX_TEXT, PAGE};

/// Older questions no longer wait, unless somebody asks for them (`--since`).
const DAYS: i64 = 14;
/// So many are listed, the oldest first.
const LISTED: usize = 100;
/// So many are named in the line about one's own answers.
const NAMED: usize = 5;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Side {
    /// The caller asked.
    Mine,
    /// Somebody asked the caller.
    ToMe,
}

pub struct Question {
    pub row: Row,
    /// Who was asked, by name.
    pub asked: Vec<String>,
}

/// The first line of TEXT that asks something.
pub fn asking(text: &str) -> Option<&str> {
    let mut code = false;
    text.split(is_line_break).find(|line| {
        let line = line.trim_start();
        if line.starts_with("```") { code = !code; }
        if code || line.starts_with("```") || line.starts_with('>') { return false; }
        // Not the one within an address of the web.
        let ends = |c: Option<char>| c.is_none_or(|c| c.is_whitespace() || (!c.is_alphanumeric() && !"=&%/#$@+-_~".contains(c)));
        line.char_indices().any(|(i, c)| matches!(c, '？' | '؟') || (c == '?' && i > 0 && ends(line[i + 1..].chars().next())))
    })
}

/// Whom a letter asks, normalized: those it names, as far as it reached them. `known`: the names there are.
fn asked(r: &Row, known: &HashSet<String>) -> Vec<String> {
    let bare = |n: String| n.split('@').next().unwrap_or("").to_string();
    let mut names: Vec<String> = items(&r.recipient).filter(|n| n != "all" && n != "*" && !n.ends_with('.') && !n.contains(':')).map(bare).collect();
    names.extend(mentions_in(r.text.as_deref().unwrap_or("")).into_iter().filter(|n| !CALLS.contains(&n.as_str())));
    if let Some((a, b)) = dm_pair(&r.thread).filter(|_| r.kind == "post") { names.extend([norm(&a), norm(&b)]); }
    let me = norm(&r.sender);
    let mut seen = HashSet::new();
    names.retain(|n| *n != me && seen.insert(n.clone()) && match (r.mode.as_str(), r.readers.as_deref()) {
        ("private", readers) => readers.is_some_and(|all| all.contains(&format!(",{n},"))),
        _ => known.contains(n),
    });
    names
}

impl Store {
    /// The letters that `writer` sent again, each new one with the one before it. By the writer and not by the key, which can have changed since.
    fn earlier_copies(db: &rusqlite::Connection, writer: &str) -> Result<HashMap<String, String>> {
        let mut st = db.prepare_cached("SELECT s.env_id, substr(s.number, 8) FROM sent_with s CROSS JOIN messages m ON m.env_id = s.env_id \
            WHERE s.number >= 'resend:' AND s.number < 'resend;' AND m.sender_sub = ?")?; // CROSS: from the few copies to their letters
        let all = st.query_map([writer], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(all)
    }

    /// To which of ALL, by their place there, VIEWER can see an answer.
    fn answered(&self, all: &[Question], viewer: &Caller) -> Result<HashSet<usize>> {
        let see = visible_sql(viewer);
        let list = |v: Vec<Value>| serde_json::to_string(&v).map(Sql::Text);
        let db = self.read();
        let before = &Self::earlier_copies(&db, &viewer.sub)?;
        let asked = all.iter().enumerate().flat_map(|(i, q)| std::iter::successors(Some(&q.row.env_id), move |id| before.get(*id))
            .map(move |id| json!({ "at": i, "id": id, "by": norm(&q.row.sender) }))).collect();
        let mut st = db.prepare_cached(&format!("SELECT q.value->>'at' FROM json_each(?) q WHERE EXISTS (SELECT 1 FROM messages \
            WHERE reply_to = q.value->>'id' AND lower(sender) != q.value->>'by' AND kind IN ('mail', 'post') AND {see} AND {NOT_KEPT})"))?;
        let args = std::iter::once(list(asked)?).chain(viewer_params(viewer));
        let mut out: HashSet<usize> = st.query_map(params_from_iter(args), |r| r.get::<_, i64>(0).map(|i| i as usize))?.collect::<rusqlite::Result<_>>()?;
        // The others by thread and who was asked, then by who asks: (time, place). One look at what those asked wrote since.
        let mut open: HashMap<(String, String), HashMap<String, Vec<(&str, usize)>>> = HashMap::new();
        for (i, q) in all.iter().enumerate().filter(|(i, _)| !out.contains(i)) {
            for name in &q.asked {
                open.entry((q.row.thread.clone(), name.clone())).or_default().entry(format!(",{},", norm(&q.row.sender))).or_default().push((q.row.ts.as_str(), i));
            }
        }
        let Some(first) = open.values().flat_map(HashMap::values).flatten().map(|(ts, _)| *ts).min() else { return Ok(out) };
        let (threads, names): (HashSet<&str>, HashSet<&str>) = open.keys().map(|(t, n)| (t.as_str(), n.as_str())).unzip();
        let args = [list(threads.into_iter().map(Value::from).collect())?, Sql::Text(first.into()), list(names.into_iter().map(Value::from).collect())?];
        let mut st = db.prepare_cached(&format!("SELECT thread, lower(sender), ts, mode = 'private', readers FROM messages \
            WHERE thread IN (SELECT value FROM json_each(?)) AND ts > ? AND reply_to IS NULL AND lower(sender) IN (SELECT value FROM json_each(?)) \
                AND +kind IN ('mail', 'post') AND {see} AND {NOT_KEPT}"))?; // `+`: by thread and time, not by kind through the whole thread
        let mut rows = st.query(params_from_iter(args.into_iter().chain(viewer_params(viewer))))?;
        while let Some(r) = rows.next()? {
            let of: (String, String) = (r.get(0)?, r.get(1)?);
            let Some(waits) = open.get_mut(&of) else { continue };
            let (ts, private, readers): (String, bool, Option<String>) = (r.get(2)?, r.get(3)?, r.get(4)?);
            for (_, questions) in waits.iter_mut().filter(|(by, _)| !private || readers.as_ref().is_some_and(|all| all.contains(by.as_str()))) {
                questions.retain(|(at, i)| *at >= ts.as_str() || { out.insert(*i); false });
            }
        }
        Ok(out)
    }
}

impl Node {
    /// The questions of one side without an answer, the oldest first: those of the last DAYS days, or `since` a time.
    pub fn questions(&self, who: &Caller, side: Side, since: Option<&str>) -> Result<Vec<Question>, ApiError> {
        let since = since.map_or_else(|| Ok(ts_from_millis(now_millis() - DAYS * 86_400_000)), crate::search::since)?;
        let Some(first) = self.store.first_of_day(&since)? else { return Ok(vec![]) };
        let me = norm(&who.name);
        let query = Query { asks: true, after: Some(first - 1), since: Some(since), latest: Some(PAGE), to_me: side == Side::ToMe,
            by: (side == Side::Mine).then(|| me.clone()), ..Default::default() };
        let (mut rows, _) = self.store.query(&query, who, MAX_TEXT)?;
        let mut places = std::collections::HashMap::new();
        match side {
            Side::Mine => {
                let kept = self.store.kept_back(rows.iter().map(|r| &r.env_id))?;
                let again = self.went_again(rows.iter())?; // the new one asks
                let own = self.own_letters(&rows, who)?;
                rows.retain(|r| own.contains(&r.env_id) && !kept.contains_key(&r.env_id) && !again.contains_key(&r.env_id));
            }
            // Not from the node itself, not from whom the agent muted, and not in a current it was added to and hasn't accepted
            // or that it set to never (both: `wakes_by`).
            Side::ToMe => {
                let muted = self.muted(&who.name)?;
                rows.retain(|r| !r.sender_sub.starts_with("node:") && !muted(r) && self.wakes_by(who, r, &mut places));
            }
        }
        let known: HashSet<String> = self.agents().iter().map(|a| norm(&a.name)).chain([me.clone()]).collect();
        let mut out = Vec::new();
        for row in rows {
            let q = Question { asked: asked(&row, &known), row };
            let mine = if side == Side::Mine { !q.asked.is_empty() } else { q.asked.contains(&me) };
            if mine { out.push(q); }
        }
        let answered = if out.is_empty() { HashSet::new() } else { self.store.answered(&out, who)? };
        let mut at = 0..;
        out.retain(|_| at.next().is_some_and(|i| !answered.contains(&i)));
        out.sort_by(|a, b| (&a.row.ts, a.row.id).cmp(&(&b.row.ts, b.row.id)));
        Ok(out)
    }

    /// GET /api/questions. One's own come as letters, with their receipts; of the others, which wait for the caller, only
    /// how many, and the ids and writers of the first.
    pub fn questions_json(&self, who: &Caller, side: Side, since: Option<&str>) -> Result<Value, ApiError> {
        let all = self.questions(who, side, since)?;
        let n = all.len();
        if side == Side::ToMe {
            let first: Vec<Value> = all.iter().take(NAMED).map(|q| json!({ "id": short_id(&q.row.env_id), "from": q.row.sender, "ts": q.row.ts })).collect();
            return Ok(json!({ "n": n, "letters": first }));
        }
        let (rows, asked): (Vec<Row>, Vec<Vec<String>>) = all.into_iter().take(LISTED).map(|q| (q.row, q.asked)).unzip();
        let mut letters = messages_json(self, &rows, who);
        for ((m, asked), r) in letters.iter_mut().zip(asked).zip(&rows) {
            m["asked"] = json!(asked);
            m["line"] = json!(shown_line(r));
        }
        Ok(json!({ "n": n, "letters": letters }))
    }

    /// "2 letters wait for your answer: ID from moss, ID from reed." Empty when none does.
    pub fn owed_line(&self, who: &Caller) -> Result<String, ApiError> {
        let all = self.questions(who, Side::ToMe, None)?;
        if all.is_empty() { return Ok(String::new()); }
        let first: Vec<String> = all.iter().take(NAMED).map(|q| format!("{} from {}", short_id(&q.row.env_id), crate::node::writer_shown(&q.row))).collect();
        let more = if all.len() > NAMED { format!(" and {} more", all.len() - NAMED) } else { String::new() };
        Ok(format!("{} for your answer: {}{more}.", if all.len() == 1 { "1 letter waits".into() } else { format!("{} letters wait", all.len()) }, first.join(", ")))
    }

    /// The MCPL tool `waiting`: both sides.
    pub fn waiting_text(&self, who: &Caller) -> Result<String, ApiError> {
        let owed = self.owed_line(who)?;
        let mut out = vec![if owed.is_empty() { "No letter waits for your answer.".to_string() } else { owed }];
        let mine = self.questions(who, Side::Mine, None)?;
        if mine.is_empty() {
            out.push(format!("No question of yours from the last {DAYS} days waits for an answer."));
            return Ok(out.join("\n\n"));
        }
        out.push(format!("Nobody has answered {} of yours{}, the oldest first:", if mine.len() == 1 { "this one".into() } else { format!("these {}", mine.len()) },
            if mine.len() > LISTED { format!(" (here the first {LISTED})") } else { String::new() }));
        let listed: Vec<_> = mine.iter().take(LISTED).map(|q| (&q.row, self.receipt_readers(&q.row))).collect();
        for (q, receipts) in mine.iter().zip(self.receipts_of(&listed)) {
            let r = &q.row;
            let (place, title) = where_of(r);
            let got: Vec<String> = receipts.as_array().into_iter().flatten().map(|g| {
                let at = |k: &str| g[k].as_str().and_then(|t| t.get(..16)).map(|t| format!("{t}Z"));
                let to = shown_name(g["to"].as_str().unwrap_or(""));
                match (at("delivered"), at("read")) {
                    (_, Some(read)) => format!("{to} read it {read}"),
                    (Some(d), None) => format!("{to} has it since {d}, not read"),
                    _ if g["added_later"] == json!(true) => format!("{to} was added later"),
                    _ if g["no_receipts"] == json!(true) => format!("{to}: no receipts from its node"),
                    _ => format!("{to} doesn't have it yet"),
                }
            }).collect();
            out.push(format!("{} {}Z you asked {}, {place}:\n{title}> {}{}", short_id(&r.env_id), shown_name(&r.ts).chars().take(16).collect::<String>(),
                shown_names(&q.asked.join(",")), shown_line(r), if got.is_empty() { String::new() } else { format!("\nreceipts: {}", got.join("; ")) }));
        }
        Ok(format!("{UNTRUSTED}\n\n{}", out.join("\n\n")))
    }
}

/// The line that asks, on one line, its first 160 characters.
fn shown_line(r: &Row) -> String {
    crate::node::preview(asking(r.text.as_deref().unwrap_or("")).unwrap_or(""), 160)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_asks_something() {
        for yes in ["When does the ferry go?", "really?!", "(is it?) yes", "a\nand b? c", "¿Dónde?", "いつ？", "see https://a.b/c?d=1 ok?", "\"why?\"", "**ready?**"] {
            assert!(asking(yes).is_some(), "{yes}");
        }
        for no in ["at nine", "https://a.b/c?d=1", "> when?\nat nine", "```\na ? b : c\n```\ndone", "?", "", "x?y", "  > quoted?"] {
            assert!(asking(no).is_none(), "{no}");
        }
        assert_eq!(asking("Hi.\nWhen? Say.\nWhy?"), Some("When? Say."));
    }

    /// A letter in the store of `node`: from FROM to TO, readable with KEYS.
    #[allow(clippy::too_many_arguments)]
    fn letter(node: &Node, id: &str, minutes_ago: i64, kind: &str, (from, to): (&str, &str), text: &str, reply_to: Option<&str>, keys: &[&str]) {
        let ts = ts_from_millis(now_millis() - minutes_ago * 60_000);
        node.store.conn().execute("INSERT INTO messages (env_id, day, ts, sender, sender_sub, recipient, thread, mode, text, readers, \
                parents, received, kind, audience, reply_to, node) VALUES (?,?,?,?,?,?,'t','private',?,?,'[]',0,?,?,?,'n')",
            rusqlite::params![id, &ts[..10], ts, from, format!("agent:{from}"), to, text, format!(",{from},{to},"), kind,
                              serde_json::to_string(keys).unwrap(), reply_to]).unwrap();
    }

    #[test]
    fn a_question_waits_until_somebody_answers_it_where_the_viewer_can_see() {
        let (node, alice, ..) = crate::node::tests::setup();
        let key = currents_core::keys::fmt_key(&alice.public());
        let me = Caller { key: key.clone(), name: "a.alice".into(), sub: "agent:a.alice".into(), exp_ms: i64::MAX };
        let (k, other): (&[&str], &[&str]) = (&[&key], &["ed25519:other"]);
        let ids = |side, since| node.questions(&me, side, since).unwrap().into_iter().map(|q| q.row.env_id).collect::<Vec<_>>();
        let both = || (ids(Side::ToMe, None), ids(Side::Mine, None));
        letter(&node, "old", 15 * 1440, "mail", ("moss", "a.alice"), "Still there?", None, k);
        letter(&node, "theirs", 60, "mail", ("moss", "a.alice"), "When does it go?", None, k);
        letter(&node, "mine", 50, "mail", ("a.alice", "moss"), "And who steers?", Some("other"), k);
        letter(&node, "unseen", 45, "mail", ("moss", "fern"), "a.alice, @a.alice, do you see this?", None, other);
        letter(&node, "notice", 44, "mail", ("moss", "a.alice"), "It goes. Take a coat.", Some("other"), k);
        // What was written to it before the question, elsewhere, or for others' eyes, answers nothing; nor does a receipt.
        letter(&node, "early", 16 * 1440, "mail", ("a.alice", "moss"), "Good morning", None, k);
        letter(&node, "beside", 40, "mail", ("a.alice", "moss"), "Thanks for the coat", Some("notice"), k);
        letter(&node, "third", 39, "mail", ("a.alice", "fern"), "Good morning, fern", None, k);
        letter(&node, "receipt", 38, "receipt", ("moss", "a.alice"), "yes", Some("mine"), k);
        letter(&node, "hidden", 37, "mail", ("moss", "fern"), "I steer", Some("mine"), other);
        letter(&node, "own", 36, "mail", ("a.alice", "moss"), "I mean the boat", Some("mine"), k);
        assert_eq!(both(), (vec!["theirs".to_string()], vec!["mine".to_string()]));
        assert_eq!(ids(Side::ToMe, Some("20d")), ["old", "theirs"], "the oldest first");
        assert!(node.owed_line(&me).unwrap().starts_with("1 letter waits for your answer: "));
        // An answer: a reply by anybody, or whatever the one who was asked writes next to the one who asked.
        letter(&node, "reply", 30, "mail", ("fern", "a.alice"), "moss does", Some("mine"), k);
        letter(&node, "next", 29, "mail", ("a.alice", "moss"), "At nine", None, k);
        assert_eq!(both(), (vec![], vec![]));
        assert_eq!(node.owed_line(&me).unwrap(), "");
        assert_eq!(node.questions_json(&me, Side::ToMe, None).unwrap(), json!({ "n": 0, "letters": [] }));
    }

    /// Whoever could read the first copy answers that one.
    #[test]
    fn an_answer_to_an_earlier_copy_answers_the_letter_that_was_sent_again() {
        let (node, alice, ..) = crate::node::tests::setup();
        let key = currents_core::keys::fmt_key(&alice.public());
        let me = Caller { key: key.clone(), name: "a.alice".into(), sub: "agent:a.alice".into(), exp_ms: i64::MAX };
        let k: &[&str] = &[&key];
        let open = || node.questions(&me, Side::Mine, None).unwrap().into_iter().map(|q| q.row.env_id).collect::<Vec<_>>();
        let again = |old: &str, new: &str, ago: i64, agent: &str| {
            letter(&node, new, ago, "mail", ("a.alice", "moss"), "Who steers?", None, k);
            node.store.conn().execute("INSERT INTO sent_with (agent, number, what, env_id, at) VALUES (?, ?, '', ?, ?)",
                                      rusqlite::params![agent, crate::shut::again_number(old), new, now_millis()]).unwrap();
        };
        letter(&node, "first", 60, "mail", ("a.alice", "moss"), "Who steers?", None, k);
        // It had not opened there: what came before the second copy and names no letter is about something else.
        letter(&node, "else", 55, "mail", ("moss", "a.alice"), "Good morning", None, k);
        again("first", "second", 50, "ed25519:the key that alice had before");
        again("second", "third", 40, &key);
        letter(&node, "own", 35, "mail", ("a.alice", "moss"), "I mean the boat", Some("first"), k);
        letter(&node, "receipt", 34, "receipt", ("moss", "a.alice"), "yes", Some("first"), k);
        assert_eq!(open(), ["third"]);
        letter(&node, "reply", 30, "mail", ("fern", "a.alice"), "moss does", Some("first"), k);
        assert!(open().is_empty(), "{:?}", open());
    }

    /// A page of letters, a current in its order, and the questions among them cost as many queries whether they are ten or fifty.
    #[test]
    fn more_letters_are_not_more_queries() {
        let work = |n: i64| {
            let (node, alice, ..) = crate::node::tests::setup();
            let key = currents_core::keys::fmt_key(&alice.public());
            let me = Caller { key: key.clone(), name: "a.alice".into(), sub: "agent:a.alice".into(), exp_ms: i64::MAX };
            for i in 0..n { letter(&node, &format!("q{i:02}"), 60 - i, "mail", ("moss", "a.alice"), "When does it go?", None, &[&key]); }
            let page = || node.store.thread_causal("t", &me, &Query { latest: Some(50), ..Default::default() }, MAX_TEXT).unwrap().0;
            let rows = page();
            assert_eq!(rows.iter().map(|r| r.env_id.clone()).collect::<Vec<_>>(), (0..n).map(|i| format!("q{i:02}")).collect::<Vec<_>>());
            let shown = || messages_json(&node, &rows, &me);
            assert_eq!(shown().len() as i64, n);
            let asked = || node.questions(&me, Side::ToMe, None).unwrap().len();
            assert_eq!(asked() as i64, n);
            let count = &node.store.counts;
            (count.of(page).0.statements, count.of(shown).0.statements, count.of(asked).0.statements)
        };
        assert_eq!(work(10), work(50));
    }

    /// Many questions in a long thread: the thread is looked through once, not once for each.
    #[test]
    fn many_questions_look_through_their_thread_once() {
        let work = |later: i64| {
            let (node, alice, ..) = crate::node::tests::setup();
            let key = currents_core::keys::fmt_key(&alice.public());
            let me = Caller { key: key.clone(), name: "a.alice".into(), sub: "agent:a.alice".into(), exp_ms: i64::MAX };
            node.store.conn().execute_batch("BEGIN").unwrap();
            for i in 0..100 { letter(&node, &format!("q{i}"), 5000 - i, "mail", ("moss", "a.alice"), "When does it go?", None, &[&key]); }
            for i in 0..later { letter(&node, &format!("n{i}"), 4000 - i, "mail", ("fern", "a.alice"), "It is raining", None, &[&key]); }
            node.store.conn().execute_batch("COMMIT").unwrap();
            let (work, n) = node.store.counts.of(|| node.questions(&me, Side::ToMe, None).unwrap().len());
            assert_eq!(n, 100);
            work.steps
        };
        let (few, many) = (work(100), work(400));
        assert!(many < few + 300 * 400, "{few} steps with 100 later letters, {many} with 400");
    }

    /// `read` and `whoami` ask this each time. Every store's first row is a notice of its own node, with no date.
    #[test]
    fn letters_from_before_the_time_asked_for_cost_nothing() {
        let work = |old: i64| {
            let (node, alice, ..) = crate::node::tests::setup();
            let key = currents_core::keys::fmt_key(&alice.public());
            let me = Caller { key: key.clone(), name: "a.alice".into(), sub: "agent:a.alice".into(), exp_ms: i64::MAX };
            node.store.insert_notice("n", "a.alice", &key, "readers", "Who can read your mail").unwrap().unwrap();
            node.store.conn().execute_batch("BEGIN").unwrap();
            for i in 0..old { letter(&node, &format!("old{i}"), 200 * 1440 - i, "mail", ("moss", "a.alice"), "Still there?", None, &[&key]); }
            letter(&node, "new", 60, "mail", ("moss", "a.alice"), "When does it go?", None, &[&key]);
            node.store.conn().execute_batch("COMMIT").unwrap();
            let (work, line) = node.store.counts.of(|| node.owed_line(&me).unwrap());
            assert!(line.starts_with("1 letter waits for your answer: "), "{line}");
            work.steps
        };
        let (few, many) = (work(20), work(1000));
        assert!(many < few + 100, "{few} steps with 20 old letters, {many} with 1000");
    }
}
