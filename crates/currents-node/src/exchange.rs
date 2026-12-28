//! Hand-carried mail between two already trusted nodes. The file names one pair of agents.
//! It never grants membership, changes routing, or marks mail delivered. Its signature binds
//! the exact bytes to this network and destination. Letters retain their usual encryption.
use std::collections::HashSet;

use anyhow::{ensure, Context, Result};
use currents_core::{addr, b64u, b64u_decode, cert, current::{between_the_two, Meta}, keys::{fmt_key, parse_key, verify, PublicKey},
                    now_millis, signed, Cert, Envelope, Mode, Revocation};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::node::{names_with_keys, ApiError, Node};
use crate::store::Extra;

const DOMAIN: &str = "currents/file/v1";
const LIMIT: usize = 1 << 20;
const LETTERS: usize = 32;
/// Certificates, and revocations, of one name.
const KEYS: usize = 64;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Packet {
    from: String,
    to: String,
    certs: Vec<Cert>,
    revoked: Vec<Revocation>,
    kem: currents_core::kem::IdentityKem,
    rotating: Option<currents_core::node_key::NodeHybridKey>,
    letters: Vec<Envelope>,
}

/// Whether `env` is a private text letter from `remote` to `local` that nobody else here reads. A file brings nothing else: no post in
/// a current but their DM, and nothing that acts on a current or on a letter. Those come with a sync.
fn between_them(node: &Node, env: &Envelope, writer: &str, local: &str, remote: &str) -> Result<()> {
    ensure!(env.node == writer && env.blobs.is_empty(), "another writer, or an attachment");
    env.check_frame(&node.members.read().unwrap(), now_millis())?;
    let o = env.open_by(&node.opening_keys(env.ts_ms()))?.context("this node cannot open it")?;
    let h = &o.header;
    ensure!(h.mode == Mode::Private && addr::same(&h.from, remote) && addr::same(&h.to, local), "for others");
    // What can't be read as a meta is none here either (`Extra::of`).
    let meta = Meta::parse(&o.body.meta).unwrap_or_default();
    let dm = meta.current.as_deref().is_none_or(|c| c == h.thread && between_the_two(c, remote, local));
    ensure!(dm && matches!(Extra::of("", &meta).kind, "mail" | "post"), "no letter between the two");
    let readers = names_with_keys(&node.reader_agents(&node.agents()), &h.audience);
    ensure!(readers.iter().all(|n| addr::same(n, local) || addr::same(n, remote)), "others here read it, too");
    Ok(())
}

/// How many letters of the file are new here, and how many were not taken.
fn incoming(node: &Node, peer: &PublicKey, local: &str, remote: &str, file: &str) -> Result<(usize, usize)> {
    let list = node.members.read().unwrap().clone();
    let (raw, sig) = file.strip_prefix("cm1.").and_then(|s| s.split_once('.')).context("expected a Currents mail file")?;
    let data = b64u_decode(raw).context("damaged mail file")?;
    let sig = b64u_decode(sig).context("damaged mail signature")?;
    ensure!(data.len() <= LIMIT && verify(peer, &signed(DOMAIN, &list.network, &[&node.me(), &data]), &sig),
            "wrong peer, destination or network, or the file was changed");
    let packet: Packet = serde_json::from_slice(&data).context("invalid mail file")?;
    ensure!(addr::same(&packet.from, remote) && addr::same(&packet.to, local), "this file is for another pair of agents");
    let writer = fmt_key(peer);
    ensure!(!packet.certs.is_empty() && packet.certs.len() <= KEYS && packet.revoked.len() <= KEYS &&
            packet.letters.len() <= LETTERS && packet.kem.key == writer, "invalid mail file contents");
    let named = |node: &str, name: &str| node == writer && addr::same(name, remote);
    ensure!(packet.revoked.iter().all(|r| named(&r.node, &r.name)) && packet.certs.iter().all(|c| named(&c.node, &c.name)),
            "keys of others are in this file");
    packet.kem.verify(&list, None)?;
    // As in a sync, each is judged by itself. Revocations first, even on repeat imports.
    let kept = |r: Result<bool>| r.unwrap_or_else(|e| { tracing::warn!("a key in a mail file is not kept: {e:#}"); false });
    let mut new = false;
    for r in packet.revoked.iter().filter(|r| r.check(&list).is_ok()) { new |= kept(node.store.put_revocation(r)); }
    let certs: Vec<&Cert> = packet.certs.iter().filter(|c| list.accepts(c) || node.kel_accepts_cert(&list, c)).collect();
    for c in &certs { new |= kept(node.store.put_cert(c)); }
    if new { node.refresh(); }
    ensure!(!certs.is_empty(), "untrusted certificate");
    if let Some(key) = &packet.rotating {
        // A file can take longer than a rotation to arrive, and an older one can come after a newer.
        if let Err(e) = key.verify(peer, &list.network, now_millis()).and_then(|_| node.store.remember_hybrid_key(key)) {
            tracing::info!("the six-hour key in a mail file is not taken: {e:#}");
        }
    }
    kept(node.take_kem(&packet.kem, &list));
    let (mut take, mut refused) = (vec![], 0);
    for env in packet.letters {
        if node.store.has(&env.id)? { continue; }
        match between_them(node, &env, &writer, local, remote) {
            Ok(()) => take.push(env),
            Err(e) => {
                refused += 1;
                tracing::info!("a letter in a mail file is not taken: {e:#}");
            }
        }
    }
    let all = take.len();
    let added = crate::net::take_in_order(node, take, "a mail file");
    Ok((added, refused + all - added))
}

