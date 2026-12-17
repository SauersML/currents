//! Live connections: what one agent puts in at one end comes out at the other, both ways if they want.
//!
//! The opener names the other agent and the directions (its yes); that agent joins (its yes). Each agent's program
//! holds a WebSocket to its own node: binary frames are the bytes, text frames are notices (`note`); or the node holds
//! the end for an agent without a program (`held`). Two agents on one node are joined in its memory; otherwise the two nodes
//! speak LIVE_ALPN, one QUIC connection for each live connection, so a stream shares no flow control, no lock and no
//! store write with mail: a short handshake (`Ask`, `Offer`, `Join`, welcome), then the bytes. Both agents' own keys sign
//! the handshake (`Terms`): being a node that certifies an agent is not enough to speak as it here. Both agents'
//! standing is checked again whenever trust changes. Nothing is stored: a node that restarts ends its connections.

mod held;
mod tell;
pub mod tools;

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, ensure, Result};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{RawQuery, State};
use axum::response::Response;
use bytes::Bytes;
use futures::future::ready;
use futures::{Sink, SinkExt, Stream, StreamExt};
use iroh::endpoint::{ConnectOptions, Connection, ConnectionError, QuicTransportConfig, RecvStream, SendStream, WeakConnectionHandle};
use iroh::protocol::{AcceptError, ProtocolHandler};
use islandmail_core::addr::{norm, same};
use islandmail_core::keys::{fmt_key, parse_key, PublicKey};
use islandmail_core::sigs::agent_sign;
use islandmail_core::{b64u, b64u_decode, now_millis, now_ts, random_bytes};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{oneshot, watch, Notify};
use tokio::time::timeout;

use crate::api::{blocking, json_resp, params, AppState};
use crate::node::{ApiError, Caller, Node};
use tell::Wishes;

pub const LIVE_ALPN: &[u8] = b"islandmail/live/1";
const MAX_HEAD: usize = 4096;
/// Bytes read from a stream at once, and the most one WebSocket frame from a program may carry is four of these.
const CHUNK: usize = 64 * 1024;
/// Ends a node holds at once, and one agent. Each takes one of the API's connections (`api::max_connections`: 128 under
/// macOS' default limits), so live connections leave most of them to mail.
const MAX_ENDS: usize = 32;
const MAX_ENDS_PER_AGENT: usize = 8;
const HEAD_WAIT: Duration = Duration::from_secs(10);
/// A node silent for this long has vanished; one that is there says so every QUIET / 4. What this side sends into the
/// silence starts the time once more, so it is noticed after twice this at most. The shorter time of the two nodes
/// counts for both, so the joining one sets it.
const QUIET: Duration = Duration::from_millis(4500);
/// Requests to join one node may have open here at once.
const MAX_ASKS: usize = 8;
const DIAL_WAIT: Duration = Duration::from_secs(20);
/// How long a close waits for what a held end's agent wrote before it.
const CLOSE_WAIT: Duration = Duration::from_secs(10);
/// Bytes a program may send before the other agent has joined.
const EARLY: usize = 1 << 20;
/// The longest `read` waits for something new, under clients' usual 30 s HTTP timeouts.
const MAX_READ_WAIT: u64 = 25;
const DAY_MS: i64 = 24 * 3600 * 1000;

/// Close codes. The other node's words are never shown to an agent, only what this node makes of its code (`told`).
const FINISHED: u32 = 200;
const ENDED: u32 = 1;
const NOT_TRUSTED: u32 = 403;
/// Nobody ended it: the network or a node is gone. A node that stops closes all its connections with this code.
const LOST: u32 = 0;
/// It lasted a day.
const OVERDUE: u32 = 408;

/// The code in one word, for hosts and programs.
fn reason(code: u32) -> &'static str {
    match code { FINISHED => "finished", NOT_TRUSTED => "not_accepted", LOST => "lost", OVERDUE => "expired", _ => "ended" }
}

/// The joining node's request: WHO, one of its agents, joins the connection NAME that OPENER opened.
#[derive(Serialize, Deserialize)]
struct Ask {
    network: String,
    who: String,
    opener: String,
    name: String,
    nonce: String,
}

/// The opener's node's answer: what the joining agent may do, signed by the opener. `No` says nothing more, so asking
/// tells nobody what is open.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Offer {
    Yes { reads: bool, writes: bool, nonce: String, sig: String },
    No,
}

/// The joining agent's signature; the opener's node then answers `true` and the bytes begin.
#[derive(Serialize, Deserialize)]
struct Join {
    sig: String,
}

/// What both agents sign, each in its role: who joins what of whom, between which two nodes, what the joining one may
/// do, and a random value from each side, so a signature is good for this one connection and needs no clock.
struct Terms<'a> {
    ask: &'a Ask,
    nodes: [String; 2],
    reads: bool,
    writes: bool,
    nonce: &'a str,
}

impl Terms<'_> {
    fn bytes(&self, role: &str) -> Vec<u8> {
        let a = self.ask;
        serde_json::to_vec(&("islandmail/live/v1", role, &a.network, &a.opener, &a.name, &a.who, &self.nodes, self.reads, self.writes, &a.nonce, self.nonce))
            .expect("strings and booleans")
    }
}

fn nonce() -> String {
    b64u(&random_bytes::<16>())
}

/// WHO's signature, by the key this node holds for it (as for its mail).
fn sign(node: &Node, who: &Caller, bytes: &[u8]) -> Result<String> {
    let (_, seed) = tokio::task::block_in_place(|| node.local_key(who)).ok_or_else(|| anyhow!("this node does not hold {}'s agent key", who.name))?;
    let hybrid = node.agents().iter().any(|a| a.key == seed.public() && a.hybrid.is_some());
    Ok(b64u(&agent_sign(&seed, hybrid, bytes)))
}

/// The key of the agent NAME at home on PEER that made SIG over BYTES.
fn signer(node: &Node, name: &str, peer: &PublicKey, sig: &str, bytes: &[u8]) -> Option<PublicKey> {
    let (sig, list) = (b64u_decode(sig)?, node.members.read().unwrap().clone());
    node.agents().iter().find(|a| same(&a.name, name) && a.homes.contains(peer) && a.signed(&list, &sig, |_| bytes.to_vec())).map(|a| a.key)
}

