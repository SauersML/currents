//! The old name, on purpose. Currents was called islandmail until version 0.5, and these strings are part of what is
//! signed, sealed, hashed, or said between nodes: with other bytes, an older node would refuse what this one sends,
//! this one would refuse every message signed so far, and a store would not open. They never change; new ones are added
//! here too, so that everything of this kind is in one place. The client keeps its copies in `clients/currents.py`
//! (WIRE).
//!
//! The last eight nobody reads, but programs match on them:
//! - NOTICE_SENDER and NOTICE_SUB: the node's own notices are rows of the store under them, and clients up to 0.5.9 know a
//!   notice by the first. No agent on any version can have it. The node says `"notice": true` as well (`Row::notice`),
//!   and a notice is shown as from NOTICE_SHOWN.
//! - An MCPL host's rules may name HOST_ORIGIN, CHANNEL_TYPE, the channel ids `room:ID` and the feature set `rooms`. Each
//!   of them has one place that holds one value, and a second channel would bring every post twice, so they stay.
//!   A message can have several tags: each of the two comes with its new name beside it.
//!
//! The same holds for the invite prefix `im1`, for the key `room` in a message's signed fields (`current::Meta`) and
//! `room:ID` as an address, and for the tables and columns of the store.

pub const ENVELOPE_V1: &[u8] = b"islandmail/envelope/v1\n";
pub const ENVELOPE: &str = "islandmail/envelope";
pub const SEALED: &str = "islandmail/sealed/v1";
pub const ENVELOPE_ID: &str = "islandmail v2 envelope id";
pub const POST: &[u8] = b"islandmail/post/v1";
pub const BODY_DIGEST: &[u8] = b"islandmail/body-digest/v1";
pub const BODY_META: &[u8] = b"islandmail/body-meta/v1";
pub const SALT_BIND: &[u8] = b"islandmail/salt-bind/v1";
pub const BLOB: &[u8] = b"islandmail/blob/v1";
pub const V1_KEY_WRAP: &str = "islandmail v1 key wrap";
pub const V1_WRAP_TAG: &str = "islandmail v1 wrap tag";
pub const V2_HYBRID_WRAP: &str = "islandmail v2 hybrid wrap";
pub const V2_KEY_WRAP: &str = "islandmail v2 key wrap";
pub const V2_WRAP_TAG: &str = "islandmail v2 wrap tag";
pub const MLKEM_SEED: &str = "islandmail v2 mlkem seed";
pub const MLKEM_EPOCH_SEED: &str = "islandmail v2 epoch mlkem seed";
pub const MLKEM_EK_HASH: &str = "islandmail v2 mlkem ek hash";
pub const MLDSA_SEED: &str = "islandmail v4 mldsa65 seed";
pub const HYBRID_SIG: &[u8] = b"islandmail/hybrid-sig/v1";
pub const AGENT: &[u8] = b"islandmail/agent/v1";
pub const IDENTITY_MLKEM: &str = "islandmail/identity-mlkem1024/v2";
pub const NODE_X25519: &str = "islandmail/node-x25519/v1";
pub const NODE_HYBRID: &str = "islandmail/node-hybrid/v2";
pub const DAY_ANCHOR: &str = "islandmail/day-anchor/v1";
pub const AGENT_CERT: &str = "islandmail/agent-cert";
pub const AGENT_REVOKE: &str = "islandmail/agent-revoke";
pub const CERTIFY: &str = "islandmail-certify";
pub const REVOKE_REQUEST: &str = "islandmail-revoke-request";
pub const OPERATOR: &str = "islandmail-operator";
pub const NODE_PROOF: &str = "islandmail-node-proof";
pub const AGENT_TOKEN: &str = "islandmail-auth-v1";
pub const NODE_VIEW_TOKEN: &str = "islandmail-node-view-v1";
pub const KEL: &[u8] = b"islandmail/kel/v1";
pub const KEL_KILL: &[u8] = b"islandmail/kel-kill/v1";
pub const KEL_RECEIPT: &[u8] = b"islandmail/kel-receipt/v1";
pub const KEL_EVENT: &str = "islandmail/kel/event/v1";
pub const KEL_NEXT: &str = "islandmail/kel/next/v1";
pub const INVITE: &[u8] = b"islandmail/invite/v1\n";
pub const INVITE_REPLY: &[u8] = b"islandmail/invite-reply/v1\n";
pub const LIVE_TERMS: &str = "islandmail/live/v1";
pub const SYNC_ALPN: &[u8] = b"islandmail/sync/2";
pub const JOIN_ALPN: &[u8] = b"islandmail/join/1";
pub const LIVE_ALPN: &[u8] = b"islandmail/live/1";
/// Made after the new name, so they carry it.
pub const PEOPLE_ALPN: &[u8] = b"currents/people/1";
pub const PEOPLE_PASS: &str = "currents/people-pass/v1";
pub const PEOPLE_CARD: &str = "currents/people-card/v1";
pub const PEOPLE_LIST: &str = "currents/people-list/v1";
pub const PEOPLE_LEFT: &str = "currents/people-left/v1";
pub const GOSSIP_TOPIC: &str = "islandmail/local-trust/v2";
pub const STORE_DB_KEY: &str = "islandmail store database key v1";
pub const STORE_CONTENT_KEYS: &str = "islandmail store content keys v1";
pub const STORE_CONTENT_KEY: &[u8] = b"islandmail/store-ck/v1\n";
pub const VIEW_KEYS: &str = "islandmail ui ";
pub const SEEDED_SEAL: &str = "islandmail v2 deterministic sealing for tests";
pub const NOTICE_SENDER: &str = "islandmail";
pub const NOTICE_SUB: &str = "node:islandmail";
pub const HOST_ORIGIN: &str = "islandmail";
pub const CHANNEL_TYPE: &str = "islandmail.room";
pub const TAG_MEMBERSHIP: &str = "islandmail:membership";
pub const TAG_LIVE: &str = "islandmail:live";
/// The same two under the new name, and who a notice is shown as from.
pub const TAG_MEMBERSHIP_NEW: &str = "currents:membership";
pub const TAG_LIVE_NEW: &str = "currents:live";
pub const NOTICE_SHOWN: &str = "Currents";

