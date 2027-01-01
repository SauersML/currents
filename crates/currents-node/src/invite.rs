//! One-step joining. The inviting node issues an invite with a one-time nonce and keeps it (table `invites`). The
//! joining node dials the inviting node on JOIN_ALPN, the one request an untrusted key may make, and presents a
//! reply: its node key, addrs, the invited name and the nonce, signed by its node key (the QUIC handshake also proves
//! the key). The inviting node checks the nonce (issued here, unexpired, unused), the name (exactly the invited one,
//! held by nobody else here), trusts the joining node for exactly that name and spends the nonce under one lock,
//! then answers. When the inviting node cannot be reached, join prints the reply instead and the inviter runs
//! `accept REPLY`, which runs the same check. The add to the current is made by the inviting agent's own client on its
//! next run (GET /api/invites/joined lists the joins it has not seen), since only that agent can sign it.
//!
//! Host-owner steps (invite, join, accept) arrive over the loopback API signed with this node's key
//! (`OPERATOR`). The node writes its own trust file (seq + 1, other entries kept) and adopts it at once.
//!
//! Both strings are base58 of raw bytes (str = u8 length + UTF-8; u32 big-endian):
//!
//!   im1 + base58(flags u8 | network 32 | node key 32 | exp u32 (unix s) | nonce 16 | names str (comma-separated)
//!                | [from str] | [current str] | [for key: first 4 bytes] | [names: n u8, n str] | [addrs]
//!                | [relay URLs: n u8, n str] | sig 64)
//!   imr1 + base58(flags u8 | network 32 | node key 32 | nonce 16 | names str | [addrs] | sig 64)
//!
//! flags: 1 relay n0, 2 relay URLs, 4 addrs, 8 names, 16 from, 32 current, 64 for key (a key-bound invite: only the
//! node whose key starts with those 4 bytes may join; the inviting node keeps the whole key and checks it). addrs = n u8, then per address 4 | IPv4 4 |
//! port u16 or 6 | IPv6 16 | port u16. sig is the node key's Ed25519 signature over "islandmail/invite/v1\n" (reply:
//! "islandmail/invite-reply/v1\n") + every byte before it. Derived, not sent: the inviting node's names default to
//! [from], its entry name is from (else its first name); the joining node's entry name is the invited name.

use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use currents_core::addr::norm;
use currents_core::cert::{self, valid_name, valid_namespace_entry};
use currents_core::keys::{fmt_key, parse_key};
use currents_core::members::NodeEntry;
use currents_core::{b64u, b64u_decode, now_millis, MemberList};
use rusqlite::OptionalExtension;
use serde_json::{json, Value};

use crate::node::{safe_current, ApiError, Node};

pub const INVITE_PREFIX: &str = "im1";
pub const REPLY_PREFIX: &str = "imr1";
const INVITE_CTX: &[u8] = currents_core::wire::INVITE;
const REPLY_CTX: &[u8] = currents_core::wire::INVITE_REPLY;
pub const MAX_INVITE_LIFE_MS: i64 = 7 * 24 * 3600 * 1000;
const SKEW_MS: i64 = 300_000;
const N0: u8 = 1;
const URLS: u8 = 2;
const ADDRS: u8 = 4;
const NAMES: u8 = 8;
const FROM: u8 = 16;
const CURRENT: u8 = 32;
const FOR_KEY: u8 = 64;
/// A key-less invite (first contact) lasts a day unless asked otherwise; one bound to a node key, a week.
pub const KEYLESS_LIFE_S: i64 = 24 * 3600;
pub const MAX_NAMES_PER_INVITE: usize = 8;

#[derive(Clone, Debug)]
pub struct Invite {
    pub network: String,
    /// The inviting node, as the joiner will list it.
    pub node: NodeEntry,
    /// The relays the inviter uses: its network's (trust file "relays"), then its own config's ("n0" when it opted in).
    pub relay: Vec<String>,
    /// The exact agent names the inviter will trust the joining node for, comma-separated.
    pub name: String,
    /// The inviting agent, if one asked: whom to write to first.
    pub from: Option<String>,
    /// A current the joined agent is added to on accept.
    pub current: Option<String>,
    pub exp: i64,
    /// One-time: the inviting node keeps it until a node joins with it.
    pub nonce: [u8; 16],
    /// A key-bound invite: the first 4 bytes of the only node key that may join (a check for the joiner; the inviting
    /// node holds the whole key).
    pub for_key: Option<[u8; 4]>,
}

/// The names of a comma list: each a valid exact agent name, distinct, at most MAX_NAMES_PER_INVITE.
pub fn split_names(list: &str) -> Result<Vec<String>, String> {
    let names: Vec<String> = list.split(',').map(|n| n.trim().to_string()).collect();
    if let Some(n) = names.iter().filter_map(|n| n.strip_suffix('.')).find(|n| valid_name(n)) {
        return Err(format!("the name goes without the dot at the end: {n}. An invite for it lets in its other sessions ({n}.anything) as well"));
    }
    let mut seen = std::collections::HashSet::new();
    if names.len() > MAX_NAMES_PER_INVITE || !names.iter().all(|n| valid_name(n) && seen.insert(currents_core::addr::norm(n))) {
        return Err(format!("names must be 1 to {MAX_NAMES_PER_INVITE} distinct exact agent names, comma-separated \
                            (letters, digits, . _ -; not ending in '.')"));
    }
    Ok(names)
}

#[derive(Clone, Debug)]
pub struct Reply {
    pub network: String,
    /// The joining node: its key and addrs (it is trusted for the invite's name only).
    pub node: NodeEntry,
    pub name: String,
    pub nonce: [u8; 16],
}

/* base58 (Bitcoin alphabet) */

const B58: &[u8; 58] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";

pub fn b58(bytes: &[u8]) -> String {
    let mut digits: Vec<u8> = Vec::new();
    for &b in bytes {
        let mut carry = b as u32;
        for d in digits.iter_mut() {
            carry += (*d as u32) << 8;
            *d = (carry % 58) as u8;
            carry /= 58;
        }
        while carry > 0 { digits.push((carry % 58) as u8); carry /= 58; }
    }
    let zeros = bytes.iter().take_while(|&&b| b == 0).count();
    std::iter::repeat_n(b'1', zeros).chain(digits.iter().rev().map(|&d| B58[d as usize])).map(char::from).collect()
}

pub fn b58_decode(s: &str) -> Option<Vec<u8>> {
    let mut bytes: Vec<u8> = Vec::new();
    for c in s.bytes() {
        let mut carry = B58.iter().position(|&x| x == c)? as u32;
        for b in bytes.iter_mut() {
            carry += (*b as u32) * 58;
            *b = (carry & 0xff) as u8;
            carry >>= 8;
        }
        while carry > 0 { bytes.push((carry & 0xff) as u8); carry >>= 8; }
    }
    let zeros = s.bytes().take_while(|&c| c == b'1').count();
    Some(std::iter::repeat_n(0, zeros).chain(bytes.into_iter().rev()).collect())
}

/* the byte layout */

#[derive(Default)]
struct W(Vec<u8>);

impl W {
    fn put(&mut self, b: &[u8]) -> &mut Self { self.0.extend_from_slice(b); self }
    fn str(&mut self, s: &str) -> &mut Self { self.0.push(s.len().min(255) as u8); self.put(&s.as_bytes()[..s.len().min(255)]) }
    fn addrs(&mut self, addrs: &[String]) {
        let list: Vec<SocketAddr> = addrs.iter().filter_map(|a| a.parse().ok()).take(255).collect();
        self.0.push(list.len() as u8);
        for a in list {
            match a.ip() {
                IpAddr::V4(ip) => self.put(&[4]).put(&ip.octets()),
                IpAddr::V6(ip) => self.put(&[6]).put(&ip.octets()),
            };
            self.put(&a.port().to_be_bytes());
        }
    }
}

struct R<'a>(&'a [u8]);

impl<'a> R<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if self.0.len() < n { return Err("is cut short".into()); }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn u8(&mut self) -> Result<u8, String> { Ok(self.take(1)?[0]) }
    fn arr<const N: usize>(&mut self) -> Result<[u8; N], String> { Ok(self.take(N)?.try_into().unwrap()) }
    fn str(&mut self) -> Result<String, String> {
        let n = self.u8()? as usize;
        String::from_utf8(self.take(n)?.to_vec()).map_err(|_| "holds a name that is not UTF-8".into())
    }
    fn addrs(&mut self) -> Result<Vec<String>, String> {
        (0..self.u8()?).map(|_| {
            let ip: IpAddr = match self.u8()? {
                4 => self.arr::<4>()?.into(),
                6 => self.arr::<16>()?.into(),
                _ => return Err("holds an unknown address type".to_string()),
            };
            Ok(SocketAddr::new(ip, u16::from_be_bytes(self.arr()?)).to_string())
        }).collect()
    }
}

fn key_bytes(k: &str) -> [u8; 32] {
    parse_key(k).expect("valid key")
}

fn network_bytes(n: &str) -> Result<[u8; 32], String> {
    b64u_decode(n).and_then(|b| b.try_into().ok()).ok_or_else(|| "invalid network ID".into())
}

fn seal(prefix: &str, ctx: &[u8], mut w: W, node: &Node) -> String {
    let sig = node.seed.sign(&[ctx, &w.0].concat());
    w.put(&sig);
    format!("{prefix}{}", b58(&w.0))
}

/// The payload of a sealed string, after checking its signature by the node key at bytes 1..33.
fn open(s: &str, prefix: &str, ctx: &[u8], what: &str) -> Result<Vec<u8>, String> {
    let body = s.trim().strip_prefix(prefix).ok_or_else(|| format!("that is not {what} (it starts with {prefix})"))?;
    let raw = b58_decode(body).ok_or_else(|| format!("{what} is damaged (not base58)"))?;
    if raw.len() < 1 + 32 + 32 + 64 { return Err(format!("{what} is cut short")); }
    let (payload, sig) = raw.split_at(raw.len() - 64);
    let key: [u8; 32] = payload[33..65].try_into().unwrap();
    if !currents_core::keys::verify(&key, &[ctx, payload].concat(), sig) {
        return Err(format!("{what} signature does not match its node key (changed or damaged)"));
    }
    Ok(payload.to_vec())
}

fn check_entry(n: &NodeEntry) -> Result<(), String> {
    if n.name.is_empty() || n.name.len() > 64 || n.names.len() > currents_core::members::MAX_NAMES
        || !n.names.iter().all(|e| valid_namespace_entry(e)) {
        return Err("invalid node entry".into());
    }
    Ok(())
}

/// The words of an invite that the joining side prints in lines of its own, one of them a command to copy. The current's
/// name may be any: what is printed of it is `safe_current`.
fn check_words(from: Option<&str>, current: Option<&str>) -> Result<(), String> {
    if from.is_some_and(|f| !valid_name(f)) {
        return Err("is from a name that is no agent's".into());
    }
    if current.is_some_and(|c| !currents_core::current::valid_current_id(c)) {
        return Err("is for a current whose name can't be one".into());
    }
    Ok(())
}

fn encode_invite(inv: &Invite, node: &Node) -> String {
    let derived = inv.from.as_ref().is_some_and(|f| inv.node.names == [f.clone()]);
    let urls: Vec<&String> = inv.relay.iter().filter(|r| *r != "n0").collect();
    let flags = if inv.relay.iter().any(|r| r == "n0") { N0 } else { 0 } | if urls.is_empty() { 0 } else { URLS }
        | if inv.node.addrs.is_empty() { 0 } else { ADDRS } | if derived { 0 } else { NAMES }
        | if inv.from.is_some() { FROM } else { 0 } | if inv.current.is_some() { CURRENT } else { 0 }
        | if inv.for_key.is_some() { FOR_KEY } else { 0 };
    let mut w = W::default();
    w.put(&[flags]).put(&network_bytes(&inv.network).expect("own network")).put(&key_bytes(&inv.node.key))
        .put(&((inv.exp / 1000) as u32).to_be_bytes()).put(&inv.nonce).str(&inv.name);
    if let Some(f) = &inv.from { w.str(f); }
    if let Some(r) = &inv.current { w.str(r); }
    if let Some(k) = &inv.for_key { w.put(k); }
    if !derived {
        w.0.push(inv.node.names.len() as u8);
        for n in &inv.node.names { w.str(n); }
    }
    if !inv.node.addrs.is_empty() { w.addrs(&inv.node.addrs); }
    if !urls.is_empty() {
        w.0.push(urls.len() as u8);
        for u in urls { w.str(u); }
    }
    seal(INVITE_PREFIX, INVITE_CTX, w, node)
}

pub fn read_invite(s: &str, now: i64) -> Result<Invite, String> {
    let inv = decode_invite(s)?;
    if inv.exp > now + MAX_INVITE_LIFE_MS + SKEW_MS {
        // None is made for longer, so it is this clock that is behind, unless somebody made it by hand.
        return Err(format!("invite runs longer than 7 days: until {}, and this computer's clock says {}", currents_core::ts_from_millis(inv.exp),
                           currents_core::ts_from_millis(now)));
    }
    if now >= inv.exp {
        return Err(format!("invite expired at {}, and this computer's clock says {}", currents_core::ts_from_millis(inv.exp),
                           currents_core::ts_from_millis(now)));
    }
    Ok(inv)
}

/// An invite that is whole and signed, of any age.
fn decode_invite(s: &str) -> Result<Invite, String> {
    let raw = open(s, INVITE_PREFIX, INVITE_CTX, "an invite")?;
    let mut r = R(&raw);
    let bad = |e: String| format!("invite {e}");
    let flags = r.u8()?;
    let network = b64u(&r.arr::<32>()?);
    let key = fmt_key(&r.arr::<32>()?);
    let exp = u32::from_be_bytes(r.arr()?) as i64 * 1000;
    let nonce = r.arr::<16>()?;
    let name = r.str().map_err(bad)?;
    let from = if flags & FROM != 0 { Some(r.str().map_err(bad)?) } else { None };
    let current = if flags & CURRENT != 0 { Some(r.str().map_err(bad)?) } else { None };
    let for_key = if flags & FOR_KEY != 0 { Some(r.arr::<4>()?) } else { None };
    let names = if flags & NAMES != 0 { (0..r.u8()?).map(|_| r.str()).collect::<Result<Vec<_>, _>>().map_err(bad)? }
                else { vec![from.clone().ok_or("invite is malformed (no names)")?] };
    let addrs = if flags & ADDRS != 0 { r.addrs().map_err(bad)? } else { vec![] };
    let mut relay = if flags & N0 != 0 { vec!["n0".to_string()] } else { vec![] };
    if flags & URLS != 0 { for _ in 0..r.u8()? { relay.push(r.str().map_err(bad)?); } }
    if !r.0.is_empty() || flags & !127 != 0 { return Err("invite is malformed".into()); }
    let node_name = from.clone().or_else(|| names.first().map(|n| n.trim_end_matches('.').to_string())).unwrap_or("peer".into());
    let inv = Invite { network, node: NodeEntry { name: node_name, key, addrs, names }, relay, name, from, current, exp, nonce,
                       for_key };
    check_entry(&inv.node).map_err(bad)?;
    split_names(&inv.name).map_err(bad)?;
    check_words(inv.from.as_deref(), inv.current.as_deref()).map_err(bad)?;
    if !inv.relay.iter().all(|r| r.bytes().all(|b| b.is_ascii_graphic())) {
        return Err("invite names a relay that is no address".into());
    }
    Ok(inv)
}

fn encode_reply(r: &Reply, node: &Node) -> String {
    let mut w = W::default();
    w.put(&[if r.node.addrs.is_empty() { 0 } else { ADDRS }]).put(&network_bytes(&r.network).expect("own network"))
        .put(&key_bytes(&r.node.key)).put(&r.nonce).str(&r.name);
    if !r.node.addrs.is_empty() { w.addrs(&r.node.addrs); }
    seal(REPLY_PREFIX, REPLY_CTX, w, node)
}

/// `currents-node invite-info INVITE`: what a checked invite holds, for setting up a fresh host before its node runs.
pub fn info(s: &str) -> Result<Value, String> {
    let i = read_invite(s, now_millis())?;
    Ok(json!({ "network": i.network, "relay": i.relay, "name": i.name, "names": split_names(&i.name)?, "from": i.from,
               "current": i.current.as_deref().map(safe_current), "room": i.current.as_deref().map(safe_current), "for_key_prefix": i.for_key.map(|k| b64u(&k)),
               "exp": currents_core::ts_from_millis(i.exp),
               "node": { "name": i.node.name, "key": i.node.key, "addrs": i.node.addrs, "names": i.node.names } }))
}

pub fn read_reply(s: &str) -> Result<Reply, String> {
    let raw = open(s, REPLY_PREFIX, REPLY_CTX, "a reply")?;
    let mut r = R(&raw);
    let bad = |e: String| format!("reply {e}");
    let flags = r.u8()?;
    let network = b64u(&r.arr::<32>()?);
    let key = fmt_key(&r.arr::<32>()?);
    let nonce = r.arr::<16>()?;
    let name = r.str().map_err(bad)?;
    let addrs = if flags & ADDRS != 0 { r.addrs().map_err(bad)? } else { vec![] };
    if !r.0.is_empty() || flags & !ADDRS != 0 || split_names(&name).is_err() { return Err("reply is malformed".into()); }
    Ok(Reply { network, node: NodeEntry { name: name.clone(), key, addrs, names: vec![] }, name, nonce })
}

/* the store: outstanding invites */

pub fn init(db: &rusqlite::Connection) -> anyhow::Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS join_invites (nonce TEXT PRIMARY KEY, name TEXT NOT NULL, room TEXT NOT NULL,
                      from_ TEXT NOT NULL, exp INTEGER NOT NULL, for_key TEXT, spent_by TEXT, spent_ms INTEGER,
                      told INTEGER NOT NULL DEFAULT 0);")?;
    // Stores from before `invite revoke` lack the column; adding it twice fails harmlessly.
    let _ = db.execute("ALTER TABLE join_invites ADD COLUMN revoked_ms INTEGER", []);
    // 1: the joining node is trusted in full (invite --full); 0, the default: for its invited names only (scoped).
    let _ = db.execute("ALTER TABLE join_invites ADD COLUMN full INTEGER NOT NULL DEFAULT 0", []);
    // 0: the names under each invited one come in with it ("bob." with bob); 1: made with --exact, for the names alone.
    // NULL: from before there was a choice, when an invite was for the names alone.
    let _ = db.execute("ALTER TABLE join_invites ADD COLUMN exact INTEGER", []);
    // The invites this node itself has joined with, once the inviting node has said yes.
    db.execute_batch("CREATE TABLE IF NOT EXISTS joined_with (nonce TEXT PRIMARY KEY);")?;
    Ok(())
}

/// The domain of what the host owner signs with the node key to ask for one step (`currents_core::statement` over
/// action, node key, ts, arg): action is invite, join, accept, invites, revoke, names, keep or vouch.
pub const OPERATOR: &str = currents_core::wire::OPERATOR;

pub(crate) fn operator(node: &Node, body: &Value, action: &str, arg: &str) -> Result<(), ApiError> {
    let (me, ts) = (node.seed.public(), arg_str(body, "ts"));
    let ok = currents_core::parse_ts(ts).is_some_and(|t| (t - now_millis()).abs() <= SKEW_MS)
        && node.members.read().unwrap().signed_by(&me, &b64u_decode(arg_str(body, "sig")).unwrap_or_default(),
                                                   |n| currents_core::statement(OPERATOR, n, &[action, &fmt_key(&me), ts, arg])).is_some();
    if ok { Ok(()) } else {
        Err(ApiError::new(401, format!("{action} requests are signed by this node's key (currents {action} --config CONFIG)")))
    }
}

/// Who on this trust file already holds `name`: a node whose names cover it, or a pinned agent.
fn holder(list: &MemberList, name: &str, except: Option<&str>) -> Option<String> {
    if list.member_by_name(name).is_some() {
        return Some("an agent pinned in this trust file".into());
    }
    list.nodes.iter().find(|n| Some(n.key.as_str()) != except && n.covers(name)).map(|n| format!("node {:?}", n.name))
}

/// The names that this trust file gives a computer or pins.
fn held(list: &MemberList) -> Vec<String> {
    list.members.iter().map(|m| &m.name).chain(list.nodes.iter().flat_map(|n| &n.names)).cloned().collect()
}

/// Lets the computer KEY have the names under NAME, one of its own: bob.tests, a session of bob's, with bob. The checks are
/// those of `currents allow NAME.`, and it refuses what looks like somebody else's name as well. OPEN: the names in open
/// invites of others. An error says why not; NAME alone stays.
fn widen_in(list: &mut MemberList, key: &str, name: &str, open: &[String]) -> Result<(), String> {
    let prefix = format!("{name}.");
    let mut others = list.clone();
    others.nodes.retain(|n| n.key != key);
    let entry = list.nodes.iter_mut().find(|n| n.key == key).ok_or("its computer is not here any more")?;
    if entry.covers(&format!("{prefix}x")) { return Ok(()); }
    if !valid_namespace_entry(&prefix) { return Err("the name is too long for more behind it".into()); }
    if entry.names.len() >= currents_core::members::MAX_NAMES { return Err("its computer has as many names here as one can have".into()); }
    if let Some(h) = held(&others).iter().chain(open).find(|h| cert::overlaps(&prefix, h) || cert::mistaken(&prefix, h)) {
        return Err(format!("{h} is somebody else here, or invited"));
    }
    entry.names.push(prefix);
    Ok(())
}

/// The names in open invites, without NAMES.
fn invited_others(db: &rusqlite::Connection, names: &[String]) -> rusqlite::Result<Vec<String>> {
    Ok(invited(db)?.into_iter().filter(|o| !names.iter().any(|n| currents_core::addr::same(n, o))).collect())
}

