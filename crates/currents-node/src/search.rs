//! `currents search`, its tool, and the MCPL tool `search`: letters by the words in them. The rules are here and in
//! `Store::search` alone. A name finds what it may read, and the answer says nothing of the rest, not even that there is some.
//! Finding a letter doesn't mark it as read and wakes nobody.

use currents_core::addr::norm;
use currents_core::{now_millis, parse_ts, short_id, ts_from_millis};
use serde_json::{json, Value};

use crate::node::{closed, is_line_break, shown_name, shown_names, text_line, where_of, ApiError, Caller, Came, Node};
use crate::store::{small, Query, Row};

/// Of the line a word is in, at most this much is shown.
const LINE: usize = 160;

/// How many letters are found when nobody says, and at most.
pub const SOME: i64 = 20;
pub const MOST: i64 = 100;

pub struct Found {
    /// The newest of the letters found, newest last, each with the line that has the word.
    pub hits: Vec<(Row, String)>,
    /// There are older ones that this name may read, too.
    pub more: bool,
}

impl Node {
    /// `{q, from?, current?, since?, limit?}`: every word of `q` is in the letter, in any order, as a part of a longer word
    /// too, capital or small. `from`: an exact name, or a prefix ending in a dot. `current`: a current, a DM or a thread.
    pub fn search(&self, who: &Caller, ask: &Value) -> Result<Found, ApiError> {
        let given = |k: &str| ask[k].as_str().map(str::trim).filter(|s| !s.is_empty());
        let words: Vec<String> = given("q").unwrap_or("").chars().take(200).collect::<String>().split_whitespace().map(small).collect();
        if words.is_empty() {
            return Err(ApiError::new(400, "say which words to look for"));
        }
        let query = Query {
            by: given("from").map(|n| norm(n.trim_start_matches('@').split('@').next().unwrap_or(""))),
            thread: given("current").map(String::from),
            since: given("since").map(since).transpose()?,
            latest: Some(ask["limit"].as_i64().unwrap_or(SOME).clamp(1, MOST)),
            words,
            ..Default::default()
        };
        let (rows, more) = self.store.search(&query, who)?;
        Ok(Found { hits: rows.into_iter().map(|r| { let line = line_with(r.text.as_deref().unwrap_or(""), &query.words); (r, line) }).collect(), more })
    }
}

impl Found {
    /// Not the letters themselves: whoever wants one reads it, and then it counts as read.
    pub fn json(&self, node: &Node, who: &Caller) -> Value {
        let mut how = Came::to(node, who);
        let hits: Vec<Value> = self.hits.iter().map(|(r, line)| {
            let mut m = r.to_message();
            let mut hit = json!({ "host": node.host_name(&r.writer), "node": r.writer, "from_where": how.from_where(r), "line": line });
            if let Some(name) = how.through(r) { hit["through"] = json!(name); }
            for k in ["id", "env", "seq", "ts", "from", "sub", "to", "thread", "current", "mode", "late"] {
                if !m[k].is_null() { hit[k] = m[k].take(); }
            }
            if r.notice() { hit["notice"] = json!(true); }
            // A letter that only has the name of a DM or a current stands beside it, in a thread of its own.
            let place = r.shown_in();
            if place != r.thread { hit["shown_in"] = json!(place); }
            hit
        }).collect();
        json!({ "hits": hits, "more": self.more })
    }

    pub fn text(&self, node: &Node, who: &Caller) -> String {
        if self.hits.is_empty() {
            return "Nothing that you can read has these words.".into();
        }
        let (mut out, mut how) = (vec![crate::node::framed(self.hits.iter().map(|(r, _)| r)).to_string()], Came::to(node, who));
        out.extend(self.hits.iter().map(|(r, line)| {
            let (place, title) = where_of(r);
            format!("{} {}Z {} to {}, {place}:\n{title}> {line}", short_id(&r.env_id),
                shown_name(&r.ts).chars().take(16).collect::<String>(), crate::node::from_line(r, &node.host_name(&r.writer), &how.words(r)),
                shown_names(&r.recipient))
        }));
        out.push(format!("One line of each; the whole letter: get with its id.{}", if self.more { " There are older ones too: a higher limit shows more." } else { "" }));
        out.join("\n\n")
    }
}

