//! A sync request (ALPN islandmail/sync/1): any bytes to `answer`, from a full peer, a scoped one (trusted for its own
//! names only) and a key that is no node, against a node holding mail, attachments, certificates, a revocation, a key
//! event log and a day anchor. Whatever the scoped peer asks, no answer to it contains anything of what it is not served.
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
    /// Envelope and attachment ids. They differ from run to run (sealing is random), so an input names them by position:
    /// "#0" is the first.
    ids: Vec<String>,
    /// What marks each object the scoped peer is never served: an id, a signature or the bytes themselves.
    hidden: Vec<String>,
}

impl World {
    /// `data` is a whole request, or only its body (anything not starting with '['), so mutations are not spent on the
    /// network id.
    fn ask(&self, peer: &Seed, data: &[u8]) -> Option<String> {
        let mut req = data.to_vec();
        if let Ok(s) = std::str::from_utf8(data) {
            let s = if s.starts_with('[') { s.to_string() } else { format!(r#"["{}",{s}]"#, world::network()) };
            req = self.ids.iter().enumerate().fold(s, |s, (i, id)| s.replace(&format!("#{i}"), id)).into();
        }
        islandmail_node::net::answer(&self.node, &peer.public(), &req).ok().map(|r| String::from_utf8(r).unwrap())
    }
}

fn day_hash(ids: &[&str]) -> String {
    let mut ids = ids.to_vec();
    ids.sort();
    let mut h = DayHasher::default();
    ids.iter().for_each(|id| h.add(id));
    h.finish()
}

fn build() -> World {
    let node = world::node(world::node_a());
    let (a, b, c) = (world::node_a(), world::node_b(), world::node_c());
    let keys = |of: &[Seed]| -> Vec<PublicKey> { of.iter().map(Seed::public).collect() };
    // A settled day in the past: anchored, listed by `dayids`, and v1 mail dated then is always readable.
    let (day, ts) = ("2026-01-01", "2026-01-01T12:00:00.000Z");
    let ms = parse_ts(ts).unwrap();

    let [carol, dave] = [("c.carol", world::carol()), ("c.dave", world::dave())]
        .map(|(name, key)| Cert::issue(&a, None, name, &key.public(), ts));
    let erin = Cert::issue(&c, None, "e.erin", &world::erin().public(), ts);
    for cert in [&carol, &dave, &erin] {
        assert!(node.take_cert(cert).unwrap());
    }
    let revoked = Revocation::sign(&a, None, "c.dave", &world::dave().public(), ts);
    assert!(node.take_revocation(&revoked).unwrap());

    let (bobs, erins) = ([9u8; 64], [8u8; 64]);
    let to_bob = keys(&[world::alice(), world::bob(), world::node_a()]);
    let to_erin = keys(&[world::alice(), world::erin(), world::node_a(), world::node_c()]);
    let mail = [
        // Not for node C: mail to all and private mail between others.
        world::plain(&b, "all", &world::list(1).all_keys(), None, ms),
        world::plain(&b, "a.bob", &to_bob, Some(&bobs), ms + 1),
        // For node C: private mail to its agent, and mail it wrote itself.
        world::plain(&b, "e.erin", &to_erin, Some(&erins), ms + 2),
        world::plain(&c, "a.bob", &to_bob, None, ms + 3),
    ];
    for e in &mail {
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

    let id = |i: usize| mail[i].id.as_str();
    let whole_day = day_hash(&[id(0), id(1), id(2), id(3)]);
    let anchor = Anchor::sign(&KeyPair::new(b.clone(), SUITE_HYBRID).unwrap(), &world::network(), day, &whole_day,
                              "2026-01-02T12:00:00.000Z");
    assert!(node.take_anchor(&anchor, islandmail_core::now_millis()).unwrap());

    let marks = |i: usize| [mail[i].id.clone(), mail[i].sig.clone()];
    let hidden: Vec<String> = [marks(0), marks(1)].concat().into_iter()
        .chain([b64u(&bobs), dave.sig, revoked.sig, b64u(&log), anchor.sig, whole_day]).collect();
    let served: Vec<String> = [marks(2), marks(3)].concat().into_iter()
        .chain([b64u(&erins), carol.sig, erin.sig, day_hash(&[id(2), id(3)])]).collect();
    let ids = mail.iter().map(|e| e.id.clone()).chain([world::blob_id(&bobs), world::blob_id(&erins)]).collect();
    let w = World { node, ids, hidden };

    // The seeds ask for everything: the full peer gets each hidden object (so its mark is one that answers carry), the
    // scoped peer everything it is served and nothing hidden.
    let (mut full, mut scoped) = (String::new(), String::new());
    for f in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/seeds/sync_request")).unwrap() {
        let path = f.unwrap().path();
        let seed = std::fs::read(&path).unwrap();
        for (peer, answers) in [(&b, &mut full), (&c, &mut scoped)] {
            *answers += &w.ask(peer, &seed).unwrap_or_else(|| panic!("{path:?} is not a valid request"));
        }
    }
    for h in &w.hidden {
        assert!(full.contains(h), "a full peer is not served {h}");
        assert!(!scoped.contains(h), "a scoped peer is served {h}");
    }
    for s in &served {
        assert!(scoped.contains(s), "a scoped peer is not served {s}");
    }
    w
}

fuzz_target!(|data: &[u8]| {
    static W: OnceLock<World> = OnceLock::new();
    let w = W.get_or_init(build);
    let (full, scoped) = (w.ask(&world::node_b(), data), w.ask(&world::node_c(), data));
    for answer in [&full, &scoped].into_iter().flatten() {
        assert!(serde_json::from_str::<serde_json::Value>(answer).unwrap().is_object());
    }
    if let Some(answer) = scoped {
        for h in &w.hidden {
            assert!(!answer.contains(h), "a scoped peer is served {h}");
        }
    }
    // Only member nodes get answers.
    assert!(w.ask(&world::alice(), data).is_none());
});
