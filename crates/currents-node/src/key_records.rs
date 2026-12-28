//! The public key records a sync carries (the six-hour keys of nodes, the ML-KEM keys of identities), each about 2.3 KB,
//! and only those the asker lacks. An answer to `certs` holds all of them and a mark, a random word. The next question
//! (`certssince`) repeats the mark, and its answer leaves out what was given under it. A mark this node does not know (it
//! was started again, or an answer was lost on the way) gets all of them, as does a node that never sends one: builds up
//! to 0.5.2 ask `certs` each time, and send no mark, so they are never asked anything else.

use std::collections::{HashMap, HashSet};

use currents_core::kem::IdentityKem;
use currents_core::keys::PublicKey;
use currents_core::node_key::NodeHybridKey;

pub type Id = [u8; 16];

pub fn id(record: &impl serde::Serialize) -> Id {
    let hash = blake3::hash(&serde_json::to_vec(record).expect("a key record is JSON"));
    hash.as_bytes()[..16].try_into().expect("16 of 32 bytes")
}

/// At the node that answers, by peer: the mark of its last answer, the records it stands for, sorted, and a digest of all
/// that decides which those are (`Node::records_at`). In memory only.
#[derive(Default)]
pub struct Given(HashMap<PublicKey, (String, Vec<Id>, Id)>);

impl Given {
    /// Whether `peer`, which names the mark `since`, has all there is `at` this digest: then nothing need be read.
    pub fn has_all(&self, peer: &PublicKey, since: Option<&str>, at: &Id) -> bool {
        self.0.get(peer).is_some_and(|(mark, _, then)| since == Some(mark) && then == at)
    }

    /// Leaves in the lists what `peer`, which names the mark `since`, was not given yet. Returns the new mark.
    pub fn leave_new(&mut self, peer: &PublicKey, since: Option<&str>, at: Id, own: &mut Option<NodeHybridKey>,
                     nodes: &mut Vec<NodeHybridKey>, identities: &mut Vec<IdentityKem>) -> String {
        let mut ids: Vec<Id> = own.iter().chain(nodes.iter()).map(id).chain(identities.iter().map(id)).collect();
        ids.sort_unstable();
        let had = self.0.get(peer);
        if let Some((_, had, _)) = had.filter(|(mark, ..)| since == Some(mark)) {
            let new = |i: Id| had.binary_search(&i).is_err();
            own.take_if(|r| !new(id(r)));
            nodes.retain(|r| new(id(r)));
            identities.retain(|r| new(id(r)));
        }
        let mark = match had.filter(|(_, had, _)| *had == ids) {
            Some((mark, ..)) => mark.clone(),
            None => currents_core::b64u(&currents_core::random_bytes::<12>()),
        };
        self.0.insert(*peer, (mark.clone(), ids, at));
        mark
    }

    pub fn keep_only(&mut self, member: impl Fn(&PublicKey) -> bool) {
        self.0.retain(|k, _| member(k));
    }
}

/// At the node that asks, for one peer: the mark its records came with. There is none if one of them failed its check,
/// which may pass the next time (a clock, a key event log not here yet): then all are asked for again.
#[derive(Clone, Debug, PartialEq)]
pub struct Had {
    pub mark: String,
    /// Records were left out because they are of nobody this node knew: a digest of whom it knew (`known`). Once it
    /// knows others, all are asked for again.
    pub unknown: Option<[u8; 32]>,
    /// `Store::kems_dropped` before the first of these records came. Once it differs, all are asked for again.
    pub dropped: u64,
}

/// A digest of a set of keys.
pub fn known(keys: &HashSet<PublicKey>) -> [u8; 32] {
    let mut keys: Vec<_> = keys.iter().collect();
    keys.sort_unstable();
    let mut h = blake3::Hasher::new();
    keys.iter().for_each(|k| { h.update(*k); });
    h.finalize().into()
}
