//! A sync request (ALPN islandmail/sync/1): any bytes to `answer`, asked by a full peer, by a scoped one and by a key
//! that is no node. The scoped peer's answers must hold nothing it is not served.
#![no_main]
use std::sync::OnceLock;

use islandmail_core::anchor::{Anchor, DayHasher};
use islandmail_core::kel::{commitment, Event, Object, Witnesses, ROLE_KEY};
use islandmail_core::keys::{PublicKey, Seed};
use islandmail_core::sigs::{KeyPair, SUITE_HYBRID};
use islandmail_core::{b64u, parse_ts, Cert, Revocation};
use islandmail_fuzz as world;
use islandmail_node::node::Node;
use libfuzzer_sys::fuzz_target;

struct World {
    node: Node,
    /// What "#0", "#1", ... in an input stand for: envelope and attachment ids, which differ in every run.
    ids: Vec<String>,
    /// An id, signature or content of everything the scoped peer is not served.
    hidden: Vec<String>,
}

impl World {
    fn ask(&self, peer: &Seed, data: &[u8]) -> Option<String> {
        let req = match std::str::from_utf8(data) {
            Ok(s) => self.ids.iter().enumerate().fold(s.to_string(), |s, (i, id)| s.replace(&format!("#{i}"), id)).into(),
            Err(_) => data.to_vec(),
        };
        islandmail_node::net::answer(&self.node, &peer.public(), &req).ok().map(|r| String::from_utf8(r).unwrap())
    }

    fn ask_scoped(&self, data: &[u8]) -> Option<String> {
        let answer = self.ask(&world::node_c(), data)?;
        for h in &self.hidden {
            assert!(!answer.contains(h), "a scoped peer is served {h}");
        }
        Some(answer)
    }
}

fn day_hash(mut ids: Vec<&String>) -> String {
    ids.sort();
    let mut h = DayHasher::default();
    ids.iter().for_each(|id| h.add(id));
    h.finish()
}

fn build() -> World {
    let node = world::node(world::node_a());
    let (a, b, c) = (world::node_a(), world::node_b(), world::node_c());
    let keys = |of: &[Seed]| -> Vec<PublicKey> { of.iter().map(Seed::public).collect() };
    // Long past, so the day can be anchored and its v1 mail stays readable once v1 closes.
    let ts = "2026-01-01T12:00:00.000Z";
    let ms = parse_ts(ts).unwrap();

    let carol = Cert::issue(&a, None, "c.carol", &world::carol().public(), ts);
    let dave = Cert::issue(&a, None, "c.dave", &world::dave().public(), ts);
    let erin = Cert::issue(&c, None, "e.erin", &world::erin().public(), ts);
    for cert in [&carol, &dave, &erin] {
        assert!(node.take_cert(cert).unwrap());
    }
    let revoked = Revocation::sign(&a, None, "c.dave", &world::dave().public(), ts);
    assert!(node.take_revocation(&revoked).unwrap());

    let (bobs, erins) = ([9u8; 64], [8u8; 64]);
    let bob_reads = keys(&[world::alice(), world::bob(), world::node_a()]);
    let erin_reads = keys(&[world::alice(), world::erin(), world::node_a(), world::node_c()]);
    let to_all = world::plain(&b, "all", &world::list(1).all_keys(), None, ms);
    let to_bob = world::plain(&b, "a.bob", &bob_reads, Some(&bobs), ms + 1);
    let to_erin = world::plain(&b, "e.erin", &erin_reads, Some(&erins), ms + 2);
    let by_c = world::plain(&c, "a.bob", &bob_reads, None, ms + 3);
    for e in [&to_all, &to_bob, &to_erin, &by_c] {
        node.ingest(e.clone()).unwrap().unwrap();
    }
    for blob in [&bobs, &erins] {
        node.store.put_blob(&world::blob_id(blob), blob, ms).unwrap();
    }

    let (key, next) = (KeyPair::ed25519(world::bob()), KeyPair::ed25519(world::seed(30)));
    let witnesses = Witnesses::new(keys(&[world::seed(31), world::seed(32)])).unwrap();
    let mut icp = Event::inception(world::NETWORK, "a.bob", "agent:bob@test", &key.spec(), commitment(&next.spec()), witnesses,
                                   ms as u64).unwrap();
    icp.sign(ROLE_KEY, &key);
    let log = Object::Event(icp).encode();
    assert!(node.take_kel(&log, false).unwrap());

    let whole_day = day_hash(vec![&to_all.id, &to_bob.id, &to_erin.id, &by_c.id]);
    let anchor = Anchor::sign(&KeyPair::new(b.clone(), SUITE_HYBRID).unwrap(), &world::network(), &ts[..10], &whole_day,
                              "2026-01-02T12:00:00.000Z");
    assert!(node.take_anchor(&anchor, islandmail_core::now_millis()).unwrap());

    let ids = [&to_all.id, &to_bob.id, &to_erin.id, &by_c.id, &world::blob_id(&bobs), &world::blob_id(&erins)]
        .map(String::clone).to_vec();
    let hidden = [&to_all.id, &to_all.sig, &to_bob.id, &to_bob.sig, &b64u(&bobs), &dave.sig, &revoked.sig, &b64u(&log),
                  &anchor.sig, &whole_day].map(String::clone).to_vec();
    let served = [&to_erin.id, &to_erin.sig, &by_c.id, &by_c.sig, &b64u(&erins), &carol.sig, &erin.sig,
                  &day_hash(vec![&to_erin.id, &by_c.id])].map(String::clone);
    let w = World { node, ids, hidden };

    // The seeds between them ask for everything above: a full peer gets what is hidden, or `hidden` checks nothing.
    let (mut full, mut scoped) = (String::new(), String::new());
    for f in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/seeds/sync_request")).unwrap() {
        let seed = std::fs::read(f.unwrap().path()).unwrap();
        full += &w.ask(&b, &seed).expect("every seed is a valid request");
        scoped += &w.ask_scoped(&seed).expect("every seed is a valid request");
    }
    for h in &w.hidden {
        assert!(full.contains(h), "a full peer is not served {h}");
    }
    for s in &served {
        assert!(scoped.contains(s), "a scoped peer is not served {s}");
    }
    w
}

fuzz_target!(|data: &[u8]| {
    static W: OnceLock<World> = OnceLock::new();
    let w = W.get_or_init(build);
    for answer in [w.ask(&world::node_b(), data), w.ask_scoped(data)].into_iter().flatten() {
        assert!(serde_json::from_str::<serde_json::Value>(&answer).unwrap().is_object());
    }
    // Only member nodes get answers.
    assert!(w.ask(&world::alice(), data).is_none());
});