/// Live connections are new, so unlike mail they need no classical TLS for older nodes.
fn post_quantum(conn: &Connection) -> Result<()> {
    ensure!(crate::net::key_exchange(conn) == Some(crate::net::PEER_KEY_EXCHANGE), "the connection is not post-quantum");
    Ok(())
}

/// One agent's end of a live connection on this node.
pub struct End {
    who: Caller,
    opener: String,
    name: String,
    /// The agent at the other end, and what this one does: puts bytes in, gets the other's.
    other: String,
    /// The keys the other agent had when this end was made: a key certified for its name later does not count.
    keys: Vec<PublicKey>,
    puts: bool,
    gets: bool,
    since: i64,
    joined: AtomicBool,
    sent: AtomicU64,
    received: AtomicU64,
    /// Where the opener waits for the one join it allows.
    slot: Mutex<Option<oneshot::Sender<Line>>>,
    stop: Arc<Notify>,
    /// When it ends at the latest: with the program's token, or a day after a held end began.
    until: i64,
    held: Option<Arc<held::Held>>,
    /// Once joined: None when the other agent is on this node.
    conn: OnceLock<Option<WeakConnectionHandle>>,
}

/// The near side of an end: what its agent puts in, and where what arrives goes.
struct Program {
    sink: Pin<Box<dyn Sink<Message, Error = ()> + Send>>,
    stream: Pin<Box<dyn Stream<Item = Message> + Send>>,
}

impl From<WebSocket> for Program {
    fn from(socket: WebSocket) -> Program {
        let (sink, stream) = socket.split();
        Program {
            sink: Box::pin(sink.sink_map_err(|_| ())),
            stream: Box::pin(stream.take_while(|m| ready(m.is_ok())).filter_map(|m| ready(m.ok()))),
        }
    }
}

impl End {
    fn opened_here(&self) -> bool {
        same(&self.opener, &self.who.name)
    }

    fn id(&self) -> String {
        format!("{}/{}", self.opener, self.name)
    }

    /// How the bytes go now, and the milliseconds there and back.
    fn path(&self) -> Option<(&'static str, f64)> {
        let Some(conn) = self.conn.get()? else { return Some(("on this node", 0.0)) };
        let conn = conn.upgrade()?;
        let paths = conn.paths();
        let now = paths.iter().find(|p| p.is_selected()).map(|p| {
            (if p.is_ip() { "directly" } else { "through a relay" }, (p.rtt().as_secs_f64() * 10_000.0).round() / 10.0)
        });
        now
    }
}

/// An end's place in the node's list, for as long as it lasts.
struct Seat {
    node: Arc<Node>,
    end: Arc<End>,
    /// A held end stays in the list after it ended, until its agent knows and has read the rest (`forget`).
    keep: bool,
}

impl Seat {
    fn take(node: &Arc<Node>, end: End) -> Result<Seat, ApiError> {
        let end = Arc::new(end);
        let mut ends = node.live.lock().unwrap();
        forget(&mut ends);
        if let Some(e) = ends.iter().find(|e| e.who.sub == end.who.sub && same(&e.who.name, &end.who.name) && e.id() == end.id()) {
            let unread = e.held.as_ref().map_or(0, |h| h.unread());
            return Err(ApiError::new(409, format!("you already have {} ({unread} bytes unread); read and close it first, or take another name", end.id())));
        }
        if ends.iter().filter(|e| e.who.sub == end.who.sub).count() >= MAX_ENDS_PER_AGENT {
            return Err(ApiError::new(429, format!("at most {MAX_ENDS_PER_AGENT} live connections per agent")));
        }
        if ends.len() >= MAX_ENDS {
            return Err(ApiError::new(503, "this node holds as many live connections as it can; try again later"));
        }
        ends.push(end.clone());
        Ok(Seat { node: node.clone(), end, keep: false })
    }

    /// Puts END in this place, once it is known what the other side offers.
    fn becomes(&mut self, end: End) {
        let end = Arc::new(end);
        if let Some(e) = self.node.live.lock().unwrap().iter_mut().find(|e| Arc::ptr_eq(e, &self.end)) {
            *e = end.clone();
        }
        self.end = end;
    }

    /// Whether both agents still stand: this one here, and the other with its key on its node.
    fn stands(&self, other: Option<&Far>) -> bool {
        let me = self.node.me();
        let agents = self.node.agents();
        agents.iter().any(|a| same(&a.name, &self.end.who.name) && a.sub == self.end.who.sub
                              && fmt_key(&a.key) == self.end.who.key && (a.pinned || a.homes.contains(&me)))
            && other.is_none_or(|o| agents.iter().any(|a| same(&a.name, &self.end.other) && a.key == o.key && (a.homes.contains(&o.node) || a.pinned && o.node == me)))
    }

    /// A yes lasts a day at most.
    fn expires(&self) -> tokio::time::Sleep {
        tokio::time::sleep(Duration::from_millis((self.end.until - now_millis()).max(0) as u64))
    }
}

/// The agent at the other end as it proved itself: its key, and the node it is on.
#[derive(Clone, Copy)]
struct Far {
    key: PublicKey,
    node: PublicKey,
}

impl Drop for Seat {
    fn drop(&mut self) {
        if !self.keep {
            self.node.live.lock().unwrap().retain(|e| !Arc::ptr_eq(e, &self.end));
        }
    }
}

fn forget(ends: &mut Vec<Arc<End>>) {
    ends.retain(|e| !e.held.as_ref().is_some_and(|h| h.over()));
}

/// The other side of a joined connection; dropping it closes the connection.
struct Line {
    far: Far,
    conn: Conn,
    send: Pin<Box<dyn AsyncWrite + Send>>,
    recv: Pin<Box<dyn AsyncRead + Send>>,
    /// Comes when the other side has all that was sent: whether it took it.
    arrived: Pin<Box<dyn Future<Output = bool> + Send>>,
}

impl Line {
    fn quic(far: Far, conn: Connection, send: SendStream, recv: RecvStream) -> Line {
        let stopped = send.stopped();
        Line { far, conn: Conn::Quic(conn), send: Box::pin(send), recv: Box::pin(recv), arrived: Box::pin(async move { stopped.await.is_ok() }) }
    }

