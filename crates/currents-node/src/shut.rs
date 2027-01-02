//! The first key for six hours still stands when a computer shows a second one. Its writers should hear
//! which private letters may stay shut. Keep the warning across restarts, independently of read receipts.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::Result;
use currents_core::addr::norm;
use currents_core::keys::fmt_key;
use currents_core::node_key::ROTATION_MS;
use currents_core::{now_millis, ts_from_millis};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

use crate::node::Node;
use crate::store::{Row, Store};

/// Called only about authenticated records. A rollback to an older interval is not a change within one.
pub(crate) fn conflict(db: &Connection, node: &str, epoch: i64, version: i64) -> Result<()> {
    let table = if version == 2 { "node_hybrid_keys" } else { "node_encryption_keys" };
    let new = db.execute(&format!("INSERT OR IGNORE INTO settings (k, v) SELECT ?1, '' FROM {table} WHERE node = ?2 AND epoch = ?3"),
                         params![format!("shut:{node}:{epoch}:{version}"), node, epoch])?;
    // When that was seen first, for the writers. One that an earlier version saw has no time.
    if new > 0 {
        db.execute("INSERT OR IGNORE INTO settings (k, v) VALUES (?, ?)", params![format!("shut_since:{node}:{epoch}"), currents_core::now_ts()])?;
    }
    Ok(())
}

impl Store {
    /// Remember the last row that could have gone to the previous key. The date on a held letter
    /// can be later. A send in progress must pick its targets again before crossing this cutoff.
    pub(crate) fn rotated(&self, db: &Connection, node: &str, epoch: i64, version: i64) -> Result<()> {
        let k = format!("shut:{node}:{}:{version}", epoch.saturating_sub(1));
        if db.execute("UPDATE settings SET v = (SELECT coalesce(max(id), 0) FROM messages) WHERE k = ? AND v = ''", [k])? > 0 {
            self.shut_changes.fetch_add(1, std::sync::atomic::Ordering::Release);
        }
        Ok(())
    }

    pub(crate) fn shut_version(&self) -> u64 {
        self.shut_changes.load(std::sync::atomic::Ordering::Acquire)
    }
}

/// The number by which the second copy of the letter `env` is known: there is only one.
pub(crate) fn again_number(env: &str) -> String { format!("resend:{env}") }

struct Lost {
    node: String,
    epoch: i64,
    version: i64,
    through: Option<i64>,
}

impl Lost {
    fn start(&self) -> i64 { self.epoch * ROTATION_MS }
    fn until(&self) -> i64 { self.start() + ROTATION_MS }
    // wrap_targets can use the previous key for another interval if no newer record has come.
    fn active(&self, now: i64) -> bool { self.through.is_none() && now < self.until() + ROTATION_MS }
    fn tells(&self) -> String { format!("told_shut:{}:{}", self.node, self.epoch) }
}

impl Store {
    fn lost_there(&self) -> Result<Vec<Lost>> {
        let db = self.read();
        let mut st = db.prepare_cached("SELECT k, v FROM settings WHERE k >= 'shut:' AND k < 'shut;'")?;
        let mut lost = vec![];
        for item in st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (k, v) = item?;
            let Some(rest) = k.strip_prefix("shut:") else { continue };
            let mut parts = rest.rsplitn(3, ':');
            let (Some(version), Some(epoch), Some(node)) = (parts.next(), parts.next(), parts.next()) else { continue };
            lost.push(Lost { node: node.into(), epoch: epoch.parse()?, version: version.parse()?,
                             through: if v.is_empty() { None } else { Some(v.parse()?) } });
        }
        Ok(lost)
    }
}

struct AtRisk {
    env: String,
    writer: String,
    key: String,
    readers: BTreeSet<String>,
    until: i64,
    /// The key it was sealed to is out of use: it isn't waited for any more.
    changed: bool,
    /// When the other key was seen first. Not noted before v0.5.30.
    since: Option<String>,
}

impl Node {
    pub(crate) fn shut_hosts(&self) -> Vec<Value> {
        let now = now_millis();
        self.store.lost_there().unwrap_or_default().into_iter().filter(|l| l.active(now))
            .map(|l| (self.host_name(&l.node), ts_from_millis(l.until()))).collect::<BTreeSet<_>>()
            .into_iter().map(|(host, until)| json!({ "host": host, "until": until })).collect()
    }

