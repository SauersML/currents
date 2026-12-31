//! Who was refused while nothing went out in a current (`put_back`, `away`) hears once when it is free again.
//!
//! Noted are the agent and the current, not the words. The note is in the store, so it outlives a restart, and goes in one write with the notice.

use anyhow::Result;
use currents_core::keys::fmt_key;
use currents_core::now_millis;
use rusqlite::params;
use serde_json::{json, Value};

use crate::node::{shown_names, ApiError, Caller, Node};
use crate::put_back::Hold;
use crate::store::Store;

const TABLE: &str = "
    CREATE TABLE IF NOT EXISTS held_refused (key TEXT NOT NULL, name TEXT NOT NULL, current TEXT NOT NULL, at INTEGER NOT NULL,
        PRIMARY KEY (key, current)) WITHOUT ROWID;";
/// So long (ms) after a refusal the program that was refused may still be waiting and send by itself (`once_known` in the client).
const ITS_OWN_TRY: i64 = 25_000;
pub(crate) const SEND_AGAIN: &str = "What you tried to send there meanwhile was refused and is not kept: if it still holds, send it again";

pub(crate) fn init(db: &rusqlite::Connection) -> Result<()> {
    db.execute_batch(TABLE)?;
    Ok(())
}

impl Store {
    fn note_refused(&self, who: &Caller, current: &str, at: i64) -> Result<()> {
        self.conn().execute("INSERT INTO held_refused (key, name, current, at) VALUES (?, ?, ?, ?) ON CONFLICT DO UPDATE SET at = excluded.at",
                            params![who.key, who.name, current, at])?;
        Ok(())
    }

    /// The agent with `key` has posted in `current`: they know that something goes out there.
    pub(crate) fn not_refused_any_more(&self, key: &str, current: &str) -> Result<()> {
        if self.read().prepare_cached("SELECT 1 FROM held_refused WHERE key = ? AND current = ?")?.exists([key, current])? {
            self.conn().execute("DELETE FROM held_refused WHERE key = ? AND current = ?", [key, current])?;
        }
        Ok(())
    }

    /// Forgets that the agent with `key` was refused in `current`. Whether they were.
    pub(crate) fn refused_no_more(tx: &rusqlite::Transaction, key: &str, current: &str) -> Result<bool> {
        Ok(tx.execute("DELETE FROM held_refused WHERE key = ? AND current = ?", [key, current])? > 0)
    }

    /// (key, name, current, when) of each refusal whose agent hasn't heard yet that it is over.
    fn refused_waiting(&self) -> Result<Vec<(String, String, String, i64)>> {
        let db = self.read();
        let mut st = db.prepare_cached("SELECT key, name, current, at FROM held_refused")?;
        let out = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(out)
    }

    fn tell_free(&self, me: &str, name: &str, key: &str, current: &str, text: &str) -> Result<Option<i64>> {
        let mut db = self.conn();
        let tx = db.transaction()?;
        let mut out = None;
        if Self::refused_no_more(&tx, key, current)? {
            if let Some(row) = Self::notice_in(&tx, me, name, key, "put-back", text)? {
                crate::wake::note_about(&tx, row.id, &[current])?;
                out = Some(row.id);
            }
        }
        tx.commit()?;
        Ok(out)
    }
}

impl Node {
    /// The refusal of something in a current that is held: in words, and for programs.
    pub(crate) fn held_error(&self, current: &str, hold: &Hold, names: &[String], word: &str, message: String) -> ApiError {
        let mut held = json!({ "code": "held", "current": current, "waits_for": hold.missing, "names": names, "word": word });
        if hold.away { held["since"] = json!(day(hold.since)); }
        if !hold.refused.is_empty() { held["out"] = json!(hold.refused); held["maker"] = json!(currents_core::current::creator_of(current)); }
        ApiError { held: Some(Box::new(held)), ..ApiError::new(409, message) }
    }

    /// `e` as it is; if it says that `current` is held, `who` hears when that is over.
    pub(crate) fn was_refused(&self, who: &Caller, current: &str, e: ApiError) -> ApiError {
        if e.held.is_some() {
            if let Err(e) = self.store.note_refused(who, current, now_millis()) { tracing::warn!("a refusal in {current} can't be noted: {e:#}"); }
        }
        e
    }

