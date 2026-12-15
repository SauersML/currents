//! Fixed keys, a trust file and nodes for the fuzz targets. Everything is deterministic except the temporary paths,
//! so a crashing input replays the same way.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use islandmail_core::crypto::OpeningKey;
use islandmail_core::envelope::{post_digest_meta, Attest, Body, Draft, Envelope, Mode, PostStatement};
use islandmail_core::keys::{fmt_key, PublicKey, Seed};
use islandmail_core::members::{Member, MemberList, NodeEntry, ScopedNode};
use islandmail_core::b64u;
use serde_json::json;

use islandmail_node::node::{Node, Opts};
use islandmail_node::store::Store;

pub const NETWORK: [u8; 32] = [7; 32];

/// Nodes A and B (full peers) and C (scoped: its own names, and carol's certificate), then agents: alice and bob (pinned,
/// a.alice and a.bob), carol and dave (certified by node A, c.carol and c.dave), erin (certified by node C, e.erin).
pub fn seed(i: u8) -> Seed {
    Seed::from_bytes([i + 1; 32])
}
pub fn node_a() -> Seed { seed(0) }
pub fn node_b() -> Seed { seed(1) }
pub fn node_c() -> Seed { seed(2) }
pub fn alice() -> Seed { seed(10) }
pub fn bob() -> Seed { seed(11) }
pub fn carol() -> Seed { seed(12) }
pub fn dave() -> Seed { seed(13) }
pub fn erin() -> Seed { seed(14) }
/// Node B's encryption seed for the current interval (an epoch key).
pub fn epoch_b() -> Seed { seed(20) }

/// The keys a node of this world opens with: node A's identity, node B's epoch key, alice's identity.
pub fn opening_keys() -> Vec<OpeningKey> {
    vec![OpeningKey::identity(&node_a()), OpeningKey::epoch(&epoch_b()), OpeningKey::identity(&alice())]
}

pub fn network() -> String {
    b64u(&NETWORK)
}

/// The trust file every node in the world starts from.
pub fn list(seq: u64) -> MemberList {
    MemberList {
        v: 1,
        network: network(),
        seq,
        members: vec![
            Member { name: "a.alice".into(), sub: "agent:alice@test".into(), key: fmt_key(&alice().public()), aid: None, kel_sn: None },
            Member { name: "a.bob".into(), sub: "agent:bob@test".into(), key: fmt_key(&bob().public()), aid: None, kel_sn: None },
        ],
        nodes: vec![
            NodeEntry { name: "na".into(), key: fmt_key(&node_a().public()), addrs: vec!["192.0.2.1:4433".into()],
                        names: vec!["c.".into()] },
            NodeEntry { name: "nb".into(), key: fmt_key(&node_b().public()), addrs: vec![], names: vec!["d.".into()] },
            NodeEntry { name: "nc".into(), key: fmt_key(&node_c().public()), addrs: vec![], names: vec!["e.".into()] },
        ],
        relays: vec![],
        network_bound_only: false,
        scoped: vec![ScopedNode { key: fmt_key(&node_c().public()), share: vec!["c.carol".into()] }],
    }
}

static N: AtomicU64 = AtomicU64::new(0);

/// A fresh path under the temp dir (TMPDIR=/dev/shm keeps fuzzing off the disk).
pub fn temp_path(what: &str) -> PathBuf {
    let n = N.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("islandmail-fuzz-{}-{n}-{what}", std::process::id()))
}

/// A node with `seed` on a fresh store, trusting `list(1)`.
pub fn node(seed: Seed) -> Node {
    let list = &list(1);
    let db = temp_path("store.sqlite");
    let trust = temp_path("trust.json");
    std::fs::write(&trust, serde_json::to_vec(list).unwrap()).unwrap();
    let store = Store::open(&db).unwrap();
    store.bind_roster(&seed.public(), list).unwrap();
    let opts = Opts { public_url: "http://127.0.0.1:1".into(), relay: vec!["n0".into()], members_file: Some(trust),
                      ..Default::default() };
    Node::new(store, list.clone(), seed, opts, tokio::sync::mpsc::channel(1 << 16).0)
}

/// Alice's message to `to` ("all": members mail, else private), audience `keys`, with `blob` attached; `seal` seals it.
fn message(text: &str, to: &str, keys: &[PublicKey], blob: Option<&[u8]>, ts_ms: i64, salt: u8,
           seal: impl FnOnce(Draft<'_>) -> Envelope) -> Envelope {
    let (from, sub, thread, salt) = ("a.alice", "agent:alice@test", "t", [salt; 16]);
    let mode = if to == "all" { Mode::Members } else { Mode::Private };
    let ts = islandmail_core::ts_from_millis(ts_ms);
    let blobs: Vec<String> = blob.iter().map(|b| blob_id(b)).collect();
    let files: Vec<_> = blob.iter().map(|b| json!({ "id": blob_id(b), "name": "f", "type": "text/plain", "size": b.len(),
                                                    "key": b64u(&[0; 32]) })).collect();
    let digest = post_digest_meta(&salt, text, &files, "").unwrap();
    let st = PostStatement { from, sub, to, thread, mode, ts: &ts, digest: &digest, blobs: &blobs, recipients: keys }
        .signing_bytes(&list(1));
    let attest = Attest { key: fmt_key(&alice().public()), digest, sig: b64u(&alice().sign(&st)), cert: None };
    let body = Body { text: text.into(), files, salt: b64u(&salt), meta: String::new() };
    seal(Draft { thread, parents: vec![], ts, from, to, mode, body: &body, blobs, attest, recipients: keys })
}

pub fn blob_id(data: &[u8]) -> String {
    blake3::hash(data).to_hex().to_string()
}

/// `message` as envelope v1, written by `node`.
pub fn plain(node: &Seed, to: &str, keys: &[PublicKey], blob: Option<&[u8]>, ts_ms: i64) -> Envelope {
    message("hello", to, keys, blob, ts_ms, 0, |d| Envelope::seal(d, node).unwrap())
}

/// Members mail as envelope v2 (hybrid wrap) to node A's identity key and node B's epoch key, with fixed sealing
/// randomness, so a crashing input replays against the same envelope.
pub fn hybrid(text: &str, ts_ms: i64) -> Envelope {
    let targets = [OpeningKey::identity(&node_a()).target(), OpeningKey::epoch(&epoch_b()).target()];
    message(text, "all", &list(1).all_keys(), None, ts_ms, 3,
            |d| Envelope::seal_hybrid_seeded(d, &node_b(), &targets, &[9; 32]).unwrap())
}