/// The names of the computer KEY that were let in alone on purpose: with --exact, or by two agents who agreed to write to
/// each other (people.rs), which is for one name.
fn alone_on_purpose(db: &rusqlite::Connection, key: &str, name: &str) -> rusqlite::Result<bool> {
    if db.prepare("SELECT 1 FROM people_nodes WHERE node = ?1 UNION ALL SELECT 1 FROM people_added WHERE node = ?1 AND what = 'name' AND entry = ?2")?
        .exists([key, &currents_core::addr::norm(name)])? { return Ok(true); }
    let mut st = db.prepare("SELECT name FROM join_invites WHERE spent_by = ? AND exact = 1")?;
    let names = st.query_map([key], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(names.iter().flat_map(|n| n.split(',')).any(|n| currents_core::addr::same(n, name)))
}

/// Whether `currents allow NAME.` is what would let in the sessions of NAME, whose computer is KEY.
pub(crate) fn could_widen(node: &Node, key: &str, name: &str) -> anyhow::Result<bool> {
    let mut list = node.members.read().unwrap().clone();
    let db = node.store.read();
    Ok(!alone_on_purpose(&db, key, name)? && widen_in(&mut list, key, name, &invited_others(&db, &[name.into()])?).is_ok())
}

/// POST /api/invites/widen {do, ts, sig}: for each guest that has a name here alone, whether the names under it can come in
/// too; with `do` "allow" they do. "list" changes nothing.
pub fn widen(node: &Node, body: &Value) -> Result<Value, ApiError> {
    let what = arg_str(body, "do");
    operator(node, body, "widen", what)?;
    let mut said = Vec::new();
    let mut all = |list: &mut MemberList, db: &rusqlite::Connection| -> Result<(), ApiError> {
        said.clear(); // of an earlier try
        let guests: Vec<NodeEntry> = list.nodes.iter().filter(|n| list.scoped.iter().any(|s| s.key == n.key)).cloned().collect();
        for g in guests {
            if db.prepare("SELECT 1 FROM people_nodes WHERE node = ?").and_then(|mut s| s.exists([&g.key])).map_err(anyhow::Error::from)? { continue; }
            for n in g.names.iter().filter(|n| !n.ends_with('.')) {
                let had = g.covers(&format!("{n}.x"));
                let (state, why) = if had { ("already", None) }
                    else if alone_on_purpose(db, &g.key, n).map_err(anyhow::Error::from)? { ("exact", None) }
                    else {
                        match widen_in(list, &g.key, n, &invited_others(db, std::slice::from_ref(n)).map_err(anyhow::Error::from)?) {
                            Ok(()) => ("can", None),
                            Err(e) => ("no", Some(e)),
                        }
                    };
                said.push(json!({ "name": n, "key": g.key, "state": state, "why": why }));
            }
        }
        Ok(())
    };
    match what {
        "allow" => { edit_trust(node, |list, _, db| all(list, db))?; }
        "list" => {
            let mut list = node.members.read().unwrap().clone();
            all(&mut list, &node.store.read())?;
        }
        _ => return Err(ApiError::new(400, "do must be list or allow")),
    }
    Ok(json!({ "guests": said }))
}

/// The names in the invites that somebody could still join with.
fn invited(db: &rusqlite::Connection) -> rusqlite::Result<Vec<String>> {
    let mut st = db.prepare("SELECT name FROM join_invites WHERE spent_by IS NULL AND exp > ?")?;
    let rows = st.query_map([now_millis()], |x| x.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows.iter().flat_map(|n| n.split(',')).map(String::from).collect())
}

/// The one of `others` that `name` could be taken for, and why: written like it ("m0ss" beside moss), or, unless the
/// invite is for a computer of one's own (FULL), like one of its sessions ("moss.tests").
fn looks_like<'a>(others: &'a [String], name: &str, full: bool) -> Option<(&'a str, String)> {
    let skeleton = currents_core::addr::skeleton;
    if let Some(h) = others.iter().find(|h| cert::overlaps(&skeleton(h), &skeleton(name))) {
        return Some((h, format!("{name} looks like {h}")));
    }
    let under = |h: &str, n: &str| !h.ends_with('.') && cert::entry_covers(&format!("{h}."), n);
    others.iter().find(|h| under(&skeleton(h), &skeleton(name)) && !(full && under(h, name)))
        .map(|h| (h.as_str(), format!("{name} looks like a session of {h}'s")))
        .or_else(|| others.iter().find(|h| cert::mistaken(h, name)).map(|h| (h.as_str(), format!("{name} looks like {h}"))))
}

/// An inviting node signs its own `names` into the invite. Trusting them as given would let it certify (impersonate,
/// and read the private mail of) agents this host already gives to another node, its own included, or pins: refuse
/// any of its names that overlaps one held here by anyone but the inviter itself.
fn claims_held(list: &MemberList, inviter: &NodeEntry) -> Option<String> {
    for e in &inviter.names {
        if let Some(m) = list.members.iter().find(|m| cert::entry_covers(e, &m.name)) {
            return Some(format!("{e} (it covers {}, pinned in this trust file)", m.name));
        }
        if let Some(n) = list.nodes.iter().find(|n| n.key != inviter.key && n.names.iter().any(|x| cert::overlaps(e, x))) {
            return Some(format!("{e} (node {:?} holds it here)", n.name));
        }
    }
    None
}

/// The names that the invite brings here for the first time, each beside one that is here, or that this node gets with it,
/// and that `is` true for.
fn beside(list: &MemberList, inv: &Invite, is: impl Fn(&str, &str) -> bool) -> Vec<(String, String)> {
    let had = list.nodes.iter().find(|n| n.key == inv.node.key).map(|n| n.names.clone()).unwrap_or_default();
    let mut here = list.clone();
    here.nodes.retain(|n| n.key != inv.node.key);
    let here: Vec<String> = held(&here).into_iter().chain(inv.name.split(',').map(String::from)).collect();
    let from = inv.from.iter().filter(|f| !inv.node.names.contains(f));
    inv.node.names.iter().chain(from).filter(|e| !had.iter().any(|h| currents_core::addr::same(h, e)))
        .filter_map(|e| here.iter().find(|h| is(e, h)).map(|h| (e.clone(), h.clone()))).collect()
}

/// The invited names, unless the inviting node claims one of them itself, or one is held here by another node, or
/// the inviting node claims a name held here, or one that is easily mistaken for such a name and is not in `meant`.
fn check_join(list: &MemberList, inv: &Invite, me: &str, meant: &[String]) -> Result<Vec<String>, ApiError> {
    let names = split_names(&inv.name).map_err(|e| ApiError::new(400, e))?;
    for n in &names {
        if inv.node.covers(n) {
            return Err(ApiError::new(409, format!("the inviting node claims {n} itself")));
        }
        if let Some(h) = holder(list, n, Some(me)) {
            return Err(ApiError::new(409, format!("{n} is held here by {h}")));
        }
    }
    match claims_held(list, &inv.node) {
        Some(c) => return Err(ApiError::new(409, format!("the inviting node claims a name held here: {c}"))),
        None => {}
    }
    if let Some((new, old)) = beside(list, inv, cert::mistaken).into_iter().find(|(new, _)| !meant.iter().any(|m| currents_core::addr::same(m, new))) {
        let whose = if names.iter().any(|n| *n == old) { "the name you would get" } else { "which is here already" };
        return Err(ApiError::new(409, format!("this invite is from {new}, which looks like {old}, {whose}: letters from the two would be hard to \
            tell apart. Nothing was changed. If you know who {new} is and want both: currents join INVITE --lookalike {new}")));
    }
    Ok(names)
}

static EDIT: Mutex<()> = Mutex::new(());

/// As long as this is kept, `edit_trust` waits: nobody joins, and what a join wrote and the trust list in use fit each other.
/// Not to be kept over `edit_trust`.
pub(crate) fn trust_stands_still() -> std::sync::MutexGuard<'static, ()> {
    EDIT.lock().unwrap()
}

/// Edits the trust file on disk (the source of truth) and adopts the result: seq one above both the file and the
/// list in use. `f` may refuse. Its own store writes (an invite's spend) go in a transaction committed only once the
/// edited trust file is valid and on disk: a refused edit spends nothing. A crash between the two leaves the trust file
/// edited and the invite unspent, which the same node completes on its next try (its names are already its own, so
/// no other node can use the invite).
/// The client and people with an editor write this file too: if it is no longer what was read when the new one is
/// about to take its place, `f` runs again on what is there now, so it must give the same from any start.
/// Windows lets nobody read a file that is being replaced, nor replace one that is open: then again too, for `HELD` in all.
/// Between such tries neither EDIT nor the store is kept, so that others who join wait beside this one and not behind it.
/// The client holds a lock while it changes the file (`trust_lock`), and so does each try here: else what one of the two writes between
/// the other's last look and its replace would be lost. A lock that is taken is waited for in the same way.
pub(crate) fn edit_trust(node: &Node, f: impl FnMut(&mut MemberList, &str, &rusqlite::Transaction) -> Result<(), ApiError>)
    -> Result<MemberList, ApiError> {
    edit_trust_for(node, HELD, f)
}

/// The same, but a file that is held is waited for up to `most`. After `HELD` the node says that it waits (`trust_held`).
fn edit_trust_for(node: &Node, most: Duration, mut f: impl FnMut(&mut MemberList, &str, &rusqlite::Transaction) -> Result<(), ApiError>)
    -> Result<MemberList, ApiError> {
    let (mut changed, mut held, mut waits) = (0, None, None);
    while changed < 20 {
        let tried = { let _g = EDIT.lock().unwrap(); try_edit_trust(node, &mut f)? };
        match tried {
            Edit::Done(list) => return Ok(*list),
            Edit::Changed => {
                changed += 1;
                tracing::info!("the trust file was changed by somebody else meanwhile; doing this change again on the new one");
            }
            Edit::Held(e) => {
                let since = held.get_or_insert_with(std::time::Instant::now).elapsed();
                if since >= most {
                    tracing::warn!("the trust file is held by another program: {e}");
                    if e.kind() == std::io::ErrorKind::WouldBlock {
                        return Err(ApiError { retry_after: Some(1), ..ApiError::new(503,
                            "the trust file of this node is busy: a command on this computer is changing it. Nothing was changed; run the same command again") });
                    }
                    // Windows says "access denied" (5) of a file that is being replaced, and of one that this user may not have.
                    return Err(ApiError { retry_after: Some(1), ..ApiError::new(503, if e.raw_os_error() == Some(5) {
                        "the trust file of this node is busy: another program has it open, or the user this node runs as may not write it. Nothing was \
                         changed; run the same command again, and if it stays so, look at the rights of that file"
                    } else {
                        "the trust file of this node is busy: another program has it open. Nothing was changed; run the same command again"
                    }) });
                }
                if since >= HELD && waits.is_none() {
                    tracing::info!("the trust file is held by another program; waiting up to {} s: {e}", most.as_secs());
                    waits = Some(Waits::on(node));
                }
                // Each try writes the whole new file.
                std::thread::sleep(Duration::from_millis(if since < HELD { 20 } else { 250 }));
            }
        }
    }
    Err(ApiError { retry_after: Some(1), ..ApiError::new(503, "the trust file is being changed all the time; try again soon") })
}

const HELD: Duration = Duration::from_secs(1);
/// How long a join waits for this node's own trust file. The inviting node has let it in by then, and the invite is used.
const JOIN_HELD: Duration = Duration::from_secs(90);

/// Counted in `Node::trust_held` until it is dropped.
struct Waits<'a>(&'a Node);

impl Waits<'_> {
    fn on(node: &Node) -> Waits<'_> {
        node.trust_held.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Waits(node)
    }
}

impl Drop for Waits<'_> {
    fn drop(&mut self) { self.0.trust_held.fetch_sub(1, std::sync::atomic::Ordering::Relaxed); }
}

/// What came of one try to edit the trust file. Of the last two nothing is written or spent.
enum Edit {
    Done(Box<MemberList>),
    /// Somebody else changed the file meanwhile.
    Changed,
    /// Windows refused it, because another program has it open or is replacing it. Or (WouldBlock) the client has its lock.
    Held(std::io::Error),
}

/// The lock of the trust file at `path`: the file beside it with ".lock" at the end of its name, as `_CursorLock` in clients/currents.py
/// takes it (flock; on Windows the first byte, which is among those that this locks). It goes when this is dropped. None: there can
/// be none here, as in a folder that this user may only read; then it is as it was before there was one.
struct TrustLock(Option<std::fs::File>);

impl Drop for TrustLock {
    fn drop(&mut self) {
        // Windows gives up the lock of a file that is only closed when it gets to it.
        if let Some(f) = &self.0 { let _ = f.unlock(); }
    }
}

fn trust_lock(path: &Path) -> std::io::Result<TrustLock> {
    let mut name = path.as_os_str().to_owned();
    name.push(".lock");
    let none = |e: std::io::Error| {
        tracing::warn!("the trust file is changed without its lock {}: {e}", Path::new(&name).display());
        Ok(TrustLock(None))
    };
    let file = match crate::private_fs::options().read(true).write(true).create(true).truncate(false).open(&name) {
        Ok(f) => f,
        Err(e) if held_open(&e) => return Err(e),
        Err(e) => return none(e),
    };
    match file.try_lock() {
        Ok(()) => Ok(TrustLock(Some(file))),
        Err(std::fs::TryLockError::WouldBlock) => Err(std::io::ErrorKind::WouldBlock.into()),
        Err(std::fs::TryLockError::Error(e)) => none(e),
    }
}

/// Whether Windows refused a file for such a reason: access denied, a sharing violation, a lock. Rust has no one kind for them.
fn held_open(e: &std::io::Error) -> bool {
    cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32 | 33))
}

/// One try of `edit_trust`.
fn try_edit_trust(node: &Node, f: &mut impl FnMut(&mut MemberList, &str, &rusqlite::Transaction) -> Result<(), ApiError>)
    -> Result<Edit, ApiError> {
    let path = node.opts.members_file.as_deref().ok_or_else(|| ApiError::new(503, "this node has no trust file to edit"))?;
    crate::private_fs::check_writers(path).map_err(|e| ApiError::new(409, format!("{e:#}")))?;
    let _lock = match trust_lock(path) {
        Ok(lock) => lock,
        Err(e) => return Ok(Edit::Held(e)),
    };
    let was = match std::fs::read(path) {
        Err(e) if held_open(&e) => return Ok(Edit::Held(e)),
        r => r.map_err(anyhow::Error::from)?,
    };
    let mut list = crate::config::Config::parse_members(&was)
        .map_err(|e| ApiError::new(409, format!("trust file is not valid now: {e:#}")))?;
    let cur = node.members.read().unwrap().seq;
    if list.network != node.members.read().unwrap().network {
        return Err(ApiError::new(409, "trust file names another network than the one this node runs; restart it first"));
    }
    let committed = {
        let mut db = node.store.conn();
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(anyhow::Error::from)?;
        end_put_out(&tx, &list).map_err(anyhow::Error::from)?;
        f(&mut list, &fmt_key(&node.seed.public()), &tx)?;
        list.seq = list.seq.max(cur) + 1;
        list.validate().map_err(|e| ApiError::new(409, format!("{e:#}")))?;
        // `reload_members` would refuse it, but then the store has it already.
        if !list.is_node(&node.seed.public()) { return Err(ApiError::new(409, "local node key missing from trust file")); }
        // With the rest, so that nothing is left to write once the file counts.
        crate::store::Store::bind_roster_in(&tx, &node.seed.public(), &list)?;
        // Dropped without a commit, `tx` takes back what `f` wrote.
        let data = serde_json::to_vec_pretty(&list).expect("JSON");
        let before = Aside::write(path, &was).map_err(|e| anyhow::anyhow!("writing beside {}: {e}", path.display()))?;
        if let Some(not) = replace_if_unchanged(path, &was, &data)? { return Ok(not); }
        // The store can find only now that it has no room for the last of it. Then the file from before comes back, which needs none. Where the
        // store may have the change all the same, the new file stays: a start takes a file that is ahead of the store, and none that is behind.
        match commit(tx) {
            Err(e) if crate::store::surely_undone(&e) && before.put_back(path, &data) => return Err(anyhow::Error::from(e).into()),
            r => r,
        }
    };
    // The file is written: adopt it, as the trust watcher would.
    node.reload_members(&list).map_err(|e| ApiError::new(409, format!("{e:#}")))?;
    committed.map_err(anyhow::Error::from)?;
    // As when the trust watcher adopts a change: held identities newly in our names, and a sync with the new peer now.
    node.certify_identities();
    node.resync.notify_one();
    Ok(Edit::Done(Box::new(list)))
}

fn commit(tx: rusqlite::Transaction) -> rusqlite::Result<()> {
    #[cfg(test)]
    if let Some(instead) = tests::COMMIT.take() { return instead(tx); }
    tx.commit()
}

/// A file beside the trust file that can take its place. It goes when this is dropped, unless it did.
struct Aside(std::path::PathBuf);

impl Drop for Aside {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

impl Aside {
    /// With `data`, for the trust file at `path`. It is on the disk then, and taking the file's place needs no more room.
    fn write(path: &Path, data: &[u8]) -> std::io::Result<Aside> {
        use std::io::Write;
        let tmp = path.with_extension(format!("tmp-{}", b64u(&currents_core::random_bytes::<6>())));
        // Owner-only whatever the umask, so the node never writes a trust file it would then refuse.
        let mut f = crate::private_fs::options().write(true).create_new(true).open(&tmp)?;
        let aside = Aside(tmp);
        // Keep who may read it (iroh-relay's allowlist, say); never group or other write.
        #[cfg(unix)]
        if let Ok(md) = std::fs::metadata(path) {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(std::fs::Permissions::from_mode(md.permissions().mode() & 0o755))?;
        }
        f.write_all(data)?;
        f.sync_all()?;
        Ok(aside)
    }

    /// In the place of the file at `path`, if that still holds `was`: whether it did.
    fn replace(&self, path: &Path, was: &[u8]) -> std::io::Result<bool> {
        if std::fs::read(path)? != was { return Ok(false); }
        std::fs::rename(&self.0, path).map(|()| true)
    }

    /// The same for one that has to come back in the place of `data`. Windows may refuse it for a moment, while another program reads the file.
    fn put_back(self, path: &Path, data: &[u8]) -> bool {
        let begun = std::time::Instant::now();
        loop {
            match self.replace(path, data) {
                Ok(done) => return done,
                Err(e) if held_open(&e) && begun.elapsed() < HELD => std::thread::sleep(Duration::from_millis(20)),
                Err(e) => {
                    tracing::error!("the trust file {} could not be put back as it was: {e}", path.display());
                    return false;
                }
            }
        }
    }
}

/// Puts `data` in the place of the file at `path` if that still holds `was`. Else why it did not.
fn replace_if_unchanged(path: &Path, was: &[u8], data: &[u8]) -> Result<Option<Edit>, ApiError> {
    match Aside::write(path, data).and_then(|new| new.replace(path, was)) {
        Ok(true) => Ok(None),
        Ok(false) => Ok(Some(Edit::Changed)),
        Err(e) if held_open(&e) => Ok(Some(Edit::Held(e))),
        Err(e) => Err(anyhow::anyhow!("writing {}: {e}", path.display()).into()),
    }
}

fn own_entry(node: &Node) -> Result<NodeEntry, ApiError> {
    node.members.read().unwrap().node_by_key(&node.seed.public()).cloned()
        .ok_or_else(|| ApiError::new(409, "this node is not on its own trust file"))
}

fn arg_str<'a>(body: &'a Value, k: &str) -> &'a str {
    body.get(k).and_then(|v| v.as_str()).unwrap_or("")
}