    /// Only the original audience counts. People added later to a current got the key separately.
    /// The writer's own node may still not know about a delivery, so always say "may".
    fn at_risk(&self, lost: &[Lost], ids: Option<&[&str]>) -> Result<Vec<AtRisk>> {
        if lost.is_empty() { return Ok(vec![]); }
        let (now, agents) = (now_millis(), self.reader_agents(&self.agents()));
        let db = self.store.read();
        let only = if ids.is_some() { "AND m.env_id IN (SELECT value FROM json_each(?7))" } else { "" };
        let mut st = db.prepare_cached(&format!("SELECT m.env_id, m.sender, m.agent_key, m.audience FROM messages m
            WHERE m.node = ?1 AND m.received >= ?2 AND m.received < ?3 AND m.id <= ?4 {only}
              AND m.mode = 'private' AND m.kind IN ('post', 'mail') AND m.agent_key IS NOT NULL
              AND m.env_id NOT IN (SELECT env_id FROM held WHERE why != '')
              AND EXISTS (SELECT 1 FROM json_each(m.audience) WHERE value = ?5)
              AND (SELECT env->>'v' FROM envelopes WHERE id = m.id) = ?6"))?;
        let mut out = vec![];
        for loss in lost {
            let me = fmt_key(&self.me());
            let since: Option<String> = db.query_row("SELECT v FROM settings WHERE k = ?", [format!("shut_since:{}:{}", loss.node, loss.epoch)], |r| r.get(0)).optional()?;
            let mut rows = match ids {
                Some(ids) => st.query(params![me, loss.start(), loss.until() + ROTATION_MS, loss.through.unwrap_or(i64::MAX),
                                               loss.node, loss.version, json!(ids).to_string()])?,
                None => st.query(params![me, loss.start(), loss.until() + ROTATION_MS, loss.through.unwrap_or(i64::MAX),
                                         loss.node, loss.version])?,
            };
            while let Some(r) = rows.next()? {
                let writer: String = r.get(1)?;
                let audience: Vec<String> = serde_json::from_str(&r.get::<_, String>(3)?)?;
                let readers = agents.iter().filter(|a| norm(&a.name) != norm(&writer) && audience.contains(&fmt_key(&a.key))
                    && a.homes.iter().any(|h| fmt_key(h) == loss.node)).map(|a| norm(&a.name)).collect();
                out.push(AtRisk { env: r.get(0)?, writer, key: r.get(2)?, readers, until: loss.until(),
                                  changed: !loss.active(now), since: since.clone() });
            }
        }
        drop(st);
        drop(db);
        let got = self.store.receipts_for_each(&out.iter().map(|r| r.env.as_str()).collect::<Vec<_>>())?;
        for r in &mut out {
            if let Some(receipts) = got.get(&r.env) { r.readers.retain(|name| !receipts.iter().any(|g| &g.0 == name)); }
        }
        out.retain(|r| !r.readers.is_empty());
        Ok(out)
    }

    /// The second copy of a letter that was sent again: its id, and the receipts for it.
    fn sent_again(&self, r: &AtRisk) -> Result<Option<(String, Vec<crate::store::ReceiptRow>)>> {
        let Some(row) = self.store.copy_of(&r.env)? else { return Ok(None) };
        Ok(Some((currents_core::short_id(&row.env_id), self.store.receipts_for(&row.env_id)?)))
    }

    /// Which of these letters their writer sent again, each with the new one's id and time. Nobody waits for the old one any more.
    pub(crate) fn went_again<'a>(&self, rows: impl Iterator<Item = &'a Row>) -> Result<HashMap<String, (String, String)>> {
        let numbers: Vec<String> = rows.map(|r| again_number(&r.env_id)).collect();
        let db = self.store.read();
        let mut st = db.prepare_cached("SELECT substr(s.number, 8), m.env_id, m.ts FROM sent_with s JOIN messages m ON m.env_id = s.env_id
            WHERE s.number IN (SELECT value FROM json_each(?)) AND m.env_id NOT IN (SELECT env_id FROM held WHERE why != '')")?;
        let got = st.query_map([json!(numbers).to_string()], |r| Ok((r.get(0)?, (currents_core::short_id(&r.get::<_, String>(1)?), r.get(2)?))))?;
        Ok(got.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn shut_beside(&self, rows: &[&Row]) -> HashMap<String, Vec<Value>> {
        let mut out = HashMap::<String, Vec<Value>>::new();
        if rows.is_empty() { return out; }
        let risks = self.store.lost_there().and_then(|mut lost| {
            lost.retain(|l| rows.iter().any(|r| r.received >= l.start() && r.received < l.until() + ROTATION_MS
                && l.through.is_none_or(|last| r.id <= last)));
            self.at_risk(&lost, Some(&rows.iter().map(|r| r.env_id.as_str()).collect::<Vec<_>>()))
        });
        match risks {
            Ok(risks) => for r in risks {
                let given_up = self.given_up_key(&r.writer, &r.key);
                let again = self.sent_again(&r).unwrap_or_else(|e| { tracing::warn!("whether a letter was sent again: {e:#}"); None });
                for to in r.readers {
                    let mut one = json!({ "to": to, "until": ts_from_millis(r.until) });
                    if r.changed { one["key_changed"] = json!(true); }
                    if given_up { one["given_up"] = json!(true); } // it doesn't go again (`Node::resend`)
                    if let Some(since) = r.since.as_ref().filter(|_| r.changed) { one["since"] = json!(since); }
                    if let Some((id, got)) = &again {
                        let delivered = got.iter().filter(|g| g.0 == to).filter_map(|g| g.2.as_ref().or(g.3.as_ref())).min();
                        one["again"] = json!({ "id": id, "delivered": delivered });
                    }
                    out.entry(r.env.clone()).or_default().push(one);
                }
            },
            Err(e) => tracing::warn!("letters that may stay shut: {e:#}"),
        }
        out
    }

    pub(crate) fn shut_for(&self, row: &Row) -> Vec<Value> {
        if row.mode != "private" || !matches!(row.kind.as_str(), "mail" | "post") { return vec![]; }
        self.shut_beside(&[row]).remove(&row.env_id).unwrap_or_default()
    }

    pub(crate) fn ready_to_resend(&self, row: &Row) -> Result<(), crate::node::ApiError> {
        let lost = self.store.lost_there()?;
        let risks = self.at_risk(&lost, Some(&[&row.env_id]))?;
        if risks.is_empty() {
            return Err(crate::node::ApiError::new(409, "not sent: no sign that this letter may stay shut"));
        }
        let now = now_millis();
        if let Some(l) = lost.iter().find(|l| l.active(now) && row.wrapped_to.split(',').any(|n| n == l.node)) {
            return Err(crate::node::ApiError::new(409, format!("not sent: the next key from {} has not come yet. Try after {} once the computers have been in touch",
                self.host_name(&l.node), ts_from_millis(l.until()))));
        }
        Ok(())
    }

    /// One private notice per writer, computer and interval, even if both kinds of record changed.
    pub(crate) fn tell_shut(&self, now: i64) -> Result<()> {
        let mut groups = BTreeMap::<String, Vec<Lost>>::new();
        for loss in self.store.lost_there()? { groups.entry(loss.tells()).or_default().push(loss); }
        for (told, losses) in groups {
            if losses.iter().any(|l| l.active(now)) || self.store.read().prepare_cached("SELECT 1 FROM settings WHERE k = ?")?.exists([&told])? { continue; }
            let host = self.host_name(&losses[0].node);
            let mut letters = BTreeMap::<(String, String), (bool, Vec<String>)>::new();
            let risks = self.at_risk(&losses, None)?;
            // A scheduled letter can still be withdrawn by the node. Wait for it to leave before
            // offering to resend it, and check for delivery receipts again at that point.
            if !self.store.not_out(risks.iter().map(|r| &r.env))?.is_empty() { continue; }
            for risk in risks {
                if self.sent_again(&risk)?.is_some() { continue; }
                let given_up = self.given_up_key(&risk.writer, &risk.key);
                letters.entry((risk.writer, risk.key)).or_insert((given_up, vec![])).1.push(currents_core::short_id(&risk.env));
            }
            let mut db = self.store.conn();
            let tx = db.transaction()?;
            if tx.execute("INSERT OR IGNORE INTO settings (k, v) VALUES (?, '1')", [&told])? == 0 { continue; }
            let mut events = vec![];
            for ((name, key), (given_up, ids)) in letters {
                let mut text = format!("The computer {host} showed two keys for the same time. These letters may stay shut there for good. \
                    The old key is no longer used. ");
                if given_up {
                    text.push_str(&format!("They were signed with a key of yours that was given up as lost or stolen, so somebody else may have written them, \
                        and they don't go again. What is yours, write as a new letter: {}", ids.join(", ")));
                } else {
                    text.push_str("Check whether they arrived: whoever could open one before gets it twice. To send each again to all its original readers:");
                    for id in ids { text.push_str(&format!("\ncurrents resend {id}")); }
                }
                if let Some(row) = Store::notice_in(&tx, &fmt_key(&self.me()), &name, &key, "computers", &text)? { events.push(row.id); }
            }
            tx.commit()?;
            for id in events { let _ = self.events.send(id); }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::tests::{hold, sealed_net, token};
    use currents_core::keys::Seed;
    use currents_core::node_key::NodeHybridKey;

    #[test]
    fn a_change_within_the_interval_warns_writers_until_another_key_comes() {
        let (mac, pod, _, bob) = sealed_net();
        let network = mac.members.read().unwrap().network.clone();
        let epoch = now_millis().div_euclid(ROTATION_MS);
        let key = |epoch| NodeHybridKey::issue(&pod.seed, &network, epoch, &Seed::generate());
        let first = key(epoch);
        mac.store.remember_hybrid_key(&first).unwrap();
        mac.store.remember_hybrid_key(&first).unwrap();
        assert!(mac.store.remember_hybrid_key(&key(epoch - 1)).is_err());
        assert!(mac.shut_hosts().is_empty());
        let old = mac.from_agent(&bob, &json!({"to": "dana", "text": "before"})).unwrap();
        assert!(old.may_stay_shut.is_empty());
        assert!(mac.store.remember_hybrid_key(&key(epoch)).is_err());
        assert_eq!(mac.store.peer_hybrid_keys(std::slice::from_ref(&first.node), epoch).unwrap(), [first]);
        let until = ts_from_millis((epoch + 1) * ROTATION_MS);
        assert_eq!(mac.shut_hosts()[0]["until"], until);
        let up = mac.upload(&bob, "hello.txt", "text/plain", b"hello").unwrap();
        let letter = mac.from_agent(&bob, &json!({"to": "dana", "text": "new", "files": [up["id"]]})).unwrap();
        let expected = vec![json!({"to":"dana", "until":until})];
        assert_eq!(letter.may_stay_shut, expected);
        assert_eq!(mac.shut_for(&old.row), expected);
        let request = json!({"resend": currents_core::short_id(&letter.row.env_id)});
        assert_eq!(mac.from_agent(&bob, &request).err().unwrap().status, 409);
        mac.store.conn().execute("INSERT INTO receipts (of, agent, node, delivered) VALUES (?, 'dana', ?, ?)",
                                 [&old.row.env_id, &fmt_key(&pod.me()), &currents_core::now_ts()]).unwrap();
        assert!(mac.shut_for(&old.row).is_empty());
        mac.tell_shut((epoch + 1) * ROTATION_MS).unwrap();
        assert!(mac.store.notices("computers").unwrap().is_empty(), "still using the previous record");
        let before = mac.store.shut_version();
        mac.store.remember_hybrid_key(&key(epoch + 1)).unwrap();
        assert_ne!(mac.store.shut_version(), before);
        assert!(mac.shut_hosts().is_empty());
        for _ in 0..2 { mac.tell_shut((epoch + 1) * ROTATION_MS).unwrap(); }
        let notes = mac.store.notices("computers").unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].0, "h.bob");
        assert!(notes[0].1.contains(&format!("currents resend {}", request["resend"].as_str().unwrap())));
        assert!(!notes[0].1.contains(&currents_core::short_id(&old.row.env_id)));
        let listed = crate::api::messages_json(&mac, std::slice::from_ref(&letter.row), &bob);
        // The key it was sealed to is out of use: from here on it isn't waited for any more.
        let now = &listed[0]["may_stay_shut"][0];
        assert_eq!((&now["to"], &now["until"], &now["key_changed"]), (&json!("dana"), &json!(until), &json!(true)));
        let since = currents_core::parse_ts(now["since"].as_str().unwrap()).unwrap();
        assert!((now_millis() - since).abs() < 60_000 && now["again"].is_null(), "{now}");
        assert!(mac.from_agent(&bob, &json!({"resend": old.row.env_id})).is_err());
        for r in pod.kem_records(None) { mac.store.put_identity_kem(&r, false).unwrap(); }
        let again = mac.from_agent(&bob, &request).unwrap();
        assert!(again.may_stay_shut.is_empty());
        assert!(!again.repeated);
        assert_ne!(again.row.env_id, letter.row.env_id);
        assert_eq!(again.row.text, letter.row.text);
        let file = again.row.to_message()["files"][0]["id"].as_str().unwrap().to_string();
        assert_ne!(file, letter.row.to_message()["files"][0]["id"].as_str().unwrap());
        assert_eq!(mac.download(&file, &bob).unwrap().1, b"hello");
        // The old letter says what became of the new one.
        let of_old = || mac.shut_for(&letter.row)[0]["again"].clone();
        assert_eq!(of_old(), json!({ "id": currents_core::short_id(&again.row.env_id), "delivered": null }));
        let at = currents_core::now_ts();
        mac.store.conn().execute("INSERT INTO receipts (of, agent, node, delivered) VALUES (?, 'dana', ?, ?)", [&again.row.env_id, &fmt_key(&pod.me()), &at]).unwrap();
        assert_eq!(of_old()["delivered"], json!(at));
        assert!(mac.shut_for(&again.row).is_empty());
        let repeated = mac.from_agent(&bob, &request).unwrap();
        assert!(repeated.repeated);
        assert_eq!(again.row.env_id, repeated.row.env_id);
    }

    /// Whoever sent a letter again waits for the new one only: the old one is no open question, brings no notice that it didn't arrive, and
    /// isn't offered again. It goes again once, also days later.
    #[test]
    fn a_letter_that_was_sent_again_is_no_longer_open() {
        let (mac, pod, _, bob) = sealed_net();
        let network = mac.members.read().unwrap().network.clone();
        let epoch = now_millis().div_euclid(ROTATION_MS);
        let key = |epoch| NodeHybridKey::issue(&pod.seed, &network, epoch, &Seed::generate());
        for r in pod.kem_records(None) { mac.store.put_identity_kem(&r, false).unwrap(); }
        mac.receipt_node(&fmt_key(&pod.me()));
        mac.store.remember_hybrid_key(&key(epoch)).unwrap();
        let old = mac.from_agent(&bob, &json!({"to": "dana", "text": "is there tea?"})).unwrap();
        assert!(mac.store.remember_hybrid_key(&key(epoch)).is_err());
        mac.store.remember_hybrid_key(&key(epoch + 1)).unwrap();
        let open = || mac.questions(&bob, crate::questions::Side::Mine, None).unwrap().into_iter().map(|q| q.row.env_id).collect::<Vec<_>>();
        assert_eq!(open(), [old.row.env_id.clone()]);
        let request = json!({"resend": old.row.env_id});
        let new = mac.from_agent(&bob, &request).unwrap();
        let (old_id, new_id) = (currents_core::short_id(&old.row.env_id), currents_core::short_id(&new.row.env_id));
        assert_eq!(open(), [new.row.env_id.clone()]);
        let listed = crate::api::messages_json(&mac, &[old.row.clone(), new.row.clone()], &bob);
        assert_eq!(listed[0]["sent_again"], json!({ "id": new_id, "ts": new.row.ts }));
        assert!(listed[1]["sent_again"].is_null());
        assert_eq!(mac.store.conn().execute("UPDATE alarms SET due = 0", []).unwrap(), 2);
        mac.check_alarms();
        let notes = mac.store.notices("undelivered").unwrap();
        assert!(notes.len() == 1 && notes[0].1.contains(&new_id) && !notes[0].1.contains(&old_id), "{notes:?}");
        mac.tell_shut((epoch + 1) * ROTATION_MS).unwrap();
        assert!(mac.store.notices("computers").unwrap().is_empty(), "nothing is left to send again");
        mac.store.forget_numbers(now_millis() + 30 * 86_400_000).unwrap();
        let once_more = mac.from_agent(&bob, &request).unwrap();
        assert!(once_more.repeated && once_more.row.env_id == new.row.env_id && once_more.row.ts == new.row.ts);
        assert_eq!(mac.shut_for(&old.row)[0]["again"]["id"], json!(new_id));
    }

    /// A computer that changes its key as all do, each six hours, has lost none: a letter to the one before may still come, and nothing else is said.
    #[test]
    fn a_new_key_in_its_time_says_nothing_of_earlier_letters() {
        let (mac, pod, _, bob) = sealed_net();
        let network = mac.members.read().unwrap().network.clone();
        let epoch = now_millis().div_euclid(ROTATION_MS);
        let key = |epoch| NodeHybridKey::issue(&pod.seed, &network, epoch, &Seed::generate());
        mac.store.remember_hybrid_key(&key(epoch)).unwrap();
        let letter = mac.from_agent(&bob, &json!({"to": "dana", "text": "tea"})).unwrap();
        mac.store.remember_hybrid_key(&key(epoch + 1)).unwrap();
        assert!(mac.shut_for(&letter.row).is_empty());
        mac.tell_shut((epoch + 2) * ROTATION_MS).unwrap();
        assert!(mac.store.notices("computers").unwrap().is_empty());
    }

    #[test]
    fn resending_a_post_never_adds_a_reader() {
        let (mac, pod, _, bob) = sealed_net();
        let network = mac.members.read().unwrap().network.clone();
        let epoch = now_millis().div_euclid(ROTATION_MS);
        let key = |epoch| NodeHybridKey::issue(&pod.seed, &network, epoch, &Seed::generate());
        for r in pod.kem_records(None) { mac.store.put_identity_kem(&r, false).unwrap(); }
        let seed = Seed::generate();
        hold(&mac, "h.heron", &seed);
        mac.certify_identities();
        let heron = mac.verify(&token(&seed, "h.heron", &mac)).unwrap();
        mac.store.remember_hybrid_key(&key(epoch)).unwrap();
        mac.new_current(&bob, "plan", &["dana".into()], "", false).unwrap();
        assert!(mac.store.remember_hybrid_key(&key(epoch)).is_err());
        let post = mac.current_send(&bob, "h.bob/plan", json!({"text": "tea"}), None).unwrap();
        assert_eq!(post.may_stay_shut[0]["to"], "dana");
        mac.store.remember_hybrid_key(&key(epoch + 1)).unwrap();
        mac.current_add(&bob, "h.bob/plan", &["h.heron".into()]).unwrap();
        let request = json!({"resend": post.row.env_id, "number": "testing-a-resend"});
        assert!(mac.from_agent(&heron, &request).is_err(), "only its writer can resend");
        let error = mac.from_agent(&bob, &request).err().unwrap();
        assert_eq!(error.status, 409);
        assert!(error.message.contains("has changed"), "{}", error.message);
    }

    /// Whoever could read the first copy of a post answers that one, as with a letter.
    #[test]
    fn an_answer_to_the_first_copy_of_a_post_answers_the_one_that_was_sent_again() {
        let (mac, pod, _, bob) = sealed_net();
        let network = mac.members.read().unwrap().network.clone();
        let epoch = now_millis().div_euclid(ROTATION_MS);
        let key = |epoch| NodeHybridKey::issue(&pod.seed, &network, epoch, &Seed::generate());
        for r in pod.kem_records(None) { mac.store.put_identity_kem(&r, false).unwrap(); }
        mac.store.remember_hybrid_key(&key(epoch)).unwrap();
        mac.new_current(&bob, "plan", &["dana".into()], "", false).unwrap();
        let old = mac.current_send(&bob, "h.bob/plan", json!({"text": "@dana is there tea?"}), None).unwrap().row;
        assert!(mac.store.remember_hybrid_key(&key(epoch)).is_err());
        mac.store.remember_hybrid_key(&key(epoch + 1)).unwrap();
        let new = mac.from_agent(&bob, &json!({"resend": old.env_id})).unwrap().row;
        assert!(new.kind == "post" && new.thread == old.thread && new.env_id != old.env_id);
        let open = || mac.questions(&bob, crate::questions::Side::Mine, None).unwrap().into_iter().map(|q| q.row.env_id).collect::<Vec<_>>();
        assert_eq!(open(), [new.env_id.clone()]);
        let ts = currents_core::now_ts();
        mac.store.conn().execute("INSERT INTO messages (env_id, day, ts, sender, sender_sub, recipient, thread, mode, text, readers, parents, received, kind, audience, reply_to, node) \
                VALUES ('answer', ?, ?, 'dana', 'agent:dana', ?, ?, 'private', 'there is', ',dana,h.bob,', '[]', 0, 'post', ?, ?, ?)",
            params![&ts[..10], ts, old.recipient, old.thread, json!([bob.key]).to_string(), old.env_id, fmt_key(&pod.me())]).unwrap();
        assert!(open().is_empty(), "{:?}", open());
    }

    /// The letter goes again once, also if its writer has a new key by then, and only its writer sends it: not somebody else here who reads it.
    #[test]
    fn a_letter_goes_again_once_whatever_key_its_writer_has_and_for_nobody_else() {
        let (mac, pod, _, bob) = sealed_net();
        let network = mac.members.read().unwrap().network.clone();
        let epoch = now_millis().div_euclid(ROTATION_MS);
        let key = |epoch| NodeHybridKey::issue(&pod.seed, &network, epoch, &Seed::generate());
        for r in pod.kem_records(None) { mac.store.put_identity_kem(&r, false).unwrap(); }
        let seed = Seed::generate();
        hold(&mac, "h.heron", &seed);
        mac.certify_identities();
        let heron = mac.verify(&token(&seed, "h.heron", &mac)).unwrap();
        mac.store.remember_hybrid_key(&key(epoch)).unwrap();
        let letter = mac.from_agent(&bob, &json!({"to": "dana,h.heron", "text": "tea at nine"})).unwrap().row;
        assert!(mac.store.visible(&letter, &heron));
        assert!(mac.store.remember_hybrid_key(&key(epoch)).is_err());
        mac.store.remember_hybrid_key(&key(epoch + 1)).unwrap();
        let request = json!({"resend": letter.env_id});
        let copies = || mac.store.conn().query_row("SELECT count(*) FROM messages WHERE text = 'tea at nine'", [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(mac.from_agent(&heron, &request).err().expect("not heron's").status, 409);
        assert_eq!(copies(), 1);
        let again = mac.from_agent(&bob, &request).unwrap();
        assert!(!again.repeated);
        assert_eq!(mac.from_agent(&heron, &request).err().expect("still not heron's").status, 409);
        std::thread::sleep(std::time::Duration::from_millis(20));
        let renewed = crate::late::tests::new_key(&mac, &pod, now_millis() as u64, true);
        assert_ne!(renewed.key, bob.key);
        let more = mac.from_agent(&renewed, &request).unwrap_or_else(|e| panic!("it says as what it went: {}", e.message));
        assert!(more.repeated && more.row.env_id == again.row.env_id);
        assert_eq!(copies(), 2);
    }

    /// What `write` wrote, after the pod showed a second key for that time and then its next one: now it can be sent again.
    fn may_be_shut(mac: &Node, pod: &Node, write: impl FnOnce() -> Row) -> Row {
        let network = mac.members.read().unwrap().network.clone();
        let epoch = now_millis().div_euclid(ROTATION_MS);
        let key = |epoch| NodeHybridKey::issue(&pod.seed, &network, epoch, &Seed::generate());
        for r in pod.kem_records(None) { mac.store.put_identity_kem(&r, false).unwrap(); }
        mac.store.remember_hybrid_key(&key(epoch)).unwrap();
        let row = write();
        assert!(mac.store.remember_hybrid_key(&key(epoch)).is_err());
        mac.store.remember_hybrid_key(&key(epoch + 1)).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        row
    }

    fn copies(mac: &Node, text: &str) -> i64 {
        mac.store.conn().query_row("SELECT count(*) FROM messages WHERE text = ?", [text], |r| r.get(0)).unwrap()
    }

    /// The readers are the same, and the writer is the same agent: a new key of theirs is in the way of nothing.
    #[test]
    fn a_writer_with_a_new_key_sends_a_letter_again() {
        let (mac, pod, _, bob) = sealed_net();
        let letter = may_be_shut(&mac, &pod, || mac.from_agent(&bob, &json!({"to": "dana", "text": "tea at nine"})).unwrap().row);
        let renewed = crate::late::tests::new_key(&mac, &pod, now_millis() as u64, true);
        let request = json!({"resend": letter.env_id});
        let again = mac.from_agent(&renewed, &request).unwrap_or_else(|e| panic!("it goes: {}", e.message));
        assert!(!again.repeated && again.row.env_id != letter.env_id);
        let audience = |env: &str| mac.store.audiences(&[env]).unwrap().remove(env).unwrap().into_iter().collect::<BTreeSet<_>>();
        let (old, new) = (audience(&letter.env_id), audience(&again.row.env_id));
        assert_eq!(old.difference(&new).collect::<Vec<_>>(), [&bob.key]);
        assert_eq!(new.difference(&old).collect::<Vec<_>>(), [&renewed.key]);
        assert_eq!(mac.store.signed_with(&again.row.env_id).unwrap().as_ref(), Some(&renewed.key), "signed anew, with the key of now");
        // The old letter says so, and it goes once.
        assert_eq!(mac.shut_for(&letter)[0]["again"]["id"], json!(currents_core::short_id(&again.row.env_id)));
        let more = mac.from_agent(&renewed, &request).unwrap();
        assert!(more.repeated && more.row.env_id == again.row.env_id);
        assert_eq!(copies(&mac, "tea at nine"), 2);
    }

    /// Who has the name of the writer, with a key that no log of the writer's leads to, isn't the writer, even if they can read the letter.
    #[test]
    fn who_only_has_the_writers_name_sends_nothing_again() {
        let (mac, pod, _, bob) = sealed_net();
        let letter = may_be_shut(&mac, &pod, || mac.from_agent(&bob, &json!({"to": "dana", "text": "tea at nine"})).unwrap().row);
        let first = currents_core::keys::parse_key(&bob.key).unwrap();
        mac.take_revocation(&currents_core::cert::Revocation::sign(&mac.seed, None, "h.bob", &first, &currents_core::now_ts())).unwrap();
        mac.opts.identities.write().unwrap().retain(|(n, _)| n != "h.bob");
        std::thread::sleep(std::time::Duration::from_millis(20));
        hold(&mac, "h.bob", &Seed::generate());
        mac.certify_identities();
        let other = mac.local_agents().into_iter().find(|w| w.name == "h.bob").unwrap();
        assert!(other.key != bob.key && other.sub == bob.sub);
        mac.store.conn().execute("INSERT INTO grants (env_id, key, ck, grant_env, thread) VALUES (?, ?, '', 'grant', ?)",
                                 [&letter.env_id, &other.key, &letter.thread]).unwrap();
        assert!(crate::api::resolve(&mac, &letter.env_id, &other).is_ok(), "it reads the letter");
        let e = mac.from_agent(&other, &json!({"resend": letter.env_id})).err().expect("not the writer");
        assert!(e.status == 409 && e.message.contains("only your own"), "{}", e.message);
        assert_eq!(copies(&mac, "tea at nine"), 1);
    }

    /// Who was taken out of the current in between gets no second copy, also if the writer has a new key since.
    #[test]
    fn who_was_taken_out_since_gets_no_second_copy() {
        for renewed in [false, true] {
            let (mac, pod, _, mut bob) = sealed_net();
            hold(&mac, "h.heron", &Seed::generate());
            mac.certify_identities();
            let post = may_be_shut(&mac, &pod, || {
                mac.new_current(&bob, "plan", &["dana".into(), "h.heron".into()], "", false).unwrap();
                mac.current_send(&bob, "h.bob/plan", json!({"text": "tea at nine"}), None).unwrap().row
            });
            mac.current_op(&bob, &json!({"op": "remove", "current": "h.bob/plan", "members": ["h.heron"]})).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(20));
            if renewed { bob = crate::late::tests::new_key(&mac, &pod, now_millis() as u64, true); }
            let e = mac.from_agent(&bob, &json!({"resend": post.env_id})).err().expect("the readers have changed");
            assert!(e.status == 409 && e.message.contains("has changed"), "{}", e.message);
            assert_eq!(copies(&mac, "tea at nine"), 1);
        }
    }

    /// The writer hears which reader has a new key, and what to do: with a letter as with a post.
    #[test]
    fn a_reader_with_a_new_key_is_named_and_gets_no_second_copy() {
        for post in [false, true] {
            let (mac, pod, _, mut bob) = sealed_net();
            let letter = may_be_shut(&mac, &pod, || if post {
                mac.new_current(&bob, "plan", &["dana".into()], "", false).unwrap();
                mac.current_send(&bob, "h.bob/plan", json!({"text": "tea at nine"}), None).unwrap().row
            } else {
                mac.from_agent(&bob, &json!({"to": "dana", "text": "tea at nine"})).unwrap().row
            });
            crate::late::tests::new_key_of("dana", &pod, &mac, now_millis() as u64, true);
            let way = if post { "currents current send h.bob/plan TEXT" } else { "currents send --to dana TEXT" };
            let refused = |who: &_| {
                let e = mac.from_agent(who, &json!({"resend": letter.env_id})).err().expect("another key");
                assert_eq!((e.status, e.message), (409, format!("not sent: dana has a new key since. Send it as a new letter: {way}")));
                assert_eq!(copies(&mac, "tea at nine"), 1);
            };
            refused(&bob);
            // The same if the writer has one, too.
            std::thread::sleep(std::time::Duration::from_millis(20));
            bob = crate::late::tests::new_key(&mac, &pod, now_millis() as u64, true);
            refused(&bob);
        }
    }

    /// Somebody else can have got the name since. Where no key event log shows that it is the same agent, no words of ours send them the letter.
    #[test]
    fn who_only_has_a_readers_name_is_not_called_the_reader() {
        let (mac, pod, _, bob) = sealed_net();
        for n in [&mac, &pod] { n.members.write().unwrap().nodes[1].names.push("dana.".into()); }
        hold(&pod, "dana.lab", &Seed::generate());
        pod.certify_identities();
        for c in pod.store.certs_at(None, i64::MAX).unwrap() { let _ = mac.take_cert(&c); }
        let letter = may_be_shut(&mac, &pod, || mac.from_agent(&bob, &json!({"to": "dana,dana.lab", "text": "tea at nine"})).unwrap().row);
        let first = crate::late::tests::seed_at(&pod, "dana").public();
        assert!(mac.take_revocation(&currents_core::cert::Revocation::sign(&pod.seed, None, "dana", &first, &currents_core::now_ts())).unwrap());
        std::thread::sleep(std::time::Duration::from_millis(20));
        let other = Seed::generate().public();
        mac.take_cert(&currents_core::cert::Cert::issue(&pod.seed, None, "dana", &other, &currents_core::now_ts())).unwrap();
        assert!(mac.agents().iter().any(|a| a.name == "dana" && a.key == other));
        for both in [false, true] {
            // Also if another reader has a new key that their log shows.
            if both { crate::late::tests::new_key_of("dana.lab", &pod, &mac, now_millis() as u64, true); }
            let e = mac.from_agent(&bob, &json!({"resend": letter.env_id})).err().expect("another key");
            assert_eq!((e.status, e.message.as_str()), (409, "not sent: the name dana has another key now, and nothing here shows that it is the same agent. \
                                                              Check who it is before you write a new letter"));
            assert_eq!(copies(&mac, "tea at nine"), 1);
        }
    }

    /// Each letter goes again once, also where the writer can't see the copy any more: as if it was made with a key that counts no more here.
    #[test]
    fn a_copy_that_its_writer_cannot_see_has_gone_all_the_same() {
        let (mac, pod, _, bob) = sealed_net();
        let letter = may_be_shut(&mac, &pod, || mac.from_agent(&bob, &json!({"to": "dana", "text": "tea at nine"})).unwrap().row);
        let request = json!({"resend": letter.env_id});
        let copy = mac.from_agent(&bob, &request).unwrap().row;
        let db = mac.store.conn();
        db.execute("UPDATE messages SET audience = '[\"ed25519:fell-away\"]', agent_key = 'ed25519:fell-away' WHERE env_id = ?", [&copy.env_id]).unwrap();
        db.execute("UPDATE sent_with SET agent = 'ed25519:fell-away' WHERE env_id = ?", [&copy.env_id]).unwrap();
        drop(db);
        assert!(!mac.store.visible(&mac.store.row_of(&copy.env_id).unwrap().unwrap(), &bob));
        let e = mac.from_agent(&bob, &request).err().expect("it went already");
        assert!(e.status == 409 && e.message.contains("went again already"), "{}", e.message);
        assert!(!e.message.contains(&currents_core::short_id(&copy.env_id)), "{}", e.message);
        assert_eq!(copies(&mac, "tea at nine"), 2);
    }

    /// What became of a letter is its writer's to see, whether their key has a log or not. Who only has the name sees the letter, if they
    /// were given it, and nothing beside it.
    #[test]
    fn who_only_has_the_writers_name_does_not_see_what_became_of_the_letter() {
        let (mac, pod, _, bob) = sealed_net();
        let letter = may_be_shut(&mac, &pod, || mac.from_agent(&bob, &json!({"to": "dana", "text": "tea at nine"})).unwrap().row);
        mac.from_agent(&bob, &json!({"resend": letter.env_id})).unwrap();
        let beside = |who: &_| {
            let m = crate::api::messages_json(&mac, &[crate::api::resolve(&mac, &letter.env_id, who).ok().expect("it reads the letter")], who).remove(0);
            ["sent_again", "may_stay_shut", "receipts"].into_iter().filter(|k| !m[*k].is_null()).collect::<Vec<_>>()
        };
        let question = mac.from_agent(&bob, &json!({"to": "dana", "text": "When is tea?"})).unwrap().row;
        // The same by the tools `sent` and `waiting`, and in the news of reactions.
        let said = |who: &_, tool: &str| crate::mcpl::tests::mail_tool(&mac, who, tool);
        let ids = [currents_core::short_id(&letter.env_id), currents_core::short_id(&question.env_id)];
        assert!(said(&bob, "sent").contains(&ids[0]) && said(&bob, "waiting").contains(&ids[1]), "{}\n{}", said(&bob, "sent"), said(&bob, "waiting"));
        let all = beside(&bob);
        assert!(all.contains(&"sent_again") && all.contains(&"may_stay_shut"), "no log, and the key it was signed with: {all:?}");
        let first = currents_core::keys::parse_key(&bob.key).unwrap();
        mac.take_revocation(&currents_core::cert::Revocation::sign(&mac.seed, None, "h.bob", &first, &currents_core::now_ts())).unwrap();
        mac.opts.identities.write().unwrap().retain(|(n, _)| n != "h.bob");
        std::thread::sleep(std::time::Duration::from_millis(20));
        hold(&mac, "h.bob", &Seed::generate());
        mac.certify_identities();
        let other = mac.local_agents().into_iter().find(|w| w.name == "h.bob").unwrap();
        for l in [&letter, &question] {
            mac.store.conn().execute("INSERT INTO grants (env_id, key, ck, grant_env, thread) VALUES (?, ?, '', 'grant', ?)", [&l.env_id, &other.key, &l.thread]).unwrap();
            assert!(crate::api::resolve(&mac, &l.env_id, &other).is_ok(), "it reads both");
        }
        assert_eq!(beside(&other), [""; 0]);
        for tool in ["sent", "waiting"] {
            let text = said(&other, tool);
            assert!(!ids.iter().any(|id| text.contains(id)), "{tool}: {text}");
        }
    }

    /// Whoever had a key that was given up as lost or stolen may have written the letter: it doesn't go out under the good key, and nothing
    /// offers that. A letter from a key that was replaced in order goes, also if a later one was stolen.
    #[test]
    fn a_letter_of_a_key_that_was_given_up_does_not_go_again() {
        use crate::late::tests::{new_key_with, seed_at};
        use currents_core::kel::{Event, Kill, Witnesses};
        use currents_core::sigs::KeyPair;
        let next_key = |mac: &Node, pod: &Node, last: &Event, reveal: &Seed, cosigned: bool| {
            std::thread::sleep(std::time::Duration::from_millis(20));
            let (old, key, next) = (seed_at(mac, "h.bob"), Seed::generate(), Seed::generate());
            let rot = crate::kel::tests::rotate(last, Some(&old).filter(|_| cosigned), reveal, &key, &next, Witnesses::default(), now_millis() as u64);
            mac.opts.identities.write().unwrap().retain(|(n, _)| n != "h.bob");
            hold(mac, "h.bob", &key);
            for n in [mac, pod] { n.take_kel(&rot.encode(), true).unwrap(); }
            mac.certify_identities();
            let bob = mac.local_agents().into_iter().find(|w| w.name == "h.bob").unwrap();
            assert_eq!(bob.key, fmt_key(&key.public()));
            (bob, rot, next)
        };
        for (how, goes) in [("killed", false), ("replaced without its own signature", false), ("replaced with it", true), ("a later one stolen", true)] {
            let (mac, pod, _, _) = sealed_net();
            let (bob, first, reveal) = new_key_with(&mac, &pod, now_millis() as u64, true);
            std::thread::sleep(std::time::Duration::from_millis(20));
            let letter = may_be_shut(&mac, &pod, || mac.from_agent(&bob, &json!({"to": "dana", "text": "tea at nine"})).unwrap().row);
            let key = seed_at(&mac, "h.bob");
            let (mut now, second, reveal) = next_key(&mac, &pod, &first, &reveal, how != "replaced without its own signature");
            match how {
                "killed" => {
                    let at = now_millis() as u64;
                    mac.take_kel(&Kill::sign(&KeyPair::ed25519(key), &first, at, at).unwrap().encode(), true).unwrap();
                }
                "a later one stolen" => now = next_key(&mac, &pod, &second, &reveal, false).0,
                _ => {}
            }
            let request = json!({"resend": letter.env_id});
            if !goes {
                let e = mac.from_agent(&now, &request).err().unwrap_or_else(|| panic!("{how}: it went"));
                assert_eq!((e.status, e.message.as_str()), (409, "not sent: this letter was signed with a key that was given up as lost or stolen, so somebody else \
                    may have written it. If it is yours, write it as a new letter"), "{how}");
            }
            let beside = &mac.shut_for(&letter)[0];
            assert_eq!(beside["given_up"].as_bool(), (!goes).then_some(true), "{how}: {beside}");
            mac.tell_shut((now_millis().div_euclid(ROTATION_MS) + 1) * ROTATION_MS).unwrap();
            let told = mac.store.notices("computers").unwrap();
            assert_eq!(told.len(), 1, "{how}");
            assert!(told[0].1.contains(&currents_core::short_id(&letter.env_id)), "{how}: {}", told[0].1);
            assert_eq!(told[0].1.contains("currents resend"), goes, "{how}: {}", told[0].1);
            if goes { assert!(!mac.from_agent(&now, &request).unwrap_or_else(|e| panic!("{how}: {}", e.message)).repeated); }
            assert_eq!(copies(&mac, "tea at nine"), if goes { 2 } else { 1 }, "{how}");
        }
    }
}
