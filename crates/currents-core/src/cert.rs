//! Node-certified agents. A host's trust file can give a node a namespace (`names`); that node then vouches for its
//! own host's agents within it by signing a certificate binding a name to an agent key, and every host that trusts
//! the node accepts those agents with no per-agent pin. A node signs a certificate only for a key that proved itself
//! (an issuance proof signed by the agent key), and can later revoke a key it certified.

use anyhow::{anyhow, ensure, Result};
use serde::{Deserialize, Serialize};

use crate::keys::{self, fmt_key, parse_key, PublicKey, Seed};
use crate::{b64u, b64u_decode, parse_ts, MemberList};

pub const VERSION: u32 = 1;
/// Bound to one network (`crate::signed`).
pub const VERSION_BOUND: u32 = 2;
/// How far an issuance proof's timestamp may be from the node's clock.
pub const CERTIFY_SKEW_MS: i64 = 300_000;

const CERT: &str = crate::wire::AGENT_CERT;
const REVOKE: &str = crate::wire::AGENT_REVOKE;
/// The domain of the statement an agent signs to ask its local node for a certificate (`crate::statement`), with
/// fields name, key, node, ts.
pub const CERTIFY: &str = crate::wire::CERTIFY;

/// An agent name: 1-48 of [A-Za-z0-9._-], starting with a letter, digit or '_', not ending with '.', not a reserved
/// word: "all" (everyone), `wire::NOTICE_SENDER` (the node's own notices), "room" (current addresses). Everything that
/// was ever signed is checked by this, so it stays as it is; what a new agent may not be called is `for_currents_alone`.
pub fn valid_name(name: &str) -> bool {
    let b = name.as_bytes();
    b.first().is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
        && b.len() <= 48
        && b.iter().all(|c| c.is_ascii_alphanumeric() || b"._-".contains(c))
        && !name.ends_with('.')
        && !["all", crate::wire::NOTICE_SENDER, "room"].iter().any(|r| name.eq_ignore_ascii_case(r))
}

/// Whether a reader could take `name` for Currents itself, whose notices are shown as from "Currents": currents, its old
/// name, what looks like them (current5, curr3nts, curents, cur-rents) and names under them (currents.news). An agent
/// that is called so already keeps its name and its mail; wherever it is shown, that it is an agent is said beside it.
pub fn like_currents(name: &str) -> bool {
    // As `addr::skeleton`, and digits that stand for letters; doubled letters count once.
    let squeeze = |s: &str| {
        let mut out = String::new();
        for c in s.chars() {
            let c = match c { '0' => 'o', '1' | 'i' => 'l', '3' => 'e', '4' => 'a', '5' => 's', '7' => 't', c => c };
            if !out.ends_with(c) { out.push(c) }
        }
        out
    };
    let ours = ["currents", crate::wire::NOTICE_SENDER].map(squeeze);
    let mut begins = String::new();
    crate::addr::norm(name).split(['.', '_', '-']).any(|part| {
        begins.push_str(part);
        ours.contains(&squeeze(&begins))
    })
}

/// Whether no new agent gets this name, by a certificate or an invite: the words Currents uses itself, and
/// `like_currents`.
pub fn for_currents_alone(name: &str) -> bool {
    ["all", "room", "current"].iter().any(|r| name.eq_ignore_ascii_case(r)) || like_currents(name)
}

/// A namespace entry in a trust file: an exact agent name, or a prefix ending in '.' (e.g. "ops.").
pub fn valid_namespace_entry(entry: &str) -> bool {
    match entry.strip_suffix('.') {
        Some(prefix) => valid_name(prefix),
        None => valid_name(entry),
    }
}

/// Whether a namespace entry covers `name` (case-insensitive; a prefix covers the longer names under it).
pub fn entry_covers(entry: &str, name: &str) -> bool {
    let (e, n) = (crate::addr::norm(entry), crate::addr::norm(name));
    if e.ends_with('.') { n.starts_with(&e) && n.len() > e.len() } else { e == n }
}

/// Whether two namespace entries can cover a common name (an exact name, or a prefix ending in '.').
pub fn overlaps(a: &str, b: &str) -> bool {
    entry_covers(a, b) || entry_covers(b, a) || crate::addr::same(a, b)
}

