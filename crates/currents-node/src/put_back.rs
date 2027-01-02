//! A computer whose folder was put back from an earlier copy.
//!
//! What was sealed to keys made after the copy doesn't open there any more, and a change of who is in a private current can be
//! among it. So once there is a sure sign of it, nothing goes out in the private currents until the changes have come once
//! more: by themselves, as keys of these changes alone, from the nodes of those who are in them (`Node::changes_for`).
//! Signs: an envelope of this node's own that it doesn't have; its own signed key record for a key it doesn't have; the
//! file of a key it had is missing. The writer can send one post all the same, with a word that stands for the names shown.

use std::collections::{HashMap, HashSet};

use anyhow::Result;
use currents_core::addr::norm;
use currents_core::current::{creator_of, dm_pair, Event, Meta, KNOWN_ADDS};
use currents_core::envelope::Envelope;
use currents_core::keys::{fmt_key, PublicKey};
use currents_core::node_key::{NodeHybridKey, ROTATION_MS};
use currents_core::now_millis;
use rusqlite::{params, OptionalExtension};

use crate::away::{AWAY, QUIET};
use crate::encryption_keys::EncryptionKeys;
use crate::node::{ApiError, Node};
use crate::store::{Step, Store};

const TABLE: &str = "
    -- Each sign that this node's folder was put back (`put_back`), and when it was seen here.
    CREATE TABLE IF NOT EXISTS put_back (n INTEGER PRIMARY KEY AUTOINCREMENT, sign TEXT NOT NULL UNIQUE, at INTEGER NOT NULL);
    -- The last sign after which it is known again who is in a current.
    CREATE TABLE IF NOT EXISTS put_back_settled (current TEXT PRIMARY KEY, n INTEGER NOT NULL) WITHOUT ROWID;
    -- The last sign after which a node has given all changes it has, and when it answered by its own clock.
    CREATE TABLE IF NOT EXISTS put_back_heard (node TEXT PRIMARY KEY, n INTEGER NOT NULL, theirs INTEGER NOT NULL) WITHOUT ROWID;
    -- Nodes to be asked once more, as a letter of theirs doesn't open here that may be a change: the first and the last such letter.
    CREATE TABLE IF NOT EXISTS put_back_ask (node TEXT PRIMARY KEY, first INTEGER NOT NULL, last INTEGER NOT NULL) WITHOUT ROWID;
    -- The key record of a node before the one in node_hybrid_keys.
    CREATE TABLE IF NOT EXISTS node_key_before (node TEXT PRIMARY KEY, record TEXT NOT NULL) WITHOUT ROWID;
    -- Changes that were shut here and opened after such a sign, until those in the current have heard of them.
    CREATE TABLE IF NOT EXISTS put_back_opened (env_id TEXT PRIMARY KEY) WITHOUT ROWID;
    -- Whom the maker of a current took out by a removal that opened and doesn't count here, or who left by such a letter, and when it was written.
    CREATE TABLE IF NOT EXISTS put_back_refused (env_id TEXT NOT NULL, current TEXT NOT NULL, name TEXT NOT NULL, ts TEXT NOT NULL,
        PRIMARY KEY (env_id, name)) WITHOUT ROWID;
    -- The keys that a node itself showed for one interval, in order; each when it differs from the last.
    CREATE TABLE IF NOT EXISTS node_keys_shown (n INTEGER PRIMARY KEY AUTOINCREMENT, node TEXT NOT NULL, epoch INTEGER NOT NULL, x TEXT NOT NULL);";

pub(crate) fn init(db: &rusqlite::Connection) -> Result<()> {
    db.execute_batch(TABLE)?;
    // What the removal says besides (`Meta`). One that v0.5.17 noted lacks it.
    let _ = db.execute("ALTER TABLE put_back_refused ADD COLUMN meta TEXT", []);
    // The one current that a sign is for (`away`); NULL: all.
    let _ = db.execute("ALTER TABLE put_back ADD COLUMN current TEXT", []);
    Ok(())
}

/// Changes in one answer.
pub(crate) const PAGE: usize = 500;
/// The newest interval that this node had a key for.
const NEWEST: &str = "newest_seal_key";
/// The node that said last that two computers use this node's key.
const TWINS: &str = "put_back_twins";

/// When the last lost key ends (ms) that the agents here have heard of.
const LOST: &str = "lost_key_told";

/// Before a node's key: the last key it had shown when somebody here said that only one computer uses it.
const ONE: &str = "one_computer:";

/// So long (ms) a node that has to be asked once more may take to answer before its members' currents are held for it.
const ASK_WAIT: i64 = 30_000;

/// So long (ms) after its answer a node that was out of touch itself in a current that was only quiet here is asked once more.
const QUIET_AGAIN: i64 = 3_600_000;

/// What a word let through: what the node adds to that post by itself goes to nobody else (`Node::may_seal_in`).
#[derive(Debug, Clone, Default)]
pub struct Pass {
    names: HashSet<String>,
    keys: HashSet<PublicKey>,
}

/// Why nothing goes out in a current now.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Hold {
    /// When the sign was seen (ms).
    pub since: i64,
    /// The members whose computers have not given their changes yet.
    pub missing: Vec<String>,
    /// The folder wasn't put back: this computer was out of touch since `since` (`away`).
    pub away: bool,
    /// Two computers use this node's key.
    pub twins: bool,
    /// Whom its maker took out by a removal that doesn't count here, or who left by such a letter. No answer ends that.
    pub refused: Vec<String>,
    /// The members who have no key any more, so that nothing is sealed to them and nobody can answer for them. If only these are left to
    /// wait for, too few of the others have answered to go without them.
    pub keyless: Vec<String>,
}

/// What `Node::asked_in` finds.
#[derive(Default)]
struct Asked {
    hold: Option<Hold>,
    /// Nothing is held, but it goes on without members who have no key any more: this node may still lack a change that only they knew, and
    /// it is held again as soon as one of them has a key.
    without: bool,
    /// Nothing is held after an absence only because nobody is left in it but its maker, whose computers haven't all answered. Nobody has
    /// vouched for that: so it isn't settled, and this node says that it is unsure of it.
    alone: bool,
}

/// The computers of each agent known here, and the trust file, both as they were at one moment (`Node::known_homes`).
pub(crate) struct Homes {
    /// By the name as `norm` gives it. Several agents can have one: then the computers of all of them.
    by_name: HashMap<String, HashSet<PublicKey>>,
    list: currents_core::MemberList,
}

impl Homes {
    /// The computers of the agents known here by this name.
    pub(crate) fn at(&self, name: &str) -> Option<&HashSet<PublicKey>> {
        self.by_name.get(name)
    }

    /// The computers of `name`, with those in `vouched`. None: there is no agent of that name.
    fn of(&self, name: &str, vouched: &HashMap<String, HashSet<PublicKey>>) -> Option<HashSet<PublicKey>> {
        match (self.by_name.get(name), vouched.get(name)) {
            (Some(a), Some(b)) => Some(a | b),
            (a, b) => a.or(b).cloned(),
        }
    }
}

fn by_name(agents: &[currents_core::Agent]) -> HashMap<String, HashSet<PublicKey>> {
    let mut out: HashMap<String, HashSet<PublicKey>> = HashMap::new();
    for a in agents { out.entry(norm(&a.name)).or_default().extend(a.homes.iter().copied()); }
    out
}

impl Asked {
    fn held(hold: Option<Hold>) -> Asked { Asked { hold, ..Default::default() } }
}

impl Store {
    /// Keeps a sign, and with it the changes `opened`, of which the agents here are still to hear. False if it is known: then nothing changes.
    fn put_back_sign(&self, sign: &str, at: i64, opened: &[String]) -> Result<bool> {
        let mut db = self.conn();
        let tx = db.transaction()?;
        let new = tx.execute("INSERT OR IGNORE INTO put_back (sign, at) VALUES (?, ?)", params![sign, at])? > 0;
        for id in opened.iter().filter(|_| new) { tx.execute("INSERT OR IGNORE INTO put_back_opened (env_id) VALUES (?)", [id])?; }
        tx.commit()?;
        Ok(new)
    }

    /// Keeps the sign that `current` was out of touch since `since`. False if it is known.
    pub(crate) fn away_sign(&self, current: &str, since: i64, at: i64) -> Result<bool> {
        self.sign_in(&format!("{AWAY}{since}:{current}"), current, at)
    }

    /// Keeps the sign that the others in `current` wrote nothing for long from `since` on. It holds nothing, and all are asked as after any other.
    /// Under no name of a current, so that a version before this one holds nothing for it either.
    pub(crate) fn quiet_sign(&self, current: &str, since: i64, at: i64) -> Result<bool> {
        self.sign_in(&format!("{QUIET}{since}:{current}"), &format!("{QUIET}{current}"), at)
    }

    fn sign_in(&self, sign: &str, current: &str, at: i64) -> Result<bool> {
        let db = self.conn();
        // INSERT OR IGNORE alone still advances sqlite_sequence. Rechecking an old absence on
        // a restart should work even with no room for a single more write.
        if db.prepare_cached("SELECT 1 FROM put_back WHERE sign = ?")?.exists([sign])? { return Ok(false); }
        Ok(db.execute("INSERT OR IGNORE INTO put_back (sign, at, current) VALUES (?, ?, ?)", params![sign, at, current])? > 0)
    }

    /// The last sign that the folder was put back: (its number, when it was seen).
    fn put_back_last(&self) -> Result<Option<(i64, i64)>> {
        Ok(self.read().prepare_cached("SELECT n, at FROM put_back WHERE current IS NULL ORDER BY n DESC LIMIT 1")?.query_row([], |r| Ok((r.get(0)?, r.get(1)?))).optional()?)
    }

    /// The number of the last sign of any kind: up to there the others are asked.
    fn last_sign(&self) -> Result<Option<i64>> {
        Ok(self.read().query_row("SELECT max(n) FROM put_back", [], |r| r.get(0))?)
    }