    /// Tells those who were refused in a current that is held no more. Run every few seconds.
    pub(crate) fn say_free_again(&self) -> Result<()> {
        for (key, name, current, at) in self.store.refused_waiting()? {
            // Who was taken out of it is told first, and that notice says this as well (`say_who_is_out`).
            if (0..ITS_OWN_TRY).contains(&(now_millis() - at)) || self.put_back_hold(&current)?.is_some() || !self.store.opened_changes(&current)?.is_empty() { continue; }
            let Some(state) = self.current_state(&current)?.filter(|s| s.created) else { continue };
            let shown = shown_names(&current);
            let text = if state.is_member(&name) || !state.private() {
                let known = if self.known_only_here(&current)? { "as far as known here nobody else is" } else { "it is known again who is" };
                format!("{known} in {shown}, and posts go out there: {}. {SEND_AGAIN}", shown_names(&state.members.keys().cloned().collect::<Vec<_>>().join(",")))
            } else { format!("it is known again who is in {shown}: you are not in it any more. What you tried to send there meanwhile was refused and is not kept") };
            if let Some(id) = self.store.tell_free(&fmt_key(&self.me()), &name, &key, &current, &text)? { let _ = self.events.send(id); }
        }
        Ok(())
    }

    /// Whether, and why, nothing goes out in `current` now, for `current info`.
    pub(crate) fn held_json(&self, current: &str) -> Result<Option<Value>> {
        let Some(h) = self.put_back_hold(current)? else { return Ok(None) };
        let mut out = json!({ "waits_for": h.missing });
        if h.away { out["since"] = json!(day(h.since)); }
        if !h.refused.is_empty() { out["out"] = json!(h.refused); out["maker"] = json!(currents_core::current::creator_of(current)); }
        Ok(Some(out))
    }
}

fn day(ms: i64) -> String { format!("{}Z", &currents_core::ts_from_millis(ms)[..16]) }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::away::tests::after;

    #[test]
    fn one_who_was_refused_hears_once_when_the_current_is_free() {
        let (mac, pod, _) = after(15);
        let who = mac.caller_for_tests("h.bob");
        let post = || mac.from_agent(&who, &json!({ "current": "dana/plum", "text": "tea?" }));
        let told = || -> Vec<String> {
            let db = mac.store.read();
            let mut st = db.prepare("SELECT text FROM messages WHERE thread = 'put-back'").unwrap();
            let out = st.query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
            out
        };
        let later = || { mac.store.conn().execute("UPDATE held_refused SET at = at - 60000", []).unwrap(); };
        for _ in 0..3 {
            let e = post().err().expect("refused");
            let held = e.held.expect("said for programs, too");
            assert!(e.status == 409 && e.message.starts_with("not sent: ") && held["code"] == "held" && held["waits_for"] == json!(["dana", "ops.fig"]), "{} {held}", e.message);
            assert!(e.message.find("Wait: ").unwrap() < e.message.find("--to-these").unwrap(), "{}", e.message);
        }
        later();
        mac.say_free_again().unwrap();
        assert!(told().is_empty(), "still held");
        let n = mac.asks_for_changes(&pod.me()).unwrap().unwrap();
        mac.heard_changes(&pod.me(), n, now_millis(), now_millis()).unwrap();
        for _ in 0..2 { mac.say_free_again().unwrap(); }
        assert!(told().len() == 1 && told()[0].contains("dana/plum") && told()[0].contains("is not kept"), "{:?}", told());
        post().unwrap();
    }

    #[test]
    fn one_who_sent_by_the_word_or_within_the_wait_hears_nothing() {
        let (mac, pod, _) = after(15);
        let who = mac.caller_for_tests("h.bob");
        let mut post = json!({ "current": "dana/plum", "text": "tea?" });
        let held = mac.from_agent(&who, &post).err().unwrap().held.unwrap();
        post["to_these"] = json!("00000000");
        let e = mac.from_agent(&who, &post).err().unwrap();
        assert!(e.message.starts_with("not sent: that word is for other people"), "{}", e.message);
        post["to_these"] = held["word"].clone();
        mac.from_agent(&who, &post).unwrap();
        assert!(mac.store.refused_waiting().unwrap().is_empty());
        // Refused, and free before the program that asks again by itself gives up.
        mac.from_agent(&who, &json!({ "current": "dana/plum", "text": "and cake?" })).err().unwrap();
        let n = mac.asks_for_changes(&pod.me()).unwrap().unwrap();
        mac.heard_changes(&pod.me(), n, now_millis(), now_millis()).unwrap();
        mac.say_free_again().unwrap();
        assert_eq!(mac.store.refused_waiting().unwrap().len(), 1, "not told yet");
        mac.from_agent(&who, &json!({ "current": "dana/plum", "text": "and cake?" })).unwrap();
        assert!(mac.store.refused_waiting().unwrap().is_empty());
    }
}