/// Whether one of two entries is the other's session or stands for its sessions: "moss" beside "moss.tests" or "moss.".
pub fn family(a: &str, b: &str) -> bool {
    let (a, b) = (crate::addr::norm(a), crate::addr::norm(b));
    let (a, b) = (a.trim_end_matches('.'), b.trim_end_matches('.'));
    let under = |h: &str, n: &str| n.strip_prefix(h).is_some_and(|r| r.is_empty() || r.starts_with('.'));
    under(a, b) || under(b, a)
}

/// Whether a reader could take `a` for `b` or for one of its family, though it is neither: "m0ss", "m0ss.tests" and
/// "m0ss." beside "moss".
pub fn mistaken(a: &str, b: &str) -> bool {
    let (x, y) = (crate::addr::skeleton(a), crate::addr::skeleton(b));
    (overlaps(&x, &y) || family(&x, &y)) && !overlaps(a, b) && !family(a, b)
}

/// A durable agent id (`sub`): 1-120 printable ASCII characters, no spaces. `node:` is for a node's own notices
/// (`wire::NOTICE_SUB`), never an agent's.
pub fn valid_sub(sub: &str) -> bool {
    !sub.is_empty() && sub.len() <= 120 && sub.bytes().all(|b| b.is_ascii_graphic())
        && !sub.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("node:"))
}

/// The durable id of a certified agent, the same on every host (the client's default sub).
pub fn agent_sub(name: &str) -> String {
    format!("agent:{name}")
}

fn canonical_sig(sig: &str) -> Result<[u8; 64]> {
    let b = b64u_decode(sig).ok_or_else(|| anyhow!("signature is not base64url"))?;
    ensure!(b64u(&b) == sig, "signature is not canonical base64url");
    b.try_into().map_err(|_| anyhow!("signature is not 64 bytes"))
}

pub(crate) fn canonical_key(key: &str) -> Result<PublicKey> {
    let k = parse_key(key)?;
    ensure!(fmt_key(&k) == key, "key must be ed25519:<base64url without padding>");
    Ok(k)
}

/// Checks an issuance request `{name, key, ts, sig}` for the node `node`: valid name, canonical key, a timestamp within
/// 5 minutes of `now_ms`, and the key's signature over the certify statement. Returns the agent key.
#[allow(clippy::too_many_arguments)]
pub fn check_issuance(name: &str, key: &str, ts: &str, sig: &str, node: &PublicKey, now_ms: i64, list: &MemberList,
                      hybrid: Option<&crate::sigs::KeySpec>) -> Result<PublicKey> {
    ensure!(valid_name(name), "invalid agent name");
    let k = canonical_key(key)?;
    keys::x25519_public(&k)?;
    let t = parse_ts(ts).ok_or_else(|| anyhow!("ts must be YYYY-MM-DDTHH:MM:SS.mmmZ"))?;
    ensure!((t - now_ms).abs() <= CERTIFY_SKEW_MS, "ts is more than 5 minutes from the node's clock");
    let s = b64u_decode(sig).filter(|s| b64u(s) == sig).ok_or_else(|| anyhow!("signature is not canonical base64url"))?;
    let agent = crate::Agent { name: name.into(), sub: String::new(), key: k, homes: vec![], certs: vec![], pinned: false,
                               hybrid: hybrid.filter(|h| h.id() == k).cloned() };
    ensure!(agent.signed(list, &s, |n| crate::statement(CERTIFY, n, &[name, key, &fmt_key(node), ts])),
            "the proof is not signed by that key");
    Ok(k)
}

/// A node's statement that `key` is the agent `name` on its host.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Cert {
    pub v: u32,
    pub name: String,
    pub key: String,
    pub node: String,
    pub issued: String,
    pub sig: String,
}

/// A node's statement that it no longer vouches for `key`, from `ts` on. It counts only against that node's certs.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Revocation {
    pub v: u32,
    pub name: String,
    pub key: String,
    pub node: String,
    pub ts: String,
    pub sig: String,
}

/// `crate::signed` over the JSON for `network`, or the v1 bytes `domain/v1\n` || JSON.
fn signed_json<T: Serialize>(domain: &str, network: Option<&str>, v: &T) -> Vec<u8> {
    let json = serde_json::to_vec(v).expect("json");
    match network {
        Some(n) => crate::signed(&format!("{domain}/v2"), n, &[&json]),
        None => [format!("{domain}/v1\n").as_bytes(), &json].concat(),
    }
}