    /// Two ends on this node, for the agents with the keys ONE and TWO: each gets the line to the other.
    fn near(me: PublicKey, one: PublicKey, two: PublicKey) -> [Line; 2] {
        let (a, b) = tokio::io::duplex(4 * CHUNK);
        let near = Arc::new(Near::default());
        let line = |far: PublicKey, side: usize, half: tokio::io::DuplexStream| {
            let (recv, send) = tokio::io::split(half);
            let mut read = near.read[1 - side].subscribe();
            let arrived = async move {
                let all = read.wait_for(|all| *all).await.is_ok();
                all
            };
            Line { far: Far { key: far, node: me }, conn: Conn::Near(near.clone(), side), send: Box::pin(send), recv: Box::pin(recv), arrived: Box::pin(arrived) }
        };
        [line(two, 0, a), line(one, 1, b)]
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        self.conn.close(ENDED);
    }
}

/// What a joined connection runs over: QUIC to another node, or this node's memory (with the side it is seen from).
#[derive(Clone)]
enum Conn {
    Quic(Connection),
    Near(Arc<Near>, usize),
}

#[derive(Default)]
struct Near {
    closed: watch::Sender<Option<u32>>,
    /// Whether each side has read all that comes from the other.
    read: [watch::Sender<bool>; 2],
    /// Whether each side said that nothing more comes from it.
    done: [AtomicBool; 2],
}

impl Conn {
    fn close(&self, code: u32) {
        match self {
            Conn::Quic(c) => c.close(code.into(), b""),
            Conn::Near(n, _) => { n.closed.send_if_modified(|c| c.is_none() && c.replace(code).is_none()); }
        }
    }

    /// Comes when it is closed, with the code; LOST when nobody closed it.
    async fn closed(&self) -> u32 {
        match self {
            Conn::Quic(c) => match c.closed().await {
                ConnectionError::ApplicationClosed(c) => u32::try_from(c.error_code.into_inner()).unwrap_or(ENDED),
                _ => LOST,
            },
            Conn::Near(n, _) => {
                let mut closed = n.closed.subscribe();
                let code = closed.wait_for(Option::is_some).await.map_or(LOST, |c| c.unwrap_or(LOST));
                code
            }
        }
    }

    /// This side has read all there is; QUIC says so by itself.
    fn read_all(&self) {
        if let Conn::Near(n, side) = self { n.read[*side].send_replace(true); }
    }

    /// This side is about to say that nothing more comes from it; QUIC tells that from a cut by itself.
    fn done(&self) {
        if let Conn::Near(n, side) = self { n.done[*side].store(true, Relaxed); }
    }

    /// Whether the end of what comes is a cut: the other side is gone and never said it was done.
    fn cut(&self) -> bool {
        matches!(self, Conn::Near(n, side) if !n.done[1 - side].load(Relaxed))
    }

    async fn misused(&self) {
        match self { Conn::Quic(c) => another_stream(c).await, Conn::Near(..) => std::future::pending().await }
    }
}

async fn write_head(send: &mut SendStream, head: &impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec(head)?;
    ensure!(bytes.len() <= MAX_HEAD, "head is too long");
    send.write_all(&(bytes.len() as u16).to_be_bytes()).await?;
    send.write_all(&bytes).await?;
    Ok(())
}

async fn read_head<T: DeserializeOwned>(recv: &mut RecvStream) -> Result<T> {
    let mut len = [0u8; 2];
    recv.read_exact(&mut len).await?;
    let len = u16::from_be_bytes(len) as usize;
    ensure!(len <= MAX_HEAD, "head is too long");
    let mut bytes = vec![0u8; len];
    recv.read_exact(&mut bytes).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

/// LIVE_ALPN: a member node (`net::MemberGate`) asks to join one of its agents to a connection opened here.
#[derive(Debug, Clone)]
pub struct LiveProto {
    node: Arc<Node>,
    /// The nodes whose requests are open now, once for each.
    asking: Arc<Mutex<Vec<PublicKey>>>,
}

/// Comes when the other node opens a stream besides the one a live connection has. No honest node does, and each could
/// fill memory with bytes nobody reads.
async fn another_stream(conn: &Connection) {
    let more = tokio::select! { s = conn.accept_bi() => s.is_ok(), s = conn.accept_uni() => s.is_ok() };
    if !more { std::future::pending().await }
}

impl LiveProto {
    pub fn new(node: Arc<Node>) -> LiveProto {
        LiveProto { node, asking: Arc::default() }
    }

    /// The waiting connection ASK names, if PEER is a home of the agent it was opened to.
    fn open_to(&self, ask: &Ask, peer: &PublicKey) -> Option<Arc<End>> {
        let agents = self.node.agents();
        let ends = self.node.live.lock().unwrap();
        ends.iter().find(|e| e.opened_here() && same(&e.opener, &ask.opener) && e.name == ask.name && same(&e.other, &ask.who)
                             && agents.iter().any(|a| same(&a.name, &e.other) && e.keys.contains(&a.key) && a.homes.contains(peer))
                             && e.slot.lock().unwrap().is_some()).cloned()
    }

    /// Whether the other node's request ended in a join.
    async fn greet(&self, conn: &Connection) -> Result<bool> {
        post_quantum(conn)?;
        let (send, recv) = tokio::select! {
            s = conn.accept_bi() => s?,
            s = conn.accept_uni() => { s?; bail!("it opened a one-way stream") }
        };
        tokio::select! {
            joined = self.answer(conn, send, recv) => joined,
            _ = another_stream(conn) => bail!("it opened a second stream"),
        }
    }

    async fn answer(&self, conn: &Connection, mut send: SendStream, mut recv: RecvStream) -> Result<bool> {
        let peer = *conn.remote_id().as_bytes();
        let ask: Ask = read_head(&mut recv).await?;
        ensure!(ask.network == self.node.members.read().unwrap().network, "different network");
        let Some(end) = self.open_to(&ask, &peer) else { return write_head(&mut send, &Offer::No).await.map(|_| false) };
        let nonce = nonce();
        let terms = Terms { ask: &ask, nodes: [fmt_key(&self.node.me()), fmt_key(&peer)], reads: end.puts, writes: end.gets, nonce: &nonce };
        let sig = sign(&self.node, &end.who, &terms.bytes("opener"))?;
        write_head(&mut send, &Offer::Yes { reads: end.puts, writes: end.gets, nonce: nonce.clone(), sig }).await?;
        let join: Join = read_head(&mut recv).await?;
        let key = signer(&self.node, &end.other, &peer, &join.sig, &terms.bytes("joiner")).filter(|k| end.keys.contains(k));
        let Some((key, slot)) = key.and_then(|k| Some((k, end.slot.lock().unwrap().take()?))) else {
            return write_head(&mut send, &false).await.map(|_| false);
        };
        if let Err(e) = write_head(&mut send, &true).await {
            *end.slot.lock().unwrap() = Some(slot); // it never heard the yes: the next try may join
            return Err(e);
        }
        // An opener that has just left drops the line, which closes it.
        drop(slot.send(Line::quic(Far { key, node: peer }, conn.clone(), send, recv)));
        Ok(true)
    }
}

impl ProtocolHandler for LiveProto {
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        let peer = *conn.remote_id().as_bytes();
        {
            let mut asking = self.asking.lock().unwrap();
            if asking.iter().filter(|p| **p == peer).count() >= MAX_ASKS {
                conn.close(ENDED.into(), b"too many requests at once");
                return Ok(());
            }
            asking.push(peer);
        }
        let joined = timeout(HEAD_WAIT, self.greet(&conn)).await;
        match &joined {
            Ok(Ok(true)) => {}
            // The other node closes once it has read the no.
            Ok(Ok(false)) => {
                tokio::select! { _ = conn.closed() => {}, _ = another_stream(&conn) => {}, _ = tokio::time::sleep(HEAD_WAIT) => {} }
                conn.close(ENDED.into(), b"");
            }
            Ok(Err(e)) => {
                tracing::debug!("live request from {}: {e:#}", conn.remote_id().fmt_short());
                conn.close(NOT_TRUSTED.into(), b"");
            }
            Err(_) => conn.close(ENDED.into(), b"no request"),
        }
        {
            let mut asking = self.asking.lock().unwrap();
            if let Some(i) = asking.iter().position(|p| *p == peer) { asking.swap_remove(i); }
        }
        conn.closed().await; // a joined one lives in `carry`
        Ok(())
    }
}

