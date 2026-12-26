//! Hand-carried mail between two already trusted nodes. The file names one pair of agents.
//! It never grants membership, changes routing, or marks mail delivered. Its signature binds
//! the exact bytes to this network and destination. Letters retain their usual encryption.
use anyhow::{ensure, Context, Result};
use currents_core::{addr, b64u, b64u_decode, cert, keys::{fmt_key, parse_key, verify, PublicKey},
                    now_millis, signed, Cert, Envelope, Revocation};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::node::{ApiError, Node};

const DOMAIN: &str = "currents/file/v1";
const LIMIT: usize = 1 << 20;
const LETTERS: usize = 32;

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

fn incoming(node: &Node, peer: &PublicKey, local: &str, remote: &str, file: &str) -> Result<usize> {
    let list = node.members.read().unwrap().clone();
    let (raw, sig) = file.strip_prefix("cm1.").and_then(|s| s.split_once('.')).context("expected a Currents mail file")?;
    let data = b64u_decode(raw).context("damaged mail file")?;
    let sig = b64u_decode(sig).context("damaged mail signature")?;
    ensure!(data.len() <= LIMIT && verify(peer, &signed(DOMAIN, &list.network, &[&node.me(), &data]), &sig),
            "wrong peer, destination or network, or the file was changed");
    let packet: Packet = serde_json::from_slice(&data).context("invalid mail file")?;
    ensure!(addr::same(&packet.from, remote) && addr::same(&packet.to, local), "this file is for another pair of agents");
    let writer = fmt_key(peer);
    ensure!(!packet.certs.is_empty() && packet.certs.len() <= 64 && packet.revoked.len() <= 64 &&
            packet.letters.len() <= LETTERS && packet.kem.key == writer, "invalid mail file contents");
    for r in &packet.revoked {
        ensure!(r.node == writer && addr::same(&r.name, remote), "unexpected revocation");
        r.check(&list)?;
    }
    for c in &packet.certs {
        ensure!(c.node == writer && addr::same(&c.name, remote) && list.accepts(c), "untrusted certificate");
    }
    let (_, _, bound) = packet.kem.verify(&list, None)?;
    for env in &packet.letters {
        ensure!(env.node == writer && env.blobs.is_empty(), "unexpected writer or attachment");
        env.check_frame(&list, now_millis())?;
    }
    // The same checks and storage as online sync. Revocations first, even on repeat imports.
    for r in &packet.revoked { node.take_revocation(r)?; }
    for c in &packet.certs { node.take_cert(c)?; }
    if let Some(key) = &packet.rotating {
        // A file can take longer than a rotation to arrive.
        if key.verify(peer, &list.network, now_millis()).is_ok() {
            node.store.remember_hybrid_key(key)?;
        }
    }
    node.store.put_identity_kem(&packet.kem, bound)?;
    let mut added = 0;
    for env in packet.letters {
        if node.store.has(&env.id)? { continue; }
        let opened = env.open_by(&node.opening_keys(env.ts_ms()))?.context("this node cannot open the letter")?;
        let h = &opened.header;
        ensure!(h.mode == currents_core::Mode::Private && addr::same(&h.from, remote) && addr::same(&h.to, local),
                "letter is outside this exchange");
        if node.ingest(env)?.is_some() { added += 1; }
    }
    Ok(added)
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
    let (mut certs, mut revoked) = node.store.trust_of(|n| addr::same(n, local))?;
    certs.retain(|c| c.node == me);
    revoked.retain(|r| r.node == me);
    ensure!(!certs.is_empty(), "no local certificate for that name");
    ensure!(certs.len() <= 64 && revoked.len() <= 64, "too many key changes for a file exchange");
    let added = if file.is_empty() { 0 } else { incoming(node, &peer, local, remote, file)? };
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
    Ok(json!({"file": format!("cm1.{}.{}", b64u(&data), b64u(&sig)), "added": added,
              "letters": packet.letters.len(), "more": more}))
}

pub fn step(node: &Node, body: &Value) -> Result<Value, ApiError> {
    let arg = body["exchange"].as_str().unwrap_or("");
    crate::invite::operator(node, body, "exchange", arg)?;
    let (local, remote, file): (String, String, String) = serde_json::from_str(arg)
        .map_err(|_| ApiError::new(400, "expected two names and a mail file or empty string"))?;
    exchange(node, &local, &remote, &file).map_err(|e| ApiError::new(400, format!("exchange: {e}")))
}
