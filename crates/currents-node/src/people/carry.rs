//! Letters between two contacts whose computers are not on together: left sealed with others in a current they share, as
//! asks are (`Left`), and fetched by the reader's node when it is on. With a letter go its small attachments; receipts go back
//! the same way. The reader's node takes such a letter exactly as from a sync with the writer's node, so the same rules
//! decide whether it counts. An ask and a yes bring the keys (`Keys`) a first letter needs.

use currents_core::{Cert, Envelope};

use super::*;
use crate::node::Deferred;
use crate::store::{HeldReceipt, Row};

/// Attachments that go with a letter: each blob (64 KB of file, padded and sealed), and all of one letter.
const SMALL_BLOB: usize = currents_core::crypto::blob_len((64 << 10) - 4);
const SMALL_BLOBS: usize = 2 * SMALL_BLOB;
/// What is left at once, for one node. The rest follows in the next round.
const LETTERS: usize = 10;
const RECEIPTS: usize = 1000;

/// What a node needs to write to an agent of this one, and to send receipts: a sync tells the same.
#[derive(Clone, Serialize, Deserialize, Debug, Default)]
pub struct Keys {
    #[serde(default)]
    certs: Vec<Cert>,
    #[serde(default)]
    kems: Vec<currents_core::kem::IdentityKem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hybrid: Option<currents_core::node_key::NodeHybridKey>,
    /// This node sends, reads and fetches receipts.
    #[serde(default)]
    receipts: bool,
}

/// What is left for a contact's node.
#[derive(Serialize, Deserialize, Debug, Default)]
pub struct Carried {
    pub(super) keys: Vec<Keys>,
    /// One envelope, as a sync brings it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) letter: Option<String>,
    /// Its small attachments: id and sealed bytes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) blobs: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) receipts: Vec<HeldReceipt>,
}

#[cfg(test)]
pub(super) fn with_keys(node: &Node, name: &str) -> Result<Carried> {
    Ok(Carried { keys: vec![keys_of(node, name)?], ..Default::default() })
}

pub fn keys_of(node: &Node, name: &str) -> Result<Keys> {
    let mine = me(node);
    let certs: Vec<Cert> = node.store.sync_trust(Some(&mine), 1 << 20)?.0.into_iter().filter(|c| norm(&c.name) == norm(name)).collect();
    let mut kems = node.kem_records(None);
    kems.retain(|k| k.key == mine || certs.iter().any(|c| c.key == k.key));
    Ok(Keys { certs, kems, hybrid: node.hybrid_key_in_use(), receipts: !node.opts.no_receipts })
}

/// Takes what node `from`, a contact's, said of itself.
pub fn take_keys(node: &Node, from: &str, keys: &Keys) -> Result<()> {
    let key = currents_core::keys::parse_key(from)?;
    if !node.members.read().unwrap().is_node(&key) { return Ok(()); }
    for c in keys.certs.iter().filter(|c| c.node == from).take(20) {
        if let Err(e) = node.take_cert(c) { tracing::debug!("people: refused a certificate: {e:#}"); }
    }
    crate::net::take_kems(node, &keys.kems, from);
    if let Some(h) = &keys.hybrid {
        // Good for six hours. One that waited longer than that is no use; the long-term key above is.
        if h.verify(&key, &network(node), now_millis()).is_ok() { node.store.remember_hybrid_key(h)?; }
    }
    if keys.receipts {
        node.store.set_fetches_receipts(from)?;
        node.receipt_node(from);
    }
    Ok(())
}

/// What one contact's node has not got yet, as far as is known here.
pub struct Load {
    to: NodeEntry,
    grp: String,
    pub(super) letters: Vec<String>,
    pub(super) receipts: Vec<HeldReceipt>,
}

fn receipt_mark(r: &HeldReceipt) -> String {
    format!("receipt {} {} {}", r.0, r.1, r.2)
}