pub(crate) fn exchange(node: &Node, local: &str, remote: &str, file: &str) -> Result<Value> {
    let list = node.members.read().unwrap().clone();
    let me = fmt_key(&node.me());
    ensure!(cert::valid_name(local) && cert::valid_name(remote) && !addr::same(local, remote), "give two distinct agent names");
    let mut peers = list.nodes.iter().filter(|n| n.key != me && n.covers(remote));
    let other = peers.next().context("no trusted node for that name: accept their reply first")?;
    ensure!(peers.next().is_none(), "more than one node covers that name");
    let peer = parse_key(&other.key)?;
    ensure!(crate::people::may_exchange(node, &peer, local, remote)?, "this name is not shared with that node");
    let mut certs = node.store.certs_of(|n, _, _| addr::same(n, local))?;
    let mut revoked = node.store.revocations_of(|n, _, _| addr::same(n, local))?;
    certs.retain(|c| c.node == me);
    revoked.retain(|r| r.node == me);
    ensure!(!certs.is_empty(), "no local certificate for that name");
    // The keys in use, then the newest others.
    let gone: HashSet<String> = revoked.iter().map(|r| r.key.clone()).collect();
    certs.sort_by(|a, b| (gone.contains(&a.key), &b.issued).cmp(&(gone.contains(&b.key), &a.issued)));
    certs.truncate(KEYS);
    revoked.sort_by(|a, b| b.ts.cmp(&a.ts));
    revoked.truncate(KEYS);
    let (added, refused) = if file.is_empty() { (0, 0) } else { incoming(node, &peer, local, remote, file)? };
    let mut packet = Packet {
        from: local.into(), to: remote.into(), certs, revoked,
        kem: node.seed.kem_record(node.bound_network(&list).as_deref()),
        rotating: node.hybrid_key_in_use(), letters: Vec::new(),
    };
    let mut size = serde_json::to_vec(&packet)?.len();
    let mut more = false;
    for raw in node.store.direct_letters(&node.served_for(&peer), local, remote, &other.key, LETTERS + 1)? {
        size += raw.len() + 1;
        if size > LIMIT || packet.letters.len() == LETTERS { more = true; break; }
        packet.letters.push(serde_json::from_str(&raw)?);
    }
    packet.letters.reverse();
    let data = serde_json::to_vec(&packet)?;
    ensure!(data.len() <= LIMIT, "mail file too large");
    let sig = node.seed.sign(&signed(DOMAIN, &list.network, &[&peer, &data]));
    Ok(json!({"file": format!("cm1.{}.{}", b64u(&data), b64u(&sig)), "added": added, "refused": refused,
              "letters": packet.letters.len(), "more": more}))
}

