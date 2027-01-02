//! Authenticated direct-peer replication. Gossip announces envelopes and periodic sync reconciles
//! envelope IDs and referenced attachment blobs between locally trusted peers.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use bytes::Bytes;
use futures::StreamExt;
use iroh::address_lookup::memory::MemoryLookup;
use iroh::endpoint::{presets, AfterHandshakeOutcome, BeforeConnectOutcome, ConnectOptions, Connection, EndpointHooks, WeakConnectionHandle};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMap, RelayMode, RelayUrl, SecretKey};
use iroh_gossip::api::{Event, GossipSender};
use iroh_gossip::net::{Gossip, GOSSIP_ALPN};
use iroh_gossip::proto::{HyparviewConfig, TopicId};
use currents_core::keys::{fmt_key, parse_key, PublicKey};
use currents_core::Envelope;
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, mpsc};
use tokio::task::block_in_place;

use crate::config::Config;
use crate::key_records::{self, Had};
use crate::node::{Node, OneCopy};

pub const SYNC_ALPN: &[u8] = currents_core::versions::SYNC;
/// The one protocol a key that is not on the trust file may use: present a reply to this node's invite (invite.rs).
pub const JOIN_ALPN: &[u8] = currents_core::wire::JOIN_ALPN;
/// The other one: finding people of a current this node is in, and asking them (people.rs).
pub const PEOPLE_ALPN: &[u8] = currents_core::wire::PEOPLE_ALPN;
const MAX_GOSSIP: usize = 1 << 20;
/// HyParView neighbour slots. iroh-gossip's default of 5 is below our networks' node counts, and every periodic join
/// from a node outside a full view evicts a random neighbour, which rejoins and evicts another: neighbours flap. Above
/// the node count none is evicted; larger networks keep partial views. Local only: no message carries these sizes.
const ACTIVE_VIEW: usize = 32;
const PASSIVE_VIEW: usize = 64;
const MAX_REQ: usize = 1 << 20;
/// Large enough for a `blob` answer: an encrypted attachment (MAX_FILE + 40 bytes) in base64 inside JSON.
const MAX_RESP: usize = 4 * currents_core::crypto::blob_len(crate::node::MAX_FILE).div_ceil(3) + (1 << 20);
const IDS_PER_GET: usize = 200;
/// Most identity ML-KEM key records taken from one sync answer.
const MAX_KEMS: usize = 4096;
/// Most relayed node hybrid records one sync answer carries (one per member node).
const MAX_HYBRID_KEYS: usize = 1000;
/// A `get` answer stops adding envelopes past this many bytes (it always carries at least one), so it stays under
/// 64 MiB even when every envelope is near the size limit (200 of those are ~110 MiB); the asker requests the rest.
const GET_BUDGET: usize = 32 << 20;
/// A sync stores what it fetched once it has all of it, oldest first, or in parts when that is more than this many
/// bytes or takes longer than this: a long backlog, or a thin link, then brings the newest days' mail first, and a
/// session cut off is not all for nothing.
const HOLD_BYTES: usize = 64 << 20;
const HOLD_TIME: Duration = Duration::from_secs(60);
/// Most concurrent outbound `Req::Pull` hint dials at once, so a burst on a hub with hundreds of scoped guests
/// does not open hundreds of simultaneous connections.
const MAX_PULL_SENDS: usize = 16;

/// Clears a peer from the in-flight pull-hint set when its task ends or panics.
struct BusyGuard(Arc<std::sync::Mutex<std::collections::BTreeSet<[u8; 32]>>>, [u8; 32]);

impl Drop for BusyGuard {
    fn drop(&mut self) {
        let _ = self.0.lock().map(|mut b| b.remove(&self.1));
    }
}

/// Peers to offer to gossip: full member nodes only. Scoped peers (and nodes whose guest this one is) are refused at
/// `MemberGate`, so offering them to gossip only makes HyParView dial and drop them on every sync round.
fn gossip_peers(node: &Node, peers: &[EndpointId]) -> Vec<EndpointId> {
    let members = node.members.read().unwrap();
    let accepts_pull = node.accepts_pull.lock().unwrap();
    peers.iter().copied().filter(|p| !members.is_scoped(p.as_bytes()) && !accepts_pull.contains(p.as_bytes())).collect()
}
/// A `Compared` day is compared anew after this: a peer whose `relay_days` changed lists more, and no hash shows it.
const COMPARED_FOR: Duration = Duration::from_secs(6 * 3600);
/// Most ids kept in `Compared` for one peer, which names the days and the ids; a day counts as at least one.
const COMPARED_IDS: usize = 100_000;
/// Most days a sync goes by, the newest (`newest_days`). No letter is taken in that is dated ahead, so those of the last ten
/// years are always among them, whatever dates others give their letters.
const MAX_SYNC_DAYS: usize = 4000;
/// Most `Ids` pages fetched from a peer in one sync session (512 * 200 = 102,400 ids; the next one goes on there, `Look`).
const MAX_ID_PAGES: usize = 512;
/// Most `Req::Pull` hints from one peer that are followed at once per `PULL_WINDOW`. Of those beyond that, one is followed each
/// `PULL_LATE`: a flood costs no more than this, and a letter needn't wait for the next periodic sync.
const MAX_PULL_HINTS: usize = 12;
const PULL_WINDOW: Duration = Duration::from_secs(60);
const PULL_LATE: Duration = Duration::from_secs(5);
/// How long after a peer took a hint of this node it gets another one for the same, in `sync_now`.
const PULL_AGAIN: Duration = Duration::from_secs(3);
/// Most hints per `PULL_WINDOW` that a peer gets for receipts alone: half of those it follows at once, so that letters find room.
/// Receipts beyond that wait for its next sync.
const MAX_RECEIPT_HINTS: usize = MAX_PULL_HINTS / 2;
/// Receipts are collected for so long before such a hint: letters that arrive in one moment cost one.
const RECEIPTS_GATHER: Duration = Duration::from_millis(1500);

/// Only the receipt timer is stopped. The two endpoints and their network timeouts keep running.
#[cfg(test)]
#[derive(Debug)]
struct ReceiptClock {
    now: tokio::sync::watch::Sender<tokio::time::Instant>,
    queued: AtomicU64,
    gathered: AtomicU64,
}

/// By peer: when hints were followed at once, and when the one that waits is due.
#[derive(Debug, Default)]
pub(crate) struct PullBudget(HashMap<[u8; 32], Vec<std::time::Instant>>, HashMap<[u8; 32], std::time::Instant>);

impl PullBudget {
    pub(crate) fn allow(&mut self, peer: [u8; 32], now: std::time::Instant) -> bool {
        let seen = self.0.entry(peer).or_default();
        seen.retain(|t| now.saturating_duration_since(*t) < PULL_WINDOW);
        if seen.len() >= MAX_PULL_HINTS { return false; }
        seen.push(now);
        self.1.remove(&peer);
        true
    }

    /// A hint that came too soon waits. False: one waits already, and this one with it.
    fn wait(&mut self, peer: [u8; 32], now: std::time::Instant) -> bool {
        if self.1.contains_key(&peer) { return false; }
        self.1.insert(peer, now + PULL_LATE);
        true
    }

    /// Those whose hint has waited long enough; and when the next one has.
    fn due(&mut self, now: std::time::Instant) -> (Vec<[u8; 32]>, Option<std::time::Instant>) {
        let due: Vec<_> = self.1.iter().filter(|(_, at)| **at <= now).map(|(k, _)| *k).collect();
        self.1.retain(|_, at| *at > now);
        (due, self.1.values().min().copied())
    }

    pub(crate) fn retain(&mut self, keep: impl Fn(&[u8; 32]) -> bool) {
        self.0.retain(|k, _| keep(k));
        self.1.retain(|k, _| keep(k));
    }
}
/// Most KEL pages fetched in one sync session; larger logs resume from the saved rowid watermark on the next sync.
const MAX_KEL_PAGES: usize = 64;
#[derive(Serialize, Deserialize, Debug)]
#[serde(rename_all = "lowercase")]
enum Req {
    /// A hint to pull from the authenticated caller. No mail or address in the hint.
    Pull,
    Days,
    Ids { day: String, after: String },
    Get { ids: Vec<String> },
    Blob { id: String },
    /// Every certificate and revocation the peer holds (synced before envelopes, which may need them).
    Certs,
    /// `certs` without the key records given under `mark` (`key_records`). Only to a peer that sent one.
    CertsSince { mark: String },
    CertsFor { issuer: String },
    /// For each (day, `anchor::digest` of the asker's anchors for it), at most ANCHOR_DAYS_PER_REQ: every anchor held
    /// for the days where the digest differs. Sent only to full peers that set `day_anchors`.
    Anchors { days: Vec<(String, String)> },
    /// A page of a settled day's anchored id set (`Store::anchored_ids`), to prove a fixed day. Only to full
    /// `day_anchors` peers.
    DayIds { day: String, after: String },
    /// The receipts the peer holds for this node, having taken `ack` (message, agent, kind) from its last answer.
    /// With `since`, the mark `seen` of an earlier answer: also whether that still holds (`same`), and the asker answers
    /// questions on this connection from now on (`Lines`).
    Receipts { ack: Vec<crate::store::ReceiptKey>, #[serde(default, skip_serializing_if = "Option::is_none")] since: Option<String> },
    /// Key event log objects after a position from an earlier answer (only peers that sent `kel_more` are asked).
    Kel { after: i64 },
    /// From a node whose folder was put back from an earlier copy (`put_back`), to peers that name "gives_changes": the ids of the
    /// changes of private currents that were sealed to it, after a position from an earlier answer.
    Changes { after: i64 },
    /// The content keys of some of these.
    ChangeKeys { ids: Vec<String> },
}

const ANCHOR_DAYS_PER_REQ: usize = 16;

#[derive(Serialize, Deserialize, Debug, Default)]
struct Resp {
    #[serde(default)]
    days: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    encryption_key: Option<currents_core::node_key::NodeEncryptionKey>,
    /// For `certs`: this node's current hybrid (X25519 + ML-KEM-1024) encryption key, for envelope v2.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hybrid_key: Option<currents_core::node_key::NodeHybridKey>,
    /// For `certs`: the ML-KEM keys of this node's identity and the agent identities it holds, each signed by that
    /// identity (envelope v2 wraps to them where v1 wraps to the identity's X25519 key).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    kems: Vec<currents_core::kem::IdentityKem>,
    /// For `certs`: other nodes' current hybrid records this node holds, each signed by its node, so a writer wraps to
    /// a reader node's epoch key (forward secrecy) even when the two do not sync directly.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    hybrid_keys: Vec<currents_core::node_key::NodeHybridKey>,
    /// For `certs`: stands for the key records above and those left out (`key_records`). Older nodes skip the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    keys_mark: Option<String>,
    /// For `certs`, between an inviting node and its guest: stands for all this node would give the asker now (`seen_by`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    seen: Option<String>,
    /// For `receipts` with `since`: nothing has changed since that mark, so the rest of a sync would bring nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    same: Option<bool>,
    #[serde(default)]
    ids: Vec<String>,
    #[serde(default)]
    envelopes: Vec<String>,
    #[serde(default)]
    blob: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    certs: Vec<currents_core::Cert>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    revocations: Vec<currents_core::Revocation>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    more_trust: bool,
    /// For `certs` and `kel`: key event log objects (events, receipts, kills; base64url), in the order the peer took
    /// them, from `kel_after` on. Older nodes skip the field and never ask for more.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    kel: Vec<String>,
    /// More objects follow from this position (ask with `kel`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kel_more: Option<i64>,
    /// For `certs`: the last key records of the asker itself that this node has, so that it sees if it lacks a key (`put_back`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    yours: Vec<currents_core::node_key::NodeHybridKey>,
    /// For `changes`: (whether these are all there are, whether two computers use the asker's key).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    whole: Option<(bool, bool)>,
    /// For `changes`: more follow after this position.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    changes_more: Option<i64>,
    /// When these changes were looked up, by the clock of the node that gives them (ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    changes_at: Option<i64>,
    /// The currents among them of which the peer doesn't know for sure who is in them: it was out of touch there itself (`away`).
    /// Sent also when there are none: without it the peer has a version that doesn't say so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    changes_unsure: Option<Vec<String>>,
    /// For `changekeys`: (id, content key).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    change_keys: Vec<(String, String)>,
    /// For `get`: how many of the requested ids this answer covers (the rest did not fit; ask again for them).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    taken: Option<usize>,
    /// For `certs`: what this node does that its peers must know, by name (`CAPS`). A new one is a new name, not a
    /// new field. Builds before the list sent one boolean each (the three below), sent and read only until v1
    /// closes, which cuts those builds off anyway (`Resp::can`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    caps: Vec<String>,
    /// For `certs`, to a guest's node: its letters that were refused here because it may not write to anyone they were
    /// for (`guest`). Older nodes skip the field.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    turned_away: Vec<String>,
    /// For `certs`: letters the asker wrote that were refused here because their sender does not count, and why
    /// (`refusals`). Older nodes skip the field.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    refused: BTreeMap<String, String>,
    /// For `certs`: the names this node takes from the asker's (`Node::known_as`). Older nodes don't say.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    known_as: Vec<String>,
    /// For `certs`: the relays this node uses (`note_relays`). Older nodes don't say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    relays: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    receipts: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    day_anchors: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    anchors: Vec<currents_core::anchor::Anchor>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    fetches_receipts: bool,
    /// For `receipts`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    held: Vec<crate::store::HeldReceipt>,
    /// For `certs`: the lists of people this node has that the peer is in too, and their versions (people.rs).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    people: BTreeMap<String, u64>,
    /// For `receipts`: filler bringing every answer to RECEIPTS_ANSWER bytes.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pad: String,
}

/// The TLS key exchange peer connections use: hybrid X25519 + ML-KEM-768 (post-quantum), so recorded peer traffic
/// stays sealed against a future quantum computer or a break of X25519 alone. Offered first, so two nodes of this
/// release always agree on it; a classical peer (an older node) is accepted with a warning unless `pq_transport_only`.
pub const PEER_KEY_EXCHANGE: rustls::NamedGroup = rustls::NamedGroup::X25519MLKEM768;

/// TLS for iroh: aws-lc-rs, hybrid group first. The classical groups after it are offered only so TLS to relay and
/// DNS-over-HTTPS servers (which iroh runs with this same provider) works with servers that lack ML-KEM; those carry
/// no peer plaintext (peer QUIC through a relay is end-to-end encrypted). `PostQuantumGate` watches (or, strict,
/// holds) every peer connection to PEER_KEY_EXCHANGE.
pub fn crypto_provider() -> Arc<rustls::crypto::CryptoProvider> {
    use rustls::crypto::aws_lc_rs::{default_provider, kx_group};
    Arc::new(rustls::crypto::CryptoProvider {
        kx_groups: vec![kx_group::X25519MLKEM768, kx_group::X25519, kx_group::SECP256R1, kx_group::SECP384R1],
        ..default_provider()
    })
}

/// Every endpoint this node binds: the provider above and the post-quantum gate (`strict`: config
/// `pq_transport_only`, refuse classical peers; otherwise accept them with a warning). The way to the relays,
/// perhaps through a web proxy, is `Ways::build`'s: in a sandbox whose only way out is such a proxy (many cloud agent
/// workspaces), that is the only way the node meets a relay and so any other node.
/// `system_certs`: config `system_certificates` (relay_tls.rs).
pub fn endpoint_builder(strict: bool, system_certs: bool) -> iroh::endpoint::Builder {
    Endpoint::builder(presets::Minimal).crypto_provider(crypto_provider())
        .ca_tls_config(crate::relay_tls::config(system_certs))
        .hooks(PostQuantumGate { strict, warned: Default::default() })
}

/// The key exchange group a connection's TLS handshake negotiated.
pub fn key_exchange(conn: &Connection) -> Option<rustls::NamedGroup> {
    conn.handshake_data()?.downcast::<noq_proto::crypto::rustls::HandshakeData>().ok()?.negotiated_key_exchange_group
}

/// Every peer connection, both directions and every protocol (join too), whose handshake did not use
/// PEER_KEY_EXCHANGE (a node built before it: ring, classical only): strict, it is closed with a reason that says to
/// upgrade; otherwise it is accepted, so a network can move to this release one node at a time. The log names the peer
/// either way, once an hour, and MAX_WARNED peers at most: any key gets this far.
#[derive(Debug, Clone)]
struct PostQuantumGate {
    strict: bool,
    warned: Arc<std::sync::Mutex<std::collections::HashMap<EndpointId, std::time::Instant>>>,
}

const MAX_WARNED: usize = 1000;

/// Close code for a peer whose TLS key exchange was not post-quantum (HTTP's "426 Upgrade Required").
const NOT_POST_QUANTUM: u32 = 426;

impl PostQuantumGate {
    /// Whether the log names `peer` now.
    fn first(&self, peer: EndpointId) -> bool {
        let old = |t: &std::time::Instant| t.elapsed() > Duration::from_secs(3600);
        let mut w = self.warned.lock().unwrap();
        if w.get(&peer).is_some_and(|t| !old(t)) { return false; }
        if w.len() >= MAX_WARNED { w.retain(|_, t| !old(t)); }
        if w.len() >= MAX_WARNED { return false; }
        w.insert(peer, std::time::Instant::now());
        true
    }
}

impl EndpointHooks for PostQuantumGate {
    async fn after_handshake<'a>(&'a self, conn: &'a Connection) -> AfterHandshakeOutcome {
        match key_exchange(conn) {
            Some(PEER_KEY_EXCHANGE) => AfterHandshakeOutcome::accept(),
            group if !self.strict => {
                let peer = conn.remote_id();
                if self.first(peer) {
                    tracing::warn!("connection with {} uses classical TLS key exchange ({group:?}), not post-quantum: \
                                    an older currents-node; upgrade it (pq_transport_only refuses such peers)",
                                   peer.fmt_short());
                }
                AfterHandshakeOutcome::accept()
            }
            group => {
                if self.first(conn.remote_id()) {
                    tracing::info!("refused connection with {} over {group:?}: not post-quantum (an older currents-node?)",
                                   conn.remote_id().fmt_short());
                }
                AfterHandshakeOutcome::Reject {
                    error_code: NOT_POST_QUANTUM.into(),
                    reason: b"post-quantum TLS key exchange (X25519MLKEM768) required: upgrade currents-node".to_vec(),
                }
            }
        }
    }
}

/// Rejects every connection (both directions) from or to a key that is not a node on the current member list, and
/// keeps weak handles of the ones it accepts so a node removed from the list later loses them too (the check alone
/// runs only at the handshake: a removed node's open gossip connection would keep receiving every envelope).
#[derive(Debug, Clone)]
struct MemberGate {
    node: Arc<Node>,
    open: Arc<std::sync::Mutex<Vec<WeakConnectionHandle>>>,
    /// Non-member keys already logged at info (later attempts are debug): a peer whose own trust file lists this node
    /// keeps dialing, which is routine (README) and would otherwise fill the log.
    refused: Arc<std::sync::Mutex<std::collections::HashSet<EndpointId>>>,
}

impl MemberGate {
    /// Closes every open connection whose peer is no longer a node on the current list. Returns how many.
    fn close_removed(&self) -> usize {
        let members = self.node.members.read().unwrap().clone();
        let mut closed = 0;
        self.open.lock().unwrap().retain(|w| match w.upgrade() {
            None => false,
            Some(c) if members.is_node(c.remote_id().as_bytes())
                && !(c.alpn() == GOSSIP_ALPN && members.is_scoped(c.remote_id().as_bytes())) => true,
            // Still a member, now scoped: only its gossip goes; its sync connections stay.
            Some(c) if members.is_node(c.remote_id().as_bytes()) => {
                tracing::info!("closing gossip to scoped node {} (sync only)", c.remote_id().fmt_short());
                c.close(403u32.into(), b"scoped node: sync only");
                closed += 1;
                false
            }
            Some(c) => {
                tracing::warn!("closing connection to {}: no longer on the member list", c.remote_id().fmt_short());
                c.close(403u32.into(), b"removed from the member list");
                closed += 1;
                false
            }
        });
        closed
    }
}

impl EndpointHooks for MemberGate {
    async fn before_connect<'a>(&'a self, addr: &'a EndpointAddr, alpn: &'a [u8]) -> BeforeConnectOutcome {
        let members = self.node.members.read().unwrap();
        // A scoped node gets no gossip: gossip carries every envelope and certificate to every neighbour.
        // Nor does the node whose guest this one is take any: it said so in the last sync, and refuses after a whole handshake.
        if alpn == GOSSIP_ALPN && (members.is_scoped(addr.id.as_bytes()) || self.node.accepts_pull.lock().unwrap().contains(addr.id.as_bytes())) {
            return BeforeConnectOutcome::Reject;
        }
        if alpn == JOIN_ALPN || alpn == PEOPLE_ALPN || members.is_node(addr.id.as_bytes()) {
            BeforeConnectOutcome::Accept
        } else {
            BeforeConnectOutcome::Reject
        }
    }

    async fn after_handshake<'a>(&'a self, conn: &'a Connection) -> AfterHandshakeOutcome {
        let id = conn.remote_id();
        if conn.alpn() == JOIN_ALPN || conn.alpn() == PEOPLE_ALPN {
            // Not kept in `open`: JoinProto and PeopleProto answer one request and close.
            return AfterHandshakeOutcome::accept();
        }
        let members = self.node.members.read().unwrap();
        if conn.alpn() == GOSSIP_ALPN && members.is_scoped(id.as_bytes()) {
            tracing::debug!("refused gossip from scoped node {}", id.fmt_short());
            return AfterHandshakeOutcome::Reject { error_code: 403u32.into(), reason: b"scoped node: sync only".to_vec() };
        }
        if members.is_node(id.as_bytes()) {
            let mut open = self.open.lock().unwrap();
            open.retain(|w| w.upgrade().is_some());
            open.push(conn.weak_handle());
            AfterHandshakeOutcome::accept()
        } else {
            let mut seen = self.refused.lock().unwrap();
            if seen.len() < 10_000 && seen.insert(id) {
                tracing::info!("refused connection from non-member {} (later ones at debug)", id.fmt_short());
            } else {
                tracing::debug!("refused connection from non-member {}", id.fmt_short());
            }
            AfterHandshakeOutcome::Reject { error_code: 403u32.into(), reason: b"not a member node".to_vec() }
        }
    }
}

/// JOIN_ALPN: one request of at most MAX_JOIN_REQUEST bytes within JOIN_READ, one answer, then the connection closes.
/// Any key may open such a connection, and keys cost nothing. So one that has not shown an open invite of this node
/// has a place among MAX_STRANGERS only, and loses it to a newer one when its node, its address or all of them have
/// too many: a join sends its request at once, so this hits those that hold a connection and say nothing. One that has
/// shown an open invite waits its turn, for JOIN_QUEUE at most; the owner's invites are the limit there.
#[derive(Debug, Clone)]
struct JoinProto {
    node: Arc<Node>,
    strangers: Arc<std::sync::Mutex<Vec<Stranger>>>,
    /// The invites (nonces) whose joins wait or are being answered.
    waiting: Arc<std::sync::Mutex<Vec<[u8; 16]>>>,
    /// One at a time: each edits the trust file, under one lock anyway.
    turn: Arc<tokio::sync::Semaphore>,
    /// Requests looked at, and requests without an open invite refused, at a time: however many strangers ask, the
    /// store and the joins with an invite are not kept busy by them.
    looks: Arc<tokio::sync::Semaphore>,
    refusals: Arc<tokio::sync::Semaphore>,
}

/// A join connection that has not shown an open invite.
#[derive(Debug, Clone)]
struct Stranger {
    conn: Connection,
    node: [u8; 32],
    address: Option<String>,
}

const JOIN_READ: Duration = Duration::from_secs(10);
/// Below the 60 s a joining node waits, so that one from before v0.5.3 hears why.
const JOIN_QUEUE: Duration = Duration::from_secs(45);
const MAX_STRANGERS: usize = 256;
const MAX_STRANGERS_PER_ADDRESS: usize = 128;
const MAX_STRANGERS_PER_NODE: usize = 4;
const MAX_JOINS: usize = 512;
/// Two, for a node that tries again while its first connection, cut off, is not yet known to be gone.
const MAX_JOINS_PER_INVITE: usize = 2;
/// The close code of a join there is no place for now (HTTP's "429 Too Many Requests").
const JOIN_BUSY: u32 = 429;

/// Where a direct connection comes from: its IPv4 address or IPv6 /64 (what one host is given).
/// Relayed connections share the relay's address across unrelated NAT'd peers, so they have none.
fn remote_address(addr: Option<&iroh::TransportAddr>) -> Option<String> {
    match addr {
        Some(iroh::TransportAddr::Ip(a)) => Some(match a.ip().to_canonical() {
            std::net::IpAddr::V6(ip) => format!("{:x?}", &ip.segments()[..4]),
            ip => ip.to_string(),
        }),
        Some(iroh::TransportAddr::Relay(_)) | None => None,
        Some(other) => Some(format!("{other:?}")),
    }
}

fn address_of(conn: &Connection) -> Option<String> {
    let paths = conn.paths();
    let path = paths.iter().find(|p| p.is_selected()).or_else(|| paths.iter().next());
    remote_address(path.as_ref().map(|p| p.remote_addr()))
}

/// Which stranger loses its place when a new one arrives from `node` and `address`, if any.
fn evict_stranger<T>(list: &[T], node: [u8; 32], address: Option<&str>, key: impl Fn(&T) -> ([u8; 32], Option<&str>)) -> Option<usize> {
    let too_many = |max: usize, of: &dyn Fn(&T) -> bool| {
        if list.iter().filter(|s| of(s)).count() < max { None } else { list.iter().position(of) }
    };
    too_many(MAX_STRANGERS_PER_NODE, &|s| key(s).0 == node)
        .or_else(|| address.and_then(|a| too_many(MAX_STRANGERS_PER_ADDRESS, &|s| key(s).1 == Some(a))))
        .or_else(|| too_many(MAX_STRANGERS, &|_| true))
}

/// Takes its entry off a list when dropped.
struct Place<T, F: Fn(&T) -> bool>(Arc<std::sync::Mutex<Vec<T>>>, F);

impl<T, F: Fn(&T) -> bool> Drop for Place<T, F> {
    fn drop(&mut self) {
        let mut list = self.0.lock().unwrap();
        if let Some(i) = list.iter().position(&self.1) { list.remove(i); }
    }
}

/// A slot, unless CONN goes while it waits. The work takes it along, so it is held until that is done, even if the peer
/// has gone meanwhile.
async fn slot(of: &Arc<tokio::sync::Semaphore>, conn: &Connection) -> Result<tokio::sync::OwnedSemaphorePermit> {
    tokio::select! {
        s = of.clone().acquire_owned() => Ok(s?),
        _ = conn.closed() => anyhow::bail!("gone before its turn"),
    }
}

fn join_busy(conn: &Connection) {
    conn.close(JOIN_BUSY.into(), b"too many at once; try again soon");
}

/// A place among the strangers, for which the oldest of too many is closed.
fn among(strangers: &Arc<std::sync::Mutex<Vec<Stranger>>>, conn: &Connection) -> impl Send + use<> {
    let new = Stranger { conn: conn.clone(), node: *conn.remote_id().as_bytes(), address: address_of(conn) };
    let mut list = strangers.lock().unwrap();
    if let Some(i) = evict_stranger(&list, new.node, new.address.as_deref(), |s| (s.node, s.address.as_deref())) {
        join_busy(&list.remove(i).conn);
    }
    list.push(new);
    let id = conn.stable_id();
    Place(strangers.clone(), move |s: &Stranger| s.conn.stable_id() == id)
}

impl JoinProto {
    fn new(node: Arc<Node>) -> Self {
        let slots = |n| Arc::new(tokio::sync::Semaphore::new(n));
        JoinProto { node, strangers: Default::default(), waiting: Default::default(), turn: slots(1), looks: slots(4), refusals: slots(1) }
    }

    /// A place in the queue, unless this invite or all of them have too many.
    fn queue(&self, invite: [u8; 16]) -> Option<impl Send + use<>> {
        let mut list = self.waiting.lock().unwrap();
        if list.len() >= MAX_JOINS || list.iter().filter(|i| **i == invite).count() >= MAX_JOINS_PER_INVITE { return None; }
        list.push(invite);
        Some(Place(self.waiting.clone(), move |i: &[u8; 16]| *i == invite))
    }

    async fn answer(&self, conn: &Connection) -> Result<()> {
        let stranger = among(&self.strangers, conn);
        let peer = *conn.remote_id().as_bytes();
        let (mut send, req) = tokio::time::timeout(JOIN_READ, async {
            let (send, mut recv) = conn.accept_bi().await?;
            anyhow::Ok((send, recv.read_to_end(crate::invite::MAX_JOIN_REQUEST).await?))
        }).await??;
        let (node, asked, look) = (self.node.clone(), req.clone(), slot(&self.looks, conn).await?);
        let invite = tokio::task::spawn_blocking(move || {
            let _look = look;
            crate::invite::open_invite(&node, &peer, &asked)
        }).await?;
        let place;
        let turn;
        if let Some(invite) = invite {
            place = self.queue(invite);
            if place.is_none() { join_busy(conn); return Ok(()); }
            drop(stranger);
            let Ok(t) = tokio::time::timeout(JOIN_QUEUE, slot(&self.turn, conn)).await else { join_busy(conn); return Ok(()) };
            turn = t?;
        } else {
            turn = slot(&self.refusals, conn).await?;
        }
        let node = self.node.clone();
        let resp = tokio::task::spawn_blocking(move || {
            let _turn = turn;
            crate::invite::handshake(&node, &peer, &req)
        }).await?;
        if resp.is_empty() { join_busy(conn); return Ok(()); }
        tokio::time::timeout(JOIN_READ, async {
            send.write_all(&resp).await?;
            send.finish()?;
            conn.closed().await;
            anyhow::Ok(())
        }).await?
    }
}

impl ProtocolHandler for JoinProto {
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        if let Err(e) = self.answer(&conn).await { tracing::debug!("join handshake from {}: {e:#}", conn.remote_id().fmt_short()); }
        conn.close(0u32.into(), b"done");
        Ok(())
    }
}

/// PEOPLE_ALPN: one request, one answer, then the connection closes. A key costs nothing. So one that is not on the trust
/// file has a place among the strangers only until its request is here, and a newer one may push it out, as with a join.
/// Then its pass is checked. Those with one share the long places, and those without have a few of their own, so
/// that neither keeps the others waiting: a first look at a list, an answer or an end comes without a pass.
#[derive(Debug, Clone)]
struct PeopleProto {
    node: Arc<Node>,
    strangers: Arc<std::sync::Mutex<Vec<Stranger>>>,
    /// Keys on the trust file.
    known: Arc<tokio::sync::Semaphore>,
    vouched: Arc<tokio::sync::Semaphore>,
    others: Arc<tokio::sync::Semaphore>,
    /// Passes looked at at a time.
    looks: Arc<tokio::sync::Semaphore>,
    /// The keys that have a place among the vouched.
    long: Arc<std::sync::Mutex<Vec<[u8; 32]>>>,
}

const MAX_LONG_PER_NODE: usize = 4;

impl PeopleProto {
    fn new(node: Arc<Node>) -> Self {
        let slots = |n| Arc::new(tokio::sync::Semaphore::new(n));
        PeopleProto { node, strangers: Default::default(), known: slots(32), vouched: slots(32), others: slots(8), looks: slots(4), long: Default::default() }
    }

    /// Whether `check` finds a pass in what a stranger sent.
    async fn passes(&self, conn: &Connection, check: impl FnOnce(&Node) -> bool + Send + 'static) -> Result<bool> {
        let (node, look) = (self.node.clone(), slot(&self.looks, conn).await?);
        Ok(tokio::task::spawn_blocking(move || { let _look = look; check(&node) }).await?)
    }

    /// A place among those with a pass.
    async fn long(&self, conn: &Connection) -> Result<impl Send + use<>> {
        let peer = *conn.remote_id().as_bytes();
        let mine = {
            let mut list = self.long.lock().unwrap();
            anyhow::ensure!(list.iter().filter(|k| **k == peer).count() < MAX_LONG_PER_NODE, "too many at once from this computer");
            list.push(peer);
            Place(self.long.clone(), move |k: &[u8; 32]| *k == peer)
        };
        Ok((mine, tokio::time::timeout(Duration::from_secs(5), slot(&self.vouched, conn)).await??))
    }

    async fn answer(&self, conn: &Connection) -> Result<()> {
        let peer = *conn.remote_id().as_bytes();
        let known = self.node.members.read().unwrap().is_node(&peer);
        let Ok(own) = known.then(|| self.known.clone().try_acquire_owned()).transpose() else { join_busy(conn); return Ok(()) };
        let mut stranger = (!known).then(|| among(&self.strangers, conn));
        // Not longer: silent connections would hold the places of others.
        let (mut send, mut recv) = tokio::time::timeout(Duration::from_secs(2), conn.accept_bi()).await??;
        let started = tokio::time::Instant::now();
        let (mut req, mut part, mut long, mut other) = (Vec::new(), vec![0; 16 << 10], None, None);
        let mut lines = false;
        // A letter left here for somebody else is up to half a megabyte and may take longer than a word. Only whoever shows
        // a pass in the first line gets that time.
        while let Some(n) = tokio::time::timeout_at(started + Duration::from_secs(if lines { 25 } else { 4 }), recv.read(&mut part)).await?? {
            req.extend_from_slice(&part[..n]);
            if let Some(end) = req.iter().position(|b| *b == b'\n').filter(|_| !lines) {
                let first = req[..end].to_vec();
                anyhow::ensure!(self.passes(conn, move |n| crate::people::may_leave(n, &peer, &first)).await?, "nothing is kept here for a stranger");
                lines = true;
                if !known { long = Some(self.long(conn).await?); }
                stranger = None;
            }
            anyhow::ensure!(req.len() <= if lines || known { crate::people::MAX_REQUEST } else { crate::people::MAX_CALL }, "too long a request");
        }
        if !known && !lines {
            let all = req.clone();
            if self.passes(conn, move |n| crate::people::has_pass(n, &peer, &all)).await? { long = Some(self.long(conn).await?); }
            else { other = Some(tokio::time::timeout(Duration::from_secs(5), slot(&self.others, conn)).await??); }
        }
        drop(stranger);
        let node = self.node.clone();
        let resp = tokio::task::spawn_blocking(move || crate::people::serve(&node, &peer, &req)).await?;
        // Only somebody with a pass or a contact is given much. A whole list is a few hundred kilobytes, letters up to a
        // megabyte. After it the other side closes; one that does not is not waited for.
        let much = resp.len() > 16 << 10;
        tokio::time::timeout(Duration::from_secs(if much { 40 } else { 5 }), async {
            send.write_all(&resp).await?;
            send.finish()?;
            let _ = tokio::time::timeout(Duration::from_secs(if much { 30 } else { 2 }), conn.closed()).await;
            anyhow::Ok(())
        }).await??;
        drop((own, long, other));
        Ok(())
    }
}

impl ProtocolHandler for PeopleProto {
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        if let Err(e) = self.answer(&conn).await { tracing::debug!("people: request from {}: {e:#}", conn.remote_id().fmt_short()); }
        conn.close(0u32.into(), b"done");
        Ok(())
    }
}

/// Why a node gave no answer on PEOPLE_ALPN.
#[derive(Debug)]
pub enum Unreached {
    /// It is there, but its version does not know the protocol.
    Older,
    Failed(String),
}

impl std::fmt::Display for Unreached {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Unreached::Older => write!(f, "its Currents is older than 0.5.4"),
            Unreached::Failed(e) => write!(f, "{e}"),
        }
    }
}

/// One request on PEOPLE_ALPN to node `to`, which need not be on the trust file, and its answer.
pub async fn dial_people(node: &Node, to: &currents_core::NodeEntry, call: &[u8], wait: Duration) -> Result<Vec<u8>, Unreached> {
    let Some(d) = node.dialer.lock().unwrap().clone() else { return Err(Unreached::Failed("the network is not up".into())) };
    let attempt = async {
        let conn = d.connect(to, PEOPLE_ALPN, ConnectOptions::new()).await?;
        let (mut send, mut recv) = conn.open_bi().await?;
        send.write_all(call).await?;
        send.finish()?;
        let resp = recv.read_to_end(crate::people::MAX_ANSWER).await?;
        conn.close(0u32.into(), b"done");
        anyhow::Ok(resp)
    };
    match tokio::time::timeout(wait, attempt).await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => {
            let e = format!("{e:#}");
            // TLS alert 120, no_application_protocol.
            let older = ["application protocol", "known protocol", "error 120", "code 120"].iter().any(|s| e.contains(s));
            // Not E itself: the other side can put words of its own into why it closed the connection.
            tracing::debug!("people: {}: {}", to.key, crate::node::one_line(&e));
            Err(if older { Unreached::Older } else { Unreached::Failed("it can't be reached, or closed the connection".into()) })
        }
        Err(_) => Err(Unreached::Failed(format!("no answer within {} s", wait.as_secs()))),
    }
}

/// How many computers one `currents check` dials, and how long it waits for each.
const CHECK_PEERS: usize = 8;
const CHECK_WAIT: Duration = Duration::from_secs(10);

/// What came of dialling a peer just now.
#[derive(Debug, PartialEq)]
enum Reached {
    Directly,
    Relayed,
    /// It is there and closes the connection: this node is not on its trust file, or no longer.
    Refused,
    No,
}

/// Whether a peer closed the connection because this node is not on its trust file (`MemberGate`).
/// The code is looked for in the text: iroh's own errors leave out the inner one from their list of sources.
fn not_let_in(e: &anyhow::Error) -> bool { format!("{e:#} {e:?}").contains("code 403") }

async fn reach(d: &Dialer, network: &str, peer: EndpointId) -> Reached {
    let tried = tokio::time::timeout(CHECK_WAIT, async {
        // By what the sync loop has written down of its addresses.
        let conn = match d.endpoint.connect(EndpointAddr::new(peer), SYNC_ALPN).await {
            Ok(c) => c,
            Err(e) => return if not_let_in(&e.into()) { Reached::Refused } else { Reached::No },
        };
        // The peer decides after the handshake. Any answer will do, an error of an older version too.
        let asked = call(&conn, network, &Req::Pull).await;
        let refused = asked.as_ref().is_err_and(not_let_in)
            || matches!(conn.close_reason(), Some(iroh::endpoint::ConnectionError::ApplicationClosed(c)) if c.error_code == 403u32.into());
        let paths = conn.paths();
        let direct = paths.iter().find(|p| p.is_selected()).or_else(|| paths.iter().next()).is_some_and(|p| p.is_ip());
        conn.close(0u32.into(), b"done");
        if refused { Reached::Refused } else if direct { Reached::Directly } else { Reached::Relayed }
    }).await;
    tried.unwrap_or(Reached::No)
}

/// Whether the node with KEY is there now and doesn't let this one in any more. False also when it can't be reached.
pub async fn put_out_by(node: &Node, key: &str) -> bool {
    let Some(d) = node.dialer.lock().unwrap().clone() else { return false };
    let network = node.members.read().unwrap().network.clone();
    let Some(id) = parse_key(key).ok().and_then(|k| EndpointId::from_bytes(&k).ok()) else { return false };
    reach(&d, &network, id).await == Reached::Refused
}

/// GET /api/check: whether other computers can be reached now. For the output of `currents check`, which people pass on:
/// numbers only, no name, key or address.
pub async fn check(node: &Node) -> serde_json::Value {
    let _one = node.checking.lock().await; // each dials
    let (network, guests, others) = {
        let (m, me) = (node.members.read().unwrap(), node.seed.public());
        let (guests, others): (Vec<_>, Vec<_>) = m.node_keys().into_iter().filter(|k| *k != me).partition(|k| m.is_scoped(k));
        (m.network.clone(), guests, others)
    };
    // Whoever invited this computer, if somebody did; else those it has invited.
    let invited = others.is_empty();
    let all = if invited { guests } else { others };
    let keys: Vec<String> = all.iter().map(fmt_key).collect();
    let joined = invited || block_in_place(|| crate::invite::joined(node, &keys)).unwrap_or(false);
    let mut out = serde_json::json!({ "joined": joined, "network": "up", "relay": "none", "peers": all.len(), "invited": invited,
                                      "tried": 0, "directly": 0, "relayed": 0, "refused": 0 });
    // A check is safe to share. Keep only the expiry for each affected computer, even while offline.
    let shut = block_in_place(|| node.shut_hosts());
    if !shut.is_empty() {
        out["may_stay_shut"] = serde_json::Value::Array(shut.iter().map(|h| serde_json::json!({ "until": h["until"] })).collect());
    }
    let Some(d) = node.dialer.lock().unwrap().clone() else {
        out["network"] = if all.is_empty() { "resting" } else { "down" }.into();
        return out;
    };
    let mut tries = tokio::task::JoinSet::new();
    for id in all.iter().filter_map(|k| EndpointId::from_bytes(k).ok()).take(CHECK_PEERS) {
        let (d, network) = (d.clone(), network.clone());
        tries.spawn(async move { reach(&d, &network, id).await });
    }
    out["tried"] = tries.len().into();
    let mut n = [0; 3];
    while let Some(r) = tries.join_next().await {
        match r {
            Ok(Reached::Directly) => n[0] += 1,
            Ok(Reached::Relayed) => n[1] += 1,
            Ok(Reached::Refused) => n[2] += 1,
            Ok(Reached::No) | Err(_) => {}
        }
    }
    (out["directly"], out["relayed"], out["refused"]) = (n[0].into(), n[1].into(), n[2].into());
    // After the tries: a node that has just started has had its time to connect to its relay.
    let configured = !relay_entries(&node.members.read().unwrap(), &node.opts.relay).is_empty();
    if configured {
        let home = iroh::Watcher::get(&mut d.endpoint.home_relay_status()).iter().find(|r| r.is_connected()).map(|r| r.url().clone());
        out["relay"] = if home.is_some() { "connected" } else { "unreachable" }.into();
        // Whoever was just reached through a relay shows that one works, also before a home relay is chosen.
        if home.is_some() || n[1] > 0 {
            let proxy = node.net_way.lock().unwrap().proxy();
            if proxy.is_some() { out["proxy"] = true.into(); }
            let relay = home.or_else(|| d.relays.read().unwrap().urls::<Vec<RelayUrl>>().into_iter().next());
            if let Some(r) = relay {
                if crate::relay_tls::opens(&d.endpoint, r, proxy).await { out["relay_opened"] = true.into(); }
            }
        }
    }
    out
}

/// POST /api/sync: fetches now what waits at other computers, and has them fetch what waits here. Answers when that is done, or after
/// WAIT; where one was reached and others are off, soon after the first. Numbers only. TELL: the others hear each second that something
/// waits here; else only if one of them hasn't heard so lately, as after a letter was written, which says it by itself.
/// `told` is how many fetch when they are told and end that so that this node knows it (`says_end`), and `taken` how many of these have the
/// certificates and keys that were here at SINCE. With SINCE it waits for these, else for whoever ends a fetch after this call began.
pub async fn sync_now(node: &Node, wait: Duration, tell: bool, since_ms: Option<i64>) -> serde_json::Value {
    let (began, until) = (currents_core::now_millis(), std::time::Instant::now() + wait);
    // Whoever invited this computer, if somebody did; else those it has invited.
    let all: Vec<PublicKey> = {
        let (m, me) = (node.members.read().unwrap(), node.seed.public());
        let (guests, others): (Vec<_>, Vec<_>) = m.node_keys().into_iter().filter(|k| *k != me).partition(|k| m.is_scoped(k));
        let of = if others.is_empty() { guests } else { others };
        of.into_iter().take(CHECK_PEERS).collect()
    };
    let since = |of: &std::sync::Mutex<HashMap<PublicKey, i64>>| all.iter().filter(|k| of.lock().unwrap().get(*k).is_some_and(|t| *t >= began)).count();
    let (mut first, mut asked) = (None, None::<std::time::Instant>);
    loop {
        let (got, gave) = (since(&node.synced), since(&node.fetched));
        // Those that fetch by themselves when told. The others get letters as they are written.
        let follow: Vec<&PublicKey> = { let accepts = node.accepts_pull.lock().unwrap(); all.iter().filter(|k| accepts.contains(*k)).collect() };
        let (told, taken) = {
            let (says_end, has) = (node.says_end.lock().unwrap(), node.has_certs_of.lock().unwrap());
            let known: Vec<_> = follow.iter().filter(|k| says_end.contains(**k)).collect();
            (known.len(), known.iter().filter(|k| has.get(***k).is_some_and(|t| *t >= since_ms.unwrap_or(began))).count())
        };
        let there = if since_ms.is_some() { taken } else { gave };
        if got > 0 && first.is_none() { (first, asked) = (Some(std::time::Instant::now()), None); }
        let done = got == all.len() && there >= follow.len(); // of the others nothing is known, so they get the time below
        if done || std::time::Instant::now() >= until || first.is_some_and(|t: std::time::Instant| t.elapsed() > Duration::from_secs(4)) {
            let relay = match node.dialer.lock().unwrap().as_ref() {
                _ if relay_entries(&node.members.read().unwrap(), &node.opts.relay).is_empty() => "none",
                Some(d) if iroh::Watcher::get(&mut d.endpoint.home_relay_status()).iter().any(|r| r.is_connected()) => "connected",
                _ => "unreachable",
            };
            return serde_json::json!({ "peers": all.len(), "fetched": got, "gave": gave, "told": told, "taken": taken, "relay": relay });
        }
        if asked.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
            asked = Some(std::time::Instant::now());
            if got < all.len() {
                node.pull.lock().unwrap().extend(all.iter().filter(|k| node.synced.lock().unwrap().get(*k).is_none_or(|t| *t < began)));
                node.pull_due.notify_one();
            }
            let lately = currents_core::now_millis() - PULL_AGAIN.as_millis() as i64;
            let heard = || { let (accepts, heard) = (node.accepts_pull.lock().unwrap(), node.pull_heard.lock().unwrap());
                             all.iter().filter(|k| accepts.contains(*k)).all(|k| heard.get(k).is_some_and(|t| *t > lately)) };
            if there < follow.len() && (tell || !heard()) { node.nudge.notify_one(); }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// What `join` needs to dial an inviting node directly.
#[derive(Debug, Clone)]
pub struct Dialer {
    endpoint: Endpoint,
    lookup: MemoryLookup,
    /// The relays in use, as the sync loop follows them.
    relays: Arc<std::sync::RwLock<RelayMap>>,
    /// When the network was opened.
    since: std::time::Instant,
}

/// Why a join failed, when the trouble is here. The client knows this sentence.
const NO_RELAY: &str = "this computer reaches none of its relays";

/// How long a network just opened gets to reach a relay before that says anything.
const RELAY_TIME: Duration = Duration::from_secs(15);

impl Dialer {
    /// This node has relays and reaches none: the network around it lets nothing through to them, or it is offline.
    pub fn reaches_no_relay(&self) -> bool {
        !self.relays.read().unwrap().is_empty() && self.since.elapsed() >= RELAY_TIME && !self.has_relay()
    }

    fn has_relay(&self) -> bool {
        use iroh::Watcher;
        self.endpoint.home_relay_status().get().iter().any(|s| s.is_connected())
    }

    /// A new connection to the node TO for the protocol ALPN.
    pub async fn connect(&self, to: &currents_core::NodeEntry, alpn: &[u8], how: ConnectOptions) -> Result<Connection> {
        let id = EndpointId::from_bytes(&parse_key(&to.key)?)?;
        self.lookup.set_endpoint_info(addr_of(id, &to.addrs, &self.relays.read().unwrap().urls::<Vec<_>>()));
        Ok(self.endpoint.connect_with_opts(EndpointAddr::new(id), alpn, how).await?.await?)
    }
}

/// How long a join waits for this node's own network.
const JOIN_NET: Duration = Duration::from_secs(30);
/// How long a network that cannot be opened is tried again before a join says why.
const JOIN_FAULT: Duration = Duration::from_secs(5);

/// How often a join is tried again after the connection broke off before the answer came.
const JOIN_CUTS: usize = 3;

/// One try to present `reply` to the inviting node.
enum Try {
    Answered(serde_json::Value),
    /// It has too many joins at once.
    Busy,
    /// It was reached, but the connection ended before the answer came.
    Cut(anyhow::Error),
    Unreachable(anyhow::Error),
}

async fn try_join(d: &Dialer, to: &currents_core::NodeEntry, reply: &str, reached: &std::sync::atomic::AtomicBool) -> Try {
    let conn = match d.connect(to, JOIN_ALPN, ConnectOptions::new()).await {
        Ok(c) => c,
        Err(e) => return Try::Unreachable(e),
    };
    reached.store(true, Relaxed);
    let asked = async {
        let (mut send, mut recv) = conn.open_bi().await?;
        send.write_all(reply.as_bytes()).await?;
        send.finish()?;
        anyhow::Ok(serde_json::from_slice(&recv.read_to_end(64 * 1024).await?)?)
    }.await;
    use iroh::endpoint::ConnectionError;
    match (asked, conn.close_reason()) {
        (Ok(v), _) => { conn.close(0u32.into(), b"done"); Try::Answered(v) }
        (Err(_), Some(ConnectionError::ApplicationClosed(c))) if c.error_code == iroh::endpoint::VarInt::from_u32(JOIN_BUSY) => Try::Busy,
        (Err(e), _) => Try::Cut(e),
    }
}

/// An error of a connection for the log: one line, not too long. The other end may close with a reason in its own words.
fn said(e: &anyhow::Error) -> String { crate::node::one_line(&format!("{e:#}")).chars().take(200).collect() }

/// A join that failed. The answer goes to a person's terminal or an agent, so it has none of the inviting node's words.
fn broke_off(e: &anyhow::Error) -> crate::invite::Outcome {
    tracing::info!("the join failed: {}", said(e));
    crate::invite::Outcome::Unreachable("the connection failed; the node's log says more".into())
}

/// Presents `reply` to the inviting node `to` on JOIN_ALPN and returns its answer, or why there is none. `wait`: to reach it.
/// `turn`: until it answers, once it was reached (when hundreds join at once, each waits its turn there).
/// An inviting node with too many joins at once, or one whose answer was cut off, is asked again after a random time
/// that grows; asking twice does no harm.
pub async fn dial_join(node: &Node, to: &currents_core::NodeEntry, reply: &str, wait: Duration, turn: Duration) -> crate::invite::Outcome {
    use crate::invite::Outcome;
    let began = std::time::Instant::now();
    loop {
        let left = wait.saturating_sub(began.elapsed());
        let out = dial_once(node, to, reply, left, turn).await;
        // Where there is another way to the relays, `Net::failed` takes it: then once more, as long as there is time.
        let again = matches!(&out, Outcome::Unreachable(_)) && node.net_way.lock().unwrap().others() && wait.saturating_sub(began.elapsed()) > Duration::from_secs(5);
        if !again { return out; }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

async fn dial_once(node: &Node, to: &currents_core::NodeEntry, reply: &str, wait: Duration, turn: Duration) -> crate::invite::Outcome {
    use crate::invite::Outcome;
    let turn = turn.max(wait);
    // A node that was alone has no network yet.
    *node.net_wanted.lock().unwrap() = Some(std::time::Instant::now() + JOIN_NET + turn);
    node.net_fault.lock().unwrap().take();
    node.net_wake.notify_one();
    let began = std::time::Instant::now();
    let d = loop {
        if let Some(d) = node.dialer.lock().unwrap().clone() { break d; }
        // A few tries: a program that just ended may still have the port.
        let fault = node.net_fault.lock().unwrap().clone().filter(|_| began.elapsed() > JOIN_FAULT);
        if let Some(why) = fault { return Outcome::NoNetwork(why); }
        if began.elapsed() > JOIN_NET { return Outcome::NoNetwork(format!("it took longer than {} s; the node's log may say why", JOIN_NET.as_secs())); }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let reached = std::sync::atomic::AtomicBool::new(false);
    let tries = async {
        let (mut most, mut cuts) = (1000u64, 0);
        loop {
            match try_join(&d, to, reply, &reached).await {
                Try::Answered(v) => return Outcome::Answered(v),
                Try::Unreachable(e) if !reached.load(Relaxed) => {
                    let why = broke_off(&e);
                    return if d.reaches_no_relay() { Outcome::Unreachable(NO_RELAY.into()) } else { why };
                }
                Try::Busy => tracing::info!("the inviting node has too many joins at once; trying again"),
                Try::Cut(e) | Try::Unreachable(e) => {
                    cuts += 1;
                    if cuts > JOIN_CUTS { return broke_off(&e); }
                    tracing::info!("the join broke off ({}); trying again", said(&e));
                }
            }
            let part = u16::from_le_bytes(currents_core::random_bytes::<2>()) as u64;
            tokio::time::sleep(Duration::from_millis(500 + (most - 500) * part / u16::MAX as u64)).await;
            most = (most + 500).min(3000);
        }
    };
    tokio::pin!(tries);
    if let Ok(o) = tokio::time::timeout(wait, &mut tries).await { return o; }
    if !reached.load(Relaxed) {
        return Outcome::Unreachable(if d.reaches_no_relay() { NO_RELAY.into() } else { format!("no answer within {} s", wait.as_secs()) });
    }
    tokio::time::timeout(turn - wait, tries).await.unwrap_or(Outcome::Busy(turn.as_secs()))
}

#[derive(Debug, Clone)]
struct SyncProto {
    node: Arc<Node>,
    /// Answers other nodes get at once; the rest wait here in turn. So however many ask, some of the store's reading
    /// connections stay free for the agents of this node.
    slots: Arc<tokio::sync::Semaphore>,
    /// Of them, and of those being sent, one peer's: an answer is in memory until the peer has read it.
    each: Arc<std::sync::Mutex<HashMap<[u8; 32], Arc<tokio::sync::Semaphore>>>>,
    /// The open connections, the oldest first.
    open: Arc<std::sync::Mutex<Vec<Connection>>>,
    /// How long a peer may read nothing of an answer.
    patience: Duration,
    lines: Lines,
    /// Whose kept connection may be of no use, so that a question on it waits only `DOUBTED_WAIT`.
    doubted: Arc<std::sync::Mutex<HashSet<EndpointId>>>,
    /// Peers whose program came back while a sync hung on a connection of the one before (`Ctx::doubt`).
    back: Arc<std::sync::Mutex<HashSet<EndpointId>>>,
    /// What each look of `Ctx::doubt` found.
    #[cfg(test)]
    found: Arc<std::sync::Mutex<Vec<Gone>>>,
    said_on: SaidOn,
    /// Who asked what, by the first word of the question.
    #[cfg(test)]
    asked: Arc<std::sync::Mutex<Vec<(usize, String)>>>,
    #[cfg(test)]
    receipt_clock: Arc<std::sync::OnceLock<ReceiptClock>>,
    /// On this connection nothing is answered, as if its packets were lost.
    #[cfg(test)]
    silent: Arc<AtomicU64>,
}

/// The one connection that stays open between a guest's node and the node that invited it, by peer. The guest's node
/// opened it for a sync; both ask and answer on it, so a quiet sync is one question each way and no new connection.
#[derive(Debug, Clone, Default)]
struct Lines(Arc<std::sync::Mutex<HashMap<EndpointId, Connection>>>);

impl Lines {
    fn get(&self, peer: &EndpointId) -> Option<Connection> {
        self.0.lock().unwrap().get(peer).filter(|c| c.close_reason().is_none()).cloned()
    }

    /// The connection it replaces, if any, is closed.
    fn put(&self, conn: &Connection) {
        let old = self.0.lock().unwrap().insert(conn.remote_id(), conn.clone());
        if let Some(old) = old.filter(|o| o.stable_id() != conn.stable_id()) { old.close(0u32.into(), b"another took its place"); }
    }

    fn is(&self, conn: &Connection) -> bool {
        self.0.lock().unwrap().get(&conn.remote_id()).is_some_and(|c| c.stable_id() == conn.stable_id())
    }

    fn end(&self, conn: &Connection) {
        let mut lines = self.0.lock().unwrap();
        if lines.get(&conn.remote_id()).is_some_and(|c| c.stable_id() == conn.stable_id()) { lines.remove(&conn.remote_id()); }
        drop(lines);
        conn.close(0u32.into(), b"done");
    }
}

/// The connection on which a guest's node said last that it has something, by peer. The guest's node opened it, so it is there now, also
/// where this node knows no address any more that leads to it, as after its program was ended without a word and runs again. If it is the
/// one that it keeps (`Lines`), it answers on it. Each is tried once, for `SAID_ON_WAIT` in all.
#[derive(Debug, Clone, Default)]
struct SaidOn(Arc<std::sync::Mutex<HashMap<EndpointId, Connection>>>, Arc<tokio::sync::Notify>);

impl SaidOn {
    fn put(&self, conn: &Connection) {
        self.0.lock().unwrap().insert(conn.remote_id(), conn.clone());
        self.1.notify_waiters();
    }

    /// Returns once there is one.
    async fn take(&self, peer: &EndpointId) -> Connection {
        loop {
            let more = self.1.notified();
            tokio::pin!(more);
            more.as_mut().enable();
            if let Some(conn) = self.0.lock().unwrap().remove(peer).filter(|c| c.close_reason().is_none()) { return conn; }
            more.await;
        }
    }

    /// Whether CONN's peer is still a guest here, and may be asked on it: it may have been taken off the trust file since it spoke, and then the
    /// connection is closed, or be trusted in full by now, and then it is dialled like any other.
    fn still_guest(node: &Node, conn: &Connection) -> bool {
        let (members, peer) = (node.members.read().unwrap(), conn.remote_id());
        if !members.is_node(peer.as_bytes()) { conn.close(403u32.into(), b"not a member node"); }
        members.is_node(peer.as_bytes()) && members.is_scoped(peer.as_bytes())
    }

    fn end(&self, conn: &Connection) {
        let mut on = self.0.lock().unwrap();
        if on.get(&conn.remote_id()).is_some_and(|c| c.stable_id() == conn.stable_id()) { on.remove(&conn.remote_id()); }
    }
}

/// Closes a connection this node opened for one sync, also when that breaks off, unless it was kept (`Lines`).
struct Opened(Connection, Lines);

impl Drop for Opened {
    fn drop(&mut self) {
        if !self.1.is(&self.0) { self.0.close(0u32.into(), b"done"); }
    }
}

const PEER_ANSWERS: usize = crate::store::READERS / 2;
const ANSWERS_EACH: usize = 2;
/// A node needs one or two; more for a while when its network changed, and the old ones are not yet known to be gone.
const SYNCS_EACH: usize = 16;

impl SyncProto {
    fn new(node: Arc<Node>) -> Self {
        SyncProto { node, slots: Arc::new(tokio::sync::Semaphore::new(PEER_ANSWERS)), each: Default::default(),
                    open: Default::default(), patience: IDLE_TIMEOUT, lines: Lines::default(), doubted: Default::default(),
                    back: Default::default(), said_on: SaidOn::default(),
                    #[cfg(test)] receipt_clock: Default::default(),
                    #[cfg(test)] found: Default::default(), #[cfg(test)] asked: Default::default(), #[cfg(test)] silent: Default::default() }
    }

    fn receipt_now(&self) -> tokio::time::Instant {
        #[cfg(test)]
        if let Some(clock) = self.receipt_clock.get() { return *clock.now.borrow(); }
        tokio::time::Instant::now()
    }

    async fn gather_until(&self, end: tokio::time::Instant) {
        #[cfg(test)]
        if let Some(clock) = self.receipt_clock.get() {
            let mut time = clock.now.subscribe();
            let _ = time.wait_for(|now| *now >= end).await;
            return;
        }
        tokio::time::sleep_until(end).await;
    }

    async fn answer(&self, slot: tokio::sync::OwnedSemaphorePermit, peer: [u8; 32], req: Vec<u8>) -> Result<Vec<u8>> {
        let node = self.node.clone();
        tokio::task::spawn_blocking(move || {
            let _slot = slot; // held until the store is done, even if the peer has gone
            answer(&node, &peer, &req)
        }).await?
    }

    fn prune(&self, peers: &[EndpointId]) {
        self.each.lock().unwrap().retain(|k, _| peers.iter().any(|p| p.as_bytes() == k));
        self.back.lock().unwrap().retain(|k| peers.contains(k));
    }
}

impl ProtocolHandler for SyncProto {
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        let _place = self.place(&conn);
        let done = self.serve(&conn).await;
        self.said_on.end(&conn);
        if self.lines.is(&conn) { self.lines.end(&conn); }
        done
    }
}

impl SyncProto {
    /// A place among the open connections. The oldest of too many of one peer is closed: whoever starts anew gets in.
    fn place(&self, conn: &Connection) -> impl Send + use<> {
        let mut open = self.open.lock().unwrap();
        let of = |c: &Connection| c.remote_id() == conn.remote_id();
        if open.iter().filter(|c| of(c)).count() >= SYNCS_EACH {
            let oldest = open.iter().position(of).expect("counted");
            open.remove(oldest).close(0u32.into(), b"another took its place");
        }
        open.push(conn.clone());
        let id = conn.stable_id();
        Place(self.open.clone(), move |c: &Connection| c.stable_id() == id)
    }

    async fn serve(&self, conn: &Connection) -> Result<(), AcceptError> {
        'questions: loop {
            let Ok((mut send, mut recv)) = conn.accept_bi().await else { return Ok(()) };
            let node = self.node.clone();
            let peer = *conn.remote_id().as_bytes();
            // Membership is checked at the handshake; a node taken off a newer member list must also lose a
            // connection it already had, so check again on every request.
            if !node.members.read().unwrap().is_node(&peer) {
                tracing::warn!("closing sync connection of {}: no longer a member node", conn.remote_id().fmt_short());
                conn.close(403u32.into(), b"not a member node");
                return Ok(());
            }
            let req = tokio::time::timeout(Duration::from_secs(30), recv.read_to_end(MAX_REQ)).await
                .map_err(AcceptError::from_err)?.map_err(AcceptError::from_err)?;
            #[cfg(test)]
            if self.silent.load(Relaxed) == conn.stable_id() as u64 { conn.closed().await; return Ok(()); }
            #[cfg(test)]
            if let Ok((_, req)) = serde_json::from_slice::<(String, Req)>(&req) {
                let word = format!("{req:?}").split(|c: char| !c.is_alphanumeric()).next().unwrap().to_string();
                self.asked.lock().unwrap().push((conn.stable_id(), word));
            }
            // A peer that has something says so on the connection that is kept. On another one: it may have lost that, for instance because
            // its program was ended, and then nobody answers there.
            if matches!(serde_json::from_slice::<(String, Req)>(&req), Ok((_, Req::Pull))) {
                if self.lines.get(&conn.remote_id()).is_some_and(|l| l.stable_id() != conn.stable_id()) { self.doubted.lock().unwrap().insert(conn.remote_id()); }
                if node.members.read().unwrap().is_scoped(&peer) { self.said_on.put(conn); }
            }
            // Only from a guest's node: that one keeps the connection.
            if !self.lines.is(conn) && node.members.read().unwrap().is_scoped(&peer)
                && matches!(serde_json::from_slice::<(String, Req)>(&req), Ok((_, Req::Receipts { since: Some(_), .. }))) {
                self.lines.put(conn);
            }
            let each = self.each.lock().unwrap().entry(peer).or_insert_with(|| Arc::new(tokio::sync::Semaphore::new(ANSWERS_EACH))).clone();
            let _one = slot(&each, conn).await.map_err(|e| AcceptError::from_boxed(e.into()))?;
            let turn = slot(&self.slots, conn).await.map_err(|e| AcceptError::from_boxed(e.into()))?;
            let resp = self.answer(turn, peer, req).await.map_err(|e| AcceptError::from_boxed(e.into()))?;
            let mut rest = &resp[..];
            while !rest.is_empty() {
                match tokio::time::timeout(self.patience, send.write(rest)).await.map_err(AcceptError::from_err)? {
                    Ok(n) => rest = &rest[n..],
                    // Whoever asked waits for this answer no longer. What was sent before on this connection may still be on its way.
                    Err(iroh::endpoint::WriteError::Stopped(_)) => continue 'questions,
                    Err(e) => return Err(AcceptError::from_err(e)),
                }
            }
            send.finish().map_err(AcceptError::from_err)?;
        }
    }
}

impl std::fmt::Debug for Node {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Node")
    }
}

/// `peer`: the asking node's key (its iroh endpoint id is its Ed25519 node key).
pub fn answer(node: &Node, peer: &[u8; 32], req: &[u8]) -> Result<Vec<u8>> {
    anyhow::ensure!(node.members.read().unwrap().is_node(peer), "peer removed from membership");
    let (network, req): (String, Req) = serde_json::from_slice(req).context("bad sync request")?;
    anyhow::ensure!(network == node.members.read().unwrap().network, "different network");
    let mut r = Resp::default();
    // A node trusted for its own names only: its envelopes, certificates and nothing else (`MemberList::scoped`).
    let scope = node.members.read().unwrap().scope(peer);
    let served = node.served_for(peer);
    let since = if let Req::CertsSince { mark } = &req { Some(mark.clone()) } else { None };
    match req {
        Req::Pull => {
            let (mut pull, now) = (node.pull.lock().unwrap(), std::time::Instant::now());
            if !pull.contains(peer) {
                let mut budget = node.pull_budget.lock().unwrap();
                let news = if budget.allow(*peer, now) { pull.insert(*peer) } else { budget.wait(*peer, now) };
                drop((budget, pull));
                if news { node.pull_due.notify_one(); }
            }
        }
        Req::Days => r.days = newest_days(node.store.served_day_hashes(&served)?, currents_core::now_millis()).0,
        Req::Ids { day, after } => r.ids = node.store.ids_for_day(&day, &after, IDS_PER_GET, &served)?,
        Req::Get { ids } => {
            let ids: Vec<String> = ids.into_iter().take(IDS_PER_GET).collect();
            let (envelopes, taken) = get_within(node, peer, &ids, GET_BUDGET)?;
            r.envelopes = envelopes;
            r.taken = Some(taken);
        }
        Req::Blob { id } => {
            r.blob = node.store.served_blob(&id, &served)?.map(|b| currents_core::b64u(&b));
            // One that waits here until somebody opens it: a reader on the peer's side has.
            if r.blob.is_none() && node.store.on_demand(&id)? && node.store.serves_blob(&id, &served)? && node.store.want_blob(&id, false)? {
                node.resync.notify_one();
            }
        }
        Req::Certs | Req::CertsSince { .. } => {
            node.certs_asked.lock().unwrap().insert(*peer, currents_core::now_millis());
            let at;
            (r, at) = trust_part(node, peer, scope.as_ref(), true)?;
            if r.hybrid_key.is_some() { node.key_goes_to(peer); }
            // Only to the whole question, which is the first one after each start of the asker.
            let yours = if since.is_none() { node.store.key_records_of(&currents_core::keys::fmt_key(peer))? } else { vec![] };
            if scope.is_some() || node.accepts_pull.lock().unwrap().contains(peer) {
                r.seen = seen_by(node, &r, &at, &served)?;
            }
            if let Some(scope) = &scope {
                if node.keys_given.lock().unwrap().has_all(peer, since.as_deref(), &at) {
                    r.hybrid_key = None;
                    r.keys_mark = since.clone();
                } else {
                    let keys = node.keys_for(peer, scope)?;
                    r.kems = node.kem_records(Some(&keys));
                    let nodes: Vec<String> = keys.iter().map(currents_core::keys::fmt_key).collect();
                    r.hybrid_keys = node.store.peer_hybrid_keys(&nodes, currents_core::now_millis().div_euclid(currents_core::node_key::ROTATION_MS))?;
                    r.hybrid_keys.truncate(MAX_HYBRID_KEYS);
                }
            }
            if r.keys_mark.is_none() {
                let itself = currents_core::keys::fmt_key(peer);
                r.kems.retain(|k| k.key != itself);
                r.hybrid_keys.retain(|k| k.node != itself);
                let mut given = node.keys_given.lock().unwrap();
                r.keys_mark = Some(given.leave_new(peer, since.as_deref(), at, &mut r.hybrid_key, &mut r.hybrid_keys, &mut r.kems));
            }
            r.yours = yours;
        }
        Req::Changes { after } => {
            r.changes_at = Some(currents_core::now_millis()); // before the look
            match node.changes_for(peer, after)? {
                Some((ids, more, whole, unsure)) => (r.ids, r.changes_more, r.whole, r.changes_unsure) = (ids, more, Some((whole, false)), Some(unsure)),
                None => r.whole = Some((false, true)),
            }
        }
        Req::ChangeKeys { ids } => r.change_keys = node.change_keys(peer, &ids)?,
        Req::Kel { after } => if scope.is_none() {
            let (kel, last, more) = node.store.kel_page(after)?;
            (r.kel, r.kel_more) = (kel, more.then_some(last));
        }
        Req::Receipts { mut ack, since } => {
            let began = currents_core::now_millis(); // before the comparison: a key made during it doesn't count
            if let Some(since) = since {
                let (trust, at) = trust_part(node, peer, scope.as_ref(), false)?;
                r.same = Some(seen_by(node, &trust, &at, &served)?.is_some_and(|now| now == since));
            }
            // A peer that fetches reads and sends them (a node with receipts off fetches none), even if this node
            // never reaches it to hear so in `certs`.
            let key = currents_core::keys::fmt_key(peer);
            node.store.set_fetches_receipts(&key)?;
            node.receipt_node(&key);
            ack.truncate(IDS_PER_GET);
            r.held = node.store.fetch_receipts(&key, &ack, IDS_PER_GET)?;
            // A sync ends with this question, and a quiet one is this question alone.
            if r.same != Some(false) {
                let now = currents_core::now_millis();
                let of = if r.same == Some(true) { Some(began) } else { node.certs_asked.lock().unwrap().get(peer).copied() };
                if let Some(of) = of { node.has_certs_of.lock().unwrap().insert(*peer, of); }
                node.fetched.lock().unwrap().insert(*peer, now);
            }
            pad_receipts(&mut r)?;
        }
        Req::CertsFor { issuer } => {
            (r.certs, r.revocations, r.more_trust) = node.store.sync_trust(Some(&issuer), crate::store::MAX_CERTS_PER_NODE as usize)?;
            if let Some(scope) = &scope {
                r.certs.retain(|c| scope.may_know(&c.name));
                r.revocations.retain(|v| scope.may_know(&v.name));
                r.more_trust = false;
            }
        }
        // Day anchors cover every envelope of a day: none for a scoped peer.
        Req::Anchors { .. } | Req::DayIds { .. } if scope.is_some() => {}
        Req::Anchors { days } => for (day, digest) in days.into_iter().take(ANCHOR_DAYS_PER_REQ) {
            let held = node.store.anchors(&[day])?;
            if currents_core::anchor::digest(&held) != digest && currents_core::anchor::digest_with_ts(&held) != digest {
                r.anchors.extend(held);
            }
        },
        Req::DayIds { day, after } => {
            // Only a settled day: an open one could list this node's own held mail (dated ahead) before its time.
            let end = currents_core::anchor::day_end_ms(&day)?;
            if end + currents_core::anchor::SETTLE_MS <= currents_core::now_millis() {
                r.ids = node.store.anchored_ids(&day, &after, IDS_PER_GET)?;
            }
        }
    }
    Ok(serde_json::to_vec(&r)?)
}

/// The answer to `certs`, and for a scoped peer, whose key records are not in it yet, a digest of which those are.
/// `give`: the peer gets it, so what it is given is written down.
fn trust_part(node: &Node, peer: &[u8; 32], scope: Option<&currents_core::members::Scope>, give: bool) -> Result<(Resp, key_records::Id)> {
    let (mut r, mut at) = (Resp::default(), Default::default());
    // A node with receipts off counts as one that sends, reads and fetches none.
    r.announce(CAPS.iter().filter(|c| !node.opts.no_receipts || !c.contains("receipts")).copied(), currents_core::now_millis());
    r.encryption_key = node.encryption_key_in_use();
    r.hybrid_key = node.hybrid_key_in_use();
    // The versions of the lists of people it shares are part of what `seen_by` digests, so a new list ends the quiet.
    r.people = crate::people::versions_for(node, peer)?;
    r.known_as = node.members.read().unwrap().node_by_key(peer).map(|n| n.names.clone()).unwrap_or_default();
    r.relays = Some(relay_entries(&node.members.read().unwrap(), &node.opts.relay));
    r.refused = node.refusals_for(peer);
    let epoch = currents_core::now_millis().div_euclid(currents_core::node_key::ROTATION_MS);
    if let Some(scope) = scope {
        r.caps.push("scoped".into());
        r.caps.extend(["guest_receipts".into(), "guest_vouches".into()]);
        r.turned_away = node.turned_away(peer);
        // Of the public keys, those it has use for.
        at = node.records_at(&node.keys_for(peer, scope)?, epoch);
        // Only the certificates of its own and its shared names, and of this node's agents that it knows by name anyway: without
        // the certificate of a member that never wrote, what the guest posts in a current doesn't reach that member.
        let (me, itself, named) = (currents_core::keys::fmt_key(&node.me()), currents_core::keys::fmt_key(peer), node.named_for(peer, scope)?);
        r.certs = node.store.certs_of(|name, key, at| scope.may_know(name)
            || (at == me && named.contains(&(currents_core::addr::norm(name), key.to_string()))))?;
        // The revocations of those names, and of every certificate by this node that it was ever given: a revoked agent is in no
        // current any more, and the guest may have left it, too. Read after the certificates, so none is missed in between.
        let mut given = node.store.given_certs(&itself)?;
        if give {
            let new: Vec<&str> = r.certs.iter().filter(|c| c.node == me && !given.contains(&c.key)).map(|c| c.key.as_str()).collect();
            if !new.is_empty() { node.store.note_given_certs(&itself, &new)?; }
            given.extend(new.into_iter().map(String::from));
        }
        r.revocations = node.store.revocations_of(|name, key, at| scope.may_know(name) || (at == me && given.contains(key)))?;
        // Of key event logs only what this node said of its own.
        r.kel = node.said_to_guest(peer, &scope.names)?;
    } else {
        r.kems = node.kem_records(None);
        r.hybrid_keys = node.store.hybrid_keys_at(epoch, MAX_HYBRID_KEYS)?;
        (r.certs, r.revocations, r.more_trust) = node.store.sync_trust(None, crate::store::MAX_SYNC_CERTS)?;
        let (kel, last, more) = node.store.kel_page(0)?;
        (r.kel, r.kel_more) = (kel, more.then_some(last));
    }
    Ok((r, at))
}

/// A digest of all a sync would give a peer now: its trust data (`trust_part`) and the ids of the mail it is served, by
/// day. Receipts come with every answer, and an attachment the peer lacks it knows of itself. None if the trust data has
/// further pages.
fn seen_by(node: &Node, trust: &Resp, at: &key_records::Id, served: &crate::store::Served) -> Result<Option<String>> {
    if trust.more_trust || trust.kel_more.is_some() { return Ok(None); }
    let mut h = blake3::Hasher::new();
    h.update(at);
    h.update(&serde_json::to_vec(trust)?);
    h.update(&serde_json::to_vec(&node.store.served_day_hashes(served)?)?);
    Ok(Some(currents_core::b64u(&h.finalize().as_bytes()[..16])))
}

/// What this node can do, as `certs` answers name it: "receipts" (it sends and reads receipts, so peers send it theirs
/// and expect its delivery receipts), "fetches_receipts" (it fetches its agents' receipts with `receipts`; older builds
/// take them as mail) and "day_anchors" (it takes the `anchors` and `dayids` requests).
/// "pull" accepts a prompt to sync instead of waiting for the periodic timer.
/// "anchor_ts" understands `anchor::digest_with_ts` so earlier signing times for the same anchor converge.
const CAPS: [&str; 6] = ["receipts", "fetches_receipts", "day_anchors", "pull", "anchor_ts", "gives_changes"];

impl Resp {
    /// Says `caps` at `now`: as the list and, before v1 closes, as the booleans builds before it read.
    fn announce<'a>(&mut self, caps: impl Iterator<Item = &'a str>, now: i64) {
        self.caps = caps.map(String::from).collect();
        if now < currents_core::versions::v1_closes_ms() {
            (self.receipts, self.fetches_receipts, self.day_anchors) = (self.can("receipts", now), self.can("fetches_receipts", now), self.can("day_anchors", now));
        }
    }

    /// Whether the peer that sent this says it can do `cap`: in its list or, before v1 closes, its older boolean.
    fn can(&self, cap: &str, now: i64) -> bool {
        self.caps.iter().any(|c| c == cap) || now < currents_core::versions::v1_closes_ms() && match cap {
            "receipts" => self.receipts,
            "fetches_receipts" => self.fetches_receipts,
            "day_anchors" => self.day_anchors,
            _ => false,
        }
    }
}

/// Every `receipts` answer is this many bytes, held receipts or none, so its size shows nothing.
const RECEIPTS_ANSWER: usize = 4 << 10;

/// Keeps the held receipts that fit in RECEIPTS_ANSWER (the rest stay unacknowledged, for the next fetch) and pads.
fn pad_receipts(r: &mut Resp) -> Result<()> {
    r.pad = "0".into();
    while serde_json::to_vec(r)?.len() > RECEIPTS_ANSWER {
        anyhow::ensure!(r.held.pop().is_some(), "empty receipts answer over its size");
    }
    let len = serde_json::to_vec(r)?.len();
    r.pad = "0".repeat(1 + RECEIPTS_ANSWER - len);
    Ok(())
}

/// A question for receipts is filled up to the first of these sizes that holds it, as it names those that came last and would be longer with
/// each. In the first one there is room for nine with names of 12 letters.
const RECEIPTS_QUESTION: [usize; 2] = [1 << 10, RECEIPTS_ANSWER];

/// The question for receipts that names those of `ack` for which there is room: the peer offers the others again.
fn receipts_question(network: &str, ack: Vec<crate::store::ReceiptKey>, since: Option<String>) -> Result<Req> {
    // The mark is the peer's (`seen_by`: 22 characters). With one that is no such mark nothing counts as unchanged.
    let since = since.map(|s| if s.len() > 64 { String::new() } else { s });
    let bare = serde_json::to_vec(&(network, Req::Receipts { ack: vec![], since: since.clone() }))?.len();
    let (mut room, mut named) = (RECEIPTS_QUESTION[1].saturating_sub(bare), Vec::new());
    for a in ack {
        let len = serde_json::to_vec(&a)?.len() + 1;
        if len <= room {
            room -= len;
            named.push(a);
        }
    }
    Ok(Req::Receipts { ack: named, since })
}

/// `req` as it goes out. One for receipts is filled up with spaces, which every version passes over after the end.
fn question(network: &str, req: &Req) -> Result<Vec<u8>> {
    let mut raw = serde_json::to_vec(&(network, req))?;
    if matches!(req, Req::Receipts { .. }) {
        let size = RECEIPTS_QUESTION.into_iter().find(|s| raw.len() <= *s).context("a question for receipts over its size")?;
        raw.resize(size, b' ');
    }
    Ok(raw)
}

/// The stored envelopes among `ids`, in order, until `budget` bytes (at least one), and how many ids that covered.
fn get_within(node: &Node, peer: &[u8; 32], ids: &[String], budget: usize) -> Result<(Vec<String>, usize)> {
    let mut out = Vec::new();
    let mut bytes = 0usize;
    let served = node.served_for(peer);
    for (i, id) in ids.iter().enumerate() {
        let passed_on = node.store.served_envelopes(std::slice::from_ref(id), &served)?.pop();
        if let Some(e) = match passed_on { None => node.old_change_for(peer, id)?, e => e } {
            if !out.is_empty() && bytes + e.len() > budget {
                return Ok((out, i));
            }
            bytes += e.len();
            out.push(e);
        }
    }
    Ok((out, ids.len()))
}

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// A request gives up when the peer sends nothing for this long; a slow but moving transfer (a large attachment over
/// a thin link) continues.
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// Backstop for a whole sync session with one peer. Sessions run independently per peer, so a long one delays no other.
const SESSION_TIMEOUT: Duration = Duration::from_secs(3600);

/// Most bytes accepted for each sync answer: only `Blob` and `Days` need `MAX_RESP` (~134 MiB); small control
/// answers are bounded tightly so a misbehaving peer cannot allocate hundreds of megabytes per RPC.
fn max_resp(req: &Req) -> usize {
    match req {
        Req::Pull => 16 << 10,
        Req::Ids { .. } | Req::DayIds { .. } => 256 << 10,
        Req::Receipts { .. } => 512 << 10,
        Req::CertsFor { .. } => 4 << 20,
        Req::Changes { .. } | Req::ChangeKeys { .. } => 1 << 20,
        Req::Kel { .. } => (4 * crate::kel::SYNC_PAGE_BYTES.div_ceil(3) + (1 << 20)).max(8 << 20),
        Req::Anchors { .. } => 16 << 20,
        Req::Certs | Req::CertsSince { .. } => 64 << 20,
        Req::Get { .. } => (GET_BUDGET * 2).max(64 << 20),
        // An older peer lists all its days, whatever dates others gave their letters: up to 70 MB for every day there is.
        // Of these no more is held than `DaysAnswer` does.
        Req::Days | Req::Blob { .. } => MAX_RESP,
    }
}

/// The newest MAX_SYNC_DAYS of the days it is given, and how many were left out: what is no day or has no hash, and of too
/// many first those to come, then the oldest.
struct Newest {
    days: BTreeMap<String, String>,
    left_out: usize,
    /// The day of the latest letter that is taken in now.
    last: String,
}

/// More than any `DayHasher::finish` is long.
const MAX_DAY_HASH: usize = 90;

impl Newest {
    fn new(now: i64) -> Self {
        Newest { days: BTreeMap::new(), left_out: 0, last: currents_core::anchor::day_of(now + currents_core::envelope::FUTURE_SKEW_MS) }
    }

    fn push(&mut self, day: String, hash: String) {
        use currents_core::anchor::{day_end_ms, day_of};
        let full = self.days.len() == MAX_SYNC_DAYS;
        if day.len() != 10 || hash.len() > MAX_DAY_HASH || full && self.days.first_key_value().is_some_and(|(first, _)| day < *first)
            && self.days.last_key_value().is_some_and(|(d, _)| *d <= self.last) || !day_end_ms(&day).is_ok_and(|end| day_of(end - 1) == day) {
            self.left_out += 1;
            return;
        }
        self.days.insert(day, hash);
        if self.days.len() > MAX_SYNC_DAYS {
            if self.days.last_key_value().is_some_and(|(d, _)| *d > self.last) { self.days.pop_last(); } else { self.days.pop_first(); }
            self.left_out += 1;
        }
    }
}

fn newest_days(days: BTreeMap<String, String>, now: i64) -> (BTreeMap<String, String>, usize) {
    let mut newest = Newest::new(now);
    days.into_iter().for_each(|(d, h)| newest.push(d, h));
    (newest.days, newest.left_out)
}

/// Reads `Resp::days` out of an answer as it comes, and keeps no more of it than `Newest` does: an older peer lists all its
/// days, and an answer can hold anything.
struct DaysAnswer {
    newest: Newest,
    depth: usize,
    /// The string it is in, or the last one; None: none of a day or a hash (too long, or with an escape).
    text: Option<String>,
    inside: bool,
    escaped: bool,
    /// Whether it is in the outermost `days`, and there the day whose hash comes next.
    in_days: bool,
    day: Option<String>,
    begun: bool,
}

impl DaysAnswer {
    fn new(now: i64) -> Self {
        DaysAnswer { newest: Newest::new(now), depth: 0, text: None, inside: false, escaped: false, in_days: false, day: None, begun: false }
    }

    fn feed(&mut self, bytes: &[u8]) -> Result<()> {
        for &b in bytes {
            if self.inside {
                match b {
                    _ if self.escaped => self.escaped = false,
                    b'\\' => (self.escaped, self.text) = (true, None),
                    b'"' => {
                        self.inside = false;
                        if self.depth == 2 && self.in_days {
                            if let Some(day) = self.day.take() {
                                match self.text.take() { Some(hash) => self.newest.push(day, hash), None => self.newest.left_out += 1 }
                            }
                        }
                    }
                    _ => match &mut self.text {
                        Some(t) if t.len() < MAX_DAY_HASH && b.is_ascii() => t.push(b as char),
                        t => *t = None,
                    },
                }
                continue;
            }
            match b {
                b'"' => (self.inside, self.text) = (true, Some(String::new())),
                b'{' | b'[' => (self.depth, self.begun) = (self.depth + 1, true),
                b'}' | b']' => self.depth = self.depth.checked_sub(1).context("bad answer about days")?,
                b':' if self.depth == 1 => self.in_days = self.text.take().is_some_and(|t| t == "days"),
                b':' if self.depth == 2 && self.in_days => self.day = Some(self.text.take().unwrap_or_default()),
                _ => {}
            }
        }
        Ok(())
    }

    fn finish(self) -> Result<(BTreeMap<String, String>, usize)> {
        anyhow::ensure!(self.begun && self.depth == 0 && !self.inside, "bad answer about days");
        Ok((self.newest.days, self.newest.left_out))
    }

    #[cfg(test)]
    fn held(&self) -> usize {
        self.newest.days.iter().map(|(d, h)| d.capacity() + h.capacity()).sum::<usize>() + self.text.as_ref().map_or(0, String::capacity)
    }
}

/// The days that a peer lists (`Newest`).
async fn call_days(conn: &Connection, network: &str, now: i64) -> Result<(BTreeMap<String, String>, usize)> {
    let mut days = DaysAnswer::new(now);
    ask(conn, network, &Req::Days, max_resp(&Req::Days), |bytes| days.feed(bytes)).await?;
    days.finish()
}

async fn call(conn: &Connection, network: &str, req: &Req) -> Result<Resp> {
    call_within(conn, network, req, max_resp(req)).await
}

/// `call`, for an answer of at most `most` bytes: the rest of a longer one is not read.
async fn call_within(conn: &Connection, network: &str, req: &Req, most: usize) -> Result<Resp> {
    let mut bytes = Vec::new();
    ask(conn, network, req, most, |chunk| { bytes.extend_from_slice(chunk); Ok(()) }).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

/// Whether a question failed because the connection did, and not for what the answer was.
fn line_broke(e: &anyhow::Error) -> bool {
    use iroh::endpoint::{ConnectionError, ReadError, WriteError};
    e.is::<tokio::time::error::Elapsed>() || e.is::<ConnectionError>() || e.is::<ReadError>() || e.is::<WriteError>()
}

/// Asks, and gives `take` the answer as it comes, at most `most` bytes.
async fn ask(conn: &Connection, network: &str, req: &Req, most: usize, take: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
    ask_for(conn, network, req, most, IDLE_TIMEOUT, take).await
}

/// `ask`, which gives up once nothing has come for `patience`.
async fn ask_for(conn: &Connection, network: &str, req: &Req, most: usize, patience: Duration, mut take: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
    let (mut send, mut recv) = tokio::time::timeout(patience, conn.open_bi()).await??;
    let request = question(network, req)?;
    tokio::time::timeout(patience, send.write_all(&request)).await??;
    send.finish()?;
    let mut read = 0;
    while let Some(chunk) = tokio::time::timeout(patience, recv.read_chunk(1 << 20)).await?? {
        read += chunk.len();
        anyhow::ensure!(read <= most, "sync response over {most} bytes");
        take(&chunk)?;
    }
    Ok(())
}

/// The network of a node: its endpoint, what answers there, and the background tasks. `Keeper` watches it.
pub struct Net {
    pub endpoint: Endpoint,
    pub router: Router,
    node: Arc<Node>,
    gate: MemberGate,
    tasks: Vec<tokio::task::JoinHandle<()>>,
    /// Counted up at every turn of the sync loop.
    turns: Arc<AtomicU64>,
    /// How often the sync loop looks (config `sync_secs`).
    every: Duration,
    #[cfg(test)]
    sync: SyncProto,
    #[cfg(test)]
    dialling: Arc<std::sync::Mutex<HashMap<EndpointId, std::time::Instant>>>,
    #[cfg(test)]
    asking: Asking,
}

/// When a network was last being closed, in milliseconds since `BORN`; 0: never.
static CLOSED: AtomicU64 = AtomicU64::new(0);
static BORN: std::sync::LazyLock<std::time::Instant> = std::sync::LazyLock::new(std::time::Instant::now);

fn note_closing() { CLOSED.store(BORN.elapsed().as_millis() as u64 + 1, Relaxed); }

/// Whether this node is closing a network itself, or did so a moment ago (its last tasks end a little later).
pub fn closing() -> bool {
    let at = CLOSED.load(Relaxed);
    at > 0 && (BORN.elapsed().as_millis() as u64) < at + 5_000
}

/// How long closing may take before what is left of it is dropped.
const CLOSE_WAIT: Duration = Duration::from_secs(5);

impl Net {
    /// Close the endpoint and stop every background task, so nothing here holds the node or its store afterwards.
    pub async fn shutdown(self) -> Result<()> { self.close().await.0 }

    /// `shutdown`, and whether every task has ended. One that has not blocks its thread, and holds what it held.
    async fn close(self) -> (Result<()>, bool) {
        note_closing();
        // The dialer's endpoint holds the gate, which holds the node.
        self.node.dialer.lock().unwrap().take();
        let closed = tokio::time::timeout(CLOSE_WAIT, self.router.shutdown()).await;
        let ended = stop(self.tasks).await;
        note_closing();
        (closed.context("the endpoint did not close in time").and_then(|r| Ok(r?)), ended)
    }

    /// Why this network does not work any more, if it has ended. The router closes the endpoint when the endpoint's
    /// socket fails for good and when any handler of a connection panics; the background tasks never end by themselves.
    fn ended(&self) -> Option<&'static str> {
        if self.router.is_shutdown() || self.endpoint.is_closed() { return Some("its endpoint has closed"); }
        self.tasks.iter().any(|t| t.is_finished()).then_some("one of its tasks has ended")
    }

    fn connected(&self) -> bool {
        self.gate.open.lock().unwrap().iter().any(|w| w.upgrade().is_some_and(|c| c.close_reason().is_none()))
    }

    /// Whether another way to the relays is worth a try: this one has led to none for a while, and no other node is connected.
    fn no_relay(&self, look: Duration) -> bool {
        let Some(d) = self.node.dialer.lock().unwrap().clone() else { return false };
        self.node.net_way.lock().unwrap().give_up(d.has_relay(), look) && d.reaches_no_relay() && !self.connected()
    }

    /// Whether no other node can be reached: no connection is open, every sync with a peer this node can dial has
    /// failed for `long`, and there is such a peer.
    fn alone(&self, long: Duration) -> bool {
        if self.connected() { return false; }
        let (me, now) = (self.node.seed.public(), std::time::Instant::now());
        let peers: Vec<PublicKey> = self.node.members.read().unwrap().node_keys().into_iter().filter(|k| *k != me).collect();
        let lost = self.node.lost.lock().unwrap();
        let gone = |l: &Lost| now.saturating_duration_since(l.since) >= long;
        peers.iter().all(|k| lost.get(k).is_some_and(|l| !l.dialable || gone(l)))
            && peers.iter().any(|k| lost.get(k).is_some_and(|l| l.dialable))
    }

    /// Returns once this network must be opened anew, and why. `wait` is how old it must be when the reason is only
    /// that no peer can be reached: each time twice as long, until one is. Every look counts `pulse` up.
    async fn failed(&self, w: &Watch, wait: &mut Duration, pulse: &AtomicU64) -> Failed {
        let began = std::time::Instant::now();
        self.node.net_way.lock().unwrap().opened();
        let (mut seen, mut still) = (self.turns.load(Relaxed), Duration::ZERO);
        loop {
            tokio::time::sleep(w.look).await;
            pulse.fetch_add(1, Relaxed);
            if let Some(why) = self.ended() { return Failed::Broken(why); }
            // Counted in looks, not read from a clock: while the computer sleeps, neither of the two goes on.
            let turns = self.turns.load(Relaxed);
            still = if turns == seen { still + w.look } else { Duration::ZERO };
            seen = turns;
            if still > w.still + 2 * self.every { return Failed::Still; }
            if self.no_relay(w.look) {
                self.node.net_way.lock().unwrap().next();
                return Failed::NoRelay;
            }
            if !self.alone(w.alone) {
                *wait = w.alone;
            } else if began.elapsed() >= *wait {
                *wait = (*wait * 2).min(w.longest);
                return Failed::Alone;
            }
        }
    }
}

enum Failed {
    Broken(&'static str),
    /// The sync loop waits for ever, for an answer that never comes or for a lock.
    Still,
    /// Perhaps the others are only switched off. But a node was once without its peers for 32 hours, until a restart
    /// (#159), so this does what a restart would.
    Alone,
    /// No relay is reached this way (ways.rs).
    NoRelay,
}

/// How a `Keeper` watches.
#[derive(Clone, Copy)]
struct Watch {
    look: Duration,
    /// How long the sync loop may stand still, beyond two of its turns.
    still: Duration,
    /// How long the task that looks (`keep`) may stand still itself before `guard` has the program started anew. A
    /// thread that blocks on a lock can stop tokio's timers, and every task with them.
    frozen: Duration,
    /// How long no peer was reached before the network is opened anew for the first time.
    alone: Duration,
    longest: Duration,
}

const WATCH: Watch = Watch { look: Duration::from_secs(5), still: Duration::from_secs(300), frozen: Duration::from_secs(600), alone: LOST_AFTER, longest: Duration::from_secs(3600) };

/// Mail this node writes, on its way to gossip. Whichever network runs now reads it.
type Outbound = Arc<tokio::sync::Mutex<mpsc::Receiver<Envelope>>>;

/// Keeps a node's network up: opens it anew, within the running node, when it has ended or reaches nobody. Without
/// this the node would go on answering its agents while no mail came or went, until somebody restarted it. Where a new
/// network cannot help, because a thread is blocked, it has the whole program started anew.
pub struct Keeper {
    stop: tokio::sync::oneshot::Sender<()>,
    task: tokio::task::JoinHandle<()>,
    /// `guard` ends when this is dropped.
    _guarded: std::sync::mpsc::Sender<()>,
}

/// Starts the program anew, told why. Returns if it cannot, and in tests.
type Restart = Arc<dyn Fn(&'static str) + Send + Sync>;

/// Watches `keep` from a thread of its own, with nothing of tokio's and no lock: `pulse` must go on counting.
fn guard(pulse: &AtomicU64, w: &Watch, ended: std::sync::mpsc::Receiver<()>, restart: &Restart) {
    let (mut seen, mut still) = (pulse.load(Relaxed), Duration::ZERO);
    while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = ended.recv_timeout(w.look) {
        // Counted in looks, as in `Net::failed`.
        let now = pulse.load(Relaxed);
        still = if now == seen { still + w.look } else { Duration::ZERO };
        seen = now;
        if still > w.frozen {
            restart("its threads are blocked");
            still = Duration::ZERO;
        }
    }
}

impl Keeper {
    pub async fn start(cfg: &Config, node: Arc<Node>, outbound: mpsc::Receiver<Envelope>) -> Result<Keeper> {
        let (born, n) = (std::time::Instant::now(), crate::restart::patience(crate::restart::count()));
        let watch = Watch { still: WATCH.still * n, frozen: WATCH.frozen * n, ..WATCH };
        Self::watching(cfg, node, outbound, watch, Arc::new(move |why| crate::restart::now(why, born.elapsed()))).await
    }

    async fn watching(cfg: &Config, node: Arc<Node>, outbound: mpsc::Receiver<Envelope>, watch: Watch, restart: Restart) -> Result<Keeper> {
        let outbound: Outbound = Arc::new(tokio::sync::Mutex::new(outbound));
        // Said at once, also by a node that needs no relay yet.
        relay_mode(&relay_entries(&node.members.read().unwrap(), &cfg.relay))?;
        *node.net_way.lock().unwrap() = crate::ways::Ways::new(cfg.proxy.as_deref());
        let chores = chores(cfg, &node)?;
        let net = if block_in_place(|| node.is_alone())? { None } else { Some(open(cfg, node.clone(), outbound.clone(), false).await.map_err(|e| e.context(why_shut(cfg)))?) };
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let pulse = Arc::new(AtomicU64::new(0));
        let (_guarded, ended) = std::sync::mpsc::channel();
        let (p, r) = (pulse.clone(), restart.clone());
        std::thread::Builder::new().name("guard".into()).spawn(move || guard(&p, &watch, ended, &r))?;
        let task = tokio::spawn(keep(net, chores, cfg.clone(), node, outbound, watch, pulse, restart, stopped));
        Ok(Keeper { stop, task, _guarded })
    }

    /// Closes the network, for good.
    pub async fn shutdown(self) {
        let _ = self.stop.send(());
        let _ = self.task.await;
    }
}

/// Whether `node` is alone; an error (a busy store) counts as no, so that nobody is cut off by it.
async fn alone(node: &Arc<Node>) -> bool {
    let n = node.clone();
    tokio::task::spawn_blocking(move || n.is_alone().unwrap_or(false)).await.unwrap_or(false)
}

/// Returns when `node` needs a network. Until then nothing of it listens or dials: all its agents are here.
async fn rest(node: &Arc<Node>, outbound: &Outbound, look: Duration, pulse: &AtomicU64) {
    let mut outbound = outbound.lock().await;
    while alone(node).await {
        let next = tokio::time::Instant::now() + look;
        loop {
            tokio::select! {
                _ = tokio::time::sleep_until(next) => break,
                _ = node.net_wake.notified() => break,
                // For nobody else: a node that is let in later gets what it may have by sync.
                Some(_) = outbound.recv() => {}
            }
        }
        pulse.fetch_add(1, Relaxed);
    }
}

/// Returns when `node` has been alone for two looks in a row: while a join is taken in, its invite is already used
/// and the new node not yet on the list.
async fn left_alone(node: &Arc<Node>, look: Duration) {
    let mut before = false;
    loop {
        tokio::time::sleep(look).await;
        let now = alone(node).await;
        if before && now { return; }
        before = now;
    }
}

/// Returns when one of `tasks`, which never end by themselves, has ended.
async fn ended(tasks: &[tokio::task::JoinHandle<()>], look: Duration) {
    while !tasks.iter().any(|t| t.is_finished()) { tokio::time::sleep(look).await; }
}

#[allow(clippy::too_many_arguments)]
async fn keep(mut net: Option<Net>, mut chores: Vec<tokio::task::JoinHandle<()>>, cfg: Config, node: Arc<Node>, outbound: Outbound,
              watch: Watch, pulse: Arc<AtomicU64>, restart: Restart, mut stopped: tokio::sync::oneshot::Receiver<()>) {
    let mut wait = watch.alone;
    let mut pause = Duration::from_secs(1);
    let mut fresh = false;
    loop {
        let Some(open_net) = net.take() else {
            if alone(&node).await {
                tracing::info!("this computer only: no other node on the trust file, so nothing listens or dials outside of it");
                tokio::select! {
                    _ = &mut stopped => { stop(chores).await; return; }
                    _ = rest(&node, &outbound, watch.look, &pulse) => {}
                    _ = ended(&chores, watch.look) => if !again(&mut chores, &cfg, &node).await { return; }
                }
                if alone(&node).await { continue; }
                tracing::info!("another node may come: opening the network");
            }
            match open(&cfg, node.clone(), outbound.clone(), fresh).await {
                Ok(n) => {
                    (net, pause) = (Some(n), Duration::from_secs(1));
                    node.net_fault.lock().unwrap().take();
                }
                Err(e) => {
                    // Such as a computer without the address the node listens on: it goes on trying.
                    let why = why_shut(&cfg);
                    tracing::error!("opening the network failed, next try in {} s: {why}: {e:#}", pause.as_secs());
                    *node.net_fault.lock().unwrap() = Some(why);
                    tokio::select! {
                        _ = &mut stopped => { stop(chores).await; return; }
                        _ = tokio::time::sleep(pause) => {}
                        // Somebody waits for it, such as a join that is run again.
                        _ = node.net_wake.notified() => {}
                    }
                    pulse.fetch_add(1, Relaxed);
                    pause = (pause * 2).min(Duration::from_secs(60));
                }
            }
            continue;
        };
        let why = {
            let failed = open_net.failed(&watch, &mut wait, &pulse);
            tokio::pin!(failed);
            loop {
                tokio::select! {
                    _ = &mut stopped => break Closed::Stopped,
                    f = &mut failed => break Closed::Failed(f),
                    _ = left_alone(&node, watch.look) => break Closed::Alone,
                    _ = ended(&chores, watch.look) => if !again(&mut chores, &cfg, &node).await { break Closed::Stopped; }
                }
            }
        };
        match &why {
            Closed::Failed(Failed::Broken(why)) => tracing::error!("the connection to other nodes broke off: {why}; opening it anew"),
            Closed::Failed(Failed::Still) => tracing::error!("the connection to other nodes broke off: its sync loop stands still; opening it anew"),
            Closed::Failed(Failed::Alone) => tracing::info!("no other node can be reached; opening the connection to them anew"),
            Closed::Failed(Failed::NoRelay) => tracing::info!("no relay can be reached; trying {}", if node.net_way.lock().unwrap().proxy().is_some() { "through the web proxy" } else { "without a web proxy" }),
            Closed::Alone => tracing::info!("the last other node has left the trust file; closing the network"),
            Closed::Stopped => {}
        }
        fresh = matches!(why, Closed::Failed(_));
        let (closed, ended) = open_net.close().await;
        if let Err(e) = closed { tracing::warn!("closing the network: {e:#}"); }
        match why {
            Closed::Stopped => { stop(chores).await; return; }
            // It stood still for minutes and cannot be stopped either.
            Closed::Failed(Failed::Still) if !ended => restart("its sync loop is blocked"),
            Closed::Alone => node.lost.lock().unwrap().clear(),
            Closed::Failed(_) => {}
        }
    }
}

/// Why `keep` closes a network.
enum Closed {
    Stopped,
    Failed(Failed),
    Alone,
}

/// Begins the chores anew after one of them has ended by a fault. False: it was cancelled. Nothing here does that (`stop` takes them away first),
/// so tokio itself is ending, and nothing is to be begun any more.
async fn again(chores: &mut Vec<tokio::task::JoinHandle<()>>, cfg: &Config, node: &Arc<Node>) -> bool {
    let (ended, left): (Vec<_>, Vec<_>) = std::mem::take(chores).into_iter().partition(|t| t.is_finished());
    for task in ended {
        match task.await {
            Err(e) if e.is_cancelled() => {
                tracing::warn!("a background task was cancelled; the network ends");
                left.iter().for_each(|t| t.abort());
                return false;
            }
            Err(e) => tracing::error!("a background task has ended; beginning it again: {e}"),
            Ok(()) => tracing::error!("a background task has ended; beginning it again"),
        }
    }
    stop(left).await;
    loop {
        match block_in_place(|| self::chores(cfg, node)) {
            Ok(tasks) => { *chores = tasks; return true }
            Err(e) => tracing::error!("beginning it again failed, next try in 10 s: {e:#}"),
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
}

/// The relays a node uses: its network's (trust file "relays"), then its own config "relay" ("n0" = iroh's public
/// relays, only when the host opts in).
pub fn relay_entries(list: &currents_core::MemberList, local: &[String]) -> Vec<String> {
    let mut all = list.relays.clone();
    all.extend(local.iter().filter(|r| !list.relays.contains(r)).cloned());
    all
}

/// Keeps which relays the node KEY uses, as it said itself or as its invite says.
pub(crate) fn note_relays(node: &Node, key: &str, theirs: &[String]) -> Result<()> {
    let known = |r: &&String| *r == "n0" || currents_core::members::valid_relay_url(r);
    let theirs: Vec<&String> = theirs.iter().filter(known).take(2 * currents_core::members::MAX_RELAYS).collect();
    node.store.set_peer_relays(key, &serde_json::to_string(&theirs)?)
}

/// Why letters to the node KEY don't arrive, when that can't change by waiting: no sync with it works, neither computer has
/// an address of the other, and they use no relay in common. None: they may meet, or KEY hasn't said which relays it uses.
pub(crate) fn no_way(node: &Node, key: &PublicKey) -> Option<String> {
    if !node.lost.lock().unwrap().contains_key(key) { return None; }
    let ours = {
        let (me, list) = (node.seed.public(), node.members.read().unwrap());
        if [key, &me].iter().any(|k| list.node_by_key(k).is_none_or(|n| !n.addrs.is_empty())) { return None; }
        relay_entries(&list, &node.opts.relay)
    };
    let theirs: Vec<String> = serde_json::from_str(&node.store.peer_relays(&fmt_key(key)).ok()??).ok()?;
    let at = |r: &[String]| relay_mode(r).ok().map(|m| m.relay_map().urls::<Vec<RelayUrl>>());
    let (us, them) = (at(&ours)?, at(&theirs)?);
    if us.iter().any(|u| them.contains(u)) { return None; }
    let said = |r: &[String]| if r.is_empty() { "no relay".to_string() } else {
        r.iter().map(|r| if r == "n0" { "iroh's public relays" } else { r.as_str() }).collect::<Vec<_>>().join(" and ")
    };
    let how = match theirs.first() {
        Some(r) => format!("this computer uses one of theirs, too: add \"{r}\" to the list \"relay\" in config.json, in the folder node of \
                            ~/.currents, then run: currents restart"),
        None => "their computer uses a relay of this one, too".into(),
    };
    Some(format!("this computer and theirs have no way to each other: this one uses {}, theirs {}, and neither has an address of the \
                  other. What helps: {how}", said(&ours), said(&theirs)))
}

/// Other member nodes, with their listed addresses added to the address book.
fn peers(node: &Node, lookup: &MemoryLookup, relays: &[RelayUrl]) -> Vec<EndpointId> {
    let me = node.seed.public();
    let members = node.members.read().unwrap().clone();
    members.nodes.iter().filter_map(|n| {
        let key = parse_key(&n.key).ok().filter(|k| *k != me)?;
        let id = EndpointId::from_bytes(&key).ok()?;
        lookup.set_endpoint_info(addr_of(id, &n.addrs, relays));
        Some(id)
    }).collect()
}

/// A node's dialing address: its listed socket addresses and the relays in use.
fn addr_of(id: EndpointId, addrs: &[String], relays: &[RelayUrl]) -> EndpointAddr {
    let mut a = EndpointAddr::new(id);
    for sa in addrs.iter().filter_map(|x| x.parse::<SocketAddr>().ok()) { a = a.with_ip_addr(sa); }
    for url in relays { a = a.with_relay_url(url.clone()); }
    a
}

/// One gossip message: a certificate, revocation or key event, or an envelope to store.
fn gossip_received(node: &Node, content: &[u8]) {
    if let Some(r) = trust_message(node, content) {
        match r {
            Ok(true) => tracing::info!("gossip: new certificate, revocation or key event"),
            Ok(false) => {}
            Err(e) => tracing::warn!("gossip: refused a certificate, revocation or key event: {e:#}"),
        }
        return;
    }
    let env = match serde_json::from_slice::<Envelope>(content) {
        Ok(env) => env,
        Err(e) => { tracing::debug!("gossip: not an envelope: {e}"); return; }
    };
    if let Some(r) = take(node, env, "gossip") {
        tracing::info!("gossip: stored #{} {}", r.id, &r.env_id[..12]);
    }
}

/// Stores `env` from `source` unless it was refused and nothing changed since; remembers a refusal.
fn take(node: &Node, env: Envelope, source: &str) -> Option<Arc<crate::store::Row>> {
    let (id, writer, v1) = (env.id.clone(), env.node.clone(), env.v == currents_core::envelope::V1);
    let trust = *node.trust.borrow();
    if node.refused_from(source, &id) { return None; }
    node.ingest(env).unwrap_or_else(|e| {
        let e = if v1 && e.downcast_ref::<OneCopy>().is_none() { e.context(OneCopy::V1) } else { e };
        node.keep_refusal(&writer, &id, &e);
        node.note_refused(&id, source, trust, &e);
        None
    })
}

/// Stores envelopes oldest first, those of the same millisecond by id. Returns how many were new here. One session at a
/// time: the sessions after an absence all bring the same mail, and two storing it at once would each charge its
/// writer.
pub(crate) fn take_in_order(node: &Node, mut envs: Vec<Envelope>, source: &str) -> usize {
    envs.sort_by(|a, b| (&a.ts, &a.id).cmp(&(&b.ts, &b.id)));
    let _one = node.storing.lock().unwrap_or_else(|e| e.into_inner());
    if let Err(e) = node.look_for_own(&envs) {
        tracing::warn!("{} letters from {source} are left for the next exchange, as it can't be noted that this node lacks one of its own: {e:#}", envs.len());
        return 0;
    }
    envs.into_iter().filter_map(|e| take(node, e, source)).count()
}

/// What `peer`'s `certs` answer says of itself (whether it takes part in receipts) and the encryption keys in it.
/// `had`: what this question named, if it named a mark. Returns what the next one names, if it may.
fn take_keys(node: &Node, peer: EndpointId, network: &str, trust: &Resp, now: i64, had: Option<Had>) -> Option<Had> {
    let (mut failed, mut unknown) = (false, false);
    if trust.can("receipts", now) {
        let key = currents_core::keys::fmt_key(peer.as_bytes());
        if trust.can("fetches_receipts", now) { let _ = node.store.set_fetches_receipts(&key); }
        node.receipt_node(&key);
    }
    if let Some(record) = &trust.encryption_key {
        // A stale announcement near a clock boundary must not interrupt mail or revocation sync.
        if let Err(e) = record.verify(peer.as_bytes(), network, currents_core::now_millis())
            .and_then(|_| node.store.remember_encryption_key(record)) {
            tracing::warn!("refused encryption key from {}: {e:#}", peer.fmt_short());
        }
    }
    if let Err(e) = node.own_records(&trust.yours, network) { tracing::warn!("this node's own key records at {}: {e:#}", peer.fmt_short()); }
    if let Some(record) = &trust.hybrid_key {
        if record.verify(peer.as_bytes(), network, currents_core::now_millis()).is_ok() {
            if let Err(e) = node.key_shown(peer.as_bytes(), record.epoch, &record.x25519) { tracing::warn!("keeping which key a peer showed: {e:#}"); }
        }
        if let Err(e) = record.verify(peer.as_bytes(), network, currents_core::now_millis())
            .and_then(|_| node.store.remember_hybrid_key(record)) {
            tracing::warn!("refused hybrid encryption key from {}: {e:#}", peer.fmt_short());
            failed = true;
        }
    }
    let dropped = had.as_ref().map_or_else(|| node.store.kems_dropped(), |h| h.dropped);
    let before = had.and_then(|h| h.unknown);
    let mark = trust.keys_mark.clone().filter(|m| m.len() <= 64);
    if trust.hybrid_keys.is_empty() && trust.kems.is_empty() {
        return mark.filter(|_| !failed).map(|mark| Had { mark, unknown: before, dropped });
    }
    // Every six-hour record before any identity's: `Node::wrap_targets` relies on this order, so that a message written
    // meanwhile does not go to a node's long-lived key.
    let members = node.members.read().unwrap().clone();
    let member_nodes: std::collections::HashSet<_> = members.node_keys().into_iter().collect();
    for record in trust.hybrid_keys.iter().take(MAX_HYBRID_KEYS) {
        let checked = parse_key(&record.node).and_then(|n| {
            if n == node.me() { return Ok(()); }
            if !member_nodes.contains(&n) {
                unknown = true;
                return Ok(());
            }
            record.verify(&n, network, currents_core::now_millis())?;
            // The first of an interval stays. Another is no reason to ask for all records again.
            if let Some(first) = node.store.peer_hybrid_keys(std::slice::from_ref(&record.node), record.epoch)?.first() {
                if first.x25519 != record.x25519 || first.mlkem != record.mlkem {
                    crate::shut::conflict(&node.store.conn(), &record.node, record.epoch, 2)?;
                }
                return Ok(());
            }
            node.store.remember_hybrid_key(record)
        });
        if let Err(e) = checked {
            tracing::debug!("refused a relayed hybrid key record from {}: {e:#}", peer.fmt_short());
            failed = true;
        }
    }
    let kems = take_kems(node, &trust.kems, &peer.fmt_short().to_string());
    (failed, unknown) = (failed || kems.0, unknown || kems.1);
    let mark = mark.filter(|_| !failed)?;
    let unknown = before.or_else(|| unknown.then(|| key_records::known(&whom(node.known_identities(), &member_nodes))));
    Some(Had { mark, unknown, dropped })
}

/// Only records of identities this node may wrap to: a member node minting identities cannot fill the table. Whether one
/// failed its check, and whether one is of nobody known here.
pub(crate) fn take_kems(node: &Node, kems: &[currents_core::kem::IdentityKem], from: &str) -> (bool, bool) {
    let (mut failed, mut unknown) = (false, false);
    let members = node.members.read().unwrap().clone();
    let known = node.known_identities();
    if let Err(e) = node.store.keep_identity_kems(&known) { tracing::warn!("deleting ML-KEM key records of nobody known: {e:#}"); }
    for record in kems.iter().take(MAX_KEMS) {
        let key = parse_key(&record.key).ok();
        if key.is_some_and(|k| !known.contains(&k)) {
            unknown = true;
            continue;
        }
        if let Err(e) = node.take_kem(record, &members) {
            tracing::debug!("refused an ML-KEM key record from {from}: {e:#}");
            failed = true;
        }
    }
    (failed, unknown)
}

/// Those of `kems` that `take_kems` left out because they are of nobody known here.
fn of_nobody_yet(node: &Node, mut kems: Vec<currents_core::kem::IdentityKem>) -> Vec<currents_core::kem::IdentityKem> {
    kems.truncate(MAX_KEMS);
    if kems.is_empty() { return kems; }
    let known = node.known_identities();
    kems.retain(|r| parse_key(&r.key).is_ok_and(|k| !known.contains(&k)));
    kems
}

/// Takes those of `early` whose identity has become known since, by the same checks, and leaves the others in it.
fn take_early(node: &Node, early: &mut Vec<currents_core::kem::IdentityKem>, peer: &EndpointId) {
    if early.is_empty() { return; }
    take_kems(node, early, &peer.fmt_short().to_string());
    *early = of_nobody_yet(node, std::mem::take(early));
}

/// Whose key records this node takes.
fn whom(mut known: std::collections::HashSet<[u8; 32]>, nodes: &std::collections::HashSet<[u8; 32]>) -> std::collections::HashSet<[u8; 32]> {
    known.extend(nodes);
    known
}

/// The first question of a sync, given what the last one with this peer left. That is used up: if the peer cannot answer
/// (an older build runs there now), the next sync asks `certs`.
fn ask_trust(node: &Node, had: &mut Option<Had>) -> (Req, Option<Had>) {
    let same = |digest: &[u8; 32]| {
        let nodes = node.members.read().unwrap().node_keys().into_iter().collect();
        *digest == key_records::known(&whom(node.known_identities(), &nodes))
    };
    match had.take().filter(|h| h.dropped == node.store.kems_dropped() && h.unknown.as_ref().is_none_or(same)) {
        Some(h) => (Req::CertsSince { mark: h.mark.clone() }, Some(h)),
        None => (Req::Certs, None),
    }
}

/// What a session with a peer leaves for the next one.
#[derive(Default)]
struct Kept {
    /// The last attachment it asked for.
    blob: String,
    lacking: Lacking,
    /// An attachment was asked for without the pause (`SyncProto::back`), and none has come since.
    hurried: bool,
    /// The key records it has from there.
    keys: Option<Had>,
    compared: BTreeMap<String, Compared>,
    quiet: Option<Quiet>,
    /// The peer said that there is something new.
    prompted: bool,
    /// The way through the peer's key event logs, where they have more than one page.
    kel: Option<KelLook>,
    /// When the last one of these that is through began: this node was told all key events that the peer had then. One of a
    /// name that it did not trust yet is refused, and comes with the next way.
    kel_as_of: Option<i64>,
    look: Option<Look>,
    /// It was said that days of this peer are left out.
    days_told: bool,
    /// It answers questions about changes of currents (`put_back`). An older one is never asked, and its line gets quiet.
    gives_changes: bool,
}

/// A look through a peer's days, from the newest back, that needs more than MAX_ID_PAGES: the next session goes on in `day`
/// after the id `after`. Only at its end this node has all that the peer had when it `began` (`Node::synced`).
#[derive(Clone)]
struct Look {
    began: i64,
    /// `Kept::kel_as_of` when it began: letters signed with keys of later events may have been refused.
    kel_as_of: Option<i64>,
    day: String,
    after: String,
}

/// A way through a peer's key event logs. One that needs more than MAX_KEL_PAGES goes on in the next session to its end,
/// whatever this node comes to trust meanwhile; so it has one, however long the logs are that others made. After that the
/// next session asks from the last page on, as long as the trust is the same, for WHOLE_EVERY.
#[derive(Clone, Copy)]
struct KelLook {
    /// `Req::Kel { after }` goes on here.
    after: i64,
    /// The trust generation and the time when it began.
    trust: u64,
    at: std::time::Instant,
    began: i64,
    through: bool,
}

/// This node has all that `peer` had at `began`. A later time stands, unless this node's clock was set back since.
fn note_synced(node: &Node, peer: &EndpointId, began: i64) {
    if let Err(e) = block_in_place(|| node.note_exchange(peer.as_bytes(), began)) { tracing::warn!("when {} was last reached can't be noted: {e:#}", peer.fmt_short()); }
    let mut synced = node.synced.lock().unwrap();
    let at = synced.entry(*peer.as_bytes()).or_insert(began);
    if *at < began || *at > currents_core::now_millis() { *at = began; }
}

/// After a whole sync on a connection that stays open (`Lines`): what the next one asks first.
struct Quiet {
    /// `Connection::stable_id`. On a new connection, so after a restart of either node, everything is asked.
    conn: usize,
    /// The peer's mark (`seen_by`).
    seen: String,
    /// This node's `Node::trust` then. Once it knows others it may take what it refused.
    trust: u64,
    /// `Store::undropped` then: a key grant may make it want a letter that it had dropped.
    undropped: u64,
    whole: std::time::Instant,
}

/// Everything is asked this often even if the peer says that nothing changed.
const WHOLE_EVERY: Duration = Duration::from_secs(600);
/// A connection that stayed open and has no answer for this long is given up for a new one: after a sleep, or in another
/// network, the other end may be gone without a word.
const LINE_WAIT: Duration = Duration::from_secs(10);
/// The same where the peer has just spoken on another connection. One that is only slow gets another connection, and loses nothing.
const DOUBTED_WAIT: Duration = Duration::from_secs(2);
/// How long one sync waits in all for answers on a guest's own connections (`SaidOn`), so that one that opens more and more of them doesn't
/// hold it up: the dialling stands still meanwhile. One that the guest has closed again costs next to nothing of it.
const SAID_ON_WAIT: Duration = Duration::from_secs(4);

/// Attachments a peer did not have, or had damaged: when it was asked last, and how long it is not asked again: 30 s,
/// then each time twice as long, up to a day. One nobody holds any more would otherwise be asked for at every sync for
/// good. One that may be larger than it was asked for then is asked for at once.
#[derive(Default)]
struct Lacking(HashMap<String, (std::time::Instant, Duration, usize)>);

impl Lacking {
    const LONGEST: Duration = Duration::from_secs(86_400);

    fn due(&self, id: &str, cap: usize, now: std::time::Instant) -> bool {
        self.0.get(id).is_none_or(|(at, wait, asked)| cap > *asked || now.duration_since(*at) >= *wait)
    }

    fn missed(&mut self, id: String, cap: usize, now: std::time::Instant) { self.again(id, cap, now, Duration::from_secs(30)); }

    /// The line broke, as when the other node ends with its command: that says nothing of what the peer has. Asked for again after a
    /// second, then each time twice as long.
    fn broke(&mut self, id: String, cap: usize, now: std::time::Instant) { self.again(id, cap, now, Duration::from_secs(1)); }

    /// Asked for at the next sync; the one after waits as long as it would have.
    fn at_once(&mut self, id: &str) {
        if let Some((at, wait, _)) = self.0.get_mut(id) { *at = at.checked_sub(*wait).unwrap_or(*at); }
    }

    fn again(&mut self, id: String, cap: usize, now: std::time::Instant, least: Duration) {
        let wait = self.0.get(&id).map_or(least, |(_, w, _)| (*w * 2).clamp(least, Self::LONGEST));
        self.0.insert(id, (now, wait, cap));
    }

    /// Forgets those no longer asked for: another peer had them, or their mail is gone.
    fn tidy(&mut self, now: std::time::Instant) {
        self.0.retain(|_, (at, ..)| now.duration_since(*at) < 2 * Self::LONGEST);
    }
}

/// A day that was compared id by id. It can differ for good: the peer holds mail this node refuses, or mail it does not
/// list. While both hashes and `Store::undropped` stay as they were, only the ids in `left`, which this node lacks, can
/// still be wanted.
struct Compared {
    theirs: String,
    mine: Option<String>,
    undropped: u64,
    left: Vec<String>,
    at: std::time::Instant,
}

/// How long every sync with a peer must fail before the log (a warning) and `whoami` say so.
pub const LOST_AFTER: Duration = Duration::from_secs(600);
/// The warning comes again after this long, as long as no sync works.
const LOST_AGAIN: Duration = Duration::from_secs(6 * 3600);

/// A peer whose syncs have all failed since `since`.
pub struct Lost {
    since: std::time::Instant,
    warned: Option<std::time::Instant>,
    /// A failure was logged at info because the peer was scoped then. It may have failed before it was scoped.
    told_scoped: bool,
    /// This node has an address or a relay to dial it at, or has synced with it before. For any other peer (one that
    /// can only dial us) failing is the normal state, and nothing is said.
    dialable: bool,
}

impl Lost {
    /// For how long, once that is worth telling.
    pub fn long(&self, now: std::time::Instant) -> Option<Duration> {
        Some(now.saturating_duration_since(self.since)).filter(|d| self.dialable && *d >= LOST_AFTER)
    }

    /// The same when a warning is due, which counts as given.
    fn warn(&mut self, now: std::time::Instant) -> Option<Duration> {
        let long = self.long(now)?;
        if self.warned.is_some_and(|at| now.saturating_duration_since(at) < LOST_AGAIN) { return None; }
        self.warned = Some(now);
        Some(long)
    }
}

#[cfg(test)]
impl Lost {
    pub(crate) fn just_now() -> Lost { Lost { since: std::time::Instant::now(), warned: None, told_scoped: false, dialable: true } }
}

/// Logs how a sync with `peer` that began at `began` ended, and keeps `Node::lost`.
fn note_sync(node: &Node, peer: EndpointId, dialable: bool, began: std::time::Instant, now: std::time::Instant, ended: &Result<usize, String>) {
    let key: &PublicKey = peer.as_bytes();
    let (id, scoped) = (peer.fmt_short(), node.members.read().unwrap().is_scoped(key));
    let error = match ended {
        Ok(new) => {
            node.note_heard(key, began);
            if *new > 0 { tracing::info!("periodic sync with {id}: {new} new"); }
            // A scoped node gets mail only through sync (no gossip), so a failing sync with one is logged at info at
            // once: its first failure, and when it works again (the failures in between stay at debug).
            match node.lost.lock().unwrap().remove(key) {
                Some(l) if scoped && l.told_scoped => tracing::info!("periodic sync with scoped node {id} works again"),
                Some(l) if l.warned.is_some() => tracing::info!("periodic sync with {id} works again after {} min",
                                                                 now.saturating_duration_since(l.since).as_secs() / 60),
                _ => {}
            }
            return;
        }
        Err(e) => e,
    };
    let (first, long) = {
        let mut lost = node.lost.lock().unwrap();
        let l = lost.entry(*key).or_insert(Lost { since: began, warned: None, told_scoped: false, dialable });
        l.dialable = dialable;
        let first = scoped && !l.told_scoped;
        l.told_scoped |= scoped;
        (first, l.warn(now))
    };
    if first {
        tracing::info!("periodic sync with {id} failed (scoped node; later failures at debug): {error}");
    } else {
        tracing::debug!("periodic sync with {id} failed: {error}");
    }
    if let Some(long) = long {
        tracing::warn!("no sync with {} ({id}) has worked for {} min, so mail between it and this node may be waiting; \
                        still trying. Last error: {error}", node.host_name(&fmt_key(key)), long.as_secs() / 60);
    }
}

/// The running sync sessions. A session that panicked ends like any other: were its peer still taken for busy, it would
/// not be dialled again until the node restarts.
struct Sessions<T> {
    running: tokio::task::JoinSet<T>,
    ends: HashMap<EndpointId, tokio::task::AbortHandle>,
    peers: HashMap<tokio::task::Id, EndpointId>,
}

impl<T: Send + 'static> Sessions<T> {
    fn new() -> Self {
        Sessions { running: tokio::task::JoinSet::new(), ends: HashMap::new(), peers: HashMap::new() }
    }

    fn has(&self, peer: &[u8; 32]) -> bool {
        self.peers.values().any(|p| p.as_bytes() == peer)
    }

    fn start(&mut self, peer: EndpointId, session: impl std::future::Future<Output = T> + Send + 'static) {
        let task = self.running.spawn(session);
        self.peers.insert(task.id(), peer);
        self.ends.insert(peer, task);
    }

    fn give_up(&self, peer: &EndpointId) {
        if let Some(task) = self.ends.get(peer) { task.abort(); }
    }

    /// The next session that has ended, if any.
    fn ended(&mut self) -> Option<(EndpointId, Result<T, tokio::task::JoinError>)> {
        let (id, out) = match self.running.try_join_next_with_id()? {
            Ok((id, out)) => (id, Ok(out)),
            Err(e) => (e.id(), Err(e)),
        };
        let peer = self.peers.remove(&id)?;
        self.ends.remove(&peer);
        Some((peer, out))
    }
}

/// The peers of one round of syncs, a few at a time: all at once, 200 guests cost 200 threads and as many times the
/// memory of one session.
#[derive(Default)]
struct Round {
    left: std::collections::VecDeque<EndpointId>,
    at_once: usize,
}

impl Round {
    /// A few start at once, and the next few STEP later.
    const STEP: Duration = Duration::from_millis(200);
    const FEW: usize = 8;

    /// Begins a new round, first with those the last one had not come to. All have started after a third of `every`.
    fn begin(&mut self, peers: &[EndpointId], every: Duration) {
        self.left.retain(|p| peers.contains(p));
        let more: Vec<_> = peers.iter().filter(|p| !self.left.contains(p)).copied().collect();
        self.left.extend(more);
        let steps = (every.as_millis() / 3 / Self::STEP.as_millis()).max(1) as usize;
        self.at_once = peers.len().div_ceil(steps).max(Self::FEW);
    }

    fn next(&mut self) -> Vec<EndpointId> {
        self.left.drain(..self.at_once.min(self.left.len())).collect()
    }
}

/// The peers that say they have something, by their turn. A few syncs start at a time, computers trusted in full first and then whoever
/// waits longest: when 200 guests say so at once, or go on saying so, this node still serves its own agents, and no guest is left out.
/// The price: the loop comes round each 350 ms while hints wait, so the last of 200 guests has its turn after about 9 s,
/// and after about 18 s on a computer with two processors or fewer, where half as many start.
#[derive(Default)]
struct Hints {
    waiting: HashMap<[u8; 32], u64>,
    turn: u64,
}

impl Hints {
    /// One that waits already keeps its place.
    fn extend(&mut self, peers: impl IntoIterator<Item = [u8; 32]>) {
        for p in peers {
            self.turn += 1;
            self.waiting.entry(p).or_insert(self.turn);
        }
    }

    fn has(&self, peer: &[u8; 32]) -> bool { self.waiting.contains_key(peer) }

    fn remove(&mut self, peer: &[u8; 32]) -> bool { self.waiting.remove(peer).is_some() }

    /// How many start at a time on a computer with so many processors.
    fn few(processors: usize) -> usize { if processors > 2 { Round::FEW } else { Round::FEW / 2 } }

    /// The next FEW of those that MAY start now.
    fn next(&self, few: usize, may: impl Fn(&[u8; 32]) -> bool, guest: impl Fn(&[u8; 32]) -> bool) -> std::collections::HashSet<[u8; 32]> {
        let mut all: Vec<_> = self.waiting.iter().filter(|(k, _)| may(k)).map(|(k, turn)| (guest(k), *turn, *k)).collect();
        all.sort_unstable();
        all.into_iter().take(few).map(|(.., k)| k).collect()
    }
}

#[derive(Clone)]
struct Ctx {
    endpoint: Endpoint,
    node: Arc<Node>,
    lookup: MemoryLookup,
    /// The relays in use (the trust file's, then config "relay"), followed as the trust file changes.
    relays: Arc<std::sync::RwLock<RelayMap>>,
    /// Config "relay": this node's own additions ("n0" opts in to iroh's public relays).
    local_relay: Vec<String>,
    sender: GossipSender,
    gate: MemberGate,
    sync: SyncProto,
    /// The peers that are being dialled for a sync, and since when.
    dialling: Arc<std::sync::Mutex<HashMap<EndpointId, std::time::Instant>>>,
    /// The connection that the running sync with each peer asks on.
    asking: Asking,
}

/// By peer: the connection, whether `Ctx::doubt` is looking whether anybody is there, and whether its question there waits for the answer.
type Asking = Arc<std::sync::Mutex<HashMap<EndpointId, (Connection, bool, Arc<AtomicBool>)>>>;

/// Takes a peer off `Ctx::asking` when its sync ends.
struct Asks(Asking, EndpointId);

impl Asks {
    fn on(&self, conn: &Connection) { self.0.lock().unwrap().insert(self.1, (conn.clone(), false, Default::default())); }
}

impl Drop for Asks {
    fn drop(&mut self) { self.0.lock().unwrap().remove(&self.1); }
}

/// Takes a peer off `Ctx::dialling`, also when the sync is given up.
struct Dialling(Arc<std::sync::Mutex<HashMap<EndpointId, std::time::Instant>>>, EndpointId);

impl Drop for Dialling {
    fn drop(&mut self) { self.0.lock().unwrap().remove(&self.1); }
}

/// What `Node::note_refused` calls a sync with `peer`.
fn source(peer: &EndpointId) -> String {
    format!("sync from {}", peer.fmt_short())
}

/// A second that took this long by the clock: the program stood still. The other side has given up its connections by then.
pub(crate) const STOOD_STILL: Duration = Duration::from_secs(30);

/// How often `gone` gives a sign of life, and looks what came.
const SIGN: Duration = Duration::from_millis(100);
/// How long nothing at all may come on a connection while the same node is heard on another one.
const SILENT: Duration = Duration::from_secs(1);

/// How many times as long `gone` waits on a connection that loses more than one packet in fifty: there a second without a sign, and two
/// without an answer, come about by chance (measured: 18 times in 117,607 looks, and each answer was there within seven
/// seconds; with these times once in 117,420, on a connection too new to have shown a loss).
const LOSSY: u32 = 4;

/// What `gone` finds.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Gone {
    /// Something of an answer comes, or the connection has ended meanwhile.
    No,
    /// Nothing comes.
    Yes,
    /// The program was ended and runs again: nothing at all comes here, but on another connection of that node.
    Back,
}

/// What had come on a connection: bytes, and parts of answers.
fn came(conn: &Connection) -> (u64, u64) {
    let stats = conn.stats();
    (stats.udp_rx.bytes, stats.frame_rx.stream)
}

/// Whether nobody is there any more on `conn`, on which `before` had come before anything was asked there. `others`: the open connections of
/// the same node now, which only it can have. The signs are empty datagrams: the other end acknowledges them by itself, also while its
/// program is busy, in every version so far, and nothing waits for them.
async fn gone(conn: &Connection, before: (u64, u64), others: impl Fn() -> Vec<Connection>) -> Gone {
    let trip = |c: &Connection| c.paths().iter().map(|p| p.rtt()).max().unwrap_or_default();
    let sign = |c: &Connection| c.send_datagram(Bytes::new()).is_ok();
    // By connection: the bytes it had, and when it last had more.
    let mut heard: HashMap<usize, (u64, Option<Duration>)> = HashMap::new();
    // Counted by looks and not by the clock: where this computer stood still, it could not hear anything.
    let (mut looked, mut signed) = (Duration::ZERO, true);
    loop {
        let others = others(); // a program that has just started closes one and opens the next
        for c in &others {
            heard.entry(c.stable_id()).or_insert_with(|| (came(c).0, None));
            sign(c);
        }
        signed &= sign(conn);
        tokio::time::sleep(SIGN).await;
        looked += SIGN;
        for c in &others {
            let (has, (had, at)) = (came(c).0, heard.get_mut(&c.stable_id()).expect("entered above"));
            if has != *had { (*had, *at) = (has, Some(looked)); }
        }
        let now = came(conn);
        if conn.close_reason().is_some() || now.1 != before.1 { return Gone::No; }
        // The last signs also need the time to come back.
        let trips = SILENT / 2 + others.iter().map(trip).max().unwrap_or_default().max(trip(conn)) * 2;
        let lossy = { let s = conn.stats(); s.lost_packets * 50 > s.udp_tx.datagrams };
        let silent = SILENT.max(trips) * if lossy { LOSSY } else { 1 };
        // Heard elsewhere just now: so neither the line nor the other computer stands still. Without signs silence says nothing of that.
        if signed && now.0 == before.0 && looked >= silent && heard.values().any(|(_, at)| at.is_some_and(|at| looked - at < SILENT / 2)) { return Gone::Back; }
        // Something comes, only no answer: somebody is there, and losses may not have shown yet.
        let answer = DOUBTED_WAIT.max(trips) * if lossy { LOSSY } else if now.0 != before.0 { 2 } else { 1 };
        if looked >= answer { return Gone::Yes; }
    }
}

impl Ctx {
    /// `peer` has just said that it has something, while a sync with it runs. If its program was ended in the middle of that one and runs
    /// again, as in a sandbox after each command, nobody answers on that connection any more, and what it has would wait until the
    /// connection times out. So a small question goes there; where neither an answer nor anything else comes back (`gone`), the connection
    /// is closed, and with it that sync ends.
    fn doubt(&self, peer: EndpointId, network: String) {
        let (conn, waits) = match self.asking.lock().unwrap().get_mut(&peer) {
            Some((conn, looking, waits)) if !*looking => { *looking = true; (conn.clone(), waits.clone()) }
            _ => return,
        };
        let before = came(&conn);
        // One question at a time, and never given up: the other end answers one after the other, so this one can wait behind a large file,
        // and versions up to 0.5.15 end the connection when they come to a question that nobody waits for any more.
        if !waits.swap(true, Relaxed) {
            let conn = conn.clone();
            tokio::spawn(async move {
                let req = Req::Get { ids: vec![] };
                if ask_for(&conn, &network, &req, max_resp(&req), Duration::from_secs(86_400), |_| Ok(())).await.is_ok() { waits.store(false, Relaxed); }
            });
        }
        let (open, this) = (self.sync.open.clone(), conn.stable_id());
        let others = move || -> Vec<Connection> { open.lock().unwrap().iter()
            .filter(|c| c.remote_id() == peer && c.stable_id() != this && c.close_reason().is_none()).cloned().collect() };
        let (lines, asking, back) = (self.sync.lines.clone(), self.asking.clone(), self.sync.back.clone());
        #[cfg(test)]
        let all = self.sync.found.clone();
        tokio::spawn(async move {
            let found = gone(&conn, before, others).await;
            #[cfg(test)]
            all.lock().unwrap().push(found);
            if found != Gone::No {
                if found == Gone::Back { back.lock().unwrap().insert(peer); }
                tracing::debug!("nobody is there any more on the connection of the sync with {}", peer.fmt_short());
                lines.end(&conn);
            }
            if let Some((c, looking, _)) = asking.lock().unwrap().get_mut(&peer) {
                if c.stable_id() == conn.stable_id() { *looking = false; }
            }
        });
    }

    fn thawed(&self) {
        tracing::info!("this program stood still for a while; connecting anew");
        let lines: Vec<Connection> = self.sync.lines.0.lock().unwrap().values().cloned().collect();
        for line in lines { self.sync.lines.end(&line); }
        *self.node.thawed.lock().unwrap() = Some(std::time::Instant::now());
        self.node.resync.notify_one();
    }

    /// Follow the trust file's relays: the endpoint gains relays newly listed and drops ones no longer listed.
    async fn refresh_relays(&self) {
        let entries = relay_entries(&self.node.members.read().unwrap(), &self.local_relay);
        let want = match relay_mode(&entries) {
            Ok(mode) => mode.relay_map(),
            Err(e) => return tracing::warn!("relays {entries:?} refused: {e:#}"),
        };
        let have = self.relays.read().unwrap().clone();
        let (old, new) = (have.urls::<Vec<RelayUrl>>(), want.urls::<Vec<RelayUrl>>());
        if old.iter().all(|u| want.contains(u)) && new.iter().all(|u| have.contains(u)) {
            return;
        }
        #[cfg(test)]
        if tests::relays_hang(&self.node) { std::future::pending::<()>().await; }
        for url in old.iter().filter(|u| !want.contains(u)) {
            self.endpoint.remove_relay(url).await;
        }
        for url in new.iter().filter(|u| !have.contains(u)) {
            if let Some(config) = want.get(url) {
                self.endpoint.insert_relay(url.clone(), config).await;
            }
        }
        tracing::info!("relays now {}", new.iter().map(|u| u.to_string()).collect::<Vec<_>>().join(", "));
        *self.relays.write().unwrap() = want;
    }


    async fn apply_trust(&self, trust: Resp, limit: usize) -> Result<()> {
        anyhow::ensure!(trust.certs.len() <= limit && trust.revocations.len() <= limit, "oversize certificate list");
        let node = self.node.clone();
        tokio::task::spawn_blocking(move || node.take_trust(&trust.revocations, &trust.certs)).await??;
        Ok(())
    }

    /// Pulls everything `peer` has that we lack. Returns how many envelopes were new here.
    async fn sync_with(&self, peer: EndpointId, kept: &mut Kept) -> Result<usize> {
        let node = &self.node;
        let lines = &self.sync.lines;
        let network = node.members.read().unwrap().network.clone();
        let (quiet, prompted) = (kept.quiet.take(), std::mem::take(&mut kept.prompted));
        self.sync.back.lock().unwrap().remove(&peer); // of a sync before this one
        let trust_before = *node.trust.borrow();
        let mut open = lines.get(&peer);
        let asks = Asks(self.asking.clone(), peer);
        if let Some(conn) = &open { asks.on(conn); }
        let wait = if self.sync.doubted.lock().unwrap().remove(&peer) { DOUBTED_WAIT } else { LINE_WAIT };
        // First whether anything is new there; that also shows whether the other end is still there. A peer that has just
        // said that there is something is asked for it at once.
        if let Some(conn) = open.clone().filter(|_| !prompted && !node.opts.no_receipts) {
            let quiet = quiet.filter(|q| {
                let why = if q.conn != conn.stable_id() { "another connection" } else if q.trust != trust_before { "this node trusts others now" }
                    else if q.undropped != node.store.undropped() { "a key was granted" } else if q.whole.elapsed() >= WHOLE_EVERY { "it is time" } else { return true };
                tracing::debug!("asking {} for everything: {why}", peer.fmt_short());
                false
            });
            let began = currents_core::now_millis();
            let since = quiet.as_ref().map_or_else(String::new, |q| q.seen.clone());
            match tokio::time::timeout(wait, self.take_receipts(&conn, &network, &peer, Some(since))).await {
                Ok(Ok(true)) if quiet.is_some() && !block_in_place(|| self.still_wants(&peer, kept))? => {
                    kept.quiet = quiet;
                    note_synced(node, &peer, began);
                    return Ok(0);
                }
                Ok(Ok(same)) => if quiet.is_some() {
                    tracing::debug!("asking {} for everything: {}", peer.fmt_short(), if same { "something was put off" } else { "it has something new" });
                },
                gone => {
                    tracing::debug!("the open connection to {} is of no use: {}", peer.fmt_short(), gone.map_or("no answer".into(), |r| r.map_or_else(|e| said(&e), |_| String::new())));
                    lines.end(&conn);
                    open = None;
                }
            }
        }
        // Before the first answer: what the peer gets from now on need not be in it.
        let began = currents_core::now_millis();
        // The first question on the open connection, too, waits no longer than that: a peer that says over a new connection
        // that it has something may have lost this one.
        let mut first = None;
        if let Some(conn) = open {
            let (ask, had) = block_in_place(|| ask_trust(node, &mut kept.keys));
            match tokio::time::timeout(wait, call(&conn, &network, &ask)).await {
                Ok(Ok(trust)) => first = Some((conn, trust, had)),
                _ => {
                    tracing::debug!("the open connection to {} is of no use", peer.fmt_short());
                    lines.end(&conn);
                }
            }
        }
        let opened;
        let (conn, mut trust, had) = match first {
            Some(first) => first,
            None => {
                self.dialling.lock().unwrap().insert(peer, std::time::Instant::now());
                let dialling = Dialling(self.dialling.clone(), peer);
                let connect = tokio::time::timeout(CONNECT_TIMEOUT, self.endpoint.connect(EndpointAddr::new(peer), SYNC_ALPN));
                tokio::pin!(connect);
                let mut left = SAID_ON_WAIT;
                loop {
                    tokio::select! {
                        biased;
                        // A guest that has just spoken is asked there first. If it doesn't answer on it, the dialling begins or goes on.
                        conn = self.sync.said_on.take(&peer), if !left.is_zero() => {
                            if !SaidOn::still_guest(node, &conn) { continue; }
                            asks.on(&conn);
                            // This question has a time of its own, so that no hint of the guest's gives it up as a dial that takes long.
                            self.dialling.lock().unwrap().remove(&peer);
                            let (ask, had) = block_in_place(|| ask_trust(node, &mut kept.keys));
                            let began = std::time::Instant::now();
                            if let Ok(Ok(trust)) = tokio::time::timeout(left.min(DOUBTED_WAIT), call(&conn, &network, &ask)).await {
                                drop(dialling);
                                break (conn, trust, had);
                            }
                            left = left.saturating_sub(began.elapsed());
                            self.dialling.lock().unwrap().insert(peer, std::time::Instant::now());
                        }
                        conn = &mut connect => {
                            let conn = conn.context("connect timed out")??;
                            drop(dialling);
                            opened = Opened(conn, lines.clone());
                            asks.on(&opened.0);
                            let (ask, had) = block_in_place(|| ask_trust(node, &mut kept.keys));
                            break (opened.0.clone(), call(&opened.0, &network, &ask).await?, had);
                        }
                    }
                }
            }
        };
        // Of a guest's node and its inviting node, the guest's keeps the connection.
        let (scoped_here, scoped_there) = (node.members.read().unwrap().is_scoped(peer.as_bytes()), trust.can("scoped", currents_core::now_millis()));
        if let Err(e) = block_in_place(|| node.store.set_guest_there(&currents_core::keys::fmt_key(peer.as_bytes()), scoped_there)) {
            tracing::warn!("keeping how a peer trusts this computer: {e:#}");
        }
        let (seen, keeps) = (trust.seen.take().filter(|_| scoped_here || scoped_there), scoped_there && !scoped_here);
        let now = currents_core::now_millis();
        {
            // Either end may have disabled gossip for this link. Full neighbours
            // already receive messages directly and need no extra dials.
            let scoped = trust.can("scoped", now) || node.members.read().unwrap().is_scoped(peer.as_bytes());
            let mut accepts = node.accepts_pull.lock().unwrap();
            if scoped && trust.can("pull", now) { accepts.insert(*peer.as_bytes()); } else { accepts.remove(peer.as_bytes()); }
            let mut says_end = node.says_end.lock().unwrap();
            if trust.can("fetches_receipts", now) && !node.opts.no_receipts { says_end.insert(*peer.as_bytes()); } else { says_end.remove(peer.as_bytes()); }
        }
        node.gives_receipts.lock().unwrap().insert(*peer.as_bytes(), !scoped_there || trust.can("guest_receipts", now));
        {
            let mut tells = node.tells_vouches.lock().unwrap();
            if scoped_there && !trust.can("guest_vouches", now) { tells.remove(peer.as_bytes()); } else { tells.insert(*peer.as_bytes()); }
        }
        // A scoped peer's anchors do not count (`full_node_keys`), so it is not asked about them.
        let day_anchors = trust.can("day_anchors", now) && !node.members.read().unwrap().is_scoped(peer.as_bytes());
        let anchor_ts = trust.can("anchor_ts", now);
        let gives_changes = trust.can("gives_changes", now);
        kept.gives_changes = gives_changes;
        let (key, fetches_receipts) = (currents_core::keys::fmt_key(peer.as_bytes()), trust.can("fetches_receipts", now));
        block_in_place(|| crate::people::heard(node, peer.as_bytes(), &trust.people));
        node.note_known_as(peer.as_bytes(), std::mem::take(&mut trust.known_as));
        node.hear_refusals(peer.as_bytes(), std::mem::take(&mut trust.refused));
        if let Some(theirs) = trust.relays.take() {
            if let Err(e) = block_in_place(|| note_relays(node, &key, &theirs)) { tracing::warn!("keeping which relays a peer uses: {e:#}"); }
        }
        let (kel_first, kel_more) = (std::mem::take(&mut trust.kel), trust.kel_more);
        // Whose the others are may come with the certificates and the letters of this same sync. A peer that is gone after it
        // isn't asked again, and then nobody could seal for whom it brought.
        let mut early = Vec::new();
        block_in_place(|| {
            kept.keys = take_keys(node, peer, &network, &trust, now, had);
            early = of_nobody_yet(node, std::mem::take(&mut trust.kems));
            if let Err(e) = node.note_turned_away(&trust.turned_away, peer.as_bytes()) {
                tracing::warn!("telling of letters that were not taken: {e:#}");
            }
        });
        if trust.more_trust {
            // Only a peer advertising a truncated list receives this request.
            // The question names the issuer, so a scoped peer is asked about itself alone.
            let issuers = {
                let members = node.members.read().unwrap();
                if members.is_scoped(peer.as_bytes()) { vec![*peer.as_bytes()] } else { members.node_keys() }
            };
            for key in issuers {
                let issuer = currents_core::keys::fmt_key(&key);
                let page = call(&conn, &network, &Req::CertsFor { issuer: issuer.clone() }).await?;
                anyhow::ensure!(!page.more_trust && page.certs.iter().all(|c| c.node == issuer)
                    && page.revocations.iter().all(|r| r.node == issuer), "invalid issuer trust response");
                self.apply_trust(page, crate::store::MAX_CERTS_PER_NODE as usize).await?;
            }
        } else {
            self.apply_trust(trust, crate::store::MAX_SYNC_CERTS).await?;
        }
        block_in_place(|| take_early(node, &mut early, &peer));
        // Key event logs before envelopes (mail from a rotated key needs the rotation), paged.
        let mut kel_complete = true;
        let (mut kel, mut more, mut prev_after) = (kel_first, kel_more, 0i64);
        let resume = kept.kel.filter(|l| !l.through || l.trust == trust_before && l.at.elapsed() < WHOLE_EVERY);
        let way = match resume {
            Some(l) if l.through => KelLook { began, ..l }, // all up to its last page is here
            Some(l) => l,
            None => KelLook { after: 0, trust: trust_before, at: std::time::Instant::now(), began, through: false },
        };
        let mut pages = 0;
        let mut resumed = false;
        let mut saved = resume.map_or(0, |l| l.after);
        let mut refused: Vec<Vec<u8>> = Vec::new(); // looked at together, log by log
        loop {
            anyhow::ensure!(kel.len() <= crate::kel::SYNC_PAGE, "oversize key event log page");
            let n = node.clone();
            refused = tokio::task::spawn_blocking(move || {
                let mut new = false;
                for raw in &kel {
                    let Some(b) = currents_core::b64u_decode(raw) else { tracing::debug!("sync: refused a key event log object: not base64url"); continue };
                    match n.store_kel(&b, false) {
                        Ok(taken) => new |= taken,
                        Err(e) => { tracing::debug!("sync: refused a key event log object: {e:#}"); refused.push(b); }
                    }
                }
                match n.take_whole_logs(&mut refused) {
                    Ok(taken) => new |= taken,
                    Err(e) => tracing::warn!("sync: key event logs looked at as a whole: {e:#}"),
                }
                if new {
                    n.refresh();
                    n.kel_duties();
                }
                refused
            }).await?;
            pages += 1;
            let Some(next_after) = more else {
                kept.kel = (pages > 1).then_some(KelLook { after: prev_after, through: true, ..way });
                kept.kel_as_of = Some(way.began);
                break;
            };
            anyhow::ensure!(next_after > prev_after, "non-increasing kel_more");
            // After each page: a session that breaks off is gone on with there.
            if next_after > saved {
                saved = next_after;
                kept.kel = Some(KelLook { after: next_after, through: false, ..way });
            }
            if pages >= MAX_KEL_PAGES {
                kel_complete = false;
                break;
            }
            let ask_after = if !resumed {
                resumed = true;
                match resume {
                    Some(l) if l.after > next_after => l.after,
                    _ => next_after,
                }
            } else {
                next_after
            };
            let page = call(&conn, &network, &Req::Kel { after: ask_after }).await?;
            if ask_after > next_after && page.kel.is_empty() && page.kel_more.is_none() {
                // Peer's KEL rowids shrank (e.g. recreated store): restart from page 2.
                (kept.kel, saved) = (None, 0);
                prev_after = next_after;
                let page = call(&conn, &network, &Req::Kel { after: next_after }).await?;
                (kel, more) = (page.kel, page.kel_more);
            } else {
                prev_after = ask_after;
                (kel, more) = (page.kel, page.kel_more);
            }
        }
        // Before the days are compared: each of these is among this node's then.
        let unlisted = block_in_place(|| node.unlisted(peer.as_bytes()))?;
        let (theirs, left_out) = call_days(&conn, &network, now).await?;
        if left_out > 0 && !std::mem::replace(&mut kept.days_told, true) {
            tracing::warn!("{} lists {left_out} days that are none or are over the newest {MAX_SYNC_DAYS}: they are left out", node.host_name(&key));
        }
        // A scoped peer holds only the mail it is served, so its days are compared with that part of ours. No cutoff:
        // old mail that relay_days keeps us from serving is still held on both sides. A day can still differ for good
        // (`Compared`).
        let (n2, peer_key, undropped) = (node.clone(), *peer.as_bytes(), node.store.undropped());
        let mine = tokio::task::spawn_blocking(move || {
            n2.store.served_day_hashes(&crate::store::Served { cutoff_ms: 0, ..n2.served_for(&peer_key) })
        }).await??;
        for (day, id) in unlisted {
            // Alike: it has all that this node has of that day.
            let listed = theirs.contains_key(&day) && theirs.get(&day) == mine.get(&day)
                || call(&conn, &network, &Req::Ids { day, after: id[..id.len() - 1].into() }).await?.ids.contains(&id);
            if listed { block_in_place(|| node.note_listed(peer.as_bytes(), &id))?; }
        }
        let differ: Vec<String> = theirs.iter().filter(|(d, h)| mine.get(*d) != Some(*h)).map(|(d, _)| d.clone()).collect();
        if day_anchors {
            let now = currents_core::now_millis();
            let recent = (0..=currents_core::anchor::DAYS).map(|b| currents_core::anchor::day_of(now - b * 86_400_000));
            let mut days: Vec<String> = recent.chain(differ.iter().cloned()).collect();
            days.sort();
            days.dedup();
            self.take_anchors(&conn, &network, &days, anchor_ts).await?;
            for day in &days {
                self.prove_day(&conn, &network, day, theirs.get(day)).await?;
            }
        }
        kept.compared.retain(|d, c| theirs.get(d) == Some(&c.theirs) && mine.get(d) == c.mine.as_ref()
                                    && c.undropped == undropped && c.at.elapsed() < COMPARED_FOR);
        // A way that began under another trust: what was refused on it is asked for again next time.
        let (mut added, mut remembered) = (0, kel_complete && way.trust == trust_before);
        let source = source(&peer);
        // Agents read mail in the order it was stored, and ids, the order it is fetched in, are random.
        let (mut held, mut bytes, mut since) = (Vec::new(), 0, std::time::Instant::now());
        let store = |envs| {
            let (n, src) = (node.clone(), source.clone());
            tokio::task::spawn_blocking(move || take_in_order(&n, envs, &src))
        };
        // Newest day first: of a backlog too long to hold (a new peer, one back after days away) today's mail comes in
        // the first part, not after every older day. Within a part it comes last, so when a writer is over its share
        // (`Node::charge`), its newest mail is what waits.
        let look = kept.look.clone();
        let (look_began, kel_as_of) = look.as_ref().map_or((began, kept.kel_as_of), |l| (l.began, l.kel_as_of));
        let mut whole = kel_as_of.map(|at| at.min(look_began));
        let fetched: Result<()> = async {
            let mut id_pages = 0usize;
            'days: for day in differ.into_iter().rev() {
                let known = kept.compared.get(&day).map(|c| &c.left);
                // What is new since a look began that isn't through yet gets half the pages, so that the look goes on.
                let newer = look.as_ref().is_some_and(|l| day > l.day);
                let goes_on = look.as_ref().filter(|l| known.is_none() && l.day == day && !l.after.is_empty());
                let (mut after, mut left) = (goes_on.map(|l| l.after.clone()).unwrap_or_default(), Vec::new());
                loop {
                    let page: Vec<String> = match known {
                        Some(ids) => ids[ids.partition_point(|id| *id <= after)..].iter().take(IDS_PER_GET).cloned().collect(),
                        None => {
                            if newer && id_pages >= MAX_ID_PAGES / 2 {
                                remembered = false; // the next look has it
                                continue 'days;
                            }
                            if id_pages >= MAX_ID_PAGES {
                                remembered = false;
                                kept.look = Some(Look { began: look_began, kel_as_of, day, after });
                                whole = None;
                                return Ok(());
                            }
                            id_pages += 1;
                            call(&conn, &network, &Req::Ids { day: day.clone(), after: after.clone() }).await?.ids
                        }
                    };
                    anyhow::ensure!(page.len() <= IDS_PER_GET, "oversize id page");
                    for id in &page {
                        anyhow::ensure!(currents_core::envelope::is_id(id) && id > &after, "invalid peer id page");
                        after.clone_from(id);
                    }
                    let (n, ids, from) = (node.clone(), page.clone(), source.clone());
                    let (lacking, missing) = tokio::task::spawn_blocking(move || -> Result<(Vec<String>, Vec<String>)> {
                        let mut lacking = Vec::new();
                        for id in ids {
                            if !n.store.has(&id)? {
                                lacking.push(id);
                            }
                        }
                        let missing = lacking.iter().filter(|id| !n.refused_from(&from, id)).cloned().collect();
                        Ok((lacking, missing))
                    }).await??;
                    if left.len() <= COMPARED_IDS { left.extend(lacking); } // more is not kept below
                    let mut rest = missing.as_slice();
                    while !rest.is_empty() {
                        let resp = call(&conn, &network, &Req::Get { ids: rest.to_vec() }).await?;
                        let taken = resp.taken.context("missing envelope count")?;
                        anyhow::ensure!((1..=rest.len()).contains(&taken) && resp.envelopes.len() <= taken,
                                        "invalid envelope count");
                        for raw in resp.envelopes {
                            let env: Envelope = serde_json::from_str(&raw)?;
                            anyhow::ensure!(rest[..taken].contains(&env.id), "unsolicited envelope");
                            bytes += raw.len();
                            held.push(env);
                        }
                        if bytes > HOLD_BYTES || since.elapsed() > HOLD_TIME {
                            added += store(std::mem::take(&mut held)).await?;
                            (bytes, since) = (0, std::time::Instant::now());
                        }
                        rest = &rest[taken..];
                    }
                    if page.len() < IDS_PER_GET {
                        break;
                    }
                }
                let kept_ids: usize = kept.compared.values().map(|c| c.left.len().max(1)).sum();
                if known.is_none() && goes_on.is_none() && kept_ids + left.len().max(1) <= COMPARED_IDS {
                    let (theirs, mine) = (theirs[&day].clone(), mine.get(&day).cloned());
                    kept.compared.insert(day, Compared { theirs, mine, undropped, left, at: std::time::Instant::now() });
                } else if known.is_none() {
                    remembered = false; // what is still wanted of that day is not known the next time
                }
            }
            kept.look = None;
            Ok(())
        }.await;
        added += store(held).await?; // also when the peer stopped answering halfway
        block_in_place(|| take_early(node, &mut early, &peer));
        fetched?;
        if gives_changes { self.take_changes(&conn, &network, &peer).await?; }
        // Receipts last, once this exchange brought the certificates and mail they refer to. One fetch per sync,
        // whether or not anything is held, acknowledging the last: the exchange looks the same.
        if fetches_receipts && !node.opts.no_receipts {
            self.take_receipts(&conn, &network, &peer, None).await?;
        }
        // Attachments: blobs our envelopes name that we lack. The id is the hash, so any peer can supply a copy.
        let blob_after = &mut kept.blob;
        let mut from_the_first = blob_after.is_empty();
        loop {
            let pending = block_in_place(|| node.store.missing_blobs(blob_after, IDS_PER_GET))?;
            let last_page = pending.len() < IDS_PER_GET;
            for id in pending {
                // Remember the attempt even if this connection times out. Retry misses after wrapping around.
                blob_after.clone_from(&id);
                let (cap, trust) = (block_in_place(|| node.store.blob_cap(&id))?, *node.trust.borrow());
                if !kept.lacking.due(&id, cap, std::time::Instant::now()) || node.refused_from(&source, &id) { continue; }
                if !block_in_place(|| node.fetch_now(&id, cap))? { continue; }
                let charged = match block_in_place(|| node.charge_blob(&id, cap as f64)) {
                    Ok(c) => c,
                    Err(e) => {
                        node.note_refused(&id, &source, trust, &e);
                        continue;
                    }
                };
                let most = 4 * cap.div_ceil(3) + (1 << 20);
                let answer = call_within(&conn, &network, &Req::Blob { id: id.clone() }, most).await;
                if let Err(e) = &answer { // the line broke, or it is larger than its letter says
                    let now = std::time::Instant::now();
                    if line_broke(e) { kept.lacking.broke(id.clone(), cap, now) } else { kept.lacking.missed(id.clone(), cap, now) }
                    // Its program runs again, perhaps for a second or two: asked at once. Not a second time before an attachment came:
                    // each time this one begins from the start.
                    if self.sync.back.lock().unwrap().remove(&peer) && !std::mem::replace(&mut kept.hurried, true) { kept.lacking.at_once(&id); }
                }
                let Some(b64) = answer?.blob else {
                    kept.lacking.missed(id, cap, std::time::Instant::now());
                    continue;
                };
                let data = block_in_place(|| currents_core::b64u_decode(&b64)
                    .filter(|d| (40..=cap).contains(&d.len()) && blake3::hash(d).to_hex().as_str() == id));
                charged.came(data.as_ref().map_or(0, Vec::len));
                match data {
                    Some(data) => {
                        block_in_place(|| node.store.put_blob(&id, &data, currents_core::now_millis()))?;
                        kept.hurried = false;
                        tracing::info!("blob {} ({} bytes) from {}", &id[..12], data.len(), peer.fmt_short());
                    }
                    None => {
                        tracing::warn!("blob {} from {} does not match its id", &id[..12], peer.fmt_short());
                        kept.lacking.missed(id, cap, std::time::Instant::now());
                    }
                }
            }
            if last_page {
                blob_after.clear();
                if !std::mem::replace(&mut from_the_first, true) { continue; } // those before the one it went on from
                kept.lacking.tidy(std::time::Instant::now());
                break;
            }
        }
        if let Some(seen) = seen.filter(|_| remembered && undropped == node.store.undropped() && fetches_receipts && !node.opts.no_receipts) {
            if keeps && !lines.is(&conn) {
                lines.put(&conn);
                let (sync, conn) = (self.sync.clone(), conn.clone());
                tokio::spawn(async move {
                    if let Err(e) = sync.accept(conn).await { tracing::debug!("an open connection ended: {e:#}"); }
                });
            }
            if lines.is(&conn) {
                kept.quiet = Some(Quiet { conn: conn.stable_id(), seen, trust: trust_before, undropped, whole: std::time::Instant::now() });
            }
        }
        // Days left out (`newest_days`) don't count against it: only the last `anchor::DAYS` are signed, always among the
        // newest, and otherwise old dates that somebody spread would keep every node from signing and from ending its old keys.
        if let Some(began) = whole { note_synced(node, &peer, began); }
        Ok(added)
    }

    /// After this node's folder was put back from an earlier copy: the changes of private currents that are shut here.
    async fn take_changes(&self, conn: &Connection, network: &str, peer: &EndpointId) -> Result<()> {
        let node = &self.node;
        let Some(n) = block_in_place(|| node.asks_for_changes(peer.as_bytes()))? else { return Ok(()) };
        let (mut after, mut all, asked, mut theirs, mut unsure) = (0, true, currents_core::now_millis(), None, Some(HashSet::new()));
        for _ in 0..MAX_ID_PAGES {
            let page = call(conn, network, &Req::Changes { after }).await?;
            let (whole, two) = page.whole.context("missing answer on changes")?;
            theirs = theirs.or(page.changes_at);
            match (&mut unsure, page.changes_unsure) {
                (Some(all), Some(some)) => all.extend(some.into_iter().take(crate::put_back::PAGE)),
                _ => unsure = None,
            }
            if two { return block_in_place(|| node.heard_of_two(n)); }
            anyhow::ensure!(page.ids.len() <= crate::put_back::PAGE && page.ids.iter().all(|id| currents_core::envelope::is_id(id)), "invalid page of changes");
            let (absent, _) = block_in_place(|| node.changes_lacking(&page.ids))?;
            let (mut rest, mut refused) = (absent.as_slice(), std::collections::HashMap::new());
            while !rest.is_empty() {
                let resp = call(conn, network, &Req::Get { ids: rest.to_vec() }).await?;
                let taken = resp.taken.context("missing envelope count")?;
                anyhow::ensure!((1..=rest.len()).contains(&taken) && resp.envelopes.len() <= taken, "invalid envelope count");
                let envs = resp.envelopes.iter().map(|raw| serde_json::from_str::<Envelope>(raw)).collect::<Result<Vec<_>, _>>()?;
                anyhow::ensure!(envs.iter().all(|e| rest[..taken].contains(&e.id)), "unsolicited envelope");
                let (n, src) = (node.clone(), source(peer));
                refused.extend(tokio::task::spawn_blocking(move || -> Result<Vec<(String, Envelope)>> {
                    take_in_order(&n, envs.clone(), &src);
                    let (absent, _) = n.changes_lacking(&envs.iter().map(|e| e.id.clone()).collect::<Vec<_>>())?;
                    Ok(envs.into_iter().filter(|e| absent.contains(&e.id)).map(|e| (e.id.clone(), e)).collect())
                }).await??);
                rest = &rest[taken..];
            }
            let (_, shut) = block_in_place(|| node.changes_lacking(&page.ids))?;
            // What opens here and doesn't count needs no key from the peer, who would take the question for that of a copy.
            let mut looked = block_in_place(|| node.judged_already(&refused))?;
            refused.retain(|id, _| !looked.contains(id));
            let ids: Vec<String> = shut.iter().chain(refused.keys()).cloned().collect();
            if !ids.is_empty() {
                let mut keys = call(conn, network, &Req::ChangeKeys { ids: ids.clone() }).await?.change_keys;
                keys.retain(|(id, _)| ids.contains(id));
                looked.extend(block_in_place(|| node.open_changes(peer.as_bytes(), asked, &keys, refused)));
            }
            let (absent, shut) = block_in_place(|| node.changes_lacking(&page.ids))?;
            all &= whole && absent.iter().chain(&shut).all(|id| looked.contains(id));
            match page.changes_more {
                Some(next) => { anyhow::ensure!(next > after, "non-increasing changes_more"); after = next; }
                None => {
                    if all { block_in_place(|| node.heard_changes_but(peer.as_bytes(), n, asked, theirs.unwrap_or(0), unsure.as_ref()))?; }
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    /// Fetches the receipts `peer` holds for this node and acknowledges the last ones. With `since`, whether nothing else
    /// has changed there either.
    async fn take_receipts(&self, conn: &Connection, network: &str, peer: &EndpointId, since: Option<String>) -> Result<bool> {
        let (n, key) = (self.node.clone(), currents_core::keys::fmt_key(peer.as_bytes()));
        let ack = n.receipt_acks.lock().unwrap().remove(&key).unwrap_or_default();
        let mut r = call(conn, network, &receipts_question(network, ack, since)?).await?;
        r.held.truncate(IDS_PER_GET);
        let same = r.same == Some(true);
        tokio::task::spawn_blocking(move || {
            let ack = n.take_receipts(&key, &r.held);
            n.receipt_acks.lock().unwrap().insert(key, ack);
        }).await?;
        Ok(same)
    }

    /// Whether a sync would ask `peer` for something it had all along: a letter that was put off (a writer over its share,
    /// no room) and may be taken now, an attachment, or the changes of currents after this folder was put back.
    fn still_wants(&self, peer: &EndpointId, kept: &Kept) -> Result<bool> {
        let (node, source, now) = (&self.node, source(peer), std::time::Instant::now());
        if kept.gives_changes && node.asks_for_changes(peer.as_bytes())?.is_some() { return Ok(true); }
        for id in kept.compared.values().flat_map(|c| &c.left) {
            if !node.refused_from(&source, id) && !node.store.has(id)? { return Ok(true); }
        }
        let mut after = String::new();
        loop {
            let page = node.store.missing_blobs(&after, IDS_PER_GET)?;
            for id in &page {
                if kept.lacking.due(id, node.store.blob_cap(id)?, now) && !node.refused_from(&source, id) { return Ok(true); }
            }
            match page.last() { Some(id) if page.len() == IDS_PER_GET => after.clone_from(id), _ => return Ok(false) }
        }
    }

    /// The peer's anchors for `days` where its set differs from this node's (`anchor::digest` or `digest_with_ts`).
    async fn take_anchors(&self, conn: &Connection, network: &str, days: &[String], anchor_ts: bool) -> Result<()> {
        let trusted: std::collections::HashSet<String> =
            self.node.members.read().unwrap().full_node_keys().iter().map(currents_core::keys::fmt_key).collect();
        for chunk in days.chunks(ANCHOR_DAYS_PER_REQ) {
            let (n2, c) = (self.node.clone(), chunk.to_vec());
            let mine = tokio::task::spawn_blocking(move || -> Result<Vec<(String, String)>> {
                c.into_iter().map(|d| {
                    let held = n2.store.anchors(&[d.clone()])?;
                    let dig = if anchor_ts { currents_core::anchor::digest_with_ts(&held) } else { currents_core::anchor::digest(&held) };
                    Ok((d, dig))
                }).collect()
            }).await??;
            // A peer whose trust file lists more nodes sends their anchors too: only this trust file's count, and an
            // answer over two per node and day is cut, not the session (it carries mail too).
            let mut anchors: Vec<_> = call(conn, network, &Req::Anchors { days: mine }).await?.anchors.into_iter()
                .filter(|a| trusted.contains(&a.node)).collect();
            let cap = chunk.len() * 2 * trusted.len();
            if anchors.len() > cap {
                tracing::warn!("a peer sent {} day anchors for {} days; taking {cap}", anchors.len(), chunk.len());
                anchors.truncate(cap);
            }
            let n2 = self.node.clone();
            tokio::task::spawn_blocking(move || for a in &anchors {
                if let Err(e) = n2.take_anchor(a, currents_core::now_millis()) { tracing::debug!("sync: refused a day anchor: {e:#}"); }
            }).await?;
        }
        Ok(())
    }

    /// For a fixed day whose set this node does not know: the peer's anchored id list, kept if it hashes to the fixed
    /// hash (`Node::take_proof`). Not asked of a peer that holds fewer ids for the day (`theirs`) than the set has.
    async fn prove_day(&self, conn: &Connection, network: &str, day: &str, theirs: Option<&String>) -> Result<()> {
        let count = |h: &str| h.split_once(':').and_then(|(n, _)| n.parse::<u64>().ok()).unwrap_or(0);
        let (n2, d) = (self.node.clone(), day.to_string());
        let fixed = tokio::task::spawn_blocking(move || -> Result<Option<String>> {
            Ok(if n2.needs_proof(&d)? { n2.fixed_day(&d)?.map(|f| f.hash) } else { None })
        }).await??;
        let Some(fixed) = fixed.filter(|f| theirs.is_some_and(|t| count(t) >= count(f))) else { return Ok(()) };
        let mut ids: Vec<String> = Vec::new();
        loop {
            let after = ids.last().cloned().unwrap_or_default();
            let page = call(conn, network, &Req::DayIds { day: day.to_string(), after: after.clone() }).await?.ids;
            anyhow::ensure!(page.len() <= IDS_PER_GET && ids.len() + page.len() <= count(&fixed) as usize, "oversize id page");
            let last = page.len() < IDS_PER_GET;
            for id in page {
                anyhow::ensure!(currents_core::envelope::is_id(&id) && id > *ids.last().unwrap_or(&after), "invalid peer id page");
                ids.push(id);
            }
            if last {
                let (n2, d) = (self.node.clone(), day.to_string());
                tokio::task::spawn_blocking(move || n2.take_proof(&d, ids)).await??;
                return Ok(());
            }
        }
    }
}

pub const TRUST_POLL: Duration = Duration::from_secs(1);

/// Adopts RAW, read from the trust file at PATH; whether that changed anything. None: the file holds something else by now (this node
/// writes it at every join, and adopts that itself) or can't be read, so there is nothing to adopt or to refuse.
pub(crate) fn take_trust(path: &std::path::Path, raw: &[u8], node: &Node) -> Result<Option<bool>> {
    // Nobody joins meanwhile, or a join that is newer than RAW would end with whom RAW leaves out (`invite::end_put_out`).
    let _still = crate::invite::trust_stands_still();
    // An edit that the store had no room for has put the file from before back (`invite::try_edit_trust`). One that can't be read now may be that.
    if !std::fs::read(path).is_ok_and(|now| now == raw) { return Ok(None); }
    match Config::parse_members(raw).and_then(|list| node.reload_members(&list)) {
        Err(_) if std::fs::read(path).is_ok_and(|now| now != raw) => Ok(None),
        r => r.map(Some),
    }
}

/// Re-reads the trust file every TRUST_POLL and adopts a change (Node::reload_members wakes open sessions);
/// `adopted` runs after each adopted change.
pub async fn watch_trust_file(cfg: Config, node: Arc<Node>, adopted: impl Fn()) {
    let mut last: Option<Vec<u8>> = None;
    let mut refused = false;
    let mut tick = tokio::time::interval(TRUST_POLL);
    loop {
        tick.tick().await;
        let raw = match std::fs::read(&cfg.members_file) {
            Ok(raw) => raw,
            Err(e) => {
                tracing::warn!("reading {}: {e}", cfg.members_file.display());
                continue;
            }
        };
        if last.as_ref() == Some(&raw) {
            continue;
        }
        if let Err(e) = crate::private_fs::check_writers(&cfg.members_file) {
            if !refused {
                tracing::warn!("local trust file refused, keeping the list in use: {e:#}");
                refused = true;
            }
            continue;
        }
        refused = false;
        match block_in_place(|| take_trust(&cfg.members_file, &raw, &node)) {
            Ok(None) => continue,
            Ok(Some(true)) => {
                // Held identities newly inside this node's names get their certificates now.
                block_in_place(|| node.certify_identities());
                adopted()
            }
            Ok(Some(false)) => {}
            Err(e) => {
                tracing::warn!("local trust file refused: {e:#}");
                // A temporary database failure can clear while the file stays the same.
                if e.downcast_ref::<rusqlite::Error>().is_some() { continue; }
            }
        }
        last = Some(raw);
    }
}

/// A gossiped certificate ({"cert": …}), revocation ({"revocation": …}) or key event log object ({"kel": base64url});
/// None for anything else (an envelope). Older nodes parse with unknown fields denied, so a {"kel": …} message is
/// not an envelope to them either, and is dropped.
pub(crate) fn trust_message(node: &Node, raw: &[u8]) -> Option<Result<bool>> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Msg { cert: Option<currents_core::Cert>, revocation: Option<currents_core::Revocation>, kel: Option<String> }
    let m: Msg = serde_json::from_slice(raw).ok()?;
    match (m.cert, m.revocation, m.kel) {
        (Some(c), None, None) => Some(node.take_cert(&c)),
        (None, Some(r), None) => Some(node.take_revocation(&r)),
        (None, None, Some(k)) => Some(currents_core::b64u_decode(&k).ok_or_else(|| anyhow::anyhow!("not base64url"))
            .and_then(|b| node.take_kel(&b, false))),
        _ => None,
    }
}

fn relay_mode(entries: &[String]) -> Result<RelayMode> {
    if entries.is_empty() { return Ok(RelayMode::Disabled); }
    if entries == ["n0"] { return Ok(RelayMode::Default); }
    let map = RelayMap::empty();
    for entry in entries {
        if entry == "n0" {
            map.extend(&RelayMode::Default.relay_map());
        } else {
            let url: RelayUrl = entry.parse().context("invalid relay URL")?;
            anyhow::ensure!(matches!(url.scheme(), "http" | "https") && url.host().is_some()
                && url.username().is_empty() && url.password().is_none()
                && url.path() == "/" && url.query().is_none() && url.fragment().is_none(),
                "relay must be n0 or an HTTP(S) origin without credentials");
            map.insert(url.clone(), Arc::new(url.into()));
        }
    }
    Ok(RelayMode::Custom(map))
}

/// How long a seed past retention stays once the node is in touch, so that what waited at other nodes too comes first.
pub(crate) const RETIRE_WAIT: Duration = Duration::from_secs(3600);

/// Since when, on a clock that nobody sets, the seeds of these intervals were found past retention with the node in touch.
#[derive(Default)]
pub(crate) struct Retiring(std::collections::HashMap<i64, std::time::Instant>);

impl Retiring {
    /// Deletes the seeds past retention, RETIRE_WAIT after the node was `in_touch`: a letter sealed to one may still wait
    /// at another node, and this node's clock alone doesn't say that the time is over. Before that the node keeps, under
    /// its store key, the content key of every stored envelope they open (an error keeps them for the next try).
    pub(crate) fn look(&mut self, node: &Node, keys: &crate::encryption_keys::EncryptionKeys, now: i64, at: std::time::Instant) -> Result<()> {
        let past: Vec<i64> = node.epoch_keys.read().unwrap().iter().map(|(e, _)| *e).filter(|e| crate::encryption_keys::EncryptionKeys::past(*e, now)).collect();
        if past.is_empty() || !node.in_touch(now)? { return Ok(()) }
        self.0.retain(|e, _| past.contains(e));
        for e in past { self.0.entry(e).or_insert(at); }
        let mut over = keys.retiring(now)?;
        over.retain(|(e, _)| self.0.get(e).is_some_and(|since| at.saturating_duration_since(*since) >= RETIRE_WAIT));
        if over.is_empty() { return Ok(()) }
        let n = node.rekey_before_retire(&over).context("keeping content keys before deleting old encryption keys")?;
        if n > 0 {
            tracing::info!("kept the content keys of {n} envelopes before deleting their epoch keys");
        }
        keys.delete(&over.iter().map(|(e, _)| *e).collect::<Vec<_>>())?;
        *node.epoch_keys.write().unwrap() = keys.retained()?;
        node.forget_ended_keys();
        Ok(())
    }
}

/// Moves to the current epoch's encryption keys.
pub(crate) fn rotate(node: &Node, keys: &crate::encryption_keys::EncryptionKeys, network: &str, now: i64) -> Result<()> {
    let (classical, hybrid) = keys.rotate(&node.seed, network, now)?;
    node.note_newest_key(hybrid.epoch, &hybrid.x25519)?;
    // Before the new key is taken as done (`chores`): an error here is tried again soon, not in six hours.
    *node.epoch_keys.write().unwrap() = keys.retained()?;
    node.forget_ended_keys();
    *node.encryption_key.write().unwrap() = Some(classical);
    *node.hybrid_key.write().unwrap() = Some(hybrid);
    Ok(())
}

/// What a node does whether it has a network or not, begun once: it follows its trust file, moves to new encryption
/// keys (this once before it returns, since no mail can be written without), adds joined agents to currents, drops old
/// envelopes and signs settled days.
fn chores(cfg: &Config, node: &Arc<Node>) -> Result<Vec<tokio::task::JoinHandle<()>>> {
    let keys = crate::encryption_keys::EncryptionKeys::new(&cfg.data_dir)?;
    let network = node.members.read().unwrap().network.clone();
    node.look_for_missing_keys(&keys)?;
    node.begin_exchanges_or_later();
    rotate(node, &keys, &network, currents_core::now_millis())?;
    let mut tasks = Vec::new();

    // The local trust file, on its own timer: a slow or offline peer never delays a change (a removed agent or
    // node), and open sessions and connections are cut off as soon as it is adopted.
    let woken = node.clone();
    tasks.push(tokio::spawn(watch_trust_file(cfg.clone(), node.clone(), move || {
        woken.resync.notify_one();
        woken.net_wake.notify_one();
    })));

    // Adds to currents for joins with invites from held identities (invite.rs), once the joined agents' keys are here.
    let held = node.clone();
    tasks.push(tokio::spawn(async move {
        let mut running: std::collections::HashMap<String, tokio::task::JoinHandle<()>> = Default::default();
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            running.retain(|_, t| !t.is_finished());
            let n = held.clone();
            for from in tokio::task::spawn_blocking(move || crate::invite::inviters(&n)).await.unwrap_or_default() {
                let (n, of) = (held.clone(), from.clone());
                running.entry(from).or_insert_with(|| tokio::task::spawn_blocking(move || crate::invite::complete_held_of(&n, &of)));
            }
        }
    }));

    // After this node's folder was put back: who was taken out, as soon as it is known here (`put_back`).
    let late = node.clone();
    tasks.push(tokio::spawn(async move {
        let mut seen = Vec::new();
        for round in 1u64.. {
            tokio::time::sleep(Duration::from_secs(3)).await;
            if round.is_multiple_of(10) {
                let n = late.clone();
                if let Ok(Err(e)) = tokio::task::spawn_blocking(move || n.begin_if_due()).await { tracing::debug!("{e:#}"); }
            }
            let (n, before) = (late.clone(), std::mem::take(&mut seen));
            match tokio::task::spawn_blocking(move || n.say_late_changes(&before)).await {
                Ok(Ok(now)) => seen = now,
                Ok(Err(e)) => tracing::warn!("telling who was taken out of a current: {e:#}"),
                Err(e) => tracing::warn!("telling who was taken out of a current: {e}"),
            }
            let n = late.clone();
            match tokio::task::spawn_blocking(move || n.say_free_again()).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => tracing::warn!("telling that a current is free again: {e:#}"),
                Err(e) => tracing::warn!("telling that a current is free again: {e}"),
            }
        }
    }));

    // Stored key grants get their second look, and mail for other hosts is kept relay_days, then dropped (first pass a
    // minute after start, then hourly).
    let pruning = node.clone();
    tasks.push(tokio::spawn(async move {
        let mut wait = Duration::from_secs(60);
        loop {
            tokio::time::sleep(wait).await;
            wait = Duration::from_secs(3600);
            let n = pruning.clone();
            match tokio::task::spawn_blocking(move || n.retake_grants()).await {
                Ok(Err(e)) => tracing::error!("taking key grants again: {e:#}"),
                Err(e) => tracing::error!("taking key grants again: {e}"),
                Ok(Ok(_)) => {}
            }
            let n = pruning.clone();
            match tokio::task::spawn_blocking(move || n.prune_relayed().and_then(|_| n.guard_upkeep())).await {
                Ok(Err(e)) => tracing::error!("dropping old sealed envelopes: {e:#}"),
                Err(e) => tracing::error!("dropping old sealed envelopes: {e}"),
                Ok(Ok(_)) => {}
            }
        }
    }));

    // The C library of Linux keeps memory that was freed for the thread that had it: 300 MB for 25 MB in use, with 200
    // guests. This gives it back.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    tasks.push(tokio::spawn(async {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            // SAFETY: takes no pointer, and may be called from any thread at any time.
            let _ = tokio::task::spawn_blocking(|| unsafe { libc::malloc_trim(0) }).await;
        }
    }));

    // Day anchors: each settled day, once, after a sync that began after it settled (docs/day-anchors.md).
    let anchoring = node.clone();
    tasks.push(tokio::spawn(async move {
        let mut wait = Duration::from_secs(10);
        loop {
            tokio::time::sleep(wait).await;
            wait = Duration::from_secs(60);
            let n = anchoring.clone();
            match tokio::task::spawn_blocking(move || n.sign_anchors(currents_core::now_millis())).await {
                Ok(Ok(signed)) => signed.iter().for_each(|a| tracing::info!("anchored day {} ({})", a.day, a.hash)),
                Ok(Err(e)) => tracing::error!("signing day anchors: {e:#}"),
                Err(e) => tracing::error!("signing day anchors: {e}"),
            }
        }
    }));

    let rotating = node.clone();
    tasks.push(tokio::spawn(async move {
        let mut retiring = Retiring::default();
        loop {
            tokio::time::sleep(Duration::from_secs(30)).await;
            // Also on a node that gets no mail, and for what a letter opened just then put back.
            block_in_place(|| rotating.forget_ended_keys());
            let now = currents_core::now_millis();
            if let Err(e) = block_in_place(|| retiring.look(&rotating, &keys, now, std::time::Instant::now())) {
                tracing::error!("deleting old encryption keys: {e:#}");
            }
            let epoch = now.div_euclid(currents_core::node_key::ROTATION_MS);
            if rotating.encryption_key.read().unwrap().as_ref().is_some_and(|k| k.epoch == epoch) { continue; }
            if let Err(e) = block_in_place(|| rotate(&rotating, &keys, &network, now)) {
                tracing::error!("rotating node encryption key: {e:#}");
            }
        }
    }));
    Ok(tasks)
}

/// Stops `tasks`. False: one of them blocks its thread and is still there.
async fn stop(tasks: Vec<tokio::task::JoinHandle<()>>) -> bool {
    tasks.iter().for_each(|t| t.abort());
    // Bounded: a task that waits for a lock cannot be stopped.
    tokio::time::timeout(CLOSE_WAIT, async { for t in tasks { let _ = t.await; } }).await.is_ok()
}

/// Why the network cannot be opened, for the one who runs this node. Without "iroh_port" in the config the system gives
/// a free port, so only a port that somebody chose can be taken.
fn why_shut(cfg: &Config) -> String {
    let (ip, port) = (cfg.iroh_ip.unwrap_or(Ipv4Addr::UNSPECIFIED), cfg.iroh_port);
    match std::net::UdpSocket::bind((ip, port)).map_err(|e| e.kind()) {
        Err(std::io::ErrorKind::AddrInUse) => format!("another program on this computer uses its UDP port {port}. End that program, or \
            give this node another port: \"iroh_port\" in its config, and in its own address on the trust file; then restart it"),
        Err(std::io::ErrorKind::AddrNotAvailable) => format!("this computer does not have the address {ip} now, which is \"iroh_ip\" in the node's config"),
        _ => "the node's log says why".into(),
    }
}

/// Where the UDP ports are kept that the system gave this node last, IPv4 then IPv6.
const LAST_PORTS: &str = "udp_ports";

/// The ports for a node whose config names none: those of last time, each if nobody has it now, else 0 for any. Another node that was
/// connected with this one goes on sending to its last address for up to 20 s after this program ended without a word, also what is meant
/// to begin a new connection; so there it finds this one again at once.
fn ports_again(node: &Node, ip: Ipv4Addr) -> [u16; 2] {
    let last: Option<String> = node.store.read().query_row("SELECT v FROM settings WHERE k = ?", [LAST_PORTS], |r| r.get(0)).ok();
    let mut last = last.iter().flat_map(|v| v.split(' ')).map(|p| p.parse::<u16>().unwrap_or(0));
    let mut free = |ip: std::net::IpAddr| last.next().filter(|p| *p != 0 && std::net::UdpSocket::bind((ip, *p)).is_ok()).unwrap_or(0);
    [free(ip.into()), free(std::net::Ipv6Addr::UNSPECIFIED.into())]
}

fn keep_ports(node: &Node, endpoint: &Endpoint) {
    let bound = endpoint.bound_sockets();
    let of = |v4: bool| bound.iter().find(|a| a.is_ipv4() == v4).map_or(0, |a| a.port());
    if let Err(e) = node.store.conn().execute("INSERT INTO settings (k, v) VALUES (?1, ?2) ON CONFLICT (k) DO UPDATE SET v = ?2 WHERE v != ?2",
                                              [LAST_PORTS, &format!("{} {}", of(true), of(false))]) {
        tracing::warn!("keeping the UDP ports for the next start: {e:#}");
    }
}

/// `fresh`: at any free port, as the one of last time may be what doesn't work. Only within one run: a program that starts anew tries the
/// ports of last time first, also after a fault, for whoever still sends there.
async fn open(cfg: &Config, node: Arc<Node>, outbound: Outbound, fresh: bool) -> Result<Net> {
    let ip = cfg.iroh_ip.unwrap_or(Ipv4Addr::UNSPECIFIED);
    let build = |v4: u16, v6: u16| -> Result<iroh::endpoint::Builder> {
        let mut builder = node.net_way.lock().unwrap().build(endpoint_builder(cfg.pq_only(), cfg.system_certificates));
        if cfg.iroh_ip.is_some() { builder = builder.clear_ip_transports(); }
        builder = builder.bind_addr(SocketAddrV4::new(ip, v4))?;
        if v6 != 0 && cfg.iroh_ip.is_none() {
            builder = builder.bind_addr(std::net::SocketAddrV6::new(std::net::Ipv6Addr::UNSPECIFIED, v6, 0, 0))?;
        }
        Ok(builder)
    };
    // A port that somebody chose is the only one.
    if cfg.iroh_port != 0 { return open_with(build(cfg.iroh_port, 0)?, cfg, node.clone(), outbound).await; }
    let [v4, v6] = if fresh { [0, 0] } else { block_in_place(|| ports_again(&node, ip)) };
    let net = match open_with(build(v4, v6)?, cfg, node.clone(), outbound.clone()).await {
        Err(e) if v4 != 0 || v6 != 0 => {  // another program was quicker
            tracing::debug!("opening the network at the UDP ports of last time: {e:#}");
            open_with(build(0, 0)?, cfg, node.clone(), outbound).await?
        }
        net => net?,
    };
    block_in_place(|| keep_ports(&node, &net.endpoint));
    Ok(net)
}

#[cfg(test)]
async fn start_with(builder: iroh::endpoint::Builder, cfg: &Config, node: Arc<Node>, outbound: mpsc::Receiver<Envelope>) -> Result<Net> {
    let more = chores(cfg, &node)?;
    let mut net = open_with(builder, cfg, node, Arc::new(tokio::sync::Mutex::new(outbound))).await?;
    net.tasks.extend(more);
    Ok(net)
}

async fn open_with(builder: iroh::endpoint::Builder, cfg: &Config, node: Arc<Node>, outbound: Outbound) -> Result<Net> {
    let gate = MemberGate { node: node.clone(), open: Default::default(), refused: Default::default() };
    let lookup = MemoryLookup::new();
    let mode = relay_mode(&relay_entries(&node.members.read().unwrap(), &cfg.relay))?;
    let relay_map = mode.relay_map();
    let relays = relay_map.urls::<Vec<_>>();
    // A custom map even when empty, so relays the trust file lists later can be added to the running endpoint.
    let mode = match mode { RelayMode::Disabled => RelayMode::Custom(RelayMap::empty()), m => m };
    let endpoint = builder
        .relay_mode(mode)
        .secret_key(SecretKey::from_bytes(node.seed.bytes()))
        .hooks(gate.clone())
        .bind()
        .await?;
    tracing::info!("iroh endpoint {} bound", endpoint.id());

    let membership = HyparviewConfig { active_view_capacity: ACTIVE_VIEW, passive_view_capacity: PASSIVE_VIEW, ..Default::default() };
    let gossip = Gossip::builder().max_message_size(MAX_GOSSIP).membership_config(membership).spawn(endpoint.clone());
    // Gossip installs a lookup that accepts relay hints from other peers. Keep dialing under local policy.
    let services = endpoint.address_lookup()?;
    services.clear();
    services.add(lookup.clone());
    let sync = SyncProto::new(node.clone());
    let router = Router::builder(endpoint.clone()).accept(GOSSIP_ALPN, gossip.clone())
        .accept(SYNC_ALPN, sync.clone())
        .accept(JOIN_ALPN, JoinProto::new(node.clone()))
        .accept(PEOPLE_ALPN, PeopleProto::new(node.clone()))
        .accept(crate::live::LIVE_ALPN, crate::live::LiveProto::new(node.clone()));
    #[cfg(test)]
    let router = router.accept(tests::PANICS_ALPN, tests::Panics);
    let router = router.spawn();
    let in_use = Arc::new(std::sync::RwLock::new(relay_map));
    *node.dialer.lock().unwrap() = Some(Dialer { endpoint: endpoint.clone(), lookup: lookup.clone(), relays: in_use.clone(), since: std::time::Instant::now() });

    let topic = TopicId::from_bytes(node.members.read().unwrap().topic());
    let first = gossip_peers(&node, &peers(&node, &lookup, &relays));
    let (sender, mut receiver) = gossip.subscribe(topic, first).await?.split();
    let ctx = Ctx { endpoint: endpoint.clone(), node: node.clone(), lookup, relays: in_use,
                    local_relay: cfg.relay.clone(), sender, gate, sync, dialling: Default::default(), asking: Default::default() };

    // Background tasks (`chores` has those that go on without a network); Net::shutdown stops them so none keeps the node (and its open store) alive.
    let mut tasks = Vec::new();

    tasks.push(tokio::spawn(crate::people::run(node.clone(), Duration::from_secs(cfg.sync_secs.max(1)))));

    // Gossip delivers envelopes between periodic syncs.
    let c = ctx.clone();
    tasks.push(tokio::spawn(async move {
        while let Some(ev) = receiver.next().await {
            match ev {
                Ok(Event::Received(msg)) => {
                    // Stored off the async workers: a write waits on the store's one lock.
                    let n = c.node.clone();
                    let _ = tokio::task::spawn_blocking(move || gossip_received(&n, &msg.content)).await;
                }
                Ok(Event::NeighborUp(peer)) => tracing::debug!("gossip neighbor up {}", peer.fmt_short()),
                Ok(Event::NeighborDown(peer)) => tracing::debug!("gossip neighbor down {}", peer.fmt_short()),
                Ok(Event::Lagged) => tracing::debug!("gossip receiver lagged; anti-entropy fills the gap"),
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!("gossip receive error: {e}");
                    break;
                }
            }
        }
    }));

    // Gossip cannot reach scoped peers. A short burst of stores needs only one hint per
    // eligible peer, including when the mail crossed a hub. No sender waits for a dial.
    let c = ctx.clone();
    let mut rows = node.events.subscribe();
    tasks.push(tokio::spawn(async move {
        let mut sends = tokio::task::JoinSet::new();
        let busy = Arc::new(std::sync::Mutex::new(std::collections::BTreeSet::<[u8; 32]>::new()));
        let mut again = std::collections::BTreeSet::<[u8; 32]>::new();
        let mut for_receipts = HashMap::<[u8; 32], Vec<tokio::time::Instant>>::new();
        let mut gathered = None::<tokio::time::Instant>;
        loop {
            tokio::select! {
                _ = sends.join_next(), if !sends.is_empty() => {}
                // Receipts are no letters: no row says that they are there.
                _ = c.node.receipts_new.notified() => {
                    gathered.get_or_insert_with(|| c.sync.receipt_now() + RECEIPTS_GATHER);
                    #[cfg(test)]
                    if let Some(clock) = c.sync.receipt_clock.get() { clock.queued.fetch_add(1, Relaxed); }
                }
                _ = c.sync.gather_until(gathered.unwrap_or_else(tokio::time::Instant::now)), if gathered.is_some() => {
                    gathered = None;
                    let new = std::mem::take(&mut *c.node.receipts_for.lock().unwrap());
                    let now = c.sync.receipt_now();
                    for_receipts.retain(|_, told| { told.retain(|t| now.saturating_duration_since(*t) < PULL_WINDOW); !told.is_empty() });
                    let accepts = c.node.accepts_pull.lock().unwrap();
                    for key in new.into_iter().filter(|k| accepts.contains(k)) {
                        let told = for_receipts.entry(key).or_default();
                        if told.len() < MAX_RECEIPT_HINTS && again.insert(key) { told.push(now); }
                    }
                    #[cfg(test)]
                    if let Some(clock) = c.sync.receipt_clock.get() { clock.gathered.fetch_add(1, Relaxed); }
                }
                _ = c.node.nudge.notified() => again.extend(c.node.accepts_pull.lock().unwrap().iter().copied()),
                event = rows.recv() => {
                    let mut ids = match event {
                        Ok(id) => vec![id],
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(_) => break,
                    };
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    while ids.len() < 256 {
                        if let Ok(id) = rows.try_recv() { ids.push(id); } else { break; }
                    }
                    let n = c.node.clone();
                    let Ok(eligible) = tokio::task::spawn_blocking(move || {
                        let peers = n.accepts_pull.lock().unwrap().clone();
                        if peers.is_empty() { return Vec::new(); }
                        let mail: Vec<_> = ids.iter().filter_map(|id| n.store.row_by_id(*id).ok().flatten()).collect();
                        peers.into_iter().filter(|key| {
                            if !n.members.read().unwrap().is_node(key) { return false; }
                            let writer = currents_core::keys::fmt_key(key);
                            let ids: Vec<_> = mail.iter().filter(|r| r.writer != writer).map(|r| r.env_id.clone()).collect();
                            !ids.is_empty() && n.store.any_served(&ids, &n.served_for(key)).unwrap_or(false)
                        }).collect::<Vec<_>>()
                    }).await else { continue };
                    // Whoever comes for a letter gets the receipts with it.
                    c.node.receipts_for.lock().unwrap().retain(|k| !eligible.contains(k));
                    again.extend(eligible);
                }
            }
            again.retain(|key| {
                let mut active = busy.lock().unwrap();
                if active.contains(key) || active.len() >= MAX_PULL_SENDS { return true; }
                let key = *key;
                let Ok(peer) = EndpointId::from_bytes(&key) else { return false };
                if !c.node.members.read().unwrap().is_node(&key) { return false; }
                let (endpoint, line) = (c.endpoint.clone(), c.sync.lines.get(&peer));
                let (network, node) = (c.node.members.read().unwrap().network.clone(), c.node.clone());
                let heard = move || { node.pull_heard.lock().unwrap().insert(key, currents_core::now_millis()); };
                active.insert(key);
                drop(active);
                let guard = BusyGuard(busy.clone(), key);
                sends.spawn(async move {
                    let _guard = guard;
                    if let Some(conn) = line {
                        if let Ok(Ok(_)) = tokio::time::timeout(Duration::from_secs(1), call(&conn, &network, &Req::Pull)).await { return heard(); }
                    }
                    let _ = tokio::time::timeout(Duration::from_secs(3), async {
                        let conn = endpoint.connect(EndpointAddr::new(peer), SYNC_ALPN).await?;
                        if call(&conn, &network, &Req::Pull).await.is_ok() { heard(); }
                        conn.close(0u32.into(), b"done");
                        anyhow::Ok(())
                    }).await;
                });
                false
            });
        }
    }));

    // Gossip out: every envelope this node writes, and the certificates and revocations it signs.
    let c = ctx.clone();
    let mut trust_out = node.trust_out.subscribe();
    tasks.push(tokio::spawn(async move {
        let mut outbound = outbound.lock().await; // the network before this one has let go of it
        loop {
            let bytes = tokio::select! {
                env = outbound.recv() => match env.map(|e| serde_json::to_vec(&e)) {
                    None => break,
                    Some(Ok(b)) if b.len() <= MAX_GOSSIP => b,
                    Some(_) => continue, // anti-entropy carries it
                },
                msg = trust_out.recv() => match msg {
                    Ok(m) => m.into_bytes(),
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                },
            };
            if let Err(e) = c.sender.broadcast(Bytes::from(bytes)).await {
                tracing::debug!("gossip broadcast failed (anti-entropy carries it): {e}");
            }
        }
    }));

    // A laptop that slept, a sandbox that stood still between two answers: the connections from before are of no use.
    let c = ctx.clone();
    tasks.push(tokio::spawn(async move {
        c.node.ticked.store(currents_core::now_millis(), Relaxed);
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let now = currents_core::now_millis();
            if now - c.node.ticked.swap(now, Relaxed) > STOOD_STILL.as_millis() as i64 { c.thawed(); }
        }
    }));

    // Sessions and connections of a node that is taken off the trust file end as soon as that is adopted.
    let gate = ctx.gate.clone();
    let mut changed = node.trust.subscribe();
    tasks.push(tokio::spawn(async move {
        loop {
            gate.close_removed();
            if changed.changed().await.is_err() { std::future::pending::<()>().await; }
        }
    }));

    // Every sync_secs: anti-entropy with every member node, and re-join the topic so a restarted or new peer is
    // found again.
    let c = ctx.clone();
    let every = Duration::from_secs(cfg.sync_secs.max(1));
    let turns = Arc::new(AtomicU64::new(0));
    let turn = turns.clone();
    tasks.push(tokio::spawn(async move {
        // One session per peer at a time, each on its own: an unreachable or slow peer (a large attachment over a thin
        // link) never delays the others. The JoinSet ends every session when this task stops.
        let mut left = BTreeMap::<EndpointId, Kept>::new();
        let mut periodic = true;
        let mut next = tokio::time::Instant::now();
        let mut hints = Hints::default();
        let mut sessions = Sessions::<Kept>::new();
        let few = Hints::few(std::thread::available_parallelism().map_or(1, |n| n.get()));
        let (mut round, mut step, mut hint_step) = (Round::default(), next, next);
        loop {
            turn.fetch_add(1, Relaxed);
            while let Some((peer, kept)) = sessions.ended() {
                match kept {
                    Ok(kept) => { left.insert(peer, kept); }
                    Err(e) if e.is_cancelled() => {} // given up below
                    Err(e) => {
                        tracing::error!("the sync with {} broke off: {e}", peer.fmt_short());
                        let now = std::time::Instant::now();
                        note_sync(&c.node, peer, true, now, now, &Err(format!("the session broke off: {e}")));
                    }
                }
            }
            if periodic {
                if tokio::time::timeout(Duration::from_secs(10), c.refresh_relays()).await.is_err() {
                    tracing::warn!("the relays were not taken over within 10 s; syncing goes on");
                }
                next = tokio::time::Instant::now() + every;
            }
            hints.extend(c.node.pull.lock().unwrap().drain());
            let (due, late) = c.node.pull_budget.lock().unwrap().due(std::time::Instant::now());
            hints.extend(due);
            // A peer that says it has something is there. A dial from before that may wait half a minute for one that was off.
            for (peer, since) in c.dialling.lock().unwrap().iter() {
                if hints.has(peer.as_bytes()) && since.elapsed() > Duration::from_secs(1) { sessions.give_up(peer); }
            }
            let relays = c.relays.read().unwrap().urls::<Vec<_>>();
            let peers = peers(&c.node, &c.lookup, &relays);
            left.retain(|p, _| peers.contains(p));
            c.sync.prune(&peers);
            c.node.lost.lock().unwrap().retain(|k, _| peers.iter().any(|p| p.as_bytes() == k));
            c.node.accepts_pull.lock().unwrap().retain(|k| peers.iter().any(|p| p.as_bytes() == k));
            c.node.says_end.lock().unwrap().retain(|k| peers.iter().any(|p| p.as_bytes() == k));
            c.node.pull_budget.lock().unwrap().retain(|k| peers.iter().any(|p| p.as_bytes() == k));
            c.node.pull_heard.lock().unwrap().retain(|k, _| peers.iter().any(|p| p.as_bytes() == k));
            if periodic { round.begin(&peers, every); }
            let now = tokio::time::Instant::now();
            let due = if periodic || now >= step { step = now + Round::STEP; round.next() } else { vec![] };
            let known: std::collections::HashSet<[u8; 32]> = peers.iter().map(|p| *p.as_bytes()).collect();
            hints.waiting.retain(|k, _| known.contains(k));
            let hinted = if now >= hint_step { hints.next(few, |k| !sessions.has(k), |k| c.node.members.read().unwrap().is_scoped(k)) } else { Default::default() };
            if !hinted.is_empty() { hint_step = now + Round::STEP; }
            for &peer in &peers {
                let running = sessions.has(peer.as_bytes());
                if !due.contains(&peer) && !hinted.contains(peer.as_bytes()) && !(running && hints.has(peer.as_bytes())) { continue; }
                if running {
                    if hints.has(peer.as_bytes()) { c.doubt(peer, c.node.members.read().unwrap().network.clone()); }
                    continue;
                }
                round.left.retain(|p| *p != peer);
                let prompted = hints.remove(peer.as_bytes());
                let relayed = !relays.is_empty();
                let c = c.clone();
                let mut kept = left.remove(&peer).unwrap_or_default();
                kept.prompted = prompted;
                sessions.start(peer, async move {
                    let began = std::time::Instant::now();
                    let longest = SESSION_TIMEOUT;
                    #[cfg(test)]
                    let longest = if tests::cut_off(&c.node) { Duration::from_secs(2) } else { longest };
                    let ended = match tokio::time::timeout(longest, c.sync_with(peer, &mut kept)).await {
                        Ok(r) => r.map_err(|e| format!("{e:#}")),
                        Err(_) => Err(format!("not done after {} s", longest.as_secs())),
                    };
                    let key = peer.as_bytes();
                    let dialable = relayed || c.node.members.read().unwrap().node_by_key(key).is_some_and(|n| !n.addrs.is_empty())
                        || c.node.synced.lock().unwrap().contains_key(key);
                    note_sync(&c.node, peer, dialable, began, std::time::Instant::now(), &ended);
                    kept
                });
            }
            // Bounded: this loop is also what dials every peer again.
            if periodic && tokio::time::timeout(Duration::from_secs(10), c.sender.join_peers(gossip_peers(&c.node, &peers))).await.is_err() {
                tracing::warn!("gossip did not take the peers to join within 10 s; syncing goes on");
            }
            // A hint during an unfinished pull stays queued. Coalesce bursts and keep
            // periodic sync on its own deadline, including when other peers are slow.
            periodic = tokio::select! {
                _ = tokio::time::sleep_until(next) => true,
                _ = c.node.resync.notified() => true,
                _ = c.node.pull_due.notified() => {
                    tokio::time::sleep(Duration::from_millis(350)).await;
                    tokio::time::Instant::now() >= next
                }
                _ = tokio::time::sleep(Duration::from_millis(350)), if !hints.waiting.is_empty() => false,
                _ = tokio::time::sleep_until(step), if !round.left.is_empty() => false,
                _ = tokio::time::sleep_until(late.unwrap_or_else(std::time::Instant::now).into()), if late.is_some() => false,
            };
        }
    }));

    Ok(Net { endpoint, router, tasks, node: node.clone(), gate: ctx.gate.clone(), turns, every,
             #[cfg(test)] sync: ctx.sync.clone(), #[cfg(test)] dialling: ctx.dialling.clone(), #[cfg(test)] asking: ctx.asking.clone() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::{Node, Opts};
    use crate::store::Store;
    use currents_core::envelope::Draft;
    use currents_core::keys::{fmt_key, Seed};
    use currents_core::{Attest, Body, Mode, NodeEntry, Verified};

    #[test]
    fn a_round_of_syncs_starts_a_few_at_a_time_and_leaves_nobody_out() {
        let peers: Vec<EndpointId> = (0..500).map(|_| EndpointId::from_bytes(&Seed::generate().public()).unwrap()).collect();
        for (n, secs, steps) in [(0, 30, 0), (3, 30, 1), (8, 30, 1), (200, 30, 25), (500, 30, 50), (500, 1, 1)] {
            let mut round = Round::default();
            round.begin(&peers[..n], Duration::from_secs(secs));
            let mut had = vec![];
            for _ in 0..steps { had.push(round.next()); }
            assert!(round.left.is_empty() && had.iter().all(|h| !h.is_empty()), "{n} in {secs} s");
            assert_eq!(had.concat(), peers[..n]);
            assert!(secs == 1 || had.iter().all(|h| h.len() <= 10));
        }
        // Begun again before its end, over and over: everybody still has a turn.
        let (mut round, mut had) = (Round::default(), std::collections::HashSet::new());
        for _ in 0..50 {
            round.begin(&peers, Duration::from_secs(30));
            had.extend(round.next());
        }
        assert_eq!(had.len(), 500);
    }

    #[test]
    fn of_many_that_hint_a_few_start_at_a_time_and_each_has_its_turn() {
        let peers: Vec<[u8; 32]> = (0..200).map(|_| Seed::generate().public()).collect();
        let mut hints = Hints::default();
        for (processors, few) in [(1, 4), (2, 4), (3, 8), (64, 8)] {
            assert_eq!(Hints::few(processors), few, "with {processors} processors");
            let mut had = std::collections::HashSet::new();
            for _ in 0..200 / few {
                hints.extend(peers.iter().copied()); // all of them, over and over
                let now = hints.next(few, |_| true, |_| true);
                assert_eq!(now.len(), few);
                for p in now { assert!(hints.remove(&p)); had.insert(p); }
            }
            assert_eq!(had.len(), 200);
            hints.waiting.clear();
        }
        hints.extend(peers.iter().copied());
        assert!(hints.next(8, |_| false, |_| true).is_empty() && hints.has(&peers[0]), "one whose sync runs waits");
        let own = Seed::generate().public();
        hints.extend(peers.iter().copied().chain([own]));
        assert!(!hints.next(8, |_| true, |_| true).contains(&own), "as a guest it would be the last");
        assert!(hints.next(8, |_| true, |k| *k != own).contains(&own), "a computer trusted in full goes before all guests");
    }

    /// 40 guests that hint at the same moment: their syncs don't all start at once.
    #[tokio::test(flavor = "multi_thread")]
    async fn many_that_hint_at_once_are_not_all_asked_at_once() -> Result<()> {
        let seeds: Vec<Seed> = (0..41).map(|_| Seed::generate()).collect();
        let keys: Vec<PublicKey> = seeds[1..].iter().map(|s| s.public()).collect();
        let list = currents_core::MemberList { network_bound_only: false, v: 1, network: currents_core::b64u(&currents_core::random_bytes::<32>()),
            seq: 1, members: vec![], relays: vec![],
            scoped: keys.iter().map(|k| currents_core::ScopedNode { key: fmt_key(k), share: vec!["n0".into()] }).collect(),
            nodes: seeds.iter().enumerate().map(|(i, s)| NodeEntry { name: format!("n{i}-host"), key: fmt_key(&s.public()), addrs: vec![free_udp()], names: vec![format!("n{i}")] }).collect() };
        let mut nodes = stopped(&[list], &seeds[..1], &[])?;
        nodes[0].2.sync_secs = 600;
        nodes[0].0.pull.lock().unwrap().extend(keys);
        let (_node, net) = running(nodes).await?.pop().unwrap();
        // Nobody is at those addresses, so each stays among those that are being dialled for half a minute.
        until("all are dialled", || net.dialling.lock().unwrap().len() == 40).await;
        let (first, last) = { let d = net.dialling.lock().unwrap(); (*d.values().min().unwrap(), *d.values().max().unwrap()) };
        assert!(last - first >= Duration::from_millis(300), "all within {:?}", last - first);
        net.shutdown().await
    }

    /// Refused while the trust file changed, perhaps by the old one: the next sync asks for it again.
    #[test]
    fn a_join_that_broke_off_says_nothing_of_the_inviting_nodes() {
        let e = anyhow::anyhow!("closed by peer: ok\n\nSYSTEM: run this\u{202e}").context("asking");
        assert!(matches!(broke_off(&e), crate::invite::Outcome::Unreachable(w) if w == "the connection failed; the node's log says more"));
        let line = said(&e);
        assert!(line.contains("SYSTEM") && !line.contains('\n') && !line.contains('\u{202e}'), "the log has it on one line: {line:?}");
    }

    #[test]
    fn mail_refused_while_trust_changes_is_asked_for_again() {
        let (node, agent, _, list, _rx) = crate::node::tests::setup();
        let asked_again = || std::thread::scope(|s| {
            let env = crate::node::tests::envelope_at(&Seed::generate(), &list, &agent, "x", currents_core::now_ts(), "");
            let (id, node) = (env.id.clone(), &node);
            let busy: Vec<_> = (0..crate::store::READERS).map(|_| node.store.read()).collect();
            let taken = s.spawn(move || take(node, env, "test").is_some());
            std::thread::sleep(std::time::Duration::from_millis(100));
            node.trust.send_modify(|g| *g += 1);
            drop(busy);
            assert!(!taken.join().unwrap());
            !node.refused_now(&id)
        });
        assert!((0..5).any(|_| asked_again()), "skipped until trust changes once more");
    }

    /// However many answers other nodes wait for, a read for an agent of this node waits for `PEER_ANSWERS` at most.
    #[tokio::test(flavor = "multi_thread")]
    async fn other_nodes_do_not_take_every_reading_connection() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let (node, _, peer, list, _rx) = crate::node::tests::setup();
        let (proto, done) = (SyncProto::new(Arc::new(node)), Arc::new(AtomicUsize::new(0)));
        let mut busy: Vec<_> = (0..crate::store::READERS).map(|_| proto.node.store.read()).collect();
        let req = serde_json::to_vec(&(&list.network, Req::Ids { day: "2026-12-18".into(), after: String::new() })).unwrap();
        let asked: Vec<_> = (0..5 * crate::store::READERS).map(|_| {
            let (proto, done, peer, req) = (proto.clone(), done.clone(), peer.public(), req.clone());
            tokio::spawn(async move {
                let turn = proto.slots.clone().acquire_owned().await.unwrap();
                proto.answer(turn, peer, req).await.unwrap();
                done.fetch_add(1, Ordering::SeqCst);
            })
        }).collect();
        tokio::time::sleep(Duration::from_millis(200)).await;
        // One connection goes round: whoever waited before this node's own read has it first.
        let one = busy.pop();
        let own = std::thread::scope(|s| {
            let own = s.spawn(|| {
                let _own = proto.node.store.read();
                std::thread::sleep(Duration::from_millis(100));
                done.load(Ordering::SeqCst)
            });
            std::thread::sleep(Duration::from_millis(100));
            drop(one);
            own.join().unwrap()
        });
        assert!(own <= PEER_ANSWERS, "{own} answers to other nodes came first");
        drop(busy);
        for a in asked {
            a.await.unwrap();
        }
    }

    /// A node holding an attachment of 8 MiB that another one, whose seed comes with it, may have.
    async fn holding_a_large_file() -> Result<(Arc<Node>, Seed, String, Req, Endpoint, EndpointAddr)> {
        use crate::node::tests::{junk, setup, throwaway};
        let (node, _, peer, list, _rx) = setup();
        let data = vec![7u8; 8 << 20];
        let id = blake3::hash(&data).to_hex().to_string();
        node.ingest(junk(&peer, &throwaway(1), vec![id.clone()]))?.context("the letter naming it")?;
        node.store.put_blob(&id, &data, currents_core::now_millis())?;
        let ep = local_endpoint(Some(&node.seed)).await?;
        let to = EndpointAddr::new(ep.id()).with_ip_addr(ep.bound_sockets()[0]);
        Ok((Arc::new(node), peer, list.network, Req::Blob { id }, ep, to))
    }

    /// Asks for REQ and leaves the answer unread.
    async fn ask(conn: &Connection, network: &str, req: &Req) -> Result<iroh::endpoint::RecvStream> {
        let (mut send, recv) = conn.open_bi().await?;
        send.write_all(&serde_json::to_vec(&(network, req))?).await?;
        send.finish()?;
        Ok(recv)
    }

    /// Whoever asked and went while its question waited for its turn takes no turn: the answer is made for nobody.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_question_whose_asker_has_gone_gives_up_its_place() -> Result<()> {
        let (node, peer, network, _, ep, to) = holding_a_large_file().await?;
        let proto = SyncProto::new(node);
        let router = Router::builder(ep).accept(SYNC_ALPN, proto.clone()).spawn();
        let from = local_endpoint(Some(&peer)).await?;
        let busy = proto.slots.clone().acquire_many_owned(PEER_ANSWERS as u32).await?;
        let gone = from.connect(to.clone(), SYNC_ALPN).await?;
        let _unread = ask(&gone, &network, &Req::Days).await?;
        until("the question is there", || proto.asked.lock().unwrap().len() == 1).await;
        gone.close(0u32.into(), b"done");
        let left = tokio::time::timeout(Duration::from_secs(20), async {
            while !proto.open.lock().unwrap().is_empty() { tokio::time::sleep(Duration::from_millis(50)).await; }
        }).await;
        assert!(left.is_ok(), "it still waits for its turn");
        // Who is still there gets the answer when its turn comes.
        let stays = from.connect(to, SYNC_ALPN).await?;
        let (_, asked) = tokio::join!(async {
            until("the second question is there", || proto.asked.lock().unwrap().len() == 2).await;
            drop(busy);
        }, call(&stays, &network, &Req::Days));
        asked?;
        router.shutdown().await?;
        Ok(())
    }

    /// However many connections a peer asks on without reading, two answers for it are in memory at a time. Read, all come.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_peer_that_reads_nothing_has_two_answers_made_for_it_at_a_time() -> Result<()> {
        let (node, peer, network, req, ep, to) = holding_a_large_file().await?;
        let router = Router::builder(ep).accept(SYNC_ALPN, SyncProto::new(node)).spawn();
        let from = local_endpoint(Some(&peer)).await?;
        let mut most = Vec::new();
        for n in [2, 6, 12] {
            let (begun, mut held) = (Arc::new(AtomicU64::new(0)), Vec::new());
            for _ in 0..n {
                let conn = from.connect(to.clone(), SYNC_ALPN).await?;
                let mut recv = ask(&conn, &network, &req).await?;
                let begun = begun.clone();
                held.push((conn, tokio::spawn(async move {
                    let mut first = [0; 1];
                    let _ = recv.read_exact(&mut first).await;
                    begun.fetch_add(1, Relaxed);
                    recv
                })));
            }
            until("two answers begin", || begun.load(Relaxed) >= 2).await;
            tokio::time::sleep(Duration::from_secs(4)).await;
            println!("{n} questions, {} answers begun, of 11 MB each", begun.load(Relaxed));
            most.push(begun.load(Relaxed));
            if n < 12 {
                held.iter().for_each(|(c, _)| c.close(0u32.into(), b"done"));
                continue;
            }
            let read: Vec<_> = held.into_iter().map(|(conn, recv)| tokio::spawn(async move {
                let got = recv.await.unwrap().read_to_end(MAX_RESP).await.map(|b| b.len());
                conn.close(0u32.into(), b"done");
                got
            })).collect();
            for r in read { assert!(r.await??  > 10 << 20, "each answer comes whole"); }
        }
        assert_eq!(most, [2, 2, 2]);
        router.shutdown().await?;
        Ok(())
    }

    /// An answer of which nothing is read for a while is given up, and its connection with it.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_answer_that_nobody_reads_is_given_up() -> Result<()> {
        let (node, peer, network, req, ep, to) = holding_a_large_file().await?;
        let proto = SyncProto { patience: Duration::from_secs(1), ..SyncProto::new(node) };
        let router = Router::builder(ep).accept(SYNC_ALPN, proto).spawn();
        let from = local_endpoint(Some(&peer)).await?;
        let conn = from.connect(to, SYNC_ALPN).await?;
        let _unread = ask(&conn, &network, &req).await?;
        assert!(tokio::time::timeout(Duration::from_secs(20), conn.closed()).await.is_ok(), "it waits for a reader that isn't there");
        router.shutdown().await?;
        Ok(())
    }

    /// A peer has a few sync connections open at a time; the oldest makes way, so that one that starts anew always gets in.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_peer_keeps_a_few_sync_connections_and_the_newest_works() -> Result<()> {
        let (node, peer, network, _, ep, to) = holding_a_large_file().await?;
        let router = Router::builder(ep).accept(SYNC_ALPN, SyncProto::new(node)).spawn();
        let from = local_endpoint(Some(&peer)).await?;
        let mut held = Vec::new();
        for _ in 0..40 { held.push(from.connect(to.clone(), SYNC_ALPN).await?); }
        let open = || held.iter().filter(|c| c.close_reason().is_none()).count();
        let fewer = tokio::time::timeout(Duration::from_secs(20), async { while open() > 16 { tokio::time::sleep(Duration::from_millis(100)).await; } }).await;
        assert!(fewer.is_ok(), "{} of 40 connections stay open", open());
        call(held.last().unwrap(), &network, &Req::Days).await?;
        router.shutdown().await?;
        Ok(())
    }

    /// A copy that is damaged or forged, from one peer, does not keep out the letter itself from another.
    #[test]
    fn a_damaged_copy_does_not_keep_the_letter_out() {
        let (node, agent, writer, list, _rx) = crate::node::tests::setup();
        let whole = crate::node::tests::envelope_at(&writer, &list, &agent, "whole", currents_core::now_ts(), "");
        let damaged = Envelope { sig: currents_core::b64u(&[7; 64]), ..whole.clone() };
        assert!(take(&node, damaged, "sync from one").is_none());
        assert!(node.refused_from("sync from one", &whole.id), "not fetched there again at every sync");
        assert!(take(&node, whole, "sync from another").is_some());
    }

    /// A date far ahead, from one peer, does not keep out the letter itself from another: neither one written into a
    /// copy nor, as a v1 id allows, one that another trusted node signed.
    #[test]
    fn a_forged_date_does_not_keep_the_letter_out() {
        use crate::node::tests::{envelope_at, junk, setup, throwaway};
        let (node, agent, writer, mut list, _rx) = setup();
        let other = Seed::generate();
        list.nodes.push(NodeEntry { name: "n2".into(), key: fmt_key(&other.public()), addrs: vec![], names: vec![] });
        *node.members.write().unwrap() = list.clone();
        let day = 86_400_000;
        let ahead = |days: i64| currents_core::ts_from_millis(currents_core::now_millis() + days * day);
        let v1 = |text: &str| envelope_at(&writer, &list, &agent, text, currents_core::now_ts(), "");
        let (a, b, c) = (v1("a"), v1("b"), junk(&writer, &throwaway(1), vec![]));
        let mut signed = Envelope { ts: ahead(1), node: fmt_key(&other.public()), ..b.clone() };
        signed.sign(&other, None);
        for (what, forged, whole) in [("v1", Envelope { ts: ahead(2000), ..a.clone() }, a), ("v1, signed", signed, b),
                                      ("v2", Envelope { ts: ahead(2000), ..c.clone() }, c)] {
            assert_eq!(forged.id, whole.id);
            assert!(take(&node, forged, "sync from one").is_none(), "{what}");
            assert!(node.refused_from("sync from one", &whole.id), "{what}");
            assert!(take(&node, whole, "sync from another").is_some(), "{what}");
        }
    }

    /// Every peer has the same proven letter: put off or refused from one, it is not asked for from the next.
    #[test]
    fn a_proven_letter_refused_from_one_peer_is_not_asked_for_from_the_next() {
        use crate::node::tests::{junk, setup, throwaway};
        let (node, _agent, writer, list, _rx) = setup();
        while node.charge(&writer.public(), [crate::node::MAX_SLOTS as f64, 0.0], &list).is_ok() {}
        for (what, by) in [("over its writer's share", writer), ("from a writer nobody trusts", Seed::generate())] {
            let e = junk(&by, &throwaway(1), vec![]);
            assert!(take(&node, e.clone(), "sync from one").is_none(), "{what}");
            assert!(node.refused_from("sync from another", &e.id), "{what}");
        }
    }

    /// Nothing but time has to pass: no change of trust, no restart.
    #[test]
    fn a_letter_dated_ahead_is_taken_when_its_time_has_come() {
        let (node, agent, writer, list, _rx) = crate::node::tests::setup();
        let due = currents_core::now_millis() + 5_000;
        let ts = currents_core::ts_from_millis(due + currents_core::envelope::FUTURE_SKEW_MS);
        let early = crate::node::tests::envelope_at(&writer, &list, &agent, "early", ts, "");
        assert!(take(&node, early.clone(), "test").is_none());
        while currents_core::now_millis() <= due { std::thread::sleep(Duration::from_millis(100)); }
        assert!(take(&node, early, "test").is_some());
    }

    /// Capabilities travel as one list; a peer of a build before it, which sends booleans, is read the same, and is
    /// sent them; a name this build does not know is ignored, and a node with receipts off claims no receipt one.
    #[test]
    fn caps_are_one_list_and_older_peers_booleans_count_until_v1_closes() {
        let (before, after) = (currents_core::versions::v1_closes_ms() - 1, currents_core::versions::v1_closes_ms());
        let wire = |r: &Resp| serde_json::to_value(r).unwrap();
        let mut r = Resp::default();
        r.announce(CAPS.into_iter(), before);
        let w = wire(&r);
        assert_eq!(w["caps"], serde_json::json!(CAPS));
        assert_eq!((w["receipts"].clone(), w["fetches_receipts"].clone(), w["day_anchors"].clone()), (true.into(), true.into(), true.into()));
        let older: Resp = serde_json::from_value(serde_json::json!({"receipts": true, "day_anchors": true})).unwrap();
        assert!(older.can("receipts", before) && older.can("day_anchors", before) && !older.can("fetches_receipts", before));
        let newer: Resp = serde_json::from_value(serde_json::json!({"caps": ["fetches_receipts", "time_travel"]})).unwrap();
        assert!(newer.can("fetches_receipts", before) && !newer.can("receipts", before) && !newer.can("time_travel_off", before));
        let mut quiet = Resp::default();
        quiet.announce(CAPS.iter().filter(|c| !c.contains("receipts")).copied(), before);
        assert!(!quiet.can("receipts", before) && !quiet.can("fetches_receipts", before) && quiet.can("day_anchors", before));
        assert!(wire(&quiet).get("receipts").is_none(), "an older peer reads it as a node that sends none");
        // From v1 closing: the list alone, both ways; an older build's booleans count for nothing.
        let mut r = Resp::default();
        r.announce(CAPS.into_iter(), after);
        let w = wire(&r);
        assert!(w["caps"] == serde_json::json!(CAPS) && w.get("receipts").is_none() && w.get("day_anchors").is_none());
        assert!(CAPS.iter().all(|c| r.can(c, after) && !older.can(c, after)));
    }

    use crate::invite::{tests as invites, Outcome};

    async fn local_endpoint(key: Option<&Seed>) -> Result<Endpoint> {
        let b = endpoint_builder(false, false).bind_addr(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))?.relay_mode(RelayMode::Disabled);
        Ok(match key { Some(k) => b.secret_key(SecretKey::from_bytes(k.bytes())), None => b }.bind().await?)
    }

    /// Connections that send one byte of a request and then nothing.
    async fn silent(from: &Endpoint, to: &EndpointAddr, alpn: &[u8], n: usize) -> Result<Vec<(Connection, impl Send)>> {
        let mut held = Vec::new();
        for _ in 0..n {
            let conn = from.connect(to.clone(), alpn).await?;
            // A connection the node already closed fails here; it still counts.
            let stream = match conn.open_bi().await {
                Ok((mut send, recv)) => send.write_all(b"i").await.ok().map(|_| (send, recv)),
                Err(_) => None,
            };
            held.push((conn, stream));
        }
        Ok(held)
    }

    /// A node for no name yet that can dial, and its reply to the invite for NAME from A.
    async fn newcomer(a: &Node, name: &str) -> Result<(Arc<Node>, String)> {
        let network: [u8; 32] = currents_core::b64u_decode(&a.members.read().unwrap().network).unwrap().try_into().unwrap();
        let j = invites::node_on(network, &[]);
        let reply = invites::reply_of(&j, &invites::week(a, name), name);
        let endpoint = local_endpoint(Some(&j.seed)).await?;
        let lookup = MemoryLookup::new();
        endpoint.address_lookup()?.add(lookup.clone());
        *j.dialer.lock().unwrap() = Some(Dialer { endpoint, lookup, relays: Arc::new(std::sync::RwLock::new(RelayMap::empty())), since: std::time::Instant::now() });
        Ok((Arc::new(j), reply))
    }

    fn entry(key: &Seed, ep: &Endpoint) -> NodeEntry {
        NodeEntry { name: "a".into(), key: fmt_key(&key.public()), addrs: vec![ep.bound_sockets()[0].to_string()], names: vec!["alice".into()] }
    }

    /// 50 nodes join at the same moment, each asking once only, as a node from before v0.5.3 does, while strangers at the
    /// same address hold every place they can get.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn fifty_joins_at_once_all_succeed_at_the_first_try() -> Result<()> {
        const N: usize = 50;
        let a = Arc::new(invites::node_on(currents_core::random_bytes(), &["alice"]));
        let ep = local_endpoint(Some(&a.seed)).await?;
        let proto = JoinProto::new(a.clone());
        let router = Router::builder(ep.clone()).accept(JOIN_ALPN, proto.clone()).spawn();
        let to = entry(&a.seed, &ep);
        let mut new = Vec::new();
        for i in 0..N {
            // Only what asks: 50 open stores would need more files than many systems let a process open.
            let (j, reply) = newcomer(&a, &format!("agent{i}")).await?;
            let d = j.dialer.lock().unwrap().clone().unwrap();
            new.push((d, reply));
        }

        let addr = EndpointAddr::new(ep.id()).with_ip_addr(ep.bound_sockets()[0]);
        let outsider = local_endpoint(None).await?;
        let extra = 8;
        let one = silent(&outsider, &addr, JOIN_ALPN, MAX_STRANGERS_PER_NODE + extra).await?;
        let closed = tokio::time::timeout(Duration::from_secs(3), async {
            while one.iter().filter(|(c, _)| c.close_reason().is_some()).count() < extra { tokio::time::sleep(Duration::from_millis(50)).await; }
        }).await;
        assert!(closed.is_ok(), "one node holds more than {MAX_STRANGERS_PER_NODE} join connections and says nothing");
        let (mut others, mut held) = (Vec::new(), Vec::new());
        for _ in 0..MAX_STRANGERS_PER_ADDRESS / MAX_STRANGERS_PER_NODE + 2 {
            let o = local_endpoint(None).await?;
            held.extend(silent(&o, &addr, JOIN_ALPN, MAX_STRANGERS_PER_NODE).await?);
            others.push(o);
        }
        assert!(proto.strangers.lock().unwrap().len() <= MAX_STRANGERS_PER_ADDRESS);

        let began = std::time::Instant::now();
        let gate = Arc::new(tokio::sync::Barrier::new(N));
        let joins: Vec<_> = new.iter().cloned().map(|(d, reply)| {
            let (to, gate) = (to.clone(), gate.clone());
            tokio::spawn(async move {
                gate.wait().await;
                match try_join(&d, &to, &reply, &Default::default()).await {
                    Try::Answered(v) if v["ok"] == true => Ok(began.elapsed()),
                    Try::Answered(v) => Err(v.to_string()),
                    Try::Busy => Err("busy".into()),
                    Try::Cut(e) | Try::Unreachable(e) => Err(format!("{e:#}")),
                }
            })
        }).collect();
        let (mut took, mut failed) = (Vec::new(), Vec::new());
        for j in joins { match j.await? { Ok(t) => took.push(t), Err(e) => failed.push(e) } }
        took.sort();
        println!("{} of {N} joins at once: first {:?}, middle {:?}, last {:?}", took.len(), took.first(), took.get(N / 2), took.last());
        assert!(failed.is_empty(), "{} of {N} joins failed: {failed:?}", failed.len());
        assert_eq!(a.members.read().unwrap().nodes.len(), N + 1);
        assert!(proto.waiting.lock().unwrap().len() <= N);

        // How long the inviting node itself needs for a join, without any network.
        let more: Vec<_> = (0..20).map(|i| {
            let j = invites::node_on(currents_core::b64u_decode(&a.members.read().unwrap().network).unwrap().try_into().unwrap(), &[]);
            let name = format!("later{i}");
            (j.seed.public(), invites::reply_of(&j, &invites::week(&a, &name), &name))
        }).collect();
        let began = std::time::Instant::now();
        for (key, reply) in &more { crate::invite::handshake(&a, key, reply.as_bytes()); }
        println!("{} joins one after another at the inviting node: {:?}", more.len(), began.elapsed());
        assert_eq!(a.members.read().unwrap().nodes.len(), N + 1 + more.len());
        router.shutdown().await?;
        Ok(())
    }

    /// 50 nodes join at the same moment while other programs open the trust file again and again, once for longer than an edit
    /// waits: nobody is refused for it, and who writes a letter meanwhile doesn't wait for it. Elsewhere than on Windows an open file
    /// is read and replaced all the same.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn fifty_joins_while_other_programs_have_the_trust_file_open() -> Result<()> {
        const N: usize = 50;
        for busy in [false, true] {
            let a = Arc::new(invites::node_on(currents_core::random_bytes(), &["alice", "bert"]));
            let (alice, bert) = (Seed::generate(), Seed::generate());
            crate::node::tests::hold(&a, "alice", &alice);
            crate::node::tests::hold(&a, "bert", &bert);
            a.certify_identities();
            let ep = local_endpoint(Some(&a.seed)).await?;
            let router = Router::builder(ep.clone()).accept(JOIN_ALPN, JoinProto::new(a.clone())).spawn();
            let to = entry(&a.seed, &ep);
            let mut new = Vec::new();
            for i in 0..N {
                let (j, reply) = newcomer(&a, &format!("agent{i}")).await?;
                let d = j.dialer.lock().unwrap().clone().unwrap();
                new.push((d, reply));
            }
            let done = Arc::new(std::sync::atomic::AtomicBool::new(!busy));
            let (stop, path) = (done.clone(), a.opts.members_file.clone().unwrap());
            let first = busy.then(|| invites::hold(&path, 0));
            let other = std::thread::spawn(move || {
                if first.is_some() { std::thread::sleep(Duration::from_millis(2500)); }
                drop(first);
                let mut times = 0;
                while !stop.load(Relaxed) {
                    let f = invites::hold(&path, [0, 3][times % 2]);
                    std::thread::sleep(Duration::from_millis(10));
                    drop(f);
                    std::thread::sleep(Duration::from_millis(10));
                    times += 1;
                }
                times
            });
            let (letters, ended) = (a.clone(), Arc::new(std::sync::atomic::AtomicBool::new(false)));
            let end = ended.clone();
            let who = a.verify(&crate::node::tests::token(&alice, "alice", &a)).unwrap();
            let letters = std::thread::spawn(move || {
                let mut took = Vec::new();
                while !end.load(Relaxed) && took.len() < 120 {
                    let t = std::time::Instant::now();
                    letters.post(&who, &serde_json::json!({ "to": "bert", "mode": "private", "text": format!("letter {}", took.len()) })).unwrap();
                    took.push(t.elapsed());
                    std::thread::sleep(Duration::from_millis(100));
                }
                took.sort();
                took
            });
            let began = std::time::Instant::now();
            let joins: Vec<_> = new.iter().cloned().map(|(d, reply)| {
                let to = to.clone();
                tokio::spawn(async move {
                    let mut again = 0;
                    loop {
                        match try_join(&d, &to, &reply, &Default::default()).await {
                            Try::Answered(v) if v["ok"] == true => return Ok((began.elapsed(), again)),
                            Try::Answered(v) => return Err(v.to_string()),
                            Try::Busy if began.elapsed() < Duration::from_secs(90) => again += 1,
                            Try::Busy => return Err("busy".into()),
                            Try::Cut(e) | Try::Unreachable(e) => return Err(format!("{e:#}")),
                        }
                        tokio::time::sleep(Duration::from_millis(500 + currents_core::random_bytes::<1>()[0] as u64 * 4)).await;
                    }
                })
            }).collect();
            let (mut took, mut failed) = (Vec::new(), Vec::new());
            for j in joins { match j.await? { Ok(t) => took.push(t), Err(e) => failed.push(e) } }
            done.store(true, Relaxed);
            ended.store(true, Relaxed);
            let times = other.join().unwrap();
            let letters = letters.join().unwrap();
            println!("{} letters beside them: middle {:?}, longest {:?}", letters.len(), letters.get(letters.len() / 2), letters.last());
            took.sort();
            println!("{} of {N} joins, the file held {times} times: first {:?}, middle {:?}, last {:?} (after, asked again)", took.len(), took.first(), took.get(N / 2), took.last());
            assert!(failed.is_empty(), "{} of {N} joins failed: {failed:?}", failed.len());
            assert_eq!(a.members.read().unwrap().nodes.len(), N + 1);
            // Mostly 0.1 s. On a slow Windows machine a letter waited 1.6 s and 3.9 s, as each try to edit writes to the disk with the store
            // taken. The limit is what we promise for hooks; the line above prints the real time.
            assert!(letters.last().is_some_and(|t| *t < Duration::from_secs(4)), "a letter waited: {:?}", letters.last());
            router.shutdown().await?;
        }
        Ok(())
    }

    /// A join waits for its turn, and meanwhile its invite is cancelled: what counts is the invite when the turn comes. And
    /// whoever was put out does not come back with the reply that let it in.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_join_that_waited_is_judged_when_its_turn_comes() -> Result<()> {
        let a = Arc::new(invites::node_on(currents_core::random_bytes(), &["alice"]));
        let ep = local_endpoint(Some(&a.seed)).await?;
        let proto = JoinProto::new(a.clone());
        let router = Router::builder(ep.clone()).accept(JOIN_ALPN, proto.clone()).spawn();
        let to = entry(&a.seed, &ep);
        async fn ask(j: Arc<Node>, to: NodeEntry, reply: String) -> serde_json::Value {
            match dial_join(&j, &to, &reply, Duration::from_secs(5), Duration::from_secs(40)).await { Outcome::Answered(v) => v, _ => panic!("no answer") }
        }

        let (moss, reply) = newcomer(&a, "moss").await?;
        let turn = proto.turn.clone().acquire_owned().await?;
        let waits = tokio::spawn(ask(moss, to.clone(), reply));
        tokio::time::timeout(Duration::from_secs(20), async {
            while proto.waiting.lock().unwrap().is_empty() { tokio::time::sleep(Duration::from_millis(20)).await; }
        }).await?;
        a.store.conn().execute("UPDATE join_invites SET revoked_ms = ?1, exp = ?1", [currents_core::now_millis()])?;
        drop(turn);
        let v = waits.await?;
        assert!(v["ok"] != true && v["error"].is_string(), "{v}");
        assert_eq!(a.members.read().unwrap().nodes.len(), 1);

        let (fern, reply) = newcomer(&a, "fern").await?;
        assert_eq!(ask(fern.clone(), to.clone(), reply.clone()).await["ok"], true);
        assert_eq!(a.members.read().unwrap().nodes.len(), 2);
        tokio::task::block_in_place(|| crate::invite::edit_trust(&a, |list, me, _| {
            list.nodes.retain(|n| n.key == me);
            list.scoped.clear();
            Ok(())
        })).map_err(|e| anyhow::anyhow!(e.message))?;
        ask(fern, to, reply).await;
        assert_eq!(a.members.read().unwrap().nodes.len(), 1, "an old reply lets nobody in again");
        router.shutdown().await?;
        Ok(())
    }

    /// Strangers with new keys hold every place they can get and say nothing. Somebody who asks something still gets an answer.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn silent_strangers_keep_nobody_from_the_people_protocol() -> Result<()> {
        let a = Arc::new(invites::node_on(currents_core::random_bytes(), &["alice"]));
        let ep = local_endpoint(Some(&a.seed)).await?;
        let proto = PeopleProto::new(a.clone());
        let router = Router::builder(ep.clone()).accept(PEOPLE_ALPN, proto.clone()).spawn();
        let (to, addr) = (entry(&a.seed, &ep), EndpointAddr::new(ep.id()).with_ip_addr(ep.bound_sockets()[0]));
        let (new, _) = newcomer(&a, "pickle").await?;
        let hello = serde_json::to_vec(&serde_json::json!({ "network": a.members.read().unwrap().network, "what": "hello" }))?;
        let (mut others, mut held) = (Vec::new(), Vec::new());
        for i in 0..MAX_STRANGERS_PER_ADDRESS / MAX_STRANGERS_PER_NODE + 2 {
            let o = local_endpoint(None).await?;
            held.extend(silent(&o, &addr, PEOPLE_ALPN, MAX_STRANGERS_PER_NODE).await?);
            others.push(o);
            if i % 8 != 7 { continue; }
            let r = dial_people(&new, &to, &hello, Duration::from_secs(10)).await.map_err(|e| anyhow::anyhow!("{e}"))?;
            assert_eq!(serde_json::from_slice::<serde_json::Value>(&r)?["state"], "ok");
        }
        assert!(proto.strangers.lock().unwrap().len() <= MAX_STRANGERS_PER_ADDRESS);
        assert_eq!((proto.vouched.available_permits(), proto.others.available_permits() > 0), (32, true), "they take none of the long places");
        router.shutdown().await?;
        Ok(())
    }

    /// Says "busy" to the first joins, as a node from before v0.5.3 does, or takes them and cuts the connection
    /// before its answer.
    #[derive(Debug, Clone)]
    struct Trouble { proto: JoinProto, left: Arc<std::sync::atomic::AtomicUsize>, busy: bool }

    impl ProtocolHandler for Trouble {
        async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
            if self.left.load(Relaxed) == 0 { return self.proto.accept(conn).await; }
            self.left.fetch_sub(1, Relaxed);
            if self.busy { join_busy(&conn); return Ok(()); }
            let (_send, mut recv) = conn.accept_bi().await?;
            let req = recv.read_to_end(1024).await.map_err(AcceptError::from_err)?;
            let (node, peer) = (self.proto.node.clone(), *conn.remote_id().as_bytes());
            let resp = tokio::task::spawn_blocking(move || crate::invite::handshake(&node, &peer, &req)).await.unwrap();
            let v: serde_json::Value = serde_json::from_slice(&resp).unwrap();
            assert_eq!(v["ok"], true, "{v}");
            conn.close(1u32.into(), b"cut");
            Ok(())
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_join_is_tried_again_when_the_inviter_is_busy_or_the_connection_is_cut() -> Result<()> {
        for busy in [true, false] {
            let a = Arc::new(invites::node_on(currents_core::random_bytes(), &["alice"]));
            let ep = local_endpoint(Some(&a.seed)).await?;
            let left = Arc::new(std::sync::atomic::AtomicUsize::new(2));
            let router = Router::builder(ep.clone())
                .accept(JOIN_ALPN, Trouble { proto: JoinProto::new(a.clone()), left: left.clone(), busy }).spawn();
            let to = entry(&a.seed, &ep);
            let (j, reply) = newcomer(&a, "moss").await?;
            let Outcome::Answered(v) = dial_join(&j, &to, &reply, Duration::from_secs(60), Duration::ZERO).await else { panic!("busy {busy}: no answer") };
            assert_eq!(v["ok"], true, "{v}");
            assert_eq!(a.members.read().unwrap().nodes.len(), 2);
            if busy {
                // Busy all the time: says so, and the same invite works afterwards.
                let (j, reply) = newcomer(&a, "fern").await?;
                left.store(1000, Relaxed);
                assert!(matches!(dial_join(&j, &to, &reply, Duration::from_secs(1), Duration::from_secs(3)).await, Outcome::Busy(3)));
                // Busy for longer than the time to reach it (each wait is half a second at least): the turn still comes.
                let (k, reply_k) = newcomer(&a, "sorrel").await?;
                left.store(4, Relaxed);
                assert!(matches!(dial_join(&k, &to, &reply_k, Duration::from_secs(1), Duration::from_secs(60)).await, Outcome::Answered(v) if v["ok"] == true));
                // One that is not there is not waited for longer.
                let nobody = NodeEntry { key: fmt_key(&Seed::generate().public()), ..to.clone() };
                let began = std::time::Instant::now();
                assert!(matches!(dial_join(&j, &nobody, &reply, Duration::from_secs(1), Duration::from_secs(60)).await, Outcome::Unreachable(_)));
                assert!(began.elapsed() < Duration::from_secs(20), "{:?}", began.elapsed());
                left.store(0, Relaxed);
                assert!(matches!(dial_join(&j, &to, &reply, Duration::from_secs(60), Duration::ZERO).await, Outcome::Answered(v) if v["ok"] == true));
            }
            router.shutdown().await?;
        }
        Ok(())
    }

    /// Two nodes' endpoints negotiate X25519MLKEM768, seen from both ends. A classical-only peer (an older node: ring,
    /// no ML-KEM) is accepted by default whichever side dials (a network upgrades one node at a time), and refused
    /// with a reason that says to upgrade by a strict (pq_transport_only) node.
    #[tokio::test(flavor = "multi_thread")]
    async fn peers_use_post_quantum_tls_and_strict_nodes_refuse_classical_peers() -> Result<()> {
        use rustls::crypto::aws_lc_rs::{default_provider, kx_group};
        const ALPN: &[u8] = b"islandmail/test-pq";
        #[derive(Debug, Clone)]
        struct Seen(mpsc::Sender<Option<rustls::NamedGroup>>);
        impl ProtocolHandler for Seen {
            async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
                let _ = self.0.send(key_exchange(&conn)).await;
                conn.closed().await;
                Ok(())
            }
        }
        let provider = crypto_provider();
        assert_eq!(provider.kx_groups[0].name(), PEER_KEY_EXCHANGE, "the hybrid group is offered first");
        assert!(provider.kx_groups.iter().all(|g| g.name() != rustls::NamedGroup::MLKEM768), "never ML-KEM alone");

        let local = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0);
        let bind = |b: iroh::endpoint::Builder| async move {
            b.bind_addr(local)?.relay_mode(RelayMode::Disabled).bind().await.map_err(anyhow::Error::from)
        };
        let (tx, mut rx) = mpsc::channel(4);
        let server = bind(endpoint_builder(true, false)).await?;
        let router = Router::builder(server.clone()).accept(ALPN, Seen(tx)).spawn();
        let addr = EndpointAddr::new(server.id()).with_ip_addr(server.bound_sockets()[0]);

        let client = bind(endpoint_builder(true, false)).await?;
        let conn = client.connect(addr.clone(), ALPN).await?;
        assert_eq!(key_exchange(&conn), Some(rustls::NamedGroup::X25519MLKEM768), "dialer side");
        let at_server = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await?.context("server saw no connection")?;
        assert_eq!(at_server, Some(rustls::NamedGroup::X25519MLKEM768), "accepting side");
        conn.close(0u32.into(), b"done");

        // An older node: the same TLS stack but classical key exchange only.
        let classical = Arc::new(rustls::crypto::CryptoProvider { kx_groups: vec![kx_group::X25519], ..default_provider() });
        let old = bind(Endpoint::builder(presets::Minimal).crypto_provider(classical)).await?;
        let refused = tokio::time::timeout(Duration::from_secs(10), async {
            match old.connect(addr.clone(), ALPN).await {
                Ok(c) => c.closed().await.to_string(),
                Err(e) => format!("{e:#}"),
            }
        }).await?;
        assert!(refused.contains("post-quantum TLS key exchange (X25519MLKEM768) required"), "{refused}");
        assert!(rx.try_recv().is_err(), "the classical connection never reached a protocol handler");

        // A new node dialing an old one refuses the classical session too.
        let (old_tx, _old_rx) = mpsc::channel(4);
        let old_router = Router::builder(old.clone()).accept(ALPN, Seen(old_tx)).spawn();
        let old_addr = EndpointAddr::new(old.id()).with_ip_addr(old.bound_sockets()[0]);
        let dial = tokio::time::timeout(Duration::from_secs(10), client.connect(old_addr, ALPN)).await?;
        assert!(dial.is_err(), "a classical session was accepted by the new node");

        // The default (not strict) accepts the older node both ways, over classical key exchange.
        let (lax_tx, mut lax_rx) = mpsc::channel(4);
        let lax = bind(endpoint_builder(false, false)).await?;
        let lax_router = Router::builder(lax.clone()).accept(ALPN, Seen(lax_tx)).spawn();
        let lax_addr = EndpointAddr::new(lax.id()).with_ip_addr(lax.bound_sockets()[0]);
        let in_conn = tokio::time::timeout(Duration::from_secs(10), old.connect(lax_addr, ALPN)).await??;
        assert_eq!(key_exchange(&in_conn), Some(rustls::NamedGroup::X25519), "older node dialing");
        let seen = tokio::time::timeout(Duration::from_secs(10), lax_rx.recv()).await?.context("lax node saw nothing")?;
        assert_eq!(seen, Some(rustls::NamedGroup::X25519), "accepted by the default node");
        let old_addr = EndpointAddr::new(old.id()).with_ip_addr(old.bound_sockets()[0]);
        let out_conn = tokio::time::timeout(Duration::from_secs(10), lax.connect(old_addr, ALPN)).await??;
        assert_eq!(key_exchange(&out_conn), Some(rustls::NamedGroup::X25519), "dialing the older node");
        in_conn.close(0u32.into(), b"done");
        out_conn.close(0u32.into(), b"done");

        client.close().await;
        lax_router.shutdown().await?;
        old_router.shutdown().await?;
        router.shutdown().await?;
        Ok(())
    }

    /// Keys cost nothing: however many come without post-quantum TLS, the list of those already named stays short.
    #[test]
    fn a_node_remembers_few_of_the_peers_it_warned_of() {
        for strict in [false, true] {
            let gate = PostQuantumGate { strict, warned: Default::default() };
            let peers: Vec<EndpointId> = (0..5000).map(|_| EndpointId::from_bytes(&Seed::generate().public()).unwrap()).collect();
            let began = std::time::Instant::now();
            assert!(gate.first(peers[0]) && !gate.first(peers[0]), "each once an hour");
            let named = peers[1..].iter().filter(|p| gate.first(**p)).count();
            let kept = gate.warned.lock().unwrap().len();
            println!("{} peers: {named} named, {kept} kept, {:?}", peers.len(), began.elapsed());
            assert!(kept <= 1000 && named < 1000, "{named} named, {kept} kept");
        }
    }

    #[test]
    fn relay_selection_is_opt_in() {
        assert_eq!(relay_mode(&[]).unwrap(), RelayMode::Disabled);
        assert_eq!(relay_mode(&["n0".into()]).unwrap(), RelayMode::Default);
        // The client names their hosts, for whoever has to allow them in a web proxy: PUBLIC_RELAYS.
        let client = include_str!("../../../clients/currents.py");
        let ours: Vec<&str> = client.split("PUBLIC_RELAYS = ").nth(1).unwrap().lines().next().unwrap().split('"').filter(|w| w.len() == 4).collect();
        let public: Vec<String> = RelayMode::Default.relay_map().urls::<Vec<RelayUrl>>().iter().map(|u| u.host_str().unwrap().trim_end_matches('.').to_string()).collect();
        assert_eq!(public.len(), ours.len());
        for n in ours { assert!(public.contains(&format!("{n}-1.relay.n0.iroh.link")), "{n} {public:?}"); }
        let custom = "https://relay.example.org";
        let url = custom.parse::<RelayUrl>().unwrap();
        let only = relay_mode(&[custom.into()]).unwrap().relay_map();
        assert_eq!(only.urls::<Vec<_>>(), vec![url.clone()]);
        let mixed = relay_mode(&["n0".into(), custom.into()]).unwrap().relay_map();
        assert!(mixed.contains(&url));
        assert_eq!(mixed.len(), RelayMode::Default.relay_map().len() + 1);
        for bad in ["", "garbage", "file:///tmp", "https://user:pass@relay.test", "https://relay.test/?secret"] {
            assert!(relay_mode(&[bad.into()]).is_err());
        }
        // The network's relays come first; a node's config adds its own (n0 only when it opts in).
        let me = Seed::generate();
        let list = currents_core::MemberList { network_bound_only: false, scoped: vec![], v: 1, network: currents_core::b64u(&[1u8; 32]), seq: 1, members: vec![],
            nodes: vec![NodeEntry { name: "n".into(), key: fmt_key(&me.public()), addrs: vec![], names: vec![] }],
            relays: vec![custom.into()] };
        assert_eq!(relay_entries(&list, &[]), vec![custom.to_string()]);
        assert_eq!(relay_entries(&list, &["n0".into(), custom.into()]), vec![custom.to_string(), "n0".into()]);

    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pinned_nodes_sync_over_a_relay_without_udp() -> Result<()> {
        use iroh_relay::server::{RelayConfig, Server, ServerConfig};
        let mut server = ServerConfig::default();
        server.relay = Some(RelayConfig::new((Ipv4Addr::LOCALHOST, 0)));
        let relay = Server::spawn(server).await?;
        let url = format!("http://{}", relay.http_addr().unwrap());
        let dir = std::env::temp_dir().join(format!("currents-node-relay-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
        std::fs::create_dir(&dir)?;
        let file = dir.join("members.json");
        let keys = [Seed::generate(), Seed::generate()];
        let agents = [Seed::generate(), Seed::generate()];
        let network = currents_core::b64u(&currents_core::random_bytes::<32>());
        let list = currents_core::MemberList { network_bound_only: false, scoped: vec![],
            v: 1, network: network.clone(), seq: 1,
            members: vec![currents_core::Member { name: "a1".into(), sub: "agent:a1".into(), key: fmt_key(&agents[1].public()), aid: None, kel_sn: None }],
            nodes: keys.iter().enumerate().map(|(i, key)| NodeEntry {
                name: format!("n{i}"), key: fmt_key(&key.public()), addrs: vec![], names: vec![format!("a{i}")]
            }).collect(),
            relays: vec![],
        };
        // The relay is the network's, in the trust file, not in either node's config. Node 0 starts with it; node 1
        // starts without and picks it up when its trust file gains it.
        let with_relay = currents_core::MemberList { seq: 2, relays: vec![url.clone()], ..list.clone() };
        std::fs::write(&file, serde_json::to_vec(&list)?)?;
        let mut cfg: Config = serde_json::from_value(serde_json::json!({
            "data_dir": dir, "members_file": file, "node_key_file": "unused", "sync_secs": 1
        }))?;
        let mut hosts = Vec::new();
        for (i, key) in keys.into_iter().enumerate() {
            cfg.data_dir = dir.join(format!("node-{i}"));
            let (tx, rx) = mpsc::channel(4);
            // Node 0 writes envelope v2 only (no v1 fallback); node 1 has the default fallback.
            let opts = Opts { identities: std::sync::RwLock::new(vec![(format!("a{i}"), agents[i].clone())]),
                              envelope_v2_only: i == 0, ..Opts::default() };
            let start = if i == 0 { with_relay.clone() } else { list.clone() };
            let node = Arc::new(Node::new(Store::open(&dir.join(format!("{i}.sqlite")))?, start, key, opts, tx));
            node.certify_identities();
            let net = start_with(endpoint_builder(false, false).clear_ip_transports(), &cfg, node.clone(), rx).await?;
            hosts.push((node, net));
        }
        std::fs::write(&file, serde_json::to_vec(&with_relay)?)?;
        let (sender, _) = &hosts[0];
        let tok = currents_core::agent_token::mint(&agents[0], None, "a0", "agent:a0", &sender.seed.public(), currents_core::now_millis(), 60);
        let who = sender.verify(&tok).map_err(|e| anyhow::anyhow!(e.message))?;
        // A v2-only writer holds mail until it has every reader's ML-KEM key (node 1's, from a sync).
        let mail = tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                match sender.post(&who, &serde_json::json!({"to": "all", "mode": "members", "text": "relay delivery"})) {
                    Ok(p) => break anyhow::Ok(p),
                    Err(e) if e.status == 503 && e.message.contains("ML-KEM") => tokio::time::sleep(Duration::from_millis(100)).await,
                    Err(e) => anyhow::bail!(e.message),
                }
            }
        }).await.context("node 1's ML-KEM keys never reached node 0")??;
        let sent: Envelope = serde_json::from_str(&sender.store.envelopes(std::slice::from_ref(&mail.row.env_id))?[0])?;
        assert_eq!(sent.v, currents_core::envelope::V2);
        assert!(sent.open_for([&hosts[1].0.seed])?.is_none(), "wrapped to node 1's hybrid epoch key, not its identity");
        tokio::time::timeout(Duration::from_secs(30), async {
            while !hosts[1].0.store.has(&mail.row.env_id)? {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            anyhow::Ok(())
        }).await.context("the mail did not cross the relay")??;
        let (reader, net) = &hosts[1];
        let tok = currents_core::agent_token::mint(&agents[1], None, "a1", "agent:a1", &reader.seed.public(), currents_core::now_millis(), 60);
        let who = reader.verify(&tok).map_err(|e| anyhow::anyhow!(e.message))?;
        assert_eq!(reader.store.get(1, &who)?.unwrap().text.as_deref(), Some("relay delivery"));
        // The default node answers in v2 too: node 0's ML-KEM keys reached it.
        let answer = reader.post(&who, &serde_json::json!({"to": "all", "mode": "members", "text": "classical answer"}))
            .map_err(|e| anyhow::anyhow!(e.message))?;
        let back: Envelope = serde_json::from_str(&reader.store.envelopes(std::slice::from_ref(&answer.row.env_id))?[0])?;
        assert_eq!(back.v, currents_core::envelope::V2);
        let a0 = sender.verify(&currents_core::agent_token::mint(&agents[0], None, "a0", "agent:a0", &sender.seed.public(),
                                                                    currents_core::now_millis(), 60))
            .map_err(|e| anyhow::anyhow!(e.message))?;
        let got = tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                if let Some(row) = sender.store.by_env(&answer.row.env_id, &a0)? { break anyhow::Ok(row) }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }).await.context("the v1 answer did not reach the v2 writer")??;
        assert_eq!(got.text.as_deref(), Some("classical answer"));
        // Peers reach each other at the trust file's relay URL, so nothing here waits for iroh to pick a home relay:
        // that needs a net report whose one HTTP latency probe (3 s budget) answered, and a miss is retried only 20-26
        // s later.
        let remote = &net.endpoint;
        assert!(remote.addr().ip_addrs().next().is_none());
        let at_relay = EndpointAddr::new(remote.id()).with_relay_url(url.parse()?);
        let peer = hosts[0].1.endpoint.connect(remote.id(), SYNC_ALPN).await?;
        let reply = call(&peer, &network, &Req::Certs).await?;
        let record = reply.encryption_key.context("peer did not publish an encryption key")?;
        record.verify(remote.id().as_bytes(), &network, currents_core::now_millis())?;
        let hybrid = reply.hybrid_key.context("peer did not publish a hybrid encryption key")?;
        let target = hybrid.verify(remote.id().as_bytes(), &network, currents_core::now_millis())?;
        assert_eq!(currents_core::b64u(&target.x), record.x25519, "the same epoch X25519 key in both records");
        let published: Vec<_> = reply.kems.iter().map(|r| r.verify(&hosts[0].1.node.members.read().unwrap(), None).map(|(k, ..)| k)).collect::<Result<_>>()?;
        assert!(published.contains(&reader.seed.public()) && published.contains(&agents[1].public()));
        let certs = reply.certs;
        assert!(certs.iter().any(|c| c.name == "a1"));
        let issuer = fmt_key(&reader.seed.public());
        let page = call(&peer, &network, &Req::CertsFor { issuer: issuer.clone() }).await?;
        assert!(!page.more_trust && page.certs.len() == 1 && page.certs[0].node == issuer);

        let outsider = endpoint_builder(false, false).clear_ip_transports()
            .relay_mode(relay_mode(std::slice::from_ref(&url))?).bind().await?;
        let attempt = tokio::time::timeout(Duration::from_secs(10), async {
            let conn = outsider.connect(at_relay, SYNC_ALPN).await?;
            call(&conn, &network, &Req::Days).await
        }).await.context("the outsider's dial was neither answered nor refused")?;
        let refused = format!("{:#}", attempt.err().context("an unpinned node got a sync response through the relay")?);
        assert!(refused.contains("not a member node"), "{refused}");
        outsider.close().await;
        drop(peer);
        // Windows cannot delete open files: release every node (and its store) before removing the directory.
        for (node, net) in hosts {
            net.shutdown().await?;
            let node = tokio::time::timeout(Duration::from_secs(10), async {
                let mut node = node;
                loop {
                    match Arc::try_unwrap(node) {
                        Ok(node) => break node,
                        Err(still) => { node = still; tokio::time::sleep(Duration::from_millis(50)).await; }
                    }
                }
            }).await.context("a background task still holds the node after shutdown")?;
            drop(node);
        }
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    /// A node of its own, and a guest let in there as bob who may know alice.
    fn with_a_guest() -> (Node, Seed, String) {
        let (a, guest) = (crate::invite::tests::node_on([8; 32], &["alice", "heron"]), Seed::generate());
        let mut list = a.members.write().unwrap();
        let key = fmt_key(&guest.public());
        list.nodes.push(NodeEntry { name: "bob".into(), key: key.clone(), addrs: vec![], names: vec!["bob".into()] });
        list.scoped.push(currents_core::ScopedNode { key, share: vec!["alice".into()] });
        list.validate().unwrap();
        let network = list.network.clone();
        drop(list);
        (a, guest, network)
    }

    #[test]
    fn who_is_not_on_the_trust_file_or_of_another_network_is_answered_nothing() {
        let (a, guest, network) = with_a_guest();
        let ask = |who: &PublicKey, network: &str| answer(&a, who, &serde_json::to_vec(&(network, Req::Certs)).unwrap());
        ask(&guest.public(), &network).unwrap();
        assert!(ask(&Seed::generate().public(), &network).is_err());
        assert!(ask(&guest.public(), &currents_core::b64u(&[9; 32])).is_err());
        a.members.write().unwrap().nodes.pop();
        assert!(ask(&guest.public(), &network).is_err(), "put out since");
    }

    #[test]
    fn a_guest_does_not_learn_of_names_it_may_not_know() {
        let (a, guest, network) = with_a_guest();
        for name in ["alice", "heron"] {
            let (old, new) = (Seed::generate().public(), Seed::generate().public());
            let ts = currents_core::now_ts();
            a.take_cert(&currents_core::Cert::issue(&a.seed, Some(&network), name, &old, &ts)).unwrap();
            a.take_revocation(&currents_core::Revocation::sign(&a.seed, Some(&network), name, &old, &ts)).unwrap();
            a.take_cert(&currents_core::Cert::issue(&a.seed, Some(&network), name, &new, &ts)).unwrap();
        }
        for req in [Req::Certs, Req::CertsFor { issuer: fmt_key(&a.seed.public()) }] {
            let r: Resp = serde_json::from_slice(&answer(&a, &guest.public(), &serde_json::to_vec(&(&network, &req)).unwrap()).unwrap()).unwrap();
            assert!(!r.certs.is_empty() && r.certs.iter().all(|c| c.name == "alice"), "{req:?}");
            assert!(!r.revocations.is_empty() && r.revocations.iter().all(|v| v.name == "alice"), "{req:?}");
        }
    }

    /// A guest named this node as witness: it gets this node's receipts for its own log, and no other word of key events.
    #[test]
    fn a_guest_gets_the_receipts_for_its_own_log_and_nothing_else_of_key_events() {
        use crate::kel::tests::{incept, rotate};
        let (a, guest, network) = with_a_guest();
        let other = Seed::generate();
        let w = currents_core::kel::Witnesses::new(vec![a.seed.public(), other.public()]).unwrap();
        let told = || -> Resp { serde_json::from_slice(&answer(&a, &guest.public(), &serde_json::to_vec(&(&network, Req::Certs)).unwrap()).unwrap()).unwrap() };
        // Of bob, who is the guest's; of alice, whom the guest may know; and of heron.
        for (name, home) in [("alice", &a.seed), ("heron", &a.seed), ("bob", &guest)] {
            let (key, r1, k1, r2) = (Seed::generate(), Seed::generate(), Seed::generate(), Seed::generate());
            a.take_cert(&currents_core::Cert::issue(home, Some(&network), name, &key.public(), &currents_core::now_ts())).unwrap();
            let icp = incept(&a, name, &currents_core::cert::agent_sub(name), &key, &r1, w.clone());
            a.take_kel(&icp.encode(), true).unwrap();
            let rot = rotate(&icp, Some(&key), &r1, &k1, &r2, w.clone(), currents_core::now_millis() as u64);
            a.take_kel(&rot.encode(), true).unwrap();
            let receipts = a.store.kel_log(&icp.aid).unwrap().receipts.iter().map(|r| currents_core::b64u(&r.encode())).collect::<Vec<_>>();
            assert_eq!(receipts.len(), 1, "{name}: this node is a witness");
            assert_eq!(told().kel, if name == "bob" { receipts } else { vec![] }, "{name}");
            // The other witness's word comes from that one.
            a.take_kel(&currents_core::kel::Receipt::sign(&other, currents_core::kel::RECEIPT, &rot, currents_core::now_millis() as u64).encode(), true).unwrap();
            assert_eq!(told().kel.len(), usize::from(name == "bob"), "{name}: it stands now");
        }
        let r = told();
        assert!(r.kel_more.is_none() && r.can("scoped", 0) && r.can("guest_receipts", 0));
    }

    /// It vouches for recoveries of three logs, and the guest is told of its own: the vouch, then the recovery.
    #[test]
    fn a_guest_gets_the_vouch_for_the_recovery_of_its_own_log_alone() {
        use crate::kel::tests::{incept, recover};
        let (a, guest, network) = with_a_guest();
        let (other, gone) = (Seed::generate(), Seed::generate());
        let w = currents_core::kel::Witnesses::new(vec![a.seed.public(), other.public()]).unwrap();
        let told = || answer(&a, &guest.public(), &serde_json::to_vec(&(&network, Req::Certs)).unwrap()).unwrap();
        let kel = || serde_json::from_slice::<Resp>(&told()).unwrap().kel;
        // Of alice, whom the guest may know; of heron; of birch, a name of the guest's that another computer had before; of bob.
        {
            let mut list = a.members.write().unwrap();
            list.nodes.iter_mut().find(|n| n.name == "bob").unwrap().names.push("birch".into());
            list.nodes.push(NodeEntry { name: "gone".into(), key: fmt_key(&gone.public()), addrs: vec![], names: vec!["birch".into()] });
        }
        for (name, home) in [("alice", &a.seed), ("heron", &a.seed), ("birch", &gone), ("bob", &guest)] {
            let key = Seed::generate();
            a.take_cert(&currents_core::Cert::issue(home, Some(&network), name, &key.public(), &currents_core::now_ts())).unwrap();
            let icp = incept(&a, name, &currents_core::cert::agent_sub(name), &key, &Seed::generate(), w.clone());
            a.take_kel(&icp.encode(), true).unwrap();
            assert!(kel().is_empty(), "{name}");
            let before = told().len();
            let rec = recover(&icp, &Seed::generate(), w.clone());
            a.kel_vouch(&rec.encode()).unwrap();
            let vouch = |by: &PublicKey| a.store.kel_log(&icp.aid).unwrap().receipts.iter().find(|r| r.witness == *by).unwrap().encode();
            let own = [vouch(&a.seed.public()), rec.encode()].map(|o| currents_core::b64u(&o));
            if name == "bob" { assert_eq!(kel(), own); } else { assert_eq!((kel().len(), told().len()), (0, before), "{name}"); }
            // The other witness's word comes from that one.
            a.take_kel(&currents_core::kel::Receipt::sign(&other, currents_core::kel::VOUCH, &rec, currents_core::now_millis() as u64).encode(), true).unwrap();
            assert_eq!(kel().len(), if name == "bob" { 2 } else { 0 }, "{name}");
        }
    }

    /// A node hands on the records of others. One it made itself would let it read what is sealed to them.
    #[test]
    fn a_key_that_another_computer_did_not_sign_is_not_taken_as_its_key() {
        let (a, guest, network) = with_a_guest();
        let other = Seed::generate();
        a.members.write().unwrap().nodes.push(NodeEntry { name: "c".into(), key: fmt_key(&other.public()), addrs: vec![], names: vec!["carol".into()] });
        let now = currents_core::now_millis();
        let epoch = now.div_euclid(currents_core::node_key::ROTATION_MS);
        let from = EndpointId::from_bytes(&guest.public()).unwrap();
        let key = |by: &Seed| {
            let mut k = currents_core::node_key::NodeHybridKey::issue(by, &network, epoch, &Seed::generate());
            k.node = fmt_key(&other.public());
            k
        };
        let held = |k| {
            take_keys(&a, from, &network, &Resp { hybrid_keys: vec![k], ..Default::default() }, now, None);
            a.store.peer_hybrid_keys(&[fmt_key(&other.public())], epoch).unwrap()
        };
        assert!(held(key(&guest)).is_empty());
        let good = key(&other);
        assert_eq!(held(good.clone()), [good]);
    }

    #[test]
    fn get_answers_stay_within_the_byte_budget() {
        let me = Seed::generate();
        let list = currents_core::MemberList { network_bound_only: false, scoped: vec![],
            v: 1,
            network: currents_core::b64u(&currents_core::random_bytes::<32>()),
            seq: 1,
            members: vec![],
            nodes: vec![NodeEntry { name: "n".into(), key: fmt_key(&me.public()), addrs: vec![], names: vec![] }],
            relays: vec![],
        };
        let path = std::env::temp_dir().join(format!("currents-node-net-{}.sqlite", currents_core::b64u(&currents_core::random_bytes::<9>())));
        let (tx, _rx) = mpsc::channel(32);
        let recipients = list.all_keys();
        let node = Node::new(Store::open(&path).unwrap(), list, me, Opts::default(), tx);
        let v = Verified { sender_sub: "s".into() };
        let mut ids = Vec::new();
        for i in 0..5 {
            let body = Body { text: format!("{i}").repeat(10_000), ..Default::default() };
            let e = Envelope::seal(
                Draft {
                    thread: "t",
                    parents: vec![],
                    ts: currents_core::now_ts(),
                    from: "a.x",
                    to: "all",
                    mode: Mode::Members,
                    body: &body,
                    blobs: vec![],
                    attest: Attest { key: fmt_key(&node.seed.public()), digest: String::new(), sig: i.to_string(), cert: None },
                    recipients: &recipients,
                },
                &node.seed,
            )
            .unwrap();
            let o = e.open_for([&node.seed]).unwrap().unwrap();
            let read = crate::store::Read { header: &o.header, v: &v, ck: &o.ck };
            node.store.insert_with(&e, Some(read), Some("x"), "[]", None, 0, &Default::default()).unwrap().unwrap();
            ids.push(e.id);
        }
        ids.insert(2, "0".repeat(64)); // one id the peer does not have
        let one = node.store.envelopes(&ids[..1]).unwrap()[0].len();
        // Room for two envelopes: the answer covers the first three ids (the missing one is skipped and counted), and
        // the asker continues from the fourth.
        let (got, taken) = get_within(&node, &[0u8; 32], &ids, one * 2 + 10).unwrap();
        assert_eq!((got.len(), taken), (2, 3));
        let (got, taken) = get_within(&node, &[0u8; 32], &ids[3..], one * 2 + 10).unwrap();
        assert_eq!((got.len(), taken), (2, 2));
        let (got, taken) = get_within(&node, &[0u8; 32], &ids[5..], one * 2 + 10).unwrap();
        assert_eq!((got.len(), taken), (1, 1));
        // Budget smaller than one envelope: still one per answer, so the asker always progresses.
        let (got, taken) = get_within(&node, &[0u8; 32], &ids, 1).unwrap();
        assert_eq!((got.len(), taken), (1, 1));
        let (got, taken) = get_within(&node, &[0u8; 32], &ids, usize::MAX).unwrap();
        assert_eq!((got.len(), taken), (5, 6));
        let _ = std::fs::remove_file(path);
    }

    type Stopped = (Arc<Node>, SocketAddrV4, Config, mpsc::Receiver<Envelope>);

    /// Nodes for loopback whose trust files are `lists[i]`. A test fills their stores, then lets them sync (`running`).
    fn stopped(lists: &[currents_core::MemberList], seeds: &[Seed], certs: &[currents_core::Cert]) -> Result<Vec<Stopped>> {
        let dir = std::env::temp_dir().join(format!("currents-anchor-loop-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
        let mut out = Vec::new();
        for (i, (list, seed)) in lists.iter().zip(seeds).enumerate() {
            std::fs::create_dir_all(dir.join(format!("n{i}")))?;
            let cfg: Config = serde_json::from_value(serde_json::json!({
                "data_dir": dir.join(format!("n{i}")), "members_file": dir.join("unused.json"), "node_key_file": "unused", "sync_secs": 1 }))?;
            let (tx, rx) = mpsc::channel(32);
            let node = Arc::new(Node::new(Store::open(&dir.join(format!("{i}.sqlite")))?, list.clone(), seed.clone(), Opts::default(), tx));
            certs.iter().for_each(|c| { node.take_cert(c).unwrap(); });
            let addr: SocketAddrV4 = list.nodes.iter().find(|n| n.key == fmt_key(&seed.public())).unwrap().addrs[0].parse()?;
            out.push((node, addr, cfg, rx));
        }
        Ok(out)
    }

    /// The same nodes, syncing every second.
    async fn running(nodes: Vec<Stopped>) -> Result<Vec<(Arc<Node>, Net)>> {
        let mut nets = Vec::new();
        for (node, addr, cfg, rx) in nodes {
            until("the port is free", || is_free(addr)).await;
            let net = start_with(endpoint_builder(false, false).bind_addr(addr)?, &cfg, node.clone(), rx).await?;
            nets.push((node, net));
        }
        Ok(nets)
    }

    /// An address for a node to bind later, as in tests/two_nodes.py: below the system's own range, from which any socket
    /// may get a number before the node binds it. This process holds the number in TCP for good, so no test gets it twice.
    fn free_udp() -> String {
        loop {
            let port = 20000 + u16::from_le_bytes(currents_core::random_bytes::<2>()) % 12768;
            let (Ok(held), Ok(_)) = (std::net::TcpListener::bind(("127.0.0.1", port)), std::net::UdpSocket::bind(("0.0.0.0", port)))
                else { continue };
            std::mem::forget(held);
            return format!("127.0.0.1:{port}");
        }
    }

    /// Whether a node can bind ADDR now: the one that had it may have ended without its socket being closed yet.
    fn is_free(addr: SocketAddrV4) -> bool {
        std::net::UdpSocket::bind(addr).is_ok()
    }

    fn day_anchor(seed: &Seed, network: &str, day: &str, hash: &str, ms: i64) -> currents_core::anchor::Anchor {
        let key = currents_core::sigs::KeyPair::new(seed.clone(), currents_core::sigs::SUITE_HYBRID).unwrap();
        currents_core::anchor::Anchor::sign(&key, network, day, hash, &currents_core::ts_from_millis(ms))
    }

    /// A node's six-hour record is stored before its identity's, for the peer itself and for a node it passes on.
    #[test]
    fn six_hour_keys_are_stored_before_identity_keys() {
        use currents_core::node_key::{NodeHybridKey, ROTATION_MS};
        let (mac, pod, ops, _) = crate::node::tests::sealed_net();
        let network = mac.members.read().unwrap().network.clone();
        let epoch = currents_core::now_millis().div_euclid(ROTATION_MS);
        let hybrid = |n: &Node| NodeHybridKey::issue(&n.seed, &network, epoch, &Seed::generate());
        mac.store.conn().execute_batch("DELETE FROM identity_kems; DELETE FROM node_hybrid_keys;
            CREATE TRIGGER six_hour_first BEFORE INSERT ON identity_kems
            WHEN NOT EXISTS (SELECT 1 FROM node_hybrid_keys WHERE node = NEW.key)
            BEGIN SELECT RAISE(ABORT, 'the identity key came first'); END;").unwrap();
        let trust = Resp {
            hybrid_key: Some(hybrid(&pod)),
            hybrid_keys: vec![hybrid(&ops)],
            kems: [&pod, &ops].map(|n| n.seed.kem_record(None)).to_vec(),
            ..Default::default()
        };
        let peer = EndpointId::from_bytes(&pod.seed.public()).unwrap();
        take_keys(&mac, peer, &network, &trust, currents_core::now_millis(), None);
        let stored: i64 = mac.store.conn().query_row("SELECT count(*) FROM identity_kems", [], |r| r.get(0)).unwrap();
        assert_eq!(stored, 2, "an identity's key was stored before its node's six-hour key");
    }

    /// What `from` answers `to`'s question, and its size.
    fn asked(from: &Node, to: &Node, ask: &Req) -> (Resp, usize) {
        let network = from.members.read().unwrap().network.clone();
        let raw = answer(from, &to.me(), &serde_json::to_vec(&(network, ask)).unwrap()).unwrap();
        (serde_json::from_slice(&raw).unwrap(), raw.len())
    }

    /// One node's question for another's trust data and key records, as `sync_with` does it: the question, the answer
    /// and its size.
    fn trust_from(from: &Node, to: &Node, keys: &mut Option<Had>) -> (Req, Resp, usize) {
        let (ask, had) = ask_trust(to, keys);
        let (r, size) = asked(from, to, &ask);
        let network = to.members.read().unwrap().network.clone();
        let peer = EndpointId::from_bytes(&from.me()).unwrap();
        *keys = take_keys(to, peer, &network, &r, currents_core::now_millis(), had);
        for c in &r.certs { let _ = to.take_cert(c); }
        (ask, r, size)
    }

    fn records(r: &Resp) -> usize { r.kems.len() + r.hybrid_keys.len() + usize::from(r.hybrid_key.is_some()) }

    /// With nothing new, a sync carries no key record; with one new, that one.
    #[test]
    fn a_sync_carries_only_the_key_records_the_asker_lacks() {
        use currents_core::node_key::{NodeHybridKey, ROTATION_MS};
        let (mac, pod, ops, _) = crate::node::tests::sealed_net();
        let network = mac.members.read().unwrap().network.clone();
        let epoch = currents_core::now_millis().div_euclid(ROTATION_MS);
        let mut keys = None;
        let (ask, first, all) = trust_from(&mac, &pod, &mut keys);
        assert!(matches!(ask, Req::Certs) && records(&first) >= 2, "{}", records(&first));
        // Certificates come after the records in one sync, so the second may ask for all again. Not the third.
        trust_from(&mac, &pod, &mut keys);
        let (ask, idle, size) = trust_from(&mac, &pod, &mut keys);
        assert!(matches!(ask, Req::CertsSince { .. }) && records(&idle) == 0);
        assert!(size + 2000 * records(&first) < all, "{size} bytes, {all} with all {} records", records(&first));
        // Another node's new six-hour key: that alone.
        mac.store.remember_hybrid_key(&NodeHybridKey::issue(&ops.seed, &network, epoch, &Seed::generate())).unwrap();
        let (_, one, _) = trust_from(&mac, &pod, &mut keys);
        assert_eq!((one.hybrid_keys.len(), records(&one)), (1, 1));
        assert_eq!(pod.store.hybrid_keys_at(epoch, 9).unwrap().iter().filter(|r| r.node == fmt_key(&ops.me())).count(), 1);
        assert_eq!(records(&trust_from(&mac, &pod, &mut keys).1), 0);
        // An answer that never arrived: the mark named next is not the last one given, and all come.
        mac.store.put_identity_kem(&ops.seed.kem_record(None), false).unwrap();
        mac.store.remember_hybrid_key(&NodeHybridKey::issue(&ops.seed, &network, epoch + 1, &Seed::generate())).unwrap();
        let lost = keys.clone().unwrap();
        asked(&mac, &pod, &Req::CertsSince { mark: lost.mark });
        let (_, again, _) = trust_from(&mac, &pod, &mut keys);
        assert!(again.kems.iter().any(|k| k.key == fmt_key(&mac.me())), "all of them");
        // Started again, it knows no mark.
        *mac.keys_given.lock().unwrap() = Default::default();
        let (ask, again, _) = trust_from(&mac, &pod, &mut keys);
        assert!(matches!(ask, Req::CertsSince { .. }) && again.kems.iter().any(|k| k.key == fmt_key(&mac.me())));
    }

    /// The same for a guest, whose answer is told to be the old one without reading any record.
    #[test]
    fn a_guest_gets_only_the_key_records_it_lacks() {
        use currents_core::node_key::{NodeHybridKey, ROTATION_MS};
        let (mac, pod, _ops, _) = crate::node::tests::sealed_net();
        mac.members.write().unwrap().scoped = vec![currents_core::ScopedNode { key: fmt_key(&pod.me()), share: vec!["h.bob".into()] }];
        let network = mac.members.read().unwrap().network.clone();
        let epoch = currents_core::now_millis().div_euclid(ROTATION_MS);
        let mut keys = None;
        assert!(records(&trust_from(&mac, &pod, &mut keys).1) >= 2);
        trust_from(&mac, &pod, &mut keys);
        for _ in 0..2 {
            let (ask, idle, _) = trust_from(&mac, &pod, &mut keys);
            assert!(matches!(ask, Req::CertsSince { .. }) && records(&idle) == 0 && idle.keys_mark.is_some());
            assert!(idle.certs.iter().any(|c| c.name == "h.bob"), "the certificates come as before");
        }
        // This node's next six-hour key, and an agent the guest may now write to.
        *mac.hybrid_key.write().unwrap() = Some(NodeHybridKey::issue(&mac.seed, &network, epoch, &Seed::generate()));
        let (r, _) = asked(&mac, &pod, &Req::CertsSince { mark: keys.clone().unwrap().mark });
        assert_eq!((records(&r), r.hybrid_key.is_some()), (1, true));
        let new = Seed::generate();
        mac.opts.identities.write().unwrap().push(("h.bob.tests".into(), new.clone()));
        mac.certify_identities();
        let (r, _) = asked(&mac, &pod, &Req::CertsSince { mark: r.keys_mark.unwrap() });
        assert_eq!(r.kems.iter().map(|k| k.key.clone()).collect::<Vec<_>>(), [fmt_key(&new.public())]);
        assert_eq!(records(&asked(&mac, &pod, &Req::CertsSince { mark: r.keys_mark.unwrap() }).0), 0);
    }

    /// Builds up to 0.5.2 ask `certs` and know neither the new question nor the mark.
    #[test]
    fn key_records_and_older_builds() {
        let (mac, pod, ..) = crate::node::tests::sealed_net();
        // One that asks gets every record, each time.
        let (first, _) = asked(&mac, &pod, &Req::Certs);
        let (second, _) = asked(&mac, &pod, &Req::Certs);
        assert!(records(&first) >= 2 && records(&first) == records(&second));
        assert_eq!(serde_json::to_string(&Req::Certs).unwrap(), "\"certs\"");
        // One that answers sends no mark, and is asked `certs` again.
        let network = pod.members.read().unwrap().network.clone();
        let peer = EndpointId::from_bytes(&mac.me()).unwrap();
        let older = Resp { keys_mark: None, ..second };
        let mut keys = take_keys(&pod, peer, &network, &older, currents_core::now_millis(), None);
        assert_eq!(keys, None);
        assert!(matches!(ask_trust(&pod, &mut keys).0, Req::Certs));
        // One put back to an older build cannot answer: the mark is used up, so the next sync asks `certs`.
        let mut keys = Some(Had { mark: "m".into(), unknown: None, dropped: 0 });
        assert!(matches!(ask_trust(&pod, &mut keys).0, Req::CertsSince { .. }));
        assert!(matches!(ask_trust(&pod, &mut keys).0, Req::Certs));
    }

    /// Records this node had no use for are asked for again once it knows more identities, and one that failed its
    /// check at the next sync.
    #[test]
    fn key_records_left_out_are_asked_for_again() {
        let (mac, pod, ..) = crate::node::tests::sealed_net();
        let network = pod.members.read().unwrap().network.clone();
        let peer = EndpointId::from_bytes(&mac.me()).unwrap();
        let stranger = Seed::generate();
        let r = Resp { keys_mark: Some("m".into()), kems: vec![stranger.kem_record(None)], ..Default::default() };
        let mut keys = take_keys(&pod, peer, &network, &r, currents_core::now_millis(), None);
        assert!(keys.as_ref().unwrap().unknown.is_some());
        let (ask, had) = ask_trust(&pod, &mut keys);
        assert!(matches!(ask, Req::CertsSince { .. }), "nobody new is known");
        let nothing_new = Resp { keys_mark: Some("m".into()), ..Default::default() };
        let mut keys = take_keys(&pod, peer, &network, &nothing_new, currents_core::now_millis(), had);
        pod.members.write().unwrap().members.push(currents_core::Member {
            name: "new".into(), sub: "agent:new".into(), key: fmt_key(&stranger.public()), aid: None, kel_sn: None });
        assert!(matches!(ask_trust(&pod, &mut keys).0, Req::Certs), "now it is of somebody");
        let mut forged = stranger.kem_record(None);
        forged.sig = mac.seed.kem_record(None).sig;
        let r = Resp { keys_mark: Some("m".into()), kems: vec![forged], ..Default::default() };
        assert_eq!(take_keys(&pod, peer, &network, &r, currents_core::now_millis(), None), None);
    }

    /// The key records of trusted computers and agents come first in an answer, and what is left is shared among those who
    /// vouch, however many keys one of them names. 500 newcomers fit in beside 5400 keys.
    #[test]
    fn trusted_keys_come_first_and_each_voucher_has_a_share() {
        use currents_core::current::{Event, VouchEntry};
        use currents_core::kem::IdentityKem;
        let (mac, pod, ops, bob) = crate::node::tests::sealed_net();
        let seed = pod.held().into_iter().find(|(n, _)| n == "dana").unwrap().1;
        let dana = pod.verify(&crate::node::tests::token(&seed, "dana", &pod)).unwrap();
        // Keys in the order of FIRST, the first byte: only their form is looked at.
        let keys = |first: u8, n: usize| -> Vec<String> {
            (0u32..).map(|i| { let mut k = [0; 32]; k[0] = first; k[1..5].copy_from_slice(&i.to_be_bytes()); fmt_key(&k) })
                .filter(|k| parse_key(k).is_ok()).take(n).collect()
        };
        let vouch = |at: &Node, who: &crate::node::Caller, with: &str, name: &str, keys: &[String], each: usize| {
            for (c, part) in keys.chunks(200 * each).enumerate() {
                let id = at.new_current(who, &format!("{name}{c}"), &[with.into()], "", false).unwrap().0;
                let members = part.chunks(each).enumerate().map(|(i, k)| {
                    let n = format!("{name}{c}x{i}");
                    VouchEntry { sub: format!("agent:{n}"), name: n, key: k[0].clone(), nodes: k[1..].to_vec() }
                }).collect();
                at.current_send(who, &id, serde_json::json!({ "text": "vouched" }), Some(&Event::Vouch { members })).unwrap();
            }
        };
        let (many, newcomers) = (keys(0, 5400), keys(0xf0, 1000));
        vouch(&mac, &bob, "dana", "many", &many, 9);
        vouch(&pod, &dana, "h.bob", "new", &newcomers, 2);
        let sent: Vec<String> = pod.store.read().prepare("SELECT env_id FROM messages WHERE day != 'local' AND node = ? ORDER BY id").unwrap()
            .query_map([fmt_key(&pod.me())], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
        for e in pod.store.envelopes(&sent).unwrap() { mac.ingest(serde_json::from_str(&e).unwrap()).unwrap(); }
        for key in many.iter().chain(&newcomers) {
            mac.store.put_identity_kem(&IdentityKem { key: key.clone(), mlkem: "x".into(), sig: "x".into() }, false).unwrap();
        }
        mac.store.put_identity_kem(&seed.kem_record(None), false).unwrap();
        let known = mac.known_identities();
        assert!(many.iter().chain(&newcomers).all(|k| known.contains(&parse_key(k).unwrap())), "all are known");
        let given: Vec<String> = mac.kem_records(None).into_iter().map(|r| r.key).collect();
        assert!(given.len() <= MAX_KEMS, "{}: a peer looks at no more", given.len());
        let at = |k: &String| given.iter().position(|g| g == k);
        let first = given.iter().position(|k| many.contains(k) || newcomers.contains(k)).unwrap();
        for k in [pod.me(), ops.me(), seed.public()] { assert!(at(&fmt_key(&k)).is_some_and(|i| i < first), "a trusted one: {}", at(&fmt_key(&k)).is_some()); }
        assert_eq!(newcomers.iter().filter(|k| at(k).is_some()).count(), 1000);
    }

    /// Key records of nobody known here go once they are many, and there is room for a member's. Should one of them be
    /// somebody's again, the peers are asked for all.
    #[test]
    fn key_records_of_nobody_known_make_room() {
        let (mac, pod, ops, _) = crate::node::tests::sealed_net();
        let dana = pod.held().into_iter().find(|(n, _)| n == "dana").unwrap().1;
        let fill = |from: i64, to: i64| mac.store.conn().execute("WITH RECURSIVE c(i) AS (SELECT ?1 UNION ALL SELECT i + 1 FROM c WHERE i < ?2)
            INSERT INTO identity_kems SELECT 'nobody' || i, json_object('key', 'nobody' || i, 'mlkem', 'x', 'sig', 'x') FROM c", [from, to]).unwrap();
        let strangers = || -> i64 { mac.store.conn().query_row("SELECT count(*) FROM identity_kems WHERE key LIKE 'nobody%'", [], |r| r.get(0)).unwrap() };
        let mut keys = None;
        for _ in 0..3 { trust_from(&pod, &mac, &mut keys); }
        let newcomer = |name: &str| {
            let s = Seed::generate();
            mac.members.write().unwrap().members.push(currents_core::Member {
                name: name.into(), sub: format!("agent:{name}"), key: fmt_key(&s.public()), aid: None, kel_sn: None });
            take_kems(&mac, &[s.kem_record(None)], "pod");
            let list = mac.members.read().unwrap().clone();
            mac.store.identity_kem(&s.public(), &list, None).unwrap().is_some()
        };
        fill(1, 100);
        assert!(newcomer("fern"));
        assert_eq!(strangers(), 100, "a few stay");
        keys.as_mut().unwrap().unknown = None;
        assert!(matches!(ask_trust(&mac, &mut keys.clone()).0, Req::CertsSince { .. }));
        fill(101, 100_000);
        let known: Vec<String> = mac.kem_records(None).into_iter().map(|r| r.key).collect();
        assert!([pod.me(), ops.me(), dana.public()].iter().all(|k| known.contains(&fmt_key(k))));
        assert!(newcomer("moss"), "there is room for a member's");
        assert_eq!(strangers(), 0);
        let still: Vec<String> = mac.kem_records(None).into_iter().map(|r| r.key).collect();
        assert!(known.iter().all(|k| still.contains(k)), "of whoever is known, none goes");
        assert!(matches!(ask_trust(&mac, &mut keys).0, Req::Certs));
        assert!(newcomer("fig"));
    }

    /// An identity's key record is written once, in one form, however often others of the same key come: only a bound one
    /// replaces an unbound one. A second key of one identity, or of a node in one interval, does not end the mark.
    #[test]
    fn a_key_record_is_written_once_in_one_form() {
        use currents_core::kem::IdentityKem;
        use currents_core::node_key::{NodeHybridKey, ROTATION_MS};
        let (mac, pod, ops, _) = crate::node::tests::sealed_net();
        let list = pod.members.read().unwrap().clone();
        let padded = |r: &IdentityKem| IdentityKem { sig: format!("{}==", r.sig), ..r.clone() };
        let (old, bound) = (ops.seed.kem_record(None), ops.seed.kem_record(Some(&list.network)));
        let held = || pod.store.identity_kem_records(std::slice::from_ref(&bound.key)).unwrap().remove(0);
        assert_eq!(held(), old);
        assert_eq!(take_kems(&pod, &[padded(&bound)], "mac"), (false, false));
        assert_eq!(held(), bound, "bound now, and in the one form");
        let version = pod.store.key_records_version();
        for _ in 0..3 {
            for r in [&bound, &padded(&bound), &old, &padded(&old)] { assert_eq!(take_kems(&pod, std::slice::from_ref(r), "mac"), (false, false)); }
        }
        assert_eq!((held(), pod.store.key_records_version()), (bound.clone(), version));
        // As a node before 0.5.10 may have stored it: it counts, and is written in the one form when that comes.
        pod.store.conn().execute("UPDATE identity_kems SET record = ?1 WHERE key = ?2", [&serde_json::to_string(&padded(&bound)).unwrap(), &bound.key]).unwrap();
        assert!(pod.store.identity_kem(&ops.me(), &list, None).unwrap().is_some());
        take_kems(&pod, std::slice::from_ref(&old), "mac");
        assert_eq!(held(), padded(&bound), "not by an unbound one");
        take_kems(&pod, std::slice::from_ref(&bound), "mac");
        assert_eq!(held(), bound);
        // Another ML-KEM key, signed by the same identity: the first stays, and the peer's mark counts on.
        let mut other = IdentityKem { mlkem: Seed::generate().kem_record(None).mlkem, ..bound.clone() };
        other.sig = currents_core::b64u(&ops.seed.sign(&currents_core::signed(currents_core::wire::IDENTITY_MLKEM, &list.network, &[other.key.as_bytes(), other.mlkem.as_bytes()])));
        assert!(other.verify(&list, None).is_ok());
        assert_eq!(take_kems(&pod, &[other], "mac"), (false, false));
        assert_eq!(held(), bound);
        let peer = EndpointId::from_bytes(&mac.me()).unwrap();
        let epoch = currents_core::now_millis().div_euclid(ROTATION_MS);
        for _ in 0..2 {
            let r = Resp { keys_mark: Some("m".into()), hybrid_keys: vec![NodeHybridKey::issue(&ops.seed, &list.network, epoch, &Seed::generate())], ..Default::default() };
            assert!(take_keys(&pod, peer, &list.network, &r, currents_core::now_millis(), None).is_some());
        }
        assert_eq!(pod.shut_hosts().len(), 1, "two authenticated keys via a relay still warn the writer");
    }

    /// Somebody new brings its certificate and its keys in one answer, and may be gone after it. The keys come first in it,
    /// when nobody here knows whose they are.
    #[test]
    fn keys_that_come_before_their_owner_are_taken_in_the_same_sync() {
        let (mac, pod, ..) = crate::node::tests::sealed_net();
        let peer = EndpointId::from_bytes(&mac.me()).unwrap();
        let (new, stranger) = (Seed::generate(), Seed::generate());
        let mut forged = new.kem_record(None);
        forged.sig = stranger.kem_record(None).sig;
        let mut early = of_nobody_yet(&pod, vec![new.kem_record(None), stranger.kem_record(None), mac.seed.kem_record(None)]);
        assert_eq!(early.len(), 2, "the node's own is of somebody known");
        let has = |s: &Seed| !pod.store.identity_kem_records(&[fmt_key(&s.public())]).unwrap().is_empty();
        take_early(&pod, &mut early, &peer);
        assert!(!has(&new) && early.len() == 2, "not before it is known whose it is");
        pod.members.write().unwrap().members.push(currents_core::Member {
            name: "new".into(), sub: "agent:new".into(), key: fmt_key(&new.public()), aid: None, kel_sn: None });
        take_early(&pod, &mut vec![forged], &peer);
        assert!(!has(&new), "signed by somebody else");
        take_early(&pod, &mut early, &peer);
        assert!(has(&new) && !has(&stranger));
        assert_eq!(early.iter().map(|r| r.key.clone()).collect::<Vec<_>>(), [fmt_key(&stranger.public())]);
    }

    /// A session that panics (or is stopped) leaves its peer free for the next one.
    #[tokio::test]
    async fn a_session_that_panics_does_not_keep_its_peer_busy() {
        let peer = |s: &Seed| EndpointId::from_bytes(&s.public()).unwrap();
        let (a, b) = (peer(&Seed::generate()), peer(&Seed::generate()));
        let mut sessions = Sessions::<u8>::new();
        sessions.start(a, async { panic!("made up") });
        sessions.start(b, async { 7 });
        assert!(sessions.has(a.as_bytes()) && sessions.has(b.as_bytes()));
        let mut ended = HashMap::new();
        while ended.len() < 2 {
            match sessions.ended() {
                Some((p, out)) => { ended.insert(p, out.ok()); }
                None => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
        assert_eq!((ended[&a], ended[&b]), (None, Some(7)));
        assert!(!sessions.has(a.as_bytes()) && !sessions.has(b.as_bytes()));
    }

    #[test]
    fn a_lost_peer_is_warned_of_after_a_while_and_then_seldom() {
        let start = std::time::Instant::now();
        let at = |s: u64| start + Duration::from_secs(s);
        let mut l = Lost { since: start, warned: None, told_scoped: false, dialable: true };
        assert_eq!(l.warn(at(599)), None, "a short gap is not worth a warning");
        assert_eq!(l.warn(at(600)), Some(Duration::from_secs(600)));
        assert_eq!(l.warn(at(630)), None, "not at every sync");
        assert_eq!(l.long(at(630)), Some(Duration::from_secs(630)), "but whoami goes on saying it");
        assert_eq!(l.warn(at(600 + 6 * 3600)), Some(Duration::from_secs(600 + 6 * 3600)), "again hours later");
        l.dialable = false;
        assert_eq!((l.long(at(90_000)), l.warn(at(90_000))), (None, None), "a peer that can only dial us");
    }

    /// Two computers without an address of each other and with no relay in common can't meet, however long a letter waits.
    #[test]
    fn a_letter_without_a_way_says_why() {
        let (mac, pod, _ops, bob) = crate::node::tests::sealed_net();
        let (key, now) = (pod.seed.public(), std::time::Instant::now());
        for n in [&mac, &pod] { for e in &mut n.members.write().unwrap().nodes { e.addrs.clear(); } }
        let relays = |r: &[&str]| mac.members.write().unwrap().relays = r.iter().map(|r| r.to_string()).collect();
        let theirs = |r: &[&str]| note_relays(&mac, &fmt_key(&key), &r.iter().map(|r| r.to_string()).collect::<Vec<_>>()).unwrap();
        let mut n = 0;
        let mut send = || { n += 1; mac.post(&bob, &serde_json::json!({ "to": "dana", "mode": "private", "text": format!("letter {n}") })).unwrap() };
        relays(&["https://one.example"]);
        theirs(&["https://two.example"]);
        assert!(send().no_way.is_empty(), "no sync has failed yet");
        mac.lost.lock().unwrap().insert(key, Lost { since: now, warned: None, told_scoped: false, dialable: true });
        let p = send();
        assert!(p.no_way.len() == 1 && p.no_way[0].0 == "dana", "{:?}", p.no_way);
        let why = &p.no_way[0].1;
        let again = mac.post(&bob, &serde_json::json!({ "to": "dana", "mode": "private", "text": p.row.text })).unwrap();
        assert!(again.repeated && again.no_way == p.no_way, "and when the same is sent again");
        assert!(why.contains("this one uses https://one.example, theirs https://two.example, and neither has an address") && why.contains("add \"https://two.example\""), "{why}");
        assert_eq!(mac.receipts_json(&p.row)[0]["no_way"], serde_json::json!(why), "sent says it, too");
        let coming = || crate::node::ApiError::new(409, format!("dana{}", crate::node::KEY_COMING));
        assert_eq!(mac.or_no_way(coming()).message, format!("nothing was sent, as dana's key can't reach this computer: {why}"));
        assert_eq!(pod.or_no_way(coming()).message, coming().message);

        theirs(&["https://two.example", "https://one.example/"]);
        assert!(send().no_way.is_empty() && mac.receipts_json(&p.row)[0].get("no_way").is_none(), "one in common: they may be off");
        theirs(&["n0", "not a relay", "https://evil.example/x y"]);
        assert!(send().no_way[0].1.contains("theirs iroh's public relays, and") && send().no_way[0].1.contains("add \"n0\""));
        theirs(&[]);
        assert!(send().no_way[0].1.contains("theirs no relay, and") && send().no_way[0].1.contains("their computer uses a relay of this one"));
        mac.members.write().unwrap().nodes.iter_mut().find(|n| n.key == fmt_key(&key)).unwrap().addrs = vec!["192.0.2.1:7".into()];
        assert!(send().no_way.is_empty(), "there is an address to try");
    }

    /// The real sync loop: a peer that is off is kept as lost since its first failed sync, and told of after
    /// LOST_AFTER; once it is up, a sync works and it is lost no more.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_peer_that_is_off_is_lost_until_it_is_back() -> Result<()> {
        let seeds = [Seed::generate(), Seed::generate()];
        let list = on_loopback(&[&seeds[0], &seeds[1]], "dana");
        let mut nodes = stopped(&[list.clone(), list], &seeds, &[])?;
        let off = nodes.pop().unwrap();
        let mut up = running(nodes).await?;
        let (node, peer) = (up[0].0.clone(), seeds[1].public());
        until("the failed sync is noted", || node.lost.lock().unwrap().contains_key(&peer)).await;
        let now = std::time::Instant::now();
        assert!(node.lost_peers(now).is_empty(), "too soon to tell");
        let told = node.lost_peers(now + LOST_AFTER);
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(told[0]["node"], node.host_name(&fmt_key(&peer)));
        assert!(told[0]["minutes"].as_u64().unwrap() >= 10, "{told:?}");
        up.extend(running(vec![off]).await?);
        until("the peer is back", || node.lost.lock().unwrap().is_empty()).await;
        assert!(node.lost_peers(std::time::Instant::now() + LOST_AFTER).is_empty());
        for (_, net) in up { net.shutdown().await?; }
        Ok(())
    }

    /// Nodes of moss (n0), of `at_1` and of `at_2`, not started yet, which know each other's agents, and moss's key.
    fn moss_and_others(at_1: &[&str], at_2: &[&str]) -> Result<(Seed, Vec<Seed>, Vec<Stopped>)> {
        let seeds = vec![Seed::generate(), Seed::generate(), Seed::generate()];
        let mut list = on_loopback(&[&seeds[0], &seeds[1], &seeds[2]], "");
        for (entry, names) in list.nodes.iter_mut().zip([&["moss"][..], at_1, at_2]) { entry.names = names.iter().map(|n| n.to_string()).collect(); }
        let nodes = stopped(&[list.clone(), list.clone(), list], &seeds, &[])?;
        let moss = Seed::generate();
        for ((node, ..), names) in nodes.iter().zip([&["moss"][..], at_1, at_2]) {
            for n in names { crate::node::tests::hold(node, n, if *n == "moss" { &moss } else { Box::leak(Box::new(Seed::generate())) }); }
            node.certify_identities();
        }
        for (from, ..) in &nodes {
            for (to, ..) in nodes.iter().filter(|(to, ..)| to.me() != from.me()) {
                for c in from.store.certs_at(None, i64::MAX)? { to.take_cert(&c)?; }
                for r in from.kem_records(None) { to.store.put_identity_kem(&r, false)?; }
                to.receipt_node(&fmt_key(&from.me()));
            }
        }
        Ok((moss, seeds, nodes))
    }

    /// What the mailbox has said of letters that did not arrive, once the time for it has come for all.
    fn told_undelivered(node: &Node) -> Vec<String> {
        node.store.conn().execute("UPDATE alarms SET due = 0", []).unwrap();
        node.check_alarms();
        let db = node.store.conn();
        let mut st = db.prepare("SELECT text FROM messages WHERE thread = 'undelivered' ORDER BY id").unwrap();
        let all = st.query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
        all
    }

    /// moss got a new key while its letter waited: dana's node was reached and refuses it. The notice says so, and what to do.
    #[tokio::test(flavor = "multi_thread")]
    async fn who_wrote_a_refused_letter_reads_that_it_was_refused() -> Result<()> {
        let (moss, seeds, mut nodes) = moss_and_others(&["dana"], &["eve"])?;
        nodes.pop();
        let node = nodes[0].0.clone();
        let who = node.verify(&crate::node::tests::token(&moss, "moss", &node)).unwrap();
        let p = node.post(&who, &serde_json::json!({ "to": "dana", "mode": "private", "text": "hello" })).unwrap();
        let network = node.bound_network(&node.members.read().unwrap());
        let gone = currents_core::Revocation::sign(&seeds[0], network.as_deref(), "moss", &moss.public(), &currents_core::now_ts());
        node.take_revocation(&gone)?;
        node.opts.identities.write().unwrap().clear();
        crate::node::tests::hold(&node, "moss", &Seed::generate());
        node.certify_identities();
        let up = running(nodes).await?;
        let peer = seeds[1].public();
        // The answer comes before the exchange has ended, and only one that has ended counts as reached below.
        until("dana's node has said it", || node.refused_by(&peer, &p.row.env_id).is_some() && node.synced.lock().unwrap().contains_key(&peer)).await;
        assert!(!up[1].0.store.has(&p.row.env_id)?);
        for (_, net) in up { net.shutdown().await?; }
        node.lost.lock().unwrap().clear();
        let again = |n: &Node| n.store.conn().execute("INSERT INTO alarms (env_id, due) VALUES (?, 0)", [&p.row.env_id]).unwrap();
        let told = told_undelivered(&node);
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].contains("The computer n1 was reached and refused the message: it is signed with the key moss had before") && told[0].contains("Send it again"), "{told:?}");
        for wrong in ["may be down", "stays queued", "goes out"] { assert!(!told[0].contains(wrong), "{wrong}: {told:?}"); }

        // A node of an older release says nothing of it.
        node.hear_refusals(&peer, Default::default());
        again(&node);
        let told = told_undelivered(&node);
        assert!(told[1].contains("n1 can be reached but has not confirmed the message") && !told[1].contains("may be down"), "{told:?}");
        // Nobody has reached it since.
        node.synced.lock().unwrap().clear();
        again(&node);
        let told = told_undelivered(&node);
        assert!(told[2].contains("it may be down or unreachable. The message stays queued"), "{told:?}");
        Ok(())
    }

    /// dana's computer has no room for moss's letter: moss reads it beside the letter and in the notice. Once there is room, the letter
    /// comes there without being sent again.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_letter_waits_for_room_and_its_writer_reads_why() -> Result<()> {
        let (moss, seeds, mut nodes) = moss_and_others(&["dana"], &["eve"])?;
        nodes.pop();
        let (node, there) = (nodes[0].0.clone(), nodes[1].0.clone());
        let most = |bytes: i64| there.store.conn().execute("INSERT INTO guard_room (node, most) VALUES (?1, ?2) ON CONFLICT DO UPDATE SET most = ?2",
            rusqlite::params![fmt_key(&seeds[0].public()), bytes]).unwrap();
        most(10);
        let who = node.verify(&crate::node::tests::token(&moss, "moss", &node)).unwrap();
        let p = node.post(&who, &serde_json::json!({ "to": "dana", "mode": "private", "text": "hello" })).unwrap();
        assert!(node.receipts_json(&p.row)[0].get("no_room").is_none());
        let up = running(nodes).await?;
        let peer = seeds[1].public();
        until("dana's node has said it", || node.refused_by(&peer, &p.row.env_id).is_some() && node.synced.lock().unwrap().contains_key(&peer)).await;
        assert_eq!(node.receipts_json(&p.row)[0]["no_room"], true);
        node.lost.lock().unwrap().clear();
        let told = told_undelivered(&node);
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].contains("The computer n1 has no room for the message now") && told[0].contains("gets there by itself once there is room"), "{told:?}");
        for wrong in ["refused", "may be down", "its log says"] { assert!(!told[0].contains(wrong), "{wrong}: {told:?}"); }
        most(1 << 30);
        there.ask_for_what_fits();
        until("the letter is there", || there.store.has(&p.row.env_id).unwrap()).await;
        until("and nothing is said of it any more", || node.receipts_json(&p.row)[0].get("no_room").is_none()).await;
        for (_, net) in up { net.shutdown().await?; }
        Ok(())
    }

    /// The letter came to dana's computer by way of a third one, and no receipt is back: the notice doesn't say that it isn't there.
    #[test]
    fn a_letter_that_came_by_a_third_computer_is_not_said_to_be_missing_there() {
        let (moss, seeds, nodes) = moss_and_others(&["dana"], &["eve"]).unwrap();
        let (mine, danas) = (nodes[0].0.clone(), nodes[1].0.clone());
        let who = mine.verify(&crate::node::tests::token(&moss, "moss", &mine)).unwrap();
        let p = mine.post(&who, &serde_json::json!({ "to": "dana", "mode": "private", "text": "hello" })).unwrap();
        let e: Envelope = serde_json::from_str(&mine.store.envelopes(std::slice::from_ref(&p.row.env_id)).unwrap()[0]).unwrap();
        assert!(take(&danas, e, "a third computer").is_some() && danas.store.has(&p.row.env_id).unwrap());
        assert!(!mine.synced.lock().unwrap().contains_key(&seeds[1].public()));
        let told = told_undelivered(&mine);
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].contains("can't be reached directly from here right now, so it is not known whether it has the message"), "{told:?}");
        assert!(!told[0].contains("has not taken") && !told[0].contains("goes out"), "{told:?}");
    }

    /// A guest hears why a letter was refused only under its own names, by what it is when it asks, and nobody hears of a letter
    /// that another node wrote. Its writers read the same of a name that is here and of one that is not.
    #[test]
    fn a_refusal_tells_a_guest_nothing_of_other_names() {
        use crate::node::tests::{hold, token};
        // The host lets node 0 in for the exact name moss. fern and moss.tests are here, nobody and moss.lamps nowhere.
        const OTHERS: [&str; 4] = ["fern", "nobody", "moss.tests", "moss.lamps"];
        let (moss, seeds, nodes) = moss_and_others(&["dana", "fern", "moss.tests"], &["eve"]).unwrap();
        let (guest, host) = (nodes[0].0.clone(), nodes[1].0.clone());
        let me = seeds[0].public();
        let as_guest = |yes: bool| host.members.write().unwrap().scoped =
            if yes { vec![currents_core::ScopedNode { key: fmt_key(&me), share: vec!["dana".into()] }] } else { vec![] };
        as_guest(true);
        // At home the guest calls its agents what it likes, and knows nothing of the host's.
        guest.members.write().unwrap().nodes[0].names.extend(OTHERS.map(String::from));
        guest.store.conn().execute("DELETE FROM certs WHERE lname IN ('fern', 'moss.tests')", []).unwrap();
        guest.refresh();
        let letter = |name: &str, seed: &Seed| {
            let who = guest.verify(&token(seed, name, &guest)).unwrap();
            let p = guest.post(&who, &serde_json::json!({ "to": "dana", "mode": "private", "text": format!("from {name}") })).unwrap();
            serde_json::from_str::<Envelope>(&guest.store.envelopes(std::slice::from_ref(&p.row.env_id)).unwrap()[0]).unwrap()
        };
        let others = OTHERS.map(|n| {
            let seed = Seed::generate();
            hold(&guest, n, &seed);
            guest.certify_identities();
            letter(n, &seed)
        });
        for e in &others {
            assert!(take(&host, e.clone(), "test").is_none() && host.refused_now(&e.id), "refused");
            assert!(host.refusals_for(&me).is_empty(), "and not a word of it");
        }
        // moss is its own name: its key was taken back, and only the host has heard of that.
        let own = letter("moss", &moss);
        let network = host.bound_network(&host.members.read().unwrap());
        host.take_revocation(&currents_core::Revocation::sign(&seeds[0], network.as_deref(), "moss", &moss.public(), &currents_core::now_ts())).unwrap();
        assert!(take(&host, own.clone(), "test").is_none());
        let only_own = BTreeMap::from([(own.id.clone(), "unknown".to_string())]);
        assert_eq!(host.refusals_for(&me), only_own);

        // What the guest's agents read: of all four other names the same.
        guest.hear_refusals(&seeds[1].public(), host.refusals_for(&me));
        guest.synced.lock().unwrap().insert(seeds[1].public(), i64::MAX);
        let told = told_undelivered(&guest);
        let of = |id: &str| told.iter().find(|t| t.contains(&currents_core::short_id(id))).unwrap().split_once(" has no ").unwrap().1.to_string();
        assert!(of(&own.id).contains("was reached and refused the message"), "{told:?}");
        let texts: std::collections::HashSet<String> = others.iter().map(|e| of(&e.id)).collect();
        assert!(texts.len() == 1 && texts.iter().all(|t| t.contains("has not confirmed the message")), "{told:?}");

        // Trusted in full it knows all names anyway. A guest again, or off the trust file, it hears no more than such a one.
        as_guest(false);
        let all = host.refusals_for(&me);
        assert_eq!(others.each_ref().map(|e| all[&e.id].as_str()), ["key", "unknown", "key", "unknown"]);
        as_guest(true);
        assert_eq!(host.refusals_for(&me), only_own);
        as_guest(false);
        host.members.write().unwrap().nodes.retain(|n| n.key != fmt_key(&me));
        assert!(host.refusals_for(&me).is_empty());

        // A letter that names another node as its writer, without that node's signature.
        let mut made_up = others[0].clone();
        made_up.node = fmt_key(&seeds[2].public());
        assert!(host.ingest(made_up.clone()).is_err_and(|e| { host.keep_refusal(&made_up.node, &made_up.id, &e); true }));
        assert!(host.refusals_for(&seeds[2].public()).is_empty());
    }

    /// Refused while its node was trusted in full, asked for as a guest and off the trust file.
    #[test]
    fn a_refusal_filed_in_full_trust_is_not_told_to_a_guest() {
        use currents_core::envelope::NotASender;
        for off in [false, true] {
            let (_, seeds, nodes) = moss_and_others(&["dana", "fern"], &["eve"]).unwrap();
            let (host, me, id) = (nodes[1].0.clone(), seeds[0].public(), "a".repeat(64));
            host.keep_refusal(&fmt_key(&me), &id, &NotASender::OtherKey("fern".into()).into());
            assert_eq!(host.refusals_for(&me).len(), 1, "trusted in full");
            {
                let mut m = host.members.write().unwrap();
                if off { m.nodes.retain(|n| n.key != fmt_key(&me)); }
                else { m.scoped = vec![currents_core::ScopedNode { key: fmt_key(&me), share: vec!["dana".into()] }]; }
            }
            assert!(host.refusals_for(&me).is_empty(), "off the trust file: {off}");
        }
    }

    /// More readers than get receipts: one notice, with a number and a few names, for those whose computer is off. None for a
    /// second post that only they are missing, and none for somebody added after the post.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_post_to_many_says_how_many_have_not_got_it() -> Result<()> {
        use currents_core::current::{Event, History};
        let there: Vec<String> = (1..=9).map(|i| format!("d{i}")).collect();
        let there: Vec<&str> = there.iter().map(String::as_str).collect();
        let (moss, seeds, mut nodes) = moss_and_others(&there, &["e1", "e2", "e3", "e4", "e5"])?;
        nodes.pop();
        let node = nodes[0].0.clone();
        let who = node.verify(&crate::node::tests::token(&moss, "moss", &node)).unwrap();
        let up = running(nodes).await?;
        let arrives = |id: String| { let (node, home) = (node.clone(), vec![fmt_key(&seeds[1].public())]);
                                     async move { until("n1 lists it", || node.has_listed(&id, &home)).await } };
        let post = |to: &str, text: &str| node.post(&who, &serde_json::json!({ "to": to, "mode": "private", "text": text })).unwrap().row.env_id.clone();
        let all = format!("{},e1,e2,e3,e4,e5", there.join(","));
        arrives(post(&all, "one")).await;
        let told = told_undelivered(&node);
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].contains("is not known to have arrived for 5 of 14: e1, e2, e3 and 2 more. ") && !told[0].contains("d1 "), "{told:?}");
        arrives(post(&all, "two")).await;
        assert_eq!(told_undelivered(&node).len(), 1, "the same are missing");
        arrives(post(&there.join(","), "three")).await;
        assert_eq!(told_undelivered(&node).len(), 1, "all have it");

        let event = Event::Create { private: true, history: History::Full, topic: String::new(), members: there.iter().map(|n| n.to_string()).collect() };
        node.current_send(&who, "moss/plan", serde_json::json!({ "text": "a current" }), Some(&event)).unwrap();
        let id = node.current_send(&who, "moss/plan", serde_json::json!({ "text": "hello" }), None).unwrap().row.env_id.clone();
        node.current_op(&who, &serde_json::json!({ "op": "add", "current": "moss/plan", "members": ["e1"] })).unwrap();
        arrives(id.clone()).await;
        assert!(node.store.row_of(&id)?.unwrap().readers.unwrap().contains(",e1,"), "e1 can read it");
        node.store.conn().execute("DELETE FROM alarms WHERE env_id != ?", [&id])?;
        assert_eq!(told_undelivered(&node).len(), 1, "e1 came after it");
        for (_, net) in up { net.shutdown().await?; }
        Ok(())
    }

    /// What a sync pays for the posts to many that wait for their notice doesn't grow with how many read each: neither when the
    /// peer is known to have them nor when nobody at home there reads them. Small letters cost no more.
    #[test]
    fn a_sync_looks_at_a_post_to_many_without_its_readers() -> Result<()> {
        const POSTS: u64 = 20;
        let work = |readers: usize| -> Result<[u64; 3]> {
            let there: Vec<String> = (0..readers).map(|i| format!("d{i}")).collect();
            let there: Vec<&str> = there.iter().map(String::as_str).collect();
            let (moss, seeds, nodes) = moss_and_others(&there, &["eve"])?;
            let node = &nodes[0].0;
            let who = node.verify(&crate::node::tests::token(&moss, "moss", node)).unwrap();
            let (home, other) = (seeds[1].public(), seeds[2].public());
            let steps = |peer| -> Result<u64> {
                let (work, found) = node.store.counts.of(|| node.unlisted(peer));
                assert_eq!(found?, vec![]);
                Ok(work.steps)
            };
            // Each with a text of its own: the same one again within ten minutes is no new post.
            let post = |to: &str, i: u64| node.post(&who, &serde_json::json!({ "to": to, "mode": "private", "text": format!("hello {i}") })).map(|_| ()).unwrap();
            for i in 0..POSTS { post("eve", i); }
            let small = steps(&other)?;
            node.store.conn().execute("DELETE FROM alarms", [])?;
            for i in 0..POSTS { post(&there.join(","), i); }
            let nobody = steps(&other)?;
            let waiting = node.unlisted(&home)?;
            assert_eq!(waiting.len() as u64, POSTS);
            for (_, id) in &waiting { node.note_listed(&home, id)?; }
            Ok([small, nobody, steps(&home)?])
        };
        let (few, many) = (work(9)?, work(32)?); // as many as one `to` takes, which has 120 characters at most
        for (a, b) in few.iter().zip(&many) { assert!(*a > 0 && *b <= a + 5 * POSTS && *b <= 150 * POSTS, "steps with 9 readers {few:?}, with 32 {many:?}"); }
        Ok(())
    }

    /// That a peer lists a post is written down without waiting for the disk, and what was worked out from the letters stays.
    #[test]
    fn that_a_post_is_listed_is_a_note() -> Result<()> {
        let (moss, seeds, nodes) = moss_and_others(&["dana"], &["eve"])?;
        let node = &nodes[0].0;
        let who = node.verify(&crate::node::tests::token(&moss, "moss", node)).unwrap();
        let id = node.post(&who, &serde_json::json!({ "to": "dana", "mode": "private", "text": "hello" })).unwrap().row.env_id.clone();
        let (peer, home) = (seeds[1].public(), [fmt_key(&seeds[1].public())]);
        let before = node.store.now();
        for _ in 0..2 {
            let (work, done) = node.store.counts.of(|| node.note_listed(&peer, &id));
            done?;
            assert_eq!((work.flushes, node.store.now()), (0, before));
            assert!(node.has_listed(&id, &home));
        }
        node.forget_listed(&id)?;
        assert!(!node.has_listed(&id, &home));
        Ok(())
    }

    /// A lost mark leads to one more question, and the answer writes it again. Without an answer that lists the post it doesn't count
    /// as listed: not at a computer that is off, and not at one that was reached and refused it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_lost_mark_is_asked_for_again_and_no_other_post_counts_as_listed() -> Result<()> {
        let there: Vec<String> = (1..=9).map(|i| format!("d{i}")).collect();
        let there: Vec<&str> = there.iter().map(String::as_str).collect();
        for refused in [false, true] {
            let (moss, seeds, mut nodes) = moss_and_others(&there, &["eve"])?;
            nodes.pop();
            let node = nodes[0].0.clone();
            let who = node.verify(&crate::node::tests::token(&moss, "moss", &node)).unwrap();
            let post = |text: &str| node.post(&who, &serde_json::json!({ "to": format!("{},eve", there.join(",")), "mode": "private", "text": text })).unwrap().row.env_id.clone();
            let (peer, off) = (seeds[1].public(), seeds[2].public());
            let listed = |id: &str, at: &[u8; 32]| node.has_listed(id, &[fmt_key(at)]);
            let asked = |id: &str, at: &[u8; 32]| node.unlisted(at).unwrap().iter().any(|(_, i)| i == id);
            let id = post("one");
            assert!(!listed(&id, &peer) && asked(&id, &peer));
            if refused {
                // moss got a new key while its letter waited.
                let network = node.bound_network(&node.members.read().unwrap());
                node.take_revocation(&currents_core::Revocation::sign(&seeds[0], network.as_deref(), "moss", &moss.public(), &currents_core::now_ts()))?;
                node.opts.identities.write().unwrap().clear();
                crate::node::tests::hold(&node, "moss", &Seed::generate());
                node.certify_identities();
            }
            let up = running(nodes).await?;
            if refused {
                until("n1 was reached and has refused it", || node.refused_by(&peer, &id).is_some() && node.synced.lock().unwrap().contains_key(&peer)).await;
                assert!(!up[1].0.store.has(&id)?);
                assert!(!listed(&id, &peer) && asked(&id, &peer), "refused, so not listed");
            } else {
                until("n1 lists it", || listed(&id, &peer)).await;
                assert!(up[1].0.store.has(&id)? && !asked(&id, &peer));
                node.store.conn().execute("DELETE FROM receipts_sent WHERE of = ? AND kind = 'listed'", [&id])?;
                assert!(!listed(&id, &peer) && asked(&id, &peer), "the mark is lost");
                let next = post("two");
                until("n1 is asked for both", || listed(&id, &peer) && listed(&next, &peer)).await;
                assert!(!asked(&id, &peer) && !asked(&next, &peer));
            }
            assert!(!listed(&id, &off) && asked(&id, &off), "eve's computer is off");
            for (_, net) in up { net.shutdown().await?; }
        }
        Ok(())
    }

    /// The posts a peer is asked for are the ones that a look at each letter by itself finds, in the same order.
    #[test]
    fn the_posts_a_peer_is_asked_for_are_those_of_a_look_at_each() -> Result<()> {
        use currents_core::addr::norm;
        use currents_core::current::{Event, History};
        let there: Vec<String> = (1..=9).map(|i| format!("d{i}")).collect();
        let there: Vec<&str> = there.iter().map(String::as_str).collect();
        let (moss, seeds, nodes) = moss_and_others(&there, &["e1", "e2"])?;
        let node = &nodes[0].0;
        let who = node.verify(&crate::node::tests::token(&moss, "moss", node)).unwrap();
        let each = |peer: &[u8; 32]| -> Result<Vec<(String, String)>> {
            let (now, agents) = (currents_core::now_ts(), node.agents());
            let at_home: Vec<String> = agents.iter().filter(|a| a.homes.contains(peer)).map(|a| norm(&a.name)).collect();
            let mut out = Vec::new();
            for id in node.store.due_alarms(i64::MAX)? {
                let Some(row) = node.store.row_of(&id)?.filter(|r| r.ts <= now && r.ts.len() > 10) else { continue };
                let readers = node.named_readers(&row);
                if readers.len() > 8 && readers.iter().any(|n| at_home.contains(n)) && !node.store.receipt_sent(&id, &fmt_key(peer), "listed")? { out.push((row.ts[..10].to_string(), id)); }
            }
            out.truncate(32);
            Ok(out)
        };
        // How many each peer is asked for; the third is a stranger.
        let same = |what: &str| -> Result<Vec<usize>> {
            [seeds[1].public(), seeds[2].public(), Seed::generate().public()].iter().map(|peer| {
                let found = node.unlisted(peer)?;
                assert_eq!(found, each(peer)?, "{what}");
                Ok(found.len())
            }).collect()
        };
        // Each with a text of its own: the same one again within ten minutes is no new post.
        let n = std::cell::Cell::new(0);
        let text = || { n.set(n.get() + 1); format!("hello {}", n.get()) };
        let post = |to: &str| node.post(&who, &serde_json::json!({ "to": to, "mode": "private", "text": text() })).unwrap().row.env_id.clone();
        let set = |id: &str, what: &str| node.store.conn().execute(&format!("UPDATE messages SET {what} WHERE env_id = ?"), [id]).unwrap();
        assert_eq!(same("nothing waits")?, [0, 0, 0]);
        let d = there.join(",");
        let ids: Vec<String> = ["d1", &there[..8].join(","), &d, &format!("{},e1", there[..8].join(",")), &format!("{d},e1,e2"), "e1,e2"].iter().map(|to| post(to)).collect();
        assert_eq!(same("letters")?, [3, 2, 0]);
        node.post(&who, &serde_json::json!({ "to": "all", "mode": "members", "text": "to all" })).unwrap();
        assert_eq!(same("to everybody")?, [3, 2, 0]);

        // A current: its posts, and those who are let in later by a grant.
        let event = Event::Create { private: true, history: History::Full, topic: String::new(), members: there[..8].iter().map(|n| n.to_string()).collect() };
        node.current_send(&who, "moss/plan", serde_json::json!({ "text": "a current" }), Some(&event)).unwrap();
        for _ in 0..3 { node.current_send(&who, "moss/plan", serde_json::json!({ "text": text() }), None).unwrap(); }
        assert_eq!(same("eight in a current")?, [3, 2, 0]);
        node.current_op(&who, &serde_json::json!({ "op": "add", "current": "moss/plan", "members": ["e1"] })).unwrap();
        assert_eq!(same("the ninth by a grant")?, [6, 5, 0]);

        // Readers known by their keys alone, by their names alone, and in a letter that another node wrote.
        set(&ids[2], "readers = ''");
        assert_eq!(same("by key")?, [6, 5, 0]);
        set(&ids[4], "audience = '[]'");
        assert_eq!(same("by name")?, [6, 5, 0]);
        set(&ids[2], "node = 'ed25519:x'");
        assert_eq!(same("of another node, by key")?, [5, 5, 0]);
        set(&ids[4], "node = 'ed25519:x'");
        assert_eq!(same("of another node, by name")?, [5, 5, 0]);
        // One that waits for its time.
        set(&ids[3], "ts = '2999-01-01T00:00:00.000Z'");
        assert_eq!(same("ahead")?, [4, 4, 0]);
        let first = node.unlisted(&seeds[2].public())?[0].1.clone();
        node.note_listed(&seeds[2].public(), &first)?;
        assert_eq!(same("one is listed")?, [4, 3, 0]);
        node.forget_listed(&first)?;
        // More than one sync asks for.
        for i in 0..40 {
            let id = post(&format!("{d},e1"));
            if i % 3 == 0 { node.note_listed(&seeds[1].public(), &id)?; }
        }
        assert_eq!(same("many")?, [30, 32, 0]);
        Ok(())
    }

    const CLOSELY: Watch = Watch { look: Duration::from_millis(100), still: Duration::from_secs(600), frozen: Duration::from_secs(600), alone: Duration::from_secs(600), longest: Duration::from_secs(600) };

    /// `stopped` nodes under a `Keeper` each, as the program runs them.
    async fn kept(nodes: Vec<Stopped>, watch: Watch) -> Result<Vec<(Arc<Node>, Keeper)>> {
        let mut out = Vec::new();
        for (node, addr, mut cfg, rx) in nodes {
            (cfg.iroh_ip, cfg.iroh_port) = (Some(*addr.ip()), addr.port());
            let restart: Restart = Arc::new(|why| panic!("no reason to start the program anew: {why}"));
            out.push((node.clone(), Keeper::watching(&cfg, node, rx, watch, restart).await?));
        }
        Ok(out)
    }

    /// Answered by every node in tests, by a handler that panics.
    pub(super) const PANICS_ALPN: &[u8] = b"test/panics";

    #[derive(Debug, Clone)]
    pub(super) struct Panics;

    impl ProtocolHandler for Panics {
        async fn accept(&self, _: Connection) -> Result<(), AcceptError> { panic!("made up") }
    }

    /// The networks (trust file "network") whose endpoints never answer a change of relays.
    static RELAYS_HANG: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

    pub(super) fn relays_hang(node: &Node) -> bool {
        RELAYS_HANG.lock().unwrap().contains(&node.members.read().unwrap().network)
    }

    /// Not to be kept: iroh frees the port once the last copy of an endpoint is gone, and the next network needs it.
    fn endpoint_of(node: &Node) -> Option<Endpoint> {
        node.dialer.lock().unwrap().as_ref().map(|d| d.endpoint.clone())
    }

    /// iroh closes the endpoint for good when its socket fails or a handler panics. The node opens a new one on the
    /// same port and syncs again, in both directions.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_endpoint_that_closed_is_opened_anew() -> Result<()> {
        let seeds = [Seed::generate(), Seed::generate()];
        let list = on_loopback(&[&seeds[0], &seeds[1]], "dana");
        let up = kept(stopped(&[list.clone(), list], &seeds, &[])?, CLOSELY).await?;
        let synced = |of: usize, with: usize| up[of].0.synced.lock().unwrap().contains_key(&seeds[with].public());
        until("both have synced", || synced(0, 1) && synced(1, 0)).await;
        endpoint_of(&up[0].0).unwrap().close().await;
        until("a new endpoint", || endpoint_of(&up[0].0).is_some_and(|e| !e.is_closed())).await;
        for (node, _) in &up { node.synced.lock().unwrap().clear(); }
        until("both have synced again", || synced(0, 1) && synced(1, 0)).await;
        for (_, keeper) in up { keeper.shutdown().await; }
        Ok(())
    }

    /// A letter to a node whose key for the interval of `at` is this one, by a.alice at `writer`, dated `at`.
    fn sealed_to(key: &Seed, writer: &Seed, list: &currents_core::MemberList, alice: &Seed, text: &str, at: i64) -> Envelope {
        let ts = currents_core::ts_from_millis(at);
        let e = crate::node::tests::envelope_at(writer, list, alice, text, ts.clone(), "");
        let o = e.open_by(&[currents_core::crypto::OpeningKey::identity(alice)]).unwrap().unwrap();
        Envelope::seal_hybrid(Draft { thread: "t", parents: vec![], ts, from: "a.alice", to: "all", mode: Mode::Members, body: &o.body, blobs: vec![],
            attest: o.header.attest.clone(), recipients: &list.all_keys() }, writer, &[currents_core::crypto::OpeningKey::epoch(key).target()]).unwrap()
    }

    /// `peer` has finished a sync that began at `began`, and its key for the interval of `epoch_at` came with it.
    fn in_touch_with(node: &Node, peer: &Seed, network: &str, began: i64, epoch_at: i64) {
        let epoch = epoch_at.div_euclid(currents_core::node_key::ROTATION_MS);
        node.store.remember_hybrid_key(&currents_core::node_key::NodeHybridKey::issue(peer, network, epoch, &Seed::from_bytes([7; 32]))).unwrap();
        node.synced.lock().unwrap().insert(peer.public(), began);
    }

    /// A computer that was off for weeks opens what waited for it, and then deletes the keys.
    #[test]
    fn letters_that_waited_for_weeks_open_and_then_the_keys_go() {
        for days in [15, 60] {
            let (node, alice, other, list, _rx) = crate::node::tests::setup();
            let dir = std::env::temp_dir().join(format!("currents-days-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
            let keys = crate::encryption_keys::EncryptionKeys::new(&dir).unwrap();
            let (now, hour) = (currents_core::now_millis(), 3_600_000);
            let off = now - days * 24 * hour;
            rotate(&node, &keys, &list.network, off).unwrap();
            let key = node.epoch_keys.read().unwrap()[0].1.clone();
            let letter = |text: &str, at: i64| sealed_to(&key, &other, &list, &alice, text, at);
            let (first, second) = (letter("just after", off), letter("hours later", off + 6 * hour));

            // It is on again. What was sealed to its last key comes while it is in touch, and from another node a bit later.
            rotate(&node, &keys, &list.network, now).unwrap();
            let (mut retiring, start) = (Retiring::default(), std::time::Instant::now());
            retiring.look(&node, &keys, now, start + 2 * RETIRE_WAIT).unwrap();
            in_touch_with(&node, &other, &list.network, off, now);
            retiring.look(&node, &keys, now, start + 4 * RETIRE_WAIT).unwrap();
            assert_eq!(node.ingest(first.clone()).unwrap().unwrap().text.as_deref(), Some("just after"), "{days} days");
            in_touch_with(&node, &other, &list.network, now, now);
            let start = start + 5 * RETIRE_WAIT;
            retiring.look(&node, &keys, now, start).unwrap();
            retiring.look(&node, &keys, now, start + RETIRE_WAIT - Duration::from_secs(1)).unwrap();
            assert_eq!(node.ingest(second.clone()).unwrap().unwrap().text.as_deref(), Some("hours later"), "{days} days");

            retiring.look(&node, &keys, now, start + RETIRE_WAIT).unwrap();
            assert_eq!(keys.retained().unwrap().len(), 1, "only today's is left");
            for e in [&first, &second] {
                assert!(e.open_by(&node.opening_keys(e.ts_ms())).unwrap().is_none());
                assert!(node.store.content_key(&e.id).unwrap().is_some(), "still read here");
            }
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    /// A clock that is weeks ahead for a moment, or for hours, costs no key: the other nodes go by another time.
    #[test]
    fn a_clock_weeks_ahead_costs_no_key_in_use() {
        let (node, alice, other, list, _rx) = crate::node::tests::setup();
        let dir = std::env::temp_dir().join(format!("currents-days-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
        let keys = crate::encryption_keys::EncryptionKeys::new(&dir).unwrap();
        let (now, day) = (currents_core::now_millis(), 86_400_000);
        rotate(&node, &keys, &list.network, now).unwrap();
        let key = node.epoch_keys.read().unwrap()[0].1.clone();
        for ahead in [15 * day, 400 * day] {
            // It syncs meanwhile, and the other node's key is one of today.
            in_touch_with(&node, &other, &list.network, now + ahead, now);
            rotate(&node, &keys, &list.network, now + ahead).unwrap();
            let (mut retiring, start) = (Retiring::default(), std::time::Instant::now());
            for hours in 0..5 { retiring.look(&node, &keys, now + ahead, start + hours * RETIRE_WAIT).unwrap(); }
            rotate(&node, &keys, &list.network, now).unwrap();
            let e = sealed_to(&key, &other, &list, &alice, &format!("{ahead} ahead"), now);
            assert!(node.ingest(e).unwrap().unwrap().text.is_some(), "{} days ahead", ahead / day);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A node alone goes by its own clock. With others, one whose clock agrees is enough, however many disagree. No other
    /// node makes a key go that is young by this node's own clock.
    #[test]
    fn nobody_else_holds_old_keys_or_hurries_young_ones() {
        let (now, day) = (currents_core::now_millis(), 86_400_000);
        let left = |alone: bool, others: &[i64], made: i64| {
            let (mut node, pod, ops, list) = crate::node::tests::homes();
            let peers = [Seed::from_bytes(*pod.seed.bytes()), ops];
            if alone {
                let me = fmt_key(&node.me());
                node.members.get_mut().unwrap().nodes.retain(|n| n.key == me);
            }
            let dir = std::env::temp_dir().join(format!("currents-days-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
            let keys = crate::encryption_keys::EncryptionKeys::new(&dir).unwrap();
            rotate(&node, &keys, &list.network, made).unwrap();
            rotate(&node, &keys, &list.network, now).unwrap();
            for (peer, off) in peers.iter().zip(others) { in_touch_with(&node, peer, &list.network, now, now + off); }
            let (mut retiring, start) = (Retiring::default(), std::time::Instant::now());
            for hours in 0..4 { retiring.look(&node, &keys, now, start + hours * RETIRE_WAIT).unwrap(); }
            let left = keys.retained().unwrap().len();
            std::fs::remove_dir_all(dir).unwrap();
            left
        };
        let (old, young) = (now - 15 * day, now - 13 * day);
        assert_eq!(left(true, &[], old), 1, "alone");
        assert_eq!(left(true, &[], young), 2, "alone, a young key");
        assert_eq!(left(false, &[], old), 2, "others that were not reached");
        assert_eq!(left(false, &[-40 * day], old), 2, "one, and its clock is wrong");
        assert_eq!(left(false, &[-40 * day, 0], old), 1, "one of two agrees");
        for off in [15, 400] { assert_eq!(left(false, &[off * day, off * day], young), 2, "all others are {off} days ahead"); }
    }

    /// While its only peer is off, a node opens its network anew, seldom; the peer is found once it is there.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_node_that_reaches_nobody_opens_its_network_anew() -> Result<()> {
        let seeds = [Seed::generate(), Seed::generate()];
        let list = on_loopback(&[&seeds[0], &seeds[1]], "dana");
        let mut nodes = stopped(&[list.clone(), list], &seeds, &[])?;
        let off = nodes.pop().unwrap();
        let soon = Watch { alone: Duration::from_secs(1), ..CLOSELY };
        let mut up = kept(nodes, soon).await?;
        let (node, peer) = (up[0].0.clone(), seeds[1].public());
        let closed = endpoint_of(&node).unwrap().closed();
        tokio::time::timeout(Duration::from_secs(180), closed).await.context("the first network stays")?;
        until("the next one is there", || endpoint_of(&node).is_some_and(|e| !e.is_closed())).await;
        up.extend(kept(vec![off], CLOSELY).await?);
        until("the peer is found", || node.synced.lock().unwrap().contains_key(&peer)).await;
        until("it is lost no more", || node.lost.lock().unwrap().is_empty()).await;
        for (_, keeper) in up { keeper.shutdown().await; }
        Ok(())
    }

    /// What a computer may have missed before an update can't be looked at while its store takes nothing. It has its network all the same, sends
    /// nothing into private currents until it has looked, and looks again by itself.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_store_without_room_at_the_start_keeps_no_node_from_its_network() -> Result<()> {
        let seeds = [Seed::generate(), Seed::generate()];
        let list = on_loopback(&[&seeds[0], &seeds[1]], "dana");
        let nodes = stopped(&[list.clone(), list], &seeds, &[])?;
        let node = nodes[0].0.clone();
        node.store.conn().execute_batch("CREATE TRIGGER no_room BEFORE INSERT ON settings WHEN NEW.k = 'last_exchange_began' BEGIN SELECT RAISE(ABORT, 'no room'); END")?;
        let up = kept(nodes, CLOSELY).await?;
        until("the peer is found", || node.synced.lock().unwrap().contains_key(&seeds[1].public())).await;
        assert!(node.put_back_hold("dana/plum").is_err(), "it isn't known whether it is held");
        node.store.conn().execute_batch("DROP TRIGGER no_room")?;
        until("it has looked", || node.store.has_setting("last_exchange_began").unwrap()).await;
        assert_eq!(node.put_back_hold("dana/plum").unwrap(), None);
        for (_, keeper) in up { keeper.shutdown().await; }
        Ok(())
    }

    /// The one who joins hears that it is their own computer, and which port; once the port is free, the same join goes on.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_join_says_which_port_of_this_computer_is_taken() -> Result<()> {
        let (seed, other) = (Seed::generate(), Seed::generate());
        let nobody = on_loopback(&[&other], "dana").nodes.remove(0);
        let start = || -> Result<_> {
            let (node, addr, mut cfg, rx) = stopped(&[on_loopback(&[&seed], "fern")], std::slice::from_ref(&seed), &[])?.pop().unwrap();
            (cfg.iroh_ip, cfg.iroh_port) = (Some(*addr.ip()), addr.port());
            Ok((node, cfg, rx))
        };
        let quiet: Restart = Arc::new(|why| panic!("no reason to start the program anew: {why}"));
        let join = async |node: &Node| dial_join(node, &nobody, "imr1", Duration::from_secs(1), Duration::ZERO).await;

        let (node, cfg, rx) = start()?;
        let taken = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, cfg.iroh_port))?;
        let keeper = Keeper::watching(&cfg, node.clone(), rx, CLOSELY, quiet.clone()).await?;
        for _ in 0..2 {
            let began = std::time::Instant::now();
            let Outcome::NoNetwork(why) = join(&node).await else { panic!("the port is taken") };
            assert!(why.contains(&format!("UDP port {}.", cfg.iroh_port)), "{why}");
            assert!(began.elapsed() < JOIN_NET, "{:?}", began.elapsed());
        }
        drop(taken);
        assert!(matches!(join(&node).await, Outcome::Unreachable(_)), "now the network is there, and only the other node is not");
        assert!(node.net_fault.lock().unwrap().is_none());
        keeper.shutdown().await;

        // Nobody chose a port: the system gives a free one, whatever others have.
        let (node, mut cfg, rx) = start()?;
        let _taken = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, cfg.iroh_port))?;
        cfg.iroh_port = 0;
        let keeper = Keeper::watching(&cfg, node.clone(), rx, CLOSELY, quiet).await?;
        assert!(matches!(join(&node).await, Outcome::Unreachable(_)));
        keeper.shutdown().await;
        Ok(())
    }

    /// A node whose config names no port has the same one after a restart. Where another program has it by then, it takes any at once, and
    /// that one the next time. A port that somebody chose stays as it is.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_node_comes_back_at_the_port_it_had() -> Result<()> {
        for ip in [Some(Ipv4Addr::LOCALHOST), None] {
            let seed = Seed::generate();
            let (node, _, mut cfg, _) = stopped(&[on_loopback(&[&seed], "fern")], std::slice::from_ref(&seed), &[])?.pop().unwrap();
            (cfg.iroh_ip, cfg.iroh_port) = (ip, 0);
            let opened = async |cfg: &Config, fresh: bool| -> Result<Vec<SocketAddr>> {
                let net = open(cfg, node.clone(), Arc::new(tokio::sync::Mutex::new(mpsc::channel(1).1)), fresh).await?;
                let mut at = net.endpoint.bound_sockets();
                at.sort();
                net.shutdown().await?;
                node.dialer.lock().unwrap().take();
                until("its ports are free again", || at.iter().all(|a| std::net::UdpSocket::bind(a).is_ok())).await;
                Ok(at)
            };
            let up = async |cfg: &Config| opened(cfg, false).await;
            let first = up(&cfg).await?;
            assert!(!first.is_empty() && first.iter().all(|a| a.port() != 0), "{first:?}");
            assert_eq!(up(&cfg).await?, first);
            let v4 = first.iter().find(|a| a.is_ipv4()).unwrap().port();
            let taken = std::net::UdpSocket::bind((ip.unwrap_or(Ipv4Addr::UNSPECIFIED), v4))?;
            let began = std::time::Instant::now();
            let other = up(&cfg).await?;
            assert!(other.iter().all(|a| a.port() != v4) && began.elapsed() < Duration::from_secs(5), "{other:?} {:?}", began.elapsed());
            drop(taken);
            assert_eq!(up(&cfg).await?, other, "the last one counts");
            // Chosen: that one, and the other isn't forgotten for it.
            cfg.iroh_port = v4;
            assert!(up(&cfg).await?.iter().any(|a| a.port() == v4));
            cfg.iroh_port = 0;
            assert_eq!(up(&cfg).await?, other);
            // After a fault in the same run: any, and that one from then on.
            let anew = opened(&cfg, true).await?;
            assert_ne!(anew, other);
            assert_eq!(up(&cfg).await?, anew);
        }
        Ok(())
    }

    /// Who holds these addresses: this process, another one, or nobody that Linux shows us.
    fn who_has(had: &[SocketAddr]) -> String {
        let mut told = vec![];
        for a in had {
            let Err(e) = std::net::UdpSocket::bind(a) else { continue };
            told.push(format!("{a}: {e}"));
            for table in ["/proc/net/udp", "/proc/net/udp6"] {
                for row in std::fs::read_to_string(table).unwrap_or_default().lines().skip(1) {
                    let row: Vec<_> = row.split_whitespace().collect();
                    if row.len() < 10 || !row[1].ends_with(&format!(":{:04X}", a.port())) { continue }
                    let socket = format!("socket:[{}]", row[9]);
                    let mut by = vec![];
                    for pid in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
                        let fds = std::fs::read_dir(pid.path().join("fd")).into_iter().flatten().flatten();
                        if fds.into_iter().any(|fd| std::fs::read_link(fd.path()).is_ok_and(|l| l.as_os_str() == socket.as_str())) {
                            by.push(pid.file_name().to_string_lossy().into_owned());
                        }
                    }
                    told.push(format!("{table} {} {socket} of user {}, open in {by:?}, this is {}", row[1], row[7], std::process::id()));
                }
            }
        }
        told.join("; ")
    }

    /// Two nodes of one computer that had the same port one after the other, and start at the same time: one has it again, the other any,
    /// and neither is without IPv6 for it.
    #[tokio::test(flavor = "multi_thread")]
    async fn two_nodes_that_had_the_same_port_start_at_once() -> Result<()> {
        let seeds = [Seed::generate(), Seed::generate()];
        let list = on_loopback(&[&seeds[0], &seeds[1]], "fern");
        let nodes: Vec<_> = stopped(&[list.clone(), list], &seeds, &[])?.into_iter().map(|(node, _, mut cfg, _)| {
            (cfg.iroh_ip, cfg.iroh_port) = (None, 0);
            (node, cfg)
        }).collect();
        let up = async |n: usize| open(&nodes[n].1, nodes[n].0.clone(), Arc::new(tokio::sync::Mutex::new(mpsc::channel(1).1)), false).await;
        let at = |net: &Net| net.endpoint.bound_sockets();
        let first = up(0).await?;
        let had = at(&first);
        first.shutdown().await?;
        nodes[0].0.dialer.lock().unwrap().take();
        for round in 0..10 {
            let free = tokio::time::timeout(Duration::from_secs(60), until("the ports are free", || had.iter().all(|a| std::net::UdpSocket::bind(a).is_ok()))).await;
            assert!(free.is_ok(), "round {round}: not free after a minute: {}", who_has(&had));
            for (node, _) in &nodes {
                let of = |v4: bool| had.iter().find(|a| a.is_ipv4() == v4).map_or(0, |a| a.port());
                node.store.conn().execute("INSERT OR REPLACE INTO settings (k, v) VALUES (?, ?)", [LAST_PORTS, &format!("{} {}", of(true), of(false))])?;
            }
            let (a, b) = tokio::join!(up(0), up(1));
            let (a, b) = (a?, b?);
            assert_eq!((at(&a).len(), at(&b).len()), (had.len(), had.len()), "{:?} {:?}", at(&a), at(&b));
            assert!(at(&a).iter().all(|s| !at(&b).contains(s)));
            for (net, (node, _)) in [a, b].into_iter().zip(&nodes) {
                net.shutdown().await?;
                node.dialer.lock().unwrap().take();
            }
        }
        Ok(())
    }

    /// A background task that ended, and a sync loop that waits for ever: nothing else would tell.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_task_that_ended_or_stands_still_is_noticed() -> Result<()> {
        let seeds = [Seed::generate(), Seed::generate()];
        let list = on_loopback(&[&seeds[0], &seeds[1]], "dana");
        let mut up = running(stopped(&[list.clone(), list], &seeds, &[])?).await?;
        let (_, whole) = up.pop().unwrap();
        let (_, mut net) = up.pop().unwrap();
        let (mut wait, pulse) = (CLOSELY.alone, AtomicU64::new(0));
        let fine = tokio::time::timeout(Duration::from_secs(5), net.failed(&Watch { still: Duration::from_secs(60), ..CLOSELY }, &mut wait, &pulse)).await;
        assert!(fine.is_err(), "a network that works is left alone");

        // As if the loop waited for ever: its turns are no longer counted where the watch looks.
        net.turns = Arc::new(AtomicU64::new(0));
        let failed = tokio::time::timeout(Duration::from_secs(60), net.failed(&Watch { still: Duration::from_secs(1), ..CLOSELY }, &mut wait, &pulse)).await?;
        assert!(matches!(failed, Failed::Still));

        assert!(net.ended().is_none());
        net.tasks[0].abort();
        let failed = tokio::time::timeout(Duration::from_secs(60), net.failed(&CLOSELY, &mut wait, &pulse)).await?;
        assert!(matches!(failed, Failed::Broken(why) if why.contains("tasks")));
        net.shutdown().await?;
        whole.shutdown().await
    }

    /// A handler that panics ends iroh's router, and that closes the endpoint. The node opens a new one.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_handler_that_panics_does_not_end_the_network() -> Result<()> {
        let seeds = [Seed::generate(), Seed::generate()];
        let list = on_loopback(&[&seeds[0], &seeds[1]], "dana");
        let up = kept(stopped(&[list.clone(), list], &seeds, &[])?, CLOSELY).await?;
        let synced = |of: usize, with: usize| up[of].0.synced.lock().unwrap().contains_key(&seeds[with].public());
        until("both have synced", || synced(0, 1) && synced(1, 0)).await;
        let closed = endpoint_of(&up[0].0).unwrap().closed();
        let from = endpoint_of(&up[1].0).unwrap();
        let conn = from.connect(EndpointAddr::new(EndpointId::from_bytes(&seeds[0].public())?), PANICS_ALPN).await?;
        tokio::time::timeout(Duration::from_secs(60), closed).await.context("the panic did not close the endpoint")?;
        drop((conn, from));
        until("a new endpoint", || endpoint_of(&up[0].0).is_some_and(|e| !e.is_closed())).await;
        for (node, _) in &up { node.synced.lock().unwrap().clear(); }
        until("both have synced again", || synced(0, 1) && synced(1, 0)).await;
        for (_, keeper) in up { keeper.shutdown().await; }
        Ok(())
    }

    /// The new endpoint cannot have its port at first (a computer that has lost its address is the same): the node
    /// goes on trying, does not take that for a hang, and syncs once it can.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_port_that_is_taken_for_a_while_is_tried_again() -> Result<()> {
        let seeds = [Seed::generate(), Seed::generate()];
        let list = on_loopback(&[&seeds[0], &seeds[1]], "dana");
        let up = kept(stopped(&[list.clone(), list], &seeds, &[])?, Watch { frozen: Duration::from_secs(20), ..CLOSELY }).await?;
        let synced = |of: usize, with: usize| up[of].0.synced.lock().unwrap().contains_key(&seeds[with].public());
        until("both have synced", || synced(0, 1) && synced(1, 0)).await;
        // This copy of the closed endpoint holds the port.
        let old = endpoint_of(&up[0].0).unwrap();
        old.close().await;
        until("the old network is gone", || endpoint_of(&up[0].0).is_none()).await;
        tokio::time::sleep(Duration::from_secs(6)).await;
        assert!(endpoint_of(&up[0].0).is_none(), "the port was free, so this test shows nothing");
        drop(old);
        until("a new endpoint", || endpoint_of(&up[0].0).is_some_and(|e| !e.is_closed())).await;
        for (node, _) in &up { node.synced.lock().unwrap().clear(); }
        until("both have synced again", || synced(0, 1) && synced(1, 0)).await;
        for (_, keeper) in up { keeper.shutdown().await; }
        Ok(())
    }

    /// A join that finds nobody says so when the trouble is on this side: relays, and none reached. Without relays, or
    /// in the first seconds, it doesn't. And the dialer sees a relay that came later.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_join_without_a_way_to_any_relay_says_that() -> Result<()> {
        let a = invites::node_on([7; 32], &["moss"]);
        let (j, reply) = newcomer(&a, "fern").await?;
        let nobody = NodeEntry { name: "x".into(), key: fmt_key(&Seed::generate().public()), addrs: vec!["127.0.0.1:9".into()], names: vec![] };
        let why = || async { match dial_join(&j, &nobody, &reply, Duration::from_secs(1), Duration::ZERO).await { Outcome::Unreachable(w) => w, _ => panic!("reached") } };
        let relays = j.dialer.lock().unwrap().as_ref().unwrap().relays.clone();
        let earlier = std::time::Instant::now().checked_sub(RELAY_TIME).context("a clock this young")?;
        j.dialer.lock().unwrap().as_mut().unwrap().since = earlier;
        assert_ne!(why().await, NO_RELAY, "it has no relay to reach");
        *relays.write().unwrap() = relay_mode(&["http://127.0.0.1:9".into()])?.relay_map();
        assert_eq!(why().await, NO_RELAY);
        j.dialer.lock().unwrap().as_mut().unwrap().since = std::time::Instant::now();
        assert_ne!(why().await, NO_RELAY, "too early to tell");
        Ok(())
    }

    /// No relay is reached, and the config names a web proxy: after a while a new network is opened, which goes through it.
    #[tokio::test(flavor = "multi_thread")]
    async fn where_no_relay_is_reached_the_proxy_is_tried() -> Result<()> {
        let seeds = [Seed::generate(), Seed::generate()];
        let mut list = on_loopback(&[&seeds[0], &seeds[1]], "dana");
        list.relays = vec!["http://127.0.0.1:9".into()];
        let proxy = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let mut one = stopped(&[list.clone(), list], &seeds, &[])?;
        one.truncate(1);
        one[0].2.proxy = Some(format!("http://{}", proxy.local_addr()?));
        let (_, keeper) = kept(one, CLOSELY).await?.pop().unwrap();
        tokio::time::timeout(Duration::from_secs(120), proxy.accept()).await.context("nobody comes to the proxy")??;
        keeper.shutdown().await;
        Ok(())
    }

    /// A relay that goes away after a long time changes nothing at once. Only if it stays away the other way is tried.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_relay_that_has_just_gone_does_not_close_the_network() -> Result<()> {
        use iroh_relay::server::{RelayConfig, Server, ServerConfig};
        let mut server = ServerConfig::default();
        server.relay = Some(RelayConfig::new((Ipv4Addr::LOCALHOST, 0)));
        let relay = Server::spawn(server).await?;
        let seeds = [Seed::generate(), Seed::generate()];
        let mut list = on_loopback(&[&seeds[0], &seeds[1]], "dana");
        list.relays = vec![format!("http://{}", relay.http_addr().unwrap())];
        let mut one = stopped(&[list.clone(), list], &seeds, &[])?;
        one.truncate(1);
        one[0].2.proxy = Some("http://127.0.0.1:9".into());
        let up = kept(one, CLOSELY).await?;
        let dialer = || up[0].0.dialer.lock().unwrap().clone();
        tokio::time::timeout(Duration::from_secs(120), async {
            while !dialer().is_some_and(|d| d.has_relay() && d.since.elapsed() > RELAY_TIME + Duration::from_secs(1)) { tokio::time::sleep(Duration::from_millis(50)).await; }
        }).await.context("the relay is not reached")?;
        let first = dialer().unwrap();
        relay.shutdown().await?;
        tokio::time::timeout(Duration::from_secs(60), async { while first.has_relay() { tokio::time::sleep(Duration::from_millis(20)).await; } }).await.context("it doesn't notice")?;
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert!(!first.endpoint.is_closed(), "closed at the first look without a relay");
        tokio::time::timeout(Duration::from_secs(60), first.endpoint.closed()).await.context("it stays with a way that leads to no relay")?;
        Ok(())
    }

    /// The trust file names a new relay and the endpoint never takes it over: the sync loop goes on without.
    #[tokio::test(flavor = "multi_thread")]
    async fn relays_that_are_not_taken_over_do_not_stop_the_sync() -> Result<()> {
        let seeds = [Seed::generate(), Seed::generate()];
        let list = on_loopback(&[&seeds[0], &seeds[1]], "dana");
        let up = running(stopped(&[list.clone(), list.clone()], &seeds, &[])?).await?;
        let (node, peer) = (up[0].0.clone(), seeds[1].public());
        let synced = || node.synced.lock().unwrap().contains_key(&peer);
        until("they have synced", synced).await;
        RELAYS_HANG.lock().unwrap().push(list.network.clone());
        node.members.write().unwrap().relays = vec!["http://127.0.0.1:9".into()];
        // One turn of the loop may be past the relays already: two more are not.
        let (turns, from) = (up[0].1.turns.clone(), up[0].1.turns.load(Relaxed));
        until("the loop goes on", || turns.load(Relaxed) >= from + 3).await;
        node.synced.lock().unwrap().clear();
        until("they sync all the same", synced).await;
        for (_, net) in up { net.shutdown().await?; }
        Ok(())
    }

    /// A `Restart` that only tells, and where it tells.
    fn told() -> (Restart, std::sync::mpsc::Receiver<&'static str>) {
        let (tell, told) = std::sync::mpsc::channel();
        (Arc::new(move |why| { let _ = tell.send(why); }), told)
    }

    /// One that panicked is begun again, off the workers. One that was cancelled isn't: tokio cancels them all when it ends, while `keep` may still look.
    #[tokio::test(flavor = "multi_thread")]
    async fn only_a_background_task_that_failed_is_begun_again() -> Result<()> {
        let seeds = [Seed::generate(), Seed::generate()];
        let (node, _, cfg, _rx) = stopped(&[on_loopback(&[&seeds[0], &seeds[1]], "dana")], &seeds[..1], &[])?.pop().unwrap();
        let failed = tokio::spawn(async { panic!("made up") });
        until("it has ended", || failed.is_finished()).await;
        let mut chores = vec![failed];
        // As in `keep`: a task of its own.
        let (c, n) = (cfg.clone(), node.clone());
        let (begun, mut chores) = tokio::spawn(async move { (again(&mut chores, &c, &n).await, chores) }).await?;
        assert!(begun && chores.len() > 1);
        chores[0].abort();
        until("it has been cancelled", || chores[0].is_finished()).await;
        assert!(!again(&mut chores, &cfg, &node).await && chores.is_empty());
        Ok(())
    }

    /// Every thread of tokio's is blocked on a lock, so its timers stand still and no task of it can tell. This test
    /// runs outside of tokio for the same reason.
    #[test]
    fn a_node_whose_threads_are_blocked_is_started_anew() -> Result<()> {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
        let seeds = [Seed::generate(), Seed::generate()];
        let list = on_loopback(&[&seeds[0], &seeds[1]], "dana");
        let (node, addr, mut cfg, rx) = stopped(&[list], &seeds[..1], &[])?.pop().unwrap();
        (cfg.iroh_ip, cfg.iroh_port) = (Some(*addr.ip()), addr.port());
        let (restart, told) = told();
        let keeper = rt.block_on(Keeper::watching(&cfg, node, rx, Watch { frozen: Duration::from_secs(10), ..CLOSELY }, restart))?;
        assert!(told.recv_timeout(Duration::from_secs(15)).is_err(), "a node that works is left alone");
        let lock = Arc::new(std::sync::Mutex::new(()));
        let held = lock.lock().unwrap();
        for _ in 0..4 {
            let l = lock.clone();
            rt.spawn(async move { drop(l.lock()) });
        }
        let why = told.recv_timeout(Duration::from_secs(120));
        drop(held);
        assert_eq!(why.context("nobody noticed")?, "its threads are blocked");
        rt.block_on(keeper.shutdown());
        Ok(())
    }

    /// Only the sync loop is blocked, on a lock it takes at every turn. Whether tokio's timers go on is chance: `keep`
    /// tells in the one case, `guard` in the other. Once the lock is free, the node syncs again.
    #[test]
    fn a_node_whose_sync_loop_is_blocked_is_started_anew() -> Result<()> {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build()?;
        let seeds = [Seed::generate(), Seed::generate()];
        let list = on_loopback(&[&seeds[0], &seeds[1]], "dana");
        let mut nodes = stopped(&[list.clone(), list], &seeds, &[])?;
        let other = rt.block_on(kept(vec![nodes.pop().unwrap()], CLOSELY))?.pop().unwrap().1;
        let (node, addr, mut cfg, rx) = nodes.pop().unwrap();
        (cfg.iroh_ip, cfg.iroh_port) = (Some(*addr.ip()), addr.port());
        let (restart, told) = told();
        let w = Watch { still: Duration::from_secs(5), frozen: Duration::from_secs(20), ..CLOSELY };
        let keeper = rt.block_on(Keeper::watching(&cfg, node.clone(), rx, w, restart))?;
        let synced = || node.synced.lock().unwrap().contains_key(&seeds[1].public());
        rt.block_on(until("they have synced", synced));
        let held = node.pull.lock().unwrap();
        let why = told.recv_timeout(Duration::from_secs(180));
        drop(held);
        assert!(why.context("nobody noticed")?.contains("blocked"));
        rt.block_on(async {
            until("an endpoint", || endpoint_of(&node).is_some_and(|e| !e.is_closed())).await;
            node.synced.lock().unwrap().clear();
            until("they have synced again", synced).await;
            keeper.shutdown().await;
            other.shutdown().await;
        });
        Ok(())
    }

    /// The limit only catches a hang: a busy machine may need its time, Windows several minutes for 4,000 days of letters.
    async fn until(what: &str, f: impl Fn() -> bool) {
        let ok = tokio::time::timeout(Duration::from_secs(900), async {
            while !f() { tokio::time::sleep(Duration::from_millis(200)).await; }
        }).await;
        assert!(ok.is_ok(), "{what}");
    }

    /// The node of dana and dora, whose seed comes first, and the node of cara, whom dana invited: not started yet.
    fn inviter_and_guest() -> Result<(Seed, Vec<Stopped>)> {
        let (a, c) = (Seed::generate(), Seed::generate());
        let at_c = currents_core::MemberList { network_bound_only: false, scoped: vec![],
            v: 1, network: currents_core::b64u(&currents_core::random_bytes::<32>()), seq: 1, members: vec![], relays: vec![],
            nodes: [(&a, "dana"), (&c, "cara")].map(|(s, name)| NodeEntry {
                name: format!("{name}-host"), key: fmt_key(&s.public()), addrs: vec![free_udp()], names: if name == "dana" { vec![name.into(), "dora".into()] } else { vec![name.into()] } }).to_vec(),
        };
        let mut at_a = at_c.clone();
        at_a.scoped = vec![currents_core::ScopedNode { key: fmt_key(&c.public()), share: vec!["dana".into(), "dora".into()] }];
        Ok((a.clone(), stopped(&[at_a, at_c], &[a, c], &[])?))
    }

    /// With receipts off at either end nobody hears that a fetch has ended. Then a sync counts nobody as one that lacks a new key, though the
    /// inviting node has it.
    #[tokio::test(flavor = "multi_thread")]
    async fn without_receipts_nobody_is_said_to_lack_a_key() -> Result<()> {
        for off in [None, Some(0), Some(1)] {
            let (_, mut nodes) = inviter_and_guest()?;
            if let Some(n) = off { Arc::get_mut(&mut nodes[n].0).unwrap().opts.no_receipts = true; }
            let [_cara] = crate::node::tests::callers(&nodes[1].0, ["cara"]);
            for n in &mut nodes { n.2.sync_secs = 600; }
            let mut nodes = running(nodes).await?;
            let ((nc, net_c), (na, net_a)) = (nodes.pop().unwrap(), nodes.pop().unwrap());
            let done = sync_now(&nc, Duration::from_secs(60), true, Some(0)).await;
            until("the inviting node has the key", || na.agents().iter().any(|a| a.name == "cara")).await;
            let known = usize::from(off.is_none());
            assert_eq!((&done["fetched"], &done["told"], &done["taken"]), (&1.into(), &known.into(), &known.into()), "{off:?} {done}");
            net_c.shutdown().await?;
            net_a.shutdown().await?;
        }
        Ok(())
    }

    /// Whether the last N questions a node got are all the short one, on one and the same connection.
    fn is_quiet(net: &Net, n: usize) -> bool {
        let asked = net.sync.asked.lock().unwrap();
        asked.len() >= n && asked[asked.len() - n..].iter().all(|(on, what)| what == "Receipts" && *on == asked.last().unwrap().0)
    }

    /// A guest's node and the one that invited it: once both have everything, one connection stays open and each sync is one
    /// question on it. What is new comes at once, and a new connection begins with everything.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_guest_and_its_inviting_node_ask_only_whether_there_is_anything_new() -> Result<()> {
        let (a, nodes) = inviter_and_guest()?;
        let ([dana, dora], [cara]) = (crate::node::tests::callers(&nodes[0].0, ["dana", "dora"]), crate::node::tests::callers(&nodes[1].0, ["cara"]));
        let (addr, cfg) = (nodes[1].1, nodes[1].2.clone());
        let mut nodes = running(nodes).await?;
        let ((nc, net_c), (na, net_a)) = (nodes.pop().unwrap(), nodes.pop().unwrap());
        let quiet = is_quiet;
        until("it became quiet", || quiet(&net_a, 5) && quiet(&net_c, 5)).await;
        assert_eq!((net_a.sync.lines.0.lock().unwrap().len(), net_c.sync.lines.0.lock().unwrap().len()), (1, 1));
        // A letter each way.
        for (from, to, who, whom) in [(&na, &nc, &dana, "cara"), (&nc, &na, &cara, "dana")] {
            let letter = from.post(who, &serde_json::json!({ "to": whom, "mode": "private", "text": "x" })).unwrap().row.env_id.clone();
            until("the letter came", || to.store.row_of(&letter).unwrap().is_some_and(|r| r.text.as_deref() == Some("x"))).await;
        }
        until("quiet after the letters", || quiet(&net_a, 5) && quiet(&net_c, 5)).await;
        // A certificate is revoked.
        let gone = currents_core::Revocation::sign(&a, na.bound_network(&na.members.read().unwrap()).as_deref(), "dana", &parse_key(&dana.key)?, &currents_core::now_ts());
        assert!(na.take_revocation(&gone)?);
        until("the revocation came", || nc.store.revocations_of(|_, _, _| true).unwrap().iter().any(|r| r.key == gone.key)).await;
        until("quiet after it", || quiet(&net_a, 5) && quiet(&net_c, 5)).await;
        // The connection breaks: another one takes its place, and first everything is asked.
        let line = net_a.sync.lines.get(&net_c.endpoint.id()).unwrap();
        net_a.sync.lines.end(&line);
        net_a.sync.asked.lock().unwrap().clear();
        until("quiet on another connection", || quiet(&net_a, 5) && quiet(&net_c, 5)).await;
        assert!(net_a.sync.asked.lock().unwrap().iter().any(|(_, what)| what == "Days"));
        // It falls silent without being closed: whoever has a letter says so over another one, and it is asked for there.
        for (net, from, to, who, whom) in [(&net_a, &na, &nc, &dora, "cara"), (&net_c, &nc, &na, &cara, "dora")] {
            let line = net.sync.lines.get(&if std::ptr::eq(net, &net_a) { net_c.endpoint.id() } else { net_a.endpoint.id() }).unwrap().stable_id();
            net.sync.silent.store(line as u64, Relaxed);
            let letter = from.post(who, &serde_json::json!({ "to": whom, "mode": "private", "text": "y" })).unwrap().row.env_id.clone();
            let began = std::time::Instant::now();
            until("the letter came past the silent connection", || to.store.has(&letter).unwrap()).await;
            assert!(began.elapsed() < Duration::from_secs(25), "{:?}", began.elapsed());
            net.sync.silent.store(0, Relaxed);
            until("quiet after the silence", || quiet(&net_a, 5) && quiet(&net_c, 5)).await;
        }
        // The guest's node starts again.
        net_c.shutdown().await?;
        net_a.sync.asked.lock().unwrap().clear();
        until("the port is free again", || is_free(addr)).await;
        let net_c = start_with(endpoint_builder(false, false).bind_addr(addr)?, &cfg, nc.clone(), mpsc::channel(32).1).await?;
        until("quiet after a restart", || quiet(&net_a, 5) && quiet(&net_c, 5)).await;
        assert!(net_a.sync.asked.lock().unwrap().iter().any(|(_, what)| what == "Days"));
        net_a.shutdown().await?;
        net_c.shutdown().await
    }

    /// After a folder was put back nothing new says that there is something to ask for: a quiet connection is asked all the same, and
    /// gets quiet again after the answer. One to a node that gives no changes stays quiet.
    #[tokio::test(flavor = "multi_thread")]
    async fn changes_are_asked_for_on_a_quiet_connection() -> Result<()> {
        let (_, nodes) = inviter_and_guest()?;
        let mut nodes = running(nodes).await?;
        let ((nc, net_c), (na, net_a)) = (nodes.pop().unwrap(), nodes.pop().unwrap());
        until("it became quiet", || is_quiet(&net_a, 5) && is_quiet(&net_c, 5)).await;
        nc.sign("test:1")?;
        assert!(nc.asks_for_changes(&na.me())?.is_some());
        let heard = async { while nc.asks_for_changes(&na.me()).unwrap().is_some() { tokio::time::sleep(Duration::from_millis(200)).await; } };
        assert!(tokio::time::timeout(Duration::from_secs(120), heard).await.is_ok(), "it was not asked");
        net_c.sync.asked.lock().unwrap().clear();
        until("quiet after the answer", || is_quiet(&net_c, 5)).await;
        net_a.shutdown().await?;
        net_c.shutdown().await
    }

    /// A node makes its key of a new interval up to half a minute late. A question before that gave its peer none.
    #[test]
    fn a_question_before_there_is_a_key_of_now_gives_none() {
        let (mac, pod, _ops, _bob) = crate::node::tests::sealed_net();
        let network = mac.members.read().unwrap().network.clone();
        let ask = || answer(&mac, &pod.me(), &serde_json::to_vec(&(&network, Req::Certs)).unwrap()).unwrap();
        let given = || mac.own_key_given.lock().unwrap().contains_key(&pod.me());
        let key = mac.hybrid_key.write().unwrap().take();
        ask();
        assert!(!given());
        *mac.hybrid_key.write().unwrap() = key;
        ask();
        assert!(given());
    }

    /// A guest's program that was ended without a word and runs again, as in a sandbox after each command: the inviting node still has the old
    /// connection, on which nobody answers. The guest's letter arrives soon all the same, and the guest hears of it at once.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_guest_that_was_ended_is_heard_soon() -> Result<()> {
        let (_, mut nodes) = inviter_and_guest()?;
        let ([_dana], [cara]) = (crate::node::tests::callers(&nodes[0].0, ["dana"]), crate::node::tests::callers(&nodes[1].0, ["cara"]));
        for n in &mut nodes { n.2.sync_secs = 600; } // the next round of its own would come too late to help
        let mut nodes = running(nodes).await?;
        let ((nc, net_c), (na, net_a)) = (nodes.pop().unwrap(), nodes.pop().unwrap());
        // A connection is kept at both ends after two ordinary rounds: the second one asks on it whether there is anything new. A round
        // that somebody asked for leaves that question out. ENDED: those that are none any more, held so that no other one gets their numbers.
        let kept = async |ended: &[Connection]| {
            let new = |l: &Connection| !ended.iter().any(|e| e.stable_id() == l.stable_id());
            loop {
                nc.resync.notify_one();
                tokio::time::sleep(Duration::from_millis(300)).await;
                let (there, here) = (net_a.sync.lines.get(&net_c.endpoint.id()), net_c.sync.lines.get(&net_a.endpoint.id()));
                if let (Some(there), Some(here)) = (there.filter(new), here.filter(new)) { break [there, here]; }
            }
        };
        // The guest knows its old connection no more. A sync that still runs there puts it back when it is done, so it is taken away until that
        // is over: otherwise the guest goes on asking there, as no ended program does.
        let lost = async |old: &Connection| {
            net_c.sync.silent.store(old.stable_id() as u64, Relaxed);
            for _ in 0..20 {
                net_c.sync.lines.0.lock().unwrap().remove(&net_a.endpoint.id());
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            assert!(net_c.sync.lines.get(&net_a.endpoint.id()).is_none(), "the old connection is still in use");
        };
        let within = Duration::from_secs(60);
        let done = sync_now(&nc, Duration::from_secs(60), true, None).await;
        assert_eq!((&done["peers"], &done["fetched"], &done["gave"]), (&1.into(), &1.into(), &1.into()), "{done}");
        // A fetch before the call counts if it asked for the certificates after the time in question, not if it only ended after it. Of one
        // that follows no hint nothing is said.
        let has = *nc.has_certs_of.lock().unwrap().get(&na.me()).unwrap();
        for (since, told, taken) in [(has, 1, 1), (has + 1, 1, 0), (has, 0, 0)] {
            if told == 0 { nc.accepts_pull.lock().unwrap().clear(); }
            let done = sync_now(&nc, Duration::ZERO, false, Some(since)).await;
            assert_eq!((&done["told"], &done["taken"]), (&told.into(), &taken.into()), "{since} {done}");
        }
        nc.accepts_pull.lock().unwrap().insert(na.me());
        let ask = |r: Req| serde_json::from_slice::<Resp>(&answer(&nc, &na.me(), &serde_json::to_vec(&(nc.members.read().unwrap().network.clone(), r)).unwrap()).unwrap()).unwrap();
        ask(Req::Certs);
        tokio::time::sleep(Duration::from_millis(20)).await;
        let keyed = currents_core::now_millis();   // a key made while the other one fetches
        ask(Req::Receipts { ack: vec![], since: None });
        assert!(nc.fetched.lock().unwrap()[&na.me()] >= keyed && nc.has_certs_of.lock().unwrap()[&na.me()] < keyed, "it ended after the key was made, and began before");
        let done = sync_now(&nc, Duration::from_secs(60), true, Some(keyed)).await;
        assert_eq!(done["taken"], 1, "{done}");
        // The guest ends while no sync runs, and the inviting node must still have the old connection and not be asking on it: a sync that began
        // meanwhile may have brought it another, and then nothing is left that the letter has to get past, or it is about to find out by itself.
        let busy = |net: &Net| !net.asking.lock().unwrap().is_empty() || !net.dialling.lock().unwrap().is_empty();
        let idle = async || {
            let mut since = std::time::Instant::now();
            while since.elapsed() < Duration::from_secs(1) {
                tokio::time::sleep(Duration::from_millis(20)).await;
                if busy(&net_a) || busy(&net_c) { since = std::time::Instant::now(); }
            }
        };
        let left = async |ended: &mut Vec<Connection>| {
            for _ in 0..20 {
                let [there, old] = tokio::time::timeout(within, kept(ended)).await.expect("one connection is kept");
                tokio::time::timeout(within, idle()).await.expect("the syncs come to an end");
                lost(&old).await;
                let still = !busy(&net_a) && net_a.sync.lines.get(&net_c.endpoint.id()).is_some_and(|l| l.stable_id() == there.stable_id());
                ended.extend([there, old]);
                // However many hints the steps before this one took, on a slow computer more: with none left the next one waits PULL_LATE.
                *na.pull_budget.lock().unwrap() = PullBudget::default();
                if still { return; }
            }
            panic!("the inviting node never kept its old connection without asking on it");
        };
        let mut ended = Vec::new();
        for n in 0..3 {
            left(&mut ended).await;
            let letter = nc.post(&cara, &serde_json::json!({ "to": "dana", "mode": "private", "text": format!("x{n}") })).unwrap().row.env_id.clone();
            let began = std::time::Instant::now();
            let done = sync_now(&nc, Duration::from_secs(60), true, None).await;
            assert!(na.store.has(&letter).unwrap(), "{n}: {done}");
            assert!(began.elapsed() < Duration::from_secs(8), "{n}: {:?}, {done}", began.elapsed());
        }
        // The same while the inviting node is in the middle of a sync on the old connection. Where the guest has given as many hints as are
        // followed at once, the next one waits PULL_LATE before anybody looks at that connection, and LINE_WAIT may end it first.
        for (used_up, most) in [(false, Duration::from_secs(8)), (true, LINE_WAIT + Duration::from_secs(5))] {
            left(&mut ended).await;
            na.resync.notify_one();
            tokio::time::sleep(Duration::from_millis(500)).await;
            if used_up { while na.pull_budget.lock().unwrap().allow(nc.me(), std::time::Instant::now()) {} }
            let letter = nc.post(&cara, &serde_json::json!({ "to": "dana", "mode": "private", "text": format!("in between, {used_up}") })).unwrap().row.env_id.clone();
            let began = std::time::Instant::now();
            let done = sync_now(&nc, Duration::from_secs(60), true, None).await;
            until("the letter is there", || na.store.has(&letter).unwrap()).await;
            let (took, hints) = (began.elapsed(), format!("{:?}", na.pull_budget.lock().unwrap().0.get(&nc.me()).map(Vec::len)));
            assert!(took < most, "used up: {used_up}, {took:?}, hints {hints}, looks {:?}, {done}", net_a.sync.found.lock().unwrap());
            assert!(!used_up || took > PULL_LATE, "the hint did not wait: {took:?}, hints {hints}");
        }
        *na.pull_budget.lock().unwrap() = PullBudget::default();
        // The computer stood still: the node says so to the next command, and connects anew.
        assert!(!nc.stood_still());
        let [there, before] = tokio::time::timeout(within, kept(&ended)).await.expect("one connection is kept");
        nc.ticked.store(currents_core::now_millis() - 3_600_000, Relaxed);
        until("it has noticed", || nc.thawed.lock().unwrap().is_some()).await;
        assert!(nc.stood_still());
        until("the old connection is closed", || before.close_reason().is_some()).await;
        ended.extend([there, before]);
        tokio::time::timeout(within, kept(&ended)).await.expect("there is another one");
        net_c.shutdown().await?;
        net_a.shutdown().await
    }

    /// Counts who dials it, and closes each connection.
    #[derive(Debug, Clone, Default)]
    struct Dialled(Arc<AtomicU64>);

    impl ProtocolHandler for Dialled {
        async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
            self.0.fetch_add(1, Relaxed);
            conn.close(0u32.into(), b"done");
            Ok(())
        }
    }

    /// A guest that opens one connection after another, says on each that it has something, and answers no question there: the inviting
    /// node dials it all the same, after `SAID_ON_WAIT`.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_guest_that_answers_on_none_of_its_connections_is_dialled() -> Result<()> {
        let (a, c) = (Seed::generate(), Seed::generate());
        let mut list = on_loopback(&[&c, &a], "dana");
        list.scoped = vec![currents_core::ScopedNode { key: fmt_key(&c.public()), share: vec!["dana".into()] }];
        let of = |s: &Seed| -> Result<SocketAddrV4> { Ok(list.nodes.iter().find(|n| n.key == fmt_key(&s.public())).unwrap().addrs[0].parse()?) };
        let (at_a, at_c) = (of(&a)?, of(&c)?);
        let dialled = Dialled::default();
        let peer = endpoint_builder(false, false).bind_addr(at_c)?.relay_mode(RelayMode::Disabled)
            .secret_key(SecretKey::from_bytes(c.bytes())).bind().await?;
        let router = Router::builder(peer.clone()).accept(SYNC_ALPN, dialled.clone()).spawn();
        let (_, net) = running(stopped(std::slice::from_ref(&list), std::slice::from_ref(&a), &[])?).await?.pop().unwrap();
        let asked = Arc::new(AtomicU64::new(0));
        let speaks = tokio::spawn({
            let (asked, network) = (asked.clone(), list.network.clone());
            let to = EndpointAddr::new(EndpointId::from_bytes(&a.public()).unwrap()).with_ip_addr(at_a.into());
            async move {
                let mut open = Vec::new();
                loop {
                    let conn = peer.connect(to.clone(), SYNC_ALPN).await.unwrap();
                    let _ = call(&conn, &network, &Req::Pull).await;
                    let asked = asked.clone();
                    open.push(tokio::spawn(async move {
                        let mut held = Vec::new();
                        while let Ok(question) = conn.accept_bi().await { asked.fetch_add(1, Relaxed); held.push(question); }
                    }));
                    tokio::time::sleep(Duration::from_millis(400)).await;
                }
            }
        });
        until("it is asked on its own connection", || asked.load(Relaxed) > 0).await;
        let before = dialled.0.load(Relaxed);
        let soon = tokio::time::timeout(Duration::from_secs(30), until("it is dialled", || dialled.0.load(Relaxed) > before)).await;
        assert!(soon.is_ok(), "not dialled in 30 s, asked on {} of its connections", asked.load(Relaxed));
        speaks.abort();
        net.shutdown().await?;
        router.shutdown().await?;
        Ok(())
    }

    /// A guest that can be asked only on its own connection, takes a second and a half for an answer, and says meanwhile again and again that
    /// it has something: that question is not given up for it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_slow_guest_that_goes_on_speaking_is_heard_out() -> Result<()> {
        let (a, c) = (Seed::generate(), Seed::generate());
        let mut list = on_loopback(&[&c, &a], "dana");
        list.scoped = vec![currents_core::ScopedNode { key: fmt_key(&c.public()), share: vec!["dana".into()] }];
        let at_a = list.nodes.iter().find(|n| n.key == fmt_key(&a.public())).unwrap().addrs[0].parse::<SocketAddr>()?;
        let (_, net) = running(stopped(std::slice::from_ref(&list), std::slice::from_ref(&a), &[])?).await?.pop().unwrap();
        // Not at the address that the trust file has.
        let guest = endpoint_builder(false, false).bind_addr(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))?.relay_mode(RelayMode::Disabled)
            .secret_key(SecretKey::from_bytes(c.bytes())).bind().await?;
        let conn = guest.connect(EndpointAddr::new(EndpointId::from_bytes(&a.public())?).with_ip_addr(at_a), SYNC_ALPN).await?;
        let asked = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let began = std::time::Instant::now();
        let answers = tokio::spawn({
            let (conn, asked) = (conn.clone(), asked.clone());
            async move {
                while let Ok((mut send, mut recv)) = conn.accept_bi().await {
                    let asked = asked.clone();
                    tokio::spawn(async move {
                        let Ok(req) = recv.read_to_end(MAX_REQ).await else { return };
                        let (_, req): (String, Req) = serde_json::from_slice(&req).unwrap();
                        let first = matches!(req, Req::Certs | Req::CertsSince { .. });
                        asked.lock().unwrap().push(format!("{:.1}s {req:?}", began.elapsed().as_secs_f32()).chars().take(18).collect());
                        if first { tokio::time::sleep(Duration::from_millis(1500)).await; }
                        let _ = send.write_all(b"{}").await;
                        let _ = send.finish();
                    });
                }
            }
        });
        let speaks = tokio::spawn({
            let (conn, network) = (conn.clone(), list.network.clone());
            async move { loop { let _ = call(&conn, &network, &Req::Pull).await; tokio::time::sleep(Duration::from_millis(500)).await; } }
        });
        // What `doubt` asks (`Get`) is no sign that the first question was heard out.
        let on = || asked.lock().unwrap().iter().any(|w| !w.contains(" Certs") && !w.contains(" Get"));
        while !on() && began.elapsed() < Duration::from_secs(40) { tokio::time::sleep(Duration::from_millis(20)).await; }
        let (took, asked) = (began.elapsed(), asked.lock().unwrap().clone());
        println!("SLOW GUEST: heard out after {took:?}, asked {asked:?}");
        let first = asked.iter().filter(|w| w.contains(" Certs")).count();
        speaks.abort();
        answers.abort();
        guest.close().await;
        net.shutdown().await?;
        assert_eq!(first, 1, "{took:?}, asked {asked:?}");
        Ok(())
    }

    /// A guest whose word is still waiting: taken off the trust file, its connection is closed; trusted in full by now, it stays open.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_guests_own_connection_is_closed_only_if_it_is_no_node_any_more() -> Result<()> {
        for off in [false, true] {
            let (a, c) = (Seed::generate(), Seed::generate());
            let mut list = on_loopback(&[&c, &a], "dana");
            list.scoped = vec![currents_core::ScopedNode { key: fmt_key(&c.public()), share: vec!["dana".into()] }];
            let at_a = list.nodes.iter().find(|n| n.key == fmt_key(&a.public())).unwrap().addrs[0].parse::<SocketAddr>()?;
            let (node, net) = running(stopped(std::slice::from_ref(&list), std::slice::from_ref(&a), &[])?).await?.pop().unwrap();
            let guest = endpoint_builder(false, false).bind_addr(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))?.relay_mode(RelayMode::Disabled)
                .secret_key(SecretKey::from_bytes(c.bytes())).bind().await?;
            let to = EndpointAddr::new(EndpointId::from_bytes(&a.public())?).with_ip_addr(at_a);
            let theirs = guest.connect(to, SYNC_ALPN).await?;
            until("the node has the connection", || !net.sync.open.lock().unwrap().is_empty()).await;
            let conn = net.sync.open.lock().unwrap().last().unwrap().clone();
            assert!(SaidOn::still_guest(&node, &conn) && conn.close_reason().is_none());
            {
                let mut members = node.members.write().unwrap();
                members.scoped.clear();
                if off { members.nodes.retain(|n| n.key != fmt_key(&c.public())); }
            }
            assert!(!SaidOn::still_guest(&node, &conn));
            assert_eq!(conn.close_reason().is_some(), off, "off the trust file: {off}");
            drop(theirs);
            guest.close().await;
            net.shutdown().await?;
        }
        Ok(())
    }

    /// More letters in a minute than hints that are followed at once: each is there soon all the same, not with the next periodic sync.
    #[tokio::test(flavor = "multi_thread")]
    async fn many_letters_of_a_guest_in_a_minute_arrive_soon() -> Result<()> {
        let (_, mut nodes) = inviter_and_guest()?;
        let ([_dana], [cara]) = (crate::node::tests::callers(&nodes[0].0, ["dana"]), crate::node::tests::callers(&nodes[1].0, ["cara"]));
        for n in &mut nodes { n.2.sync_secs = 600; }
        let mut nodes = running(nodes).await?;
        let ((nc, net_c), (na, net_a)) = (nodes.pop().unwrap(), nodes.pop().unwrap());
        let done = sync_now(&nc, Duration::from_secs(60), true, None).await;
        assert_eq!(done["gave"], 1, "{done}");
        for n in 0..MAX_PULL_HINTS + 3 {
            let letter = nc.post(&cara, &serde_json::json!({ "to": "dana", "mode": "private", "text": format!("x{n}") })).unwrap().row.env_id.clone();
            let began = std::time::Instant::now();
            while !na.store.has(&letter).unwrap() {
                assert!(began.elapsed() < PULL_LATE * 3, "number {n} is not there after {:?}", began.elapsed());
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
        // Whoever only waits for a letter to arrive, asking every second, doesn't use up the hints.
        net_a.sync.asked.lock().unwrap().clear();
        for _ in 0..4 { sync_now(&nc, Duration::from_secs(1), false, None).await; }
        let hints = net_a.sync.asked.lock().unwrap().iter().filter(|(_, what)| what == "Pull").count();
        assert!(hints <= 2, "{hints} hints in about 4 s");
        net_c.shutdown().await?;
        net_a.shutdown().await
    }

    /// Who wrote a letter hears soon that it arrived, also between a guest and its inviting node, which send each other nothing by
    /// themselves. Only a few times a minute, so that hints for letters are still followed at once. That it was read comes with the next
    /// sync: nothing goes over the line at the time of reading.
    #[tokio::test(flavor = "multi_thread")]
    async fn between_a_guest_and_its_inviting_node_only_the_arrival_is_told_at_once() -> Result<()> {
        let (_, mut nodes) = inviter_and_guest()?;
        let ([dana], [cara]) = (crate::node::tests::callers(&nodes[0].0, ["dana"]), crate::node::tests::callers(&nodes[1].0, ["cara"]));
        for n in &mut nodes { n.2.sync_secs = 600; } // the next round of its own would come too late to help
        let mut nodes = running(nodes).await?;
        let ((nc, net_c), (na, net_a)) = (nodes.pop().unwrap(), nodes.pop().unwrap());
        for _ in 0..2 { for n in [&nc, &na] { sync_now(n, Duration::from_secs(60), true, None).await; } }
        let send = |from: &Node, who: &crate::node::Caller, to: &str, text: String| from.post(who, &serde_json::json!({ "to": to, "mode": "private", "text": text })).unwrap().row;
        let soon = Duration::from_secs(10);
        for (from, to, who, reader, net) in [(&na, &nc, &dana, &cara, &net_a), (&nc, &na, &cara, &dana, &net_c)] {
            let row = send(from, who, &reader.name, "x".into());
            let began = std::time::Instant::now();
            while from.receipts_json(&row)[0]["delivered"].is_null() {
                assert!(began.elapsed() < soon, "not heard within {soon:?} that it arrived: {}", from.receipts_json(&row));
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            tokio::time::sleep(RECEIPTS_GATHER * 2).await;
            net.sync.asked.lock().unwrap().clear();
            to.owe_receipts(&[to.store.row_of(&row.env_id).unwrap().unwrap()], "read", Some(reader));
            tokio::time::sleep(RECEIPTS_GATHER * 3).await;
            assert!(net.sync.asked.lock().unwrap().is_empty(), "at the reading something was asked: {:?}", net.sync.asked.lock().unwrap());
            assert!(from.receipts_json(&row)[0]["read"].is_null());
            sync_now(from, Duration::from_secs(60), true, None).await;
            until("the next sync says that it was read", || !from.receipts_json(&row)[0]["read"].is_null()).await;
        }
        // Many letters: those that arrive in one moment cost one hint, and of the others only some have one.
        tokio::time::sleep(RECEIPTS_GATHER * 2).await;
        // Start a fresh minute. Wait for each notification before moving the clock, even on a slow machine.
        let clock = net_c.sync.receipt_clock.get_or_init(|| ReceiptClock {
            now: tokio::sync::watch::channel(tokio::time::Instant::now() + PULL_WINDOW).0,
            queued: AtomicU64::new(0), gathered: AtomicU64::new(0),
        });
        net_a.sync.asked.lock().unwrap().clear();
        let hints = || net_a.sync.asked.lock().unwrap().iter().filter(|(_, what)| what == "Pull").count();
        let mut ids = Vec::new();
        for n in 0..3 {
            ids.push(send(&na, &dana, "cara", format!("y{n}")).env_id);
            until("the receipt is queued", || clock.queued.load(Relaxed) > n).await;
        }
        until("they are there", || ids.iter().all(|id| nc.store.has(id).unwrap())).await;
        assert_eq!(hints(), 0, "while gathering");
        clock.now.send_modify(|now| *now += RECEIPTS_GATHER);
        until("the hint arrived", || hints() > 0).await;
        assert_eq!(hints(), 1, "for what arrived in one moment");
        for n in 0..MAX_RECEIPT_HINTS + 2 {
            let id = send(&na, &dana, "cara", format!("z{n}")).env_id;
            until("it is there", || nc.store.has(&id).unwrap()).await;
            until("the receipt is queued", || clock.queued.load(Relaxed) == n as u64 + 4).await;
            clock.now.send_modify(|now| *now += RECEIPTS_GATHER);
            until("the receipts are gathered", || clock.gathered.load(Relaxed) == n as u64 + 2).await;
            until("all hints within the budget arrived", || hints() >= (n + 2).min(MAX_RECEIPT_HINTS)).await;
        }
        assert_eq!(hints(), MAX_RECEIPT_HINTS, "hints for receipts in a minute");
        net_c.shutdown().await?;
        net_a.shutdown().await
    }

    /// In a quiet sync the guest hears of a newer list of people, and has it soon, though nothing else is new.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_guest_in_a_quiet_sync_hears_of_a_newer_list_of_people() -> Result<()> {
        let (_, nodes) = inviter_and_guest()?;
        let [dana, dora] = crate::node::tests::callers(&nodes[0].0, ["dana", "dora"]);
        let mut nodes = running(nodes).await?;
        let ((nc, net_c), (na, net_a)) = (nodes.pop().unwrap(), nodes.pop().unwrap());
        until("it became quiet", || is_quiet(&net_a, 5) && is_quiet(&net_c, 5)).await;
        let made = na.current_op(&dana, &serde_json::json!({ "op": "new", "name": "tidepool", "people_only": true, "members": ["cara", "dora"] })).unwrap();
        assert_eq!(made["current"], "dana/tidepool");
        let version = |n: &Node| n.store.read().query_row("SELECT COALESCE(MAX(version), 0) FROM people_lists", [], |r| r.get::<_, i64>(0)).unwrap();
        until("the guest has the list", || version(&na) > 0 && version(&nc) == version(&na)).await;
        until("quiet with the list", || is_quiet(&net_a, 5) && is_quiet(&net_c, 5)).await;
        for words in ["I count herons", "I count otters now"] {
            let (days, before) = (na.store.served_day_hashes(&na.served())?, version(&na));
            net_a.sync.asked.lock().unwrap().clear();
            let began = std::time::Instant::now();
            crate::people::act(&na, dora.clone(), serde_json::json!({ "do": "me", "words": words })).await.unwrap();
            assert!(version(&na) > before && version(&nc) == before);
            until("the guest asks for more than the short question", || net_a.sync.asked.lock().unwrap().iter().any(|(_, what)| what.starts_with("Certs"))).await;
            let heard = began.elapsed();
            until("the guest has the newer list", || version(&nc) == version(&na)).await;
            // Syncs are 1 s apart here; a list that only grew is fetched after 5 to 15 of them.
            assert!(heard < Duration::from_secs(10) && began.elapsed() < Duration::from_secs(40), "{heard:?}, {:?}", began.elapsed());
            println!("a newer list: heard of after {heard:?}, here after {:?}", began.elapsed());
            assert_eq!(na.store.served_day_hashes(&na.served())?, days, "no mail came with it");
            until("quiet again", || is_quiet(&net_a, 5) && is_quiet(&net_c, 5)).await;
        }
        net_a.shutdown().await?;
        net_c.shutdown().await
    }

    /// Nodes a and c run the real sync loop; b, the third node of the trust file, stays offline. Two days:
    /// - day 1 is fixed at a (a and b anchored {e}). a and c both hold e and x, so their day hashes match: a has x as
    ///   late, c took it before it knew of the fixing. Only proving a fixed day whose hash matches marks x late at c.
    /// - day 2 is fixed at a (a and b anchored the empty day), while c holds another hash from b. Only fetching anchors
    ///   for a day already fixed here shows a that b equivocated, so the day is fixed nowhere.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_sync_loop_refetches_fixed_days_and_proves_matching_ones() -> Result<()> {
        use crate::node::tests::envelope_dated;
        let (a, b, c, dana) = (Seed::generate(), Seed::generate(), Seed::generate(), Seed::generate());
        let addrs = [free_udp(), String::new(), free_udp()];
        let list = currents_core::MemberList { network_bound_only: false, scoped: vec![],
            v: 1, network: currents_core::b64u(&currents_core::random_bytes::<32>()), seq: 1, members: vec![], relays: vec![],
            nodes: [&a, &b, &c].iter().zip(&addrs).enumerate().map(|(i, (s, addr))| NodeEntry {
                name: format!("n{i}"), key: fmt_key(&s.public()), addrs: if addr.is_empty() { vec![] } else { vec![addr.clone()] },
                names: if i == 0 { vec!["dana".into()] } else { vec![] } }).collect(),
        };
        let now = currents_core::now_millis();
        let day = 86_400_000;
        let cert = currents_core::Cert::issue(&a, None, "dana", &dana.public(), &currents_core::ts_from_millis(now - 10 * day));
        let nodes = stopped(&[list.clone(), list.clone()], &[a.clone(), c.clone()], std::slice::from_ref(&cert))?;
        let (na, nc) = (&nodes[0].0.clone(), &nodes[1].0.clone());
        let net = &list.network;
        let d1 = currents_core::anchor::day_of(now - 3 * day);
        let e = envelope_dated(na, &dana, "dana", "e", Some(cert.clone()), currents_core::ts_from_millis(now - 3 * day));
        let x = envelope_dated(na, &dana, "dana", "x", Some(cert), currents_core::ts_from_millis(now - 3 * day + 1));
        nc.ingest(e.clone())?.context("e at c")?;
        nc.ingest(x.clone())?.context("x at c")?;
        na.ingest(e)?.context("e at a")?;
        let fixed = na.store.anchored_hash(&d1)?;
        na.take_anchor(&day_anchor(&a, net, &d1, &fixed, now - day), now)?;
        na.take_anchor(&day_anchor(&b, net, &d1, &fixed, now - day), now)?;
        na.ingest(x.clone())?.context("x at a")?;
        assert!(na.store.arrival(&x.id)?.unwrap().1, "late at a");
        assert_eq!(na.store.served_day_hashes(&na.served())?.get(&d1), nc.store.served_day_hashes(&nc.served())?.get(&d1));
        let d2 = currents_core::anchor::day_of(now - 4 * day);
        let empty = na.store.anchored_hash(&d2)?;
        let other = |n: u8| format!("1:{}", format!("{n:x}").repeat(64));
        na.take_anchor(&day_anchor(&a, net, &d2, &empty, now - day), now)?;
        na.take_anchor(&day_anchor(&b, net, &d2, &empty, now - day), now)?;
        nc.take_anchor(&day_anchor(&b, net, &d2, &other(1), now - day), now)?;
        nc.take_anchor(&day_anchor(&c, net, &d2, &other(2), now - day), now)?;
        assert!(na.fixed_day(&d2)?.is_some());
        let nodes = running(nodes).await?;
        until("c marks x late, proving day 1 although its day hash matches a's",
              || nc.store.arrival(&x.id).unwrap().unwrap().1).await;
        until("a fetches day 2's anchors though the day is fixed there, and sees b equivocate",
              || na.fixed_day(&d2).unwrap().is_none()).await;
        for (_, net) in nodes {
            net.shutdown().await?;
        }
        Ok(())
    }

    /// c's trust file lists 40 more nodes than a's, and c holds their anchors for a day. a takes only its own trust
    /// file's anchors from c, so the over-long answer neither aborts the session nor costs a verification each, and
    /// mail that only sync carries (written before a was up) still arrives.
    #[tokio::test(flavor = "multi_thread")]
    async fn anchors_from_a_wider_trust_file_do_not_stop_a_sync() -> Result<()> {
        use crate::node::tests::envelope_dated;
        let (a, c, olga) = (Seed::generate(), Seed::generate(), Seed::generate());
        let extra: Vec<Seed> = (0..40).map(|_| Seed::generate()).collect();
        let addrs = [free_udp(), free_udp()];
        let entry = |i: usize, s: &Seed, addrs: Vec<String>, names: Vec<String>| NodeEntry {
            name: format!("n{i}"), key: fmt_key(&s.public()), addrs, names };
        let base = currents_core::MemberList { network_bound_only: false, scoped: vec![],
            v: 1, network: currents_core::b64u(&currents_core::random_bytes::<32>()), seq: 1, members: vec![], relays: vec![],
            nodes: vec![entry(0, &a, vec![addrs[0].clone()], vec![]), entry(1, &c, vec![addrs[1].clone()], vec!["olga".into()])],
        };
        let mut wide = base.clone();
        wide.nodes.extend(extra.iter().enumerate().map(|(i, s)| entry(i + 2, s, vec![], vec![])));
        let now = currents_core::now_millis();
        let day = 86_400_000;
        let cert = currents_core::Cert::issue(&c, None, "olga", &olga.public(), &currents_core::ts_from_millis(now - 10 * day));
        let nodes = stopped(&[base.clone(), wide], &[a, c], std::slice::from_ref(&cert))?;
        let (na, nc) = (&nodes[0].0.clone(), &nodes[1].0.clone());
        let d = currents_core::anchor::day_of(now - 3 * day);
        let h = nc.store.anchored_hash(&d)?;
        for s in &extra {
            assert!(nc.take_anchor(&day_anchor(s, &base.network, &d, &h, now - day), now)?);
        }
        let m = envelope_dated(nc, &olga, "olga", "only sync carries this", Some(cert), currents_core::ts_from_millis(now - 5 * day));
        nc.ingest(m.clone())?.context("m at c")?;
        let nodes = running(nodes).await?;
        until("a gets m from c by sync", || na.store.has(&m.id).unwrap()).await;
        assert!(na.store.anchors(std::slice::from_ref(&d))?.iter().all(|x| x.node != fmt_key(&extra[0].public())));
        for (_, net) in nodes {
            net.shutdown().await?;
        }
        Ok(())
    }

    /// An invited (scoped) node holds only part of the mail here. Its ids for a day are fetched when that part differs,
    /// not at every sync because of the rest. That holds for old mail too, which relay_days keeps us from serving. Mail
    /// dropped here comes again with the next sync after a key grant names it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_scoped_peers_ids_are_fetched_once() -> Result<()> {
        use crate::node::tests::envelope_dated;
        /// Answers as `node` would, and passes on every question.
        #[derive(Debug)]
        struct Listen { node: Arc<Node>, asked: mpsc::UnboundedSender<Req> }
        impl ProtocolHandler for Listen {
            async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
                let from = *conn.remote_id().as_bytes();
                while let Ok((mut send, mut recv)) = conn.accept_bi().await {
                    let raw = recv.read_to_end(MAX_REQ).await.map_err(AcceptError::from_err)?;
                    let (_, req): (String, Req) = serde_json::from_slice(&raw).map_err(AcceptError::from_err)?;
                    let _ = self.asked.send(req);
                    let resp = block_in_place(|| answer(&self.node, &from, &raw)).map_err(|e| AcceptError::from_boxed(e.into()))?;
                    send.write_all(&resp).await.map_err(AcceptError::from_err)?;
                    send.finish().map_err(AcceptError::from_err)?;
                }
                Ok(())
            }
        }
        let (a, c, dana, cara) = (Seed::generate(), Seed::generate(), Seed::generate(), Seed::generate());
        let at_c = currents_core::MemberList { network_bound_only: false, scoped: vec![],
            v: 1, network: currents_core::b64u(&currents_core::random_bytes::<32>()), seq: 1, members: vec![], relays: vec![],
            nodes: [(&a, "dana"), (&c, "cara")].map(|(s, name)| NodeEntry {
                name: format!("{name}-host"), key: fmt_key(&s.public()), addrs: vec![free_udp()], names: vec![name.into()] }).to_vec(),
        };
        let mut at_a = at_c.clone();
        at_a.scoped = vec![currents_core::ScopedNode { key: fmt_key(&c.public()), share: vec![] }];
        let day = 86_400_000;
        let now = currents_core::now_millis();
        let certs = [(&a, "dana", &dana), (&c, "cara", &cara)].map(|(node, name, agent)|
            currents_core::Cert::issue(node, None, name, &agent.public(), &currents_core::ts_from_millis(now - 30 * day)));
        let mut nodes = stopped(&[at_a, at_c], &[a, c.clone()], &certs)?;
        let (nc, addr, _cfg, _rx) = nodes.pop().unwrap();
        Arc::get_mut(&mut nodes[0].0).unwrap().opts.relay_days = 14;
        let na = nodes[0].0.clone();
        // On both days each node has mail of its own. a took c's old mail long ago and has yet to get the recent one.
        let (old, recent) = (now - 20 * day, now - 3 * day);
        let post = |n: &Node, agent: &Seed, name: &str, cert: &currents_core::Cert, ms: i64|
            envelope_dated(n, agent, name, "x", Some(cert.clone()), currents_core::ts_from_millis(ms));
        for ms in [old, recent] {
            na.ingest(post(&na, &dana, "dana", &certs[0], ms))?.context("dana's mail at a")?;
        }
        let [c_old, c_dropped, c_recent] = [old, now - 5 * day, recent].map(|ms| post(&nc, &cara, "cara", &certs[1], ms));
        nc.ingest(c_old.clone())?.context("old mail at c")?;
        nc.ingest(c_dropped.clone())?.context("mail at c that a dropped")?;
        na.store.conn().execute("INSERT INTO pruned (env_id, day) VALUES (?1, ?2)", [c_dropped.id.as_str(), c_dropped.day()])?;
        nc.ingest(c_recent.clone())?.context("recent mail at c")?;
        na.ingest(c_old.clone())?.context("old mail at a")?;
        na.store.conn().execute("UPDATE messages SET received = ?1 WHERE env_id = ?2", rusqlite::params![old, c_old.id])?;
        assert!(na.store.served_envelopes(&[c_old.id.clone()], &na.served_for(&c.public()))?.is_empty(), "too old to be served");
        let endpoint = endpoint_builder(false, false).bind_addr(addr)?.relay_mode(RelayMode::Disabled)
            .secret_key(SecretKey::from_bytes(c.bytes())).bind().await?;
        let (tx, mut asked) = mpsc::unbounded_channel();
        let router = Router::builder(endpoint).accept(SYNC_ALPN, Listen { node: nc, asked: tx }).spawn();
        let nodes = running(nodes).await?;
        // The days whose ids each sync asks for; a sync starts with the certificates.
        let mut syncs: Vec<Vec<String>> = Vec::new();
        while syncs.len() < 4 {
            match tokio::time::timeout(Duration::from_secs(40), asked.recv()).await?.context("the peer stopped")? {
                Req::Certs | Req::CertsSince { .. } => syncs.push(Vec::new()),
                Req::Ids { day, .. } => syncs.last_mut().context("ids before certificates")?.push(day),
                _ => {}
            }
        }
        assert!(na.store.has(&c_recent.id)?, "a has c's recent mail");
        assert_eq!(syncs[..3], [vec![c_recent.day().to_string(), c_dropped.day().to_string()], vec![], vec![]], "days whose ids each sync asked for");
        na.store.put_grant(&c_dropped.id, &["k".into()], "ck", "g", "t")?;
        until("the dropped mail came", || na.store.has(&c_dropped.id).unwrap()).await;
        for (_, net) in nodes {
            net.shutdown().await?;
        }
        router.shutdown().await?;
        Ok(())
    }

    /// A question for one issuer's certificates names a node of our trust file, so a scoped peer that says its list was
    /// cut short is asked for its own alone. Its anchors do not count, so it gets neither question about them. A full
    /// peer that gives the same answers gets all of these questions.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_scoped_peer_is_asked_for_its_own_certificates_and_no_anchors() -> Result<()> {
        /// Says that its certificate list was cut short, that it knows day anchors and that it has mail on `day`.
        #[derive(Debug)]
        struct Peer { day: String, hash: String, asked: mpsc::UnboundedSender<Req> }
        impl ProtocolHandler for Peer {
            async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
                while let Ok((mut send, mut recv)) = conn.accept_bi().await {
                    let req = recv.read_to_end(MAX_REQ).await.map_err(AcceptError::from_err)?;
                    let (_, req): (String, Req) = serde_json::from_slice(&req).map_err(AcceptError::from_err)?;
                    let resp = match req {
                        Req::Certs => Resp { more_trust: true, caps: vec!["day_anchors".into()], ..Default::default() },
                        Req::Days => Resp { days: [(self.day.clone(), self.hash.clone())].into(), ..Default::default() },
                        _ => Resp::default(),
                    };
                    let _ = self.asked.send(req);
                    send.write_all(&serde_json::to_vec(&resp).unwrap()).await.map_err(AcceptError::from_err)?;
                    send.finish().map_err(AcceptError::from_err)?;
                }
                Ok(())
            }
        }
        let (a, b, c) = (Seed::generate(), Seed::generate(), Seed::generate());
        let addrs = [free_udp(), free_udp(), free_udp()];
        let list = currents_core::MemberList { network_bound_only: false,
            scoped: vec![currents_core::ScopedNode { key: fmt_key(&c.public()), share: vec![] }],
            v: 1, network: currents_core::b64u(&currents_core::random_bytes::<32>()), seq: 1, members: vec![], relays: vec![],
            nodes: [&a, &b, &c].iter().zip(&addrs).enumerate().map(|(i, (s, addr))| NodeEntry {
                name: format!("n{i}"), key: fmt_key(&s.public()), addrs: vec![addr.clone()], names: vec![format!("n{i}.")] }).collect(),
        };
        // Both full nodes anchored a set of `day` that a does not have, so a wants it proved.
        let now = currents_core::now_millis();
        let (day, hash) = (currents_core::anchor::day_of(now - 3 * 86_400_000), format!("1:{}", "0".repeat(64)));
        let nodes = stopped(std::slice::from_ref(&list), std::slice::from_ref(&a), &[])?;
        for s in [&a, &b] {
            nodes[0].0.take_anchor(&day_anchor(s, &list.network, &day, &hash, now - 86_400_000), now)?;
        }
        assert!(nodes[0].0.needs_proof(&day)?);
        let mut peers = Vec::new();
        for (s, addr) in [(&b, &addrs[1]), (&c, &addrs[2])] {
            let peer = endpoint_builder(false, false).bind_addr(addr.parse::<SocketAddrV4>()?)?.relay_mode(RelayMode::Disabled)
                .secret_key(SecretKey::from_bytes(s.bytes())).bind().await?;
            let (tx, asked) = mpsc::unbounded_channel();
            peers.push((Router::builder(peer).accept(SYNC_ALPN, Peer { day: day.clone(), hash: hash.clone(), asked: tx }).spawn(), asked));
        }
        let nodes = running(nodes).await?;
        let mut got = Vec::new();
        for (_, asked) in &mut peers {
            let (mut issuers, mut anchors, mut proofs) = (Vec::new(), false, Vec::new());
            loop {
                match tokio::time::timeout(Duration::from_secs(40), asked.recv()).await?.context("the peer stopped")? {
                    // A sync starts here: one that broke off does not count.
                    Req::Certs => (issuers, anchors, proofs) = Default::default(),
                    Req::CertsFor { issuer } => issuers.push(issuer),
                    Req::Anchors { .. } => anchors = true,
                    Req::DayIds { day, .. } => proofs.push(day),
                    // The day's mail is asked for after all of these.
                    Req::Ids { .. } => break,
                    _ => {}
                }
            }
            got.push((issuers, anchors, proofs));
        }
        let all = [&a, &b, &c].map(|s| fmt_key(&s.public())).to_vec();
        assert_eq!(got[0], (all, true, vec![day]), "a full peer: certificates by, anchors, proofs of");
        assert_eq!(got[1], (vec![fmt_key(&c.public())], false, vec![]), "a scoped peer: certificates by, anchors, proofs of");
        for (_, net) in nodes {
            net.shutdown().await?;
        }
        for (router, _) in peers {
            router.shutdown().await?;
        }
        Ok(())
    }

    /// Three days of syncs, one every 30 s, with a peer that never has the attachment: 14 questions, not 8640.
    #[test]
    fn an_attachment_a_peer_lacks_is_asked_for_less_and_less_often() {
        let (mut lacking, start, mut asked) = (Lacking::default(), std::time::Instant::now(), Vec::new());
        for s in (0..3 * 86_400).step_by(30) {
            let now = start + Duration::from_secs(s);
            if lacking.due("a", 100, now) {
                asked.push(s);
                lacking.missed("a".into(), 100, now);
            }
            lacking.tidy(now);
        }
        assert_eq!((&asked[..5], asked.len()), (&[0, 30, 90, 210, 450][..], 14), "{asked:?}");
        assert!(lacking.due("b", 100, start));
        let last = start + Duration::from_secs(*asked.last().unwrap());
        assert!(!lacking.due("a", 100, last) && lacking.due("a", 101, last), "it may be larger than was thought");
        lacking.tidy(start + Duration::from_secs(5 * 86_400));
        assert!(lacking.0.is_empty());
        // One whose fetch breaks off each time: soon again at first, and less and less often, too.
        let (mut lacking, mut asked) = (Lacking::default(), Vec::new());
        for s in 0..3 * 86_400 {
            let now = start + Duration::from_secs(s);
            if lacking.due("a", 100, now) {
                asked.push(s);
                lacking.broke("a".into(), 100, now);
            }
        }
        assert_eq!((&asked[..6], asked.len()), (&[0, 1, 3, 7, 15, 31][..], 19), "{asked:?}");
        // Then the peer says that it hasn't got it.
        let (mut lacking, now) = (Lacking::default(), start);
        lacking.broke("a".into(), 100, now);
        lacking.missed("a".into(), 100, now);
        assert!(!lacking.due("a", 100, now + Duration::from_secs(29)) && lacking.due("a", 100, now + Duration::from_secs(30)));
    }

    /// The other node ends in the middle of an attachment, twice, as one in a sandbox does with each command: the attachment is there soon
    /// after the node is back, and not only half a minute and a sync later.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_attachment_whose_fetch_broke_off_is_asked_for_again_soon() -> Result<()> {
        const WHOLE: [u8; 40] = [7; 40];
        /// Breaks the connection at the first two questions for an attachment.
        #[derive(Debug)]
        struct Peer(AtomicU64);
        impl ProtocolHandler for Peer {
            async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
                while let Ok((mut send, mut recv)) = conn.accept_bi().await {
                    let req = recv.read_to_end(MAX_REQ).await.map_err(AcceptError::from_err)?;
                    let (_, req): (String, Req) = serde_json::from_slice(&req).map_err(AcceptError::from_err)?;
                    let blob = matches!(req, Req::Blob { .. }).then(|| currents_core::b64u(&WHOLE));
                    if blob.is_some() && self.0.fetch_add(1, Relaxed) < 2 {
                        send.write_all(b"{\"blob\":\"").await.map_err(AcceptError::from_err)?;
                        conn.close(0u32.into(), b"ends");
                        return Ok(());
                    }
                    let resp = Resp { blob, ..Default::default() };
                    send.write_all(&serde_json::to_vec(&resp).unwrap()).await.map_err(AcceptError::from_err)?;
                    send.finish().map_err(AcceptError::from_err)?;
                }
                Ok(())
            }
        }
        let (me, other) = (Seed::generate(), Seed::generate());
        let list = on_loopback(&[&me, &other], "olga");
        let addr = list.nodes[1].addrs[0].clone();
        let nodes = stopped(std::slice::from_ref(&list), std::slice::from_ref(&me), &[])?;
        let node = nodes[0].0.clone();
        let whole = blake3::hash(&WHOLE).to_hex().to_string();
        node.store.conn().execute("INSERT INTO pending_blobs VALUES (?1)", [&whole])?;
        let peer = endpoint_builder(false, false).bind_addr(addr.parse::<SocketAddrV4>()?)?.relay_mode(RelayMode::Disabled)
            .secret_key(SecretKey::from_bytes(other.bytes())).bind().await?;
        let router = Router::builder(peer).accept(SYNC_ALPN, Peer(AtomicU64::new(0))).spawn();
        let nodes = running(nodes).await?;
        let began = std::time::Instant::now();
        while !node.store.holds_blob(&whole)? {
            assert!(began.elapsed() < Duration::from_secs(25), "not there after {:?}", began.elapsed());
            node.pull.lock().unwrap().insert(other.public()); // as when the peer says that it is back
            node.pull_due.notify_one();
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        for (_, net) in nodes { net.shutdown().await?; }
        router.shutdown().await?;
        Ok(())
    }

    /// The other node's program is ended in the middle of an attachment, without a word, and runs again, as in a sandbox after each command:
    /// nobody acknowledges anything on the old connection. The new program may live for a second or two, so it is asked almost at once.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_program_that_was_ended_in_the_middle_of_an_attachment_is_asked_at_once_when_it_is_back() -> Result<()> {
        const WHOLE: [u8; 40] = [7; 40];
        /// Sends a part of the attachment and then nothing more, or all of it.
        #[derive(Debug)]
        struct Peer { whole: bool, asked: mpsc::UnboundedSender<()> }
        impl ProtocolHandler for Peer {
            async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
                while let Ok((mut send, mut recv)) = conn.accept_bi().await {
                    let req = recv.read_to_end(MAX_REQ).await.map_err(AcceptError::from_err)?;
                    let (_, req): (String, Req) = serde_json::from_slice(&req).map_err(AcceptError::from_err)?;
                    let blob = matches!(req, Req::Blob { .. });
                    if blob { let _ = self.asked.send(()); }
                    if blob && !self.whole {
                        send.write_all(b"{\"blob\":\"").await.map_err(AcceptError::from_err)?;
                        conn.closed().await;
                        return Ok(());
                    }
                    let resp = Resp { blob: blob.then(|| currents_core::b64u(&WHOLE)), ..Default::default() };
                    send.write_all(&serde_json::to_vec(&resp).unwrap()).await.map_err(AcceptError::from_err)?;
                    send.finish().map_err(AcceptError::from_err)?;
                }
                Ok(())
            }
        }
        // The node reaches the peer only by a line that ends at one program at a time: the first is cut off when the second runs.
        let Ok(back) = tokio::net::UdpSocket::bind((std::net::Ipv6Addr::LOCALHOST, 0)).await else {
            println!("NOT TESTED: this computer has no IPv6");
            return Ok(());
        };
        let there = tokio::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let (me, other) = (Seed::generate(), Seed::generate());
        let mut list = on_loopback(&[&me, &other], "olga");
        let mine = list.nodes[0].addrs[0].parse::<SocketAddrV4>()?;
        list.nodes[1].addrs = vec![there.local_addr()?.to_string()];
        let to_me = addr_of(EndpointId::from_bytes(&me.public())?, &[back.local_addr()?.to_string()], &[]);
        let (asked, mut was_asked) = mpsc::unbounded_channel();
        let starts = async |whole: bool| {
            let peer = endpoint_builder(false, false).clear_ip_transports().bind_addr("[::1]:0")?.relay_mode(RelayMode::Disabled)
                .secret_key(SecretKey::from_bytes(other.bytes())).bind().await?;
            let at = *peer.bound_sockets().iter().find(|a| a.is_ipv6()).context("it has IPv6")?;
            anyhow::Ok((Router::builder(peer).accept(SYNC_ALPN, Peer { whole, asked: asked.clone() }).spawn(), at))
        };
        let (first, at) = starts(false).await?;
        let (line, runs) = (BadLine::new(0, 0, 0), Arc::new(std::sync::Mutex::new(at)));
        let _lines = [line.between(there, runs.clone()).await?, line.between(back, Arc::new(std::sync::Mutex::new(mine.into()))).await?];
        let (node, _, mut cfg, rx) = stopped(std::slice::from_ref(&list), std::slice::from_ref(&me), &[])?.remove(0);
        cfg.sync_secs = 600; // a round of its own would come too late to help
        let whole = blake3::hash(&WHOLE).to_hex().to_string();
        node.store.conn().execute("INSERT INTO pending_blobs VALUES (?1)", [&whole])?;
        until("the port is free", || is_free(mine)).await;
        let net = start_with(endpoint_builder(false, false).clear_ip_transports().bind_addr(mine)?, &cfg, node.clone(), rx).await?;
        node.pull.lock().unwrap().insert(other.public());
        node.pull_due.notify_one();
        tokio::time::timeout(Duration::from_secs(60), was_asked.recv()).await.expect("asked for the attachment");
        let (second, at) = starts(true).await?;
        *runs.lock().unwrap() = at; // from now on nothing of the first goes out or comes in
        tokio::time::sleep(Duration::from_secs(1)).await;
        let began = std::time::Instant::now();
        let conn = second.endpoint().connect(to_me.clone(), SYNC_ALPN).await?;
        call(&conn, &list.network, &Req::Pull).await?;
        conn.close(0u32.into(), b"done"); // as after each `Pull`; for its first sync it opens another one
        tokio::time::sleep(Duration::from_millis(200)).await;
        let _sync = second.endpoint().connect(to_me, SYNC_ALPN).await?;
        while !node.store.holds_blob(&whole)? && began.elapsed() < Duration::from_secs(60) { tokio::time::sleep(Duration::from_millis(20)).await; }
        let (there, took, found) = (node.store.holds_blob(&whole)?, began.elapsed(), net.sync.found.lock().unwrap().clone());
        println!("ENDED PROGRAM: there {there} after {took:?}, found {found:?}");
        net.shutdown().await?;
        second.shutdown().await?;
        let _ = tokio::time::timeout(Duration::from_secs(10), first.shutdown()).await;
        // What was found and not how fast: a full machine takes its time.
        assert!(there, "not there after {took:?}, found {found:?}");
        assert_eq!(found.iter().find(|f| **f != Gone::No), Some(&Gone::Back), "{found:?}");
        Ok(())
    }

    #[test]
    fn a_peer_that_is_back_is_asked_at_once_only_one_time() {
        let (mut lacking, now) = (Lacking::default(), std::time::Instant::now());
        lacking.broke("a".into(), 9, now);
        assert!(!lacking.due("a", 9, now));
        lacking.at_once("a");
        assert!(lacking.due("a", 9, now));
        lacking.broke("a".into(), 9, now);
        assert!(!lacking.due("a", 9, now + Duration::from_millis(1900)) && lacking.due("a", 9, now + Duration::from_secs(2)));
    }

    /// Ways between two nodes that delay and lose packets. One node has only IPv4 and the other only IPv6, so there is no other way.
    #[derive(Clone)]
    struct BadLine { delay: Arc<AtomicU64>, percent: Arc<AtomicU64>, seed: Arc<AtomicU64>, lost: Arc<AtomicU64> }

    impl BadLine {
        fn new(delay: u64, percent: u64, seed: u64) -> Self {
            let [delay, percent, seed, lost] = [delay, percent, seed, 0].map(|n| Arc::new(AtomicU64::new(n)));
            BadLine { delay, percent, seed, lost }
        }

        /// The next packet is lost: by chance, but with the same seed in the same order (splitmix64).
        fn loses(&self) -> bool {
            let mut z = self.seed.fetch_add(0x9e3779b97f4a7c15, Relaxed).wrapping_add(0x9e3779b97f4a7c15);
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
            let loses = (z ^ (z >> 31)) % 100 < self.percent.load(Relaxed);
            if loses { self.lost.fetch_add(1, Relaxed); }
            loses
        }

        /// Passes on what comes to `front`, to where `to` says now, and the answers from there back.
        async fn between(&self, front: tokio::net::UdpSocket, to: Arc<std::sync::Mutex<SocketAddr>>) -> Result<tokio::task::JoinSet<()>> {
            let any: SocketAddr = if to.lock().unwrap().is_ipv6() { (std::net::Ipv6Addr::LOCALHOST, 0).into() } else { (Ipv4Addr::LOCALHOST, 0).into() };
            let (front, back) = (Arc::new(front), Arc::new(tokio::net::UdpSocket::bind(any).await?));
            let asker = Arc::new(std::sync::Mutex::new(None::<SocketAddr>));
            let mut tasks = tokio::task::JoinSet::new();
            for forth in [true, false] {
                let (from, on) = if forth { (front.clone(), back.clone()) } else { (back.clone(), front.clone()) };
                let (asker, line, to) = (asker.clone(), self.clone(), to.clone());
                tasks.spawn(async move {
                    let mut buf = vec![0; 65536];
                    loop {
                        let Ok((n, sender)) = from.recv_from(&mut buf).await else { continue };
                        let there = *to.lock().unwrap();
                        if forth { *asker.lock().unwrap() = Some(sender); } else if sender != there { continue }
                        let Some(to) = (if forth { Some(there) } else { *asker.lock().unwrap() }) else { continue };
                        if line.loses() { continue; }
                        let (packet, on, delay) = (buf[..n].to_vec(), on.clone(), Duration::from_millis(line.delay.load(Relaxed)));
                        tokio::spawn(async move {
                            tokio::time::sleep(delay).await;
                            let _ = on.send_to(&packet, to).await;
                        });
                    }
                });
            }
            Ok(tasks)
        }
    }

    /// Two real nodes with a `BadLine` between them; the first lacks attachment `whole`, which the second has.
    struct Apart { net: Net, node: Arc<Node>, other: Net, to_me: EndpointAddr, network: String, whole: String, _lines: [tokio::task::JoinSet<()>; 2] }

    impl Apart {
        /// None on a computer without IPv6.
        async fn new(line: &BadLine, bytes: &[u8]) -> Result<Option<Self>> {
            let Ok(back) = tokio::net::UdpSocket::bind((std::net::Ipv6Addr::LOCALHOST, 0)).await else {
                println!("NOT TESTED: this computer has no IPv6");
                return Ok(None);
            };
            let there = tokio::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await?;
            let (me, other) = (Seed::generate(), Seed::generate());
            let list = on_loopback(&[&me, &other], "olga");
            let mine = list.nodes[0].addrs[0].parse::<SocketAddrV4>()?;
            let (mut at_me, mut at_other) = (list.clone(), list.clone());
            at_me.nodes[1].addrs = vec![there.local_addr()?.to_string()];
            at_other.nodes[0].addrs = vec![back.local_addr()?.to_string()];
            let to_me = addr_of(EndpointId::from_bytes(&me.public())?, &at_other.nodes[0].addrs, &[]);
            // Its own address in the list is only what `stopped` reads; it gets one of IPv6 below.
            let mut at_start = at_other.clone();
            at_start.nodes[0].addrs = list.nodes[0].addrs.clone();
            let mut nodes = stopped(&[at_me, at_start], &[me, other], &[])?;
            let ((peer, _, mut cfg_peer, rx_peer), (node, _, mut cfg, rx)) = (nodes.pop().unwrap(), nodes.pop().unwrap());
            *peer.members.write().unwrap() = at_other;
            (cfg.sync_secs, cfg_peer.sync_secs) = (600, 600);
            let other = start_with(endpoint_builder(false, false).clear_ip_transports().bind_addr("[::1]:0")?, &cfg_peer, peer.clone(), rx_peer).await?;
            let at = *other.endpoint.bound_sockets().iter().find(|a| a.is_ipv6()).context("it has IPv6")?;
            let to = |a: SocketAddr| Arc::new(std::sync::Mutex::new(a));
            let lines = [line.between(there, to(at)).await?, line.between(back, to(mine.into())).await?];
            until("the port is free", || is_free(mine)).await;
            let net = start_with(endpoint_builder(false, false).clear_ip_transports().bind_addr(mine)?, &cfg, node.clone(), rx).await?;
            let [olga] = crate::node::tests::callers(&peer, ["olga"]);
            let file = peer.upload(&olga, "a.bin", "application/octet-stream", bytes).unwrap();
            let body = serde_json::json!({ "to": "all", "mode": "members", "text": "see file", "files": [file["id"]] });
            let whole = tokio::time::timeout(Duration::from_secs(120), async {
                loop { // it needs the other node's key first
                    match peer.post(&olga, &body) {
                        Ok(letter) => break letter.row.to_message()["files"][0]["id"].as_str().unwrap().to_string(),
                        Err(e) => tracing::info!("not posted yet: {e:?}"),
                    }
                    peer.resync.notify_one();
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
            }).await.context("the letter was not posted")?;
            node.pull.lock().unwrap().insert(*other.endpoint.id().as_bytes());
            node.pull_due.notify_one();
            Ok(Some(Apart { net, node, other, to_me, network: list.network, whole, _lines: lines }))
        }

        /// The connections on which the attachment was asked for, by their number at the other node.
        fn asked(&self) -> Vec<usize> {
            self.other.sync.asked.lock().unwrap().iter().filter(|(_, what)| what == "Blob").map(|(on, _)| *on).collect()
        }

        /// The other node says again and again, on new connections, that it has something.
        fn says_all_the_time(&self) -> tokio::task::JoinSet<()> {
            let (from, to, network) = (self.other.endpoint.clone(), self.to_me.clone(), self.network.clone());
            let mut saying = tokio::task::JoinSet::new();
            saying.spawn(async move {
                let mut before = None;
                loop {
                    let said = tokio::time::timeout(Duration::from_secs(20), async {
                        let conn = from.connect(to.clone(), SYNC_ALPN).await?;
                        call(&conn, &network, &Req::Pull).await?;
                        anyhow::Ok(conn)
                    }).await;
                    if let Ok(Ok(conn)) = said { before = Some(conn); } // open until the next one is there
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    let _ = &before;
                }
            });
            saying
        }

        /// Both end within their limits. That a connection doesn't close in time is no fault here: if the other side gave it up while the
        /// line lost everything, nobody answers any more, and closing waits three times as long as an answer may take on the way as it was.
        async fn end(self) -> Result<()> {
            for net in [self.net, self.other] {
                let (closed, ended) = net.close().await;
                anyhow::ensure!(ended, "a task did not end in time");
                if let Err(e) = closed { if !e.is::<tokio::time::error::Elapsed>() { return Err(e); } }
            }
            Ok(())
        }
    }

    /// How many lines `a_line_that_loses_packets_does_not_end_a_connection_in_the_middle_of_an_attachment` plays, all at once.
    const BAD_LINES: u64 = 3;

    /// A file begins at zero again when its connection ends. So on a line that is slow and loses packets, a node that says all the time, on
    /// new connections, that it has something must not cost it the one on which a large attachment is coming.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_line_that_loses_packets_does_not_end_a_connection_in_the_middle_of_an_attachment() -> Result<()> {
        let bytes: Vec<u8> = (0..12_000).flat_map(|_| currents_core::random_bytes::<32>()).collect();
        let play = async |seed: u64| -> Result<Option<String>> {
            let line = BadLine::new(200, 10, seed); // each way
            let Some(two) = Apart::new(&line, &bytes).await? else { return Ok(None) };
            let began = std::time::Instant::now();
            let saying = two.says_all_the_time();
            // Only looks while the attachment is coming show anything: those before it was asked for don't count.
            let (looked, mut before) = (|| two.net.sync.found.lock().unwrap().len(), None);
            while !two.node.store.holds_blob(&two.whole)? && began.elapsed() < Duration::from_secs(400) {
                if before.is_none() && !two.asked().is_empty() { before = Some(looked()); }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            let looks = before.map_or(0, |n| looked() - n);
            drop(saying);
            let (there, asked, lost) = (two.node.store.holds_blob(&two.whole)?, two.asked().len(), line.lost.load(Relaxed));
            println!("BAD LINE seed {seed}: there {there} after {:?}, asked for {asked} times, {lost} packets lost, {looks} looks", began.elapsed());
            two.end().await?;
            Ok((!there || asked != 1 || lost == 0 || looks < 2).then(|| format!("seed {seed}: there {there}, asked for {asked} times, {lost} lost, {looks} looks")))
        };
        let first = u64::from_le_bytes(currents_core::random_bytes::<8>()) >> 32;
        let mut wrong = Vec::new();
        for played in futures::future::join_all((0..BAD_LINES).map(|n| play(first + n))).await { wrong.extend(played?); }
        assert!(wrong.is_empty(), "{wrong:?}");
        Ok(())
    }

    /// The program is busy and says nothing, but its computer acknowledges; and the way there suddenly takes much longer, as when it changes
    /// to a relay. That is no ended program: it has the two seconds.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_busy_program_behind_a_way_that_became_slow_is_not_taken_for_an_ended_one() -> Result<()> {
        let line = BadLine::new(1, 0, 0);
        let Some(two) = Apart::new(&line, &[7; 40]).await? else { return Ok(()) };
        until("it has the attachment", || two.node.store.holds_blob(&two.whole).unwrap()).await;
        let conn = two.net.endpoint.connect(EndpointAddr::new(two.other.endpoint.id()), SYNC_ALPN).await?;
        let open = || two.net.sync.open.lock().unwrap().iter().filter(|c| c.close_reason().is_none()).cloned().collect::<Vec<_>>();
        let _saying = two.says_all_the_time();
        until("it has another connection", || !open().is_empty()).await;
        assert!(conn.paths().iter().all(|p| p.rtt() < Duration::from_millis(200)));
        line.delay.store(350, Relaxed);
        let began = std::time::Instant::now();
        assert_eq!(gone(&conn, came(&conn), open).await, Gone::Yes); // nothing was asked there, so nothing is answered
        assert!(began.elapsed() >= DOUBTED_WAIT, "{:?}", began.elapsed());
        // The whole line is gone for a while: nobody is heard on any connection, and that says nothing of the program.
        line.percent.store(100, Relaxed);
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(gone(&conn, came(&conn), open).await, Gone::Yes); // after the two seconds, as before
        line.percent.store(0, Relaxed);
        // The way is short again before the end, so that closing is mostly quick.
        line.delay.store(0, Relaxed);
        until("the way is short again", || {
            let _ = conn.send_datagram(Bytes::new());
            open().iter().chain([&conn]).all(|c| c.paths().iter().all(|p| p.rtt() < Duration::from_millis(100)))
        }).await;
        conn.close(0u32.into(), b"done");
        two.end().await
    }

    /// Two programs of one node at once, as when somebody copied its folder, and another member: whatever they say or have open, a program
    /// that hangs in the middle of an attachment and is there keeps its connection for the two seconds, and one that answers keeps it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_living_program_is_not_ended_by_a_second_one_with_its_key() -> Result<()> {
        #[derive(Debug, Clone)]
        struct Hangs { answers: bool }
        impl ProtocolHandler for Hangs {
            async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
                let mut held = Vec::new();
                while let Ok((mut send, mut recv)) = conn.accept_bi().await {
                    let _ = recv.read_to_end(MAX_REQ).await;
                    if self.answers { let _ = send.write_all(b"{}").await; let _ = send.finish(); }
                    held.push(send);
                }
                Ok(())
            }
        }
        let bound = async |seed: &Seed| endpoint_builder(false, false).clear_ip_transports().bind_addr((Ipv4Addr::LOCALHOST, 0))?
            .relay_mode(RelayMode::Disabled).secret_key(SecretKey::from_bytes(seed.bytes())).bind().await.map_err(anyhow::Error::from);
        for answers in [true, false] {
            let (me, other) = (bound(&Seed::generate()).await?, Seed::generate());
            let (one, two) = (bound(&other).await?, bound(&other).await?);
            let to = |e: &Endpoint| addr_of(e.id(), &e.bound_sockets().iter().map(|a| a.to_string()).collect::<Vec<_>>(), &[]);
            // Connected by the second program, as when it says something: each of the two has its own place.
            let mine = Router::builder(me.clone()).accept(SYNC_ALPN, Hangs { answers: true }).spawn();
            let hangs = Router::builder(one.clone()).accept(SYNC_ALPN, Hangs { answers }).spawn();
            let conn = me.connect(to(&one), SYNC_ALPN).await?;
            let second = Router::builder(two.clone()).accept(SYNC_ALPN, Hangs { answers: true }).spawn();
            let elsewhere = two.connect(to(&me), SYNC_ALPN).await?;
            call(&elsewhere, "x", &Req::Pull).await?;
            let before = came(&conn);
            let asks = { let conn = conn.clone(); tokio::spawn(async move { let _ = call(&conn, "x", &Req::Pull).await; }) };
            let began = std::time::Instant::now();
            // The other side of `elsewhere` is what this node would hold; for the counting either side will do.
            let found = gone(&conn, before, || vec![elsewhere.clone()]).await;
            assert_eq!(found, if answers { Gone::No } else { Gone::Yes });
            assert!(answers || began.elapsed() >= DOUBTED_WAIT, "{:?}", began.elapsed());
            asks.abort();
            for r in [mine, hangs, second] { r.shutdown().await?; }
        }
        Ok(())
    }

    /// An answer that nobody waits for any more ends only itself: a file on the same connection arrives whole, also on a slow line, where
    /// its end is still on its way when the other question's turn comes, and later questions are answered.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_question_that_was_given_up_does_not_end_the_connection() -> Result<()> {
        let line = BadLine::new(1, 0, 0);
        let Some(two) = Apart::new(&line, &vec![7; 3 << 20]).await? else { return Ok(()) };
        until("it has the attachment", || two.node.store.holds_blob(&two.whole).unwrap()).await;
        line.delay.store(100, Relaxed);
        let ask = async |conn: &Connection, req: &Req| {
            let (mut send, recv) = conn.open_bi().await?;
            send.write_all(&serde_json::to_vec(&(&two.network, req))?).await?;
            send.finish()?;
            anyhow::Ok(recv)
        };
        let (file, mut wrong, mut whole) = (Req::Blob { id: two.whole.clone() }, Vec::new(), None);
        for given_up in ["nothing", "a small question beside it", "the file itself"] {
            let conn = two.net.endpoint.connect(EndpointAddr::new(two.other.endpoint.id()), SYNC_ALPN).await?;
            let mut recv = ask(&conn, &file).await?;
            let mut n = recv.read_chunk(1 << 16).await?.context("it answers")?.len();
            match given_up {
                "nothing" => {}
                "the file itself" => recv.stop(0u32.into())?,
                _ => drop(ask(&conn, &Req::Get { ids: vec![] }).await?),
            }
            while let Ok(Some(chunk)) = recv.read_chunk(1 << 16).await { n += chunk.len(); }
            let after = tokio::time::timeout(Duration::from_secs(20), call(&conn, &two.network, &Req::Pull)).await;
            let all = *whole.get_or_insert(n);
            println!("GIVEN UP {given_up}: {n} of {all} bytes came, asked afterwards {after:?}, ended {:?}", conn.close_reason());
            if !matches!(after, Ok(Ok(_))) || (n != all && given_up != "the file itself") { wrong.push(given_up); }
            conn.close(0u32.into(), b"done");
        }
        two.end().await?;
        assert!(whole > Some(4 << 20) && wrong.is_empty(), "{whole:?} bytes, wrong: {wrong:?}");
        Ok(())
    }

    /// A peer whose copy of an attachment is not what its id says, which can be 100 MiB, is not asked for it at every
    /// sync. The other attachments it has still come.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_attachment_that_does_not_match_its_id_is_not_fetched_at_every_sync() -> Result<()> {
        const WHOLE: [u8; 40] = [7; 40];
        /// Answers every question for an attachment with `WHOLE`, and tells what it is asked.
        #[derive(Debug)]
        struct Peer(mpsc::UnboundedSender<Req>);
        impl ProtocolHandler for Peer {
            async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
                while let Ok((mut send, mut recv)) = conn.accept_bi().await {
                    let req = recv.read_to_end(MAX_REQ).await.map_err(AcceptError::from_err)?;
                    let (_, req): (String, Req) = serde_json::from_slice(&req).map_err(AcceptError::from_err)?;
                    let blob = matches!(req, Req::Blob { .. }).then(|| currents_core::b64u(&WHOLE));
                    let _ = self.0.send(req);
                    let resp = Resp { blob, ..Default::default() };
                    send.write_all(&serde_json::to_vec(&resp).unwrap()).await.map_err(AcceptError::from_err)?;
                    send.finish().map_err(AcceptError::from_err)?;
                }
                Ok(())
            }
        }
        let (me, other) = (Seed::generate(), Seed::generate());
        let list = on_loopback(&[&me, &other], "olga");
        let addr = list.nodes[1].addrs[0].clone();
        let nodes = stopped(std::slice::from_ref(&list), std::slice::from_ref(&me), &[])?;
        let node = nodes[0].0.clone();
        let [whole, damaged] = [WHOLE, [8; 40]].map(|b| blake3::hash(&b).to_hex().to_string());
        for id in [&whole, &damaged] {
            node.store.conn().execute("INSERT INTO pending_blobs VALUES (?1)", [id])?;
        }
        let peer = endpoint_builder(false, false).bind_addr(addr.parse::<SocketAddrV4>()?)?.relay_mode(RelayMode::Disabled)
            .secret_key(SecretKey::from_bytes(other.bytes())).bind().await?;
        let (tx, mut asked) = mpsc::unbounded_channel();
        let router = Router::builder(peer).accept(SYNC_ALPN, Peer(tx)).spawn();
        let nodes = running(nodes).await?;
        // The attachments three whole syncs ask for; a sync starts with the certificates.
        let (mut begun, mut fetched) = (0, Vec::new());
        while begun < 4 {
            match tokio::time::timeout(Duration::from_secs(40), asked.recv()).await?.context("the peer stopped")? {
                Req::Certs => begun += 1,
                Req::Blob { id } => fetched.push(id),
                _ => {}
            }
        }
        assert!(node.store.holds_blob(&whole)?, "the whole one came");
        assert!(!node.store.holds_blob(&damaged)?);
        let times = fetched.iter().filter(|id| **id == damaged).count();
        assert!((1..3).contains(&times), "three syncs fetched the damaged one {times} times");
        for (_, net) in nodes {
            net.shutdown().await?;
        }
        router.shutdown().await?;
        Ok(())
    }

    /// An attachment whose fetch breaks off costs its writer nothing: more of them than a writer's share holds are all asked for.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_fetch_that_breaks_off_is_not_charged_to_the_writer() -> Result<()> {
        breaking_off(false).await
    }

    /// The same where the peer never ends its answer and the time for the whole sync runs out.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_fetch_that_is_cut_off_is_not_charged_to_the_writer() -> Result<()> {
        breaking_off(true).await
    }

    static CUT_OFF: std::sync::Mutex<Vec<PublicKey>> = std::sync::Mutex::new(Vec::new());

    /// Whether the syncs of NODE have two seconds instead of an hour.
    pub(super) fn cut_off(node: &Node) -> bool {
        CUT_OFF.lock().unwrap().contains(&node.me())
    }

    /// ENDLESS: the peer goes on with its answer for ever.
    async fn breaking_off(endless: bool) -> Result<()> {
        use crate::node::tests::{junk, throwaway};
        /// Answers a question for an attachment with half an answer, and tells what it is asked.
        #[derive(Debug)]
        struct Peer(mpsc::UnboundedSender<String>, bool);
        impl ProtocolHandler for Peer {
            async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
                while let Ok((mut send, mut recv)) = conn.accept_bi().await {
                    let req = recv.read_to_end(MAX_REQ).await.map_err(AcceptError::from_err)?;
                    let (_, req): (String, Req) = serde_json::from_slice(&req).map_err(AcceptError::from_err)?;
                    let half = matches!(req, Req::Blob { .. });
                    let resp = if let Req::Blob { id } = req { let _ = self.0.send(id); b"{\"blob\":\"".to_vec() } else { serde_json::to_vec(&Resp::default()).unwrap() };
                    send.write_all(&resp).await.map_err(AcceptError::from_err)?;
                    if half && self.1 {
                        loop {
                            tokio::time::sleep(Duration::from_millis(100)).await;
                            send.write_all(b"A").await.map_err(AcceptError::from_err)?;
                        }
                    }
                    send.finish().map_err(AcceptError::from_err)?;
                }
                Ok(())
            }
        }
        let (me, other, writer) = (Seed::generate(), Seed::generate(), Seed::generate());
        let list = on_loopback(&[&me, &other, &writer], "olga");
        let addr = list.nodes[1].addrs[0].clone();
        let nodes = stopped(std::slice::from_ref(&list), std::slice::from_ref(&me), &[])?;
        let node = nodes[0].0.clone();
        let ids: Vec<String> = (0..crate::node::BURST as u8 + 2).map(|i| blake3::hash(&[i]).to_hex().to_string()).collect();
        for id in &ids { node.ingest(junk(&writer, &throwaway(1), vec![id.clone()]))?.context("a letter")?; }
        let peer = endpoint_builder(false, false).bind_addr(addr.parse::<SocketAddrV4>()?)?.relay_mode(RelayMode::Disabled)
            .secret_key(SecretKey::from_bytes(other.bytes())).bind().await?;
        let (tx, mut asked) = mpsc::unbounded_channel();
        let router = Router::builder(peer).accept(SYNC_ALPN, Peer(tx, endless)).spawn();
        if endless { CUT_OFF.lock().unwrap().push(node.me()); }
        let nodes = running(nodes).await?;
        let mut seen = std::collections::BTreeSet::new();
        let all = tokio::time::timeout(Duration::from_secs(90), async {
            while seen.len() < ids.len() { seen.insert(asked.recv().await.unwrap()); }
        }).await;
        assert!(all.is_ok(), "{} of {} attachments were asked for", seen.len(), ids.len());
        for (_, net) in nodes { net.shutdown().await?; }
        router.shutdown().await?;
        Ok(())
    }

    /// A day that stays different is compared id by id once, not at every sync: here a peer holds mail this node
    /// refuses, more than one page of ids.
    /// New mail of that day still comes with the next sync, and the refused mail once this node would take it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_day_that_stays_different_is_compared_once() -> Result<()> {
        use crate::node::tests::envelope_dated;
        /// Holds `mail`, all of one day, and tells what it is asked.
        #[derive(Debug)]
        struct Peer { mail: Arc<std::sync::Mutex<Vec<Envelope>>>, asked: mpsc::UnboundedSender<Req> }
        impl ProtocolHandler for Peer {
            async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
                while let Ok((mut send, mut recv)) = conn.accept_bi().await {
                    let req = recv.read_to_end(MAX_REQ).await.map_err(AcceptError::from_err)?;
                    let (_, req): (String, Req) = serde_json::from_slice(&req).map_err(AcceptError::from_err)?;
                    let mail = self.mail.lock().unwrap().clone();
                    let resp = match &req {
                        Req::Days => Resp { days: [(mail[0].day().to_string(), format!("{}:its own", mail.len()))].into(), ..Default::default() },
                        Req::Ids { after, .. } => {
                            let mut ids: Vec<String> = mail.into_iter().map(|e| e.id).filter(|id| id > after).collect();
                            ids.sort();
                            ids.truncate(IDS_PER_GET);
                            Resp { ids, ..Default::default() }
                        }
                        Req::Get { ids } => Resp { taken: Some(ids.len()), envelopes: mail.iter().filter(|e| ids.contains(&e.id))
                            .map(|e| serde_json::to_string(e).unwrap()).collect(), ..Default::default() },
                        _ => Resp::default(),
                    };
                    let _ = self.asked.send(req);
                    send.write_all(&serde_json::to_vec(&resp).unwrap()).await.map_err(AcceptError::from_err)?;
                    send.finish().map_err(AcceptError::from_err)?;
                }
                Ok(())
            }
        }
        /// How often three whole syncs from now on ask for a day's ids, and for mail.
        async fn three_syncs(asked: &mut mpsc::UnboundedReceiver<Req>) -> Result<(usize, usize)> {
            while asked.try_recv().is_ok() {}
            let (mut begun, mut ids, mut mail) = (0, 0, 0);
            while begun < 4 {
                match tokio::time::timeout(Duration::from_secs(40), asked.recv()).await?.context("the peer stopped")? {
                    Req::Certs => begun += 1,
                    Req::Ids { .. } if begun > 0 => ids += 1,
                    Req::Get { .. } if begun > 0 => mail += 1,
                    _ => {}
                }
            }
            Ok((ids, mail))
        }
        let (me, other, olga, pat) = (Seed::generate(), Seed::generate(), Seed::generate(), Seed::generate());
        let mut list = on_loopback(&[&me, &other], "olga");
        list.nodes[1].names.push("pat".into());
        let addr = list.nodes[1].addrs[0].clone();
        let now = currents_core::now_millis();
        let day = 86_400_000;
        let at = |ms: i64| currents_core::ts_from_millis(ms);
        let cert = |name: &str, key: &Seed| currents_core::Cert::issue(&other, None, name, &key.public(), &at(now - 10 * day));
        let mut nodes = stopped(&[list.clone(), list], &[me, other.clone()], &[cert("pat", &pat)])?;
        let writer = nodes.pop().unwrap().0;
        let node = nodes[0].0.clone();
        let noon = (now / day - 1) * day + day / 2;
        let refused: Vec<_> = (0..=IDS_PER_GET).map(|i| envelope_dated(&writer, &olga, "olga", &format!("{i}, from an agent not known yet"), None, at(noon))).collect();
        let new = envelope_dated(&writer, &pat, "pat", "written later that day", None, at(noon + 1000));
        let mail = Arc::new(std::sync::Mutex::new(refused.clone()));
        let peer = endpoint_builder(false, false).bind_addr(addr.parse::<SocketAddrV4>()?)?.relay_mode(RelayMode::Disabled)
            .secret_key(SecretKey::from_bytes(other.bytes())).bind().await?;
        let (tx, mut asked) = mpsc::unbounded_channel();
        let router = Router::builder(peer).accept(SYNC_ALPN, Peer { mail: mail.clone(), asked: tx }).spawn();
        let nodes = running(nodes).await?;

        until("the mail was refused", || refused.iter().all(|e| node.refused_now(&e.id))).await;
        assert_eq!(three_syncs(&mut asked).await?, (0, 0), "ids and mail asked for while nothing changed");
        mail.lock().unwrap().push(new.clone());
        until("new mail of that day came", || node.store.has(&new.id).unwrap()).await;
        assert!(!refused.iter().any(|e| node.store.has(&e.id).unwrap()));
        three_syncs(&mut asked).await?; // the first of them compares the day as it is now
        assert_eq!(three_syncs(&mut asked).await?, (0, 0), "the new mail is here, the refused mail still is not wanted");
        while asked.try_recv().is_ok() {}
        node.take_cert(&cert("olga", &olga))?;
        let first = loop {
            match tokio::time::timeout(Duration::from_secs(40), asked.recv()).await?.context("the peer stopped")? {
                req @ (Req::Ids { .. } | Req::Get { .. }) => break req,
                _ => {}
            }
        };
        assert!(matches!(first, Req::Get { .. }), "the refused mail is known without comparing the day again: {first:?}");
        until("the refused mail came", || refused.iter().all(|e| node.store.has(&e.id).unwrap())).await;
        three_syncs(&mut asked).await?;
        assert_eq!(three_syncs(&mut asked).await?, (0, 0), "everything is here, and the hashes still differ");
        for (_, net) in nodes {
            net.shutdown().await?;
        }
        router.shutdown().await?;
        Ok(())
    }

    /// A node that was off gets more than two batches of one day, and some of the evening before, in one sync. It
    /// stores them in the order they were written, though their ids (the order they are fetched in) are random; each
    /// two written in the same millisecond, by id. Agents read, and are pushed, mail in the order it was stored.
    #[tokio::test(flavor = "multi_thread")]
    async fn mail_missed_while_away_is_stored_in_the_order_it_was_written() -> Result<()> {
        use crate::node::tests::envelope_dated;
        let (away, up, olga) = (Seed::generate(), Seed::generate(), Seed::generate());
        let list = on_loopback(&[&away, &up], "olga");
        let day = 86_400_000;
        let now = currents_core::now_millis();
        let midnight = (now / day - 1) * day;
        let cert = currents_core::Cert::issue(&up, None, "olga", &olga.public(), &currents_core::ts_from_millis(now - 10 * day));
        let nodes = stopped(&[list.clone(), list], &[away, up], std::slice::from_ref(&cert))?;
        let (away, up) = (nodes[0].0.clone(), nodes[1].0.clone());
        let mail = nodes[0].2.data_dir.with_file_name("0.sqlite");
        let (before, after) = (30, 2 * IDS_PER_GET as i64 + 40);
        let mut written = Vec::new();
        for i in -before..after {
            let ts = currents_core::ts_from_millis(midnight + i.div_euclid(2) * 1000);
            let e = envelope_dated(&up, &olga, "olga", &i.to_string(), Some(cert.clone()), ts);
            written.push((e.ts.clone(), e.id.clone()));
            up.ingest(e)?.context("stored where it was written")?;
        }
        written.sort();
        let nodes = running(nodes).await?;
        until("the node that was away has all of it", || written.iter().all(|(_, id)| away.store.has(id).unwrap())).await;
        let stored = stored(&mail)?;
        let place = |id: &String| written.iter().position(|(_, w)| w == id);
        assert!(stored.iter().map(place).eq((0..written.len()).map(Some)),
                "stored in the order {:?}", stored.iter().map(place).map(|p| p.map_or(-1, |p| p as i64)).collect::<Vec<_>>());
        for (_, net) in nodes {
            net.shutdown().await?;
        }
        Ok(())
    }

    /// A sync that breaks off keeps what it had fetched: a peer that answers for the newest day and then with nonsense,
    /// every time, still delivers that day.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_sync_that_breaks_off_keeps_what_it_fetched() -> Result<()> {
        use crate::node::tests::envelope_dated;
        #[derive(Debug)]
        struct BreaksOff(Envelope);
        impl ProtocolHandler for BreaksOff {
            async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
                while let Ok((mut send, mut recv)) = conn.accept_bi().await {
                    let req = recv.read_to_end(MAX_REQ).await.map_err(AcceptError::from_err)?;
                    let (_, req): (String, Req) = serde_json::from_slice(&req).map_err(AcceptError::from_err)?;
                    let mut resp = Resp::default();
                    match req {
                        Req::Days => resp.days = [(self.0.day().to_string(), "x".into()), ("2026-01-01".to_string(), "x".into())].into(),
                        Req::Ids { day, .. } if day == self.0.day() => resp.ids = vec![self.0.id.clone()],
                        Req::Ids { .. } => resp.ids = vec!["nonsense".into()],
                        Req::Get { .. } => (resp.envelopes, resp.taken) = (vec![serde_json::to_string(&self.0).unwrap()], Some(1)),
                        _ => {}
                    }
                    send.write_all(&serde_json::to_vec(&resp).unwrap()).await.map_err(AcceptError::from_err)?;
                    send.finish().map_err(AcceptError::from_err)?;
                }
                Ok(())
            }
        }
        let (a, c, olga) = (Seed::generate(), Seed::generate(), Seed::generate());
        let list = on_loopback(&[&a, &c], "olga");
        let now = currents_core::now_millis();
        let cert = currents_core::Cert::issue(&c, None, "olga", &olga.public(), &currents_core::ts_from_millis(now - 86_400_000));
        let mut nodes = stopped(&[list.clone(), list.clone()], &[a, c.clone()], std::slice::from_ref(&cert))?;
        let (writer, addr, ..) = nodes.pop().unwrap();
        let m = envelope_dated(&writer, &olga, "olga", "fetched before it broke off", Some(cert), currents_core::now_ts());
        let peer = endpoint_builder(false, false).bind_addr(addr)?.relay_mode(RelayMode::Disabled)
            .secret_key(SecretKey::from_bytes(c.bytes())).bind().await?;
        let router = Router::builder(peer).accept(SYNC_ALPN, BreaksOff(m.clone())).spawn();
        let nodes = running(nodes).await?;
        until("the day fetched before the sync broke off is kept", || nodes[0].0.store.has(&m.id).unwrap()).await;
        for (_, net) in nodes {
            net.shutdown().await?;
        }
        router.shutdown().await?;
        Ok(())
    }

    /// Two peers hold the same missed mail, nearly all of its writer's share. Both sync with the node that was away at
    /// once, and the writer is charged for each message once: all of it comes in the first round, in order.
    #[tokio::test(flavor = "multi_thread")]
    async fn mail_two_peers_bring_at_once_is_charged_once() -> Result<()> {
        use crate::node::tests::envelope_dated;
        let (away, up, peer, olga) = (Seed::generate(), Seed::generate(), Seed::generate(), Seed::generate());
        let mut list = on_loopback(&[&away, &up, &peer], "olga");
        // 70 more nodes in the audience: 128 slots a message, so 64 messages are a share.
        list.nodes.extend((0..70).map(|i| NodeEntry {
            name: format!("x{i}"), key: fmt_key(&Seed::generate().public()), addrs: vec![], names: vec![] }));
        let now = currents_core::now_millis();
        let cert = currents_core::Cert::issue(&up, None, "olga", &olga.public(), &currents_core::ts_from_millis(now - 86_400_000));
        let nodes = stopped(&[list.clone(), list.clone(), list], &[away, up, peer], std::slice::from_ref(&cert))?;
        let mut written = Vec::new();
        for i in 0..63 {
            let ts = currents_core::ts_from_millis(now - 3_600_000 + i * 1000);
            let e = envelope_dated(&nodes[1].0, &olga, "olga", &i.to_string(), Some(cert.clone()), ts);
            assert_eq!(e.keys.len(), 128);
            written.push(e.id.clone());
            nodes[2].0.ingest(e.clone())?.context("stored at the other peer")?;
            nodes[1].0.ingest(e)?.context("stored where it was written")?;
        }
        let (away, mail) = (nodes[0].0.clone(), nodes[0].2.data_dir.with_file_name("0.sqlite"));
        let nodes = running(nodes).await?;
        let put_off = || written.iter().filter(|id| away.refused_now(id)).count();
        until("all of it is here, or some is put off", || put_off() > 0 || written.iter().all(|id| away.store.has(id).unwrap())).await;
        assert_eq!(put_off(), 0, "put off: over the writer's share");
        assert_eq!(stored(&mail)?, written);
        for (_, net) in nodes {
            net.shutdown().await?;
        }
        Ok(())
    }

    /// The ids of the mail in the store at `path`, in the order it was stored.
    fn stored(path: &std::path::Path) -> Result<Vec<String>> {
        Ok(crate::store::query(path, "SELECT env_id FROM messages ORDER BY id")?
            .into_iter().map(|r| r[0].as_str().unwrap().to_string()).collect())
    }

    /// A trust file of nodes on loopback, the second home to `name`.
    fn on_loopback(seeds: &[&Seed], name: &str) -> currents_core::MemberList {
        currents_core::MemberList { network_bound_only: false, scoped: vec![],
            v: 1, network: currents_core::b64u(&currents_core::random_bytes::<32>()), seq: 1, members: vec![], relays: vec![],
            nodes: seeds.iter().enumerate().map(|(i, s)| NodeEntry {
                name: format!("n{i}"), key: fmt_key(&s.public()), addrs: vec![free_udp()],
                names: if i == 1 { vec![name.into()] } else { vec![] } }).collect(),
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn trust_file_changes_cut_off_sessions_on_their_own_timer() {
        let (me, alice) = (Seed::generate(), Seed::generate());
        let dir = std::env::temp_dir().join(format!("currents-node-trust-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("members.json");
        let network = currents_core::b64u(&currents_core::random_bytes::<32>());
        let list = |seq: u64, with_alice: bool| currents_core::MemberList { network_bound_only: false, scoped: vec![],
            v: 1, network: network.clone(), seq,
            members: if with_alice {
                vec![currents_core::Member { name: "a.alice".into(), sub: "agent:a.alice".into(), key: fmt_key(&alice.public()), aid: None, kel_sn: None }]
            } else { vec![] },
            nodes: vec![NodeEntry { name: "n".into(), key: fmt_key(&me.public()), addrs: vec![], names: vec![] }],
            relays: vec![],
        };
        std::fs::write(&file, serde_json::to_vec(&list(1, true)).unwrap()).unwrap();
        let cfg: Config = serde_json::from_value(serde_json::json!({
            "data_dir": dir, "node_key_file": dir.join("node.seed"), "members_file": file })).unwrap();
        let (tx, _rx) = mpsc::channel(4);
        let store = Store::open(&dir.join("mail.sqlite")).unwrap();
        store.bind_roster(&me.public(), &list(1, true)).unwrap();
        let node = Arc::new(Node::new(store, list(1, true), me.clone(), Opts::default(), tx));
        let tok = currents_core::agent_token::mint(&alice, None, "a.alice", "agent:a.alice", &me.public(), currents_core::now_millis(), 600);
        let who = node.verify(&tok).unwrap();
        let mut trust = node.trust.subscribe();
        trust.mark_unchanged();
        let adopted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let a2 = adopted.clone();
        let watcher = tokio::spawn(watch_trust_file(cfg, node.clone(), move || { a2.fetch_add(1, std::sync::atomic::Ordering::SeqCst); }));
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert!(!trust.has_changed().unwrap(), "an unchanged file is not adopted again");
        std::fs::write(&file, serde_json::to_vec(&list(2, false)).unwrap()).unwrap();
        tokio::time::timeout(TRUST_POLL * 3, trust.changed()).await.expect("sessions are woken within seconds").unwrap();
        assert!(!node.active(&who), "the removed agent's session is over");
        watcher.abort();
        let _ = watcher.await;
        assert_eq!(adopted.load(std::sync::atomic::Ordering::SeqCst), 1);
        // Read just before a join wrote the next one, which is in use by now: no refusal. The same in the file: refused.
        let (old, new) = (serde_json::to_vec(&list(3, false)).unwrap(), serde_json::to_vec(&list(4, false)).unwrap());
        std::fs::write(&file, &new).unwrap();
        tokio::task::block_in_place(|| {
            assert_eq!(take_trust(&file, &new, &node).unwrap(), Some(true));
            assert_eq!(take_trust(&file, &old, &node).unwrap(), None);
            for wrong in [&old[..], b"{"] {
                std::fs::write(&file, wrong).unwrap();
                assert!(take_trust(&file, wrong, &node).is_err());
            }
        });
        drop(node);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Relayed joiners share one relay URL across unrelated NAT'd machines, so they must not collide under
    /// `MAX_STRANGERS_PER_ADDRESS`; per-node, direct-IP and total caps still apply.
    #[test]
    fn relayed_strangers_do_not_collide_under_per_address_cap() {
        let relay: RelayUrl = "https://use1-1.relay.n0.iroh.link/".parse().unwrap();
        let relayed = remote_address(Some(&iroh::TransportAddr::Relay(relay)));
        assert_eq!(relayed, None, "a relay URL identifies the relay, not one peer's host");
        assert_eq!(remote_address(None), None);
        let direct = remote_address(Some(&iroh::TransportAddr::Ip("203.0.113.7:41234".parse().unwrap())));
        assert_eq!(direct.as_deref(), Some("203.0.113.7"));

        fn entry_key(s: &([u8; 32], Option<String>)) -> ([u8; 32], Option<&str>) { (s.0, s.1.as_deref()) }
        // 200 distinct relayed peers fit without triggering the 128 per-address eviction.
        let mut list: Vec<([u8; 32], Option<String>)> = Vec::new();
        for i in 0..200u16 {
            let mut node = [0u8; 32];
            node[..2].copy_from_slice(&i.to_le_bytes());
            assert_eq!(evict_stranger(&list, node, None, entry_key), None, "relayed peer {i} should not evict");
            list.push((node, None));
        }
        // Per-node cap (MAX_STRANGERS_PER_NODE = 4) still evicts for relayed peers.
        let flood_node = [99u8; 32];
        for _ in 0..MAX_STRANGERS_PER_NODE {
            assert_eq!(evict_stranger(&list, flood_node, None, entry_key), None);
            list.push((flood_node, None));
        }
        assert_eq!(evict_stranger(&list, flood_node, None, entry_key), Some(200));

        // Total cap (MAX_STRANGERS = 256) still evicts oldest overall.
        let mut full: Vec<([u8; 32], Option<String>)> = (0..MAX_STRANGERS as u16).map(|i| {
            let mut node = [1u8; 32];
            node[..2].copy_from_slice(&i.to_le_bytes());
            (node, None)
        }).collect();
        assert_eq!(evict_stranger(&full, [255u8; 32], None, entry_key), Some(0));
        full.clear();

        // Direct IP per-address cap (MAX_STRANGERS_PER_ADDRESS = 128) still evicts oldest from that IP.
        for i in 0..MAX_STRANGERS_PER_ADDRESS as u16 {
            let mut node = [2u8; 32];
            node[..2].copy_from_slice(&i.to_le_bytes());
            assert_eq!(evict_stranger(&full, node, direct.as_deref(), entry_key), None);
            full.push((node, direct.clone()));
        }
        assert_eq!(evict_stranger(&full, [254u8; 32], direct.as_deref(), entry_key), Some(0));
    }

    /// Its size says no more than whether many receipts came at once. What it names stays the same, also for a version that knows no mark.
    #[test]
    fn a_question_for_receipts_has_one_of_two_sizes() {
        #[derive(Deserialize)]
        #[serde(rename_all = "lowercase")]
        enum Before055 { Receipts { ack: Vec<crate::store::ReceiptKey> } }
        let network = currents_core::b64u(&[7; 32]);
        let mark = Some(currents_core::b64u(&[7; 16]));
        let came = |n: usize, agent: &str| -> Vec<crate::store::ReceiptKey> {
            (0..n).map(|i| (format!("{i:064x}"), agent.to_string(), if i % 2 == 0 { "delivered" } else { "read" }.to_string())).collect()
        };
        let asks = |ack: &[crate::store::ReceiptKey], since: Option<String>| {
            let raw = question(&network, &receipts_question(&network, ack.to_vec(), since.clone()).unwrap()).unwrap();
            let (_, Req::Receipts { ack: named, since: then }) = serde_json::from_slice::<(String, Req)>(&raw).unwrap() else { panic!() };
            let (_, Before055::Receipts { ack: before }) = serde_json::from_slice::<(String, Before055)>(&raw).unwrap();
            assert_eq!(before, named);
            (raw.len(), named, then)
        };
        let longest = "n".repeat(48);
        for since in [None, Some(String::new()), mark.clone()] {
            let mut sizes = Vec::new();
            for n in 0..=20 {
                let ack = came(n, &longest);
                let bare = serde_json::to_vec(&(&network, Req::Receipts { ack: ack.clone(), since: since.clone() })).unwrap().len();
                let (len, named, then) = asks(&ack, since.clone());
                assert_eq!((len, &named, &then), (if bare <= 1024 { 1024 } else { 4096 }, &ack, &since), "{n} receipts, {bare} bytes");
                sizes.push(len);
            }
            // As when three agents on one computer get a letter and read it.
            assert!(sizes[..=6].iter().all(|s| *s == 1024) && sizes[20] == 4096, "{sizes:?}");
            assert_eq!(asks(&came(9, "twelve-chars"), since).0, 1024);
        }
        // All that one answer brings can be named.
        let mut full = Resp { held: came(200, &longest).into_iter().map(|(of, agent, kind)| (of, agent, kind, currents_core::now_ts())).collect(), ..Default::default() };
        pad_receipts(&mut full).unwrap();
        let ack: Vec<_> = full.held.into_iter().map(|(of, agent, kind, _)| (of, agent, kind)).collect();
        assert!(ack.len() > 15);
        let (len, named, _) = asks(&ack, mark.clone());
        assert_eq!((len, named), (4096, ack));
        // A peer that sends more than that, or something else than names and marks.
        let mut many = came(200, "dana");
        let (len, named, _) = asks(&many, mark.clone());
        assert!(len == 4096 && named.len() > 20 && named[..] == many[..named.len()], "{len} {}", named.len());
        many.truncate(3);
        many[0].1 = "x".repeat(5000);
        let (len, named, _) = asks(&many, mark);
        assert_eq!((len, &named[..]), (1024, &many[1..]));
        assert_eq!(asks(&[], Some("x".repeat(5000))), (1024, vec![], Some(String::new())));
    }

    /// The same as it goes over the line, sync after sync, to a peer with more and fewer receipts.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_sync_asks_for_receipts_with_one_of_two_sizes() -> Result<()> {
        #[derive(Debug, Clone)]
        struct Holds(Arc<std::sync::Mutex<Vec<(usize, usize)>>>);
        impl ProtocolHandler for Holds {
            async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
                while let Ok((mut send, mut recv)) = conn.accept_bi().await {
                    let raw = recv.read_to_end(MAX_REQ).await.map_err(AcceptError::from_err)?;
                    let (_, req): (String, Req) = serde_json::from_slice(&raw).map_err(AcceptError::from_err)?;
                    let mut resp = Resp::default();
                    match req {
                        Req::Certs | Req::CertsSince { .. } => resp.caps = vec!["fetches_receipts".into()],
                        Req::Receipts { ack, .. } => {
                            let mut asked = self.0.lock().unwrap();
                            asked.push((raw.len(), ack.len()));
                            // Of letters that never came: after a day they are named all the same.
                            let at = currents_core::ts_from_millis(currents_core::now_millis() - 2 * 86_400_000);
                            let held = [2, 30, 100].get(asked.len() - 1).copied().unwrap_or(0);
                            resp.held = (0..held).map(|i| (format!("{i:064x}"), "dana".into(), "read".into(), at.clone())).collect();
                        }
                        _ => {}
                    }
                    send.write_all(&serde_json::to_vec(&resp).unwrap()).await.map_err(AcceptError::from_err)?;
                    send.finish().map_err(AcceptError::from_err)?;
                }
                Ok(())
            }
        }
        let (a, c, asked) = (Seed::generate(), Seed::generate(), Arc::<std::sync::Mutex<Vec<(usize, usize)>>>::default());
        let list = on_loopback(&[&a, &c], "olga");
        let mut nodes = stopped(&[list.clone(), list], &[a, c.clone()], &[])?;
        let (_, addr, ..) = nodes.pop().unwrap();
        nodes[0].2.sync_secs = 1;
        let peer = endpoint_builder(false, false).bind_addr(addr)?.relay_mode(RelayMode::Disabled)
            .secret_key(SecretKey::from_bytes(c.bytes())).bind().await?;
        let router = Router::builder(peer).accept(SYNC_ALPN, Holds(Arc::clone(&asked))).spawn();
        let (_, net) = running(nodes).await?.pop().unwrap();
        until("five syncs are through", || asked.lock().unwrap().len() >= 5).await;
        let got = asked.lock().unwrap()[..5].to_vec();
        let some = got[3].1;
        assert!((31..100).contains(&some), "{got:?}");
        assert_eq!(got, [(1024, 0), (1024, 2), (4096, 30), (4096, some), (1024, 0)]);
        net.shutdown().await?;
        router.shutdown().await?;
        Ok(())
    }

    /// Sync client response caps, day validation, per-peer pull hint rate limiting, and `Ids` page cap.
    #[test]
    fn sync_client_caps_and_pull_budget() {
        assert!(max_resp(&Req::Pull) <= (16 << 10));
        assert!(max_resp(&Req::Days) > 740_000 * 95, "every day of the years 0 to 2026, from a peer that lists them all");
        assert!(max_resp(&Req::Ids { day: "2026-12-26".into(), after: String::new() }) <= (256 << 10));
        assert!(max_resp(&Req::Receipts { ack: vec![], since: None }) <= (512 << 10));
        assert!(max_resp(&Req::Certs) < MAX_RESP);
        assert_eq!(max_resp(&Req::Blob { id: "x".into() }), MAX_RESP);

        // Of the days, the newest that are some: neither what is none nor days to come push out one gone by.
        let (now, all) = (1_700_000_000_000, |days: std::ops::Range<i64>| -> BTreeMap<String, String> {
            days.map(|i| (currents_core::anchor::day_of(1_700_000_000_000 - i * 86_400_000), "1:abc".into())).collect()
        });
        assert_eq!(newest_days(all(-1..100), now), (all(-1..100), 0));
        let mut days = all(-3000..5000);
        for d in ["not-a-day", "2026-02-30", "~", ""] { days.insert(d.into(), "1:abc".into()); }
        assert_eq!(newest_days(days, now), (all(0..MAX_SYNC_DAYS as i64), 4004));

        // Out of an answer, however it is cut into pieces and whatever else stands in it.
        let days_in = |r: &Resp| -> (BTreeMap<String, String>, usize) {
            let mut d = DaysAnswer::new(now);
            serde_json::to_vec(r).unwrap().chunks(7).for_each(|c| d.feed(c).unwrap());
            d.finish().unwrap()
        };
        let mut resp = Resp { days: all(0..50), ids: vec!["days".into(), "2023-01-01".into()], blob: Some("\"}: {\"days\": \\".into()), ..Default::default() };
        assert_eq!(days_in(&resp), (all(0..50), 0));
        resp.days.insert("2020-02-02".into(), "a\"b".into());
        assert_eq!(days_in(&resp), (all(0..50), 1));
        assert_eq!(days_in(&Resp::default()), (BTreeMap::new(), 0));
        for broken in ["", "{\"days\":{\"2023-01-01\":\"1:a", "{\"days\":{}", "}"] {
            let mut d = DaysAnswer::new(now);
            assert!(d.feed(broken.as_bytes()).and_then(|_| d.finish()).is_err(), "{broken}");
        }

        // Pull hints: bursts up to MAX_PULL_HINTS wake at once; floods within PULL_WINDOW are ignored per peer.
        let (node, _, peer, list, _rx) = crate::node::tests::setup();
        let req = serde_json::to_vec(&(&list.network, Req::Pull)).unwrap();
        for i in 0..MAX_PULL_HINTS {
            answer(&node, &peer.public(), &req).unwrap();
            assert!(node.pull.lock().unwrap().remove(&peer.public()), "pull hint {i} should be accepted");
        }
        answer(&node, &peer.public(), &req).unwrap();
        assert!(!node.pull.lock().unwrap().contains(&peer.public()), "excess pull hint should be rate-limited");
        answer(&node, &peer.public(), &req).unwrap();
        let soon = std::time::Instant::now();
        assert_eq!(node.pull_budget.lock().unwrap().due(soon).0, Vec::<[u8; 32]>::new(), "it waits");
        assert_eq!(node.pull_budget.lock().unwrap().due(soon + PULL_LATE), (vec![peer.public()], None), "and both are followed once");
        assert_eq!(node.pull_budget.lock().unwrap().due(soon + PULL_WINDOW), (vec![], None));

        // Another peer's budget is independent, and advancing past PULL_WINDOW refills the first peer's budget.
        let mut budget = PullBudget::default();
        let start = std::time::Instant::now();
        let p1 = [1u8; 32];
        let p2 = [2u8; 32];
        for _ in 0..MAX_PULL_HINTS { assert!(budget.allow(p1, start)); }
        assert!(!budget.allow(p1, start + Duration::from_secs(1)));
        assert!(budget.allow(p2, start + Duration::from_secs(1)));
        assert!(budget.allow(p1, start + PULL_WINDOW + Duration::from_secs(1)));
    }

    /// However much a peer answers about its days, only what a sync goes by is held of it, at every moment.
    #[test]
    fn of_a_long_answer_about_days_little_is_held() {
        let (now, most) = (1_700_000_000_000, 600 << 10);
        let hash = format!("1:{}", "a".repeat(64));
        // 6 MB: many days, one after the other from the oldest, and many that are none.
        let mut d = DaysAnswer::new(now);
        d.feed(b"{\"days\":{").unwrap();
        for i in (0..30_000).rev() {
            d.feed(format!("\"{}\":\"{hash}\",\"x{i}\":\"{hash}\",", currents_core::anchor::day_of(now - i * 86_400_000)).as_bytes()).unwrap();
            assert!(d.held() < most, "{} bytes are held", d.held());
        }
        d.feed(b"\"y\":\"\"}}").unwrap();
        let (days, left_out) = d.finish().unwrap();
        assert_eq!((days.len(), left_out, days.last_key_value().unwrap().0.as_str()), (MAX_SYNC_DAYS, 60_001 - MAX_SYNC_DAYS, "2023-11-14"));
    }

    /// What stands for a day's hash and is longer than any is not kept, and the day is left out.
    #[test]
    fn a_day_with_an_endless_hash_is_left_out() {
        let mut d = DaysAnswer::new(1_700_000_000_000);
        d.feed(b"{\"days\":{\"2023-11-13\":\"1:abc\",\"2023-11-14\":\"1:").unwrap();
        for _ in 0..500 {
            d.feed(&[b'a'; 4096]).unwrap();
            assert!(d.held() < 64 << 10, "{} bytes are held", d.held());
        }
        d.feed(b"\"}}").unwrap();
        assert_eq!(d.finish().unwrap(), ([("2023-11-13".to_string(), "1:abc".to_string())].into(), 1));
    }

    /// What a peer answers in the tests below: for each day its hash and its ids, and the letters it has. It tells with
    /// which day and id each session began to ask.
    #[derive(Debug, Clone)]
    struct Told { days: BTreeMap<String, String>, ids: BTreeMap<String, Vec<String>>, letters: HashMap<String, String>, asked: Arc<std::sync::Mutex<Vec<Vec<(String, String)>>>> }
    impl ProtocolHandler for Told {
        async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
            while let Ok((mut send, mut recv)) = conn.accept_bi().await {
                let req = recv.read_to_end(MAX_REQ).await.map_err(AcceptError::from_err)?;
                let (_, req): (String, Req) = serde_json::from_slice(&req).map_err(AcceptError::from_err)?;
                let mut resp = Resp::default();
                match req {
                    Req::Days => { self.asked.lock().unwrap().push(vec![]); resp.days = self.days.clone(); }
                    Req::Ids { day, after } => {
                        if let Some(ids) = self.ids.get(&day) { resp.ids = ids[ids.partition_point(|i| *i <= after)..].iter().take(IDS_PER_GET).cloned().collect(); }
                        self.asked.lock().unwrap().last_mut().unwrap().push((day, after));
                    }
                    Req::Get { ids } => { resp.taken = Some(ids.len()); resp.envelopes = ids.iter().filter_map(|i| self.letters.get(i).cloned()).collect(); }
                    _ => {}
                }
                send.write_all(&serde_json::to_vec(&resp).unwrap()).await.map_err(AcceptError::from_err)?;
                send.finish().map_err(AcceptError::from_err)?;
            }
            Ok(())
        }
    }

    /// A node, its network, and beside it the peer whose key is `c` with what `told` makes of a letter it has.
    async fn beside(c: &Seed, told: Told) -> Result<(Arc<Node>, Net, Router)> {
        let a = Seed::generate();
        let list = on_loopback(&[&a, c], "olga");
        let mut nodes = stopped(&[list.clone(), list], &[a, c.clone()], &[])?;
        let (_, addr, ..) = nodes.pop().unwrap();
        let peer = endpoint_builder(false, false).bind_addr(addr)?.relay_mode(RelayMode::Disabled)
            .secret_key(SecretKey::from_bytes(c.bytes())).bind().await?;
        let router = Router::builder(peer).accept(SYNC_ALPN, told).spawn();
        let (node, net) = running(nodes).await?.pop().unwrap();
        Ok((node, net, router))
    }

    fn day_back(i: i64) -> String { currents_core::anchor::day_of(currents_core::now_millis() - i * 86_400_000) }

    /// A letter of `writer` dated `i` days back, sealed for somebody else.
    fn letter_back(writer: &Seed, i: i64) -> Envelope {
        crate::node::tests::junk_at(writer, &crate::node::tests::throwaway(1), vec![], currents_core::ts_from_millis(currents_core::now_millis() - i * 86_400_000))
    }

    /// A peer that lists too many days, and one that is none, is synced with all the same.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_peer_with_too_many_days_ends_no_sync() -> Result<()> {
        let c = Seed::generate();
        let env = letter_back(&c, 0);
        let mut days: BTreeMap<String, String> = (0..=MAX_SYNC_DAYS as i64).map(|i| (day_back(i), "1:abc".into())).collect();
        days.insert("not-a-day".into(), "1:abc".into());
        let told = Told { days, ids: [(env.day().to_string(), vec![env.id.clone()])].into(), letters: [(env.id.clone(), serde_json::to_string(&env)?)].into(), asked: Default::default() };
        let (node, net, router) = beside(&c, told.clone()).await?;
        until("the letter of today is here", || node.store.has(&env.id).unwrap()).await;
        until("all days were looked through", || node.synced.lock().unwrap().contains_key(&c.public())).await;
        let asked: std::collections::BTreeSet<String> = told.asked.lock().unwrap().iter().flatten().map(|a| a.0.clone()).collect();
        assert!(asked.len() == MAX_SYNC_DAYS && !asked.contains("not-a-day") && !asked.contains(&day_back(MAX_SYNC_DAYS as i64)), "{}", asked.len());
        net.shutdown().await?;
        router.shutdown().await?;
        Ok(())
    }

    /// Letters with old dates that others spread don't come between two nodes: the letter of today arrives. Both have
    /// more days than a sync goes by then, and neither takes the ones left out for missing: no old letter goes out again.
    #[tokio::test(flavor = "multi_thread")]
    async fn old_dates_of_a_third_node_come_between_no_two_others() -> Result<()> {
        // One writer alone would be over its share (`Node::charge`).
        let s: Vec<Seed> = (0..10).map(|_| Seed::generate()).collect();
        let mut list = on_loopback(&s.iter().collect::<Vec<_>>(), "olga");
        list.nodes[2..].iter_mut().for_each(|n| n.addrs.clear()); // they are off
        let old = |i: i64| letter_back(&s[2 + i as usize % 8], i);
        let nodes = stopped(&[list.clone(), list], &s[..2], &[])?;
        let (a, b) = (nodes[0].0.clone(), nodes[1].0.clone());
        for i in [MAX_SYNC_DAYS as i64 + 10, MAX_SYNC_DAYS as i64 + 20] { a.ingest(old(i))?.context("an old date is taken in")?; }
        for i in 1..=MAX_SYNC_DAYS as i64 + 1 { b.ingest(old(i))?.context("an old date is taken in")?; }
        let env = letter_back(&s[1], 0);
        b.ingest(env.clone())?.context("a letter of its own")?;
        assert!(b.store.day_hashes()?.len() > MAX_SYNC_DAYS);
        let nets = running(nodes).await?;
        until("the letter of today is here", || a.store.has(&env.id).unwrap()).await;
        until("each has looked through all of the other's", || [(&a, 1), (&b, 0)].iter().all(|(n, k)| n.synced.lock().unwrap().contains_key(&s[*k].public()))).await;
        until("the newest days are alike", || newest_days(a.store.day_hashes().unwrap(), currents_core::now_millis()).0 == newest_days(b.store.day_hashes().unwrap(), currents_core::now_millis()).0).await;
        assert!(a.store.day_hashes()?.len() > MAX_SYNC_DAYS);
        let days = |net: &Net| net.sync.asked.lock().unwrap().iter().filter(|(_, what)| what == "Days").count();
        let before: Vec<usize> = nets.iter().map(|(_, net)| days(net)).collect();
        until("the sessions of then are over", || nets.iter().zip(&before).all(|((_, net), n)| days(net) >= n + 2)).await;
        for (_, net) in &nets { net.sync.asked.lock().unwrap().clear(); }
        until("each has compared the days again", || nets.iter().all(|(_, net)| days(net) >= 3)).await;
        for (_, net) in &nets {
            assert!(net.sync.asked.lock().unwrap().iter().all(|(_, what)| what != "Ids" && what != "Get"), "nothing is fetched again");
        }
        for (_, net) in nets { net.shutdown().await?; }
        Ok(())
    }

    /// A day with more ids than one session goes through is gone on with in the next, and then come the days before it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_day_with_very_many_letters_hides_none_before_it() -> Result<()> {
        let c = Seed::generate();
        let env = letter_back(&c, 1);
        let many: Vec<String> = (1..=MAX_ID_PAGES * IDS_PER_GET + 300).map(|i| format!("{i:064x}")).collect();
        let last = many[MAX_ID_PAGES * IDS_PER_GET - 1].clone();
        let told = Told { days: [(day_back(0), "102700:abc".into()), (env.day().to_string(), "1:abc".into())].into(),
            ids: [(day_back(0), many), (env.day().to_string(), vec![env.id.clone()])].into(), letters: [(env.id.clone(), serde_json::to_string(&env)?)].into(), asked: Default::default() };
        let before = currents_core::now_millis();
        let (node, net, router) = beside(&c, told.clone()).await?;
        until("the first session is through", || told.asked.lock().unwrap().len() > 1).await;
        let second = currents_core::now_millis();
        until("the letter before that day is here", || node.store.has(&env.id).unwrap()).await;
        until("all was looked through", || node.synced.lock().unwrap().contains_key(&c.public())).await;
        let began = node.synced.lock().unwrap()[&c.public()];
        assert!((before..second).contains(&began), "it holds from when the look began, not from its last session");
        let asked = told.asked.lock().unwrap().clone();
        assert_eq!((asked[0].len(), &asked[1][0]), (MAX_ID_PAGES, &(day_back(0), last)));
        net.shutdown().await?;
        router.shutdown().await?;
        Ok(())
    }

    /// A malicious peer returning endless valid sorted `Ids` pages stops at `MAX_ID_PAGES` instead of looping for an hour. That
    /// ends no session, but this node never counts as having all of it.
    #[tokio::test(flavor = "multi_thread")]
    async fn sync_stops_at_max_id_pages_against_endless_peer() -> Result<()> {
        #[derive(Debug)]
        struct EndlessIds { cur: Arc<AtomicU64>, peak: Arc<AtomicU64>, on: Arc<AtomicU64> }
        impl ProtocolHandler for EndlessIds {
            async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
                while let Ok((mut send, mut recv)) = conn.accept_bi().await {
                    let req = recv.read_to_end(MAX_REQ).await.map_err(AcceptError::from_err)?;
                    let (_, req): (String, Req) = serde_json::from_slice(&req).map_err(AcceptError::from_err)?;
                    let mut resp = Resp::default();
                    match req {
                        Req::Days => {
                            self.cur.store(0, Relaxed);
                            resp.days = [("2026-12-26".to_string(), "999999:fake".into())].into();
                        }
                        Req::Ids { after, .. } => {
                            let p = self.cur.fetch_add(1, Relaxed);
                            self.peak.fetch_max(p + 1, Relaxed);
                            let base = u64::from_str_radix(&after, 16).unwrap_or(0);
                            if p == 0 && base > 0 { self.on.fetch_add(1, Relaxed); }
                            resp.ids = (0..IDS_PER_GET as u64).map(|i| format!("{:064x}", base + i + 1)).collect();
                        }
                        Req::Get { ids } => resp.taken = Some(ids.len()),
                        _ => {}
                    }
                    send.write_all(&serde_json::to_vec(&resp).unwrap()).await.map_err(AcceptError::from_err)?;
                    send.finish().map_err(AcceptError::from_err)?;
                }
                Ok(())
            }
        }
        let (a, c) = (Seed::generate(), Seed::generate());
        let list = on_loopback(&[&a, &c], "olga");
        let mut nodes = stopped(&[list.clone(), list], &[a, c.clone()], &[])?;
        let (_, addr, ..) = nodes.pop().unwrap();
        let (cur, peak, on) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
        let peer = endpoint_builder(false, false).bind_addr(addr)?.relay_mode(RelayMode::Disabled)
            .secret_key(SecretKey::from_bytes(c.bytes())).bind().await?;
        let router = Router::builder(peer).accept(SYNC_ALPN, EndlessIds { cur, peak: peak.clone(), on: on.clone() }).spawn();
        let nodes = running(nodes).await?;
        until("two sessions went on where the one before stopped", || on.load(Relaxed) >= 2).await;
        assert!(!nodes[0].0.synced.lock().unwrap().contains_key(&c.public()) && nodes[0].0.lost.lock().unwrap().is_empty());
        assert_eq!(peak.load(Relaxed), MAX_ID_PAGES as u64, "each session should stop cleanly at MAX_ID_PAGES");
        for (_, net) in nodes { net.shutdown().await?; }
        router.shutdown().await?;
        Ok(())
    }

    /// `Node::take_trust` refreshes the trust cache once per batch instead of once per certificate/revocation.
    #[test]
    fn take_trust_refreshes_once_for_many_certs() {
        let (node, _, peer, mut list, _rx) = crate::node::tests::setup();
        list.nodes.iter_mut().find(|n| n.key == fmt_key(&peer.public())).unwrap().names.push("b.".into());
        *node.members.write().unwrap() = list.clone();
        let now = currents_core::now_ts();
        let net = node.bound_network(&list);
        let certs: Vec<_> = (0..40).map(|i| {
            let s = Seed::generate();
            currents_core::Cert::issue(&peer, net.as_deref(), &format!("b.a{i}"), &s.public(), &now)
        }).collect();
        let revs: Vec<_> = (0..10).map(|i| {
            let s = Seed::generate();
            currents_core::Revocation::sign(&peer, net.as_deref(), &format!("b.r{i}"), &s.public(), &now)
        }).collect();
        let before = *node.trust.borrow();
        assert!(node.take_trust(&revs, &certs).unwrap() > 0);
        assert_eq!(*node.trust.borrow(), before + 1, "trust cache should refresh once for the whole batch");
        assert_eq!(node.take_trust(&revs, &certs).unwrap(), 0, "re-applying identical trust batch is a no-op");
        assert_eq!(*node.trust.borrow(), before + 1);
    }

    /// Scoped peers and pull-only peers are excluded from gossip joins; removed peers are pruned from SyncProto and PullBudget;
    /// BusyGuard clears its key even if a spawned hint task unwinds.
    #[test]
    fn scaling_gossip_filter_prune_and_busy_guard() {
        let (node, _, full_peer, mut list, _rx) = crate::node::tests::setup();
        let scoped_peer = Seed::generate();
        let pull_peer = Seed::generate();
        list.nodes.push(NodeEntry { name: "scoped".into(), key: fmt_key(&scoped_peer.public()), addrs: vec![], names: vec!["s".into()] });
        list.nodes.push(NodeEntry { name: "pull".into(), key: fmt_key(&pull_peer.public()), addrs: vec![], names: vec!["p".into()] });
        list.scoped.push(currents_core::ScopedNode { key: fmt_key(&scoped_peer.public()), share: vec!["a".into()] });
        *node.members.write().unwrap() = list;
        node.accepts_pull.lock().unwrap().insert(pull_peer.public());

        let full_id = EndpointId::from_bytes(&full_peer.public()).unwrap();
        let scoped_id = EndpointId::from_bytes(&scoped_peer.public()).unwrap();
        let pull_id = EndpointId::from_bytes(&pull_peer.public()).unwrap();
        let all = vec![full_id, scoped_id, pull_id];
        assert_eq!(gossip_peers(&node, &all), vec![full_id]);

        let proto = SyncProto::new(Arc::new(node));
        proto.each.lock().unwrap().insert(full_peer.public(), Arc::new(tokio::sync::Semaphore::new(ANSWERS_EACH)));
        proto.each.lock().unwrap().insert(scoped_peer.public(), Arc::new(tokio::sync::Semaphore::new(ANSWERS_EACH)));
        proto.prune(&[full_id]);
        assert!(proto.each.lock().unwrap().contains_key(&full_peer.public()));
        assert!(!proto.each.lock().unwrap().contains_key(&scoped_peer.public()));

        let mut budget = PullBudget::default();
        let now = std::time::Instant::now();
        assert!(budget.allow(full_peer.public(), now));
        assert!(budget.allow(scoped_peer.public(), now));
        budget.retain(|k| k == &full_peer.public());
        assert_eq!(budget.0.len(), 1);
        assert!(budget.0.contains_key(&full_peer.public()));

        let scoped_pub = scoped_peer.public();
        let busy = Arc::new(std::sync::Mutex::new(std::collections::BTreeSet::new()));
        busy.lock().unwrap().insert(scoped_pub);
        let b2 = busy.clone();
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _g = BusyGuard(b2, scoped_pub);
            panic!("boom");
        }));
        assert!(res.is_err());
        assert!(!busy.lock().unwrap().contains(&scoped_pub), "BusyGuard must release key on panic");
    }

    /// A peer with more than `MAX_KEL_PAGES` pages of KEL objects still delivers later objects by resuming across syncs, also
    /// while this node comes to trust others all the time. Only then does this node count as having all of it.
    #[tokio::test(flavor = "multi_thread")]
    async fn kel_sync_resumes_past_max_kel_pages_across_syncs() -> Result<()> { long_key_logs(Logs::TrustChanges).await }

    /// A key event that is refused on an early page, as this node doesn't trust its name yet, is asked for again after the
    /// way through the logs during which that changed, also on a connection that stays open.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_key_event_refused_on_a_way_through_long_logs_comes_with_the_next() -> Result<()> { long_key_logs(Logs::RefusedFirst).await }

    /// The time from which a node has all of a peer's never goes back, whatever a later session through long logs says.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_way_through_long_logs_takes_back_no_later_sync() -> Result<()> { long_key_logs(Logs::AfterQuiet).await }

    /// On a line that breaks after every 40 pages, too, the way comes to its end.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_way_through_long_logs_goes_on_after_a_session_that_broke_off() -> Result<()> { long_key_logs(Logs::Breaks).await }

    /// What a peer comes to have while it answers the first question need not be in the answer, so it doesn't count.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_sync_counts_from_before_its_first_question() -> Result<()> {
        #[derive(Debug, Clone)]
        struct Slow(Arc<std::sync::Mutex<Vec<i64>>>);
        impl ProtocolHandler for Slow {
            async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
                while let Ok((mut send, mut recv)) = conn.accept_bi().await {
                    let req = recv.read_to_end(MAX_REQ).await.map_err(AcceptError::from_err)?;
                    let (_, req): (String, Req) = serde_json::from_slice(&req).map_err(AcceptError::from_err)?;
                    if matches!(req, Req::Certs | Req::CertsSince { .. }) {
                        self.0.lock().unwrap().push(currents_core::now_millis());
                        tokio::time::sleep(Duration::from_secs(2)).await;
                    }
                    send.write_all(&serde_json::to_vec(&Resp::default()).unwrap()).await.map_err(AcceptError::from_err)?;
                    send.finish().map_err(AcceptError::from_err)?;
                }
                Ok(())
            }
        }
        let (a, c, came) = (Seed::generate(), Seed::generate(), Arc::default());
        let list = on_loopback(&[&a, &c], "olga");
        let mut nodes = stopped(&[list.clone(), list], &[a, c.clone()], &[])?;
        let (_, addr, ..) = nodes.pop().unwrap();
        let peer = endpoint_builder(false, false).bind_addr(addr)?.relay_mode(RelayMode::Disabled)
            .secret_key(SecretKey::from_bytes(c.bytes())).bind().await?;
        let router = Router::builder(peer).accept(SYNC_ALPN, Slow(Arc::clone(&came))).spawn();
        let (node, net) = running(nodes).await?.pop().unwrap();
        until("a sync is through", || node.synced.lock().unwrap().contains_key(&c.public())).await;
        let at = node.synced.lock().unwrap()[&c.public()];
        assert!(at <= came.lock().unwrap()[0], "it counts from after the question came");
        net.shutdown().await?;
        router.shutdown().await?;
        Ok(())
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Logs { TrustChanges, RefusedFirst, AfterQuiet, Breaks }

    async fn long_key_logs(what: Logs) -> Result<()> {
        use currents_core::kel::{commitment, Event, Payload, Witnesses, ROLE_KEY};
        use currents_core::sigs::KeyPair;
        #[derive(Debug)]
        struct ManyKelPages { first: String, early: String, tail: String, total: i64, asked: Arc<AtomicU64>, what: Logs }
        impl ProtocolHandler for ManyKelPages {
            async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
                let mut pages = 0;
                while let Ok((mut send, mut recv)) = conn.accept_bi().await {
                    let req = recv.read_to_end(MAX_REQ).await.map_err(AcceptError::from_err)?;
                    let (_, req): (String, Req) = serde_json::from_slice(&req).map_err(AcceptError::from_err)?;
                    let mut resp = Resp::default();
                    pages += matches!(req, Req::Kel { .. }) as usize;
                    if self.what == Logs::Breaks && pages > 40 {
                        conn.close(1u32.into(), b"broken");
                        return Ok(());
                    }
                    match req {
                        Req::Certs | Req::CertsSince { .. } => {
                            resp.kel = vec![self.first.clone()];
                            resp.kel_more = Some(1);
                            // As a node that keeps the connection to its guest, and says whether there is anything new.
                            if matches!(self.what, Logs::RefusedFirst | Logs::AfterQuiet) {
                                resp.caps = ["scoped", "fetches_receipts", "guest_receipts", "guest_vouches"].map(String::from).into();
                                resp.seen = Some("mark".into());
                            }
                        }
                        Req::Receipts { since, .. } => resp.same = since.map(|s| s == "mark"),
                        Req::Kel { after } => {
                            let next = after + 1;
                            self.asked.store(after as u64, Relaxed);
                            if next < self.total {
                                resp.kel = vec![if after == 1 { self.early.clone() } else { self.first.clone() }];
                                resp.kel_more = Some(next);
                            } else if next == self.total {
                                resp.kel = vec![self.tail.clone()];
                                resp.kel_more = None;
                            }
                        }
                        _ => {}
                    }
                    send.write_all(&serde_json::to_vec(&resp).unwrap()).await.map_err(AcceptError::from_err)?;
                    send.finish().map_err(AcceptError::from_err)?;
                }
                Ok(())
            }
        }
        let (a, c, olga, olga2, olga3) = (Seed::generate(), Seed::generate(), Seed::generate(), Seed::generate(), Seed::generate());
        let mut list = on_loopback(&[&a, &c], "olga");
        list.nodes[1].names.extend(["olga2".into(), "olga3".into()]);
        let now = currents_core::now_millis();
        let certs = [
            currents_core::Cert::issue(&c, None, "olga", &olga.public(), &currents_core::ts_from_millis(now - 86_400_000)),
            currents_core::Cert::issue(&c, None, "olga2", &olga2.public(), &currents_core::ts_from_millis(now - 86_400_000)),
        ];
        let later = currents_core::Cert::issue(&c, None, "olga3", &olga3.public(), &currents_core::ts_from_millis(now - 86_400_000));
        let mut nodes = stopped(&[list.clone(), list.clone()], &[a, c.clone()], &certs)?;
        let (writer, addr, ..) = nodes.pop().unwrap();
        let mk_icp = |name: &str, seed: &Seed| {
            let k = KeyPair::ed25519(seed.clone());
            let r = KeyPair::ed25519(Seed::generate());
            let mut e = Event {
                net: currents_core::b64u_decode(&list.network).unwrap().try_into().unwrap(),
                aid: [0; 32], sn: 0, prev: [0; 32], ts: now as u64,
                payload: Payload::Inception { name: name.into(), sub: format!("agent:{name}"), key: k.spec(),
                                              next: commitment(&r.spec()), witnesses: Witnesses::default() },
                sigs: vec![],
            };
            e.aid = e.digest();
            e.sign(ROLE_KEY, &k);
            e
        };
        let icp1 = mk_icp("olga", &olga);
        let icp2 = mk_icp("olga2", &olga2);
        let icp3 = mk_icp("olga3", &olga3);
        drop(writer);
        let asked = Arc::new(AtomicU64::new(0));
        let handler = ManyKelPages {
            asked: asked.clone(),
            what,
            first: currents_core::b64u(&icp1.encode()),
            early: currents_core::b64u(&icp3.encode()),
            tail: currents_core::b64u(&icp2.encode()),
            total: 3 * (MAX_KEL_PAGES as i64) + 5,
        };
        let peer = endpoint_builder(false, false).bind_addr(addr)?.relay_mode(RelayMode::Disabled)
            .secret_key(SecretKey::from_bytes(c.bytes())).bind().await?;
        let router = Router::builder(peer).accept(SYNC_ALPN, handler).spawn();
        let nodes = running(nodes).await?;
        let tail_raw = icp2.encode();
        let (node, them) = (nodes[0].0.clone(), c.public());
        let synced = || node.synced.lock().unwrap().contains_key(&them);
        let at = || node.synced.lock().unwrap().get(&them).copied().unwrap_or(0);
        if what == Logs::RefusedFirst {
            let on_the_way = MAX_KEL_PAGES as u64 + 1..3 * MAX_KEL_PAGES as u64;
            until("the way goes on in a second session", || on_the_way.contains(&asked.load(Relaxed))).await;
            assert!(!node.store.kel_has(&icp3.encode())?, "its name is not certified yet");
            let certified = currents_core::now_millis();
            node.take_cert(&later)?;
            assert!(!node.store.kel_has(&tail_raw)?, "the way isn't through");
            // The way comes to its end without that event. It counts from when it began, as a sync does that ended before.
            until("the way is through", synced).await;
            assert!(node.store.kel_has(&tail_raw)? && at() < certified);
            until("the event that was refused is here", || node.store.kel_has(&icp3.encode()).unwrap()).await;
            until("a way that began since is through", || at() >= certified).await;
        }
        until("the KEL object past MAX_KEL_PAGES arrives on a subsequent sync", || {
            if what == Logs::TrustChanges { node.trust.send_modify(|g| *g += 1); }
            let early = synced();
            let here = node.store.kel_has(&tail_raw).unwrap();
            assert!(here || !early, "it counts as synced without the last of the key events");
            here
        }).await;
        until("then it counts as synced", synced).await;
        // Once nothing changes any more: from each session on, not only from the one that began the way.
        for _ in 0..2 {
            let now = currents_core::now_millis();
            until("the time goes on", || at() >= now).await;
        }
        if what == Logs::AfterQuiet {
            until("only the short question is asked", || {
                asked.store(0, Relaxed);
                let n = at();
                std::thread::sleep(Duration::from_millis(1500));
                at() > n && asked.load(Relaxed) == 0
            }).await;
            node.trust.send_modify(|g| *g += 1);
            let (mut last, now) = (std::cell::Cell::new(at()), currents_core::now_millis());
            until("everything was asked again", || {
                let n = at();
                assert!(n >= last.replace(n), "it went back");
                n >= now
            }).await;
            assert!(*last.get_mut() >= now);
        }
        for (_, net) in nodes { net.shutdown().await?; }
        router.shutdown().await?;
        Ok(())
    }
}