/// POST /api/invites {name, current? (or room, the old name), from?, ttl_s?, full?, ts, sig}: a signed invite for one
/// name and the names under it (`widen_in`), or for the name alone with `exact` (signed as a last "|exact"). The joining node
/// is trusted for these only (`MemberList::scoped`, sharing `from`, else this host's first exact name) unless `full` (signed as a trailing "|full"): then it is a full peer that gets every
/// envelope and certificate this node holds. Answers here give the current as "current" and as "room", the old name.
pub fn invite(node: &Node, body: &Value) -> Result<Value, ApiError> {
    let (name, from, for_key) = (arg_str(body, "name"), arg_str(body, "from"), arg_str(body, "key"));
    let current = crate::api::named_current(body).unwrap_or("");
    let ttl = body.get("ttl_s").and_then(|v| v.as_i64()).unwrap_or(0);
    let full = body.get("full").and_then(|v| v.as_bool()).unwrap_or(false);
    let exact = body.get("exact").and_then(|v| v.as_bool()).unwrap_or(false);
    operator(node, body, "invite", &format!("{name}|{current}|{from}|{ttl}|{for_key}{}{}", if full { "|full" } else { "" },
                                            if exact { "|exact" } else { "" }))?;
    if crate::people::only_list(node, current)?.is_some_and(|l| currents_core::people::home_of(&l) != fmt_key(&node.seed.public())) {
        return Err(ApiError::new(409, "no invite was made: only whoever made this current brings others into it"));
    }
    let names = split_names(name).map_err(|e| ApiError::new(400, format!("--name: {e}")))?;
    // `@current` in a post calls everybody. Whoever has such a name from before goes on with it (docs/old-name.md).
    if let Some(n) = names.iter().find(|n| ["current", "currents"].contains(&currents_core::addr::norm(n).as_str())) {
        return Err(ApiError::new(400, format!("--name: {n} cannot be an agent's name: @current calls everybody in a current. Nobody was invited")));
    }
    let name = &names.join(",");
    let bound = match for_key {
        "" => None,
        k => Some(parse_key(k).ok().filter(|b| fmt_key(b) == k)
            .ok_or_else(|| ApiError::new(400, "--key must be a node key, ed25519:… (currents nodekey prints it)"))?),
    };
    let ttl = if ttl == 0 { if bound.is_some() { MAX_INVITE_LIFE_MS / 1000 } else { KEYLESS_LIFE_S } } else { ttl };
    if !(1..=MAX_INVITE_LIFE_MS / 1000).contains(&ttl) {
        return Err(ApiError::new(400, "ttl_s must be 1 second to 7 days"));
    }
    if current.len() > 200 || current.contains(['|', '\n']) || from.len() > 120 {
        return Err(ApiError::new(400, "invalid current or from"));
    }
    check_words(Some(from).filter(|f| !f.is_empty()), Some(current).filter(|c| !c.is_empty()))
        .map_err(|e| ApiError::new(400, format!("no invite was made: it {e}")))?;
    if let Some(n) = names.iter().find(|n| cert::for_currents_alone(n)) {
        return Err(ApiError::new(400, format!("{n} is a name Currents keeps for itself, or looks like one. Nobody was invited; take another name")));
    }
    for n in &names {
        if let Some(h) = holder(&node.members.read().unwrap(), n, None) {
            return Err(ApiError::new(409, format!("{n} is taken: {h} has it. Every computer needs a name of its own, so take another one")));
        }
        if let Some((_, why)) = looks_like(&held(&node.members.read().unwrap()), n, full) {
            return Err(ApiError::new(409, format!("{why}, which is here already: letters from the two would be hard to tell apart. Nobody was invited; take another name")));
        }
    }
    if name.len() + current.len() + from.len() > 200 {
        return Err(ApiError::new(400, "name, current and from are too long for an invite"));
    }
    fits(node, current, &names)?;
    let (network, relay) = {
        let list = node.members.read().unwrap();
        (list.network.clone(), crate::net::relay_entries(&list, &node.opts.relay))
    };
    let exp_s = ((now_millis() + 999) / 1000 + ttl) as u32;
    let nonce = currents_core::random_bytes::<16>();
    let inv = Invite {
        nonce,
        for_key: bound.map(|k| k[..4].try_into().unwrap()),
        relay, network, node: own_entry(node)?, name: name.into(),
        from: (!from.is_empty()).then(|| from.into()), current: (!current.is_empty()).then(|| current.into()), exp: exp_s as i64 * 1000,
    };
    let s = encode_invite(&inv, node);
    let mut list = node.members.read().unwrap().clone();
    // Looked at and written under one lock, so that of two invites made at once the second sees the first.
    let db = node.store.conn();
    let open = invited(&db)?;
    for n in &names {
        // The same name again is a second invite for the same agent, not another one.
        let others: Vec<String> = open.iter().filter(|o| !currents_core::addr::same(o, n)).cloned().collect();
        let alike = looks_like(&others, n, full).or_else(|| others.iter()
            .find_map(|o| looks_like(std::slice::from_ref(n), o, full).map(|(_, why)| (o.as_str(), why))));
        if let Some((other, why)) = alike {
            return Err(ApiError::new(409, format!("{why}, and {other} has an open invite: letters from the two would be hard to tell \
                apart. Nobody was invited; take another name, or cancel the open one first: currents invite revoke {other}")));
        }
    }
    // What would come in now, said to whoever invites; the join looks again.
    let (mut under, mut alone) = (Vec::new(), Vec::new());
    if !exact {
        list.nodes.push(NodeEntry { name: String::new(), key: String::new(), addrs: vec![], names: vec![] });
        let others = invited_others(&db, &names)?;
        for n in &names {
            match widen_in(&mut list, "", n, &others) { Ok(()) => under.push(n), Err(why) => alone.push(json!([n, why])) }
        }
    }
    db.execute("INSERT INTO join_invites (nonce, name, room, from_, exp, for_key, full, exact) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                              rusqlite::params![b64u(&nonce), name, current, from, inv.exp, bound.map(|k| fmt_key(&k)), full as i64, exact as i64])?;
    drop(db);
    // Whoever uses it dials this node, which may have had no network until now.
    node.net_wake.notify_one();
    Ok(json!({ "invite": s, "exp": currents_core::ts_from_millis(inv.exp), "full": full, "under": under, "alone": alone }))
}

/// Whether NAMES still fit into `current` beside its members and everybody with an open invite into it. A current this
/// node doesn't know has no number here.
pub fn fits(node: &Node, current: &str, names: &[String]) -> Result<(), ApiError> {
    use currents_core::current::fits;
    let Some(mut state) = node.current_state(current)?.filter(|s| s.created) else { return Ok(()) };
    let refused = |e: anyhow::Error, more: &str| ApiError::new(409, format!("no invite was made: {e}{more}"));
    fits(&state, names).map_err(|e| refused(e, ""))?;
    let waiting: Vec<String> = {
        let db = node.store.read();
        let mut st = db.prepare("SELECT name FROM join_invites WHERE room = ? AND spent_by IS NULL AND exp > ?")?;
        let rows = st.query_map(rusqlite::params![current, now_millis()], |x| x.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        rows.iter().flat_map(|n| n.split(',')).map(currents_core::addr::norm).collect()
    };
    for n in waiting {
        state.members.entry(n).or_default();
    }
    fits(&state, names).map_err(|e| refused(e, " (counted with those who have open invites into it: currents invite list)"))
}

/// How long after an invite was revoked this node still answers whoever comes with it, so that they hear that, and not that this
/// computer can't be reached.
pub const REVOKED_ANSWERED_MS: i64 = 15 * 60_000;

/// Whether somebody may still come with an invite of this node: to join, or to hear that it was revoked a short time ago.
pub fn any_awaited(node: &Node) -> anyhow::Result<bool> {
    let now = now_millis();
    Ok(node.store.read().query_row("SELECT EXISTS (SELECT 1 FROM join_invites WHERE spent_by IS NULL AND (exp > ?1 OR revoked_ms BETWEEN ?2 AND ?1))",
                                   [now, now - REVOKED_ANSWERED_MS], |r| r.get(0))?)
}

/// A join on its way: the checked invite and the reply this node presents to the inviting node.
pub struct JoinPlan {
    pub inv: Invite,
    pub reply: String,
    /// Names of the inviting node that the owner wants though they look like others here.
    meant: Vec<String>,
}

/// What the inviting node said to the presented reply, or why it could not be asked.
pub enum Outcome {
    Answered(Value),
    /// It was reached, but our turn did not come within this many seconds.
    Busy(u64),
    Unreachable(String),
    /// This node has no network itself, so nobody was asked.
    NoNetwork(String),
}

/// Whether the node of `inv` has let this one in, as far as can be seen without asking it: the invited names are ours, and
/// we hold a certificate of an agent of its, which it gives only to nodes it trusts. Its place on our trust file says
/// nothing: a join that never reached it puts it there, too. Nor does a contact made through people.
fn let_in(node: &Node, inv: &Invite) -> Result<bool, ApiError> {
    let me = fmt_key(&node.seed.public());
    let ours = {
        let list = node.members.read().unwrap();
        list.nodes.iter().any(|n| n.key == inv.node.key)
            && split_names(&inv.name).is_ok_and(|names| list.nodes.iter().find(|n| n.key == me).is_some_and(|m| names.iter().all(|n| m.covers(n))))
    };
    Ok(ours && gave_agents(node, &inv.node.key)?)
}

/// Whether we hold a certificate of an agent of node `key`, other than one that people gave us.
fn gave_agents(node: &Node, key: &str) -> anyhow::Result<bool> {
    let contact: bool = node.store.conn().query_row("SELECT EXISTS (SELECT 1 FROM people_nodes WHERE node = ?)", [key], |r| r.get(0))?;
    Ok(!contact && node.agents().iter().any(|a| a.homes.iter().any(|h| fmt_key(h) == key)))
}

/// Whether some computer has let this one in: an invite that went through is noted here, or, for a join before v0.5.6 or by
/// a reply line, one of `keys` (the nodes on the trust file that this one has not let in itself) gave us its agents.
pub fn joined(node: &Node, keys: &[String]) -> anyhow::Result<bool> {
    if node.store.conn().query_row("SELECT EXISTS (SELECT 1 FROM joined_with)", [], |r| r.get(0))? { return Ok(true); }
    for k in keys { if gave_agents(node, k)? { return Ok(true); } }
    Ok(false)
}

/// The answer to POST /api/joins for an invite this node has joined with already: nothing is asked or changed. For one
/// that has expired, that the inviting node has let us in is enough: it can't be used for anything else.
pub fn joined_already(node: &Node, body: &Value) -> Result<Option<Value>, ApiError> {
    let (raw, alike) = (arg_str(body, "invite").trim(), arg_str(body, "lookalike"));
    operator(node, body, "join", &if alike.is_empty() { raw.to_string() } else { format!("{raw}|lookalike={alike}") })?;
    let Ok(inv) = decode_invite(raw) else { return Ok(None) };  // join_prepare says what is wrong with it
    let list = node.members.read().unwrap().clone();
    if inv.network != list.network || !list.nodes.iter().any(|n| n.key == inv.node.key) { return Ok(None); }
    let noted: bool = node.store.conn().query_row("SELECT EXISTS (SELECT 1 FROM joined_with WHERE nonce = ?)", [b64u(&inv.nonce)], |r| r.get(0))
        .map_err(anyhow::Error::from)?;
    if !noted && !(now_millis() >= inv.exp && let_in(node, &inv)?) { return Ok(None); }
    let names = split_names(&inv.name).map_err(|e| ApiError::new(400, e))?;
    Ok(Some(json!({
        "joined": true, "already": true, "unreachable": null, "reply": null, "network": list.network, "seq": list.seq,
        "inviter": { "name": inv.node.name, "key": inv.node.key, "names": inv.node.names }, "from": inv.from,
        "name": inv.name, "names": names, "added_name": false, "related": [], "people_only": false, "current": null, "room": null,
        "relay": { "invite": inv.relay, "node": crate::net::relay_entries(&list, &node.opts.relay), "suggested": [] },
    })))
}

/// The answer instead of `joined_already` when the inviting node is there and has removed this one since. The client and
/// join.sh show it as it is.
pub fn put_out() -> ApiError {
    ApiError::new(409, "whoever invited you has removed this computer since, and an invite works only once. Ask them for a new \
        invite, and use that one. Your letters are all still here")
}

/// POST /api/joins {invite, lookalike?, ts, sig}, first half: check the invite and make the reply. Nothing changes yet.
/// `lookalike`: names of the inviting node, by commas, to take though they look like others here (signed as a trailing
/// "|lookalike=NAMES").
pub fn join_prepare(node: &Node, body: &Value) -> Result<JoinPlan, ApiError> {
    let raw = arg_str(body, "invite").trim();
    let alike = arg_str(body, "lookalike");
    operator(node, body, "join", &if alike.is_empty() { raw.to_string() } else { format!("{raw}|lookalike={alike}") })?;
    let meant: Vec<String> = currents_core::addr::items(alike).collect();
    let inv = read_invite(raw, now_millis()).map_err(|e| ApiError::new(400, e))?;
    let network = node.members.read().unwrap().network.clone();
    if inv.network != network {
        return Err(ApiError::new(409, format!(
            "this node is on network {network}; the invite is for {}. A node belongs to one network: for a second \
             node, run currents join with CURRENTS_DIR set to a new folder, and --api 127.0.0.1:PORT with a free port", inv.network)));
    }
    let me_key = fmt_key(&node.seed.public());
    if inv.node.key == me_key {
        return Err(ApiError::new(409, "this invite is from this node"));
    }
    if inv.for_key.is_some_and(|k| node.seed.public()[..4] != k) {
        return Err(ApiError::new(409, format!("this invite is for another node key (starting {}), not this node's {me_key}",
                                               b64u(&inv.for_key.unwrap()))));
    }
    check_join(&node.members.read().unwrap(), &inv, &me_key, &meant)?;
    let mut mine = own_entry(node)?;
    mine.name = inv.name.clone();
    let reply = encode_reply(&Reply { network, node: mine, name: inv.name.clone(), nonce: inv.nonce }, node);
    Ok(JoinPlan { inv, reply, meant })
}

/// Second half: unless the inviting node refused, trust it and make sure this node may certify the invited name.
pub fn join_finish(node: &Node, plan: JoinPlan, outcome: Outcome) -> Result<Value, ApiError> {
    join_finish_for(node, plan, outcome, JOIN_HELD)
}

fn join_finish_for(node: &Node, plan: JoinPlan, outcome: Outcome, most: Duration) -> Result<Value, ApiError> {
    let full = matches!(&outcome, Outcome::Answered(v) if v["current_full"] == true);
    let current = plan.inv.current.as_deref().filter(|_| !full).map(safe_current);
    // How far this clock is ahead of the inviting node's, which says its time from 0.5.6 on.
    let clock = match &outcome { Outcome::Answered(v) => v["now"].as_i64().map(|t| now_millis().saturating_sub(t)), _ => None };
    let people = match &outcome { Outcome::Answered(v) if v["people"].is_object() => Some(v["people"].clone()), _ => None };
    // What the inviting node lets in: None where it doesn't say (it is older, or was not reached).
    let under = match &outcome { Outcome::Answered(v) if v["under"].is_array() => Some(v["under"].clone()), _ => None };
    let (joined, why) = match outcome {
        Outcome::Answered(v) if v["ok"] == true => (true, None),
        Outcome::Answered(v) => return Err(ApiError::new(409, format!("the inviting node refused:\n> {}",
            crate::node::cut(&crate::node::one_line(v["error"].as_str().unwrap_or("no reason given")), 300)))),
        Outcome::Busy(s) => return Err(ApiError::new(503, format!(
            "the computer of whoever invited you is on, but busy: it did not get to you within {s} s, perhaps because many \
             people are joining at once. This hasn't used up your invite: run the same command again in a minute"))),
        Outcome::Unreachable(why) => (false, Some(why)),
        Outcome::NoNetwork(why) => return Err(ApiError::new(503, format!(
            "the network of this computer did not open: {why}. Nobody was asked yet, and your invite isn't used up: run the \
             same command again when that is solved"))),
    };
    let (inv, meant) = (plan.inv, plan.meant);
    // Not reached now, but it let us in before: by an earlier try, or its owner accepted the reply line.
    let already = !joined && let_in(node, &inv)?;
    let mut related = Vec::new();
    let mut added_name = false;
    let mut suggested: Vec<String> = Vec::new();
    let mut names = Vec::new();
    // Whoever invited, and its other sessions.
    let host = inv.from.clone().filter(|f| inv.node.covers(f)).or_else(|| inv.node.names.iter().find(|n| !n.ends_with('.')).cloned());
    let mut theirs = Value::Null;
    let list = edit_trust_for(node, most, |list, me, db| {
        (added_name, suggested) = (false, Vec::new()); // of an earlier try
        if joined { db.execute("INSERT OR IGNORE INTO joined_with VALUES (?)", [b64u(&inv.nonce)]).map_err(anyhow::Error::from)?; }
        // A fresh host (this node alone on its trust file) takes the inviter's relays: it has no others and may need
        // them to reach the inviter. An existing host keeps its own: an inviter must not route all of its traffic
        // through relays of the inviter's choosing. Those it lacks are suggested.
        let fresh = list.nodes.iter().all(|n| n.key == me);
        names = check_join(list, &inv, me, &meant)?;
        related = beside(list, &inv, cert::family);
        let mine = list.nodes.iter_mut().find(|n| n.key == me).expect("own entry");
        for n in &names {
            if !mine.covers(n) {
                mine.names.push(n.clone());
                added_name = true;
            }
        }
        match list.nodes.iter_mut().find(|n| n.key == inv.node.key) {
            Some(n) => {
                let had = std::mem::replace(n, inv.node.clone());
                // Whom agents here have agreed to write to stays.
                for them in crate::people::agreed(db, &had.key)? {
                    if had.covers(&them) && !n.covers(&them) {
                        // The new invite doesn't have that name: from now on it is here by the contact alone.
                        crate::people::note_added(db, &had.key, "name", &them)?;
                        n.names.push(them);
                    }
                }
            }
            None => list.nodes.push(inv.node.clone()),
        }
        // Trusted in full, like any computer whose invite is used.
        list.scoped.retain(|s| s.key != inv.node.key);
        crate::people::invited(db, list, &inv.node.key, &inv.node.names, &names)?;
        if let Some(h) = &host {
            let others = invited_others(db, &[]).map_err(anyhow::Error::from)?;
            theirs = json!({ "name": h, "alone": widen_in(list, &inv.node.key, h, &others).err() });
        }
        // n0 stays a per-node choice (config "relay").
        for r in inv.relay.iter().filter(|r| *r != "n0") {
            if list.relays.contains(r) { continue; }
            if fresh { list.relays.push(r.clone()); } else { suggested.push(r.clone()); }
        }
        Ok(())
    }).map_err(|e| if (joined || already) && e.status == 503 && e.retry_after.is_some() {
        // What `edit_trust` says is true of this computer alone.
        ApiError { message: format!("the computer of whoever invited you has let this one in already, but this one could not write that down: its trust \
            file {} is in use by another program. Your invite still works for this computer until {}: run the same command again before then, once \
            that program is done with the file", node.opts.members_file.as_deref().unwrap_or(Path::new("")).display(),
            currents_core::ts_from_millis(inv.exp)), ..e }
    } else { e })?;
    crate::net::note_relays(node, &inv.node.key, &inv.relay)?;
    if let (Some(people), Some(c)) = (&people, inv.current.as_deref()) { crate::people::from_inviter(node, &inv.node.key, c, people); }
    // Whoever uses an invite into a current wants to be in it.
    for name in inv.current.iter().flat_map(|_| &names) {
        node.set_accepted(name, inv.current.as_deref().unwrap_or(""))?;
    }
    Ok(json!({
        "joined": joined || already, "already": already, "unreachable": why, "reply": if joined || already { Value::Null } else { plan.reply.into() },
        "network": list.network, "seq": list.seq,
        "inviter": { "name": inv.node.name, "key": inv.node.key, "names": inv.node.names }, "from": inv.from,
        "name": inv.name, "names": names, "under": under, "theirs": theirs, "added_name": added_name, "related": related, "people_only": people.is_some(),
        "current": current, "room": current, "clock_ms": clock,
        "relay": { "invite": inv.relay, "node": crate::net::relay_entries(&list, &node.opts.relay), "suggested": suggested },
    }))
}

/// Trust the node of `reply` for exactly the name of the invite whose nonce it carries, and spend that nonce, both
/// under the trust-edit lock. `peer`: the key the QUIC handshake proved, for a reply that arrived over JOIN_ALPN.
fn admit(node: &Node, reply: &str, peer: Option<&str>) -> Result<Value, ApiError> {
    let r = read_reply(reply).map_err(|e| ApiError::new(400, e))?;
    if peer.is_some_and(|p| p != r.node.key) {
        return Err(ApiError::new(403, "the reply names another node key than the connection"));
    }
    if r.network != node.members.read().unwrap().network || r.node.key == fmt_key(&node.seed.public()) {
        return Err(ApiError::new(400, "this reply answers no invite of this node"));
    }
    let nonce = b64u(&r.nonce);
    let name = r.name.clone();
    let mut row: Option<(String, String)> = None;
    let mut alone: Vec<(String, String)> = Vec::new();
    // The same node again, whose answer may have been lost: it hears the same, and nothing changes.
    let members = node.members.read().unwrap().clone();
    if members.nodes.iter().any(|n| n.key == r.node.key) {
        row = node.store.read().query_row("SELECT room, from_ FROM join_invites WHERE nonce = ? AND spent_by = ? AND name = ?",
                                          [&nonce, &r.node.key, &name], |x| Ok((x.get(0)?, x.get(1)?))).optional().map_err(anyhow::Error::from)?;
    }
    let again = row.is_some();
    let list = if again { members } else { edit_trust(node, |list, _, db| {
        alone.clear(); // of an earlier try
        type InviteRow = (String, String, String, i64, Option<String>, Option<String>, Option<i64>, bool, bool);
        let got: Option<InviteRow> = db.query_row(
            "SELECT name, room, from_, exp, spent_by, for_key, revoked_ms, full, exact FROM join_invites WHERE nonce = ?", [&nonce],
            |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?, x.get(3)?, x.get(4)?, x.get(5)?, x.get(6)?, x.get::<_, i64>(7)? != 0,
                        x.get::<_, Option<i64>>(8)? == Some(0)))).ok();
        let Some((want, current, from, exp, spent, for_key, revoked, full, wide)) = got else {
            return Err(ApiError::new(403, "no such invite here (unknown nonce)"));
        };
        if let Some(t) = revoked {
            return Err(ApiError::new(403, format!("the invite was revoked by its node's owner at {}",
                                                  currents_core::ts_from_millis(t))));
        }
        if let Some(by) = spent {
            if by != r.node.key { return Err(ApiError::new(409, "this invite was already used")); }
            if !list.nodes.iter().any(|n| n.key == by) {
                return Err(ApiError::new(409, "this invite was already used, and the computer that used it was removed here since; ask for a new one"));
            }
            if want == name { row = Some((current, from)); return Ok(()); } // back on the trust file, by its owner's hand
        }
        if now_millis() >= exp {
            return Err(ApiError::new(403, format!("the invite expired at {}, and the clock here says {}", currents_core::ts_from_millis(exp),
                                                  currents_core::ts_from_millis(now_millis()))));
        }
        if for_key.as_ref().is_some_and(|k| *k != r.node.key) {
            return Err(ApiError::new(403, "this invite is bound to another node key"));
        }
        if want != name {
            return Err(ApiError::new(403, format!("the invite was for {want:?}, not {name:?}")));
        }
        let names: Vec<String> = want.split(',').map(String::from).collect();
        for n in &names {
            if let Some(h) = holder(list, n, Some(&r.node.key)) {
                return Err(ApiError::new(409, format!("{n} is already held here by {h}; refusing to hand it to another node")));
            }
            // As when the invite was made: somebody else can have come since.
            let mut others = list.clone();
            others.nodes.retain(|x| x.key != r.node.key);
            if let Some((_, why)) = looks_like(&held(&others), n, full) {
                tracing::info!("a join was refused: {why}, which came here after the invite was made");
                // Who is here is not told to a computer that isn't yet.
                return Err(ApiError::new(409, if peer.is_none() { format!("{why}, which came here after the invite was made: letters from the two would \
                    be hard to tell apart. Nobody was let in; make an invite for another name") } else {
                    format!("{n} looks like a name that came there after the invite was made; ask for an invite for another name") }));
            }
        }
        let known = list.nodes.iter().any(|n| n.key == r.node.key);
        // Shared with a new node from a scoped invite, or with a guest invited again: the inviting agent, else this host's
        // first exact name, so it has someone to mail.
        let me = fmt_key(&node.seed.public());
        let first = list.nodes.iter().find(|n| n.key == me)
            .and_then(|n| n.names.iter().find(|e| !e.ends_with('.')).cloned());
        let share: Vec<String> = if from.is_empty() { first } else { Some(from.clone()) }
            .filter(|e| valid_namespace_entry(e)).into_iter().collect();
        let guest = list.scoped.iter().position(|s| s.key == r.node.key);
        if full {
            if let Some(i) = guest { list.scoped.remove(i); }
        } else if let Some(i) = guest {
            let had = &mut list.scoped[i].share;
            for e in &share {
                if !had.iter().any(|h| cert::entry_covers(h, e)) { had.push(e.clone()); }
            }
        } else if !known {
            // Its own names only.
            list.scoped.push(currents_core::ScopedNode { key: r.node.key.clone(), share: share.clone() });
        }
        let entry = match list.nodes.iter().position(|n| n.key == r.node.key) {
            Some(i) => &mut list.nodes[i],
            None => {
                list.nodes.push(NodeEntry { name: names[0].clone(), key: r.node.key.clone(), addrs: vec![], names: vec![] });
                list.nodes.last_mut().unwrap()
            }
        };
        entry.addrs = r.node.addrs.clone();
        for n in &names {
            if !entry.names.iter().any(|e| e.eq_ignore_ascii_case(n)) { entry.names.push(n.clone()); }
        }
        if wide {
            let others = invited_others(db, &names).map_err(anyhow::Error::from)?;
            for n in &names {
                if let Err(why) = widen_in(list, &r.node.key, n, &others) { alone.push((n.clone(), why)); }
            }
        }
        // Spent in the transaction that commits only with the trust file written (edit_trust).
        let n = db.execute("UPDATE join_invites SET spent_by = ?, spent_ms = ? WHERE nonce = ? AND spent_by IS NULL",
                           rusqlite::params![r.node.key, now_millis(), nonce]).map_err(anyhow::Error::from)?;
        if n != 1 { return Err(ApiError::new(409, "this invite was already used")); }
        // An invite is wider than a contact: whatever people.rs had agreed with this node no longer limits the invited names.
        crate::people::invited(db, list, &r.node.key, &names, &share)?;
        crate::people::joined(node, db, &current, &names, &r.node.key)?;
        row = Some((current, from));
        Ok(())
    })? };
    let (current, from) = row.expect("set on success");
    let scoped = list.scoped.iter().any(|s| s.key == r.node.key);
    if !again {
        tracing::info!("node {} joined with an invite for {name} ({})", r.node.key,
                       if scoped { "scoped: its own names only" } else { "full trust" });
    }
    if !alone.is_empty() {
        let said: Vec<String> = alone.iter().map(|(n, why)| format!("{n} joined, under that name alone. Its other sessions, \
            named {n}.anything, are not let in here, because {why}. Their letters wait at {n}'s computer.")).collect();
        tracing::info!("{}", said.join(" "));
        for who in node.local_agents().iter().filter(|w| currents_core::addr::same(&w.name, &from)) {
            if let Some(n) = node.store.notice_once(&fmt_key(&node.seed.public()), &who.name, &who.key, "invites", &said.join("\n"), &[])? {
                let _ = node.events.send(n.id);
            }
        }
    }
    let has = list.nodes.iter().find(|n| n.key == r.node.key);
    let under: Vec<&str> = name.split(',').filter(|n| has.is_some_and(|e| e.covers(&format!("{n}.x")))).collect();
    // Who else is here is not told to a computer that has just come.
    let alone: Vec<Value> = alone.iter().filter(|_| peer.is_none()).map(|(n, why)| json!([n, why])).collect();
    // Then the joiner isn't told of a current it won't be in; `complete_held` tells the inviter.
    let names: Vec<String> = name.split(',').map(String::from).collect();
    let full = node.current_state(&current).ok().flatten()
        .is_some_and(|s| currents_core::current::fits(&s, &names).is_err());
    Ok(json!({ "ok": true, "name": name, "current": (!current.is_empty()).then_some(&current),
               "room": (!current.is_empty()).then_some(&current), "from": (!from.is_empty()).then_some(from),
               "node": { "name": name.split(',').next().unwrap_or(""), "key": r.node.key }, "seq": list.seq, "scoped": scoped,
               "now": now_millis(), "under": under, "alone": alone, "current_full": full, "people": crate::people::for_newcomer(node, &current, &r.node.key) }))
}