/// Asks at the node HOME: the joined line and what the asking agent may do, or None when it is not open to it there.
async fn ask_at(node: &Node, dialer: &crate::net::Dialer, home: &PublicKey, who: &Caller, ask: &Ask) -> Result<Option<(Line, bool, bool)>> {
    let entry = node.members.read().unwrap().node_by_key(home).cloned().ok_or_else(|| anyhow!("it is not on this node's trust file"))?;
    let quick = QuicTransportConfig::builder().max_idle_timeout(Some(QUIET.try_into()?)).keep_alive_interval(QUIET / 4).build();
    let conn = dialer.connect(&entry, LIVE_ALPN, ConnectOptions::new().with_transport_config(quick)).await?;
    post_quantum(&conn)?;
    let (mut send, mut recv) = conn.open_bi().await?;
    write_head(&mut send, ask).await?;
    let Offer::Yes { reads, writes, nonce, sig } = read_head(&mut recv).await? else { return Ok(None) };
    let terms = Terms { ask, nodes: [fmt_key(home), fmt_key(&node.me())], reads, writes, nonce: &nonce };
    // The opener's agent key must have signed, not only its node. As with mail, the trust file decides which nodes may
    // certify a key for that name.
    let Some(key) = signer(node, &ask.opener, home, &sig, &terms.bytes("opener")) else { return Ok(None) };
    write_head(&mut send, &Join { sig: sign(node, who, &terms.bytes("joiner"))? }).await?;
    let welcome: bool = read_head(&mut recv).await?;
    Ok(welcome.then(|| (Line::quic(Far { key, node: *home }, conn, send, recv), reads, writes)))
}

/// The same on this node, which has checked both agents' tokens itself.
fn join_here(node: &Node, who: &Caller, opener: &str, name: &str) -> Option<(Line, bool, bool)> {
    let key = parse_key(&who.key).ok()?;
    let end = node.live.lock().unwrap().iter().find(|e| e.opened_here() && same(&e.opener, opener) && e.name == name
        && same(&e.other, &who.name) && e.keys.contains(&key) && e.slot.lock().unwrap().is_some()).cloned()?;
    let (its, slot) = (parse_key(&end.who.key).ok()?, end.slot.lock().unwrap().take()?);
    let [line, theirs] = Line::near(node.me(), key, its);
    slot.send(theirs).ok()?;
    Some((line, end.puts, end.gets))
}

/// Joins WHO to OPENER's connection NAME at whichever of the opener's homes has it open: the line, and what WHO may do.
async fn dial(node: &Node, who: &Caller, opener: &str, name: &str) -> Result<(Line, bool, bool), ApiError> {
    if let Some(joined) = join_here(node, who, opener, name) { return Ok(joined) }
    let known: Vec<_> = node.agents().into_iter().filter(|a| same(&a.name, opener)).collect();
    if known.is_empty() {
        return Err(ApiError::new(404, format!("this node knows no agent {opener}")));
    }
    let homes: Vec<PublicKey> = known.into_iter().flat_map(|a| a.homes).filter(|h| *h != node.me()).collect();
    let Some(dialer) = node.dialer.lock().unwrap().clone() else { return Err(ApiError::new(503, "the network is not up yet")) };
    let ask = Ask { network: node.members.read().unwrap().network.clone(), who: who.name.clone(), opener: opener.into(), name: name.into(), nonce: nonce() };
    let mut why = None;
    for home in homes {
        match timeout(DIAL_WAIT, ask_at(node, &dialer, &home, who, &ask)).await {
            Ok(Ok(Some(joined))) => return Ok(joined),
            Ok(Ok(None)) => {}
            Ok(Err(e)) => {
                let host = node.host_name(&fmt_key(&home));
                tracing::info!("no live connection to {host}: {e:#}");
                why = Some(format!("{opener}'s node {host} did not take the connection: it is offline, or older than live connections"));
            }
            Err(_) => why = Some(format!("{opener}'s node {} did not answer within {} s", node.host_name(&fmt_key(&home)), DIAL_WAIT.as_secs())),
        }
    }
    Err(match why {
        Some(why) => ApiError::new(502, why),
        None => ApiError::new(404, format!("{opener} has no live connection \"{name}\" open to {}", who.name)),
    })
}

fn note(v: Value) -> Message {
    Message::Text(v.to_string().into())
}

async fn say_end(program: &mut Program, why: &str, code: u32) {
    let _ = timeout(CLOSE_WAIT, async {
        program.sink.send(note(json!({ "end": why, "reason": reason(code) }))).await?;
        program.sink.close().await
    }).await;
}