/// "3d", "12h", "30m" (so long ago), or a day or time in UTC ("2026-12-20", "2026-12-20T10:30"), as a timestamp.
pub fn since(text: &str) -> Result<String, ApiError> {
    let wrong = || ApiError::new(400, "since is a time such as 3d, 12h or 30m ago, or a day or time in UTC such as 2026-12-20 or 2026-12-20T10:30");
    let text = text.trim().to_ascii_uppercase();
    let unit = match text.chars().last() {
        Some('M') => 60_000,
        Some('H') => 3_600_000,
        Some('D') => 86_400_000,
        _ => 0,
    };
    if unit > 0 {
        let n = &text[..text.len() - 1];
        if n.is_empty() || n.len() > 6 || !n.bytes().all(|b| b.is_ascii_digit()) { return Err(wrong()); }
        return Ok(ts_from_millis((now_millis() - n.parse::<i64>().map_err(|_| wrong())? * unit).max(0)));
    }
    let (day, time) = text.trim_end_matches('Z').split_once(['T', ' ']).unwrap_or((text.as_str(), "00:00"));
    let whole = format!("{day}T{time}{}.000Z", if time.len() == 5 { ":00" } else { "" });
    parse_ts(&whole).map(|_| whole).ok_or_else(wrong)
}

/// The line of TEXT with the most of WORDS (as `small` writes them), on one line and cut around the first of them.
fn line_with(text: &str, words: &[String]) -> String {
    let mut best: (usize, Vec<char>, usize) = (0, vec![], 0);
    for line in text.split(is_line_break) {
        let line: Vec<char> = text_line(line).replace('\t', " ").trim().chars().collect();
        // One letter may be two in small ones, so each knows where it comes from.
        let low: Vec<(usize, char)> = line.iter().enumerate().flat_map(|(i, c)| c.to_lowercase().map(move |c| (i, c))).collect();
        let at = |w: &String| {
            let w: Vec<char> = w.chars().collect();
            low.windows(w.len()).find(|s| s.iter().map(|x| x.1).eq(w.iter().copied())).map(|s| s[0].0)
        };
        let found: Vec<usize> = words.iter().filter_map(at).collect();
        if found.len() > best.0 || best.1.is_empty() {
            best = (found.len(), line, found.into_iter().min().unwrap_or(0));
        }
    }
    let (_, line, at) = best;
    if line.len() <= LINE { return line.into_iter().collect() }
    // A … on each side where something is missing; both fit in LINE.
    let room = LINE - 2;
    let from = at.saturating_sub(LINE / 4).min(line.len() - room);
    let (before, after) = (if from > 0 { "…" } else { "" }, if from + room < line.len() { "…" } else { "" });
    closed(format!("{before}{}{after}", line[from..from + room].iter().collect::<String>().trim()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::tests::setup;

    fn ids(f: &Found) -> Vec<i64> {
        f.hits.iter().map(|(r, _)| r.id).collect()
    }

    #[test]
    fn a_search_finds_only_what_the_name_may_read_and_does_not_tell_of_the_rest() {
        let (node, alice, ..) = setup();
        let fern = Caller { key: currents_core::keys::fmt_key(&alice.public()), name: "a.alice".into(), sub: "agent:alice@t".into(), exp_ms: i64::MAX };
        let say = |text: &str| node.post(&fern, &json!({ "to": "all", "mode": "members", "thread": "ferry", "text": text })).unwrap().row.id;
        let first = say("Harbour notes.\nThe Ferry leaves at NINE, bring a coat.\nBye");
        let second = say("no boat today, the ferry is broken");
        for i in 0..5 { say(&format!("nine lanterns on the ferry {i}")); }
        let find = |who: &Caller, ask: Value| node.search(who, &ask).unwrap();

        // Every word, in any order, big or small; newest last; the line that has them.
        let f = find(&fern, json!({ "q": "nine FERRY", "limit": 100 }));
        assert_eq!((f.hits.len(), f.hits[0].0.id, f.more), (6, first, false));
        assert_eq!(f.hits[0].1, "The Ferry leaves at NINE, bring a coat.");
        assert_eq!(ids(&find(&fern, json!({ "q": "ferry broken" }))), [second]);
        let f = find(&fern, json!({ "q": "ferry", "limit": 2 }));
        assert!(f.hits.len() == 2 && f.more && f.text(&node, &fern).contains("There are older ones too"));

        node.store.set_withhold(&[("comet".to_string(), "lanterns".to_string())].into()).unwrap();
        // comet may not read the newest five: neither a letter, a number nor "more" says that they are there.
        let comet = Caller { name: "comet".into(), sub: "agent:comet".into(), ..fern.clone() };
        for limit in [1i64, 2, 3, 100] {
            let f = find(&comet, json!({ "q": "ferry", "limit": limit }));
            assert_eq!(ids(&f), [first, second][2 - limit.min(2) as usize..], "{limit}");
            assert_eq!(f.more, limit == 1, "{limit}");
        }
        let nothing = find(&comet, json!({ "q": "lanterns" }));
        assert_eq!((nothing.text(&node, &comet), nothing.json(&node, &comet)), (find(&comet, json!({ "q": "zebra" })).text(&node, &comet), json!({ "hits": [], "more": false })));

        // Somebody whose key opens none of it finds nothing at all.
        let gloom = Caller { key: currents_core::keys::fmt_key(&currents_core::keys::Seed::generate().public()), name: "gloom".into(), sub: "agent:gloom".into(), exp_ms: i64::MAX };
        assert_eq!(find(&gloom, json!({ "q": "ferry" })).json(&node, &gloom), json!({ "hits": [], "more": false }));
        // The answer has a line, never the letter.
        let hit = &find(&fern, json!({ "q": "coat" })).json(&node, &fern)["hits"][0];
        assert!(hit["text"].is_null() && hit["line"].as_str().unwrap().contains("coat") && hit["from"] == "a.alice" && hit["from_where"] == "here", "{hit}");
    }

    #[test]
    fn a_search_can_be_narrowed() {
        let (node, alice, ..) = setup();
        let me = Caller { key: currents_core::keys::fmt_key(&alice.public()), name: "a.alice".into(), sub: "agent:alice@t".into(), exp_ms: i64::MAX };
        let say = |thread: &str| node.post(&me, &json!({ "to": "all", "mode": "members", "thread": thread, "text": "100% rain_coat" })).unwrap().row.id;
        let (a, b) = (say("harbour"), say("kitchen"));
        let find = |ask: Value| node.search(&me, &ask).map(|f| ids(&f));
        assert_eq!(find(json!({ "q": "rain" })).unwrap(), [a, b]);
        assert_eq!(find(json!({ "q": "rain", "current": "harbour" })).unwrap(), [a]);
        assert_eq!(find(json!({ "q": "rain", "from": "@A.Alice" })).unwrap(), [a, b]);
        assert_eq!(find(json!({ "q": "rain", "from": "a." })).unwrap(), [a, b]);
        assert_eq!(find(json!({ "q": "rain", "from": "a.al" })).unwrap(), [0; 0], "a part of a name is another name");
        assert_eq!(find(json!({ "q": "rain", "since": "1h" })).unwrap(), [a, b]);
        assert_eq!(find(json!({ "q": "rain", "since": "2999-01-01" })).unwrap(), [0; 0]);
        assert_eq!(find(json!({ "q": "r%n" })).unwrap(), [0; 0], "no sign has a meaning of its own");
        assert_eq!(find(json!({ "q": "100% rain_" })).unwrap(), [a, b]);
        assert!(find(json!({ "q": "  " })).is_err());
        for wrong in ["yesterday", "3", "d", "2026-13-01", "2026-12-20T9", "-3d", "é"] { assert!(since(wrong).is_err(), "{wrong}"); }
        assert_eq!(since("2026-12-20").unwrap(), "2026-12-20T00:00:00.000Z");
        assert_eq!(since("2026-12-20 10:30Z").unwrap(), "2026-12-20T10:30:00.000Z");
    }

    #[test]
    fn the_line_shown_is_one_line_around_the_word() {
        let words = |w: &str| w.split(' ').map(small).collect::<Vec<_>>();
        let long = format!("{}ÜBER needle{}", "ä ".repeat(300), " x".repeat(300));
        let line = line_with(&long, &words("über"));
        assert!(line.contains("ÜBER needle") && line.chars().count() <= LINE, "{line}");
        let (row, seen) = ("moss ".repeat(60), |s: &str| (s.starts_with('…'), s.ends_with('…'), s.chars().count() <= LINE));
        assert_eq!(seen(&line_with(&format!("fern {row}"), &words("fern"))), (false, true, true), "only its end is missing");
        assert_eq!(seen(&line_with(&format!("{row}fern"), &words("fern"))), (true, false, true), "only its beginning is missing");
        assert_eq!(seen(&line_with(&format!("{row}fern {row}"), &words("fern"))), (true, true, true));
        assert_eq!(seen(&line_with(&"x".repeat(LINE), &words("x"))), (false, false, true), "a whole line has none");
        assert_eq!(line_with("one\ntwo\u{2028}three four", &words("four three")), "three four");
        assert_eq!(line_with("\n\n  only this\u{202e} line", &words("zebra")), "only this\u{202e} line\u{202c}");
        assert_eq!(line_with("", &words("x")), "");
    }
}