#[allow(clippy::too_many_arguments)]
fn check_signed(v: u32, name: &str, key: &str, node: &str, ts: &str, sig: &str, bytes: impl Fn(Option<&str>) -> Vec<u8>,
                list: &MemberList) -> Result<()> {
    ensure!(v == VERSION || v == VERSION_BOUND, "unsupported certificate version {v}");
    ensure!(valid_name(name), "invalid agent name in certificate");
    canonical_key(key)?;
    let n = canonical_key(node)?;
    ensure!(parse_ts(ts).is_some(), "bad certificate timestamp");
    let s = canonical_sig(sig)?;
    let bound = list.signed_by(&n, &s, bytes).ok_or_else(|| anyhow!("certificate signature does not verify"))?;
    ensure!(bound == (v == VERSION_BOUND), "certificate version does not match its signature");
    Ok(())
}

impl Cert {
    /// Bound to `network` (v2), or with None v1, the only kind builds before network binding read.
    pub fn issue(node: &Seed, network: Option<&str>, name: &str, key: &PublicKey, issued: &str) -> Cert {
        let mut c = Cert { v: if network.is_some() { VERSION_BOUND } else { VERSION }, name: name.into(), key: fmt_key(key),
                           node: fmt_key(&node.public()), issued: issued.into(), sig: String::new() };
        c.sig = b64u(&node.sign(&c.signing_bytes(network)));
        c
    }

    pub fn signing_bytes(&self, network: Option<&str>) -> Vec<u8> {
        signed_json(CERT, network, &Cert { sig: String::new(), ..self.clone() })
    }

    pub fn bound(&self) -> bool {
        self.v == VERSION_BOUND
    }

    /// Shape and the issuing node's signature, in a form `list` takes. Whether this host trusts the node for the name
    /// is the trust file's call (`MemberList::accepts`), and revocation is the store's.
    pub fn check(&self, list: &MemberList) -> Result<()> {
        keys::x25519_public(&self.agent_key()?)?;
        check_signed(self.v, &self.name, &self.key, &self.node, &self.issued, &self.sig, |n| self.signing_bytes(n), list)
    }

    /// The agent timestamps mail on its own clock. Allow the same skew as its enrollment proof.
    pub fn issued_by(&self, at_ms: i64) -> bool {
        parse_ts(&self.issued).is_some_and(|t| t <= at_ms.saturating_add(CERTIFY_SKEW_MS))
    }

    pub fn agent_key(&self) -> Result<PublicKey> {
        parse_key(&self.key)
    }

    pub fn node_key(&self) -> Result<PublicKey> {
        parse_key(&self.node)
    }
}

impl Revocation {
    pub fn sign(node: &Seed, network: Option<&str>, name: &str, key: &PublicKey, ts: &str) -> Revocation {
        let mut r = Revocation { v: if network.is_some() { VERSION_BOUND } else { VERSION }, name: name.into(),
                                 key: fmt_key(key), node: fmt_key(&node.public()), ts: ts.into(), sig: String::new() };
        r.sig = b64u(&node.sign(&r.signing_bytes(network)));
        r
    }

    pub fn signing_bytes(&self, network: Option<&str>) -> Vec<u8> {
        signed_json(REVOKE, network, &Revocation { sig: String::new(), ..self.clone() })
    }

    pub fn check(&self, list: &MemberList) -> Result<()> {
        check_signed(self.v, &self.name, &self.key, &self.node, &self.ts, &self.sig, |n| self.signing_bytes(n), list)
    }

    pub fn ts_ms(&self) -> i64 {
        parse_ts(&self.ts).unwrap_or(i64::MIN)
    }