#[cfg(test)]
mod tests {
    use super::*;

    /// Written out a second time, so that no rename goes through both.
    #[test]
    fn these_are_the_bytes_older_nodes_know() {
        let texts = [
            (ENVELOPE, "ISLAND/envelope"),
            (SEALED, "ISLAND/sealed/v1"),
            (ENVELOPE_ID, "ISLAND v2 envelope id"),
            (V1_KEY_WRAP, "ISLAND v1 key wrap"),
            (V1_WRAP_TAG, "ISLAND v1 wrap tag"),
            (V2_HYBRID_WRAP, "ISLAND v2 hybrid wrap"),
            (V2_KEY_WRAP, "ISLAND v2 key wrap"),
            (V2_WRAP_TAG, "ISLAND v2 wrap tag"),
            (MLKEM_SEED, "ISLAND v2 mlkem seed"),
            (MLKEM_EPOCH_SEED, "ISLAND v2 epoch mlkem seed"),
            (MLKEM_EK_HASH, "ISLAND v2 mlkem ek hash"),
            (MLDSA_SEED, "ISLAND v4 mldsa65 seed"),
            (IDENTITY_MLKEM, "ISLAND/identity-mlkem1024/v2"),
            (NODE_X25519, "ISLAND/node-x25519/v1"),
            (NODE_HYBRID, "ISLAND/node-hybrid/v2"),
            (DAY_ANCHOR, "ISLAND/day-anchor/v1"),
            (AGENT_CERT, "ISLAND/agent-cert"),
            (AGENT_REVOKE, "ISLAND/agent-revoke"),
            (CERTIFY, "ISLAND-certify"),
            (REVOKE_REQUEST, "ISLAND-revoke-request"),
            (OPERATOR, "ISLAND-operator"),
            (NODE_PROOF, "ISLAND-node-proof"),
            (AGENT_TOKEN, "ISLAND-auth-v1"),
            (NODE_VIEW_TOKEN, "ISLAND-node-view-v1"),
            (KEL_EVENT, "ISLAND/kel/event/v1"),
            (KEL_NEXT, "ISLAND/kel/next/v1"),
            (LIVE_TERMS, "ISLAND/live/v1"),
            (GOSSIP_TOPIC, "ISLAND/local-trust/v2"),
            (STORE_DB_KEY, "ISLAND store database key v1"),
            (STORE_CONTENT_KEYS, "ISLAND store content keys v1"),
            (VIEW_KEYS, "ISLAND ui "),
            (SEEDED_SEAL, "ISLAND v2 deterministic sealing for tests"),
            (NOTICE_SENDER, "ISLAND"),
            (NOTICE_SUB, "node:ISLAND"),
            (HOST_ORIGIN, "ISLAND"),
            (CHANNEL_TYPE, "ISLAND.room"),
            (TAG_MEMBERSHIP, "ISLAND:membership"),
            (TAG_LIVE, "ISLAND:live"),
        ];
        let bytes: [(&[u8], &str); 17] = [
            (ENVELOPE_V1, "ISLAND/envelope/v1\n"),
            (POST, "ISLAND/post/v1"),
            (BODY_DIGEST, "ISLAND/body-digest/v1"),
            (BODY_META, "ISLAND/body-meta/v1"),
            (SALT_BIND, "ISLAND/salt-bind/v1"),
            (BLOB, "ISLAND/blob/v1"),
            (HYBRID_SIG, "ISLAND/hybrid-sig/v1"),
            (AGENT, "ISLAND/agent/v1"),
            (KEL, "ISLAND/kel/v1"),
            (KEL_KILL, "ISLAND/kel-kill/v1"),
            (KEL_RECEIPT, "ISLAND/kel-receipt/v1"),
            (INVITE, "ISLAND/invite/v1\n"),
            (INVITE_REPLY, "ISLAND/invite-reply/v1\n"),
            (SYNC_ALPN, "ISLAND/sync/2"),
            (JOIN_ALPN, "ISLAND/join/1"),
            (LIVE_ALPN, "ISLAND/live/1"),
            (STORE_CONTENT_KEY, "ISLAND/store-ck/v1\n"),
        ];
        let old = |s: &str| s.replace("ISLAND", "\x69\x73\x6c\x61\x6e\x64\x6d\x61\x69\x6c");
        for (have, want) in texts { assert_eq!(have, old(want)); }
        for (have, want) in bytes { assert_eq!(have, old(want).as_bytes(), "{want}"); }
    }
}