    /// The last sign for `current`: (its number, when it was seen, since when out of touch if it is of that kind and no other is open).
    fn sign_for(&self, current: &str) -> Result<Option<(i64, i64, Option<i64>)>> {
        let settled = self.number("SELECT n FROM put_back_settled WHERE current = ?", current)?;
        let copy = self.put_back_last()?;
        let away: Option<(i64, i64, String)> = self.read().prepare_cached("SELECT n, at, sign FROM put_back WHERE current = ? ORDER BY n DESC LIMIT 1")?
            .query_row([current], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
        Ok(match (copy, away) {
            (Some((n, at)), None) => Some((n, at, None)),
            (Some((n, at)), Some((m, ..))) if n > m => Some((n, at, None)),
            (copy, Some((m, at, sign))) => {
                let open = copy.is_some_and(|(n, _)| n > settled);
                let since = sign[AWAY.len()..].split(':').next().and_then(|t| t.parse().ok()).unwrap_or(at);
                Some((m, at, (!open).then_some(since)))
            }
            (None, None) => None,
        })
    }

    /// The last sign that the others in `current` were quiet: (its number, when it was seen, since when).
    fn quiet_in(&self, current: &str) -> Result<Option<(i64, i64, i64)>> {
        let last: Option<(i64, i64, String)> = self.read().prepare_cached("SELECT n, at, sign FROM put_back WHERE current = ? ORDER BY n DESC LIMIT 1")?
            .query_row([format!("{QUIET}{current}")], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
        Ok(last.map(|(n, at, sign)| (n, at, sign[QUIET.len()..].split(':').next().and_then(|t| t.parse().ok()).unwrap_or(at))))
    }

    /// Whether it isn't known yet who is in `current` after a sign that holds it.
    pub(crate) fn is_held_for_a_sign(&self, current: &str) -> Result<bool> {
        let settled = self.number("SELECT n FROM put_back_settled WHERE current = ?", current)?;
        Ok(self.sign_for(current)?.is_some_and(|(n, ..)| n > settled))
    }

    fn number(&self, sql: &str, of: &str) -> Result<i64> {
        Ok(self.read().prepare_cached(sql)?.query_row([of], |r| r.get(0)).optional()?.unwrap_or(0))
    }

    fn setting(&self, k: &str) -> Result<Option<String>> {
        Ok(self.read().prepare_cached("SELECT v FROM settings WHERE k = ?")?.query_row([k], |r| r.get(0)).optional()?)
    }

    fn put_setting(&self, k: &str, v: &str) -> Result<()> {
        self.conn().execute("INSERT INTO settings (k, v) VALUES (?, ?) ON CONFLICT DO UPDATE SET v = excluded.v", [k, v])?;
        Ok(())
    }

    /// Tells `to` that a lost key counts until `end` and notes it, in one step: several peers show it at the same moment. Nothing if they know.
    fn tell_lost(&self, end: i64, me: &str, to: &[(String, String)], text: &str) -> Result<Vec<i64>> {
        let mut db = self.conn();
        let tx = db.transaction()?;
        let told: Option<String> = tx.query_row("SELECT v FROM settings WHERE k = ?", [LOST], |r| r.get(0)).optional()?;
        let mut out = Vec::new();
        if told.and_then(|t| t.parse::<i64>().ok()).is_none_or(|t| t < end) {
            for (name, key) in to { if let Some(row) = Self::notice_in(&tx, me, name, key, "put-back", text)? { out.push(row.id); } }
            if !out.is_empty() { tx.execute("INSERT INTO settings (k, v) VALUES (?, ?) ON CONFLICT DO UPDATE SET v = excluded.v", [LOST, &end.to_string()])?; }
        }
        tx.commit()?;
        Ok(out)
    }

    /// What this node knows of the key records of `node`, for that node itself: the newest and the one before.
    pub(crate) fn key_records_of(&self, node: &str) -> Result<Vec<NodeHybridKey>> {
        let db = self.read();
        let mut st = db.prepare_cached("SELECT record FROM node_hybrid_keys WHERE node = ?1 UNION ALL SELECT record FROM node_key_before WHERE node = ?1")?;
        let raw = st.query_map([node], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(raw.iter().filter_map(|r| serde_json::from_str(r).ok()).collect())
    }

    /// `node` itself showed the key `x` for the interval `epoch` just now.
    pub(crate) fn note_key_shown(&self, node: &str, epoch: i64, x: &str) -> Result<()> {
        self.conn().execute("INSERT INTO node_keys_shown (node, epoch, x) SELECT ?1, ?2, ?3 WHERE ?3 IS NOT \
                             (SELECT x FROM node_keys_shown WHERE node = ?1 AND epoch = ?2 ORDER BY n DESC LIMIT 1)", params![node, epoch, x])?;
        // One of long ago says nothing any more, but where two computers were seen.
        self.conn().execute("DELETE FROM node_keys_shown WHERE node = ?1 AND epoch < ?2 AND NOT EXISTS (SELECT 1 FROM node_keys_shown s \
                             WHERE s.node = ?1 GROUP BY s.epoch, s.x HAVING count(*) > 1)", params![node, epoch - 56])?;
        Ok(())
    }

    /// Whether two computers use the key of `node`: one that it had shown came back after another.
    pub(crate) fn two_with_key(&self, node: &str) -> Result<bool> {
        // The key that was shown last when somebody said that there is one computer is where it begins anew.
        let said = self.setting(&format!("{ONE}{node}"))?.and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
        Ok(self.read().prepare_cached("SELECT 1 FROM node_keys_shown a JOIN node_keys_shown b ON a.node = b.node AND a.epoch = b.epoch AND a.x = b.x AND a.n < b.n \
                                       WHERE a.node = ? AND a.n >= ?")?.exists(params![node, said])?)
    }

    /// Changes of who is in private currents that were sealed to `node` when they were written, after the row `after`: (row, id).
    fn changes_sealed_to(&self, node: &str, after: i64) -> Result<Vec<(i64, String, String)>> {
        let db = self.read();
        let mut st = db.prepare_cached(&format!("SELECT id, env_id, coalesce(meta, '') FROM messages WHERE id > ?1 AND kind = 'event' \
            AND text IS NOT NULL AND day != 'local' AND EXISTS (SELECT 1 FROM json_each(audience) a WHERE reads_as(a.value, ?2)) AND {} ORDER BY id LIMIT ?3",
            crate::held::NOT_KEPT))?;
        let out = st.query_map(params![after, node, PAGE as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(out)
    }

    /// A letter of `node` that may be a change came at `now`. The first one that has no answer yet stays the first.
    fn ask_once_more(&self, node: &str, now: i64) -> Result<()> {
        self.conn().execute("INSERT INTO put_back_ask (node, first, last) VALUES (?1, ?2, ?2) ON CONFLICT DO UPDATE SET last = excluded.last", params![node, now])?;
        Ok(())
    }

    pub(crate) fn note_refused_removal(&self, id: &str, r: &Removal) -> Result<()> {
        let mut db = self.conn();
        let tx = db.transaction()?;
        for name in &r.names {
            tx.execute("INSERT INTO put_back_refused (env_id, current, name, ts, meta) VALUES (?, ?, ?, ?, ?) ON CONFLICT DO UPDATE SET meta = excluded.meta",
                       params![id, r.current, name, r.ts, r.meta])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The removals by the maker of `current` that didn't count here, and the letters by which somebody left it.
    fn refused_in(&self, current: &str) -> Result<Refused> {
        let db = self.read();
        let mut st = db.prepare_cached("SELECT env_id, name, ts, meta FROM put_back_refused WHERE current = ? ORDER BY ts, env_id")?;
        let rows: Vec<(String, String, String, Option<String>)> = st.query_map([current], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut out = Refused::default();
        for (id, name, ts, meta) in rows {
            let Some(mut meta) = meta.and_then(|m| Meta::stored(&m).ok()).filter(|m| matches!(m.event, Some(Event::Remove { .. } | Event::Leave {}))) else { out.bare.push((name, ts)); continue };
            let by = if matches!(meta.event, Some(Event::Leave {})) {
                out.left.insert(name.clone());
                name
            } else {
                // One by an older node doesn't say what it knew: then it knew nothing, so that nobody counts as in who may be out.
                meta.ext.entry(KNOWN_ADDS.into()).or_insert_with(|| serde_json::json!([]));
                out.taken.insert(name);
                creator_of(current).unwrap_or_default().to_string()
            };
            if out.steps.iter().any(|s| s.0 == id) { continue; }
            out.steps.push((id, ts, by, serde_json::to_string(&meta)?, String::new(), 0, i64::MAX));
        }
        Ok(out)
    }

    /// The nodes to be asked once more, each with the time of the first letter that says so.
    fn to_ask(&self) -> Result<Vec<(String, i64)>> {
        let db = self.read();
        let mut st = db.prepare_cached("SELECT node, first FROM put_back_ask")?;
        let out = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(out)
    }

    fn settle(&self, current: &str, n: i64) -> Result<()> {
        self.conn().execute("INSERT INTO put_back_settled (current, n) VALUES (?, ?) ON CONFLICT DO UPDATE SET n = excluded.n", params![current, n])?;
        Ok(())
    }

    /// The changes of `current` that opened after a sign, and weren't told yet.
    pub(crate) fn opened_changes(&self, current: &str) -> Result<Vec<String>> {
        let db = self.read();
        let mut st = db.prepare_cached("SELECT env_id FROM messages WHERE thread = ? AND env_id IN (SELECT env_id FROM put_back_opened)")?;
        let out = st.query_map([current], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(out)
    }

    /// The changes that the agents here are still to hear of, with their currents.
    fn opened_waiting(&self) -> Result<Vec<(String, String)>> {
        let db = self.read();
        let mut st = db.prepare_cached("SELECT m.thread, o.env_id FROM put_back_opened o JOIN messages m ON m.env_id = o.env_id ORDER BY 1, 2")?;
        let out = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(out)
    }

    /// Tells `to` of the changes `ids` and forgets these, in one step. Nothing if somebody else was faster.
    fn tell_opened(&self, current: &str, ids: &[String], me: &str, to: &[(String, String)], text: &str) -> Result<Vec<i64>> {
        let mut db = self.conn();
        let tx = db.transaction()?;
        let mut out = Vec::new();
        let mut gone = 0;
        for id in ids { gone += tx.execute("DELETE FROM put_back_opened WHERE env_id = ?", [id])?; }
        if gone == ids.len() {
            for (name, key) in to {
                let was = Self::refused_no_more(&tx, key, current)?;
                let text = if was { format!("{text}. {}", crate::free_again::SEND_AGAIN) } else { text.to_string() };
                let Some(row) = Self::notice_in(&tx, me, name, key, "put-back", &text)? else { continue };
                crate::wake::note_about(&tx, row.id, &[current])?;
                out.push(row.id);
            }
        }
        tx.commit()?;
        Ok(out)
    }

    /// What this node `me` posted in `current` after the time `ts` that was sealed to `key`, too: (time, id).
    fn posted_to_since(&self, current: &str, me: &str, key: &str, ts: &str) -> Result<Vec<(String, String)>> {
        let db = self.read();
        let mut st = db.prepare_cached(&format!("SELECT ts, env_id FROM messages WHERE thread = ?1 AND kind = 'post' AND reads_as(node, ?2) AND ts > ?4 AND day != 'local' \
            AND EXISTS (SELECT 1 FROM json_each(audience) a WHERE reads_as(a.value, ?3)) AND {} ORDER BY ts", crate::held::NOT_KEPT))?;
        let out = st.query_map([current, me, key, ts], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(out)
    }

    fn known_currents(&self) -> Result<Vec<String>> {
        let db = self.read();
        let mut st = db.prepare_cached("SELECT DISTINCT thread FROM messages WHERE kind = 'event' AND thread LIKE '%/%'")?;
        let out = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(out)
    }
}

/// Whether `meta` is a change that may be given: who is in, and nothing else.
pub(crate) fn gives(meta: &Meta) -> bool {
    meta.grant.is_empty() && matches!(meta.event, Some(Event::Create { .. } | Event::Add { .. } | Event::Remove { .. } | Event::Leave { .. } | Event::Vouch { .. }))
}

impl Node {
    pub(crate) fn sign(&self, sign: &str) -> Result<()> {
        // What was written before a removal came can have gone to whoever it took out, and only the sign says that this has to be told.
        let mut out = self.out_since_start.lock().unwrap();
        let new = self.store.put_back_sign(sign, now_millis(), out.as_deref().unwrap_or_default())?;
        if new { *out = None; }
        drop(out);
        if new {
            tracing::warn!("this node's folder was put back from an earlier copy ({}): who is in the private currents is asked for again", sign.split(':').next().unwrap_or(""));
        }
        Ok(())
    }

    /// At each start, before the key of this interval is made: is the file of a key missing that this node had?
    pub(crate) fn look_for_missing_keys(&self, keys: &EncryptionKeys) -> Result<()> {
        let held: HashSet<String> = keys.retained()?.iter().map(|(e, s)| key_name(*e, &currents_core::b64u(&currents_core::crypto::OpeningKey::epoch(s).target().x))).collect();
        match self.store.setting(NEWEST)? {
            // By the key and not by its interval alone: a folder can be put back twice in one.
            Some(k) => if !held.contains(&k) {
                self.sign(&format!("file:{k}"))?;
                if let Some(e) = k.split(':').next().and_then(|e| e.parse().ok()) { self.say_key_lost(e)?; }
            },
            // A store from before this was written down. It had keys if it has those of others, and a program that is off deletes none.
            None => if held.is_empty() {
                let last: Option<i64> = self.store.read().query_row("SELECT max(epoch) FROM node_hybrid_keys", [], |r| r.get(0))?;
                if let Some(e) = last {
                    self.sign(&format!("files:{e}"))?;
                    self.say_key_lost(e)?;
                }
            },
        }
        Ok(())
    }

    /// This node has the key `x` for the interval `epoch` now.
    pub(crate) fn note_newest_key(&self, epoch: i64, x: &str) -> Result<()> {
        let (known, this) = (self.store.setting(NEWEST)?, key_name(epoch, x));
        let before = known.as_deref().and_then(|k| k.split(':').next()).and_then(|e| e.parse::<i64>().ok());
        if known.as_ref() != Some(&this) && before.is_none_or(|e| e <= epoch) { self.store.put_setting(NEWEST, &this)?; }
        Ok(())
    }

    /// A peer has shown key records with this node's name.
    pub(crate) fn own_records(&self, records: &[NodeHybridKey], network: &str) -> Result<()> {
        let (now, last) = (now_millis(), self.store.put_back_last()?.map_or(i64::MIN, |(_, at)| at));
        let mut records: Vec<&NodeHybridKey> = records.iter().take(4).collect();
        records.sort_by_key(|r| std::cmp::Reverse(r.epoch)); // the agents hear of the one that ends last
        for r in records {
            if EncryptionKeys::past(r.epoch, now) || r.verify(&self.me(), network, r.epoch.saturating_mul(ROTATION_MS)).is_err() { continue; }
            let has = self.epoch_keys.read().unwrap().iter().any(|(e, s)| *e == r.epoch
                && currents_core::b64u(&currents_core::crypto::OpeningKey::epoch(s).target().x) == r.x25519);
            if has { continue; }
            // A key of an interval that began before the last sign is no new sign.
            if r.epoch.saturating_mul(ROTATION_MS) > last { self.sign(&format!("key:{}:{}", r.epoch, r.x25519))?; }
            self.say_key_lost(r.epoch)?;
        }
        Ok(())
    }

    /// The agents here hear once that letters stay shut, as the key of this node for `epoch` is lost: the others keep the first key
    /// they saw for an interval, and seal to it until the next, or one longer if they don't hear of the new one (`wrap_targets`).
    fn say_key_lost(&self, epoch: i64) -> Result<()> {
        let end = epoch.saturating_add(1).saturating_mul(ROTATION_MS);
        if now_millis() >= end.saturating_add(ROTATION_MS) { return Ok(()); }
        let until = format!("{}Z", &currents_core::ts_from_millis(end)[..16]);
        let text = format!("this computer's mail was put back from an earlier copy, it seems, and a key of it is lost. Letters that others wrote to it after \
                            that copy was made, or write until {until}, may stay shut here for good. Writers whose computers notice the change can get a warning. A computer \
                            that isn't in touch with this one by then can use the lost key up to six hours longer. If you miss something, ask its writer \
                            to send it again a few minutes after {until}");
        let to: Vec<(String, String)> = self.held().into_iter().map(|(n, s)| (n, fmt_key(&s.public()))).collect();
        for id in self.store.tell_lost(end, &fmt_key(&self.me()), &to, &text)? { let _ = self.events.send(id); }
        Ok(())
    }

    /// `env` came from elsewhere, is signed by this node and isn't here. One from before the last sign says nothing new.
    pub(crate) fn own_envelope(&self, env: &Envelope) -> Result<()> {
        if self.store.put_back_last()?.is_some_and(|(_, at)| at >= env.ts_ms()) { return Ok(()); }
        self.sign(&format!("envelope:{}", env.id))
    }

    /// Notes the sign for letters of this node among `envs` that it lacks. Before any of them is stored: a post that is written between two
    /// of the changes in them would go out by a list that is half old and half new.
    pub(crate) fn look_for_own(&self, envs: &[Envelope]) -> Result<()> {
        let (me, members) = (self.me(), self.members.read().unwrap().clone());
        for env in envs.iter().filter(|e| currents_core::keys::parse_key(&e.node).is_ok_and(|k| k == me)) {
            if !self.store.has(&env.id)? && self.proven(env, &members).is_ok() { self.own_envelope(env)?; }
        }
        Ok(())
    }

    /// `peer` gets this node's key of the current interval now, or has it. Not called while there is none yet.
    pub(crate) fn key_goes_to(&self, peer: &PublicKey) {
        self.own_key_given.lock().unwrap().insert(*peer, now_millis());
    }

    /// A current that was made here just now: whatever was lost, who is in it is known.
    pub(crate) fn made_here(&self, current: &str) -> Result<()> {
        if let Some(n) = self.store.last_sign()? { self.store.settle(current, n)?; }
        Ok(())
    }

    /// `env` came and doesn't open here. In the hours after a sign its writer can still have sealed it to a key that is lost, and it
    /// can be a change. So its writer's node is asked once more at once. If it is one of a maker and doesn't answer, their currents are held.
    /// By when it was written: it can come a day later, by another computer.
    pub(crate) fn shut_after_sign(&self, env: &Envelope) -> Result<()> {
        use currents_core::envelope::FUTURE_SKEW_MS;
        let Some((n, at)) = self.store.put_back_last()? else { return Ok(()) };
        if env.ts_ms() > at + 2 * ROTATION_MS + FUTURE_SKEW_MS { return Ok(()); }
        let Ok(writer) = currents_core::keys::parse_key(&env.node) else { return Ok(()) };
        if writer == self.me() { return Ok(()); }
        // What it wrote before its answer was in it, both by its own clock.
        let heard: Option<i64> = self.store.read().prepare_cached("SELECT theirs FROM put_back_heard WHERE node = ? AND n >= ?")?
            .query_row(params![fmt_key(&writer), n], |r| r.get(0)).optional()?;
        if heard.is_some_and(|t| env.ts_ms() < t - 60_000) { return Ok(()); }
        // Of the interval of the sign it can have the lost key, and takes no second one. It has that of a later one as soon as it asked for it.
        let given = self.own_key_given.lock().unwrap().get(&writer).copied();
        if given.is_some_and(|t| t.div_euclid(ROTATION_MS) > at.div_euclid(ROTATION_MS) && env.ts_ms() > t + FUTURE_SKEW_MS) { return Ok(()); }
        self.store.ask_once_more(&fmt_key(&writer), now_millis())?;
        self.pull.lock().unwrap().insert(writer);
        self.pull_due.notify_one();
        Ok(())
    }

    /// Who is at home where, taken once: a look at a current then takes as long as it has members, however many agents are known.
    pub(crate) fn known_homes(&self) -> Homes {
        Homes { by_name: self.by_agents(by_name), list: self.members.read().unwrap().clone() }
    }

    /// The same for `current`: with those whom its maker vouches for.
    fn homes_with_vouched(&self, current: &str, known: &Homes) -> Result<HashMap<String, HashSet<PublicKey>>> {
        Ok(by_name(&self.current_vouched(current, &known.list)?))
    }

    /// The computers of whoever made `current`, this one among them if they are at home here, too: somebody is taken out of it from there alone.
    pub(crate) fn maker_homes(&self, current: &str) -> Result<HashSet<PublicKey>> {
        self.maker_homes_by(current, &self.known_homes())
    }

    pub(crate) fn maker_homes_by(&self, current: &str, known: &Homes) -> Result<HashSet<PublicKey>> {
        let Some(maker) = creator_of(current).map(norm) else { return Ok(HashSet::new()) };
        Ok(known.of(&maker, &self.homes_with_vouched(current, known)?).unwrap_or_default())
    }

    /// Those in `current`, as far as known here, each with the nodes that are their homes; none of those at home here. And those for whom
    /// there is no key here: nothing is sealed to them.
    #[allow(clippy::type_complexity)]
    pub(crate) fn homes_in(&self, current: &str) -> Result<(Vec<(String, HashSet<PublicKey>)>, HashSet<String>)> {
        self.homes_in_by(current, &self.known_homes())
    }

    #[allow(clippy::type_complexity)]
    pub(crate) fn homes_in_by(&self, current: &str, known: &Homes) -> Result<(Vec<(String, HashSet<PublicKey>)>, HashSet<String>)> {
        let Some(state) = self.current_state(current)? else { return Ok(Default::default()) };
        let (vouched, me) = (self.homes_with_vouched(current, known)?, self.me());
        let (mut homes, mut keyless) = (Vec::new(), HashSet::new());
        for n in state.members.keys() {
            let of = known.of(n, &vouched);
            if of.is_none() { keyless.insert(n.clone()); }
            let of = of.unwrap_or_default();
            if !of.contains(&me) { homes.push((n.clone(), of)); }
        }
        Ok((homes, keyless))
    }

    /// Whether posts of an open current are sealed to anybody besides those whom this computer trusts in full: members on guests'
    /// computers, and those whom its maker vouches for (`current_plan`).
    pub(crate) fn has_guests(&self, current: &str, state: &currents_core::current::State) -> Result<bool> {
        self.has_guests_by(current, state, &self.known_homes())
    }

    pub(crate) fn has_guests_by(&self, current: &str, state: &currents_core::current::State, known: &Homes) -> Result<bool> {
        let scoped = |n: &String| known.by_name.get(n).is_some_and(|homes| homes.iter().any(|h| known.list.is_scoped(h)));
        Ok(!known.list.scoped.is_empty() && state.members.keys().any(scoped) || !self.current_vouched(current, &known.list)?.is_empty())
    }

    /// When the question began that is still open in `current` after a quiet time: until each computer of its maker has answered, who know of every
    /// removal. Nothing waits for it.
    fn asked_for_quiet(&self, current: &str) -> Result<Option<i64>> {
        let Some((n, at, _)) = self.store.quiet_in(current)? else { return Ok(None) };
        if self.store.number("SELECT n FROM put_back_settled WHERE current = ?", current)? >= n { return Ok(None); }
        let (me, mut answered) = (self.me(), false);
        for h in self.maker_homes(current)?.iter().filter(|h| **h != me) {
            if self.store.number("SELECT n FROM put_back_heard WHERE node = ?", &fmt_key(h))? < n { return Ok(Some(at)); }
            answered = true;
        }
        Ok((!answered).then_some(at))
    }

    /// Whether changes are still to be asked for.
    pub(crate) fn asks_for_changes(&self, peer: &PublicKey) -> Result<Option<i64>> {
        let Some(n) = self.store.last_sign()? else { return Ok(None) };
        let key = fmt_key(peer);
        let asks = self.store.number("SELECT n FROM put_back_heard WHERE node = ?", &key)? < n || self.store.to_ask()?.iter().any(|(k, _)| *k == key);
        // It didn't know for sure itself of one that is still held: it may by now.
        let asks = asks || self.unsure_and_held(&key)?;
        Ok(asks.then_some(n))
    }

    /// Whether, and why, nothing goes out in `current` now.
    pub(crate) fn put_back_hold(&self, current: &str) -> Result<Option<Hold>> {
        let until_heard = self.hold_until_heard(current)?;
        // First what no answer ends, so that whoever has to act hears of it at once.
        let refused = self.refused_removals(current)?;
        if refused.is_empty() { return Ok(until_heard); }
        // More can be out than those: whose answer is missing is said, too.
        if let Some(hold) = until_heard { return Ok(Some(Hold { refused, ..hold })); }
        let since = self.store.put_back_last()?.map_or(0, |(_, at)| at);
        Ok(Some(Hold { since, missing: vec![], away: false, twins: false, refused, keyless: vec![] }))
    }

    /// Who is in `current` here only because a removal by its maker, or the letter by which they left, doesn't count on this computer, as when
    /// its writer's key has ended since. For the others they are out: whoever isn't in it by the same events with that removal among them (`fold`). So it is over when
    /// somebody who is in it there adds them once more, too. It can be somebody whom no such removal names: whom one that is out let in.
    pub(crate) fn refused_removals(&self, current: &str) -> Result<Vec<String>> {
        let refused = self.store.refused_in(current)?;
        if refused.steps.is_empty() && refused.bare.is_empty() { return Ok(vec![]); }
        let Some(state) = self.current_state(current)?.filter(|s| s.created) else { return Ok(vec![]) };
        if !state.private() && !self.has_guests(current, &state)? { return Ok(vec![]); }
        let (maker, steps) = (creator_of(current).map(norm), self.store.event_steps(current)?);
        let settled = |name: &str, ts: &str| steps.iter().filter(|s| s.1.as_str() >= ts).any(|s| {
            let by_maker = Some(norm(&s.2)) == maker;
            match Meta::stored(&s.3).ok().and_then(|m| m.event) {
                Some(Event::Remove { members } | Event::Add { members } | Event::Create { members, .. }) => by_maker && members.iter().any(|m| norm(m) == name),
                Some(Event::Leave { .. }) => norm(&s.2) == name,
                _ => false,
            }
        });
        // Of one that is noted without what it says only this is known: it is over when its maker names them again, or they leave.
        let mut names: std::collections::BTreeSet<String> = refused.bare.into_iter().filter(|(n, ts)| state.is_member(n) && !settled(n, ts)).map(|(n, _)| n).collect();
        if !refused.steps.is_empty() {
            if let Some((theirs, _)) = self.current_states_with(current, &[], &refused.steps)? {
                names.extend(state.members.keys().filter(|n| !theirs.is_member(n)).cloned());
            }
        }
        Ok(names.into_iter().collect())
    }

    /// Why `names`, from `refused_removals`, are out of `current` for the others.
    pub(crate) fn why_out(&self, current: &str, names: &[String]) -> Result<Out> {
        let (refused, mut out) = (self.store.refused_in(current)?, Out::default());
        for n in names {
            let of = if refused.taken.contains(n) || refused.bare.iter().any(|(b, _)| b == n) { &mut out.taken } else if refused.left.contains(n) { &mut out.left } else { &mut out.let_in };
            of.push(n.clone());
        }
        Ok(out)
    }

    /// Since when `name`, who was taken out of `current` or left at `ts`, was out for the others: a removal by the maker that didn't count
    /// here can have said it before. `steps`: the events here.
    fn out_since(&self, current: &str, name: &str, ts: &str, refused: &Refused, steps: &[Step]) -> Result<String> {
        let maker = creator_of(current).map(norm);
        let let_in = |after: &str| steps.iter().any(|s| s.1.as_str() > after && s.1.as_str() < ts && Some(norm(&s.2)) == maker
            && matches!(Meta::stored(&s.3).ok().and_then(|m| m.event), Some(Event::Add { members } | Event::Create { members, .. }) if members.iter().any(|m| norm(m) == name)));
        let mut since = refused.bare.iter().filter(|(n, t)| n == name && t.as_str() < ts && !let_in(t)).map(|(_, t)| t.as_str()).min().unwrap_or(ts).to_string();
        let Some(first) = refused.steps.iter().map(|s| s.1.as_str()).min() else { return Ok(since) };
        let times: Vec<&str> = steps.iter().chain(&refused.steps).map(|s| s.1.as_str()).filter(|t| *t >= first && *t < ts)
            .collect::<std::collections::BTreeSet<_>>().into_iter().collect();
        if let Some((_, then)) = self.current_states_with(current, &times, &refused.steps)? {
            // Back from there, as long as they weren't in it.
            if let Some((t, _)) = times.iter().zip(&then).rev().take_while(|(_, s)| !s.is_member(name)).last() { since = since.min(t.to_string()); }
        }
        Ok(since)
    }

    /// Whether, and why, it is still asked who is in `current`.
    pub(crate) fn hold_until_heard(&self, current: &str) -> Result<Option<Hold>> {
        Ok(self.asked_in(current)?.hold)
    }

    /// Whether `current` is free only as far as known here (`Asked::alone`).
    pub(crate) fn known_only_here(&self, current: &str) -> Result<bool> {
        Ok(self.asked_in(current)?.alone)
    }

    /// The same, and what is open where nothing is held.
    fn asked_in(&self, current: &str) -> Result<Asked> {
        self.begin_if_due()?;
        self.look_if_away(current)?;
        let Some((n, seen, away)) = self.store.sign_for(current)? else { return Ok(Asked::default()) };
        let since = away.unwrap_or(seen);
        if dm_pair(current).is_some() { return Ok(Asked::default()); }
        let late: HashSet<String> = self.store.to_ask()?.into_iter().filter(|(_, first)| *first < now_millis() - ASK_WAIT).map(|(k, _)| k).collect();
        let settled = self.store.number("SELECT n FROM put_back_settled WHERE current = ?", current)? >= n;
        if settled && late.is_empty() { return Ok(Asked::default()); }
        let Some(state) = self.current_state(current)?.filter(|s| s.created) else { return Ok(Asked::default()) };
        if !state.private() && !self.has_guests(current, &state)? { return Ok(Asked::default()); }
        let ((mut homes, keyless), maker, me) = (self.homes_in(current)?, self.maker_homes(current)?, self.me());
        if settled {
            // Who made it takes others out, nobody else: a shut letter of another computer hides no removal but that of its own agent.
            let missing: Vec<String> = if maker.is_empty() {
                homes.into_iter().filter(|(_, homes)| homes.iter().any(|h| late.contains(&fmt_key(h)))).map(|(name, _)| name).collect()
            } else if maker.iter().any(|h| late.contains(&fmt_key(h))) { creator_of(current).map(norm).into_iter().collect() } else { vec![] };
            return Ok(Asked::held((!missing.is_empty()).then_some(Hold { since, missing, away: false, twins: false, refused: vec![], keyless: vec![] })));
        }
        // At home here and elsewhere: they can have taken somebody out there.
        let others: HashSet<PublicKey> = maker.iter().copied().filter(|h| *h != me).collect();
        if maker.contains(&me) && !others.is_empty() { homes.extend(creator_of(current).map(|c| (norm(c), others))); }
        let mut missing = Vec::new();
        // Whose computers have answered that they were out of touch there, too: after an absence they aren't waited for, and free nothing.
        let mut unsure = Vec::new();
        let unsure_there = |h: &str| -> Result<bool> {
            // A version that doesn't say so may have been out of touch as well. Where a folder was put back its answer counts as before.
            Ok(self.store.answered_unsure(h, current)? || away.is_some() && self.store.answered_unsure(h, crate::away::SAYS_NOTHING)?)
        };
        let mut maker_answered = false;
        // The nodes that have answered for each.
        let mut answers: Vec<(String, HashSet<PublicKey>, Vec<PublicKey>)> = Vec::new();
        for (name, homes) in homes {
            let mut heard = Vec::new();
            for node in &homes {
                let (waits, h) = (maker.is_empty() || maker.contains(node), fmt_key(node));
                if !(waits && late.contains(&h)) && self.store.number("SELECT n FROM put_back_heard WHERE node = ?", &h)? >= n
                    // Who was out of touch there, too, can lack the same removal. The maker lacks none.
                    && (maker.contains(node) || !unsure_there(&h)?) { heard.push(*node); }
            }
            // Whoever made it knows of every removal there is, but not each of their computers yet.
            if !heard.is_empty() && heard.len() == homes.len() && creator_of(current).is_some_and(|c| norm(c) == name) {
                maker_answered = true;
                if !maker.contains(&me) {
                    missing.clear();
                    unsure.clear();
                    break;
                }
            }
            if heard.is_empty() {
                let answered = |h: &String| -> Result<bool> {
                    Ok(self.store.number("SELECT n FROM put_back_heard WHERE node = ?", h)? >= n && unsure_there(h)?)
                };
                let mut too = false;
                if away.is_some() { for h in &homes { too |= answered(&fmt_key(h))?; } }
                if too { unsure.push(name.clone()) } else { missing.push(name.clone()) }
            }
            answers.push((name, homes, heard));
        }
        // Where the maker is at home here, whoever has no key any more isn't waited for once all others have answered: if of each of these somebody
        // else's computer has, too, as nobody's word about themselves is enough. Nor if there are no others: then nothing is sealed to anybody.
        let maker_is = creator_of(current).map(norm);
        let mut lost: Vec<String> = Vec::new();
        if maker.contains(&me) {
            lost = missing.iter().filter(|m| keyless.contains(*m)).cloned().collect();
            missing.retain(|m| !keyless.contains(m));
        }
        // After an absence the same goes for the maker: a removal that no other member has heard of nobody else follows either.
        if away.is_some() && missing.iter().any(|m| Some(m) == maker_is.as_ref()) {
            missing.retain(|m| Some(m) != maker_is.as_ref());
            lost.extend(maker_is.clone());
        }
        let sure = answers.iter().filter(|(name, ..)| !keyless.contains(name) && Some(name) != maker_is.as_ref())
            .all(|(_, homes, _)| answers.iter().any(|(_, _, heard)| heard.iter().any(|h| !homes.contains(h))));
        let twins = self.store.setting(TWINS)?.is_some_and(|v| v.parse::<i64>().is_ok_and(|v| v >= n));
        if missing.is_empty() && !twins && (lost.is_empty() && unsure.is_empty() || sure) {
            // One without a key can have a new one later. So as long as there is one, it isn't noted that all is known. A maker who can't be
            // reached is asked all the same, when they come back.
            let without = lost.iter().any(|m| away.is_none() || Some(m) != maker_is.as_ref());
            let alone = away.is_some() && !maker_answered && answers.iter().all(|(name, ..)| keyless.contains(name) || Some(name) == maker_is.as_ref());
            if !without && !alone { self.store.settle(current, n)?; }
            if self.refused_removals(current)?.is_empty() { self.say_who_is_out(current, alone)?; }
            return Ok(Asked { hold: None, without, alone });
        }
        // Too few have answered to go without the maker: so they are waited for.
        if away.is_some() { if let Some(i) = lost.iter().position(|m| Some(m) == maker_is.as_ref()) { missing.push(lost.remove(i)); } }
        missing.append(&mut unsure);
        missing.sort();
        lost.sort();
        Ok(Asked::held(Some(Hold { since, missing, away: away.is_some(), twins, refused: vec![], keyless: lost })))
    }

    /// `env` opens here. A change that comes while its current is held is told afterwards; also while somebody is asked once more, and
    /// as long as a computer of its maker hasn't answered, which hold nothing by themselves.
    pub(crate) fn change_opens(&self, env: &Envelope, meta: &Meta) -> Result<()> {
        let Some(current) = meta.current.as_deref().filter(|_| gives(meta)) else { return Ok(()) };
        // Before the look at the signs: one that is written down meanwhile either has it in this list or is seen below.
        let goes = matches!(meta.event, Some(Event::Remove { .. } | Event::Leave { .. }));
        if goes { if let Some(out) = self.out_since_start.lock().unwrap().as_mut() { out.push(env.id.clone()); } }
        // One from before the question, which nobody had passed on.
        let missed = self.asked_for_quiet(current)?.is_some_and(|at| env.ts_ms() <= at);
        let Some((n, at)) = self.store.sign_for(current)?.map(|(n, at, _)| (n, at)) else {
            // Whom a removal that doesn't count here took out is taken out once more: which posts went to them is said then.
            if missed || !self.refused_removals(current)?.is_empty() { self.note_opened(&env.id)?; }
            return Ok(());
        };
        if env.node == fmt_key(&self.me()) { self.store.put_setting(&format!("{}{}", crate::late::AGAIN_DUE, env.id), "1")?; }
        // One of the same name was made here before, and lost: who was in that one has to be asked.
        if matches!(meta.event, Some(Event::Create { .. })) && self.current_state(current)?.is_some_and(|s| s.created) {
            self.store.conn().execute("DELETE FROM put_back_settled WHERE current = ?", [current])?;
        }
        let note = missed || self.put_back_hold(current)?.is_some() || {
            let mut open = !self.store.to_ask()?.is_empty() || self.asked_in(current)?.without;
            for h in self.maker_homes(current)?.iter().filter(|h| **h != self.me()) {
                open |= self.store.number("SELECT n FROM put_back_heard WHERE node = ?", &fmt_key(h))? < n;
            }
            // One written later comes as any change does.
            open && env.ts_ms() <= at + 2 * ROTATION_MS + currents_core::envelope::FUTURE_SKEW_MS
        };
        if note { self.note_opened(&env.id)?; }
        Ok(())
    }

    /// The agents here are to hear of the change `id`: once, so no later sign brings it again.
    fn note_opened(&self, id: &str) -> Result<()> {
        self.store.conn().execute("INSERT OR IGNORE INTO put_back_opened (env_id) VALUES (?)", [id])?;
        if let Some(out) = self.out_since_start.lock().unwrap().as_mut() { out.retain(|o| o != id); }
        Ok(())
    }

    /// What opened by another way than an answer of its writer's computer is told, too, as soon as its current is free: that computer may
    /// never come back. Run every few seconds with what it gave the last time: what comes together is told together.
    pub(crate) fn say_late_changes(&self, before: &[(String, String)]) -> Result<Vec<(String, String)>> {
        let waiting = self.store.opened_waiting()?;
        if waiting.is_empty() || waiting != before { return Ok(waiting); }
        for current in waiting.iter().map(|(c, _)| c.as_str()).collect::<std::collections::BTreeSet<_>>() {
            if self.put_back_hold(current)?.is_none() { self.say_who_is_out(current, self.known_only_here(current)?)?; }
        }
        Ok(waiting)
    }

    /// Every key that is or was known here for `name` in `current`: by its certificates, and by each vouch of the current's maker.
    fn keys_ever(&self, current: &str, name: &str) -> Result<HashSet<String>> {
        let mut out: HashSet<String> = self.agents().iter().filter(|a| norm(&a.name) == norm(name)).map(|a| fmt_key(&a.key)).collect();
        for id in self.store.current_event_ids(current)? {
            let meta = self.store.row_of(&id)?.and_then(|r| r.meta).and_then(|m| Meta::stored(&m).ok());
            if let Some(Event::Vouch { members }) = meta.and_then(|m| m.event) { out.extend(members.into_iter().filter(|v| norm(&v.name) == norm(name)).map(|v| v.key)); }
        }
        Ok(out)
    }

    /// It is known again who is in `current`: those here who are in it hear once who was taken out of it or left meanwhile, and
    /// which posts of this computer went to them all the same. `alone`: known only as far as here (`Asked::alone`).
    fn say_who_is_out(&self, current: &str, alone: bool) -> Result<()> {
        let opened = self.store.opened_changes(current)?;
        if opened.is_empty() { return Ok(()); }
        let Some(state) = self.current_state(current)? else { return Ok(()) };
        let (agents, list, me) = (self.agents(), self.members.read().unwrap().clone(), fmt_key(&self.me()));
        // In an open one, those whom this computer trusts in full read every post anyway.
        let reads_all = |n: &str| !state.private() && agents.iter().any(|a| norm(&a.name) == norm(n) && a.homes.iter().any(|h| !list.is_scoped(h)));
        let (refused, steps) = (self.store.refused_in(current)?, self.store.event_steps(current)?);
        // The later sign is the one that this was asked for.
        let (sign, quiet) = (self.store.sign_for(current)?, self.store.quiet_in(current)?);
        let quiet = quiet.filter(|(n, ..)| sign.is_none_or(|(m, ..)| m < *n)).map(|(.., since)| since);
        let (mut out, mut went, mut unseen) = (std::collections::BTreeMap::new(), std::collections::BTreeSet::new(), std::collections::BTreeSet::new());
        for id in &opened {
            let Some(row) = self.store.row_of(id)? else { continue };
            let names = match row.meta.as_deref().and_then(|m| Meta::stored(m).ok()).and_then(|m| m.event) {
                Some(Event::Remove { members }) => members,
                Some(Event::Leave { .. }) => vec![row.sender.clone()],
                _ => continue,
            };
            for n in names.iter().filter(|n| !state.is_member(n) && !reads_all(n)) {
                // By the agent's own key: a post is sealed to it besides its computers', which others can use, too.
                let keys = self.keys_ever(current, n)?;
                if keys.is_empty() { unseen.insert(norm(n)); }
                let since = self.out_since(current, &norm(n), &row.ts, &refused, &steps)?;
                for key in keys { went.extend(self.store.posted_to_since(current, &me, &key, &since)?); }
                let first = out.entry(norm(n)).or_insert_with(|| since.clone());
                if since < *first { *first = since; }
            }
        }
        let shown = crate::node::shown_names;
        let names = |s: std::collections::BTreeSet<String>| shown(&s.into_iter().collect::<Vec<_>>().join(","));
        let mut to = Vec::new();
        if !out.is_empty() { to.extend(self.held().into_iter().filter(|(n, _)| state.is_member(n)).map(|(n, s)| (n, fmt_key(&s.public())))); }
        let mut posts = if !went.is_empty() {
            let some: Vec<String> = went.iter().take(20).map(|(ts, id)| format!("{} of {}Z", currents_core::short_id(id), ts.get(..16).unwrap_or(ts))).collect();
            let more = if went.len() > 20 { format!(" and {} more", went.len() - 20) } else { String::new() };
            format!("What was written on this computer after that went to them as well, and can't be taken back: {}{more}", some.join(", "))
        } else if unseen.len() == out.len() { String::new() } else { "No post written on this computer after that went to them".to_string() };
        if !unseen.is_empty() {
            posts += &format!("{}Whether posts went to {} can't be seen here", if posts.is_empty() { "" } else { ". " }, names(unseen));
        }
        let day = |ts: &str| ts.get(..16).unwrap_or(ts).to_string();
        let why = match sign {
            _ if quiet.is_some() => format!("this computer had no letter from the computers of the others for a long time from {}Z on and has asked them who is in it: ",
                                            day(&currents_core::ts_from_millis(quiet.unwrap_or_default()))),
            Some((.., None)) => "this computer's mail was put back from an earlier copy, and ".to_string(),
            Some((.., Some(since))) => format!("this computer knows of no contact with the computers of the others for a long time from {}Z on, and ", &currents_core::ts_from_millis(since)[..16]),
            None => String::new(),
        };
        let known = if alone || quiet.is_some() && self.asked_for_quiet(current)?.is_some() { "as far as known here, these are in" }
            else if quiet.is_some() { "these are in" } else { "it is known again who is in" };
        let gone = if quiet.is_some() { out.iter().map(|(n, since)| format!("{} (since {}Z)", shown(n), day(since))).collect::<Vec<_>>().join(", ") }
            else { names(out.into_keys().collect()) };
        let text = format!("{why}{known} {}: {}. No longer in it: {}. {posts}", shown(current),
                           shown(&state.members.keys().cloned().collect::<Vec<_>>().join(",")), gone);
        for id in self.store.tell_opened(current, &opened, &me, &to, &text)? { let _ = self.events.send(id); }
        Ok(())
    }

    /// The word with which one post goes to `names`, sealed to `keys`, all the same.
    fn word_for(current: &str, names: &[String], keys: &[PublicKey]) -> String {
        let (mut names, mut keys) = (names.to_vec(), keys.iter().map(fmt_key).collect::<Vec<_>>());
        names.sort();
        keys.sort();
        let of = serde_json::to_vec(&(current, names, keys)).unwrap_or_default();
        blake3::hash(&of).to_hex()[..8].to_string()
    }

    /// Before anything is sealed to those who are in `current`: refused while it is not known who that is, but with the word for them.
    /// What was let through by the word, if it was needed. `passed`: this belongs to something let through so, and goes to nobody else.
    pub(crate) fn may_seal_in(&self, current: &str, event: Option<&Event>, names: Option<&[String]>, keys: &[PublicKey], word: Option<&str>, passed: Option<&Pass>)
                              -> Result<Option<Pass>, ApiError> {
        if matches!(event, Some(Event::Create { .. } | Event::Leave { .. })) { return Ok(None); }
        let Some(hold) = self.put_back_hold(current)? else { return Ok(None) };
        if passed.is_some_and(|p| names.unwrap_or_default().iter().all(|n| p.names.contains(&norm(n))) && keys.iter().all(|k| p.keys.contains(k))) { return Ok(None); }
        let added: &[String] = match event { Some(Event::Add { members }) => members, _ => &[] };
        // An open one is read by the members on guests' computers besides those whom this computer trusts in full.
        let there: Vec<String> = match names { Some(_) => vec![], None => self.current_state(current)?.map(|s| s.members.into_keys().collect()).unwrap_or_default() };
        let mut names: Vec<String> = names.unwrap_or(&there).to_vec();
        for n in added { if !names.iter().any(|m| norm(m) == norm(n)) { names.push(n.clone()); } }
        let right = Self::word_for(current, &names, keys);
        if word == Some(right.as_str()) {
            let mut pass = Pass { names: names.iter().map(|n| norm(n)).collect(), keys: keys.iter().copied().collect() };
            let mut agents = self.agents();
            agents.extend(self.current_vouched(current, &self.members.read().unwrap().clone())?);
            for a in agents.iter().filter(|a| added.iter().any(|n| norm(n) == norm(&a.name))) { pass.keys.extend(a.homes.iter().copied().chain([a.key])); }
            return Ok(Some(pass));
        }
        let since = currents_core::ts_from_millis(hold.since);
        let list = |n: &[String]| crate::node::shown_names(&n.join(","));
        if !hold.refused.is_empty() {
            let here = self.made_by_one_here(current);
            // This is what ends it: so it needs no word.
            if here && matches!(event, Some(Event::Remove { members }) if hold.refused.iter().all(|n| members.iter().any(|m| norm(m) == *n))) { return Ok(None); }
            let (maker, shown) = (crate::node::shown_names(creator_of(current).unwrap_or_default()), crate::node::shown_names(current));
            let all: Vec<String> = hold.refused.iter().map(|n| format!("@{}", crate::node::shown_names(n))).collect();
            let command = format!("currents current remove {shown} {}", all.join(" "));
            let (out, maker_is) = (self.why_out(current, &hold.refused)?, creator_of(current).map(norm).unwrap_or_default());
            let at_home: Vec<String> = out.left.iter().filter(|n| self.held().iter().any(|(h, _)| norm(h) == **n)).cloned().collect();
            let what = if hold.refused == [maker_is.clone()] && here { format!("Leave it once more, as {maker}: currents current leave {shown}") }
                else if here { format!("Take them out once more, as {maker}: {command}") }
                else if hold.refused == at_home { format!("Leave it once more, as {}: currents current leave {shown}", list(&at_home)) }
                // Whoever isn't in a private one any more changes nothing in it.
                else if hold.refused.contains(&maker_is) && self.current_state(current)?.is_some_and(|s| s.private()) {
                    format!("{maker}, who made it, is out of it, too, and so can take nobody out. Make a new current, or somebody who is still in it for \
                             the others adds {maker} once more: currents current add {shown} @{maker}")
                }
                else { format!("Ask {maker} to take them out once more: {command}") };
            let mut why = Vec::new();
            if !out.taken.is_empty() { why.push(format!("{maker} took {} out of {shown}", list(&out.taken))); }
            if !out.left.is_empty() { why.push(format!("{} left {shown}", list(&out.left))); }
            if !out.let_in.is_empty() { why.push(format!("whoever let {} into {shown} was out of it", list(&out.let_in))); }
            // Who else may be out isn't known then.
            let more = if hold.missing.is_empty() { String::new() } else {
                format!(" The computer of {} has not said yet who is in it now, so somebody else may have been taken out, too.", list(&hold.missing))
            };
            // Whose key it was that has ended.
            let whose = if !out.taken.is_empty() { maker.clone() } else if !out.left.is_empty() { list(&out.left) } else { "somebody".to_string() };
            return Err(self.held_error(current, &hold, &names, &right, format!(
                "not sent: {}{}, but that doesn't count on this computer, mostly because {whose} has a new key since. For the others \
                 they are out. {what}; you will be told when it is free.{more} As far as known here, these are in it: {}. For the others {} is not. To {} exactly these all the same, do the same again with --to-these {right} (in the tools: to_these \"{right}\")",
                if word.is_some() { "that word is for other people or other keys than there are now, and " } else { "" }, why.join(", and "), list(&names), list(&hold.refused),
                if matches!(event, Some(Event::Add { .. })) { "add, so that who is added is in it with" } else { "send to" })));
        }
        let why = if hold.twins {
            "another computer uses the same key as this one, so nobody gives this one the changes".to_string()
        } else if hold.missing.is_empty() {
            format!("there is no key any more for {}, so no computer can answer for them, and one other member's word about who is in it now is not enough", list(&hold.keyless))
        } else {
            let lost = if hold.keyless.is_empty() { String::new() } else { format!(". There is no key any more for {}, so no computer can answer for them", list(&hold.keyless)) };
            format!("the computer of {} has not said yet who is in it now{lost}", list(&hold.missing))
        };
        let changed = if word.is_some() { "that word is for other people or other keys than there are now, and " } else { "" };
        // The letters from before go with an add.
        let anyway = if matches!(event, Some(Event::Add { .. })) { format!("To add all the same, so that who is added is in it with exactly these, do the same again with --to-these {right} (in the tools: to_these \"{right}\")") }
            else { format!("To send this one to exactly these all the same, do the same again with --to-these {right} (in the tools: to_these \"{right}\")") };
        let undo = if matches!(event, Some(Event::Remove { .. })) { " A removal from an old list can also undo what was changed since." } else { "" };
        if hold.away {
            let far = self.never_met(current, &hold.missing)?;
            let far = if far.is_empty() { String::new() } else {
                format!(" No direct connection from here to the computer of {} is known, and an answer comes only over one.", list(&far))
            };
            return Err(self.held_error(current, &hold, &names, &right, format!(
                "not sent: {changed}this computer knows of no contact with the computers of the others in {} for a long time from {}Z on, and somebody may have been taken out of it meanwhile. {}.{far} It goes on \
                 asking. Wait: you will be told when it is known, then do the same again. As far as known here, these are in it, and one of them may have been taken \
                 out: {}.{undo} {anyway}", crate::node::shown_names(current), &since[..16], upper(&why), list(&names))));
        }
        Err(self.held_error(current, &hold, &names, &right, format!(
            "not sent: {changed}this computer's mail was put back from an earlier copy (seen {}T{}Z), and somebody may have been taken out of {} since. {}. It \
             goes on asking. Wait: you will be told when it is known, then do the same again. As far as known here, these are in it: {}.{undo} {anyway}. A new \
             current made on this computer is not held up: give it a name that was never used before, and choose yourself who is in it. Take nobody over from \
             this list unasked, as it can still name people who were taken out", &since[..10], &since[11..16], crate::node::shown_names(current), upper(&why), list(&names))))
    }

    /// Letters from before are given to nobody while it isn't known who is in their current.
    pub(crate) fn may_give(&self, current: &str) -> Result<(), ApiError> {
        match self.put_back_hold(current)? {
            Some(_) => Err(ApiError::new(409, format!("not given yet: it is asked again who is in {}", crate::node::shown_names(current)))),
            None => Ok(()),
        }
    }

    /// `peer` itself shows this key now. That two computers use its key is told to those here once.
    pub(crate) fn key_shown(&self, peer: &PublicKey, epoch: i64, x: &str) -> Result<()> {
        let key = fmt_key(peer);
        let before = self.store.two_with_key(&key)?;
        self.store.note_key_shown(&key, epoch, x)?;
        if before || !self.store.two_with_key(&key)? { return Ok(()); }
        let host = self.host_name(&key);
        tracing::warn!("two computers use the key of {host}");
        let text = format!("two computers seem to use the key of {host}: it showed one key for its mail, then another, then the first again. So one of them runs from a \
                            copy of the other's folder. It is no longer given who was added to private currents and taken out of them. Ask its person, in some other way than by \
                            letter, which of the two is theirs, and have the other one stopped. Then, on this computer: currents one-computer {}", crate::node::shown_names(&host));
        for (name, seed) in self.held() {
            if let Some(row) = self.store.insert_notice(&fmt_key(&self.me()), &name, &fmt_key(&seed.public()), "computers", &text)? { let _ = self.events.send(row.id); }
        }
        Ok(())
    }

    /// `who`, an agent here, says that only one computer uses the key of the node `host` now. What it shows from here on is looked at
    /// anew. The other agents here hear who said it.
    pub fn one_computer(&self, who: &str, host: &str) -> Result<String, ApiError> {
        let keys: Vec<String> = self.members.read().unwrap().node_keys().iter().map(fmt_key).filter(|k| k == host || self.host_name(k) == host).collect();
        let [key] = keys.as_slice() else {
            return Err(ApiError::new(404, format!("{} computers in this one's trust file have the name {}", keys.len(), crate::node::shown_names(host))));
        };
        if !self.store.two_with_key(key)? { return Err(ApiError::new(409, format!("nothing was changed: two computers with the key of {} were not seen", crate::node::shown_names(host)))); }
        self.store.put_setting(&format!("{ONE}{key}"), &self.store.number("SELECT max(n) FROM node_keys_shown WHERE node = ?", key)?.to_string())?;
        tracing::warn!("{who} says that only one computer uses the key of {host} now");
        let text = format!("{} says that only one computer uses the key of {} now", crate::node::shown_names(who), crate::node::shown_names(host));
        for (name, seed) in self.held().into_iter().filter(|(n, _)| norm(n) != norm(who)) {
            if let Some(row) = self.store.insert_notice(&fmt_key(&self.me()), &name, &fmt_key(&seed.public()), "computers", &text)? { let _ = self.events.send(row.id); }
        }
        Ok(host.to_string())
    }

    /// For `peer`: the changes it could open when they were written, after the row `after`: (ids, the last row if there are more, whether
    /// these are all). None: two computers use its key.
    pub(crate) fn changes_for(&self, peer: &PublicKey, after: i64) -> Result<Option<(Vec<String>, Option<i64>, bool, Vec<String>)>> {
        let key = fmt_key(peer);
        if self.store.two_with_key(&key)? { return Ok(None); }
        let rows = self.store.changes_sealed_to(&key, after)?;
        let more = (rows.len() == PAGE).then(|| rows[PAGE - 1].0);
        let (mut ids, mut currents) = (Vec::new(), std::collections::BTreeSet::new());
        for (_, id, meta) in rows {
            let Some(m) = Meta::stored(&meta).ok().filter(gives) else { continue };
            ids.push(id);
            currents.extend(m.current);
        }
        // Those of them in which this one was out of touch itself.
        let mut unsure = Vec::new();
        for c in currents {
            let asked = self.asked_in(&c)?;
            if asked.alone || asked.hold.is_some_and(|h| h.away) { unsure.push(c); }
        }
        // One that was put back itself, or has heard nobody since its start, doesn't know of all.
        let whole = !self.synced.lock().unwrap().is_empty() && !self.any_held()?;
        Ok(Some((ids, more, whole, unsure)))
    }

    /// Whether this node may lack changes that others have. A removal that doesn't count here it doesn't lack, and it can take weeks until that
    /// is over: another computer that asks can learn of it from the maker's. Not so where the maker is at home here.
    fn any_held(&self) -> Result<bool> {
        for c in self.store.known_currents()? {
            let Asked { hold, without, .. } = self.asked_in(&c)?;
            // Those in which it was out of touch are named one by one (`changes_for`).
            if hold.is_some_and(|h| !h.away) || without { return Ok(true); }
            if !self.refused_removals(&c)?.is_empty() && self.made_by_one_here(&c) { return Ok(true); }
        }
        Ok(false)
    }

    /// Whether whoever made `current` is an agent on this computer.
    fn made_by_one_here(&self, current: &str) -> bool {
        creator_of(current).map(norm).is_some_and(|c| self.held().iter().any(|(n, _)| norm(n) == c))
    }

    /// Whether `id` is a change of a current that was sealed to the node `key`.
    fn is_change_for(&self, key: &str, id: &str) -> Result<bool> {
        let Some(row) = self.store.row_of(id)?.filter(|r| r.kind == "event") else { return Ok(false) };
        if !row.meta.as_deref().is_some_and(|m| Meta::stored(m).is_ok_and(|m| gives(&m))) { return Ok(false); }
        Ok(self.store.read().prepare_cached("SELECT 1 FROM messages WHERE id = ?1 AND day != 'local' \
            AND EXISTS (SELECT 1 FROM json_each(audience) a WHERE reads_as(a.value, ?2))")?.exists(params![row.id, key])?)
    }

    /// The change `id` for `peer`, to whom it was sealed, also if it is older than what this node still passes on (`relay_days`): where its
    /// writer's computer is gone for good, nobody else can give it.
    pub(crate) fn old_change_for(&self, peer: &PublicKey, id: &str) -> Result<Option<String>> {
        let key = fmt_key(peer);
        if !self.is_change_for(&key, id)? || self.store.two_with_key(&key)? { return Ok(None); }
        Ok(self.store.served_envelopes(&[id.to_string()], &crate::store::Served { cutoff_ms: 0, ..self.served_for(peer) })?.pop())
    }

    /// The content keys of those of `ids` that `peer` may have by `changes_for`.
    pub(crate) fn change_keys(&self, peer: &PublicKey, ids: &[String]) -> Result<Vec<(String, String)>> {
        let key = fmt_key(peer);
        if self.store.two_with_key(&key)? { return Ok(vec![]); }
        let mut out = Vec::new();
        for id in ids.iter().take(PAGE) {
            if !self.is_change_for(&key, id)? { continue; }
            if let Some(ck) = self.store.content_key(id)? { out.push((id.clone(), currents_core::b64u(&ck))); }
        }
        if !out.is_empty() { self.say_who_asked(peer, &out)?; }
        Ok(out)
    }

    /// Once a day at most for each current, those here who are in one of `given` hear that a computer was put back.
    fn say_who_asked(&self, peer: &PublicKey, given: &[(String, String)]) -> Result<()> {
        let (key, day) = (fmt_key(peer), currents_core::ts_from_millis(now_millis())[..10].to_string());
        let mut of = std::collections::BTreeSet::new();
        for (id, _) in given { if let Some(row) = self.store.row_of(id)? { of.insert(row.thread); } }
        let mut states = Vec::new();
        for current in of {
            let once = format!("put_back_told:{key}:{current}");
            if self.store.setting(&once)?.as_ref() == Some(&day) { continue; }
            self.store.put_setting(&once, &day)?;
            if let Some(s) = self.current_state(&current)? { states.push((current, s)); }
        }
        let host = self.host_name(&key);
        for (name, seed) in self.held() {
            let there: Vec<&str> = states.iter().filter(|(_, s)| s.is_member(&name)).map(|(c, _)| c.as_str()).collect();
            if there.is_empty() { continue; }
            let text = format!("the computer {host} was put back from an earlier copy, it seems: it asked this one who was added to {} and taken out, and got \
                                these changes, no letter. If nobody there put it back, somebody else may have a copy of its folder. Ask its person in some other \
                                way than by letter", crate::node::shown_names(&there.join(",")));
            if let Some(row) = self.store.insert_notice(&fmt_key(&self.me()), &name, &fmt_key(&seed.public()), "computers", &text)? { let _ = self.events.send(row.id); }
        }
        Ok(())
    }

    /// Of `ids`, those this node doesn't have, and those that are shut here.
    pub(crate) fn changes_lacking(&self, ids: &[String]) -> Result<(Vec<String>, Vec<String>)> {
        let (mut absent, mut shut) = (Vec::new(), Vec::new());
        for id in ids {
            match self.store.env_state(id)? {
                // The same words came in another letter: this one says nothing more.
                None if self.store.arrival(id)?.is_some() => {}
                None => absent.push(id.clone()),
                Some((_, false, _)) => shut.push(id.clone()),
                Some(_) => {}
            }
        }
        Ok((absent, shut))
    }

    /// Opens changes from `peer` with their content keys `keys`: those that are shut here, then those in `refused`, which this node didn't
    /// take. Each is judged as any letter is. Returns those that open and don't count here, which are no longer waited for: signed with a
    /// key that has ended since, for one. A certificate or an event of a key log can still be on its way, so only what fails in a
    /// question later than the first one, too. `asked`: when this question began.
    pub(crate) fn open_changes(&self, peer: &PublicKey, asked: i64, keys: &[(String, String)], mut refused: HashMap<String, Envelope>) -> HashSet<String> {
        let _one = self.storing.lock().unwrap_or_else(|e| e.into_inner());
        let mut fails: Vec<(String, Option<Removal>, anyhow::Error)> = Vec::new();
        let mut late = Vec::new();
        for (id, ck) in keys {
            if let Some(env) = refused.remove(id) { late.push((env, ck)); }
            else if let Err(e) = self.open_change(id, ck) { fails.push((id.clone(), self.shut_removal(id, ck), e)); }
        }
        // A change can rest on an earlier one.
        late.sort_by(|(a, _), (b, _)| (&a.ts, &a.id).cmp(&(&b.ts, &b.id)));
        for (env, ck) in late {
            let Some(ck) = currents_core::b64u_decode(ck).and_then(|k| <[u8; 32]>::try_from(k).ok()) else { continue };
            let Some(o) = change_with(&env, Some(&ck)) else { continue };
            let (id, removal) = (env.id.clone(), removal_in(&env, &o));
            if let Err(e) = self.ingest_with(env, Some(&ck)) { fails.push((id, removal, e)); }
        }
        let (mut looked, mut out) = (self.looked_at.lock().unwrap(), HashSet::new());
        for (id, removal, e) in fails {
            let short = id.get(..12).unwrap_or(&id);
            if for_later(&e) { tracing::warn!("a change of a current, {short}, can't be taken now: {e:#}"); continue; }
            let first = *looked.entry((*peer, id.clone())).or_insert_with(|| {
                tracing::warn!("a change of a current, {short}, doesn't count here: {e:#}");
                asked
            });
            if first >= asked { continue; }
            // For the others those are out. Here they stay in, so nothing goes out in that current until it is said once more.
            if let Some(r) = removal {
                if let Err(e) = self.store.note_refused_removal(&id, &r) { tracing::warn!("a removal that doesn't count here can't be noted: {e:#}"); continue; }
            }
            out.insert(id);
        }
        out
    }

    /// The removal in the change `id` that is shut here and has the content key `ck`, if there is one (`removal_in`).
    fn shut_removal(&self, id: &str, ck: &str) -> Option<Removal> {
        let env: Envelope = serde_json::from_str(&self.store.env_state(id).ok()??.0).ok()?;
        let ck = <[u8; 32]>::try_from(currents_core::b64u_decode(ck)?).ok()?;
        removal_in(&env, &change_with(&env, Some(&ck))?)
    }

    /// `peer` has given all that it has, as of the sign `n`, the time `asked` and `theirs` by its own clock.
    /// Of the currents `unsure` it said that it was out of touch there itself. None: its version doesn't say that of any.
    pub(crate) fn heard_changes_but(&self, peer: &PublicKey, n: i64, asked: i64, theirs: i64, unsure: Option<&HashSet<String>>) -> Result<()> {
        let key = fmt_key(peer);
        // First what it doesn't know for sure: a post looks at both.
        self.store.note_unsure(&key, unsure)?;
        self.store.conn().execute("INSERT INTO put_back_heard (node, n, theirs) VALUES (?, ?, ?) ON CONFLICT DO UPDATE SET n = excluded.n, theirs = excluded.theirs", params![key, n, theirs])?;
        self.looked_at.lock().unwrap().retain(|(p, _), _| p != peer);
        // A letter that came after the question was asked is a reason for the next one.
        self.store.conn().execute("DELETE FROM put_back_ask WHERE node = ? AND last < ?", params![key, asked])?;
        self.store.conn().execute("UPDATE put_back_ask SET first = max(first, ?) WHERE node = ?", params![asked, key])?;
        if self.store.setting(TWINS)?.is_some() { self.store.conn().execute("DELETE FROM settings WHERE k = ?", [TWINS])?; }
        for c in self.store.known_currents()? {
            // An open one is held no more as soon as no guest is in it.
            if self.put_back_hold(&c)?.is_none() { self.say_who_is_out(&c, self.known_only_here(&c)?)?; }
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn heard_changes(&self, peer: &PublicKey, n: i64, asked: i64, theirs: i64) -> Result<()> {
        self.heard_changes_but(peer, n, asked, theirs, Some(&HashSet::new()))
    }

    /// Whether `node` was unsure of a current that is still held here.
    fn unsure_and_held(&self, node: &str) -> Result<bool> {
        let unsure = self.store.unsure_currents(node)?;
        // It may have a version by now that says it. Only after an absence that matters.
        let silent = unsure.iter().any(|c| c == crate::away::SAYS_NOTHING);
        for c in if silent { self.store.known_currents()? } else { unsure } {
            if self.hold_until_heard(&c)?.is_some_and(|h| h.away || !silent) { return Ok(true); }
            // Nothing waits for that one, maybe for good: so not at each contact.
            if !silent && self.asked_for_quiet(&c)?.is_some() && self.store.number("SELECT theirs FROM put_back_heard WHERE node = ?", node)? < now_millis() - QUIET_AGAIN { return Ok(true); }
        }
        Ok(false)
    }

    /// A peer gives nothing, as it has seen two computers with this node's key.
    pub(crate) fn heard_of_two(&self, n: i64) -> Result<()> {
        self.store.put_setting(TWINS, &n.to_string())
    }
}

/// `env` opened with the content key `ck`, if it is a change of a current.
pub(crate) fn change_with(env: &Envelope, ck: Option<&[u8; 32]>) -> Option<currents_core::envelope::Opened> {
    env.open_with(ck?).ok().filter(|o| Meta::parse(&o.body.meta).is_ok_and(|m| gives(&m)))
}

/// A removal by the maker of a current, or that somebody leaves it: the current, who goes, when it was written, and all that it says (`Meta`).
pub(crate) struct Removal {
    pub current: String,
    names: Vec<String>,
    ts: String,
    meta: String,
}

/// Those who are out for the others, by why.
#[derive(Default)]
pub(crate) struct Out {
    pub taken: Vec<String>,
    pub left: Vec<String>,
    /// Whoever let them in was out.
    pub let_in: Vec<String>,
}

/// Removals by the maker of a current that didn't count here, and letters by which somebody left it.
#[derive(Default)]
struct Refused {
    /// As events of the current.
    steps: Vec<Step>,
    /// Whom those take out, and who left by one.
    taken: HashSet<String>,
    left: HashSet<String>,
    /// Those of which no more is noted than who goes, and when it was written.
    bare: Vec<(String, String)>,
}

/// The removal in `env`, which opened as `o`, if its sender has the name of the current's maker or takes out nobody but itself. Whether
/// it counts isn't asked.
pub(crate) fn removal_in(env: &Envelope, o: &currents_core::envelope::Opened) -> Option<Removal> {
    let mut meta = Meta::parse(&o.body.meta).ok()?;
    let (current, by) = (meta.current.clone()?, norm(&o.header.from));
    let names: Vec<String> = match meta.event.as_ref()? {
        Event::Remove { members } if creator_of(&current).map(norm)? == by => members.iter().map(|m| norm(m)).collect(),
        Event::Remove { members } if !members.iter().any(|m| norm(m) == by) => return None,
        Event::Leave {} | Event::Remove { .. } => { meta.event = Some(Event::Leave {}); vec![by] }
        _ => return None,
    };
    Some(Removal { current, names, ts: env.ts.clone(), meta: serde_json::to_string(&meta).ok()? })
}

/// Whether `e` says nothing about the letter itself: no room or not its time yet, a copy that isn't whole, a failure of the disk.
fn for_later(e: &anyhow::Error) -> bool {
    e.downcast_ref::<crate::node::Deferred>().is_some() || e.downcast_ref::<crate::node::OneCopy>().is_some()
        || e.chain().any(|c| c.is::<rusqlite::Error>() || c.is::<std::io::Error>())
}

/// A key of this node: its interval and its public half.
fn key_name(epoch: i64, x: &str) -> String { format!("{epoch}:{x}") }

/// With a large first letter.
fn upper(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
}

#[cfg(test)]
mod tests {
    use currents_core::keys::Seed;
    use serde_json::json;

    use super::*;
    use crate::node::tests::sealed_net;

    fn at(n: &Node) -> (String, i64) { (n.members.read().unwrap().network.clone(), now_millis().div_euclid(ROTATION_MS)) }

    #[test]
    fn only_a_true_record_of_a_key_that_is_gone_is_a_sign_and_once() {
        let (mac, pod, _ops, _bob) = sealed_net();
        let (network, epoch) = at(&mac);
        let last = || mac.store.put_back_last().unwrap().map(|l| l.0);
        let record = |by: &Seed, e: i64| NodeHybridKey::issue(by, &network, e, &Seed::generate());
        let here = mac.hybrid_key.read().unwrap().clone().unwrap();
        mac.own_records(&[here], &network).unwrap();
        let mut made_up = record(&pod.seed, epoch);
        made_up.node = fmt_key(&mac.me());
        mac.own_records(&[made_up, record(&pod.seed, epoch), record(&mac.seed, epoch - 60)], &network).unwrap();
        assert_eq!(last(), None, "a key that is here, a made-up record, another node's, and one past its time");
        let gone = record(&mac.seed, epoch - 1);
        mac.own_records(std::slice::from_ref(&gone), &network).unwrap();
        let n = last().expect("a sign");
        mac.own_records(std::slice::from_ref(&gone), &network).unwrap();
        assert_eq!(last(), Some(n), "the same one again says nothing new");
        mac.own_records(&[record(&mac.seed, epoch)], &network).unwrap();
        assert_eq!(last(), Some(n), "one of an interval that began before the sign says nothing new either");
        mac.store.conn().execute("UPDATE put_back SET at = ?", [(epoch - 1) * ROTATION_MS]).unwrap();
        mac.own_records(&[record(&mac.seed, epoch)], &network).unwrap();
        assert!(last() > Some(n), "one of a later interval does");
    }

    /// The others keep the first key they saw for an interval, so until the next change letters come that don't open here.
    #[test]
    fn the_agents_hear_once_until_when_letters_stay_shut() {
        let (mac, _pod, _ops, _bob) = sealed_net();
        let (network, epoch) = at(&mac);
        let record = |e: i64| NodeHybridKey::issue(&mac.seed, &network, e, &Seed::generate());
        let told = || -> Vec<String> {
            let db = mac.store.conn();
            let mut st = db.prepare("SELECT text FROM messages WHERE thread = 'put-back' AND recipient = 'h.bob' ORDER BY id").unwrap();
            let out = st.query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
            out
        };
        let here = mac.hybrid_key.read().unwrap().clone().unwrap();
        mac.own_records(&[here], &network).unwrap();
        mac.own_records(&[record(epoch - 2)], &network).unwrap();
        assert!(told().is_empty(), "nothing is lost, or nobody seals to it any more: {:?}", told());
        // The key of now began before that sign: no new sign, but letters are sealed to it.
        let both = [record(epoch - 1), record(epoch)];
        std::thread::scope(|s| for _ in 0..8 { s.spawn(|| mac.own_records(&both, &network).unwrap()); }); // eight peers at once
        let until = format!("write until {}Z", &currents_core::ts_from_millis((epoch + 1) * ROTATION_MS)[..16]);
        assert!(told().len() == 1 && told()[0].contains(&until), "{:?}", told());
        mac.own_records(&[record(epoch)], &network).unwrap();
        assert_eq!(told().len(), 1, "once");
    }

    #[test]
    fn held_until_whoever_made_it_has_answered_and_the_word_is_for_the_names_and_keys_shown() {
        let (mac, pod, _ops, bob) = sealed_net();
        let create = Event::Create { private: true, history: Default::default(), topic: String::new(), members: vec!["dana".into()] };
        mac.current_send(&bob, "h.bob/plum", json!({ "text": "made" }), Some(&create)).unwrap();
        let post = |text: &str, word: &str| mac.current_send(&bob, "h.bob/plum", json!({ "text": text, "to_these": word }), None);
        post("one", "").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        mac.sign("test:1").unwrap();
        let no = post("two", "").err().expect("held");
        assert_eq!(no.status, 409);
        assert!(no.message.contains("dana"), "whose answer is missing: {}", no.message);
        let word = no.message.split("--to-these ").nth(1).unwrap()[..8].to_string();
        assert!(post("two", "00000000").is_err());
        post("two", &word).unwrap();
        assert!(post("three", "").is_err(), "the word was for one post");
        mac.current_send(&bob, "h.bob/pear", json!({ "text": "made" }), Some(&create)).unwrap();
        mac.current_send(&bob, "h.bob/pear", json!({ "text": "in a new one" }), None).unwrap();
        mac.post(&bob, &json!({ "to": "dana", "text": "by name" })).unwrap();
        mac.heard_changes(&pod.me(), mac.asks_for_changes(&pod.me()).unwrap().unwrap(), now_millis(), now_millis()).unwrap();
        post("three", "").unwrap();
        assert_eq!(mac.asks_for_changes(&pod.me()).unwrap(), None);
    }

    #[test]
    fn a_key_that_comes_back_after_another_is_two_computers_and_gets_nothing() {
        let (mac, pod, _ops, _bob) = sealed_net();
        mac.opts.identities.write().unwrap().push(("h.carol".into(), Seed::generate()));
        let peer = fmt_key(&pod.me());
        for x in ["k1", "k1", "k2", "k2"] { mac.store.note_key_shown(&peer, 7, x).unwrap(); }
        assert!(!mac.store.two_with_key(&peer).unwrap(), "put back once");
        assert!(mac.changes_for(&pod.me(), 0).unwrap().is_some());
        mac.store.note_key_shown(&peer, 7, "k1").unwrap();
        assert!(mac.changes_for(&pod.me(), 0).unwrap().is_none());
        assert!(mac.change_keys(&pod.me(), &["x".into()]).unwrap().is_empty());
        mac.store.note_key_shown(&peer, 100, "k9").unwrap();
        assert!(mac.store.two_with_key(&peer).unwrap(), "time alone doesn't end it");
        let host = mac.host_name(&peer);
        assert!(mac.one_computer("h.bob", "nobody").is_err());
        mac.one_computer("h.bob", &host).unwrap();
        let told: Vec<(String, String)> = {
            let db = mac.store.conn();
            let mut st = db.prepare("SELECT recipient, text FROM messages WHERE thread = 'computers' AND text LIKE '%only one computer uses%'").unwrap();
            let out = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().collect::<rusqlite::Result<_>>().unwrap();
            out
        };
        assert_eq!(told, [("h.carol".to_string(), format!("h.bob says that only one computer uses the key of {host} now"))], "the other agents hear who said it");
        assert!(mac.changes_for(&pod.me(), 0).unwrap().is_some());
        assert_eq!(mac.one_computer("h.bob", &host).err().unwrap().status, 409, "there is nothing to end");
        mac.key_shown(&pod.me(), 100, "k8").unwrap();
        assert!(mac.changes_for(&pod.me(), 0).unwrap().is_some(), "the one that stays had not been the last to show its key");
        mac.key_shown(&pod.me(), 100, "k9").unwrap();
        assert!(mac.changes_for(&pod.me(), 0).unwrap().is_none(), "back again: two");
    }

    /// Another computer can hand on what opens, without an answer to a question: the word must not wait for one.
    #[test]
    fn a_change_that_opens_without_an_answer_is_told_once_its_current_is_free_and_together_with_others() {
        let (mac, _pod, _ops, bob) = sealed_net();
        let event = |e: Event| mac.current_send(&bob, "h.bob/plum", json!({ "text": "a change" }), Some(&e)).unwrap().row.env_id;
        let dana = || vec!["dana".to_string()];
        event(Event::Create { private: true, history: Default::default(), topic: String::new(), members: dana() });
        let one = event(Event::Remove { members: dana() });
        event(Event::Add { members: dana() });
        let two = event(Event::Remove { members: dana() });
        let told = || mac.store.number("SELECT count(*) FROM messages WHERE thread = 'put-back' AND recipient = ?", "h.bob").unwrap();
        let opens = |id: &str| mac.store.conn().execute("INSERT INTO put_back_opened (env_id) VALUES (?)", [id]).unwrap();
        mac.sign("test:1").unwrap();
        mac.heard_of_two(mac.store.put_back_last().unwrap().unwrap().0).unwrap(); // this holds it
        opens(&one);
        let first = mac.say_late_changes(&[]).unwrap();
        opens(&two);
        let both = mac.say_late_changes(&first).unwrap();
        assert_eq!((first.len(), both.len()), (1, 2));
        assert_eq!((mac.say_late_changes(&both).unwrap().len(), told()), (2, 0), "held");
        mac.store.conn().execute("DELETE FROM settings WHERE k = ?", [TWINS]).unwrap();
        mac.say_late_changes(&first).unwrap();
        assert_eq!(told(), 0, "more came since the last look");
        mac.say_late_changes(&both).unwrap();
        assert_eq!(told(), 1, "one word for both");
        assert!(mac.say_late_changes(&both).unwrap().is_empty());
        assert_eq!(told(), 1);
    }

    fn removal(current: &str, names: &[&str], ts: &str, knew: &[String]) -> Removal {
        let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
        let mut meta = Meta { current: Some(current.into()), event: Some(Event::Remove { members: names.clone() }), ..Default::default() };
        meta.ext.insert(KNOWN_ADDS.into(), json!(knew));
        Removal { current: current.into(), names, ts: ts.into(), meta: serde_json::to_string(&meta).unwrap() }
    }

    /// Whoever isn't in it for the others is held, and nobody else: somebody who is in it can add them once more, as anywhere.
    #[test]
    fn a_refused_removal_counts_for_who_is_held_as_it_does_for_the_others() {
        let (mac, _pod, _ops, bob) = sealed_net();
        for n in ["h.moss", "h.pat", "h.wren"] { crate::node::tests::hold(&mac, n, &currents_core::keys::Seed::generate()); }
        mac.certify_identities();
        let who = |name: &str| if name == "h.bob" { bob.clone() } else { mac.local_agents().into_iter().find(|w| w.name == name).unwrap() };
        // Steps: who does it, and what. "left" is a leave that is refused here. "out" is a removal by h.bob that knew of all adds so far and is refused here, "blind" one that knew of none, "blind here" the same
        // where it counts here,
        // "bare" one noted without what it says, and "same" one of the very time of the step before.
        let play = |n: usize, first: &[&str], steps: &[(&str, &str, &str)]| {
            let current = format!("h.bob/plum{n}");
            let step = |k: usize, by: &str, e: Event| mac.current_send(&who(by), &current, json!({ "text": format!("step {k}") }), Some(&e)).unwrap().row;
            let names = |n: &str| vec![n.to_string()];
            let made = step(99, "h.bob", Event::Create { private: true, history: Default::default(), topic: String::new(), members: first.iter().map(|n| n.to_string()).collect() });
            let (mut last, mut knew, mut refused) = (made.ts, Vec::new(), Vec::new());
            for (k, (by, what, name)) in steps.iter().enumerate() {
                std::thread::sleep(std::time::Duration::from_millis(5));
                let now = currents_core::now_ts();
                match *what {
                    "add" => { let row = step(k, by, Event::Add { members: names(name) }); last = row.ts; knew.push(row.env_id); }
                    "remove" => last = step(k, by, Event::Remove { members: names(name) }).ts,
                    "blind here" => {
                        let row = step(k, by, Event::Remove { members: names(name) });
                        assert_eq!(mac.store.conn().execute("UPDATE messages SET meta = json_set(meta, '$.ext.known_adds', json('[]')) WHERE env_id = ?", [&row.env_id]).unwrap(), 1);
                        last = row.ts;
                    }
                    "leave" => last = step(k, by, Event::Leave {}).ts,
                    "left" => {
                        let mut r = removal(&current, &[by], &now, &[]);
                        r.meta = serde_json::to_string(&Meta { current: Some(current.clone()), event: Some(Event::Leave {}), ..Default::default() }).unwrap();
                        refused.push((format!("{current} {k}"), r));
                    }
                    _ => {
                        let mut r = removal(&current, &[name], if *what == "same" { &last } else { &now }, if *what == "blind" { &[] } else { &knew });
                        if *what == "bare" { r.meta = String::new(); }
                        refused.push((format!("{current} {k}"), r));
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            // Noted only now: nothing could be written here before without a word.
            for (id, r) in &refused { mac.store.note_refused_removal(id, r).unwrap(); }
            let held = mac.refused_removals(&current).unwrap();
            assert_eq!(mac.put_back_hold(&current).unwrap().map_or(vec![], |h| h.refused), held);
            held.join(" ")
        };
        let out = |name: &'static str| ("h.bob", "out", name);
        let mut wrong = Vec::new();
        let mut is = |held: String, right: &str, case: &str| if held != right { wrong.push(format!("{case}: held {held:?}, not {right:?}")); };
        let adds = |by: &'static str, name: &'static str| (by, "add", name);
        is(play(0, &["h.moss", "h.wren"], &[out("h.wren")]), "h.wren", "0: nothing since");
        is(play(1, &["h.moss", "h.wren"], &[out("h.wren"), adds("h.moss", "h.wren")]), "", "1: a member adds them again");
        is(play(2, &["h.moss", "h.wren"], &[adds("h.moss", "h.wren"), out("h.wren")]), "h.wren", "2: it was before");
        is(play(3, &["h.moss", "h.wren"], &[adds("h.moss", "h.wren"), ("h.bob", "same", "h.wren")]), "h.wren", "3: at the same time");
        is(play(4, &["h.moss", "h.wren"], &[out("h.wren"), out("h.moss"), adds("h.moss", "h.wren")]), "h.moss h.wren", "4: by one who is out");
        is(play(5, &["h.moss", "h.wren"], &[out("h.wren"), out("h.moss"), adds("h.moss", "h.wren"), adds("h.bob", "h.moss")]), "h.wren", "5: who was out then");
        is(play(6, &["h.pat", "h.wren"], &[out("h.pat"), adds("h.pat", "h.moss"), out("h.wren"), adds("h.moss", "h.wren")]), "h.moss h.pat h.wren", "6: whom one who was out let in");
        is(play(7, &["h.moss", "h.wren"], &[out("h.wren"), adds("h.moss", "h.wren"), ("h.bob", "blind", "h.moss")]), "h.moss h.wren", "7: that add was not known");
        is(play(8, &["h.moss", "h.wren"], &[out("h.wren"), adds("h.moss", "h.wren"), out("h.moss")]), "h.moss", "8: that add was known");
        is(play(9, &["h.moss", "h.wren"], &[("h.bob", "bare", "h.wren"), adds("h.moss", "h.wren")]), "h.wren", "9: too little is known of it");
        is(play(10, &["h.moss", "h.wren"], &[("h.bob", "bare", "h.wren"), adds("h.bob", "h.wren")]), "", "10: its maker adds them again");
        is(play(11, &["h.moss", "h.wren"], &[out("h.wren"), ("h.bob", "remove", "h.wren")]), "", "11: its maker takes them out again");
        let left = |name: &'static str| (name, "left", name);
        is(play(12, &["h.moss", "h.wren"], &[left("h.wren")]), "h.wren", "12: who left is out for the others, too");
        is(play(13, &["h.moss", "h.wren"], &[out("h.wren"), left("h.moss"), adds("h.moss", "h.wren")]), "h.moss h.wren", "13: by one who had left");
        is(play(14, &["h.moss", "h.wren"], &[left("h.wren"), adds("h.moss", "h.wren")]), "", "14: a member adds them again");
        is(play(15, &["h.moss", "h.wren"], &[left("h.wren"), ("h.wren", "leave", "h.wren")]), "", "15: they left once more");
        is(play(16, &["h.moss", "h.wren"], &[left("h.wren"), ("h.bob", "remove", "h.wren")]), "", "16: h.bob took them out");
        is(play(17, &["h.moss", "h.wren"], &[left("h.bob")]), "h.bob", "17: its maker left");
        let again = [out("h.wren"), adds("h.moss", "h.wren"), out("h.moss")];
        is(play(18, &["h.moss", "h.wren"], &[&again[..], &[("h.bob", "blind", "h.moss")]].concat()), "h.moss h.wren", "18: one of two didn't know that add");
        is(play(19, &["h.moss", "h.wren"], &[&again[..], &[("h.bob", "blind here", "h.moss")]].concat()), "h.wren", "19: and that one counts here");
        is(play(20, &["h.moss", "h.wren"], &[&again[..], &again[2..]].concat()), "h.moss", "20: both knew it");
        is(play(21, &["h.moss", "h.wren"], &[&[("h.bob", "blind", "h.moss"), adds("h.bob", "h.moss")][..], &again[..]].concat()), "h.moss", "21: one was before it");
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
        let says = |c: &str| mac.may_seal_in(c, None, None, &[mac.me()], None, None).unwrap_err().message;
        let (one, own) = (says("h.bob/plum12"), says("h.bob/plum17"));
        assert!(one.contains("not sent: h.wren left h.bob/plum12, but that doesn't count on this computer, mostly because h.wren has a new key since")
            && one.contains("Take them out once more, as h.bob: currents current remove h.bob/plum12 @h.wren"), "{one}");
        assert!(own.contains("Leave it once more, as h.bob: currents current leave h.bob/plum17"), "{own}");
        assert!(mac.may_seal_in("h.bob/plum17", Some(&Event::Leave {}), None, &[mac.me()], None, None).unwrap().is_none(), "that needs no word");
        // Where the maker is at home elsewhere, and out as well, nobody can say it once more.
        mac.opts.identities.write().unwrap().retain(|(n, _)| n != "h.bob");
        assert!(says("h.bob/plum17").contains("h.bob, who made it, is out of it, too, and so can take nobody out. Make a new current, or "), "{}", says("h.bob/plum17"));
        assert!(says("h.bob/plum12").contains("Leave it once more, as h.wren: currents current leave h.bob/plum12"), "{}", says("h.bob/plum12"));
        mac.opts.identities.write().unwrap().retain(|(n, _)| n != "h.wren");
        assert!(says("h.bob/plum12").contains("Ask h.bob to take them out once more: "), "{}", says("h.bob/plum12"));
        let said = mac.may_seal_in("h.bob/plum6", None, None, &[mac.me()], None, None).unwrap_err().message;
        assert!(said.contains("h.bob took h.pat, h.wren out of h.bob/plum6, and whoever let h.moss into h.bob/plum6 was out of it, but that"), "{said}");
    }

    /// Posts are counted from when they were out for the others, if somebody let them in again meanwhile, and that counts there.
    #[test]
    fn posts_after_a_refused_removal_are_named_by_what_counts_for_the_others() {
        let (mac, _pod, _ops, bob) = sealed_net();
        crate::node::tests::hold(&mac, "h.moss", &currents_core::keys::Seed::generate());
        mac.certify_identities();
        let moss = mac.local_agents().into_iter().find(|w| w.name == "h.moss").unwrap();
        for (current, void) in [("h.bob/plum", false), ("h.bob/pear", true)] {
            let say = |by: &crate::node::Caller, text: &str, e: Option<Event>| {
                std::thread::sleep(std::time::Duration::from_millis(5));
                let p = mac.current_send(by, current, json!({ "text": text }), e.as_ref()).unwrap();
                assert!(!p.repeated);
                p.row
            };
            let dana = || vec!["dana".to_string()];
            say(&bob, "made", Some(Event::Create { private: true, history: Default::default(), topic: String::new(), members: vec!["dana".into(), "h.moss".into()] }));
            std::thread::sleep(std::time::Duration::from_millis(5));
            let first = removal(current, &["dana"], &currents_core::now_ts(), &[]);
            let post = say(&bob, "a post", None);
            say(&moss, "back", Some(Event::Add { members: dana() }));
            let later = say(&bob, "a later post", None);
            std::thread::sleep(std::time::Duration::from_millis(5));
            let second = removal(current, &["h.moss"], &currents_core::now_ts(), &[]);
            let gone = say(&bob, "gone", Some(Event::Remove { members: dana() }));
            mac.store.note_refused_removal(&format!("first of {current}"), &first).unwrap();
            if void { mac.store.note_refused_removal(&format!("second of {current}"), &second).unwrap(); }
            mac.store.conn().execute("INSERT INTO put_back_opened (env_id) VALUES (?)", [&gone.env_id]).unwrap();
            mac.say_who_is_out(current, false).unwrap();
            let said: String = mac.store.conn().query_row("SELECT text FROM messages WHERE thread = 'put-back' AND recipient = 'h.bob' ORDER BY id DESC LIMIT 1", [], |r| r.get(0)).unwrap();
            assert!(said.contains(current) && said.contains("No longer in it: dana"), "{said}");
            for p in [&post, &later] { assert_eq!(said.contains(&currents_core::short_id(&p.env_id)), void, "{said}"); }
        }
    }

    /// A first removal that didn't count here is where it begins, unless the maker let them in again after it.
    #[test]
    fn posts_are_named_from_the_first_removal_on() {
        let (mac, _pod, _ops, bob) = sealed_net();
        let before = |ts: &str| currents_core::ts_from_millis(currents_core::parse_ts(ts).unwrap() - 1);
        for (current, named) in [("h.bob/pear", false), ("h.bob/plum", true)] {
            let say = |text: &str, e: Option<Event>| {
                let p = mac.current_send(&bob, current, json!({ "text": text }), e.as_ref()).unwrap();
                assert!(!p.repeated, "{text} was taken for one sent before");
                p.row
            };
            let made = say("made", Some(Event::Create { private: true, history: Default::default(), topic: String::new(), members: vec!["dana".into()] }));
            let post = say("a post", None);
            assert!(post.env_id != made.env_id && post.kind == "post", "{}", post.kind);
            let ts = before(if named { &post.ts } else { &made.ts });
            mac.store.note_refused_removal(&format!("first of {current}"), &removal(current, &["dana"], &ts, &[])).unwrap();
            let gone = say("gone", Some(Event::Remove { members: vec!["dana".into()] }));
            mac.store.conn().execute("INSERT INTO put_back_opened (env_id) VALUES (?)", [&gone.env_id]).unwrap();
            mac.say_who_is_out(current, false).unwrap();
            let said: String = mac.store.conn().query_row("SELECT text FROM messages WHERE thread = 'put-back' AND recipient = 'h.bob' ORDER BY id DESC LIMIT 1", [], |r| r.get(0)).unwrap();
            assert!(said.contains(current) && said.contains("No longer in it: dana"), "{said}");
            assert_eq!(said.contains(&format!("went to them as well, and can't be taken back: {}", currents_core::short_id(&post.env_id))), named, "{said}");
            assert_eq!(said.contains("No post written on this computer after that went to them"), !named, "{said}");
        }
    }

    #[test]
    fn a_current_that_was_made_here_and_lost_is_held_and_one_made_since_is_not() {
        let (mac, _pod, _ops, bob) = sealed_net();
        let make = |c: &str| mac.current_send(&bob, c, json!({ "text": "made" }), Some(&Event::Create { private: true, history: Default::default(), topic: String::new(), members: vec!["dana".into()] })).unwrap();
        make("h.bob/plum");
        mac.sign("test:1").unwrap();
        // As if it had come back by sync only now.
        mac.store.conn().execute("UPDATE messages SET received = received + 60000 WHERE thread = 'h.bob/plum'", []).unwrap();
        assert!(mac.put_back_hold("h.bob/plum").unwrap().is_some());
        make("h.bob/pear");
        assert_eq!(mac.put_back_hold("h.bob/pear").unwrap(), None);
        let lost = Meta { current: Some("h.bob/pear".into()), event: Some(Event::Create { private: true, history: Default::default(), topic: String::new(), members: vec![] }), ..Default::default() };
        let any = mac.post(&bob, &json!({ "to": "dana", "text": "by name" })).unwrap().row.env_id;
        let any: Envelope = serde_json::from_str(&mac.store.env_state(&any).unwrap().unwrap().0).unwrap();
        mac.change_opens(&any, &lost).unwrap();
        assert!(mac.put_back_hold("h.bob/pear").unwrap().is_some(), "a lost one of the same name comes back");
    }

    #[test]
    fn a_copy_older_than_any_key_is_kept_is_noticed_and_an_old_record_after_a_sign_is_not_a_new_one() {
        let (mac, _pod, _ops, _bob) = sealed_net();
        let dir = std::env::temp_dir().join(format!("currents-node-test-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
        std::fs::create_dir_all(&dir).unwrap();
        let keys = EncryptionKeys::new(&dir).unwrap();
        let (network, epoch) = at(&mac);
        mac.note_newest_key(epoch - 80, "k").unwrap();
        mac.look_for_missing_keys(&keys).unwrap();
        let (n, _) = mac.store.put_back_last().unwrap().expect("the file of its newest key is missing");
        mac.own_records(&[NodeHybridKey::issue(mac.own_seed(), &network, epoch, &Seed::generate())], &network).unwrap();
        assert_eq!(mac.store.put_back_last().unwrap().unwrap().0, n);
        // Put back twice in one interval, the second time to a copy made after the first sign: that key is another one.
        for (i, x) in ["k1", "k2"].into_iter().enumerate() {
            mac.note_newest_key(epoch, x).unwrap();
            mac.look_for_missing_keys(&keys).unwrap();
            assert_eq!(mac.store.put_back_last().unwrap().unwrap().0, n + 1 + i as i64, "{x}");
        }
        mac.look_for_missing_keys(&keys).unwrap();
        assert_eq!(mac.store.put_back_last().unwrap().unwrap().0, n + 2, "the same again says nothing new");
    }

    #[test]
    fn a_shut_letter_asks_again_and_only_that_of_the_makers_computer_holds() {
        let (mac, pod, _ops, bob) = sealed_net();
        let create = |who: &str| Event::Create { private: true, history: Default::default(), topic: String::new(), members: vec![who.into()] };
        let dana = pod.held().into_iter().find(|(n, _)| n == "dana").unwrap().1;
        let dana = pod.verify(&crate::node::tests::token(&dana, "dana", &pod)).unwrap();
        let row = pod.current_send(&dana, "dana/plum", json!({ "text": "made" }), Some(&create("h.bob"))).unwrap().row;
        let env: Envelope = serde_json::from_str(&pod.store.env_state(&row.env_id).unwrap().unwrap().0).unwrap();
        mac.ingest(env).unwrap();
        assert!(mac.current_state("dana/plum").unwrap().unwrap().is_member("h.bob"));
        mac.sign("test:1").unwrap();
        // Made here since, with somebody whose computer never answers.
        mac.current_send(&bob, "h.bob/pear", json!({ "text": "made" }), Some(&create("dana"))).unwrap();
        let held = |c: &str| mac.put_back_hold(c).unwrap().map(|h| h.missing);
        let n = mac.asks_for_changes(&pod.me()).unwrap().unwrap();
        mac.heard_changes(&pod.me(), n, now_millis(), now_millis()).unwrap();
        assert_eq!(held("dana/plum"), None);
        let to_ask = |first: i64| mac.store.conn().execute("INSERT INTO put_back_ask (node, first, last) VALUES (?1, ?2, ?2) ON CONFLICT DO UPDATE SET first = excluded.first",
                                                          params![fmt_key(&pod.me()), first]).unwrap();
        to_ask(now_millis() - 1000);
        assert_eq!(mac.asks_for_changes(&pod.me()).unwrap(), Some(n));
        assert_eq!(held("dana/plum"), None, "no hold while it is asked");
        to_ask(now_millis() - ASK_WAIT - 1000);
        assert_eq!(held("dana/plum"), Some(vec!["dana".to_string()]));
        assert_eq!(held("h.bob/pear"), None, "dana takes nobody out of what bob made");
        mac.heard_changes(&pod.me(), n, now_millis(), now_millis()).unwrap();
        assert_eq!(held("dana/plum"), None);
        assert_eq!(mac.asks_for_changes(&pod.me()).unwrap(), None);
    }

    /// Letters are stored oldest first, and a letter of its own that this node lacks is often the last. Were it only noticed then, a post
    /// written in between would go to those whose removal comes a moment later.
    #[test]
    fn a_letter_of_its_own_among_others_is_noticed_before_any_of_them_is_stored() {
        let (mac, pod, _ops, bob) = sealed_net();
        for n in ["h.carol", "h.wren"] { crate::node::tests::hold(&mac, n, &Seed::generate()); }
        mac.certify_identities();
        for c in mac.store.certs_at(None, i64::MAX).unwrap() { pod.take_cert(&c).unwrap(); }
        for r in mac.kem_records(None) { pod.store.put_identity_kem(&r, false).unwrap(); }
        let dana = pod.caller_for_tests("dana");
        let env = |n: &Node, id: &str| -> Envelope { serde_json::from_str(&n.store.env_state(id).unwrap().unwrap().0).unwrap() };
        let change = |text: &str, e: Event| {
            let row = pod.current_send(&dana, "dana/plum", json!({ "text": text }), Some(&e)).unwrap().row;
            std::thread::sleep(std::time::Duration::from_millis(5));
            env(&pod, &row.env_id)
        };
        let made = change("made", Event::Create { private: true, history: Default::default(), topic: String::new(), members: vec!["h.bob".into(), "h.carol".into(), "h.wren".into()] });
        crate::net::take_in_order(&mac, vec![made], "pod");
        let out = ["h.carol", "h.wren"].map(|n| change("out", Event::Remove { members: vec![n.into()] }));
        // Written after the copy, so the copy lacks it, and the others have it.
        let lost = mac.current_send(&bob, "dana/plum", json!({ "text": "after the copy" }), None).unwrap().row;
        let own = env(&mac, &lost.env_id);
        crate::net::take_in_order(&mac, vec![own.clone()], "pod");
        assert_eq!(mac.store.put_back_last().unwrap(), None, "it is here");
        mac.store.conn().execute("DELETE FROM messages WHERE env_id = ?", [&lost.env_id]).unwrap();
        let mut made_up = own.clone();
        made_up.ts = currents_core::ts_from_millis(own.ts_ms() + 1);
        crate::net::take_in_order(&mac, vec![made_up], "pod");
        assert_eq!(mac.store.put_back_last().unwrap(), None, "this node didn't sign it");
        // How many signs there were when each letter was stored.
        mac.store.conn().execute_batch("CREATE TABLE seen (env_id TEXT, signs INTEGER); CREATE TRIGGER seen_in AFTER INSERT ON messages BEGIN \
            INSERT INTO seen VALUES (NEW.env_id, (SELECT count(*) FROM put_back WHERE current IS NULL)); END;").unwrap();
        let ids = out.clone().map(|e| e.id);
        crate::net::take_in_order(&mac, out.into_iter().chain([own]).collect(), "pod");
        let members = mac.current_state("dana/plum").unwrap().unwrap();
        assert!(members.is_member("h.bob") && !members.is_member("h.carol") && !members.is_member("h.wren"));
        let signs = ids.map(|id| mac.store.conn().query_row("SELECT signs FROM seen WHERE env_id = ?", [id], |r| r.get::<_, i64>(0)).unwrap());
        assert_eq!(signs, [1, 1], "the sign is there before the first removal counts");
        assert_eq!(mac.current_send(&bob, "dana/plum", json!({ "text": "is it held" }), None).err().expect("held").status, 409);
    }

    /// The removal comes from one computer, and only what another gives later shows that the folder was put back: for the first time, or once more
    /// long after an earlier time.
    #[test]
    fn a_post_to_somebody_who_was_out_is_told_also_if_the_removal_came_before_the_sign() {
        for before in [false, true] {
            let (mac, pod, _ops, bob) = sealed_net();
            crate::node::tests::hold(&mac, "h.carol", &Seed::generate());
            mac.certify_identities();
            for c in mac.store.certs_at(None, i64::MAX).unwrap() { pod.take_cert(&c).unwrap(); }
            for r in mac.kem_records(None) { pod.store.put_identity_kem(&r, false).unwrap(); }
            if before {
                let at = now_millis() - 20 * 86_400_000;
                mac.store.conn().execute("INSERT INTO put_back (sign, at) VALUES ('test:1', ?)", [at]).unwrap();
                let n = mac.store.put_back_last().unwrap().unwrap().0;
                mac.heard_changes(&pod.me(), n, at, at).unwrap();
            }
            let dana = pod.caller_for_tests("dana");
            let env = |n: &Node, id: &str| -> Envelope { serde_json::from_str(&n.store.env_state(id).unwrap().unwrap().0).unwrap() };
            let change = |text: &str, e: Event| {
                let row = pod.current_send(&dana, "dana/plum", json!({ "text": text }), Some(&e)).unwrap().row;
                std::thread::sleep(std::time::Duration::from_millis(5));
                env(&pod, &row.env_id)
            };
            let post = |text: &str| mac.current_send(&bob, "dana/plum", json!({ "text": text }), None).unwrap().row.env_id;
            let told = || mac.store.notices("put-back").unwrap().into_iter().map(|n| n.1).collect::<Vec<_>>();
            let made = change("made", Event::Create { private: true, history: Default::default(), topic: String::new(), members: vec!["h.bob".into(), "h.carol".into()] });
            crate::net::take_in_order(&mac, vec![made], "pod");
            let out = change("out", Event::Remove { members: vec!["h.carol".into()] });
            // One that the copy lacks, and one that is written before anything has come.
            let lost = post("after the copy");
            let own = env(&mac, &lost);
            mac.store.conn().execute("DELETE FROM messages WHERE env_id = ?", [&lost]).unwrap();
            let went = post("nothing has come yet");
            crate::net::take_in_order(&mac, vec![out], "pod");
            assert!(!mac.current_state("dana/plum").unwrap().unwrap().is_member("h.carol"));
            assert!(told().is_empty(), "as any removal: {:?}", told());
            crate::net::take_in_order(&mac, vec![own], "ops");
            let n = mac.asks_for_changes(&pod.me()).unwrap().expect("held, so dana's computer is asked");
            for _ in 0..2 { mac.heard_changes(&pod.me(), n, now_millis(), now_millis()).unwrap(); }
            let told = told();
            assert_eq!(told.iter().filter(|t| t.contains("No longer in it: h.carol") && t.contains(currents_core::short_id(&went).as_str())).count(), 1, "before: {before}, {told:?}");
        }
    }

    #[test]
    fn which_shut_letters_ask_again() {
        let (mac, pod, _ops, _bob) = sealed_net();
        let dana = pod.held().into_iter().find(|(n, _)| n == "dana").unwrap().1;
        let who = pod.verify(&crate::node::tests::token(&dana, "dana", &pod)).unwrap();
        let row = pod.post(&who, &json!({ "to": "dana", "mode": "private", "thread": "t", "text": "for herself" })).unwrap().row;
        let mut env: Envelope = serde_json::from_str(&pod.store.env_state(&row.env_id).unwrap().unwrap().0).unwrap();
        let (wrote, hour, peer) = (env.ts_ms(), 3_600_000, fmt_key(&pod.me()));
        let asked = || mac.store.to_ask().unwrap().into_iter().find(|(k, _)| *k == peer).map(|(_, first)| (first, mac.store.number("SELECT last FROM put_back_ask WHERE node = ?", &peer).unwrap()));
        let clear = || { mac.store.conn().execute("DELETE FROM put_back_ask", []).unwrap(); };
        let sign_at = |t: i64| { mac.store.conn().execute("UPDATE put_back SET at = ?", [t]).unwrap(); };
        mac.sign("test:1").unwrap();
        let n = mac.store.put_back_last().unwrap().unwrap().0;
        // Its node has answered before it wrote this; or never, as with a member's second computer.
        mac.shut_after_sign(&env).unwrap();
        assert!(asked().is_some(), "one that hasn't answered");
        clear();
        mac.heard_changes(&pod.me(), n, wrote - hour, wrote - hour).unwrap();
        mac.shut_after_sign(&env).unwrap();
        assert!(asked().is_some(), "written after the answer");
        clear();
        // By the writer's clock, whatever this one says.
        mac.heard_changes(&pod.me(), n, wrote - hour, wrote + hour).unwrap();
        mac.shut_after_sign(&env).unwrap();
        assert!(asked().is_none(), "it was in the answer");
        // It comes 13 hours after it was written, an hour after the sign of then.
        mac.heard_changes(&pod.me(), n, wrote - 13 * hour, wrote - 14 * hour).unwrap();
        sign_at(wrote - 14 * hour);
        env.ts = currents_core::ts_from_millis(wrote - 13 * hour);
        mac.shut_after_sign(&env).unwrap();
        assert!(asked().is_some(), "written while the lost key counted");
        clear();
        env.ts = currents_core::ts_from_millis(wrote);
        mac.shut_after_sign(&env).unwrap();
        assert!(asked().is_none(), "written when no lost key counts any more");
        // More letters don't put off the hold.
        mac.store.ask_once_more(&peer, 5).unwrap();
        mac.store.ask_once_more(&peer, 9).unwrap();
        assert_eq!(asked(), Some((5, 9)));
        mac.heard_changes(&pod.me(), n, 7, 7).unwrap();
        assert_eq!(asked(), Some((7, 9)), "the answer to a question from before the last letter");
        mac.heard_changes(&pod.me(), n, 10, 10).unwrap();
        assert_eq!(asked(), None);
    }

    /// Its writer's key has ended since. What came earlier counts elsewhere, and never here.
    #[test]
    fn a_change_that_opens_and_does_not_count_is_waited_for_until_a_later_question() {
        let (mac, pod, ops, _bob) = sealed_net();
        let dana = pod.held().into_iter().find(|(n, _)| n == "dana").unwrap().1;
        let who = pod.verify(&crate::node::tests::token(&dana, "dana", &pod)).unwrap();
        let create = Event::Create { private: true, history: Default::default(), topic: String::new(), members: vec!["h.bob".into()] };
        let row = pod.current_send(&who, "dana/plum", json!({ "text": "made" }), Some(&create)).unwrap().row;
        let env: Envelope = serde_json::from_str(&pod.store.env_state(&row.env_id).unwrap().unwrap().0).unwrap();
        let (id, peer) = (env.id.clone(), pod.me());
        let key = [(id.clone(), currents_core::b64u(&pod.store.content_key(&id).unwrap().unwrap()))];
        let refused = || HashMap::from([(id.clone(), env.clone())]);
        let ended = currents_core::Revocation::sign(&pod.seed, pod.bound_network(&pod.members.read().unwrap()).as_deref(), "dana", &dana.public(), &currents_core::now_ts());
        for n in [&mac, &ops] { assert!(n.take_revocation(&ended).unwrap()); }
        ops.ingest(env.clone()).unwrap(); // sealed, so nothing is judged yet
        assert!(mac.ingest(env.clone()).is_err());
        let ids = [id.clone()];
        assert_eq!((mac.changes_lacking(&ids).unwrap(), ops.changes_lacking(&ids).unwrap()), ((ids.to_vec(), vec![]), (vec![], ids.to_vec())), "refused there, shut here");
        for (n, given) in [(&mac, refused()), (&ops, HashMap::new())] {
            let look = |asked: i64, keys: &[(String, String)]| n.open_changes(&peer, asked, keys, given.clone()).contains(&id);
            assert!(!look(10, &key) && !look(10, &key), "a certificate can still be on its way");
            assert!(look(11, &key));
            assert!(!look(12, &[]), "without its key nobody knows what it says");
            assert!(!n.current_state("dana/plum").unwrap().is_some_and(|s| s.created), "it still counts for nothing");
            n.heard_changes(&peer, 1, 12, 12).unwrap();
            assert!(!look(13, &key), "a new question begins anew");
        }
        for e in [crate::node::Deferred(5).into(), anyhow::Error::from(rusqlite::Error::InvalidQuery).context("x"), std::io::Error::other("x").into(),
                  anyhow::anyhow!("x").context(crate::node::OneCopy::Unproven)] { assert!(for_later(&e), "{e:#}"); }
        assert!(!for_later(&anyhow::anyhow!("not a sender")));
    }

    /// For the others h.bob is out. The hold is in the store, and nobody else is kept from an answer by it.
    #[test]
    fn a_removal_by_the_maker_that_does_not_count_here_holds_its_current_until_it_is_said_once_more() {
        let (mac, pod, _ops, _bob) = sealed_net();
        let dana = pod.held().into_iter().find(|(n, _)| n == "dana").unwrap().1;
        let who = pod.verify(&crate::node::tests::token(&dana, "dana", &pod)).unwrap();
        let mut sent = Vec::new();
        for (current, event) in [("dana/plum", None), ("dana/pear", None), ("dana/plum", Some(Event::Remove { members: vec!["h.bob".into()] }))] {
            let event = event.unwrap_or(Event::Create { private: true, history: Default::default(), topic: String::new(), members: vec!["h.bob".into(), "ops.fig".into()] });
            let row = pod.current_send(&who, current, json!({ "text": "x" }), Some(&event)).unwrap().row;
            sent.push(serde_json::from_str::<Envelope>(&pod.store.env_state(&row.env_id).unwrap().unwrap().0).unwrap());
        }
        let out = sent.pop().unwrap();
        for env in sent { mac.ingest(env).unwrap(); }
        mac.sign("test:1").unwrap();
        let n = mac.store.put_back_last().unwrap().unwrap().0;
        for c in ["dana/plum", "dana/pear"] { mac.store.settle(c, n).unwrap(); }
        assert!(mac.put_back_hold("dana/plum").unwrap().is_none() && !mac.any_held().unwrap());
        let ended = currents_core::Revocation::sign(&pod.seed, pod.bound_network(&pod.members.read().unwrap()).as_deref(), "dana", &dana.public(), &currents_core::now_ts());
        assert!(mac.take_revocation(&ended).unwrap());
        let _ = mac.ingest(out.clone());
        let (absent, shut) = mac.changes_lacking(std::slice::from_ref(&out.id)).unwrap();
        assert_eq!(absent.len() + shut.len(), 1, "it doesn't count");
        let key = [(out.id.clone(), currents_core::b64u(&pod.store.content_key(&out.id).unwrap().unwrap()))];
        for asked in [10, 11] {
            let given = if absent.is_empty() { HashMap::new() } else { HashMap::from([(out.id.clone(), out.clone())]) };
            assert_eq!(mac.open_changes(&pod.me(), asked, &key, given).contains(&out.id), asked == 11);
        }
        assert_eq!(mac.put_back_hold("dana/plum").unwrap().map(|h| h.refused), Some(vec!["h.bob".to_string()]));
        assert_eq!(mac.put_back_hold("dana/pear").unwrap(), None);
        assert!(!mac.any_held().unwrap(), "the maker's computer knows of it, so others get their answers from this one");
        let post = |event: Option<&Event>| mac.may_seal_in("dana/plum", event, None, &[mac.me()], None, None);
        let said = post(None).unwrap_err().message;
        assert!(said.contains("Ask dana to take them out once more: currents current remove dana/plum @h.bob") && said.contains("--to-these "), "{said}");
        let word = said.split("--to-these ").nth(1).unwrap()[..8].to_string();
        assert!(mac.may_seal_in("dana/plum", None, None, &[mac.me()], Some(&word), None).unwrap().is_some());
        assert!(!said.contains("somebody else may have been taken out"), "{said}");
        // Out of touch as well: then more than that one can be out.
        mac.store.away_sign("dana/plum", 0, now_millis()).unwrap();
        let e = post(None).unwrap_err();
        let held = e.held.unwrap();
        assert!(e.message.contains("so somebody else may have been taken out, too") && e.message.contains("Ask dana to take them out once more"), "{}", e.message);
        assert!(held["waits_for"] == json!(["dana", "ops.fig"]) && held["out"] == json!(["h.bob"]) && held["since"].is_string(), "{held}");
        mac.store.conn().execute("DELETE FROM put_back WHERE current IS NOT NULL", []).unwrap();
        let again = Event::Remove { members: vec!["h.bob".into()] };
        assert!(post(Some(&again)).is_err(), "nobody but its maker takes out here");
        // The same where dana is at home on this computer, too.
        mac.opts.identities.write().unwrap().push(("dana".into(), dana));
        assert!(mac.any_held().unwrap(), "the others may know of it from here alone");
        let said = post(None).unwrap_err().message;
        assert!(said.contains("Take them out once more, as dana: currents current remove dana/plum @h.bob"), "{said}");
        assert!(post(Some(&again)).unwrap().is_none(), "it ends the hold, so it needs no word");
        assert!(post(Some(&Event::Remove { members: vec!["h.carol".into()] })).is_err());
        // It counts here after all.
        mac.store.conn().execute("UPDATE put_back_refused SET ts = '2020-01-01T00:00:00.000Z'", []).unwrap();
        assert_eq!(mac.put_back_hold("dana/plum").unwrap(), None, "dana named h.bob in it after that");
    }

    /// Ops has ops.wren, who has a key, and ops.fig, who has none.
    fn without_a_key() -> (Node, Node, Node, crate::node::Caller) {
        let (mac, pod, ops, bob) = sealed_net();
        crate::node::tests::hold(&ops, "ops.wren", &Seed::generate());
        ops.certify_identities();
        for c in ops.store.certs_at(None, i64::MAX).unwrap() { let _ = mac.take_cert(&c); }
        (mac, pod, ops, bob)
    }

    fn make(mac: &Node, bob: &crate::node::Caller, current: &str, members: &[&str]) {
        let e = Event::Create { private: true, history: Default::default(), topic: String::new(), members: members.iter().map(|m| m.to_string()).collect() };
        mac.current_send(bob, current, json!({ "text": "made" }), Some(&e)).unwrap();
    }

    fn heard(mac: &Node, from: &Node) {
        mac.heard_changes(&from.me(), mac.store.put_back_last().unwrap().unwrap().0, now_millis(), now_millis()).unwrap();
    }

    /// What `name` on `node` does in `current` comes to `to`.
    fn comes(to: &Node, node: &Node, name: &str, current: &str, event: Event) {
        let row = node.current_send(&node.caller_for_tests(name), current, json!({ "text": "x" }), Some(&event)).unwrap().row;
        to.ingest(serde_json::from_str(&node.store.env_state(&row.env_id).unwrap().unwrap().0).unwrap()).unwrap();
    }

    /// bob's computer has a current by dana and one by ops.wren, all three in both, and was out of touch in both for 15 days.
    fn away_in_two() -> (Node, Node, Node) {
        let (mac, pod, ops, _) = without_a_key();
        for c in ops.store.certs_at(None, i64::MAX).unwrap() { let _ = pod.take_cert(&c); }
        let made = |members: &[&str]| Event::Create { private: true, history: Default::default(), topic: String::new(), members: members.iter().map(|m| m.to_string()).collect() };
        comes(&mac, &pod, "dana", "dana/plum", made(&["h.bob", "ops.wren"]));
        comes(&mac, &ops, "ops.wren", "ops.wren/plum", made(&["h.bob", "dana"]));
        for c in ["dana/plum", "ops.wren/plum"] { mac.store.away_sign(c, now_millis() - 15 * 86_400_000, now_millis()).unwrap(); }
        (mac, pod, ops)
    }

    fn heard_but(mac: &Node, from: &Node, unsure: Option<&[&str]>) {
        let unsure: Option<HashSet<String>> = unsure.map(|u| u.iter().map(|c| c.to_string()).collect());
        mac.heard_changes_but(&from.me(), mac.store.last_sign().unwrap().unwrap(), now_millis(), now_millis(), unsure.as_ref()).unwrap();
    }

    /// ops' computer was reached directly once, dana's never: letters of dana's come through a third one that is no member's.
    #[test]
    fn one_member_never_reached_itself_is_judged_by_whoever_is() {
        let (mac, _pod, ops) = away_in_two();
        let day = 86_400_000;
        let third = Seed::from_bytes([7; 32]).public();
        for (days, held) in [(0, false), (15, true)] {
            for t in ["put_back", "last_exchange"] { mac.store.conn().execute(&format!("DELETE FROM {t}"), []).unwrap(); }
            for (node, days) in [(ops.me(), 20), (third, days)] {
                mac.store.conn().execute("INSERT INTO last_exchange (node, at) VALUES (?, ?)", params![fmt_key(&node), now_millis() - days * day]).unwrap();
            }
            assert_eq!(mac.put_back_hold("dana/plum").unwrap().is_some(), held, "the third one was reached {days} days ago");
        }
    }

    /// Whether a member who was out of touch, too, comes before the maker by name or after.
    #[test]
    fn the_makers_answer_frees_whoever_else_was_away() {
        let (mac, pod, ops) = away_in_two();
        let held = |c: &str| mac.put_back_hold(c).unwrap().map(|h| h.missing.join(" "));
        heard_but(&mac, &pod, Some(&["dana/plum", "ops.wren/plum"]));
        assert_eq!((held("dana/plum"), held("ops.wren/plum")), (None, Some("dana ops.wren".to_string())));
        heard_but(&mac, &ops, Some(&["dana/plum", "ops.wren/plum"]));
        assert_eq!((held("dana/plum"), held("ops.wren/plum")), (None, None), "the maker of each has answered");
    }

    #[test]
    fn a_version_that_does_not_say_whether_it_was_away_vouches_only_for_what_it_made() {
        let (mac, _pod, ops) = away_in_two();
        let held = |c: &str| mac.put_back_hold(c).unwrap().map(|h| h.missing.join(" "));
        heard_but(&mac, &ops, None);
        assert_eq!((held("dana/plum"), held("ops.wren/plum")), (Some("dana ops.wren".to_string()), None));
        assert!(mac.asks_for_changes(&ops.me()).unwrap().is_some(), "it may have a later version by now");
        heard_but(&mac, &ops, Some(&[]));
        assert_eq!(held("dana/plum"), Some("dana".to_string()));
        assert!(mac.asks_for_changes(&ops.me()).unwrap().is_none());
        // After a folder was put back it counts, as before.
        mac.sign("test:1").unwrap();
        heard_but(&mac, &ops, None);
        assert_eq!(held("dana/plum"), Some("dana".to_string()));
    }

    /// One that was unsure isn't asked again for a current that nothing holds.
    #[test]
    fn who_was_unsure_is_asked_again_only_for_what_is_held() {
        let (mac, pod, ops) = away_in_two();
        heard_but(&mac, &pod, Some(&["ops.wren/plum"]));
        assert!(mac.asks_for_changes(&pod.me()).unwrap().is_some());
        heard_but(&mac, &ops, Some(&[]));
        assert!(mac.asks_for_changes(&pod.me()).unwrap().is_none());
        mac.store.away_sign("dana/gone", 0, now_millis()).unwrap();
        heard_but(&mac, &pod, Some(&["dana/gone"]));
        assert!(mac.asks_for_changes(&pod.me()).unwrap().is_none(), "nothing is sent there");
    }

    /// The computer of whoever was taken out gives the removal: then only the maker is left, and posts go there. But nobody has vouched for that.
    #[test]
    fn who_is_left_with_the_maker_alone_goes_on_asking() {
        let (mac, pod, ops) = away_in_two();
        let wren = || vec!["ops.wren".to_string()];
        assert!(mac.put_back_hold("dana/plum").unwrap().is_some());
        comes(&mac, &pod, "dana", "dana/plum", Event::Remove { members: wren() });
        heard_but(&mac, &ops, Some(&[]));
        assert_eq!(mac.put_back_hold("dana/plum").unwrap(), None);
        assert!(mac.known_only_here("dana/plum").unwrap() && mac.asks_for_changes(&pod.me()).unwrap().is_some());
        let told: Vec<String> = mac.store.read().prepare("SELECT text FROM messages WHERE thread = 'put-back'").unwrap()
            .query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
        assert!(told.len() == 1 && told[0].contains("as far as known here, these are in dana/plum") && told[0].contains("No longer in it: ops.wren"), "{told:?}");
        // It says so to others that ask, and frees none of them.
        mac.synced.lock().unwrap().insert(pod.me(), now_millis());
        assert!(mac.changes_for(&pod.me(), 0).unwrap().unwrap().3.contains(&"dana/plum".to_string()));
        // Who was let in meanwhile can be out again: that isn't known here either.
        comes(&mac, &pod, "dana", "dana/plum", Event::Add { members: wren() });
        assert!(mac.put_back_hold("dana/plum").unwrap().is_some());
        heard_but(&mac, &pod, Some(&[]));
        assert_eq!(mac.put_back_hold("dana/plum").unwrap(), None);
        assert!(!mac.known_only_here("dana/plum").unwrap() && !mac.changes_for(&pod.me(), 0).unwrap().unwrap().3.contains(&"dana/plum".to_string()));
    }

    /// Nobody can answer for a member who has no key any more, and nothing is sealed to them. The others' answers do, if it isn't one member's alone.
    #[test]
    fn a_member_without_a_key_is_not_waited_for_once_two_others_have_answered() {
        let (mac, pod, ops, bob) = without_a_key();
        make(&mac, &bob, "h.bob/plum", &["dana", "ops.fig"]);
        make(&mac, &bob, "h.bob/pear", &["dana", "ops.wren", "ops.fig"]);
        mac.sign("test:1").unwrap();
        let held = |c: &str| mac.put_back_hold(c).unwrap().map(|h| (h.missing.join(" "), h.keyless.join(" ")));
        let is = |a: &str, b: &str| Some((a.to_string(), b.to_string()));
        assert_eq!((held("h.bob/plum"), held("h.bob/pear")), (is("dana", "ops.fig"), is("dana ops.wren", "ops.fig")));
        heard(&mac, &pod);
        assert_eq!((held("h.bob/plum"), held("h.bob/pear")), (is("", "ops.fig"), is("ops.wren", "ops.fig")), "dana's word alone can be about dana");
        let said = mac.current_send(&bob, "h.bob/plum", json!({ "text": "one" }), None).err().unwrap().message;
        assert!(said.contains("There is no key any more for ops.fig") && said.contains("--to-these "), "{said}");
        heard(&mac, &ops);
        assert_eq!((held("h.bob/plum"), held("h.bob/pear")), (is("", "ops.fig"), None));
        mac.current_send(&bob, "h.bob/pear", json!({ "text": "two" }), None).unwrap();
        // It still may lack what ops.fig alone knew.
        mac.store.conn().execute("DELETE FROM put_back_settled", []).unwrap();
        mac.store.settle("h.bob/plum", mac.store.put_back_last().unwrap().unwrap().0).unwrap();
        assert_eq!(held("h.bob/pear"), None);
        assert!(mac.any_held().unwrap(), "others are not told that these are all changes");
    }

    #[test]
    fn a_member_with_a_new_key_is_waited_for_again() {
        let (mac, _pod, ops, bob) = without_a_key();
        let is = |a: &str, b: &str| Some((a.to_string(), b.to_string()));
        make(&mac, &bob, "h.bob/plum", &["ops.fig"]);
        mac.sign("test:1").unwrap();
        let held = |c: &str| mac.put_back_hold(c).unwrap().map(|h| (h.missing.join(" "), h.keyless.join(" ")));
        assert_eq!(held("h.bob/plum"), None, "there is nobody else to whom anything is sealed");
        mac.current_send(&bob, "h.bob/plum", json!({ "text": "one" }), None).unwrap();
        crate::node::tests::hold(&ops, "ops.fig", &Seed::generate());
        ops.certify_identities();
        for c in ops.store.certs_at(None, i64::MAX).unwrap() { let _ = mac.take_cert(&c); }
        assert_eq!(held("h.bob/plum"), is("ops.fig", ""));
        assert!(mac.current_send(&bob, "h.bob/plum", json!({ "text": "two" }), None).is_err() && mac.may_give("h.bob/plum").is_err());
        heard(&mac, &ops);
        assert_eq!(held("h.bob/plum"), None);
        assert!(!mac.any_held().unwrap(), "now all is known");
    }

    #[test]
    fn what_follows_a_word_goes_to_nobody_else() {
        let (mac, _pod, ops, bob) = sealed_net();
        let create = Event::Create { private: true, history: Default::default(), topic: String::new(), members: vec!["dana".into()] };
        mac.current_send(&bob, "h.bob/plum", json!({ "text": "made" }), Some(&create)).unwrap();
        mac.sign("test:1").unwrap();
        let (names, keys) = (["h.bob".to_string(), "dana".to_string()], [mac.me()]);
        let word = Node::word_for("h.bob/plum", &names, &keys);
        let pass = mac.may_seal_in("h.bob/plum", None, Some(&names), &keys, Some(&word), None).unwrap().expect("the word was needed");
        let after = |names: &[String], keys: &[PublicKey]| mac.may_seal_in("h.bob/plum", None, Some(names), keys, None, Some(&pass)).is_ok();
        assert!(after(&names[..1], &keys));
        assert!(!after(&names, &[mac.me(), ops.me()]), "one more key");
        assert!(!after(&["h.bob".into(), "finn".into()], &keys), "somebody else");
        assert_ne!(word, Node::word_for("h.bob/plum", &names[..1], &keys));
        assert_ne!(word, Node::word_for("h.bob/plum", &names, &[ops.me()]));
    }
}