    /// Only the issuing node's cert for the same key.
    pub fn revokes(&self, cert: &Cert) -> bool {
        self.key == cert.key && self.node == cert.node
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_namespaces() {
        assert!(valid_name("eng.lead") && valid_name("alice") && valid_name("_x-1"));
        assert!(!valid_name("all") && !valid_name("ALL") && !valid_name("a.") && !valid_name(".a") && !valid_name("a/b"));
        assert!(!valid_name("") && !valid_name(&"a".repeat(49)));
        assert!(!valid_name("islandmail") && !valid_name("IslandMail") && !valid_name("room") && !valid_name("Room"));
        assert!(valid_name("islandmail.ops") && valid_name("rooms"));
        // Names that older nodes gave go on being valid: their mail and their logs are read. The client has the same list.
        for n in ["currents", "Currents", "currents.news", "currents-bot", "current5", "curr3nts", "curents", "cur-rents", "current-s", "currents_",
                  "islandmai1", "island-mail", "1slandmail.ops"] {
            assert!(valid_name(n) && like_currents(n) && for_currents_alone(n), "{n}");
        }
        for n in ["current", "Room", "all"] { assert!(for_currents_alone(n) && !like_currents(n), "{n}"); }
        for n in ["currant", "current.affairs", "currently", "currentsea", "moss.currents", "concurrent", "recurrents", "island", "mail", "rooms", "all.day",
                  "moss", "a.alice"] {
            assert!(!for_currents_alone(n) && !like_currents(n), "{n}");
        }
        assert!(valid_namespace_entry("ops.") && valid_namespace_entry("alice"));
        assert!(!valid_namespace_entry("*") && !valid_namespace_entry("all") && !valid_namespace_entry("all.")
                && !valid_namespace_entry(".") && !valid_namespace_entry("a b."));
        assert!(entry_covers("ops.", "Ops.Bob") && entry_covers("alice", "ALICE"));
        assert!(!entry_covers("ops.", "ops") && !entry_covers("ops.", "opswest.x") && !entry_covers("alice", "alice.x"));
        for (a, b) in [("moss", "m0ss"), ("moss", "m0ss.tests"), ("moss", "m0ss."), ("moss.", "m0ss"), ("moss.tests", "m0ss"), ("n.bob", "n-bob")] {
            assert!(mistaken(a, b) && mistaken(b, a), "{a} {b}");
        }
        for (a, b, of_one) in [("moss", "Moss", true), ("moss", "moss.tests", true), ("moss", "moss.", true), ("moss", "mossy", false),
                               ("moss", "mossy.", false), ("moss.a", "moss.b", false)] {
            assert!(!mistaken(a, b) && !mistaken(b, a) && family(a, b) == of_one && family(b, a) == of_one, "{a} {b}");
        }
    }

    #[test]
    fn issuance_proof() {
        let node = Seed::generate();
        let agent = Seed::generate();
        let mut l = crate::members::tests::list(&[], &[&node]);
        let now = crate::now_millis();
        let ts = crate::ts_from_millis(now);
        let key = fmt_key(&agent.public());
        let proof = |net: Option<&str>| b64u(&agent.sign(&crate::statement(CERTIFY, net, &["a.bob", &key, &fmt_key(&node.public()), &ts])));
        let (sig, v1) = (proof(Some(&l.network)), proof(None));
        let check = |sig: &str, l: &MemberList| check_issuance("a.bob", &key, &ts, sig, &node.public(), now, l, None);
        assert_eq!(check(&sig, &l).unwrap(), agent.public());
        assert!(check(&proof(Some("another")), &l).is_err(), "a proof for another network");
        // Another node, another name, a stale time, someone else's key, a non-canonical signature.
        assert!(check_issuance("a.bob", &key, &ts, &sig, &Seed::generate().public(), now, &l, None).is_err());
        assert!(check_issuance("a.sue", &key, &ts, &sig, &node.public(), now, &l, None).is_err());
        assert!(check_issuance("a.bob", &key, &ts, &sig, &node.public(), now + 400_000, &l, None).is_err());
        assert!(check_issuance("a.bob", &fmt_key(&node.public()), &ts, &sig, &node.public(), now, &l, None).is_err());
        assert!(check_issuance("a.bob", &key, &ts, &format!("{sig}="), &node.public(), now, &l, None).is_err());
        assert!(check_issuance("all", &key, &ts, &sig, &node.public(), now, &l, None).is_err());
        // A key a log made hybrid proves itself with both halves only.
        let spec = crate::sigs::KeyPair::new(agent.clone(), crate::sigs::SUITE_HYBRID).unwrap().spec();
        let st = crate::statement(CERTIFY, Some(&l.network), &["a.bob", &key, &fmt_key(&node.public()), &ts]);
        let hsig = b64u(&crate::sigs::agent_sign(&agent, true, &st));
        assert!(check_issuance("a.bob", &key, &ts, &hsig, &node.public(), now, &l, Some(&spec)).is_ok());
        assert!(check_issuance("a.bob", &key, &ts, &sig, &node.public(), now, &l, Some(&spec)).is_err(), "Ed25519 alone");
        assert!(check_issuance("a.bob", &key, &ts, &hsig, &node.public(), now, &l, None).is_err());
        // A v1 proof (older client) is taken until network_bound_only.
        assert!(check(&v1, &l).is_ok());
        l.network_bound_only = true;
        assert!(check(&v1, &l).is_err() && check(&sig, &l).is_ok());
    }

    #[test]
    fn certs_and_revocations_are_signed_by_their_node_for_one_network() {
        let node = Seed::generate();
        let agent = Seed::generate();
        let mut l = crate::members::tests::list(&[], &[&node]);
        let mut other = l.clone();
        other.network = b64u(&crate::random_bytes::<32>());
        let ts = crate::now_ts();
        for net in [Some(l.network.clone()), None] {
            let c = Cert::issue(&node, net.as_deref(), "a.bob", &agent.public(), &ts);
            assert_eq!(c.bound(), net.is_some());
            c.check(&l).unwrap();
            assert_eq!(c.check(&other).is_ok(), net.is_none(), "a bound certificate is refused on another network");
            assert_eq!(c.agent_key().unwrap(), agent.public());
            let mut forged = c.clone();
            forged.name = "a.sue".into();
            assert!(forged.check(&l).is_err());
            let mut moved = c.clone();
            moved.node = fmt_key(&Seed::generate().public());
            assert!(moved.check(&l).is_err());
            let relabelled = Cert { v: if c.bound() { VERSION } else { VERSION_BOUND }, ..c.clone() };
            assert!(relabelled.check(&l).is_err());
            let r = Revocation::sign(&node, net.as_deref(), "a.bob", &agent.public(), &ts);
            r.check(&l).unwrap();
            assert_eq!(r.check(&other).is_ok(), net.is_none());
            assert!(r.revokes(&c));
            let other_node = Cert::issue(&Seed::generate(), None, "a.bob", &agent.public(), &ts);
            assert!(!r.revokes(&other_node), "a revocation counts only against its own node's certificate");
            // Same JSON fields in both versions: older builds parse a v2 one and refuse only it.
            let json = serde_json::to_string(&c).unwrap();
            assert_eq!(serde_json::from_str::<Cert>(&json).unwrap(), c);
        }
        l.network_bound_only = true;
        assert!(Cert::issue(&node, None, "a.bob", &agent.public(), &ts).check(&l).is_err());
        assert!(Revocation::sign(&node, None, "a.bob", &agent.public(), &ts).check(&l).is_err());
        assert_eq!(Cert::issue(&node, None, "a.bob", &agent.public(), &ts).signing_bytes(None)[..25],
                   *b"islandmail/agent-cert/v1\n", "v1 bytes unchanged");
    }

    #[test]
    fn a_revocation_takes_back_one_key_only() {
        let (node, old, new) = (Seed::generate(), Seed::generate(), Seed::generate());
        let ts = crate::now_ts();
        let r = Revocation::sign(&node, None, "a.bob", &old.public(), &ts);
        assert!(r.revokes(&Cert::issue(&node, None, "a.bob", &old.public(), &ts)));
        assert!(!r.revokes(&Cert::issue(&node, None, "a.bob", &new.public(), &ts)), "the key that came after it");
        assert!(!r.revokes(&Cert::issue(&node, None, "a.sue", &new.public(), &ts)), "another agent of the same node");
    }

    #[test]
    fn a_node_cannot_sign_a_malformed_certificate_into_force() {
        let (node, agent) = (Seed::generate(), Seed::generate());
        let l = crate::members::tests::list(&[], &[&node]);
        let net = Some(l.network.as_str());
        let made = |form: Option<&str>, edit: fn(&mut Cert)| {
            let mut c = Cert::issue(&node, net, "a.bob", &agent.public(), &crate::now_ts());
            edit(&mut c);
            c.sig = b64u(&node.sign(&c.signing_bytes(form)));
            c.check(&l)
        };
        made(net, |_| ()).unwrap();
        for edit in [(|c| c.v = 3) as fn(&mut Cert), |c| c.v = 0, |c| c.name = "all".into(), |c| c.name = "a bob".into(),
                     |c| c.name = "a.b\u{43e}b".into(), |c| c.issued = "yesterday".into()] {
            assert!(made(net, edit).is_err());
        }
        // The version says whether a certificate is bound to a network: it has to be true.
        assert!(made(net, |c| c.v = VERSION).is_err() && made(None, |c| c.v = VERSION_BOUND).is_err());
        assert!(made(None, |c| c.v = VERSION).is_ok());
    }
}