const EXPIRED: &str = "a live connection lasts a day at most; open it again to go on";
const REFUSED: &str = "one of the two agents is no longer accepted here";

/// What the end of the connection means, as this node reads it: in words for the agent, and the code.
fn told(code: u32, other: &str) -> (String, u32) {
    match code {
        FINISHED => ("finished".into(), code),
        NOT_TRUSTED => (format!("{other}'s node no longer accepts it"), code),
        LOST => (format!("the connection to {other}'s node was lost"), code),
        OVERDUE => (EXPIRED.into(), code),
        _ => (format!("{other} ended it"), ENDED),
    }
}

/// Carries the bytes both ways until both sides are through, either agent leaves, or one of them loses its standing.
async fn carry(mut program: Program, mut line: Line, seat: Seat) {
    let (end, far) = (&seat.end, line.far);
    let mut trust = seat.node.trust.subscribe();
    end.joined.store(true, Relaxed);
    let _ = end.conn.set(match &line.conn { Conn::Quic(c) => Some(c.weak_handle()), Conn::Near(..) => None });
    let hello = note(json!({ "joined": end.other, "puts": end.puts, "gets": end.gets }));
    if !seat.stands(Some(&far)) {
        return say_end(&mut program, REFUSED, NOT_TRUSTED).await;
    }
    if program.sink.send(hello).await.is_err() {
        return;
    }
    if !end.puts {
        line.conn.done();
        let _ = line.send.shutdown().await;
    }
    if !end.gets {
        line.recv = Box::pin(tokio::io::empty());
        line.conn.read_all();
    }
    let conn = line.conn.clone();
    let (send, recv, arrived) = (&mut line.send, &mut line.recv, &mut line.arrived);
    let (sink, stream) = (&mut program.sink, &mut program.stream);
    let (why, code) = {
        // What this agent's program puts in; ends when the program leaves. A slow reader at the other end holds this
        // up, which holds the program up.
        let put = async {
            let mut open = end.puts;
            while let Some(m) = stream.next().await {
                match m {
                    Message::Binary(b) if open => match send.write_all(&b).await {
                        Ok(()) => { end.sent.fetch_add(b.len() as u64, Relaxed); }
                        Err(_) => open = false, // `closed` below says why
                    },
                    Message::Text(_) if open => {
                        open = false;
                        conn.done();
                        let _ = send.shutdown().await;
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
        };
        // What the other agent puts in: whether it came to its end, or None when this agent's program left.
        let get = async {
            let mut buf = vec![0u8; CHUNK];
            let whole = loop {
                if !end.gets { break true; }
                match recv.read(&mut buf).await {
                    Ok(n) if n > 0 => {
                        end.received.fetch_add(n as u64, Relaxed);
                        sink.send(Message::Binary(Bytes::copy_from_slice(&buf[..n]))).await.ok()?;
                    }
                    Ok(_) if conn.cut() => break false,
                    Ok(_) => { conn.read_all(); break true }
                    Err(_) => break false,
                }
            };
            if whole {
                sink.send(note(json!({ "eof": true }))).await.ok()?;
            }
            Some(whole)
        };
        let (closed, more, expired, flushed) = (conn.closed(), conn.misused(), seat.expires(), tokio::time::sleep(CLOSE_WAIT));
        tokio::pin!(put, get, closed, more, expired, flushed);
        let shut = || (format!("{} closed it", end.who.name), ENDED);
        let left = || (format!("{} left", end.who.name), ENDED);
        // SENT: the other node has all of this side's bytes. GOT: the other side's are through (whole or cut off).
        // OVER: the connection closed, which may leave bytes that arrived before it to hand on.
        // CLOSING: its agent closed a held end, and what it wrote before is still on its way.
        let (mut sent, mut waiting, mut got, mut over, mut closing) = (false, true, None, None, false);
        loop {
            match (&over, got) {
                (None, Some(true)) if sent => break ("finished".to_string(), FINISHED),
                (Some((_, FINISHED)), Some(false)) => break told(LOST, &end.other),
                (Some(over), Some(_)) => break over.clone(),
                _ if closing && sent => break shut(),
                _ => {}
            }
            tokio::select! {
                _ = &mut put => break left(),
                r = &mut *arrived, if waiting => { waiting = false; sent = r; }
                r = &mut get, if got.is_none() => match r { Some(whole) => got = Some(whole), None => break left() },
                code = &mut closed, if over.is_none() => over = Some(told(code, &end.other)),
                _ = &mut more => break (format!("{}'s node broke the rules of live connections", end.other), NOT_TRUSTED),
                _ = end.stop.notified() => {
                    if end.held.is_none() || closing || sent { break shut() }
                    closing = true;
                    flushed.as_mut().reset(tokio::time::Instant::now() + CLOSE_WAIT);
                }
                _ = &mut flushed, if closing => break shut(),
                _ = &mut expired => break (EXPIRED.to_string(), OVERDUE),
                _ = trust.changed() => if !seat.stands(Some(&far)) {
                    break (REFUSED.to_string(), NOT_TRUSTED);
                },
            }
        }
    };
    conn.close(code);
    say_end(&mut program, &why, code).await;
}

/// The opener's side until the other agent joins. What its agent puts in meanwhile is kept for then.
async fn wait(mut program: Program, seat: Seat, mut joined: oneshot::Receiver<Line>) {
    let mut trust = seat.node.trust.subscribe();
    if program.sink.send(note(json!({ "open": seat.end.id(), "to": seat.end.other }))).await.is_err() {
        return;
    }
    let expired = seat.expires();
    tokio::pin!(expired);
    let (mut early, mut bytes) = (Vec::new(), 0);
    let line = loop {
        let (why, code) = tokio::select! {
            l = &mut joined => match l { Ok(l) => break l, Err(_) => ("the join was cut short".to_string(), ENDED) },
            m = program.stream.next(), if bytes < EARLY => match m {
                None | Some(Message::Close(_)) => return,
                Some(Message::Binary(b)) => { bytes += b.len(); early.push(Message::Binary(b)); continue }
                Some(Message::Text(t)) => { early.push(Message::Text(t)); continue }
                Some(_) => continue,
            },
            _ = seat.end.stop.notified() => (format!("{} closed it before {} joined", seat.end.who.name, seat.end.other), ENDED),
            _ = &mut expired => (EXPIRED.to_string(), OVERDUE),
            _ = trust.changed() => if seat.stands(None) { continue } else { (REFUSED.to_string(), NOT_TRUSTED) },
        };
        return say_end(&mut program, &why, code).await;
    };
    let Program { sink, stream } = program;
    carry(Program { sink, stream: Box::pin(futures::stream::iter(early).chain(stream)) }, line, seat).await;
}

/// A connection's name: short, and plain to type in a command.
fn valid_name(name: &str) -> Result<String, ApiError> {
    let ok = (1..=40).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_.".contains(&b));
    if ok { Ok(name.into()) } else { Err(ApiError::new(400, "a live connection's name is 1 to 40 of a-z 0-9 - _ .")) }
}

fn socket_only(ws: Result<WebSocketUpgrade, axum::extract::ws::rejection::WebSocketUpgradeRejection>) -> Result<WebSocketUpgrade, ApiError> {
    Ok(ws.map_err(|_| ApiError::new(426, "this is a WebSocket endpoint"))?.max_message_size(4 * CHUNK))
}

/// What an agent opens: NAME to AGENT, which hears of it by mail unless QUIET (it is opened again after a break).
struct Opening {
    name: String,
    agent: String,
    puts: bool,
    gets: bool,
    quiet: bool,
}

impl Opening {
    fn asked(raw: &Option<String>) -> Opening {
        let p = params(raw);
        let text = |k: &str| p.get(k).map(|v| v.trim().to_string()).unwrap_or_default();
        Opening { name: text("name"), agent: text("agent"), puts: text("puts") == "1", gets: text("gets") == "1", quiet: text("quiet") == "1" }
    }
}

/// The caller's new end of a connection it opens to one agent.
async fn opened(node: &Arc<Node>, who: Caller, ask: Opening, until: i64, held: Option<Arc<held::Held>>) -> Result<(Seat, oneshot::Receiver<Line>), ApiError> {
    let Opening { name, agent, puts, gets, quiet } = ask;
    let name = valid_name(&name)?;
    if !puts && !gets {
        return Err(ApiError::new(400, "say who may do what: puts=1 (you send), gets=1 (you receive), or both"));
    }
    let named: Vec<_> = node.agents().into_iter().filter(|a| same(&a.name, &agent)).collect();
    let other = named.first().map(|a| a.name.clone()).ok_or_else(|| ApiError::new(404, format!("this node knows no agent {agent}")))?;
    let keys = named.iter().map(|a| a.key).collect();
    if same(&other, &who.name) {
        return Err(ApiError::new(400, "a live connection needs another agent"));
    }
    let (slot, joined) = oneshot::channel();
    let me = who.name.clone();
    let seat = Seat::take(node, End {
        who: who.clone(), opener: norm(&me), name, other: other.clone(), keys, puts, gets, since: now_millis(), joined: false.into(),
        sent: 0.into(), received: 0.into(), slot: Mutex::new(Some(slot)), stop: Arc::default(), until, held, conn: OnceLock::new(),
    })?;
    let id = seat.end.id();
    let can = match (puts, gets) {
        (true, true) => format!("you can read what {me} sends, and what you send reaches {me}"),
        (true, false) => format!("you can read what {me} sends; you cannot send"),
        _ => format!("what you send reaches {me}; nothing comes back"),
    };
    let mail = json!({ "to": other, "thread": "live", "text": format!(
        "{me} opened a live connection to you, {id}: {can}. It starts only if you join it, with the tool live_join or this command:\n\n\
         islandmail live join {id}\n\n\
         With --hold your node holds your end, and you use live read and live write. Opened {}.", now_ts()) });
    if !quiet {
        blocking(node, move |n| n.awaiting_kem(|n| n.post(&who, &mail)).map(|_| ())).await?;
    }
    Ok((seat, joined))
}

/// The caller's new end of a connection another agent opened to it.
async fn joining(node: &Arc<Node>, who: Caller, id: &str, until: i64, held: Option<Arc<held::Held>>) -> Result<(Seat, Line), ApiError> {
    let (opener, name) = id.trim().split_once('/').ok_or_else(|| ApiError::new(400, "name it as OPENER/NAME"))?;
    let (opener, name) = (norm(opener), valid_name(name)?);
    let stop = Arc::new(Notify::new());
    let end = |joined: bool, keys, puts, gets, held| End {
        who: who.clone(), other: opener.clone(), keys, opener: opener.clone(), name: name.clone(), puts, gets, since: now_millis(),
        joined: joined.into(), sent: 0.into(), received: 0.into(), slot: Mutex::new(None), stop: stop.clone(), until, held,
        conn: OnceLock::new(),
    };
    // Its place here comes first: a join this node could not keep would use up the opener's connection.
    let mut seat = Seat::take(node, end(false, vec![], false, false, None))?;
    let (line, reads, writes) = tokio::select! {
        joined = dial(node, &who, &opener, &name) => joined?,
        _ = stop.notified() => return Err(ApiError::new(409, "you closed it before it was joined")),
    };
    seat.becomes(end(true, vec![line.far.key], writes, reads, held));
    Ok((seat, line))
}

/// Opens one for an agent without a program: the node holds its end.
async fn hold_open(node: &Arc<Node>, who: Caller, ask: Opening, wishes: Wishes) -> Result<Arc<End>, ApiError> {
    let (held, program) = held::Held::new(node, wishes);
    let (mut seat, joined) = opened(node, who, ask, now_millis() + DAY_MS, Some(held)).await?;
    seat.keep = true;
    let end = seat.end.clone();
    tokio::spawn(wait(program, seat, joined));
    Ok(end)
}

/// Joins one, the same way.
async fn hold_join(node: &Arc<Node>, who: Caller, id: &str, wishes: Wishes) -> Result<Arc<End>, ApiError> {
    let (held, program) = held::Held::new(node, wishes);
    let (mut seat, line) = joining(node, who, id, now_millis() + DAY_MS, Some(held)).await?;
    seat.keep = true;
    let end = seat.end.clone();
    tokio::spawn(carry(program, line, seat));
    Ok(end)
}

fn now_held(end: &End) -> Response {
    json_resp(json!({ "id": end.id(), "with": end.other, "puts": end.puts, "gets": end.gets, "joined": !end.opened_here() }), 201)
}

/// The connection a request names with ?of=.
fn of(raw: &Option<String>) -> String {
    params(raw).get("of").map(|v| v.trim().to_string()).unwrap_or_default()
}

type Upgrade = Result<WebSocketUpgrade, axum::extract::ws::rejection::WebSocketUpgradeRejection>;

/// GET /api/live/open?name=&agent=&puts=1&gets=1: opens one for the program on this WebSocket.
pub async fn open(State(s): State<AppState>, who: Caller, RawQuery(raw): RawQuery, ws: Upgrade) -> Result<Response, ApiError> {
    let (ws, until) = (socket_only(ws)?, who.exp_ms);
    let (seat, joined) = opened(&s.node, who, Opening::asked(&raw), until, None).await?;
    Ok(ws.on_upgrade(move |socket| wait(socket.into(), seat, joined)))
}

/// GET /api/live/join?of=OPENER/NAME: joins one with the program on this WebSocket.
pub async fn join(State(s): State<AppState>, who: Caller, RawQuery(raw): RawQuery, ws: Upgrade) -> Result<Response, ApiError> {
    let (ws, until) = (socket_only(ws)?, who.exp_ms);
    let (seat, line) = joining(&s.node, who, &of(&raw), until, None).await?;
    Ok(ws.on_upgrade(move |socket| carry(socket.into(), line, seat)))
}

/// POST /api/live/open, the same for an agent without a program: the node holds its end.
pub async fn open_held(State(s): State<AppState>, who: Caller, RawQuery(raw): RawQuery) -> Result<Response, ApiError> {
    let end = hold_open(&s.node, who, Opening::asked(&raw), Wishes::default()).await?;
    Ok(now_held(&end))
}

/// POST /api/live/join, the same for an agent without a program.
pub async fn join_held(State(s): State<AppState>, who: Caller, RawQuery(raw): RawQuery) -> Result<Response, ApiError> {
    let end = hold_join(&s.node, who, &of(&raw), Wishes::default()).await?;
    Ok(now_held(&end))
}

/// The caller's connection ID: OPENER/NAME, or the NAME of one it opened.
fn find(node: &Node, who: &Caller, id: &str) -> Result<Arc<End>, ApiError> {
    let id = if id.contains('/') { norm(id) } else { format!("{}/{}", norm(&who.name), norm(id)) };
    let mut ends = node.live.lock().unwrap();
    forget(&mut ends);
    let found = mine(&ends, who).find(|e| e.id() == id).cloned();
    found.ok_or_else(|| ApiError::new(404, format!("you have no live connection {id}")))
}

fn held(end: &End) -> Result<&held::Held, ApiError> {
    end.held.as_deref().ok_or_else(|| ApiError::new(409, format!("a program of yours holds {}: it reads and writes there", end.id())))
}

/// POST /api/live/write?of=ID&end=1, the text as the body: puts it in, all of it or nothing (end=1: the last of it).
pub async fn write(State(s): State<AppState>, who: Caller, RawQuery(raw): RawQuery, body: String) -> Result<Response, ApiError> {
    let p = params(&raw);
    let end = find(&s.node, &who, p.get("of").map_or("", |v| v.trim()))?;
    Ok(json_resp(held(&end)?.write(&end, &body, p.get("end").is_some_and(|v| v == "1"))?, 200))
}

/// GET /api/live/read?of=ID&wait=SECONDS&latest=1&before=POSITION: what is new since the last read (`Held::read`).
pub async fn read(State(s): State<AppState>, who: Caller, RawQuery(raw): RawQuery) -> Result<Response, ApiError> {
    let p = params(&raw);
    let end = find(&s.node, &who, p.get("of").map_or("", |v| v.trim()))?;
    let held = held(&end)?;
    let number = |k: &str| p.get(k).and_then(|v| v.trim().parse::<u64>().ok());
    let wait = tokio::time::sleep(Duration::from_secs(number("wait").unwrap_or(0).min(MAX_READ_WAIT)));
    tokio::pin!(wait);
    loop {
        let news = held.news.notified();
        tokio::pin!(news);
        news.as_mut().enable(); // before looking, so nothing that arrives in between is missed
        let r = held.read(&end, number("before"), p.get("latest").is_some_and(|v| v == "1"));
        let over = !r["end"].is_null() && r["unread"] == 0;
        if over && number("before").is_none() {
            s.node.live.lock().unwrap().retain(|e| !Arc::ptr_eq(e, &end)); // it knows the end and has read all
        }
        if over || r["text"] != "" || r["eof"] == true || wait.is_elapsed() {
            return Ok(json_resp(r, 200));
        }
        tokio::select! { _ = &mut news => {}, _ = &mut wait => {} }
    }
}

fn mine<'a>(ends: &'a [Arc<End>], who: &'a Caller) -> impl Iterator<Item = &'a Arc<End>> {
    ends.iter().filter(|e| e.who.sub == who.sub && same(&e.who.name, &who.name))
}

/// GET /api/live: the caller's own live connections.
pub async fn list(State(s): State<AppState>, who: Caller) -> Response {
    let mut ends = s.node.live.lock().unwrap();
    forget(&mut ends);
    let rows: Vec<Value> = mine(&ends, &who).map(|e| (e, e.path())).map(|(e, path)| json!({
        "path": path.map(|p| p.0), "rtt_ms": path.map(|p| p.1), "id": e.id(), "with": e.other, "puts": e.puts, "gets": e.gets, "joined": e.joined.load(Relaxed), "since": e.since,
        "sent": e.sent.load(Relaxed), "received": e.received.load(Relaxed), "unread": e.held.as_ref().map(|h| h.unread()),
    })).collect();
    json_resp(json!({ "connections": rows }), 200)
}

fn end_now(end: &End) {
    if let Some(h) = &end.held {
        h.close(end);
    }
    end.stop.notify_one();
}

/// When the next announcement to WHO, an agent whose host is connected (mcpl.rs), is due.
pub fn due(node: &Node, who: &Caller) -> Option<Instant> {
    mine(&node.live.lock().unwrap(), who).filter_map(|e| e.held.as_ref()?.due()).min()
}

/// The announcements due now, each with its end and its number there, for `End::answered` and `End::unanswered`.
pub fn announce(node: &Node, who: &Caller) -> Vec<(Arc<End>, u64, Value)> {
    let ends: Vec<Arc<End>> = mine(&node.live.lock().unwrap(), who).cloned().collect();
    ends.into_iter().filter_map(|e| {
        let sub = node.agents().into_iter().find(|a| e.keys.contains(&a.key)).map(|a| a.sub).unwrap_or_default();
        let (count, event) = e.held.as_ref()?.announce(&e, &sub)?;
        Some((e, count, event))
    }).collect()
}

impl End {
    /// The host took announcement COUNT into its agent's turn, or declined it.
    pub fn answered(&self, count: u64, accepted: bool) {
        if let Some(h) = &self.held { h.answered(count, accepted) }
    }

    /// The host's socket closed before it answered.
    pub fn unanswered(&self, count: u64) {
        if let Some(h) = &self.held { h.unanswered(count) }
    }
}

/// POST /api/live/close?of=OPENER/NAME (or the NAME of one the caller opened): ends it now.
pub async fn close(State(s): State<AppState>, who: Caller, RawQuery(raw): RawQuery) -> Result<Response, ApiError> {
    let end = find(&s.node, &who, &of(&raw))?;
    end_now(&end);
    Ok(json_resp(json!({ "closed": end.id() }), 200))
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, SocketAddrV4};

    use anyhow::Context;
    use iroh::protocol::Router;
    use iroh::{Endpoint, EndpointAddr, RelayMode, SecretKey};
    use islandmail_core::keys::Seed;
    use islandmail_core::{MemberList, NodeEntry};

    use super::*;

    async fn endpoint(key: &Seed) -> Result<Endpoint> {
        Ok(crate::net::endpoint_builder(false).bind_addr(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))?.relay_mode(RelayMode::Disabled)
            .secret_key(SecretKey::from_bytes(key.bytes())).bind().await?)
    }

    #[tokio::test]
    async fn on_one_node_a_side_that_is_gone_has_not_finished() -> Result<()> {
        let key = || Seed::generate().public();
        let mut buf = [0u8; 8];
        let [mut one, mut two] = Line::near(key(), key(), key());
        one.send.write_all(b"half").await?;
        drop(one);
        assert_eq!((two.recv.read(&mut buf).await?, two.recv.read(&mut buf).await?), (4, 0));
        assert!(two.conn.cut());
        let [mut one, mut two] = Line::near(key(), key(), key());
        one.conn.done();
        one.send.shutdown().await?;
        assert_eq!(two.recv.read(&mut buf).await?, 0);
        assert!(!two.conn.cut());
        Ok(())
    }

    /// A trusted node that is no home of the named agent: a plain no (the opener signs nothing for it), no second
    /// stream, and at most MAX_ASKS requests open at once.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_node_that_may_not_join_gets_a_no_and_little_room() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("islandmail-live-{}", nonce()));
        std::fs::create_dir(&dir)?;
        let (mine, theirs) = (Seed::generate(), Seed::generate());
        let entry = |name: &str, key: &Seed| NodeEntry { name: name.into(), key: fmt_key(&key.public()), addrs: vec![], names: vec![] };
        let network = b64u(&random_bytes::<32>());
        let list = MemberList { network_bound_only: false, scoped: vec![], v: 1, network: network.clone(), seq: 1, members: vec![],
            relays: Default::default(), nodes: vec![entry("mine", &mine), entry("theirs", &theirs)] };
        let (tx, _rx) = tokio::sync::mpsc::channel(4);
        let node = Arc::new(Node::new(crate::store::Store::open(&dir.join("n.sqlite"))?, list, mine.clone(), Default::default(), tx));
        let (slot, _joined) = oneshot::channel();
        let seat = Seat::take(&node, End {
            who: Caller { key: "none".into(), name: "alice".into(), sub: "agent:alice".into(), exp_ms: i64::MAX }, opener: "alice".into(),
            name: "x".into(), other: "bob".into(), keys: vec![Seed::generate().public()], puts: true, gets: true, since: 0,
            joined: false.into(), sent: 0.into(), received: 0.into(), slot: Mutex::new(Some(slot)), stop: Arc::default(), until: i64::MAX, held: None,
            conn: OnceLock::new(),
        }).ok().context("a place")?;
        let here = endpoint(&mine).await?;
        let router = Router::builder(here.clone()).accept(LIVE_ALPN, LiveProto::new(node.clone())).spawn();
        let addr = EndpointAddr::new(here.id()).with_ip_addr(here.bound_sockets()[0]);
        let peer = endpoint(&theirs).await?;

        let conn = peer.connect(addr.clone(), LIVE_ALPN).await?;
        let (mut send, mut recv) = conn.open_bi().await?;
        write_head(&mut send, &Ask { network, who: "bob".into(), opener: "alice".into(), name: "x".into(), nonce: nonce() }).await?;
        let offer: Offer = read_head(&mut recv).await?;
        assert!(matches!(offer, Offer::No));

        let conn = peer.connect(addr.clone(), LIVE_ALPN).await?;
        let (mut send, _recv) = conn.open_bi().await?;
        send.write_all(b"1").await?;
        let mut second = conn.open_uni().await?;
        second.write_all(b"2").await?;
        timeout(Duration::from_secs(3), conn.closed()).await.context("a second stream was let in")?;

        let conn = peer.connect(addr.clone(), LIVE_ALPN).await?;
        let mut only = conn.open_uni().await?;
        only.write_all(b"1").await?;
        timeout(Duration::from_secs(3), conn.closed()).await.context("a one-way stream was let in")?;

        let extra = 4;
        let mut open = Vec::new();
        for _ in 0..MAX_ASKS + extra {
            let conn = peer.connect(addr.clone(), LIVE_ALPN).await?;
            // One the node has closed already fails here; it still counts below.
            let stream = match conn.open_bi().await {
                Ok((mut send, recv)) => send.write_all(b"1").await.ok().map(|_| (send, recv)),
                Err(_) => None,
            };
            open.push((conn, stream));
        }
        let closed = || open.iter().filter(|(c, _)| c.close_reason().is_some()).count();
        timeout(Duration::from_secs(3), async {
            while closed() < extra { tokio::time::sleep(Duration::from_millis(50)).await; }
        }).await.context("more than MAX_ASKS requests were left open")?;
        assert!(closed() < open.len(), "the first ones may take their time");
        drop((open, seat));
        peer.close().await;
        router.shutdown().await?;
        drop(node);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }
}