pub fn step(node: &Node, body: &Value) -> Result<Value, ApiError> {
    let arg = body["exchange"].as_str().unwrap_or("");
    crate::invite::operator(node, body, "exchange", arg)?;
    let (local, remote, file): (String, String, String) = serde_json::from_str(arg)
        .map_err(|_| ApiError::new(400, "expected two names and a mail file or empty string"))?;
    exchange(node, &local, &remote, &file).map_err(|e| ApiError::new(400, format!("exchange: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::tests::{hold, sealed_net};
    use currents_core::envelope::{post_digest_meta, Attest, Body, Draft, PostStatement};
    use currents_core::keys::Seed;
    use currents_core::ts_from_millis;

    /// `mac` holds h.bob and h.heron, `pod` holds dana; both are trusted in full.
    fn net() -> (Node, Node) {
        let (mac, pod, ..) = sealed_net();
        hold(&mac, "h.heron", &Seed::generate());
        mac.certify_identities();
        for c in mac.store.certs_at(None, i64::MAX).unwrap() { pod.take_cert(&c).unwrap(); }
        (mac, pod)
    }

    fn key(node: &Node, name: &str) -> Seed {
        node.held().into_iter().find(|h| h.0 == name).unwrap().1
    }

    /// A private letter by dana's node, for the keys RCPT and its own, as a program of its owner's could make it.
    fn letter(mac: &Node, pod: &Node, to: &str, thread: &str, meta: &str, rcpt: &[PublicKey]) -> Envelope {
        let (list, dana) = (mac.members.read().unwrap().clone(), key(pod, "dana"));
        let mut keys: Vec<(String, PublicKey)> = rcpt.iter().copied().chain([dana.public()]).map(|k| (fmt_key(&k), k)).collect();
        keys.sort();
        keys.dedup();
        let keys: Vec<PublicKey> = keys.into_iter().map(|k| k.1).collect();
        let (ts, salt) = (ts_from_millis(now_millis()), currents_core::random_bytes::<16>());
        let digest = post_digest_meta(&salt, "hello", &[], meta).unwrap();
        let st = PostStatement { from: "dana", sub: "agent:dana", to, thread, mode: Mode::Private, ts: &ts, digest: &digest, blobs: &[],
                                 recipients: &keys }.signing_bytes(&list);
        let attest = Attest { key: fmt_key(&dana.public()), digest, sig: b64u(&dana.sign(&st)), cert: None };
        let body = Body { text: "hello".into(), files: vec![], salt: b64u(&salt), meta: meta.into() };
        Envelope::seal(Draft { thread, parents: vec![], ts, from: "dana", to, mode: Mode::Private, body: &body, blobs: vec![], attest,
                               recipients: &keys }, &pod.seed).unwrap()
    }

    /// The file from dana for h.bob with these letters in it.
    fn file(mac: &Node, pod: &Node, letters: Vec<Envelope>) -> String {
        let made = exchange(pod, "dana", "h.bob", "").unwrap();
        let raw = made["file"].as_str().unwrap().strip_prefix("cm1.").unwrap().split_once('.').unwrap().0;
        let mut packet: Packet = serde_json::from_slice(&b64u_decode(raw).unwrap()).unwrap();
        packet.letters = letters;
        let data = serde_json::to_vec(&packet).unwrap();
        let network = mac.members.read().unwrap().network.clone();
        format!("cm1.{}.{}", b64u(&data), b64u(&pod.seed.sign(&signed(DOMAIN, &network, &[&mac.me(), &data]))))
    }

    /// Only text letters between the two come in by a file: nothing that acts on a current or a letter, and nothing that somebody else
    /// here reads too.
    #[test]
    fn a_file_brings_letters_between_its_two_and_nothing_else() {
        let (mac, pod) = net();
        let (bob, heron) = (key(&mac, "h.bob").public(), key(&mac, "h.heron").public());
        let some = "ab".repeat(32);
        let one = |meta: Value, thread: &str| letter(&mac, &pod, "h.bob", thread, &if meta.is_null() { String::new() } else { meta.to_string() }, &[bob, mac.me()]);
        let receipt = json!({ "of": some, "kind": "read", "at": ts_from_millis(now_millis()) });
        let all = vec![
            ("a letter", true, one(Value::Null, "tea")),
            ("an answer", true, one(json!({ "reply_to": some }), "tea")),
            ("a letter in their DM", true, one(json!({ "room": "dm:dana+h.bob" }), "dm:dana+h.bob")),
            ("one that h.heron reads too", false, letter(&mac, &pod, "h.bob", "tea", "", &[bob, heron, mac.me()])),
            ("one for h.heron", false, letter(&mac, &pod, "h.heron", "tea", "", &[heron, mac.me()])),
            ("a post in a current", false, one(json!({ "room": "h.bob/plan" }), "h.bob/plan")),
            ("a post in the DM of others", false, one(json!({ "room": "dm:h.bob+h.heron" }), "dm:h.bob+h.heron")),
            ("an event", false, one(json!({ "room": "dana/plan", "event": { "op": "create", "private": true, "members": ["h.bob"] } }), "dana/plan")),
            ("a key grant", false, one(json!({ "grant": [{ "env": some, "ck": b64u(&[7; 32]) }] }), "tea")),
            ("a receipt", false, one(json!({ "receipt": receipt }), "receipts")),
            ("a reaction", false, one(json!({ "receipt": receipt, "ext": { "reaction": { "of": some, "text": "thanks" } } }), "receipts")),
            ("a consent", false, one(json!({ "ui_consent": true }), "tea")),
        ];
        // Each in a file of its own.
        let mut wrong = vec![];
        for (what, fits, env) in &all {
            let _ = exchange(&mac, "h.bob", "dana", &file(&mac, &pod, vec![env.clone()]));
            if mac.store.has(&env.id).unwrap() != *fits { wrong.push(format!("{what}: {}", if *fits { "refused" } else { "taken" })); }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// Each letter is judged by itself: one that can't be opened or is none of theirs leaves the others where they are.
    #[test]
    fn one_letter_in_a_file_does_not_hold_up_the_others() {
        let (mac, pod) = net();
        let bob = key(&mac, "h.bob").public();
        let good = || letter(&mac, &pod, "h.bob", "tea", "", &[bob, mac.me()]);
        let (first, last) = (good(), good());
        let sealed = letter(&mac, &pod, "h.bob", "tea", "", &[Seed::generate().public()]);
        let event = letter(&mac, &pod, "h.bob", "dana/plan", &json!({ "room": "dana/plan", "event": { "op": "leave" } }).to_string(), &[bob, mac.me()]);
        let file = file(&mac, &pod, vec![first.clone(), sealed.clone(), event.clone(), last.clone()]);
        let told = exchange(&mac, "h.bob", "dana", &file).unwrap();
        assert_eq!((&told["added"], &told["refused"]), (&json!(2), &json!(2)));
        let held = [&first, &sealed, &event, &last].map(|e| mac.store.has(&e.id).unwrap());
        assert_eq!(held, [true, false, false, true]);
        let told = exchange(&mac, "h.bob", "dana", &file).unwrap();
        assert_eq!((&told["added"], &told["refused"]), (&json!(0), &json!(2)), "the same file again");
    }

    /// An agent with many earlier keys still writes files: its key in use and the newest others are in them.
    #[test]
    fn many_earlier_keys_do_not_end_the_exchange() {
        let (mac, pod) = net();
        let network = mac.members.read().unwrap().network.clone();
        let past = |i: i64| ts_from_millis(now_millis() - (200 - i) * 86_400_000);
        let old: Vec<PublicKey> = (0..70).map(|i| {
            let k = Seed::generate().public();
            pod.store.put_cert(&Cert::issue(&pod.seed, Some(&network), "dana", &k, &past(i))).unwrap();
            pod.store.put_revocation(&Revocation::sign(&pod.seed, Some(&network), "dana", &k, &past(i + 1))).unwrap();
            k
        }).collect();
        pod.refresh();
        let file = exchange(&pod, "dana", "h.bob", "").unwrap()["file"].as_str().unwrap().to_string();
        exchange(&mac, "h.bob", "dana", &file).unwrap();
        let me = fmt_key(&pod.me());
        let revoked = |k: &PublicKey| mac.store.revoked_at(&me, &fmt_key(k)).unwrap().is_some();
        assert!(revoked(&old[69]) && !revoked(&old[0]));
        assert!(mac.store.cert(&me, &fmt_key(&key(&pod, "dana").public())).unwrap().is_some());
        assert_eq!(mac.agents().iter().filter(|a| a.name == "dana").map(|a| a.key).collect::<Vec<_>>(), [key(&pod, "dana").public()]);
    }
}