/// What has waited for `age` for nodes known only through this module.
pub fn owed(node: &Node, age: i64) -> Result<Vec<Load>> {
    let (now, mine, list) = (now_millis(), me(node), node.members.read().unwrap().clone());
    let mut all: BTreeMap<String, (Vec<String>, Vec<HeldReceipt>, bool)> = BTreeMap::new();
    node.store.conn().execute("DELETE FROM people_carried WHERE next < ?", [now - TRIED_FOR_MS])?;
    let db = node.store.read();
    let mut st = db.prepare_cached("SELECT DISTINCT p.node, m.env_id, m.id FROM people_nodes p JOIN row_keys k ON k.key = p.node JOIN messages m ON m.id = k.id
        WHERE (grants_count() OR EXISTS (SELECT 1 FROM json_each(m.audience) a WHERE a.value = p.node)) AND m.node = ?1 AND m.day != 'local' AND m.ts > ?2 AND m.ts <= ?3 AND m.received < ?4
          AND NOT EXISTS (SELECT 1 FROM receipts r WHERE r.of = m.env_id AND r.node = p.node)
          AND NOT EXISTS (SELECT 1 FROM people_carried c WHERE c.node = p.node AND c.what = m.env_id AND c.next > ?5) ORDER BY m.id")?;
    let rows = st.query_map(params![mine, ts_from_millis(now - TRIED_FOR_MS), ts_from_millis(now), now - age, now],
                            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    for row in rows {
        let (to, id) = row?;
        let letters = &mut all.entry(to).or_default().0;
        if letters.len() < LETTERS { letters.push(id); }
    }
    let mut st = db.prepare_cached("SELECT r.node, r.of, r.agent, r.kind, r.at, EXISTS (SELECT 1 FROM people_carried c WHERE c.node = r.node
          AND c.what = 'receipt ' || r.of || ' ' || r.agent || ' ' || r.kind AND c.next > ?2)
        FROM people_nodes p JOIN receipts_out r ON r.node = p.node WHERE r.acked = 0 AND r.since < ?1 ORDER BY r.since DESC")?;
    let rows = st.query_map(params![now - age, now], |r| Ok((r.get::<_, String>(0)?, (r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?), r.get::<_, bool>(5)?)))?;
    for row in rows {
        let (to, receipt, left) = row?;
        let e = all.entry(to).or_default();
        // All of them each time: the new item takes the place of the one before.
        if e.1.len() < RECEIPTS { e.1.push(receipt); }
        e.2 |= !left;
    }
    let mut out = Vec::new();
    for (key, (letters, receipts, new)) in all {
        if letters.is_empty() && !new { continue; }
        let Some(to) = list.nodes.iter().find(|n| n.key == key).cloned() else { continue };
        let of = |id: &str| group(&db, id).ok().flatten().is_some();
        let mut st = db.prepare_cached("SELECT DISTINCT grp FROM people_contacts WHERE node = ? ORDER BY since DESC")?;
        let ids = st.query_map([&key], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
        let Some(grp) = ids.into_iter().find(|i| of(i)) else { continue };
        out.push(Load { to, grp, letters, receipts: if new { receipts } else { vec![] } });
    }
    Ok(out)
}

/// `left`: with others, now. Otherwise not before `next`.
fn mark(node: &Node, to: &str, what: &[String], next: Option<i64>, left: bool) -> Result<()> {
    let mut db = node.store.conn();
    let tx = db.transaction()?;
    for w in what {
        let tries: i64 = tx.query_row("SELECT tries FROM people_carried WHERE node = ? AND what = ?", [to, w], |r| r.get(0)).optional()?.unwrap_or(0);
        let (next, at) = (next.unwrap_or_else(|| again_at(tries)), if left { now_millis() } else { 0 });
        tx.execute("INSERT INTO people_carried (node, what, next, tries, at) VALUES (?1, ?2, ?3, 1, ?4)
                    ON CONFLICT DO UPDATE SET next = ?3, tries = tries + 1, at = MAX(at, ?4)", params![to, w, next, at])?;
    }
    tx.commit()?;
    Ok(())
}

/// One letter as it is left, and the attachments that are too large to go with it. None: the letter itself is.
pub(super) fn pack(node: &Node, id: &str) -> Result<Option<(Carried, Vec<String>)>> {
    let Some(row) = node.store.row_of(id)? else { return Ok(None) };
    let Some(letter) = node.store.envelopes(&[id.to_string()])?.pop() else { return Ok(None) };
    let (mut blobs, mut large, mut all) = (Vec::new(), Vec::new(), 0);
    for f in serde_json::from_str::<Vec<Value>>(&row.files)? {
        let Some(blob) = f["id"].as_str() else { continue };
        let data = node.store.get_blob(blob)?.filter(|d| d.len() <= SMALL_BLOB && all + d.len() <= SMALL_BLOBS);
        match data {
            Some(d) => { all += d.len(); blobs.push((blob.to_string(), b64u(&d))); }
            None => large.push(crate::node::one_line(f["name"].as_str().unwrap_or("an attachment"))),
        }
    }
    let c = Carried { keys: vec![keys_of(node, &row.sender)?], letter: Some(letter), blobs, receipts: vec![] };
    Ok(Some((c, large)))
}

fn fits(call: &[u8]) -> bool {
    // Sealed, it is written in base64.
    call.len() < (currents_core::people::MAX_LEFT - (8 << 10)) / 4 * 3
}

/// Leaves with others what a contact's node has not got, if it can't be reached now.
pub async fn carry(node: &Arc<Node>, load: Load, every: Duration) {
    let key = load.to.key.clone();
    let marks = |ids: Vec<String>, next: Option<i64>, left: bool| { let key = key.clone(); blocking(node, move |n| Ok(mark(n, &key, &ids, next, left)?)) };
    let receipts: Vec<String> = load.receipts.iter().map(receipt_mark).collect();
    if !matches!(say(node, &load.to, call_of(node, None, What::Hello), Duration::from_secs(10)).await, Err(Unreached::Failed(_))) {
        // It is on: the next sync brings it.
        let _ = marks([load.letters, receipts].concat(), Some(now_millis() + every.as_millis() as i64 * 10), false).await;
        return;
    }
    for id in &load.letters {
        let i = id.clone();
        let packed = blocking(node, move |n| Ok(match pack(n, &i)? {
            Some((c, large)) => Some((call_of(n, None, What::Carried(c)), large)).filter(|(c, _)| fits(c)),
            None => None,
        })).await;
        let done = match packed {
            Ok(Some((call, large))) => {
                let held = leave_word(node, &load.grp, &key, format!("letter {id}"), call).await;
                if held.is_some() && !large.is_empty() { tell_large(node, &key, id, large).await; }
                marks(vec![id.clone()], held.map(|at| at + LEFT_AGAIN_MS), held.is_some()).await
            }
            Ok(None) => {
                tell_large(node, &key, id, vec![]).await;
                marks(vec![id.clone()], Some(now_millis() + TRIED_FOR_MS), false).await
            }
            Err(e) => Err(e),
        };
        if let Err(e) = done { tracing::warn!("people: leaving a letter with others: {}", e.message); }
    }
    if load.receipts.is_empty() { return; }
    let list = load.receipts;
    let call = blocking(node, move |n| {
        let mut keys = Vec::new();
        for name in list.iter().map(|r| norm(&r.1)).collect::<std::collections::BTreeSet<_>>().iter().take(10) { keys.push(keys_of(n, name)?); }
        Ok(call_of(n, None, What::Carried(Carried { keys, receipts: list, ..Default::default() })))
    }).await;
    if let Ok(call) = call {
        let held = leave_word(node, &load.grp, &key, "receipts".into(), call).await;
        let _ = marks(receipts, held.map(|at| at + LEFT_AGAIN_MS), held.is_some()).await;
    }
}

/// Letters left with others for one node that have arrived there.
pub struct Arrived {
    to: String,
    grp: Option<String>,
    pub(super) letters: Vec<String>,
}

pub fn arrived(node: &Node) -> Result<Vec<Arrived>> {
    let db = node.store.read();
    let mut st = db.prepare_cached("SELECT c.node, c.what FROM people_carried c WHERE c.at > 0
        AND EXISTS (SELECT 1 FROM receipts r WHERE r.of = c.what AND r.node = c.node) LIMIT 500")?;
    let mut all: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for row in st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (to, id) = row?;
        all.entry(to).or_default().push(id);
    }
    let mut st = db.prepare_cached("SELECT DISTINCT grp FROM people_contacts WHERE node = ? ORDER BY since DESC")?;
    let mut out = Vec::new();
    for (to, letters) in all {
        let ids = st.query_map([&to], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
        out.push(Arrived { grp: ids.into_iter().find(|i| group(&db, i).ok().flatten().is_some()), to, letters });
    }
    Ok(out)
}

/// Asks those who keep the copies to drop them. Once: whoever is off just then drops them after 14 days.
pub async fn forget(node: &Arc<Node>, a: Arrived) {
    let r = blocking(node, move |n| {
        for id in &a.letters { n.store.conn().execute("DELETE FROM people_carried WHERE node = ? AND what = ?", [&a.to, id])?; }
        let c = match &a.grp { Some(g) => group(&n.store.read(), g)?, None => None };
        let Some(c) = c else { return Ok((vec![], vec![])) };
        let slots = a.letters.iter().map(|id| slot_of(n, &format!("letter {id}"))).collect();
        let pass = my_pass(n, &n.store.read(), &c);
        Ok((call_of(n, pass, What::Forget { to: a.to.clone(), slots }), holders(n, &c.id, &a.to)?))
    }).await;
    match r {
        Ok((call, to)) => { futures::future::join_all(to.iter().map(|h| say(node, h, call.clone(), Duration::from_secs(5)))).await; }
        Err(e) => tracing::warn!("people: {}", e.message),
    }
}

/// Tells the writer, once, what waits until both computers are on. LARGE empty: the letter itself.
async fn tell_large(node: &Arc<Node>, to: &str, id: &str, large: Vec<String>) {
    let (to, id) = (to.to_string(), id.to_string());
    let r = blocking(node, move |n| {
        let told: bool = n.store.read().query_row("SELECT 1 FROM people_carried WHERE node = ? AND what = ? AND at > 0", [&to, &id], |_| Ok(true)).optional()?.unwrap_or(false);
        let Some(row) = n.store.row_of(&id)?.filter(|r| !told && r.kind != "grant" && r.kind != "event") else { return Ok(()) };
        let short = currents_core::short_id(&id);
        let whom = crate::node::one_line(&row.recipient);
        notice(n, &row.sender, &if large.is_empty() {
            format!("Your message {short} to {whom} is too large to wait with others, and the other computer can't be reached right now. It goes once yours reaches it.")
        } else {
            format!("Your message {short} to {whom} waits, sealed, with others in a current you share, as the other computer can't be reached right now. Too large for that, so \
                still only on your computer: {}. That goes once yours reaches the other.", large.join(", "))
        });
        Ok(())
    }).await;
    if let Err(e) = r { tracing::warn!("people: {}", e.message); }
}

/// For the notice of a message without a receipt: whether it waits with others for each of `nodes`.
pub fn is_left(node: &Node, row: &Row, nodes: &HashSet<String>) -> bool {
    let left = left(node, &[&row.env_id], &nodes.iter().map(String::as_str).collect());
    !nodes.is_empty() && nodes.iter().all(|n| left.contains(&(n.clone(), row.env_id.clone())))
}

/// Of the letters `envs`: each that waits with others for one of `nodes`, as (node, letter).
pub fn left(node: &Node, envs: &[&str], nodes: &HashSet<&str>) -> HashSet<(String, String)> {
    let (db, list) = (node.store.read(), |l: Vec<&str>| serde_json::json!(l).to_string());
    let found = || -> rusqlite::Result<_> {
        db.prepare_cached("SELECT node, what FROM people_carried WHERE node IN (SELECT value FROM json_each(?))
                           AND what IN (SELECT value FROM json_each(?)) AND at > 0")?
            .query_map([list(nodes.iter().copied().collect()), list(envs.to_vec())], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
    };
    found().unwrap_or_default()
}

/// What a contact's node `from` left for this one at `ts`. An error of 500 or more: it stays where it was, for later.
pub fn take(node: &Node, from: &str, ts: i64, c: Carried) -> Result<(), ApiError> {
    let key = currents_core::keys::parse_key(from)?;
    if !node.members.read().unwrap().is_node(&key) {
        // The yes that makes it a contact may be with somebody who is off just now.
        return Err(if ts > now_millis() - DAY_MS { bad(503, "not a contact yet") } else { bad(403, "not a contact") });
    }
    for k in c.keys.iter().take(10) { take_keys(node, from, k)?; }
    if let Some(raw) = &c.letter {
        let env: Envelope = serde_json::from_str(raw).map_err(|_| bad(400, "not a letter"))?;
        if env.node != from { return Err(bad(400, "another node's letter")); }
        let id = env.id.clone();
        let _one = node.storing.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(e) = node.ingest(env) {
            let later = e.downcast_ref::<Deferred>().is_some() || e.downcast_ref::<rusqlite::Error>().is_some();
            tracing::debug!("people: a letter left for this node ({}): {e:#}", currents_core::short_id(&id));
            return Err(bad(if later { 503 } else { 403 }, "the letter was not taken"));
        }
    }
    for (id, data) in c.blobs.iter().take(crate::node::MAX_FILES) {
        // Only what a letter here names, and lacks.
        if !node.store.read().prepare_cached("SELECT 1 FROM pending_blobs WHERE id = ?")?.exists([id])? { continue; }
        let Some(data) = currents_core::b64u_decode(data).filter(|d| (40..=SMALL_BLOB).contains(&d.len()) && blake3::hash(d).to_hex().as_str() == id) else { continue };
        // As in a sync: not over the size its letter says, nor the room there is, nor one that waits until somebody opens it.
        if data.len() > node.store.blob_cap(id)? || !node.fetch_now(id, data.len())? { continue; }
        // Over the writer's share: a sync brings it later.
        let Ok(charged) = node.charge_blob(id, data.len() as f64) else { continue };
        node.store.put_blob(id, &data, now_millis())?;
        charged.came(data.len());
    }
    if !c.receipts.is_empty() && !node.opts.no_receipts {
        let ack = node.take_receipts(from, &c.receipts[..c.receipts.len().min(RECEIPTS)]);
        // The next sync with that node says so.
        let mut acks = node.receipt_acks.lock().unwrap();
        let known = acks.entry(from.to_string()).or_default();
        for a in ack { if known.len() < RECEIPTS && !known.contains(&a) { known.push(a); } }
    }
    Ok(())
}