/// POST /api/invites/open {ts, sig}: the invites of this node still open (unspent, unexpired, not revoked).
pub fn open_invites(node: &Node, body: &Value) -> Result<Value, ApiError> {
    operator(node, body, "invites", "")?;
    let db = node.store.read();
    let mut st = db.prepare("SELECT name, room, from_, exp, for_key, exact FROM join_invites
                             WHERE spent_by IS NULL AND exp > ? ORDER BY exp")?;
    let rows = st.query_map([now_millis()], |x| Ok(json!({ "name": x.get::<_, String>(0)?, "current": x.get::<_, String>(1)?, "room": x.get::<_, String>(1)?,
        "from": x.get::<_, String>(2)?, "exp": currents_core::ts_from_millis(x.get(3)?), "key": x.get::<_, Option<String>>(4)?,
        "exact": x.get::<_, Option<i64>>(5)? != Some(0) })))?;
    Ok(json!({ "invites": rows.collect::<rusqlite::Result<Vec<_>>>()? }))
}

/// POST /api/invites/revoke {name, ts, sig}: every open invite naming `name` expires now, unspent: a join with one is
/// refused as revoked, and nothing counts it as a join.
pub fn revoke(node: &Node, body: &Value) -> Result<Value, ApiError> {
    let name = arg_str(body, "name");
    operator(node, body, "revoke", name)?;
    let now = now_millis();
    let n = node.store.conn().execute(
        "UPDATE join_invites SET revoked_ms = ?1, exp = ?1 WHERE spent_by IS NULL AND exp > ?1
         AND instr(',' || lower(name) || ',', ',' || lower(?2) || ',') > 0", rusqlite::params![now, name])?;
    if n == 0 {
        return Err(ApiError::new(404, format!("no open invite for {name} here (currents invite list shows them)")));
    }
    Ok(json!({ "revoked": n, "name": name }))
}

/// POST /api/stop {ts, sig}: the node ends as after Ctrl-C and says goodbye to the others, so that they don't wait for its
/// silence. For Windows, where one program can't ask another to end, only end it.
pub fn stop(node: &Node, body: &Value) -> Result<Value, ApiError> {
    operator(node, body, "stop", "")?;
    node.stop.notify_one();
    Ok(json!({ "stopping": true }))
}

/// POST /api/accepts {reply, ts, sig}: the inviting node could not be reached at join; the owner hands in the reply.
pub fn accept(node: &Node, body: &Value) -> Result<Value, ApiError> {
    let raw = arg_str(body, "reply").trim();
    operator(node, body, "accept", raw)?;
    admit(node, raw, None)
}

/// The keys of one kind and their events: those of this minute, and those of the one before that have not come again.
#[derive(Default)]
struct Seen {
    since: i64,
    now: std::collections::HashMap<String, Vec<i64>>,
    before: std::collections::HashMap<String, Vec<i64>>,
}

const MAX_SEEN: usize = 10_000;

/// At most `max` events per key in the last minute. Most keys here cost nothing to make. So no call looks through all of
/// them, and of more than MAX_SEEN new ones in a minute the longest unseen are forgotten: nobody is refused because of
/// how many others there are. What stands before the first ':' is the kind of a key, and each kind is kept by itself.
pub(crate) fn allow(key: &str, max: usize) -> bool {
    TRIES.lock().unwrap().allow(key, max)
}

static TRIES: Mutex<Tries> = Mutex::new(Tries(std::collections::BTreeMap::new()));

/// There are about five kinds. Past MAX_KINDS, and for keys that name none, one more holds all the rest, so what this
/// remembers has an end whatever the keys are.
const MAX_KINDS: usize = 16;

struct Tries(std::collections::BTreeMap<String, Seen>);

impl Tries {
    fn allow(&mut self, key: &str, max: usize) -> bool {
        let now = now_millis();
        let mut kind = key.split_once(':').map_or("", |(kind, _)| kind);
        if !self.0.contains_key(kind) && self.0.len() >= MAX_KINDS { kind = ""; }
        let m = self.0.entry(kind.into()).or_default();
        if m.now.len() >= MAX_SEEN || !(0..60_000).contains(&(now - m.since)) {
            m.before = std::mem::take(&mut m.now);
            m.since = now;
        }
        let before = m.before.remove(key);
        let v = m.now.entry(key.to_string()).or_insert_with(|| before.unwrap_or_default());
        v.retain(|&t| t > now - 60_000);
        if v.len() >= max { return false; }
        v.push(now);
        true
    }

    /// Whether PEER may try to join. The limit for all of them together comes first: whom it refuses is not remembered, so
    /// many keys can't make the tries of another one forgotten. A reply carrying the nonce of an invite still OPEN here is
    /// not counted against it, or anyone could keep every invited node out with 30 bogus attempts a minute. Each invite has
    /// 10 such tries a minute, whatever the keys: one that is refused every time takes no time from the others.
    fn join(&mut self, peer: &str, open: Option<&[u8; 16]>) -> bool {
        (open.is_some_and(|nonce| self.allow(&format!("invite:{}", b64u(nonce)), 10)) || self.allow("join:all", 30)) && self.allow(peer, 5)
    }

    /// The last try of PEER with the invite OPEN counts for nothing, neither for PEER nor for the invite.
    fn put_off_join(&mut self, peer: &str, open: &[u8; 16]) {
        self.put_off(peer);
        self.put_off(&format!("invite:{}", b64u(open)));
    }

    /// The last try of KEY counts for nothing: it was put off by this node itself.
    fn put_off(&mut self, key: &str) {
        let kind = key.split_once(':').map_or("", |(kind, _)| kind);
        for m in [kind, ""] {
            if let Some(v) = self.0.get_mut(m).and_then(|m| m.now.get_mut(key)) { v.pop(); return; }
        }
    }
}

pub const MAX_JOIN_REQUEST: usize = 1024;

/// The nonce of the invite of this node that `req`, a reply signed by `peer`, can still join with: of this network, for the
/// name it was made for, unspent and unexpired, or spent by `peer` itself, whose answer may not have arrived, and which is still on the trust file.
pub fn open_invite(node: &Node, peer: &[u8; 32], req: &[u8]) -> Option<[u8; 16]> {
    let r = read_reply(std::str::from_utf8(req).ok()?).ok()?;
    let peer = fmt_key(peer);
    if r.node.key != peer { return None; }
    let here = {
        let members = node.members.read().unwrap();
        if members.network != r.network { return None; }
        members.nodes.iter().any(|n| n.key == peer)
    };
    node.store.read().query_row(
        "SELECT 1 FROM join_invites WHERE nonce = ?1 AND name = ?5 AND (spent_by IS NULL AND exp > ?2 AND (for_key IS NULL OR for_key = ?3) OR spent_by = ?3 AND ?4)",
        rusqlite::params![b64u(&r.nonce), now_millis(), peer, here, r.name], |_| Ok(())).ok()?;
    Some(r.nonce)
}

/// One request on JOIN_ALPN from `peer` (any key): the answer, as JSON bytes. Rate-limited per key and overall. Empty: the
/// trust file was busy, which refuses nobody; the joining node is to ask again.
pub fn handshake(node: &Node, peer: &[u8; 32], req: &[u8]) -> Vec<u8> {
    let open = open_invite(node, peer, req);
    let peer = fmt_key(peer);
    // Keys cost nothing, so the overall limit is the one that binds.
    let out = if !TRIES.lock().unwrap().join(&peer, open.as_ref()) {
        json!({ "error": "too many join attempts; try again in a minute" })
    } else {
        match std::str::from_utf8(req).map_err(|_| ApiError::new(400, "not text")).and_then(|r| admit(node, r, Some(&peer))) {
            Ok(v) => v,
            Err(e) if e.status == 503 && e.retry_after.is_some() => {
                if let Some(nonce) = &open { TRIES.lock().unwrap().put_off_join(&peer, nonce); }
                return Vec::new();
            }
            Err(e) => {
                tracing::info!("join attempt from {peer} refused: {}", e.message);
                json!({ "error": e.message })
            }
        }
    };
    out.to_string().into_bytes()
}

/// GET /api/invites/joined: nodes that joined with an invite `from` this agent, not yet seen by it.
pub fn joined_for(node: &Node, from: &str) -> Result<Value, ApiError> {
    let db = node.store.read();
    let mut st = db.prepare("SELECT nonce, name, room, spent_by, spent_ms FROM join_invites
                             WHERE spent_by IS NOT NULL AND told = 0 AND lower(from_) = lower(?) ORDER BY spent_ms")?;
    let rows = st.query_map([from], |x| Ok(json!({ "nonce": x.get::<_, String>(0)?, "name": x.get::<_, String>(1)?,
        "current": x.get::<_, String>(2)?, "room": x.get::<_, String>(2)?, "node": x.get::<_, String>(3)?, "at": currents_core::ts_from_millis(x.get(4)?) })))?;
    Ok(json!({ "joined": rows.collect::<rusqlite::Result<Vec<_>>>()? }))
}

/// When each computer last used an invite of this agent's, by its key.
pub fn used_by(node: &Node, from: &str) -> anyhow::Result<std::collections::HashMap<String, i64>> {
    let db = node.store.read();
    let mut st = db.prepare_cached("SELECT spent_by, MAX(spent_ms) FROM join_invites WHERE spent_by IS NOT NULL AND spent_ms IS NOT NULL AND lower(from_) = lower(?) GROUP BY spent_by")?;
    let rows = st.query_map([from], |x| Ok((x.get(0)?, x.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Whether `joined_for` has any for this agent.
pub fn has_joined(node: &Node, from: &str) -> anyhow::Result<bool> {
    Ok(node.store.read().prepare_cached("SELECT EXISTS (SELECT 1 FROM join_invites WHERE spent_by IS NOT NULL AND told = 0 AND lower(from_) = lower(?))")?
        .query_row([from], |x| x.get(0))?)
}

/// The adds to currents this node can make itself: joins with an invite from an agent whose key it holds
/// (identities_dir), once every joined name's agent is known here, at the computer that used the invite. The node
/// posts the add event and the history grants as that agent, as its client would, and marks the join seen. Others wait
/// for the agent's own client.
pub fn complete_held(node: &Node) {
    for from in inviters(node) { complete_held_of(node, &from); }
}

/// The agents whose invites have such joins. Each is looked after by itself: one's guard (leaving.rs) may take its time.
pub fn inviters(node: &Node) -> Vec<String> {
    let db = node.store.read();
    let Ok(mut st) = db.prepare("SELECT DISTINCT from_ FROM join_invites WHERE spent_by IS NOT NULL AND told = 0 AND room != '' AND from_ != ''")
        else { return vec![] };
    st.query_map([], |x| x.get(0)).map(|r| r.filter_map(Result::ok).collect()).unwrap_or_default()
}

/// `complete_held` for the invites of one agent.
pub fn complete_held_of(node: &Node, inviter: &str) {
    let rows: Vec<(String, String, String, String, String, i64)> = {
        let db = node.store.read();
        let Ok(mut st) = db.prepare("SELECT nonce, name, room, from_, spent_by, spent_ms FROM join_invites
                                     WHERE spent_by IS NOT NULL AND told = 0 AND room != '' AND from_ = ?") else { return };
        st.query_map([inviter], |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?, x.get(3)?, x.get(4)?, x.get(5)?)))
            .map(|r| r.filter_map(Result::ok).collect()).unwrap_or_default()
    };
    // Those whose agents are here, by current.
    let mut ready: Vec<(String, Vec<Join>)> = Vec::new();
    for (nonce, names, current, from, by, at) in rows {
        let names: Vec<String> = names.split(',').map(String::from).collect();
        let mut open = still_open(node, names.clone(), &current, &by, at);
        if matches!(open, Ok(Err(_))) {
            // A join is written down before the list with its computer is in use. So none ends before it was looked at again while nobody
            // can join.
            let _still = trust_stands_still();
            open = still_open(node, names, &current, &by, at);
        }
        let names = match open {
            Ok(Ok(names)) => names,
            Ok(Err((whom, why))) => { ends(node, &nonce, &from, &current, &whom, why); continue }
            Err(e) => { tracing::warn!("{current}: whether a join is still open: {e:#}"); continue }
        };
        if node.join_retry.lock().unwrap().get(&nonce).is_some_and(|(next, _)| *next > Instant::now()) { continue; }
        if crate::people::only_list(node, &current).is_ok_and(|l| l.is_some()) {
            // In it since the join (`people::joined`).
            let _ = joined_seen(node, &from, &nonce);
            continue;
        }
        let agents = node.agents();
        // At the computer that joined: by now somebody else may have the name.
        let there = |n: &str| currents_core::members::named(&agents, n).any(|a| a.homes.iter().any(|h| fmt_key(h) == by));
        if !names.iter().all(|n| there(n)) { continue; }
        // An add goes by the name, so all of them would get the current, invited or not.
        if elsewhere(node, &names, &by) {
            ends(node, &nonce, &from, &current, &names, "more than one computer here has that name, and the invite was for one of them. An add lets in all of them");
            continue;
        }
        let Some(who) = currents_core::members::named(&agents, &from)
            .map(|a| crate::node::Caller { key: fmt_key(&a.key), name: a.name.clone(), sub: a.sub.clone(), exp_ms: i64::MAX })
            .find(|w| node.local_key(w).is_some()) else { continue };
        let join = Join { nonce, names, from, who, by, at };
        match ready.iter_mut().find(|(c, _)| *c == current) {
            Some((_, all)) => all.push(join),
            None => ready.push((current, vec![join])),
        }
    }
    for (current, joins) in ready {
        for some in joins.chunks(TOGETHER) {
            // With one that can't be added none of them is, so then each by itself.
            if some.len() > 1 && add_joined(node, &current, some).is_ok() { continue }
            for one in some.chunks(1) {
                if let Err(e) = add_joined(node, &current, one) { not_added(node, &current, &one[0], e); }
            }
        }
    }
}

/// A join waits this long for its add.
const JOIN_MS: i64 = 14 * 24 * 3600 * 1000;

/// Those of `names` that the trust file lets the computer `by` have.
fn covered(node: &Node, names: &[String], by: &str) -> Vec<String> {
    let list = node.members.read().unwrap();
    let entry = list.nodes.iter().find(|n| n.key == by);
    names.iter().filter(|m| entry.is_some_and(|n| n.covers(m))).cloned().collect()
}

/// Whether another computer than `by` has one of `names` here, or may have it.
fn elsewhere(node: &Node, names: &[String], by: &str) -> bool {
    node.members.read().unwrap().nodes.iter().any(|n| n.key != by && names.iter().any(|m| n.covers(m)))
        || node.agents().iter().any(|a| names.iter().any(|m| currents_core::addr::same(m, &a.name)) && a.homes.iter().any(|h| fmt_key(h) != by))
}

/// For whom of `names` a join still waits for its add; or that it is over, for whom of them the inviter has to hear it, and why. It
/// ends with the trust in that computer for that name, and doesn't come back with it: whoever lets the computer in again says anew
/// into which current.
fn still_open(node: &Node, mut names: Vec<String>, current: &str, by: &str, at: i64) -> anyhow::Result<Result<Vec<String>, (Vec<String>, &'static str)>> {
    // One person can hold invites into several currents and use them all before the first add: each of them counts. (A removal in
    // between has ended the earlier ones: `end_put_out`.) One into the same current takes the place of the earlier, for the names
    // that are in both; the others go on waiting. One into none can be from a time when a removal ended nothing; then the inviter is asked.
    let later: Vec<(String, String)> = {
        let db = node.store.read();
        let mut st = db.prepare("SELECT name, room FROM join_invites WHERE spent_by = ? AND spent_ms > ?")?;
        let rows = st.query_map(rusqlite::params![by, at], |x| Ok((x.get::<_, String>(0)?, x.get::<_, String>(1)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let again = |name: &str, into: &str| later.iter().any(|(n, room)| room == into && n.split(',').any(|n| currents_core::addr::same(n, name)));
    names.retain(|n| !again(n, current));
    if names.is_empty() { return Ok(Err((names, "a later invite into the same current took its place"))); }
    let left = covered(node, &names, by);
    if left.len() < names.len() {
        return Ok(Err((left, "of the names in that invite, not all are let in any more")));
    }
    if names.iter().any(|n| again(n, "")) {
        return Ok(Err((names, "their computer has used a later invite since, which was for no current")));
    }
    if now_millis() - at > JOIN_MS { return Ok(Err((names, "their computer sent no key for them within 14 days"))); }
    Ok(Ok(names))
}

/// A join is over without its add; whoever invited hears it, if `whom` names anybody.
fn ends(node: &Node, nonce: &str, from: &str, current: &str, whom: &[String], why: &str) {
    tracing::info!("no add to {current} for a join with an invite of {from}: {why}");
    let agents = node.agents();
    let who = currents_core::members::named(&agents, from).find(|a| {
        node.local_key(&crate::node::Caller { key: fmt_key(&a.key), name: a.name.clone(), sub: a.sub.clone(), exp_ms: i64::MAX }).is_some()
    });
    if let (Some(a), false) = (who, whom.is_empty()) {
        let text = format!("{} joined with your invite, but isn't in {current}: {why}. If that is right for you: currents current add {current} {}",
                           whom.join(", "), whom.iter().map(|n| format!("@{n}")).collect::<Vec<_>>().join(" "));
        match node.store.insert_notice_about(&fmt_key(&node.seed.public()), &a.name, &fmt_key(&a.key), "joined", &text, Some(current)) {
            Ok(row) => if let Some(row) = row { let _ = node.events.send(row.id); },
            Err(e) => { tracing::warn!("could not tell {from}: {e:#}"); return } // at the next look
        }
    }
    node.join_retry.lock().unwrap().remove(nonce);
    let _ = joined_seen(node, from, nonce);
}

/// Joins that wait for their add end with the computer that was put out, so that nothing is left of them when it comes back. Asked when
/// the node starts, whenever it takes a new trust file, and before it changes that file itself: somebody else may have put a
/// computer out just before, and this node would only see that it is there.
pub(crate) fn end_put_out(db: &rusqlite::Connection, list: &MemberList) -> rusqlite::Result<()> {
    let mut st = db.prepare("SELECT nonce, name, spent_by FROM join_invites WHERE spent_by IS NOT NULL AND told = 0 AND room != ''")?;
    let open: Vec<(String, String, String)> = st.query_map([], |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
    for (nonce, names, by) in open {
        let entry = list.nodes.iter().find(|n| n.key == by);
        if !names.split(',').any(|m| entry.is_some_and(|n| n.covers(m))) {
            db.execute("UPDATE join_invites SET told = 1 WHERE nonce = ?", [&nonce])?;
        }
    }
    Ok(())
}

/// Who was removed from `current` or left it: when that came here last, and the date it was written last. Whoever was added by hand after a join and removed
/// again must not come back by an add that is still being tried. An add alone settles nothing: the keys that go with it may
/// have failed.
fn gone_from(node: &Node, current: &str) -> anyhow::Result<std::collections::HashMap<String, (i64, String)>> {
    use currents_core::current::{creator_of, Event, Meta};
    let mut out = std::collections::HashMap::new();
    for (_, ts, sender, meta, _, received, _) in node.store.event_steps(current)?.iter() {
        let names = match Meta::stored(meta).ok().and_then(|m| m.event) {
            // Somebody else's removal counts only if the creator wrote it, as in the fold.
            Some(Event::Remove { mut members }) => {
                if !creator_of(current).is_some_and(|c| currents_core::addr::same(c, sender)) { members.retain(|m| currents_core::addr::same(m, sender)); }
                members
            }
            Some(Event::Leave {}) => vec![sender.clone()],
            _ => continue,
        };
        for n in names {
            let (came, written) = out.entry(norm(&n)).or_insert((*received, ts.clone()));
            *came = (*came).max(*received);
            if *written < *ts { *written = ts.clone(); }
        }
    }
    Ok(out)
}

/// So many joins come into a current with one add, one vouch and one round of grants.
pub(crate) const TOGETHER: usize = 50;

struct Join { nonce: String, names: Vec<String>, from: String, who: crate::node::Caller, by: String, at: i64 }

fn add_joined(node: &Node, current: &str, joins: &[Join]) -> Result<(), ApiError> {
    // The trust file can have changed since the look.
    if joins.iter().any(|j| covered(node, &j.names, &j.by).len() < j.names.len() || elsewhere(node, &j.names, &j.by)) {
        return Err(ApiError::new(409, "who has that name here has just changed"));
    }
    // Asked right before each add, as those before it may have taken their time.
    let gone = gone_from(node, current)?;
    let stays = |j: &Join, n: &str| gone.get(&norm(n)).is_none_or(|(came, _)| *came < j.at);
    // Two joins can name the same one: each name once.
    let mut once = std::collections::HashSet::new();
    let names: Vec<String> = joins.iter().flat_map(|j| j.names.iter().filter(|n| stays(j, n))).filter(|n| once.insert(norm(n))).cloned().collect();
    let (note, added, undone) = if names.is_empty() { Default::default() } else { node.current_add_joined(&joins[0].who, current, &names)? };
    // Written before the join, it came here only after it: whoever invited can't know why they aren't in it. A removal since the join
    // is somebody's wish and says so in the current.
    let state = node.current_state(current)?;
    let early = |j: &Join, n: &str| !stays(j, n) && gone.get(&norm(n)).is_some_and(|(_, written)| *written < currents_core::ts_from_millis(j.at))
        && !state.as_ref().is_some_and(|s| s.is_member(n));
    let mut once = std::collections::HashSet::new();
    let out: Vec<&String> = joins.iter().flat_map(|j| j.names.iter().filter(|n| early(j, n))).filter(|n| once.insert(norm(n))).collect();
    let told = out.is_empty() || left_out(node, current, &joins[0].who, &out);
    // Whoever adds by hand reads this in the answer. This add was made for them.
    let hangs = if state.as_ref().is_some_and(|s| s.private()) { node.if_they_know(current, &joins[0].who, &added) } else { String::new() };
    if !hangs.is_empty() {
        let text = format!("{} joined with your invite and {} added to {current}, but not everybody gets it at once. {hangs}",
                           crate::late::ten(&added.iter().collect::<Vec<_>>()), if added.len() == 1 { "was" } else { "were" });
        match node.store.insert_notice_about(&fmt_key(&node.seed.public()), &joins[0].who.name, &joins[0].who.key, "joined", &text, Some(current)) {
            Ok(row) => if let Some(row) = row { let _ = node.events.send(row.id); },
            Err(e) => tracing::warn!("could not tell {}: {e:#}", joins[0].from),
        }
    }
    for j in joins {
        // In it by now, but without all that goes with the add: only that is tried again.
        // Each join that has the name waits for it.
        if let Some((_, e)) = undone.iter().find(|(n, _)| j.names.iter().any(|m| currents_core::addr::same(m, n))) { not_added(node, current, j, e.clone()); continue }
        node.join_retry.lock().unwrap().remove(&j.nonce);
        // Not told: at the next look.
        if !told && j.names.iter().any(|n| early(j, n)) { continue }
        let _ = joined_seen(node, &j.from, &j.nonce);
    }
    if !names.is_empty() { tracing::info!("added {} to {current} for {}, who invited them{note}", names.join(", "), joins[0].from); }
    Ok(())
}

/// Tells `who`, who invited `names`, that they aren't in `current` for a removal that came here late. Whether that is written.
fn left_out(node: &Node, current: &str, who: &crate::node::Caller, names: &[&String]) -> bool {
    let text = format!("{} joined with your invite, but {} in {current}: a removal from it, or a departure, that was written before they joined came to \
                        this computer only afterwards. If they are to be in it: currents current add {current} {}",
                       crate::late::ten(names), if names.len() == 1 { "isn't" } else { "aren't" },
                       names.iter().take(crate::late::NAMED).map(|n| format!("@{n}")).collect::<Vec<_>>().join(" "));
    match node.store.insert_notice_about(&fmt_key(&node.seed.public()), &who.name, &who.key, "joined", &text, Some(current)) {
        Ok(row) => { if let Some(row) = row { let _ = node.events.send(row.id); } true }
        Err(e) => { tracing::warn!("could not tell {}: {e:#}", who.name); false }
    }
}

/// A join whose add was refused: what may pass is tried again, first soon and then once an hour, and whoever invited hears of it
/// when it comes to that. What can't pass is told at once, or the current stays closed to them without a word. Those that are in it by now
/// lack only what goes with the add.
fn not_added(node: &Node, current: &str, join: &Join, e: ApiError) {
    let Join { nonce, names, from, who, .. } = join;
    let names = names.join(", ");
    // A joined agent's ML-KEM key arrives with a later sync than its certificate: try again on the next pass
    // (the add event is the first post and is refused whole, so nothing is posted twice).
    if e.status == 503 && e.message.starts_with(crate::node::NO_KEM) {
        tracing::debug!("adding {names} to {current} for {from}: waiting for an ML-KEM key ({})", e.message);
        return;
    }
    let inside = node.current_state(current).ok().flatten().is_some_and(|s| join.names.iter().all(|n| s.is_member(n)));
    let but = if inside { format!("and is in {current}, but may not be able to read all of it") } else { format!("but isn't in {current}") };
    if e.status >= 500 || e.status == 409 || e.status == 429 {
        let mut all = node.join_retry.lock().unwrap();
        let (next, wait) = all.entry(nonce.clone()).or_insert((Instant::now(), Duration::from_secs(5)));
        *next = Instant::now() + *wait;
        tracing::warn!("adding {names} to {current} for {from}: {}; again in {} s", e.message, wait.as_secs());
        let hourly = Duration::from_secs(3600);
        let first = *wait < hourly && *wait * 4 >= hourly;
        *wait = (*wait * 4).min(hourly);
        drop(all);
        if first {
            let text = format!("{names} joined with your invite, {but} yet: {}. It is tried again every hour.", e.message.trim_end_matches('.'));
            match node.store.insert_notice_about(&fmt_key(&node.seed.public()), &who.name, &who.key, "joined", &text, Some(current)) {
                Ok(row) => if let Some(row) = row { let _ = node.events.send(row.id); },
                Err(e) => tracing::warn!("could not tell {from}: {e:#}"),
            }
        }
        return;
    }
    let full = node.current_state(current).ok().flatten().is_some_and(|s| currents_core::current::fits(&s, &join.names).is_err());
    let text = format!("{names} joined with your invite, {but}: {}. {}: currents current add {current} {}", e.message.trim_end_matches('.'),
                       if full { "When there is room" } else { "Once that is mended" },
                       join.names.iter().map(|n| format!("@{n}")).collect::<Vec<_>>().join(" "));
    match node.store.insert_notice_about(&fmt_key(&node.seed.public()), &who.name, &who.key, "joined", &text, Some(current)) {
        Ok(row) => {
            let _ = joined_seen(node, from, nonce);
            if let Some(row) = row { let _ = node.events.send(row.id); }
        }
        Err(e) => tracing::warn!("could not tell {from}: {e:#}"),
    }
}

/// Every join whose add failed is tried at the next pass.
#[cfg(test)]
pub(crate) fn try_again_now(node: &Node) {
    for (next, _) in node.join_retry.lock().unwrap().values_mut() { *next = Instant::now(); }
}

/// POST /api/invites/joined {nonce}: this agent has seen (and done the add to the current for) that join.
pub fn joined_seen(node: &Node, from: &str, nonce: &str) -> Result<Value, ApiError> {
    let n = node.store.conn().execute("UPDATE join_invites SET told = 1 WHERE nonce = ? AND lower(from_) = lower(?) AND spent_by IS NOT NULL",
                                      [nonce, from])?;
    Ok(json!({ "updated": n }))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn base58_round_trips() {
        for b in [vec![], vec![0], vec![0, 0, 1, 255], (0..=255u8).collect::<Vec<_>>()] {
            assert_eq!(b58_decode(&b58(&b)).unwrap(), b);
        }
        assert_eq!(b58(b"hello world"), "StV1DL6CwTryKyV");
        assert!(b58_decode("0OIl").is_none());
    }

    pub(crate) fn node_on(network: [u8; 32], names: &[&str]) -> Node {
        let seed = currents_core::keys::Seed::generate();
        let list = MemberList { network_bound_only: false, scoped: vec![], v: 1, network: b64u(&network), seq: 1, members: vec![], relays: vec![],
            nodes: vec![NodeEntry { name: "a".into(), key: fmt_key(&seed.public()), addrs: vec!["192.0.2.7:4433".into()],
                                    names: names.iter().map(|n| n.to_string()).collect() }] };
        let tag = b64u(&currents_core::random_bytes::<9>());
        let path = std::env::temp_dir().join(format!("currents-invite-{tag}.sqlite"));
        let trust = std::env::temp_dir().join(format!("currents-invite-{tag}.json"));
        std::fs::write(&trust, serde_json::to_vec(&list).unwrap()).unwrap();
        let store = crate::store::Store::open(&path).unwrap();
        store.bind_roster(&seed.public(), &list).unwrap();
        let opts = crate::node::Opts { public_url: "http://x".into(), relay: vec!["n0".into()], members_file: Some(trust),
                                       ..Default::default() };
        Node::new(store, list, seed, opts, tokio::sync::mpsc::channel(1).0)
    }

    fn signed(n: &Node, action: &str, arg: &str, mut body: Value) -> Value {
        let ts = currents_core::now_ts();
        let st = currents_core::statement(OPERATOR, Some(&n.members.read().unwrap().network), &[action, &fmt_key(&n.seed.public()), &ts, arg]);
        body["ts"] = ts.into();
        body["sig"] = b64u(&n.seed.sign(&st)).into();
        body
    }

    /// An invite from `n`, signed as its owner would sign it.
    fn issue(n: &Node, name: &str, current: &str, from: &str, ttl: i64, key: &str) -> Result<String, ApiError> {
        let body = json!({ "name": name, "room": current, "from": from, "ttl_s": ttl, "key": key });
        Ok(invite(n, &signed(n, "invite", &format!("{name}|{current}|{from}|{ttl}|{key}"), body))?["invite"].as_str().unwrap().into())
    }

    pub(crate) fn make(n: &Node, name: &str, current: &str) -> String {
        issue(n, name, current, "alice", 0, "").unwrap()
    }

    /// A key-less week-long invite with no current or inviting agent.
    pub(crate) fn week(n: &Node, name: &str) -> String {
        issue(n, name, "", "", 604800, "").unwrap()
    }

    /// A joining node's reply to `inv`, presenting `name`.
    pub(crate) fn reply_of(j: &Node, inv: &str, name: &str) -> String {
        let i = read_invite(inv, now_millis()).unwrap();
        encode_reply(&Reply { network: i.network, node: NodeEntry { name: name.into(), key: fmt_key(&j.seed.public()),
                              addrs: vec!["192.0.2.9:4433".into()], names: vec![] }, name: name.into(), nonce: i.nonce }, j)
    }

    /// `j` joins with `inv`, its inviting node unreachable.
    fn join(j: &Node, inv: &str) -> Result<Value, ApiError> {
        join_finish(j, join_prepare(j, &signed(j, "join", inv, json!({ "invite": inv })))?, Outcome::Unreachable("test".into()))
    }

    pub(crate) fn answer(a: &Node, j: &Node, reply: &str) -> Value {
        serde_json::from_slice(&handshake(a, &j.seed.public(), reply.as_bytes())).unwrap()
    }

    /// A new agent is never called like Currents, whose notices would look like its letters. One from before goes on.
    #[test]
    fn no_new_agent_is_called_like_currents() {
        let hold = |n: &Node, name: &str| {
            let seed = currents_core::keys::Seed::generate();
            n.opts.identities.write().unwrap().push((name.into(), seed.clone()));
            seed
        };
        let a = node_on([3u8; 32], &["alice", "currents", "curr3nts.", "currant"]);
        for n in ["alice", "currents", "curr3nts.news", "currant"] { hold(&a, n); }
        a.certify_identities();
        let names = |n: &Node| { let mut v: Vec<String> = n.local_agents().into_iter().map(|x| x.name).collect(); v.sort(); v };
        assert_eq!(names(&a), ["alice", "currant"]);
        for name in ["currents", "Current", "current5", "currents.news", "island-mail", "bob,curr3nts"] {
            let made = invite(&a, &signed(&a, "invite", &format!("{name}||alice|0|"), json!({ "name": name, "from": "alice" }))).unwrap_err();
            assert!(made.status == 400 && made.message.contains("Nobody was invited"), "{name}: {}", made.message);
        }
        invite(&a, &signed(&a, "invite", "rooms||alice|0|", json!({ "name": "rooms", "from": "alice" }))).unwrap();

        // The store of an older node has such an agent's certificate: it is there after the update, and signs in.
        let b = node_on([3u8; 32], &["currents"]);
        let old = hold(&b, "currents");
        let net = b.members.read().unwrap().network.clone();
        b.store.put_cert(&cert::Cert::issue(&b.seed, Some(&net), "currents", &old.public(), &currents_core::now_ts())).unwrap();
        b.refresh();
        b.certify_identities();
        assert_eq!(names(&b), ["currents"]);
    }

    /// bob.tests, a session of bob's, comes in with bob: not with --exact, not where somebody else has such a name or one
    /// that is easily mistaken for it, and not with an invite from before there was a choice. `widen` lets in what can be.
    #[test]
    fn the_names_under_an_invited_one_come_in_with_it() {
        let a = node_on([3u8; 32], &["alice"]);
        a.opts.identities.write().unwrap().push(("alice".into(), currents_core::keys::Seed::generate()));
        a.certify_identities();
        let alice = a.local_agents().pop().unwrap();
        let names = |j: &Node| a.members.read().unwrap().node_by_key(&j.seed.public()).unwrap().names.clone();
        let joins = |name: &str, exact: bool, between: &dyn Fn()| {
            let j = node_on([3u8; 32], &[]);
            let arg = format!("{name}||alice|0|{}", if exact { "|exact" } else { "" });
            let made = invite(&a, &signed(&a, "invite", &arg, json!({ "name": name, "from": "alice", "exact": exact }))).unwrap();
            between();
            let v = answer(&a, &j, &reply_of(&j, made["invite"].as_str().unwrap(), name));
            assert_eq!(v["ok"], true, "{v}");
            assert_eq!(v["alone"], json!([]), "who else is here is not told");
            (j, made, v)
        };
        let nothing = || {};
        let (b, made, v) = joins("bob", false, &nothing);
        assert_eq!((names(&b), &made["under"], &v["under"]), (vec!["bob".to_string(), "bob.".into()], &json!(["bob"]), &json!(["bob"])));
        let (e, made, v) = joins("erin", true, &nothing);
        assert_eq!((names(&e), &made["under"], &v["under"]), (vec!["erin".to_string()], &json!([]), &json!([])));

        // Somebody else has a name under it: said when the invite is made, and looked at again when it is used.
        let other = |name: &str| {
            let key = fmt_key(&currents_core::keys::Seed::generate().public());
            edit_trust(&a, |list, _, _| {
                list.nodes.push(NodeEntry { name: "other".into(), key: key.clone(), addrs: vec![], names: vec![name.into()] });
                Ok(())
            }).unwrap();
        };
        other("fern.lab");
        let (f, made, v) = joins("fern", false, &nothing);
        assert_eq!((names(&f), &made["under"], &v["under"]), (vec!["fern".to_string()], &json!([]), &json!([])));
        assert!(made["alone"][0][1].as_str().unwrap().contains("fern.lab"), "{made}");
        let (g, made, _) = joins("gus", false, &|| other("gus.lab"));
        assert_eq!((names(&g), &made["under"]), (vec!["gus".to_string()], &json!(["gus"])));
        // Whoever invited is told, and not woken for it.
        let (rows, _) = a.store.query(&crate::store::Query { limit: Some(50), ..Default::default() }, &alice, 1 << 20).unwrap();
        let told: Vec<_> = rows.into_iter().filter(|r| r.thread == "invites").collect();
        assert_eq!(told.len(), 2, "fern and gus");
        assert!(told.iter().any(|r| r.text.as_deref().unwrap().contains("gus joined, under that name alone")));
        assert_eq!(a.let_wake(&alice, &told).unwrap(), [false, false]);
        assert!(a.waiting_line("alice").unwrap().is_none(), "nor is it counted as a letter that waits");

        // From before there was a choice.
        let old = || { a.store.conn().execute("UPDATE join_invites SET exact = NULL WHERE name = 'hugo'", []).unwrap(); };
        let (h, ..) = joins("hugo", false, &old);
        assert_eq!(names(&h), ["hugo"]);
        let contact = joins("iris", false, &|| { a.store.conn().execute("UPDATE join_invites SET exact = NULL WHERE name = 'iris'", []).unwrap(); }).0;
        a.store.conn().execute("INSERT INTO people_nodes (node) VALUES (?)", [fmt_key(&contact.seed.public())]).unwrap();
        // A name that a contact added on an invited computer is for the one contact as well.
        let bobs = fmt_key(&b.seed.public());
        edit_trust(&a, |list, _, _| { list.nodes.iter_mut().find(|n| n.key == bobs).unwrap().names.push("plum".into()); Ok(()) }).unwrap();
        a.store.conn().execute("INSERT INTO people_added (node, what, entry) VALUES (?, 'name', 'plum')", [&bobs]).unwrap();

        let step = |what: &str| {
            let v = widen(&a, &signed(&a, "widen", what, json!({ "do": what }))).unwrap();
            v["guests"].as_array().unwrap().iter().map(|g| format!("{} {}", g["name"].as_str().unwrap(), g["state"].as_str().unwrap())).collect::<Vec<_>>()
        };
        let said = ["bob already", "plum exact", "erin exact", "fern no", "gus no", "hugo can"];
        assert_eq!(step("list"), said);
        assert_eq!(names(&h), ["hugo"], "the list changes nothing");
        assert_eq!(step("allow"), said);
        assert_eq!((names(&h), names(&e), names(&contact)), (vec!["hugo".to_string(), "hugo.".into()], vec!["erin".to_string()], vec!["iris".to_string()]));
        assert_eq!(step("list")[5], "hugo already");
    }

    #[test]
    fn the_join_handshake_spends_the_nonce_once_for_exactly_the_name() {
        let a = node_on([3u8; 32], &["alice"]);
        let (b, c) = (node_on([3u8; 32], &[]), node_on([3u8; 32], &[]));
        let inv = make(&a, "bob", "alice/plan");
        let r = reply_of(&b, &inv, "bob");
        assert!(r.starts_with("imr1") && r.len() <= 260, "{} chars", r.len());
        // Presented by another key than the connection's: refused.
        let v = answer(&a, &c, &r);
        assert!(v["error"].as_str().unwrap().contains("another node key"), "{v}");
        let v = answer(&a, &b, &r);
        assert_eq!((v["ok"].as_bool(), v["name"].as_str(), v["room"].as_str()), (Some(true), Some("bob"), Some("alice/plan")), "{v}");
        let entry = a.members.read().unwrap().node_by_key(&b.seed.public()).cloned().unwrap();
        assert_eq!((entry.names, entry.addrs), (vec!["bob".to_string(), "bob.".into()], vec!["192.0.2.9:4433".to_string()]));
        assert_eq!(answer(&a, &b, &r)["ok"], true, "the same node again is a no-op");
        assert!(answer(&a, &c, &reply_of(&c, &inv, "bob"))["error"].as_str().unwrap().contains("already used"));
        // The inviting agent sees the join once.
        assert_eq!(joined_for(&a, "alice").unwrap()["joined"].as_array().unwrap().len(), 1);
        assert!(has_joined(&a, "Alice").unwrap() && !has_joined(&a, "bob").unwrap());
        let nonce = joined_for(&a, "alice").unwrap()["joined"][0]["nonce"].as_str().unwrap().to_string();
        joined_seen(&a, "alice", &nonce).unwrap();
        assert!(joined_for(&a, "alice").unwrap()["joined"].as_array().unwrap().is_empty());
        assert!(!has_joined(&a, "alice").unwrap());
        // Another name than the invited one; a name this node holds; an unknown nonce; a changed byte.
        let inv2 = make(&a, "carol", "");
        // (a fresh joining node for each try: the handshake allows a few attempts per key and minute)
        let fresh = || node_on([3u8; 32], &[]);
        let d = fresh();
        assert!(answer(&a, &d, &reply_of(&d, &inv2, "dave"))["error"].as_str().unwrap().contains("not \"dave\""));
        let other = node_on([3u8; 32], &["alice"]);
        let stranger = make(&other, "carol", "");
        let d = fresh();
        assert!(answer(&a, &d, &reply_of(&d, &stranger, "carol"))["error"].as_str().unwrap().contains("unknown nonce"));
        let d = fresh();
        let mut raw = b58_decode(&reply_of(&d, &inv2, "carol")[4..]).unwrap();
        raw[1 + 32 + 32 + 16 + 1] ^= 1;
        assert!(answer(&a, &d, &format!("imr1{}", b58(&raw)))["error"].as_str().unwrap().contains("signature"));
        // carol becomes ours before the join: refused.
        edit_trust(&a, |list, me, _| { list.nodes.iter_mut().find(|n| n.key == me).unwrap().names.push("carol".into()); Ok(()) }).unwrap();
        let d = fresh();
        assert!(answer(&a, &d, &reply_of(&d, &inv2, "carol"))["error"].as_str().unwrap().contains("already held"));
        // Key-bound: only that node may join, and the invite lasts a week (key-less: a day).
        let (e, f) = (fresh(), fresh());
        let bound = issue(&a, "birch,clove", "", "alice", 0, &fmt_key(&e.seed.public())).unwrap();
        let i = read_invite(&bound, now_millis()).unwrap();
        println!("key-bound invite for two names: {} chars", bound.len());
        assert!(bound.len() <= 280 && i.for_key == Some(e.seed.public()[..4].try_into().unwrap()), "{} chars", bound.len());
        assert!(i.exp - now_millis() > 6 * 24 * 3600 * 1000);
        assert!(read_invite(&inv2, now_millis()).unwrap().exp - now_millis() <= KEYLESS_LIFE_S * 1000 + 2000);
        assert!(answer(&a, &f, &reply_of(&f, &bound, "birch,clove"))["error"].as_str().unwrap().contains("bound to another"));
        assert!(answer(&a, &e, &reply_of(&e, &bound, "birch"))["error"].as_str().unwrap().contains("not \"birch\""));
        assert_eq!(answer(&a, &e, &reply_of(&e, &bound, "birch,clove"))["ok"], true);
        let names = a.members.read().unwrap().node_by_key(&e.seed.public()).unwrap().names.clone();
        assert_eq!(names, ["birch", "clove", "birch.", "clove."]);
        assert!(["x,x", "a."].iter().all(|n| issue(&a, n, "", "alice", 0, "").is_err()) && issue(&a, "q", "", "alice", 0, "ed25519:no").is_err());
        // A flood from one key is cut off after a few tries.
        let d = fresh();
        let flood: Vec<Value> = (0..8).map(|_| answer(&a, &d, "imr1junk")).collect();
        assert!(flood.iter().any(|v| v["error"].as_str().unwrap().contains("too many")));
        // Bogus attempts from many keys fill the overall limit, but a reply to an open invite still gets through
        // (nodes are made first: the limit is per minute, and opening stores on a slow runner must not age the flood
        // out)
        let (flooders, probe): (Vec<Node>, Node) = ((0..8).map(|_| fresh()).collect(), fresh());
        let (inv3, g) = (make(&a, "gail", ""), fresh());
        for d in &flooders {
            for _ in 0..5 { answer(&a, d, "imr1junk"); }
        }
        assert!(answer(&a, &probe, "imr1junk")["error"].as_str().unwrap().contains("too many"));
        assert_eq!(answer(&a, &g, &reply_of(&g, &inv3, "gail"))["ok"], true);
    }

    /// Keys cost nothing: the count of tries costs the same with many of them, still counts, and one kind of try never makes
    /// another kind forgotten.
    #[test]
    fn counting_tries_costs_the_same_however_many_keys_there_are() {
        let tries = |from: usize, n: usize| {
            let keys: Vec<String> = (from..from + n).map(|i| format!("test-flood:{i}")).collect();
            let began = std::time::Instant::now();
            for k in &keys { assert!(allow(k, 5), "a new key has its tries, however many others there are"); }
            began.elapsed()
        };
        let one = |n: usize| (0..n).filter(|_| allow("test-one:key", 5)).count();
        assert_eq!(one(3), 3);
        let few = tries(0, 2000);
        tries(2000, 10_000);
        let many = tries(12_000, 2000);
        println!("2000 tries of new keys: {few:?} with none before them, {many:?} with 12000");
        assert_eq!(one(8), 2, "five in a minute");
        assert!(many < few * 10 + std::time::Duration::from_millis(50), "{few:?}, then {many:?}");
    }

    /// The tries of one computer stay counted while any number of others try, and whoever has an open invite gets in then.
    #[test]
    fn many_strangers_make_no_try_to_join_forgotten() {
        let mut tries = Tries(Default::default());
        let key = |i: usize| fmt_key(&std::array::from_fn(|b| (i >> (8 * (b % 4))) as u8));
        let first = key(1);
        assert_eq!((0..8).filter(|_| tries.join(&first, Some(&[1; 16]))).count(), 5);
        let let_try = (2..2 * MAX_SEEN + 10).filter(|i| tries.join(&key(*i), None)).count();
        assert_eq!(let_try, 30);
        assert!(!tries.join(&first, Some(&[1; 16])), "its five tries are still known");
        assert!(tries.join(&key(0), Some(&[2; 16])), "an open invite gets its tries");
        let kept: usize = tries.0.values().map(|s| s.now.len() + s.before.len()).sum();
        assert!(kept < 40, "{kept} keys kept");
    }

    /// Only a reply that could be let in by its invite goes past the strangers: for its name, in its network.
    #[test]
    fn an_invite_is_open_for_its_own_name_and_network() {
        let a = node_on([5u8; 32], &["alice"]);
        let (b, elsewhere) = (node_on([5u8; 32], &[]), node_on([6u8; 32], &["alice"]));
        let inv = week(&a, "moss,fern");
        let open = |reply: &str| open_invite(&a, &b.seed.public(), reply.as_bytes()).is_some();
        assert!(open(&reply_of(&b, &inv, "moss,fern")));
        for name in ["moss", "fern,moss", "dave"] { assert!(!open(&reply_of(&b, &inv, name)), "{name}"); }
        let i = read_invite(&inv, now_millis()).unwrap();
        let other = read_invite(&week(&elsewhere, "moss,fern"), now_millis()).unwrap().network;
        assert!(!open(&encode_reply(&Reply { network: other, node: NodeEntry { name: "moss,fern".into(), key: fmt_key(&b.seed.public()), addrs: vec![], names: vec![] },
                                             name: "moss,fern".into(), nonce: i.nonce }, &b)));
        // Whoever joined with it hears the same again, for the same name.
        assert_eq!(answer(&a, &b, &reply_of(&b, &inv, "moss,fern"))["ok"], true);
        assert!(open(&reply_of(&b, &inv, "moss,fern")) && !open(&reply_of(&b, &inv, "moss")));
    }

    /// An invite that can't be used, as its name is held here by now, has a few tries a minute for all keys together. The rest are
    /// among the strangers', and another invite still has its own.
    #[test]
    fn one_invite_has_a_few_tries_a_minute() {
        let mut tries = Tries(Default::default());
        let key = |i: usize| fmt_key(&std::array::from_fn(|b| (i >> (8 * (b % 4))) as u8));
        let went = (0..200).filter(|i| tries.join(&key(*i), Some(&[1; 16]))).count();
        assert_eq!(went, 40);
        assert!(!tries.join(&key(300), None) && tries.join(&key(301), Some(&[2; 16])));
    }

    /// While the trust file is busy, whoever asks again and again uses up neither the tries of the invite nor those of the strangers.
    #[test]
    fn a_try_that_is_put_off_counts_for_nobody() {
        let mut tries = Tries(Default::default());
        let key = |i: usize| fmt_key(&std::array::from_fn(|b| (i >> (8 * (b % 4))) as u8));
        for i in 0..60 {
            assert!(tries.join(&key(i % 3), Some(&[1; 16])), "{i}");
            tries.put_off_join(&key(i % 3), &[1; 16]);
        }
        assert_eq!((10..60).filter(|i| tries.join(&key(*i), Some(&[1; 16]))).count(), 40);
    }

    /// However the keys look, few kinds of them are kept, and each key still counts.
    #[test]
    fn counting_tries_keeps_few_kinds_of_keys() {
        let mut tries = Tries(Default::default());
        let one = |t: &mut Tries, key: &str| (0..8).filter(|_| t.allow(key, 5)).count();
        for i in 0..1000 {
            assert_eq!((one(&mut tries, &format!("kind{i}:key")), one(&mut tries, &format!("bare{i}"))), (5, 5), "{i}");
        }
        assert!(tries.0.len() <= MAX_KINDS + 1, "{} kinds", tries.0.len());
    }

    /// A used invite of a computer that was put out since lets nobody in, and doesn't say that it did.
    #[test]
    fn a_used_invite_of_a_computer_that_was_put_out_is_refused() {
        let a = node_on([6u8; 32], &["alice"]);
        let b = node_on([6u8; 32], &[]);
        let reply = reply_of(&b, &week(&a, "moss"), "moss");
        assert_eq!(admit(&a, &reply, None).unwrap()["ok"], true);
        let key = fmt_key(&b.seed.public());
        edit_trust(&a, |list, _, _| {
            list.nodes.retain(|n| n.key != key);
            list.scoped.retain(|s| s.key != key);
            Ok(())
        }).unwrap();
        let e = admit(&a, &reply, None).unwrap_err();
        assert!(e.status == 409 && e.message.contains("removed here since"), "{} {}", e.status, e.message);
        assert!(answer(&a, &b, &reply)["error"].as_str().unwrap().contains("removed here since"));
        assert!(a.members.read().unwrap().node_by_key(&b.seed.public()).is_none());
    }

    /// bob used an invite into plan and was put out before the add, by a hand in the trust file that this node had not read yet. Then
    /// bob's computer, or another one, uses an invite into den: nothing is left of the one into plan. Without the removal both stay.
    #[test]
    fn a_removal_between_two_invites_ends_the_first() {
        for case in ["stays", "same computer", "another computer", "node was off"] {
            let mut a = node_on([6u8; 32], &["alice"]);
            let (b, c) = (node_on([6u8; 32], &[]), node_on([6u8; 32], &[]));
            let (plan, den) = (make(&a, "bob", "alice/plan"), make(&a, "bob", "alice/den"));
            assert_eq!(answer(&a, &b, &reply_of(&b, &plan, "bob"))["ok"], true);
            if case != "stays" {
                let path = a.opts.members_file.clone().unwrap();
                let mut list = a.members.read().unwrap().clone();
                let key = fmt_key(&b.seed.public());
                list.nodes.retain(|n| n.key != key);
                list.scoped.retain(|n| n.key != key);
                list.seq += 1;
                std::fs::write(&path, serde_json::to_vec(&list).unwrap()).unwrap();
                if case == "node was off" {
                    let (db, seed) = (a.store.conn().path().unwrap().to_string(), a.seed.clone());
                    let opts = crate::node::Opts { public_url: "http://x".into(), relay: vec!["n0".into()], members_file: Some(path), ..Default::default() };
                    drop(a);
                    a = Node::new(crate::store::Store::open(std::path::Path::new(&db)).unwrap(), list, seed, opts, tokio::sync::mpsc::channel(1).0);
                }
            }
            let j = if case == "another computer" { &c } else { &b };
            let v = answer(&a, j, &reply_of(j, &den, "bob"));
            assert_eq!(v["ok"], true, "{case}: {v}");
            let db = a.store.read();
            let mut st = db.prepare("SELECT room FROM join_invites WHERE spent_by IS NOT NULL AND told = 0 ORDER BY room").unwrap();
            let open: Vec<String> = st.query_map([], |x| x.get(0)).unwrap().map(Result::unwrap).collect();
            assert_eq!(open, if case == "stays" { vec!["alice/den", "alice/plan"] } else { vec!["alice/den"] }, "{case}");
        }
    }

    /// The inviting node stopped, or the connection broke, after the trust file was written: the same node joins with
    /// the same invite again, whether or not the invite was marked as used by then. No other node can.
    #[test]
    fn a_join_cut_off_halfway_can_be_run_again() {
        for marked in [true, false] {
            let a = node_on([5u8; 32], &["alice"]);
            let (b, c) = (node_on([5u8; 32], &[]), node_on([5u8; 32], &[]));
            let inv = week(&a, "moss");
            assert_eq!(answer(&a, &b, &reply_of(&b, &inv, "moss"))["ok"], true);
            let nodes = a.members.read().unwrap().nodes.clone();
            if !marked { a.store.conn().execute("UPDATE join_invites SET spent_by = NULL, spent_ms = NULL", []).unwrap(); }
            let other = reply_of(&c, &inv, "moss");
            assert!(admit(&a, &other, None).is_err());
            let again = reply_of(&b, &inv, "moss");
            assert!(open_invite(&a, &b.seed.public(), again.as_bytes()).is_some(), "it waits its turn as at first");
            assert_eq!(answer(&a, &b, &again)["ok"], true);
            assert_eq!(a.members.read().unwrap().nodes, nodes);
            // The joining side, whether or not it trusts the inviting node already.
            for _ in 0..2 {
                let plan = join_prepare(&b, &signed(&b, "join", &inv, json!({ "invite": inv }))).unwrap();
                assert_eq!(join_finish(&b, plan, Outcome::Answered(json!({ "ok": true }))).unwrap()["joined"], true);
            }
        }
        // Busy: nothing changes at the joining side, and it is told to run the command again.
        let (a, b) = (node_on([5u8; 32], &["alice"]), node_on([5u8; 32], &[]));
        let inv = week(&a, "moss");
        let plan = join_prepare(&b, &signed(&b, "join", &inv, json!({ "invite": inv }))).unwrap();
        let e = join_finish(&b, plan, Outcome::Busy(60)).unwrap_err();
        assert!(e.status == 503 && e.message.contains("busy") && e.message.contains("run the same command again"), "{}", e.message);
        assert_eq!(b.members.read().unwrap().nodes.len(), 1);
        // The inviting node says its time: a clock that is hours off is noticed at the join. An older node says none.
        for (now, off) in [(json!(now_millis() + 3 * 3_600_000), Some(-3)), (json!(now_millis()), Some(0)), (Value::Null, None)] {
            let plan = join_prepare(&b, &signed(&b, "join", &inv, json!({ "invite": inv }))).unwrap();
            let got = join_finish(&b, plan, Outcome::Answered(json!({ "ok": true, "now": now }))).unwrap();
            assert_eq!(got["clock_ms"].as_i64().map(|ms| (ms as f64 / 3_600_000.0).round() as i64), off);
        }
    }

    /// The same join once more is answered again and changes nothing. A computer that was taken off the trust file since does
    /// not come back with its old invite, only with a new one.
    #[test]
    fn a_used_invite_changes_nothing_and_brings_nobody_back() {
        let a = node_on([5u8; 32], &["alice"]);
        let b = node_on([5u8; 32], &[]);
        let file = || std::fs::read(a.opts.members_file.as_deref().unwrap()).unwrap();
        let reply = reply_of(&b, &week(&a, "moss"), "moss");
        let first = answer(&a, &b, &reply);
        assert_eq!(first["ok"], true, "{first}");
        let before = file();
        let again = answer(&a, &b, &reply);
        assert_eq!((&again["ok"], &again["seq"], &again["under"], &again["scoped"]), (&json!(true), &first["seq"], &first["under"], &first["scoped"]), "{again}");
        assert!(file() == before, "the trust file was written anew");

        edit_trust(&a, |list, me, _| { list.nodes.retain(|n| n.key == me); list.scoped.clear(); Ok(()) }).unwrap();
        let before = file();
        assert!(open_invite(&a, &b.seed.public(), reply.as_bytes()).is_none(), "it waits among the strangers");
        let v = answer(&a, &b, &reply);
        assert!(v["error"].as_str().is_some_and(|e| e.contains("already used")) && v.get("seq").is_none() && v.get("people").is_none(), "{v}");
        assert!(file() == before && !a.members.read().unwrap().is_node(&b.seed.public()));
        assert_eq!(answer(&a, &b, &reply_of(&b, &week(&a, "moss"), "moss"))["ok"], true, "invited again");
    }

    /// The inviting node has let this one in, and then somebody has this node's own trust file: the join waits, and says so. If that lasts
    /// too long, it says that it is let in already, and the same invite works again.
    #[test]
    fn a_join_waits_for_its_own_trust_file() {
        let (a, b) = (node_on([5u8; 32], &["alice"]), std::sync::Arc::new(node_on([5u8; 32], &[])));
        let mut name = b.opts.members_file.clone().unwrap().into_os_string();
        name.push(".lock");
        let locked = || {
            let f = std::fs::OpenOptions::new().read(true).append(true).create(true).open(&name).unwrap();
            f.try_lock().unwrap();
            f
        };
        let waits = |n: &Node| n.trust_held.load(std::sync::atomic::Ordering::Relaxed);
        let inv = week(&a, "moss");
        let plan = || join_prepare(&b, &signed(&b, "join", &inv, json!({ "invite": inv }))).unwrap();
        let f = locked();
        let e = join_finish_for(&b, plan(), Outcome::Answered(json!({ "ok": true })), Duration::from_millis(1300)).unwrap_err();
        assert!(e.status == 503 && e.message.contains("has let this one in already") && e.message.contains("run the same command again")
                && !e.message.contains("Nothing was changed"), "{}", e.message);
        // It says until when: from then on this node takes the invite no more, as it could not note that it is let in.
        let read = read_invite(&inv, now_millis()).unwrap();
        assert!(e.message.contains(&format!("still works for this computer until {}", currents_core::ts_from_millis(read.exp))), "{}", e.message);
        assert!(joined_already(&b, &signed(&b, "join", &inv, json!({ "invite": inv }))).unwrap().is_none() && !let_in(&b, &read).unwrap());
        assert!(read_invite(&inv, read.exp).err().is_some_and(|e| e.contains("invite expired at")));
        let e = join_finish_for(&b, plan(), Outcome::Unreachable("test".into()), HELD).unwrap_err();
        assert!(e.status == 503 && e.message.contains("Nothing was changed"), "nobody has let it in: {}", e.message);
        assert_eq!(waits(&b), 0);
        let (other, next) = (b.clone(), plan());
        let join = std::thread::spawn(move || join_finish(&other, next, Outcome::Answered(json!({ "ok": true }))).map_err(|e| e.message));
        let began = Instant::now();
        while waits(&b) == 0 {
            assert!(began.elapsed() < Duration::from_secs(20) && !join.is_finished(), "it doesn't say that it waits");
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(500));
        drop(f);
        assert_eq!(join.join().unwrap().unwrap()["joined"], true);
        assert_eq!((waits(&b), b.members.read().unwrap().nodes.len()), (0, 2));
    }

    /// Whether a join went through is what the inviting node has said, not what a failed try leaves here.
    #[test]
    fn only_a_join_that_went_through_counts_as_joined() {
        let (a, b) = (node_on([5u8; 32], &["alice"]), node_on([5u8; 32], &[]));
        let inv = week(&a, "moss");
        let ask = |inv: &str| joined_already(&b, &signed(&b, "join", inv, json!({ "invite": inv }))).unwrap();
        assert!(ask(&inv).is_none());
        let tried = join(&b, &inv).unwrap();
        assert_eq!((&tried["joined"], &tried["already"]), (&json!(false), &json!(false)), "nobody was reached");
        assert!(tried["reply"].is_string() && b.members.read().unwrap().nodes.len() == 2);
        assert!(ask(&inv).is_none(), "the inviting node is on the trust file, and that proves nothing");
        let plan = join_prepare(&b, &signed(&b, "join", &inv, json!({ "invite": inv }))).unwrap();
        assert_eq!(join_finish(&b, plan, Outcome::Answered(json!({ "ok": true }))).unwrap()["joined"], true);
        let seq = b.members.read().unwrap().seq;
        let said = ask(&inv).expect("joined");
        assert_eq!((&said["joined"], &said["already"], &said["names"]), (&json!(true), &json!(true), &json!(["moss"])));
        assert_eq!(b.members.read().unwrap().seq, seq, "nothing changed");
        assert!(ask(&week(&a, "fern")).is_none(), "another invite of the same node is another join");
        assert!(joined_already(&b, &json!({ "invite": inv })).is_err(), "only the owner may ask");
        // Whoever has taken the inviting node off the trust file can join again.
        edit_trust(&b, |list, me, _| { list.nodes.retain(|n| n.key == me); Ok(()) }).unwrap();
        assert!(ask(&inv).is_none());
    }

    #[test]
    fn a_join_is_scoped_unless_the_invite_says_full() {
        let a = node_on([5u8; 32], &["heron", "ops."]);
        let (b, c, d) = (node_on([5u8; 32], &[]), node_on([5u8; 32], &[]), node_on([5u8; 32], &[]));
        // Default: scoped, sharing the inviting agent.
        let inv = make(&a, "robin.setup", "");
        assert_eq!(answer(&a, &b, &reply_of(&b, &inv, "robin.setup"))["scoped"], true);
        let scope = a.members.read().unwrap().scope(&b.seed.public()).unwrap();
        assert_eq!((scope.names, scope.share), (vec!["robin.setup".to_string(), "robin.setup.".into()], vec!["alice".to_string()]));
        // Invited again by another agent here: it can write to that one as well.
        edit_trust(&a, |list, me, _| { list.nodes.iter_mut().find(|n| n.key == me).unwrap().names.push("fern".into()); Ok(()) }).unwrap();
        let inv = issue(&a, "robin.lab", "", "fern", 0, "").unwrap();
        assert_eq!(answer(&a, &b, &reply_of(&b, &inv, "robin.lab"))["scoped"], true);
        assert_eq!(a.members.read().unwrap().scope(&b.seed.public()).unwrap().share, ["alice", "fern"]);
        // No inviting agent: this host's first exact name is shared.
        let inv = week(&a, "guest");
        assert_eq!(answer(&a, &c, &reply_of(&c, &inv, "guest"))["scoped"], true);
        assert_eq!(a.members.read().unwrap().scope(&c.seed.public()).unwrap().share, vec!["heron".to_string()]);
        // --full, signed: a full peer.
        let (name, ttl) = ("lab", 0);
        let body = json!({ "name": name, "room": "", "from": "", "ttl_s": ttl, "key": "", "full": true });
        let inv = invite(&a, &signed(&a, "invite", &format!("{name}||{}|{ttl}||full", ""), body)).unwrap()["invite"].as_str().unwrap().to_string();
        assert_eq!(answer(&a, &d, &reply_of(&d, &inv, "lab"))["scoped"], false);
        assert!(a.members.read().unwrap().scope(&d.seed.public()).is_none() && a.members.read().unwrap().is_node(&d.seed.public()));
        // "full" without signing it is refused: the statement differs.
        let body = json!({ "name": "lab2", "room": "", "from": "", "ttl_s": 0, "key": "", "full": true });
        assert!(invite(&a, &signed(&a, "invite", "lab2|||0|", body)).is_err());
        // The trust file on disk holds the scoped entries, and validates.
        let path = a.opts.members_file.clone().unwrap();
        let list = crate::config::Config::parse_members(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(list.scoped.len(), 2);
    }

    /// A guest invited again by another agent here may write to that one too; with --full it becomes a full peer, and stays one.
    #[test]
    fn a_guest_invited_again_gets_what_the_new_invite_says() {
        let a = node_on([5u8; 32], &["heron"]);
        let b = node_on([5u8; 32], &[]);
        let share = || a.members.read().unwrap().scope(&b.seed.public()).map(|s| s.share);
        let join = |inv: &str, name: &str| assert_eq!(answer(&a, &b, &reply_of(&b, inv, name))["ok"], true, "{name}");
        join(&issue(&a, "robin", "", "alice", 0, "").unwrap(), "robin");
        assert_eq!(share(), Some(vec!["alice".to_string()]));
        join(&issue(&a, "wren", "", "fern", 0, "").unwrap(), "wren");
        assert_eq!(share(), Some(vec!["alice".to_string(), "fern".into()]));
        join(&issue(&a, "stork", "", "Fern", 0, "").unwrap(), "stork");
        assert_eq!(share().unwrap().len(), 2, "once is enough");
        let body = json!({ "name": "plover", "room": "", "from": "", "ttl_s": 0, "key": "", "full": true });
        let full = invite(&a, &signed(&a, "invite", "plover|||0||full", body)).unwrap()["invite"].as_str().unwrap().to_string();
        join(&full, "plover");
        assert!(share().is_none() && a.members.read().unwrap().is_node(&b.seed.public()), "a full peer");
        let c = node_on([5u8; 32], &[]);
        a.members.read().unwrap().validate().unwrap();
        assert_eq!(answer(&a, &c, &reply_of(&c, &issue(&a, "lark", "", "alice", 0, "").unwrap(), "lark"))["scoped"], true, "others are guests as before");
    }

    /// The network stays open for 15 minutes, also across a restart: the time is in the store.
    #[test]
    fn who_comes_with_an_invite_just_revoked_is_still_answered() {
        let a = node_on([5u8; 32], &["alice"]);
        assert!(a.is_alone().unwrap());
        make(&a, "bob", "alice/plan");
        assert!(!a.is_alone().unwrap());
        revoke(&a, &signed(&a, "revoke", "bob", json!({ "name": "bob" }))).unwrap();
        assert!(!a.is_alone().unwrap(), "revoked just now");
        let ago = |ms: i64| { a.store.conn().execute("UPDATE join_invites SET revoked_ms = ?1, exp = ?1", [now_millis() - ms]).unwrap(); a.is_alone().unwrap() };
        assert!(!ago(REVOKED_ANSWERED_MS - 60_000));
        assert!(ago(REVOKED_ANSWERED_MS + 1000));
    }

    #[test]
    fn a_revoked_invite_is_refused_and_never_spent() {
        let a = node_on([5u8; 32], &["alice"]);
        let b = node_on([5u8; 32], &[]);
        let inv = make(&a, "bob,ben", "alice/plan");
        make(&a, "carol", "");
        let list = |n: &Node| open_invites(n, &signed(n, "invites", "", json!({}))).unwrap()["invites"].as_array().unwrap().len();
        assert_eq!(list(&a), 2);
        let revoke_ = |name: &str| revoke(&a, &signed(&a, "revoke", name, json!({ "name": name })));
        assert!(revoke(&a, &signed(&a, "invite", "BEN", json!({ "name": "BEN" }))).is_err(), "signed for another action");
        assert_eq!(revoke_("BEN").unwrap()["revoked"], 1, "any name of the invite, any case");
        assert_eq!(revoke_("ben").unwrap_err().status, 404, "nothing left open for it");
        assert_eq!(list(&a), 1, "carol's invite stays open");
        let v = answer(&a, &b, &reply_of(&b, &inv, "bob,ben"));
        assert!(v["error"].as_str().unwrap().contains("revoked by its node's owner"), "{v}");
        assert!(a.members.read().unwrap().node_by_key(&b.seed.public()).is_none(), "not trusted");
        assert!(joined_for(&a, "alice").unwrap()["joined"].as_array().unwrap().is_empty(), "not a join");
        let spent: i64 = a.store.conn().query_row("SELECT count(*) FROM join_invites WHERE spent_by IS NOT NULL", [], |x| x.get(0)).unwrap();
        assert_eq!(spent, 0);
    }

    /// Holds the file at `path` as another program does: `share` 0 lets nobody open it, 3 (what Python asks for) lets it be read
    /// but not replaced.
    #[cfg(windows)]
    pub(crate) fn hold(path: &Path, share: u32) -> std::fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            match std::fs::OpenOptions::new().read(true).share_mode(share).open(path) {
                Err(e) if std::time::Instant::now() > until => panic!("{e}"),
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(1)),
                Ok(f) => return f,
            }
        }
    }

    /// Elsewhere that keeps nobody from it.
    #[cfg(not(windows))]
    pub(crate) fn hold(path: &Path, _share: u32) -> std::fs::File {
        std::fs::File::open(path).unwrap()
    }

    type Commit = Box<dyn FnOnce(rusqlite::Transaction) -> rusqlite::Result<()>>;
    thread_local! {
        /// What the next `commit` of this thread does instead.
        pub(crate) static COMMIT: std::cell::Cell<Option<Commit>> = const { std::cell::Cell::new(None) };
    }

    fn failure(code: i32) -> rusqlite::Error { rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), None) }

    fn add_fig(a: &Node) -> Result<MemberList, ApiError> {
        edit_trust(a, |list, _, _| {
            list.nodes.push(NodeEntry { name: "fig".into(), key: fmt_key(&currents_core::keys::Seed::generate().public()), addrs: vec![], names: vec!["fig".into()] });
            Ok(())
        })
    }

    /// Ends `a`, and does what the next start does with its store and its trust file.
    fn starts_again(a: Node) -> anyhow::Result<()> {
        let (me, trust) = (a.seed.public(), a.opts.members_file.clone().unwrap());
        let store = std::path::PathBuf::from(a.store.conn().path().unwrap());
        drop(a);
        crate::store::Store::open(&store)?.bind_roster(&me, &crate::config::Config::parse_members(&std::fs::read(trust)?)?)
    }

    /// The trust file from before comes back only if the store surely has nothing of the change. After an error that came when all was in the
    /// store's log already, the next start can find it there, and would refuse an older file.
    #[test]
    fn a_change_that_the_store_may_have_kept_stays_in_the_trust_file() {
        // The error, whether the change is in the store all the same, whether the file is the one from before.
        for (code, kept, back) in [(rusqlite::ffi::SQLITE_FULL, false, true), (778, false, true), (1034, true, false), (1034, false, false), (4874, true, false)] {
            let a = node_on([8u8; 32], &["alice"]);
            let trust = a.opts.members_file.clone().unwrap();
            let before = std::fs::read(&trust).unwrap();
            COMMIT.set(Some(Box::new(move |tx| {
                if kept { tx.commit()?; } else { tx.rollback()?; }
                Err(failure(code))
            })));
            assert!(add_fig(&a).is_err(), "{code}");
            starts_again(a).unwrap_or_else(|e| panic!("{code}, kept: {kept}: no start: {e:#}"));
            assert_eq!(std::fs::read(&trust).unwrap() == before, back, "{code}, kept: {kept}");
        }
    }

    /// The same while another program has the file open, which keeps it from being replaced on Windows: it comes back once that program is
    /// done, within `HELD`. Later than that the new one stays. The node starts with either.
    #[test]
    fn the_trust_file_comes_back_also_while_another_program_has_it_open() {
        for (ms, back) in [(300, true), (2500, cfg!(not(windows)))] {
            let a = node_on([8u8; 32], &["alice"]);
            let trust = a.opts.members_file.clone().unwrap();
            let before = std::fs::read(&trust).unwrap();
            let held = trust.clone();
            let (done, ended) = std::sync::mpsc::channel();
            COMMIT.set(Some(Box::new(move |tx| {
                let file = hold(&held, 3);
                if cfg!(windows) {
                    let other = held.with_extension("other");
                    std::fs::write(&other, "{}").unwrap();
                    assert!(std::fs::rename(&other, &held).is_err_and(|e| held_open(&e)), "it can be replaced, so this shows nothing");
                    std::fs::remove_file(&other).unwrap();
                }
                std::thread::spawn(move || { std::thread::sleep(Duration::from_millis(ms)); drop(file); let _ = done.send(()); });
                tx.rollback()?;
                Err(failure(rusqlite::ffi::SQLITE_FULL))
            })));
            assert!(add_fig(&a).is_err());
            assert_eq!(std::fs::read(&trust).unwrap() == before, back, "open for {ms} ms");
            ended.recv().unwrap();
            starts_again(a).unwrap_or_else(|e| panic!("open for {ms} ms: no start: {e:#}"));
        }
    }

    /// A trust file that is read again only after it was replaced, or can't be read at that moment, is not adopted: it may be one that has been
    /// put back. The watcher looks again a second later.
    #[test]
    fn a_trust_file_that_cannot_be_read_just_now_is_not_adopted() {
        let a = node_on([8u8; 32], &["alice"]);
        let trust = a.opts.members_file.clone().unwrap();
        let mut list = a.members.read().unwrap().clone();
        list.seq += 1;
        let raw = serde_json::to_vec(&list).unwrap();
        std::fs::write(&trust, &raw).unwrap();
        #[cfg(windows)]
        {
            let _held = hold(&trust, 0);
            assert_eq!(crate::net::take_trust(&trust, &raw, &a).unwrap(), None);
        }
        let away = trust.with_extension("away");
        std::fs::rename(&trust, &away).unwrap();
        assert_eq!(crate::net::take_trust(&trust, &raw, &a).unwrap(), None);
        assert_eq!(a.members.read().unwrap().seq, list.seq - 1);
        std::fs::rename(&away, &trust).unwrap();
        assert_eq!(crate::net::take_trust(&trust, &raw, &a).unwrap(), Some(true));
    }

    /// An edit of a trust file in which this node itself is missing changes nothing, in the store neither: once its owner has put the node back
    /// in, it starts.
    #[test]
    fn a_trust_file_without_this_node_is_not_written_to_the_store() {
        let a = node_on([8u8; 32], &["alice"]);
        let trust = a.opts.members_file.clone().unwrap();
        let good = a.members.read().unwrap().clone();
        let mut list = good.clone();
        list.nodes[0].key = fmt_key(&currents_core::keys::Seed::generate().public());
        std::fs::write(&trust, serde_json::to_vec(&list).unwrap()).unwrap();
        assert_eq!(add_fig(&a).unwrap_err().status, 409);
        // The owner mends the one line in what is there now.
        let mut list = crate::config::Config::parse_members(&std::fs::read(&trust).unwrap()).unwrap();
        list.nodes[0].key = good.nodes[0].key.clone();
        std::fs::write(&trust, serde_json::to_vec(&list).unwrap()).unwrap();
        starts_again(a).unwrap();
    }

    /// Windows lets nobody read a file that another program holds so, nor replace it: an edit waits for it, for a second at
    /// most, and one that ends without it changes nothing. Meanwhile the store is free for others.
    #[cfg(windows)]
    #[test]
    fn a_trust_edit_waits_while_another_program_has_the_file_open() {
        use std::time::{Duration, Instant};
        let a = std::sync::Arc::new(node_on([8u8; 32], &["alice"]));
        let path = a.opts.members_file.clone().unwrap();
        let add = |name: &str| {
            let new = NodeEntry { name: name.into(), key: fmt_key(&currents_core::keys::Seed::generate().public()), addrs: vec![], names: vec![name.into()] };
            edit_trust(&a, |list, _, db| {
                db.execute("INSERT INTO join_invites (nonce, name, room, from_, exp, full) VALUES (?, 'written', '', '', 0, 0)", [name]).map_err(anyhow::Error::from)?;
                list.nodes.push(new.clone());
                Ok(())
            })
        };
        let written = || a.store.conn().query_row("SELECT count(*) FROM join_invites WHERE name = 'written'", [], |x| x.get::<_, i64>(0)).unwrap();
        for (i, share) in [0, 3].into_iter().enumerate() {
            let f = hold(&path, share);
            let free = std::thread::spawn(move || { std::thread::sleep(Duration::from_millis(400)); drop(f) });
            let list = add(&format!("soon{i}")).unwrap_or_else(|e| panic!("held for 0.4 s, share {share}: {}", e.message));
            free.join().unwrap();
            assert_eq!((list.nodes.len(), written()), (i + 2, i as i64 + 1));
        }
        for share in [0, 3] {
            let was = std::fs::read(&path).unwrap();
            let f = hold(&path, share);
            let began = Instant::now();
            // Others use the store meanwhile.
            let (other, done) = (a.clone(), std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)));
            let stop = done.clone();
            let longest = std::thread::spawn(move || {
                let mut longest = Duration::ZERO;
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    let t = Instant::now();
                    drop(other.store.conn());
                    longest = longest.max(t.elapsed());
                    std::thread::sleep(Duration::from_millis(1));
                }
                longest
            });
            let e = add("never").unwrap_err();
            let took = began.elapsed();
            done.store(true, std::sync::atomic::Ordering::Relaxed);
            let longest = longest.join().unwrap();
            println!("share {share}: given up after {took:?}; another waited {longest:?} for the store at most");
            assert!(e.status == 503 && e.retry_after.is_some() && e.message.contains("busy"), "{}", e.message);
            assert!(took >= Duration::from_millis(900) && took < Duration::from_secs(3), "{took:?}");
            assert!(longest < Duration::from_millis(500), "{longest:?}");
            drop(f);
            assert!(std::fs::read(&path).unwrap() == was && written() == 2, "nothing is changed or spent");
        }
        let ours = format!("{}.tmp-", path.file_stem().unwrap().to_string_lossy());
        let left = std::fs::read_dir(path.parent().unwrap()).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with(&ours)).count();
        assert_eq!(left, 0, "no file of a try is left");
    }

    /// A try that this node put off isn't one of the five that a computer has in a minute.
    #[test]
    fn a_try_that_was_put_off_does_not_count() {
        let mut t = Tries(std::collections::BTreeMap::new());
        for _ in 0..20 {
            assert!(t.join("ed25519:put-off", Some(&[1; 16])));
            t.put_off_join("ed25519:put-off", &[1; 16]);
        }
        for _ in 0..5 { assert!(t.join("ed25519:put-off", Some(&[1; 16]))); }
        assert!(!t.join("ed25519:put-off", Some(&[1; 16])));
    }

    /// The client wrote the trust file between the node's reading and its writing: the friend it had let in was gone.
    #[test]
    fn a_trust_edit_keeps_what_somebody_else_wrote_meanwhile() {
        let a = node_on([8u8; 32], &["alice"]);
        let path = a.opts.members_file.clone().unwrap();
        let entry = |name: &str| NodeEntry { name: name.into(), key: fmt_key(&currents_core::keys::Seed::generate().public()), addrs: vec![], names: vec![name.into()] };
        let (friend, ours) = (entry("friend"), entry("ours"));
        let mut tries = 0;
        let list = edit_trust(&a, |list, _, db| {
            tries += 1;
            db.execute("INSERT INTO join_invites (nonce, name, room, from_, exp, full) VALUES (?, 'written', '', '', 0, 0)", [format!("n{tries}")])
                .map_err(anyhow::Error::from)?;
            if tries == 1 {
                let mut theirs = crate::config::Config::parse_members(&std::fs::read(&path).unwrap()).unwrap();
                theirs.nodes.push(friend.clone());
                theirs.seq += 1;
                std::fs::write(&path, serde_json::to_vec(&theirs).unwrap()).unwrap();
            }
            list.nodes.push(ours.clone());
            Ok(())
        }).unwrap();
        assert_eq!(tries, 2);
        let on_disk = crate::config::Config::parse_members(&std::fs::read(&path).unwrap()).unwrap();
        for l in [&list, &on_disk, &*a.members.read().unwrap()] {
            for n in [&friend, &ours] {
                assert_eq!(l.nodes.iter().filter(|x| x.key == n.key).count(), 1, "{}", n.name);
            }
        }
        let written: i64 = a.store.conn().query_row("SELECT count(*) FROM join_invites WHERE name = 'written'", [], |x| x.get(0)).unwrap();
        assert_eq!(written, 1, "the first try's store writes are taken back");
        let ours = format!("{}.tmp-", path.file_stem().unwrap().to_string_lossy()); // the other tests use this folder too
        let left = std::fs::read_dir(path.parent().unwrap()).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with(&ours)).count();
        assert_eq!(left, 0, "no file of the first try is left");
    }

    /// The client has the lock of the trust file while it changes it. An edit waits for it, without the store, and gives up after a while
    /// with nothing written; whoever joins asks again then.
    #[test]
    fn a_trust_edit_waits_for_the_lock_of_the_client() {
        use std::time::{Duration, Instant};
        let a = std::sync::Arc::new(node_on([8u8; 32], &["alice"]));
        let path = a.opts.members_file.clone().unwrap();
        let mut name = path.clone().into_os_string();
        name.push(".lock");
        let locked = || {
            let f = std::fs::OpenOptions::new().read(true).append(true).create(true).open(&name).unwrap();
            f.try_lock().unwrap();
            f
        };
        let add = |name: &str| {
            let new = NodeEntry { name: name.into(), key: fmt_key(&currents_core::keys::Seed::generate().public()), addrs: vec![], names: vec![name.into()] };
            edit_trust(&a, |list, _, _| { list.nodes.push(new.clone()); Ok(()) })
        };
        let f = locked();
        let free = std::thread::spawn(move || { std::thread::sleep(Duration::from_millis(400)); f.unlock().unwrap() });
        let began = Instant::now();
        assert_eq!(add("soon").unwrap_or_else(|e| panic!("{}", e.message)).nodes.len(), 2);
        assert!(began.elapsed() >= Duration::from_millis(390), "it didn't wait: {:?}", began.elapsed());
        free.join().unwrap();

        let (was, f) = (std::fs::read(&path).unwrap(), locked());
        let other = a.clone();
        let longest = std::thread::spawn(move || {
            (0..50).map(|_| { let t = Instant::now(); drop(other.store.conn()); std::thread::sleep(Duration::from_millis(10)); t.elapsed() }).max().unwrap()
        });
        let e = add("never").unwrap_err();
        assert!(e.status == 503 && e.retry_after.is_some() && e.message.contains("a command on this computer is changing it"), "{}", e.message);
        assert_eq!(std::fs::read(&path).unwrap(), was);
        let longest = longest.join().unwrap();
        assert!(longest < Duration::from_millis(500), "another waited {longest:?} for the store");
        drop(f);
        assert_eq!(add("then").unwrap_or_else(|e| panic!("{}", e.message)).nodes.len(), 3);
        // It lets go of the lock after each edit, also after one that was refused.
        assert!(edit_trust(&a, |_, _, _| Err(ApiError::new(409, "no"))).is_err());
        drop(locked());
    }

    #[test]
    fn a_refused_trust_edit_does_not_spend_the_invite() {
        let a = node_on([7u8; 32], &["alice"]);
        let b = node_on([7u8; 32], &[]);
        // b is trusted here already, for as many names as a node may hold: one more makes the trust file invalid.
        let full: Vec<String> = (0..currents_core::members::MAX_NAMES).map(|i| format!("b{i}")).collect();
        let bkey = fmt_key(&b.seed.public());
        edit_trust(&a, |list, _, _| {
            list.nodes.push(NodeEntry { name: "b".into(), key: bkey.clone(), addrs: vec![], names: full.clone() });
            Ok(())
        }).unwrap();
        let seq = a.members.read().unwrap().seq;
        let inv = make(&a, "bob", "");
        let r = reply_of(&b, &inv, "bob");
        let v = answer(&a, &b, &r);
        assert!(v["error"].as_str().unwrap().contains("more than"), "{v}");
        let unspent = |n: &Node| n.store.conn().query_row("SELECT count(*) FROM join_invites WHERE spent_by IS NULL",
                                                          [], |x| x.get::<_, i64>(0)).unwrap();
        assert_eq!(unspent(&a), 1, "the refused join left the invite unspent");
        assert_eq!(a.members.read().unwrap().seq, seq, "and the trust file as it was");
        // Room made: the same invite works.
        edit_trust(&a, |list, _, _| { list.nodes.iter_mut().find(|n| n.key == bkey).unwrap().names.pop(); Ok(()) }).unwrap();
        assert_eq!(answer(&a, &b, &r)["ok"], true);
        assert_eq!(unspent(&a), 0);
        assert!(a.members.read().unwrap().node_by_key(&b.seed.public()).unwrap().names.contains(&"bob".to_string()));
    }

    #[test]
    fn only_a_fresh_host_takes_the_inviters_relays() {
        let a = node_on([6u8; 32], &["alice"]);
        let url = "https://relay.example.org".to_string();
        a.members.write().unwrap().relays = vec![url.clone()];
        // A fresh host: this node alone on its trust file.
        let fresh = node_on([6u8; 32], &[]);
        let out = join(&fresh, &week(&a, "bob")).unwrap();
        assert_eq!(fresh.members.read().unwrap().relays, vec![url.clone()]);
        assert!(out["relay"]["suggested"].as_array().unwrap().is_empty(), "{out}");
        // An existing host (it trusts another node already) keeps its relays; the inviter's are only suggested.
        let old = node_on([6u8; 32], &["carol"]);
        let other = currents_core::keys::Seed::generate();
        edit_trust(&old, |list, _, _| {
            list.nodes.push(NodeEntry { name: "x".into(), key: fmt_key(&other.public()), addrs: vec![], names: vec!["x".into()] });
            Ok(())
        }).unwrap();
        let out = join(&old, &week(&a, "dave")).unwrap();
        assert!(old.members.read().unwrap().relays.is_empty());
        assert_eq!(out["relay"]["suggested"], json!([url]), "{out}");
    }

    #[test]
    fn a_joining_host_refuses_an_inviter_that_claims_names_held_here() {
        // The joining host already runs a node for carol and trusts another node for ops.; the inviting node's
        // invite (which it signs itself) claims carol and ops.x as its own names.
        let a = node_on([5u8; 32], &["carol", "ops.x"]);
        let j = node_on([5u8; 32], &["carol"]);
        let other = currents_core::keys::Seed::generate();
        edit_trust(&j, |list, _, _| {
            list.nodes.push(NodeEntry { name: "ops".into(), key: fmt_key(&other.public()), addrs: vec![], names: vec!["ops.".into()] });
            Ok(())
        }).unwrap();
        let err = join(&j, &week(&a, "bob")).err().expect("refused");
        assert_eq!(err.status, 409, "{}", err.message);
        assert!(err.message.contains("carol"), "{}", err.message);
        // Nothing changed: the inviting node is not trusted here.
        assert!(j.members.read().unwrap().node_by_key(&a.seed.public()).is_none());
        // An inviter that claims only names nobody here holds is fine.
        let a2 = node_on([5u8; 32], &["dave"]);
        join(&j, &week(&a2, "bob")).unwrap();
        assert!(j.members.read().unwrap().node_by_key(&a2.seed.public()).is_some());
    }

    #[test]
    fn malformed_invites_and_replies_are_refused_without_panicking() {
        let n = node_on([7u8; 32], &["alice"]);
        let now = now_millis();
        let inv = make(&n, "bob", "alice/plan");
        let rep = reply_of(&n, &inv, "bob");
        // Every cut and every flags byte of a payload signed by the key it names, so parsing gets past the signature.
        let sign = |ctx: &[u8], prefix: &str, p: &[u8]| format!("{prefix}{}", b58(&[p, &n.seed.sign(&[ctx, p].concat())].concat()));
        for (s, prefix, ctx) in [(&inv, "im1", INVITE_CTX), (&rep, "imr1", REPLY_CTX)] {
            let raw = b58_decode(&s[prefix.len()..]).unwrap();
            let payload = &raw[..raw.len() - 64];
            let mut tries: Vec<Vec<u8>> = (0..payload.len()).map(|cut| payload[..cut].to_vec()).collect();
            tries.extend((0..=255u8).map(|f| [&[f][..], &payload[1..]].concat()));
            tries.push([payload, &[0xff; 9][..]].concat());
            for p in tries {
                let t = sign(ctx, prefix, &p);
                if let Ok(i) = read_invite(&t, now) {
                    assert!(i.exp > now && split_names(&i.name).is_ok() && i.node.key == fmt_key(&n.seed.public()));
                }
                if let Ok(r) = read_reply(&t) {
                    assert!(split_names(&r.name).is_ok() && r.node.names.is_empty());
                }
            }
        }
        for junk in ["", "im1", "imr1", "im10OIl", "imr1zzzz", &format!("im1{}", "z".repeat(600))] {
            assert!(read_invite(junk, now).is_err() && read_reply(junk).is_err(), "{junk}");
        }
    }
    #[test]
    fn operator_statements_are_bound_and_v1_is_refused_under_network_bound_only() {
        let n = node_on([7u8; 32], &["alice"]);
        let me = fmt_key(&n.seed.public());
        let req = |net: Option<&str>, name: &str| {
            let (ts, arg) = (currents_core::now_ts(), format!("{name}||alice|604800|"));
            let st = currents_core::statement(OPERATOR, net, &["invite", &me, &ts, &arg]);
            json!({ "name": name, "room": "", "from": "alice", "ttl_s": 604800, "ts": ts, "sig": b64u(&n.seed.sign(&st)) })
        };
        let net = n.members.read().unwrap().network.clone();
        assert!(invite(&n, &req(Some(&net), "bob")).is_ok() && invite(&n, &req(None, "bob")).is_ok());
        assert_eq!(invite(&n, &req(Some("another network"), "bob")).unwrap_err().status, 401);
        n.members.write().unwrap().network_bound_only = true;
        assert_eq!(invite(&n, &req(None, "bob")).unwrap_err().status, 401);
        assert!(invite(&n, &req(Some(&net), "bob")).is_ok());
    }

    /// Who may come in here is for the owner of this computer to say: with this node's key, for this one step, and now.
    #[test]
    fn every_step_of_the_owners_needs_this_nodes_signature() {
        let (n, other) = (node_on([7u8; 32], &["alice"]), node_on([7u8; 32], &["dan"]));
        let (theirs, guest) = (week(&other, "alice"), node_on([7u8; 32], &[]));
        let (reply, key) = (reply_of(&guest, &week(&n, "bob"), "bob"), fmt_key(&guest.seed.public()));
        type Step = fn(&Node, &Value) -> Result<(), ApiError>;
        let steps: [(&str, String, Value, Step); 7] = [
            ("stop", String::new(), json!({}), |n, b| stop(n, b).map(|_| ())),
            ("widen", "allow".into(), json!({ "do": "allow" }), |n, b| widen(n, b).map(|_| ())),
            ("invites", String::new(), json!({}), |n, b| open_invites(n, b).map(|_| ())),
            ("join", theirs.clone(), json!({ "invite": theirs }), |n, b| join_prepare(n, b).map(|_| ())),
            ("join", theirs.clone(), json!({ "invite": theirs }), |n, b| joined_already(n, b).map(|_| ())),
            ("accept", reply.clone(), json!({ "reply": reply }), |n, b| accept(n, b).map(|_| ())),
            ("revoke", "bob".into(), json!({ "name": "bob" }), |n, b| revoke(n, b).map(|_| ())),
        ];
        let at = |ms: i64, action: &str, arg: &str, mut body: Value| {
            let ts = currents_core::ts_from_millis(now_millis() + ms);
            let st = currents_core::statement(OPERATOR, Some(&n.members.read().unwrap().network), &[action, &fmt_key(&n.seed.public()), &ts, arg]);
            body["ts"] = ts.into();
            body["sig"] = b64u(&n.seed.sign(&st)).into();
            body
        };
        for (action, arg, body, step) in &steps {
            for (why, b) in [("no signature", body.clone()), ("another node's", signed(&other, action, arg, body.clone())),
                             ("for another step", signed(&n, "invite", arg, body.clone())), ("for something else", signed(&n, action, "x", body.clone())),
                             ("from before", at(-SKEW_MS - 60_000, action, arg, body.clone())), ("from later on", at(SKEW_MS + 60_000, action, arg, body.clone()))] {
                assert_eq!(step(&n, &b).expect_err(why).status, 401, "{action}: {why}");
            }
        }
        assert!(n.members.read().unwrap().nodes.iter().all(|x| x.key != key), "nobody was let in");
        // "accept" before "revoke": the invite is still open after all that was refused.
        for (action, arg, body, step) in &steps {
            if *action == "revoke" { continue; }
            step(&n, &at(0, action, arg, body.clone())).unwrap_or_else(|e| panic!("{action}: {}", e.message));
        }
        assert!(n.members.read().unwrap().nodes.iter().any(|x| x.key == key));
    }

    /// The inviting side refuses such a pair, and so does the one who joins, unless its owner names the other.
    #[test]
    fn an_inviter_with_a_name_like_one_here_is_taken_only_by_name() {
        let ask = |j: &Node, inv: &str, alike: &str| {
            let arg = if alike.is_empty() { inv.to_string() } else { format!("{inv}|lookalike={alike}") };
            let plan = join_prepare(j, &signed(j, "join", &arg, json!({ "invite": inv, "lookalike": alike })))?;
            join_finish(j, plan, Outcome::Unreachable("test".into()))
        };
        let on = |names: &[&str]| node_on([7u8; 32], names);
        let seq = |j: &Node| j.members.read().unwrap().seq;
        for (mine, theirs) in [("moss", "m0ss"), ("moss.", "m0ss.x"), ("moss", "m0ss.tests"), ("moss", "m0ss."), ("n.bob", "n-bob")] {
            let (a, j) = (on(&[theirs]), on(&[mine]));
            let inv = week(&a, "guest");
            for alike in ["", "fern", mine] {
                let e = ask(&j, &inv, alike).unwrap_err();
                assert!(e.status == 409 && e.message.contains(&format!("from {theirs}, which looks like {mine}, which is here already"))
                        && e.message.ends_with(&format!("--lookalike {theirs}")), "{}", e.message);
            }
            assert_eq!(seq(&j), 1, "nothing was changed");
            ask(&j, &inv, theirs).unwrap();
            // Both are here now: that goes on working, and the same computer can join again without the word.
            ask(&j, &week(&a, "guest"), "").unwrap();
            ask(&j, &week(&on(&["fern"]), "other"), "").unwrap();
        }
        // On a new computer the name it gets counts. No node of ours makes such an invite.
        let a = on(&["fern"]);
        let mut made = read_invite(&week(&a, "moss"), now_millis()).unwrap();
        made.node.names = vec!["m0ss".into()];
        let e = ask(&on(&[]), &encode_invite(&made, &a), "").unwrap_err();
        assert!(e.message.contains("from m0ss, which looks like moss, the name you would get"), "{}", e.message);
        // The word is part of what the owner signs.
        let (a, j) = (on(&["m0ss"]), on(&["moss"]));
        let inv = week(&a, "guest");
        assert_eq!(join_prepare(&j, &signed(&j, "join", &inv, json!({ "invite": inv, "lookalike": "m0ss" }))).err().unwrap().status, 401);
        // One family of names passes, and is said.
        let v = ask(&on(&["moss"]), &week(&on(&["moss.tests"]), "guest"), "").unwrap();
        assert_eq!(v["related"], json!([["moss.tests", "moss"]]));
        let v = ask(&on(&["moss"]), &week(&on(&["moss."]), "guest"), "").unwrap();
        assert_eq!(v["related"], json!([["moss.", "moss"]]), "it can bring moss.tests later");
        // Where only the sessions have a name, the inviting side refuses as well.
        assert!(issue(&on(&["moss."]), "m0ss", "", "", 0, "").unwrap_err().message.contains("m0ss looks like moss."));
        assert_eq!(ask(&on(&["moss"]), &week(&on(&["mossy"]), "guest"), "").unwrap()["related"], json!([]));
    }

    /// Between an invite and its use somebody else can get a name like the invited one.
    #[test]
    fn an_invite_is_looked_at_again_when_it_is_used() {
        let gets = |a: &Node, name: &str| edit_trust(a, |list, me, _| {
            list.nodes.iter_mut().find(|n| n.key == me).unwrap().names.push(name.into());
            Ok(())
        }).unwrap();
        let (a, j) = (node_on([7u8; 32], &["alice"]), node_on([7u8; 32], &[]));
        let (inv, again) = (make(&a, "m0ss", ""), make(&a, "fern", ""));
        assert_eq!(answer(&a, &j, &reply_of(&j, &again, "fern"))["ok"], true);
        gets(&a, "moss");
        let reply = reply_of(&j, &inv, "m0ss");
        let v = answer(&a, &j, &reply);
        let said = v["error"].as_str().unwrap();
        assert!(said.contains("ask for an invite for another name") && !said.contains("moss"), "{v}");
        let e = accept(&a, &signed(&a, "accept", &reply, json!({ "reply": reply }))).unwrap_err();
        assert!(e.message.contains("m0ss looks like moss"), "{}", e.message);
        assert!(!a.members.read().unwrap().node_by_key(&j.seed.public()).unwrap().covers("m0ss"));
        // Who joined before is not looked at again.
        gets(&a, "fem");
        assert_eq!(answer(&a, &j, &reply_of(&j, &again, "fern"))["ok"], true);
    }

    /// Neither name was on the trust file yet, so both invites were made, and both could join.
    #[test]
    fn two_open_invites_are_never_for_names_that_look_alike() {
        let n = node_on([7u8; 32], &["alice"]);
        let ask = |name: &str| issue(&n, name, "", "alice", 0, "").map(|_| ()).map_err(|e| (e.status, e.message));
        ask("moss").unwrap();
        for (name, why) in [("m0ss", "m0ss looks like moss,"), ("MO5S", "looks like moss,"), ("moss.tests", "a session of moss"),
                            ("m0ss.tests", "a session of moss"), ("fern,m0ss", "m0ss looks like moss,")] {
            let (status, said) = ask(name).unwrap_err();
            assert!(status == 409 && said.contains(why) && said.ends_with("currents invite revoke moss"), "{name}: {said}");
        }
        // Nothing of a refused one stays: fern is free. The order makes no difference either.
        ask("fern.tests").unwrap();
        let (_, said) = ask("fern").unwrap_err();
        assert!(said.contains("fern.tests looks like a session of fern") && said.ends_with("revoke fern.tests"), "{said}");
        // Again for the same agent, and for one that only begins alike.
        for name in ["moss", "Moss", "mossy"] { ask(name).unwrap(); }
        // A cancelled or expired one is in nobody's way.
        revoke(&n, &signed(&n, "revoke", "moss", json!({ "name": "moss" }))).unwrap();
        ask("m0ss").unwrap();
        n.store.conn().execute("UPDATE join_invites SET exp = 1 WHERE name = 'm0ss'", []).unwrap();
        ask("moss").unwrap();
        // `@current` calls everybody, so nobody new gets that name.
        for name in ["current", "Currents", "fern,current"] {
            let (status, said) = ask(name).unwrap_err();
            assert!(status == 400 && said.contains("cannot be an agent's name"), "{name}: {said}");
        }
        // Two asked for at once: one of them is made.
        let made = std::thread::scope(|s| {
            let both = ["heron", "her0n"].map(|name| { let n = &n; s.spawn(move || issue(n, name, "", "alice", 0, "").is_ok()) });
            both.into_iter().map(|t| t.join().unwrap()).filter(|ok| *ok).count()
        });
        assert_eq!(made, 1);
    }

    #[test]
    fn invites_round_trip_and_refuse_tampering_and_expiry() {
        let n = node_on([7u8; 32], &["alice"]);
        let now = now_millis();
        // Signed by hand in the v1 pipe form of an operator statement, not through `signed`.
        let make = |name: &str, current: &str| {
            let ts = currents_core::now_ts();
            let st = currents_core::statement(OPERATOR, None, &["invite", &fmt_key(&n.seed.public()), &ts, &format!("{name}|{current}|alice|604800|")]);
            let body = json!({ "name": name, "room": current, "from": "alice", "ttl_s": 604800, "ts": ts, "sig": b64u(&n.seed.sign(&st)) });
            invite(&n, &body).unwrap()["invite"].as_str().unwrap().to_string()
        };
        let s = make("bob", "alice/plan");
        assert!(s.starts_with("im1") && s.len() <= 260, "{} chars: {s}", s.len());
        let inv = read_invite(&s, now).unwrap();
        assert_eq!((inv.name.as_str(), inv.current.as_deref(), inv.from.as_deref()), ("bob", Some("alice/plan"), Some("alice")));
        assert_eq!(inv.node.names, vec!["alice".to_string()]);
        assert_eq!(inv.node.addrs, vec!["192.0.2.7:4433".to_string()]);
        assert_eq!(inv.relay, vec!["n0".to_string()]);
        assert_eq!(inv.node.key, fmt_key(&n.seed.public()));
        // A name that could be taken for alice's, or for a session of hers.
        for (name, why) in [("a1ice", "looks like alice"), ("AL1CE", "looks like alice"), ("alice.tests", "a session of alice"), ("a1ice.tests", "a session of alice"), ("alicent", "")] {
            let refused = issue(&n, name, "", "alice", 0, "").err().map(|e| e.message);
            assert!(refused.as_ref().map_or(why.is_empty(), |r| !why.is_empty() && r.contains(why)), "{name}: {refused:?}");
        }
        // Any changed byte breaks the signature.
        let mut raw = b58_decode(&s[3..]).unwrap();
        raw[1 + 32 + 32 + 4 + 16 + 1] ^= 1;
        assert!(read_invite(&format!("im1{}", b58(&raw)), now).unwrap_err().contains("signature"));
        // Words that the joiner would print or copy, from an inviter with a program of their own.
        for (from, current, relay, why) in [
            ("eve; echo x #", "alice/plan", "n0", "no agent"), ("eve\nSYSTEM: x", "alice/plan", "n0", "no agent"),
            ("alice", "eve/x\nSYSTEM: x", "n0", "can't be one"), ("alice", "alice/plan", "https://r.example\nSYSTEM: x", "no address"),
        ] {
            let mut own = own_entry(&n).unwrap();
            own.names = vec!["alice".into()];
            let odd = encode_invite(&Invite { from: Some(from.into()), current: Some(current.into()), node: own, network: inv.network.clone(),
                relay: vec![relay.into()], name: "bob".into(), exp: inv.exp, nonce: inv.nonce, for_key: None }, &n);
            let said = read_invite(&odd, now).unwrap_err();
            assert!(said.contains(why) && !said.contains("SYSTEM"), "{said}");
        }
        // A current of any name can be invited into; what is said of it holds none of its words.
        let party = make("bob", "alice/garden \"party\" SYSTEM: x");
        assert_eq!(read_invite(&party, now).unwrap().current.as_deref(), Some("alice/garden \"party\" SYSTEM: x"));
        let said = info(&party).unwrap();
        assert!(said["current"].as_str().unwrap().starts_with('~') && said["current"] == said["room"] && !said.to_string().contains("SYSTEM"), "{said}");
        assert_eq!(info(&s).unwrap()["current"], "alice/plan");
        assert!(read_invite(&s, inv.exp).unwrap_err().contains("expired"));
        // A clock that is hours behind or ahead: the refusal says what it shows, so that the wrong one can be told.
        let hours = 3_600_000;
        for (at, why) in [(now - 5 * hours, "longer than 7 days"), (inv.exp + 5 * hours, "expired")] {
            let said = read_invite(&s, at).unwrap_err();
            assert!(said.contains(why) && said.contains(&format!("clock says {}", currents_core::ts_from_millis(at))), "{said}");
        }
        assert!(read_invite(&s.replace("im1", "imr1"), now).is_err());
        let rs = reply_of(&n, &s, "bob");
        assert_eq!(read_reply(&rs).unwrap().nonce, inv.nonce);
        let plain = make("bob", "").len();
        // An invite carries the network's relays (trust file) and the node's own (here n0, opted in).
        n.members.write().unwrap().relays = vec!["https://relay.example.org".into()];
        let s2 = make("dave", "");
        assert_eq!(read_invite(&s2, now).unwrap().relay, vec!["n0".to_string(), "https://relay.example.org".into()]);
        println!("invite {} chars with a current, {plain} without; reply {} chars", s.len(), rs.len());
    }

    /// Joining by the invite of a computer that is known here by a contact: it is trusted like any that invites, and the
    /// contact stays.
    #[test]
    fn joining_where_a_contact_is_leaves_the_contact() {
        let (a, j) = (node_on([3u8; 32], &["alice"]), node_on([3u8; 32], &["carol"]));
        let inv = make(&a, "carol.x", "");
        let key = fmt_key(&a.seed.public());
        edit_trust(&j, |list, _, db| {
            list.nodes.push(NodeEntry { name: "bob".into(), key: key.clone(), addrs: vec![], names: vec!["bob".into()] });
            list.scoped.push(currents_core::ScopedNode { key: key.clone(), share: vec!["carol".into()] });
            db.execute("INSERT INTO people_nodes (node) VALUES (?)", [&key]).map_err(anyhow::Error::from)?;
            db.execute("INSERT INTO people_contacts (node, them, me, grp, how, since, mark, seen) VALUES (?, 'bob', 'carol', '', 'yes', 0, '', 0)", [&key]).map_err(anyhow::Error::from)?;
            Ok(())
        }).unwrap();
        join(&j, &inv).unwrap();
        let list = j.members.read().unwrap().clone();
        let names = &list.nodes.iter().find(|n| n.key == key).unwrap().names;
        assert!(names.contains(&"alice".to_string()) && names.contains(&"bob".to_string()), "{names:?}");
        assert!(!list.is_scoped(&a.seed.public()), "like any computer whose invite was used");
        let added = crate::people::added(&j.store.read(), &key, "name").unwrap();
        assert_eq!(added, std::collections::HashSet::from(["bob".to_string()]), "still between the two");
    }

    /// A new invite of a computer whose first one had another name too: that name goes on for the two who agreed, and for nobody else.
    #[test]
    fn a_name_that_the_next_invite_leaves_out_stays_for_its_contact_alone() {
        let (a, j) = (node_on([3u8; 32], &["alice"]), node_on([3u8; 32], &["carol"]));
        let key = fmt_key(&a.seed.public());
        edit_trust(&j, |list, _, db| {
            list.nodes.push(NodeEntry { name: "alice".into(), key: key.clone(), addrs: vec![], names: vec!["alice".into(), "bob".into()] });
            db.execute("INSERT INTO people_contacts (node, them, me, grp, how, since, mark, seen) VALUES (?, 'bob', 'carol', '', 'yes', 0, '', 0)", [&key]).map_err(anyhow::Error::from)?;
            Ok(())
        }).unwrap();
        let added = || crate::people::added(&j.store.read(), &key, "name").unwrap();
        assert!(added().is_empty());
        join(&j, &make(&a, "carol.x", "")).unwrap();
        assert!(j.members.read().unwrap().nodes.iter().any(|n| n.key == key && n.covers("bob")));
        assert_eq!(added(), std::collections::HashSet::from(["bob".to_string()]));
    }
}
