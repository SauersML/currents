//! Live connections: what one agent puts in at one end comes out at the other, both ways if they want.
//!
//! The opener names the other agent and the directions (its yes); that agent joins (its yes). Each agent's program
//! holds a WebSocket to its own node: binary frames are the bytes, text frames are notices (`note`); or the node holds
//! the end for an agent without a program (`held`). Two agents on one node are joined in its memory; otherwise the two
//! nodes speak LIVE_ALPN, one QUIC connection for each live connection, so a stream shares no flow control, no lock and
//! no store write with mail: a short handshake (`Ask`, `Offer`, `Join`, welcome), then the bytes. Both agents' own keys
//! sign the handshake (`Terms`): being a node that certifies an agent is not enough to speak as it here. Both agents'
//! standing is checked again whenever trust changes, and a block ends the connections with whom it is for. Nothing that passes is stored, and a node that restarts ends its
//! connections; of one that is to last over breaks it keeps whom it is with (`Times`).

pub mod friend;
mod held;
mod tell;
pub mod tools;

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering::Relaxed};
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
use currents_core::addr::{norm, same};
use currents_core::keys::{fmt_key, parse_key, PublicKey};
use currents_core::sigs::agent_sign;
#[cfg(not(test))]
use currents_core::now_millis as clock;
use currents_core::{b64u, b64u_decode, now_ts, random_bytes, ts_from_millis, Agent};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{oneshot, watch, Notify};
use tokio::time::timeout;

use crate::api::{blocking, json_resp, params, AppState};
use crate::node::{ApiError, Caller, Node};
use tell::Wishes;
#[cfg(test)]
use tests::clock;

pub const LIVE_ALPN: &[u8] = currents_core::wire::LIVE_ALPN;
const MAX_HEAD: usize = 4096;
/// Bytes read from a stream at once, and the most one WebSocket frame from a program may carry is four of these.
const CHUNK: usize = 64 * 1024;
/// Ends a node has at once with programs at them. Each takes one of the API's connections (`api::max_connections`: 128
/// under macOS' default limits), so live connections leave most of them to mail.
const MAX_ENDS: usize = 32;
/// Ends a node holds itself, each with up to 1 MB unread. None is ever cut to make room.
const MAX_HELD: usize = 128;
const MAX_ENDS_PER_AGENT: usize = 8;
const HEAD_WAIT: Duration = Duration::from_secs(10);
/// A node silent for this long has vanished; one that is there says so every BEAT. What this side sends into the
/// silence starts the time once more, so it is noticed after twice this at most. The shorter time of the two nodes
/// counts for both, so the joining one sets it. Long enough that a network away for ten seconds only makes things late:
/// a relay's TCP needs a few more to notice that it is back.
const QUIET: Duration = Duration::from_secs(25);
const BEAT: Duration = Duration::from_secs(1);
/// Requests to join one node may have open here at once.
const MAX_ASKS: usize = 8;
/// How often a program that hears nothing is sent an empty sign, which shows whether it is still there.
const STILL_THERE: Duration = Duration::from_secs(5);
const DIAL_WAIT: Duration = Duration::from_secs(20);
/// How long a close waits for what a held end's agent wrote before it.
const CLOSE_WAIT: Duration = Duration::from_secs(10);
/// How long a node that stops waits for the hosts of its agents to take the news.
const STOP_WAIT: Duration = Duration::from_secs(2);
/// Bytes a program may send before the other agent has joined.
const EARLY: usize = 1 << 20;
/// What a message counts besides its bytes: an empty one takes room too.
const MESSAGE: usize = 64;
/// The longest `read` waits for something new, under clients' usual 30 s HTTP timeouts.
const MAX_READ_WAIT: u64 = 25;
/// An open connection that nobody has joined is over after this. A joined one has no end of its own.
const UNJOINED_MS: i64 = 24 * 3600 * 1000;
/// The time over which the pace of a stream is taken.
const PACE_MS: f64 = 3000.0;
/// How often the clock is looked at while waiting for a time of day: a machine that slept has missed it by no more.
const LOOK: Duration = if cfg!(test) { Duration::from_millis(10) } else { Duration::from_secs(60) };

/// Close codes. The other node's words are never shown to an agent, only what this node makes of its code (`told`).
const FINISHED: u32 = 200;
const ENDED: u32 = 1;
const NOT_TRUSTED: u32 = 403;
/// Nobody ended it: the network or a node is gone. A node that stops closes all its connections with this code.
const LOST: u32 = 0;
/// The time that one of the two set for it is over.
const OVERDUE: u32 = 408;
/// Nobody joined it, so no other node hears this one.
const UNJOINED: u32 = 404;

/// The code in one word, for hosts and programs.
fn reason(code: u32) -> &'static str {
    match code { FINISHED => "finished", NOT_TRUSTED => "not_accepted", LOST => "lost", OVERDUE => "expired", UNJOINED => "not_joined", _ => "ended" }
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
    Yes { reads: bool, writes: bool, until: Option<i64>, nonce: String, sig: String },
    No,
}

/// The joining agent's signature; the opener's node then answers `true` and the bytes begin.
#[derive(Serialize, Deserialize)]
struct Join {
    sig: String,
    /// When it ends at the latest: the opener's time, or an earlier one.
    until: Option<i64>,
}

/// What both agents sign, each in its role: who joins what of whom, between which two nodes, what the joining one may
/// do, when it ends if one of them set a time, and a random value from each side, so a signature is good for this one
/// connection and needs no clock.
struct Terms<'a> {
    ask: &'a Ask,
    nodes: [String; 2],
    reads: bool,
    writes: bool,
    until: Option<i64>,
    nonce: &'a str,
}

impl Terms<'_> {
    fn bytes(&self, role: &str) -> Vec<u8> {
        let a = self.ask;
        serde_json::to_vec(&(currents_core::wire::LIVE_TERMS, role, &a.network, &a.opener, &a.name, &a.who, &self.nodes, self.reads, self.writes, self.until, &a.nonce, self.nonce))
            .expect("strings and booleans")
    }
}

/// A time to end at, as others see it: None when there is none (i64::MAX in here).
fn limited(until: i64) -> Option<i64> {
    Some(until).filter(|t| *t < i64::MAX)
}

/// Comes at TIME.
async fn at(time: i64) {
    loop {
        let left = time.saturating_sub(clock()); // the other side may name any time
        if left <= 0 { return }
        tokio::time::sleep(LOOK.min(Duration::from_millis(left as u64))).await;
    }
}

/// A moment, for an agent to read.
fn moment(ms: i64) -> String {
    let t = ts_from_millis(ms);
    format!("{} {}Z", &t[..10], &t[11..16])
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
    /// The keys that count for the other agent: those it had when this end was made or, over breaks, the first time
    /// (`counting`). A key certified for its name later does not.
    keys: Vec<PublicKey>,
    /// Whether it goes on after a break (`Times`).
    lasts: bool,
    puts: bool,
    gets: bool,
    since: i64,
    joined: AtomicBool,
    /// The connection has closed. What came before that may still be on its way to the program at this end.
    over: AtomicBool,
    sent: Flow,
    received: Flow,
    /// When something last came through, either way; 0: nothing yet.
    last: AtomicI64,
    /// Where the opener waits for the one join it allows.
    slot: Mutex<Option<oneshot::Sender<Line>>>,
    stop: Arc<Notify>,
    /// When it ends at the latest, if one of the two set a time (`limited`).
    until: AtomicI64,
    held: Option<Arc<held::Held>>,
    /// Once joined: None when the other agent is on this node.
    conn: OnceLock<Option<WeakConnectionHandle>>,
}

/// What passed an end one way: how much, how fast, and the last of it, for a look that takes nothing from the program
/// at that end.
#[derive(Default)]
struct Flow {
    bytes: AtomicU64,
    now: Mutex<Now>,
}

#[derive(Default)]
struct Now {
    last: VecDeque<u8>,
    /// Bytes a second, over the last few seconds, as it was at this time.
    pace: f64,
    at: i64,
}

impl Now {
    fn slowed(&self) -> f64 {
        self.pace * (-((clock() - self.at).max(0) as f64) / PACE_MS).exp()
    }
}

impl Flow {
    fn pass(&self, data: &[u8]) {
        self.bytes.fetch_add(data.len() as u64, Relaxed);
        let mut now = self.now.lock().unwrap();
        now.pace = now.slowed() + data.len() as f64 * 1000.0 / PACE_MS;
        now.at = clock();
        now.last.extend(&data[data.len().saturating_sub(held::READ)..]);
        let over = now.last.len().saturating_sub(held::READ);
        now.last.drain(..over);
    }

    fn bytes(&self) -> u64 {
        self.bytes.load(Relaxed)
    }

    fn per_second(&self) -> u64 {
        self.now.lock().unwrap().slowed().round() as u64
    }

    /// The last of it, from the start of a line if one starts there, and the position of its first byte.
    fn latest(&self) -> (u64, String) {
        let last: Vec<u8> = self.now.lock().unwrap().last.iter().copied().collect();
        let start = self.bytes().saturating_sub(last.len() as u64);
        let skip = if start == 0 { 0 } else {
            let line = last.iter().position(|b| *b == b'\n').map(|n| n + 1).filter(|n| *n < last.len());
            line.unwrap_or_else(|| last.iter().take_while(|b| **b & 0xC0 == 0x80).count()) // no half character
        };
        (start + skip as u64, String::from_utf8_lossy(&last[skip..]).into_owned())
    }
}

/// The near side of an end: what its agent puts in, and where what arrives goes.
struct Program {
    sink: Pin<Box<dyn Sink<Message, Error = ()> + Send>>,
    stream: Pin<Box<dyn Stream<Item = Message> + Send>>,
    /// A program of the agent's own puts in what it likes: no guard of the agent looks at it.
    raw: bool,
}

impl From<WebSocket> for Program {
    fn from(socket: WebSocket) -> Program {
        let (sink, stream) = socket.split();
        Program {
            sink: Box::pin(sink.sink_map_err(|_| ())),
            stream: Box::pin(stream.take_while(|m| ready(m.is_ok())).filter_map(|m| ready(m.ok()))),
            raw: true,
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

    fn moved(&self, flow: &Flow, data: &[u8]) {
        flow.pass(data);
        self.last.store(clock(), Relaxed);
    }

    /// The last of what passes here, for the agent whose program holds this end: what arrives, or (SENT, and where
    /// nothing arrives) what the program sends.
    fn look(&self, sent: bool) -> Value {
        let (flow, from) = if sent || !self.gets { (&self.sent, &self.who.name) } else { (&self.received, &self.other) };
        let (position, text) = flow.latest();
        json!({
            "id": self.id(), "from": from, "text": text, "position": position, "lost": 0, "unread": 0,
            "joined": self.joined.load(Relaxed), "eof": false, "end": null, "bytes": flow.bytes(), "per_second": flow.per_second(),
        })
    }

    fn until(&self) -> Option<i64> {
        limited(self.until.load(Relaxed))
    }

    /// The time it ends at, as a sentence, if it has one.
    fn ends_at(&self) -> String {
        self.until().map_or(String::new(), |t| format!(" It ends at {} at the latest.", moment(t)))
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
    /// HELD: the node will hold this end itself.
    fn take(node: &Arc<Node>, end: End, held: bool) -> Result<Seat, ApiError> {
        let end = Arc::new(end);
        let mut ends = node.live.lock().unwrap();
        forget(&mut ends);
        // Programs may serve several agents under one name (`live offer`); what the node holds is read by its name
        // alone.
        if let Some(e) = ends.iter().find(|e| e.who.sub == end.who.sub && same(&e.who.name, &end.who.name) && e.id() == end.id()
                                              && (same(&e.other, &end.other) || held || e.held.is_some())) {
            let why = match &e.held {
                Some(h) if h.ended().is_some() => format!("it has ended with {} bytes unread; read or close it first", h.unread()),
                Some(h) => format!("your node holds it for you ({} bytes unread); close it first", h.unread()),
                None => "a program or another session of yours uses it, and it takes one at a time".into(),
            };
            let other_name = if end.opened_here() { ", or take another name" } else { "" };
            return Err(ApiError::new(409, format!("you already have {}: {why}{other_name}", end.id())));
        }
        let yours: Vec<_> = ends.iter().filter(|e| e.who.sub == end.who.sub).collect();
        if yours.len() >= MAX_ENDS_PER_AGENT {
            let over: Vec<String> = yours.iter().filter(|e| e.held.as_ref().is_some_and(|h| h.ended().is_some())).map(|e| e.id()).collect();
            let room = if over.is_empty() { String::new() } else { format!("; read or close those that have ended, which count until then: {}", over.join(", ")) };
            return Err(ApiError::new(429, format!("at most {MAX_ENDS_PER_AGENT} live connections per agent{room}")));
        }
        if ends.iter().filter(|e| e.held.is_some() == held).count() >= if held { MAX_HELD } else { MAX_ENDS } {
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

    fn doubt(&self) -> Result<Option<String>, String> {
        let e = &self.end;
        doubt(&self.node, &e.who, &e.id(), &e.other, &e.keys, e.lasts)
    }

    /// Why it ends when the two no longer stand.
    fn refused(&self) -> String {
        self.doubt().err().unwrap_or_else(|| REFUSED.to_string())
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
    /// When it ends at the latest, by what both signed.
    until: i64,
    conn: Conn,
    send: Pin<Box<dyn AsyncWrite + Send>>,
    recv: Pin<Box<dyn AsyncRead + Send>>,
    /// Comes when the other side has all that was sent: whether it took it.
    arrived: Pin<Box<dyn Future<Output = bool> + Send>>,
}

impl Line {
    fn quic(far: Far, until: i64, conn: Connection, send: SendStream, recv: RecvStream) -> Line {
        let stopped = send.stopped();
        Line { far, until, conn: Conn::Quic(conn), send: Box::pin(send), recv: Box::pin(recv), arrived: Box::pin(async move { stopped.await.is_ok() }) }
    }

    /// Two ends on this node, for the agents with the keys ONE and TWO: each gets the line to the other.
    fn near(me: PublicKey, one: PublicKey, two: PublicKey, until: i64) -> [Line; 2] {
        let (a, b) = tokio::io::duplex(4 * CHUNK);
        let near = Arc::new(Near::default());
        let line = |far: PublicKey, side: usize, half: tokio::io::DuplexStream| {
            let (recv, send) = tokio::io::split(half);
            let mut read = near.read[1 - side].subscribe();
            let arrived = async move {
                let all = read.wait_for(|all| *all).await.is_ok();
                all
            };
            Line { far: Far { key: far, node: me }, until, conn: Conn::Near(near.clone(), side), send: Box::pin(send), recv: Box::pin(recv), arrived: Box::pin(arrived) }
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
        if blocks(&self.node, &end.who.name, &end.other, Some(peer)).await { return write_head(&mut send, &Offer::No).await.map(|_| false) }
        let nonce = nonce();
        let mut terms = Terms { ask: &ask, nodes: [fmt_key(&self.node.me()), fmt_key(&peer)], reads: end.puts, writes: end.gets, until: end.until(), nonce: &nonce };
        let sig = sign(&self.node, &end.who, &terms.bytes("opener"))?;
        write_head(&mut send, &Offer::Yes { reads: end.puts, writes: end.gets, until: terms.until, nonce: nonce.clone(), sig }).await?;
        let join: Join = read_head(&mut recv).await?;
        if join.until.unwrap_or(i64::MAX) > end.until.load(Relaxed) {
            return write_head(&mut send, &false).await.map(|_| false); // it may only end it earlier
        }
        terms.until = join.until;
        let key = signer(&self.node, &end.other, &peer, &join.sig, &terms.bytes("joiner")).filter(|k| end.keys.contains(k));
        let Some((key, slot)) = key.and_then(|k| Some((k, end.slot.lock().unwrap().take()?))) else {
            return write_head(&mut send, &false).await.map(|_| false);
        };
        if let Err(e) = write_head(&mut send, &true).await {
            *end.slot.lock().unwrap() = Some(slot); // it never heard the yes: the next try may join
            return Err(e);
        }
        // An opener that has just left drops the line, which closes it.
        drop(slot.send(Line::quic(Far { key, node: peer }, join.until.unwrap_or(i64::MAX), conn.clone(), send, recv)));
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

/// Asks at the node HOME: the joined line, until UNTIL at the latest, and what the asking agent may do, or None when it
/// is not open to it there.
async fn ask_at(node: &Node, dialer: &crate::net::Dialer, home: &PublicKey, who: &Caller, ask: &Ask, keys: &[PublicKey], until: i64) -> Result<Option<(Line, bool, bool)>> {
    let entry = node.members.read().unwrap().node_by_key(home).cloned().ok_or_else(|| anyhow!("it is not on this node's trust file"))?;
    let quick = QuicTransportConfig::builder().max_idle_timeout(Some(QUIET.try_into()?)).keep_alive_interval(BEAT).build();
    let conn = dialer.connect(&entry, LIVE_ALPN, ConnectOptions::new().with_transport_config(quick)).await?;
    post_quantum(&conn)?;
    let (mut send, mut recv) = conn.open_bi().await?;
    write_head(&mut send, ask).await?;
    let Offer::Yes { reads, writes, until: theirs, nonce, sig } = read_head(&mut recv).await? else { return Ok(None) };
    let mut terms = Terms { ask, nodes: [fmt_key(home), fmt_key(&node.me())], reads, writes, until: theirs, nonce: &nonce };
    // The opener's agent key must have signed, not only its node. As with mail, the trust file decides which nodes may
    // certify a key for that name.
    let Some(key) = signer(node, &ask.opener, home, &sig, &terms.bytes("opener")).filter(|k| keys.contains(k)) else { return Ok(None) };
    let until = until.min(theirs.unwrap_or(i64::MAX));
    terms.until = limited(until);
    write_head(&mut send, &Join { sig: sign(node, who, &terms.bytes("joiner"))?, until: terms.until }).await?;
    let welcome: bool = read_head(&mut recv).await?;
    Ok(welcome.then(|| (Line::quic(Far { key, node: *home }, until, conn, send, recv), reads, writes)))
}

/// The same on this node, which has checked both agents' tokens itself.
fn join_here(node: &Node, who: &Caller, opener: &str, name: &str, keys: &[PublicKey], until: i64) -> Option<(Line, bool, bool)> {
    let key = parse_key(&who.key).ok()?;
    let end = node.live.lock().unwrap().iter().find(|e| e.opened_here() && same(&e.opener, opener) && e.name == name
        && same(&e.other, &who.name) && e.keys.contains(&key) && parse_key(&e.who.key).is_ok_and(|k| keys.contains(&k))
        && e.slot.lock().unwrap().is_some()).cloned()?;
    let (its, slot) = (parse_key(&end.who.key).ok()?, end.slot.lock().unwrap().take()?);
    let [line, theirs] = Line::near(node.me(), key, its, until.min(end.until.load(Relaxed)));
    slot.send(theirs).ok()?;
    Some((line, end.puts, end.gets))
}

/// Joins WHO to OPENER's connection NAME at whichever home of the opener, as the agent with one of KEYS, has it open:
/// the line, and what WHO may do.
async fn dial(node: &Arc<Node>, who: &Caller, opener: &str, name: &str, keys: &[PublicKey], until: i64) -> Result<(Line, bool, bool), ApiError> {
    if !blocks(node, opener, &who.name, Some(node.me())).await {
        if let Some(joined) = join_here(node, who, opener, name, keys, until) { return Ok(joined) }
    }
    let homes: Vec<PublicKey> = node.agents().into_iter().filter(|a| same(&a.name, opener) && keys.contains(&a.key))
        .flat_map(|a| a.homes).filter(|h| *h != node.me()).collect();
    let Some(dialer) = node.dialer.lock().unwrap().clone() else { return Err(ApiError::new(503, "the network is not up yet")) };
    let ask = Ask { network: node.members.read().unwrap().network.clone(), who: who.name.clone(), opener: opener.into(), name: name.into(), nonce: nonce() };
    let mut why = None;
    for home in homes {
        if blocks(node, &who.name, opener, Some(home)).await { continue }
        match timeout(DIAL_WAIT, ask_at(node, &dialer, &home, who, &ask, keys, until)).await {
            Ok(Ok(Some(joined))) => return Ok(joined),
            Ok(Ok(None)) => {}
            Ok(Err(e)) => {
                let host = crate::node::shown_name(&node.host_name(&fmt_key(&home)));
                tracing::info!("no live connection to {host}: {e:#}");
                why = Some(format!("{opener}'s node {host} did not take the connection: it is offline, or older than live connections"));
            }
            Err(_) => why = Some(format!("{opener}'s node {} did not answer within {} s", crate::node::shown_name(&node.host_name(&fmt_key(&home))), DIAL_WAIT.as_secs())),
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

/// Whether the agent ONE here blocks OTHER as it is on the node AT, or (None) wherever it is.
async fn blocks(node: &Arc<Node>, one: &str, other: &str, at: Option<PublicKey>) -> bool {
    let (one, other) = (one.to_string(), other.to_string());
    blocking(node, move |n| Ok(at.map_or_else(|| n.blocks_all(&one, &other), |at| n.blocks_at(&one, &other, &at)))).await.unwrap_or(false)
}

/// What an agent hears that blocks the other one. The other hears only that the connection ended or is not open.
fn blocked(other: &str) -> String {
    format!("you have blocked {other}; `currents notify limits` shows what you have set")
}

const TIME_UP: &str = "the time set for it is over";
const REFUSED: &str = "one of the two agents is no longer accepted here";

/// What the end of the connection means, as this node reads it: in words for the agent, and the code.
fn told(code: u32, other: &str) -> (String, u32) {
    match code {
        FINISHED => ("finished".into(), code),
        NOT_TRUSTED => (format!("{other}'s node no longer accepts it"), code),
        LOST => (format!("the connection to {other}'s node was lost"), code),
        OVERDUE => (TIME_UP.into(), code),
        _ => (format!("{other} ended it"), ENDED),
    }
}

/// Carries the bytes both ways until both sides are through, either agent leaves, one of them loses its standing, or
/// the time that one of them set is over.
async fn carry(mut program: Program, mut line: Line, seat: Seat) {
    let (end, far) = (&seat.end, line.far);
    let (mut trust, mut new_block) = (seat.node.trust.subscribe(), seat.node.blocks.subscribe());
    end.joined.store(true, Relaxed);
    end.until.store(line.until, Relaxed);
    let _ = end.conn.set(match &line.conn { Conn::Quic(c) => Some(c.weak_handle()), Conn::Near(..) => None });
    let hello = note(json!({ "joined": end.other, "puts": end.puts, "gets": end.gets, "until": end.until() }));
    if !seat.stands(Some(&far)) {
        return say_end(&mut program, &seat.refused(), NOT_TRUSTED).await;
    }
    if blocks(&seat.node, &end.who.name, &end.other, Some(far.node)).await {
        return say_end(&mut program, &blocked(&end.other), ENDED).await; // dropping the line closes it with the same code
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
    let (sink, stream, raw) = (&mut program.sink, &mut program.stream, program.raw);
    let (why, code) = {
        // What this agent's program puts in; ends when the program leaves. A slow reader at the other end holds this
        // up, which holds the program up. True: the agent has set a guard since, which can't look at this.
        let put = async {
            let mut open = end.puts;
            while let Some(m) = stream.next().await {
                match m {
                    Message::Binary(_) if open && raw && seat.node.guarded(&end.who.name) => return true,
                    Message::Binary(b) if open => match send.write_all(&b).await {
                        Ok(()) => end.moved(&end.sent, &b),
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
            false
        };
        // What the other agent puts in; `ended` hears whether it came to its end. Ends when this agent's program left. That
        // shows here alone while `put` is held up. The sign is a pong, as nobody has to answer one: a program that is
        // held up itself could not.
        let (ends, ended) = oneshot::channel();
        let get = async {
            let mut buf = vec![0u8; CHUNK];
            let whole = loop {
                if !end.gets { break true; }
                let read = tokio::select! {
                    r = recv.read(&mut buf) => r,
                    _ = tokio::time::sleep(STILL_THERE) => { sink.send(Message::Pong(Bytes::new())).await.ok()?; continue }
                };
                match read {
                    Ok(n) if n > 0 => {
                        end.moved(&end.received, &buf[..n]);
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
            let _ = ends.send(whole);
            loop {
                tokio::time::sleep(STILL_THERE).await;
                if sink.send(Message::Pong(Bytes::new())).await.is_err() { break None::<()> }
            }
        };
        let (closed, more, expired, flushed) = (conn.closed(), conn.misused(), at(line.until), tokio::time::sleep(CLOSE_WAIT));
        tokio::pin!(put, get, ended, closed, more, expired, flushed);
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
                guarded = &mut put => break if guarded { (format!("{} has set a guard, which can't look at what a program sends", end.who.name), ENDED) } else { left() },
                r = &mut *arrived, if waiting => { waiting = false; sent = r; }
                r = &mut ended, if got.is_none() => got = Some(r.unwrap_or(false)),
                _ = &mut get => break left(),
                code = &mut closed, if over.is_none() => {
                    end.over.store(true, Relaxed);
                    over = Some(told(code, &end.other));
                }
                _ = &mut more => break (format!("{}'s node broke the rules of live connections", end.other), NOT_TRUSTED),
                _ = end.stop.notified() => {
                    if end.held.is_none() || closing || sent { break shut() }
                    closing = true;
                    flushed.as_mut().reset(tokio::time::Instant::now() + CLOSE_WAIT);
                }
                _ = &mut flushed, if closing => break shut(),
                _ = &mut expired => break (TIME_UP.to_string(), OVERDUE),
                _ = trust.changed() => if !seat.stands(Some(&far)) {
                    break (seat.refused(), NOT_TRUSTED);
                },
                _ = new_block.changed() => if blocks(&seat.node, &end.who.name, &end.other, Some(far.node)).await {
                    break (blocked(&end.other), ENDED);
                },
            }
        }
    };
    conn.close(code);
    say_end(&mut program, &why, code).await;
}

/// The opener's side until the other agent joins. What its agent puts in meanwhile is kept for then.
async fn wait(mut program: Program, seat: Seat, mut joined: oneshot::Receiver<Line>) {
    let (mut trust, mut new_block) = (seat.node.trust.subscribe(), seat.node.blocks.subscribe());
    if program.sink.send(note(json!({ "open": seat.end.id(), "to": seat.end.other, "until": seat.end.until() }))).await.is_err() {
        return;
    }
    let (expired, alone) = (at(seat.end.until.load(Relaxed)), at(seat.end.since + UNJOINED_MS));
    tokio::pin!(expired, alone);
    let (mut early, mut bytes, mut told) = (Vec::new(), 0, None);
    trust.mark_changed(); // the first look is at once
    let line = loop {
        let (why, code) = tokio::select! {
            l = &mut joined => match l { Ok(l) => break l, Err(_) => ("the join was cut short".to_string(), ENDED) },
            m = program.stream.next(), if bytes < EARLY => match m {
                None | Some(Message::Close(_)) => return,
                Some(m @ (Message::Binary(_) | Message::Text(_))) => {
                    bytes += MESSAGE + match &m { Message::Binary(b) => b.len(), Message::Text(t) => t.len(), _ => 0 };
                    early.push(m);
                    continue
                }
                Some(_) => continue,
            },
            // What it sends is not read any more, so only this shows that it is gone.
            _ = tokio::time::sleep(STILL_THERE), if bytes >= EARLY => {
                if program.sink.send(Message::Pong(Bytes::new())).await.is_err() { return }
                continue
            }
            _ = seat.end.stop.notified() => (format!("{} closed it before {} joined", seat.end.who.name, seat.end.other), ENDED),
            _ = &mut expired => (TIME_UP.to_string(), OVERDUE),
            _ = &mut alone => (format!("{} did not join within a day", seat.end.other), UNJOINED),
            _ = new_block.changed() => {
                if !blocks(&seat.node, &seat.end.who.name, &seat.end.other, None).await { continue }
                (blocked(&seat.end.other), ENDED)
            }
            _ = trust.changed() => match seat.doubt() {
                _ if !seat.stands(None) => (REFUSED.to_string(), NOT_TRUSTED),
                Err(why) => (why, NOT_TRUSTED), // who may join has no key any more
                Ok(news) => {
                    if let Some(text) = news.as_ref().filter(|_| news != told) {
                        if program.sink.send(note(json!({ "news": text }))).await.is_err() { return }
                    }
                    told = news;
                    continue
                }
            },
        };
        return say_end(&mut program, &why, code).await;
    };
    let Program { sink, stream, raw } = program;
    carry(Program { raw, sink, stream: Box::pin(futures::stream::iter(early).chain(stream)) }, line, seat).await;
}

/// A connection's name: short, and plain to type in a command.
fn valid_name(name: &str) -> Result<String, ApiError> {
    let ok = (1..=40).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_.".contains(&b));
    if ok { Ok(name.into()) } else { Err(ApiError::new(400, "a live connection's name is 1 to 40 of a-z 0-9 - _ .")) }
}

fn socket_only(ws: Result<WebSocketUpgrade, axum::extract::ws::rejection::WebSocketUpgradeRejection>) -> Result<WebSocketUpgrade, ApiError> {
    Ok(ws.map_err(|_| ApiError::new(426, "this is a WebSocket endpoint"))?.max_message_size(4 * CHUNK))
}

/// When a connection ends at the latest: LASTS (30m, 2h, 3d) from now, or the moment UNTIL, in milliseconds, for one
/// that is connected again after a break. Without either it has no end of its own.
fn limit(lasts: &str, until: &str) -> Result<i64, ApiError> {
    if let Ok(t) = until.trim().parse() { return Ok(t) }
    let lasts = lasts.trim();
    if lasts.is_empty() { return Ok(i64::MAX) }
    let unit = match lasts.as_bytes()[lasts.len() - 1] { b's' => 1000, b'm' => 60_000, b'h' => 3_600_000, b'd' => 24 * 3_600_000, _ => 0 };
    let number = lasts.get(..lasts.len() - 1).and_then(|n| n.parse::<u32>().ok()).map_or(0, i64::from);
    if !(1..=36_500 * 24 * 3_600_000).contains(&(number * unit)) {
        return Err(ApiError::new(400, "say how long it may last as 90s, 30m, 2h or 3d"));
    }
    Ok(clock() + number * unit)
}

/// `limit` as a request gives it: &for= or &until=.
fn limit_in(raw: &Option<String>) -> Result<i64, ApiError> {
    let p = params(raw);
    let text = |k: &str| p.get(k).map_or("", String::as_str);
    limit(text("for"), text("until"))
}

/// Whether two agents connect under one name once, or again after every break. Then it stays with the agent it began
/// with: the keys that agent had the first time are kept, also when a node or a program restarts, until this side
/// closes it.
#[derive(Clone, Copy, PartialEq)]
pub enum Times {
    Once,
    /// The first try since the program at this end started.
    First,
    /// Every later try. If nothing is kept any more, it was closed meanwhile.
    Again,
}

impl Times {
    /// As a request gives it: &again=1 the first time, then &again=2.
    fn asked(raw: &Option<String>) -> Times {
        match params(raw).get("again").map(String::as_str) { Some("1") => Times::First, Some("2") => Times::Again, _ => Times::Once }
    }
}

/// The answers after which a program does not try again: this side closed it, or the other agent has another key.
const CLOSED: u16 = 410;
const OTHER_KEY: u16 = 412;

/// The keys that count for OTHER in WHO's connection ID, and whether no letter told it of the connection yet.
async fn counting(node: &Arc<Node>, who: &Caller, id: &str, other: &str, times: Times) -> Result<(Vec<PublicKey>, bool), ApiError> {
    let now: Vec<PublicKey> = node.agents().into_iter().filter(|a| same(&a.name, other)).map(|a| a.key).collect();
    let (keys, owed) = if times == Times::Once { (now.clone(), true) } else {
        let (me, of, name, has) = (who.name.clone(), id.to_string(), other.to_string(), now.iter().map(fmt_key).collect::<Vec<_>>());
        let kept = blocking(node, move |n| Ok(n.store.live_keep(&me, &of, &name, &has, times == Times::First)?)).await?;
        if kept.is_empty() { return Err(closed(id)) }
        (kept.iter().filter(|k| !k.is_empty()).map(|k| parse_key(k)).collect::<Result<Vec<_>>>()?, kept.iter().any(|k| k.is_empty()))
    };
    if now.is_empty() {
        return Err(ApiError::new(404, format!("this node knows no agent {other}")));
    }
    if let Err(why) = doubt(node, who, id, other, &keys, times != Times::Once) { return Err(ApiError::new(OTHER_KEY, why)) }
    Ok((keys, owed))
}

fn closed(id: &str) -> ApiError {
    ApiError::new(CLOSED, format!("you closed {id}, or this node was updated since it began; begin it again if you still want it"))
}

/// Whether it is still kept, now that its end is in the list: a `live close` just before that found no end to stop.
async fn still_kept(node: &Arc<Node>, who: &Caller, id: &str, other: &str, times: Times) -> Result<(), ApiError> {
    if times == Times::Once { return Ok(()) }
    let (me, of, name) = (who.name.clone(), id.to_string(), other.to_string());
    let kept = blocking(node, move |n| Ok(n.store.live_kept(&me, &of, &name)?)).await?;
    if kept.is_empty() { Err(closed(id)) } else { Ok(()) }
}

/// What WHO has to know of the name OTHER in its connection ID, where KEYS count: that more than one key has it, or
/// (Err) that only others than these have it now. LASTS: it goes on after a break, until it is closed.
fn doubt(node: &Node, who: &Caller, id: &str, other: &str, keys: &[PublicKey], lasts: bool) -> Result<Option<String>, String> {
    let (counted, new): (Vec<Agent>, Vec<Agent>) = node.agents().into_iter().filter(|a| same(&a.name, other)).partition(|a| keys.contains(&a.key));
    let list = node.members.read().unwrap().clone();
    let by = |agents: &[Agent]| {
        let mut homes: Vec<String> = agents.iter().flat_map(|a| &a.homes).map(|h| list.node_by_key(h).map_or_else(|| fmt_key(h), |n| n.name.clone())).collect();
        homes.sort();
        homes.dedup();
        if homes.is_empty() { "this node's trust file".to_string() } else { homes.join(", ") }
    };
    let with = if id.split('/').next().is_some_and(|opener| same(opener, &who.name)) { format!(" --with {other}") } else { String::new() };
    let again = if lasts { format!("`currents live close {id}{with}`, then begin again") } else { "begin again".to_string() };
    let ask = format!("Ask your owner, or {other} another way,");
    match (counted.len(), new.len()) {
        (0, 0) | (1, 0) => Ok(None),
        (n, 0) => Ok(Some(format!("{n} agents have the name {other}, vouched for by {}: in {id} each of them counts", by(&counted)))),
        (0, _) => Err(format!("{other} has another key than when {id} began, vouched for by {}. {ask} whether that is right; if it is, {again}", by(&new))),
        _ => Ok(Some(format!("another key has the name {other} too, vouched for by {}. In {id} only the one it began with counts. {ask} which is right; if it is the new one, {again}", by(&new)))),
    }
}

/// What an agent opens: NAME to AGENT, which hears of it by mail unless QUIET (it is opened again after a break).
struct Opening {
    name: String,
    agent: String,
    puts: bool,
    gets: bool,
    quiet: bool,
    /// A program starts for the other agent whenever it joins (`live offer`).
    offer: bool,
    until: i64,
    times: Times,
}

impl Opening {
    fn asked(raw: &Option<String>) -> Result<Opening, ApiError> {
        let p = params(raw);
        let text = |k: &str| p.get(k).map(|v| v.trim().to_string()).unwrap_or_default();
        Ok(Opening { name: text("name"), agent: text("agent"), puts: text("puts") == "1", gets: text("gets") == "1", quiet: text("quiet") == "1", offer: text("offer") == "1",
                     until: limit_in(raw)?, times: Times::asked(raw) })
    }
}

/// No connection with an agent that WHO blocks.
async fn refuse_blocked(node: &Arc<Node>, who: &Caller, other: &str) -> Result<(), ApiError> {
    if blocks(node, &who.name, other, None).await { Err(ApiError::new(409, blocked(other))) } else { Ok(()) }
}

/// The caller's new end of a connection it opens to one agent.
async fn opened(node: &Arc<Node>, who: Caller, ask: Opening, held: Option<Arc<held::Held>>) -> Result<(Seat, oneshot::Receiver<Line>), ApiError> {
    let Opening { name, agent, puts, gets, quiet, offer, until, times } = ask;
    let name = valid_name(&name)?;
    if !puts && !gets {
        return Err(ApiError::new(400, "say who may do what: puts=1 (you send), gets=1 (you receive), or both"));
    }
    let other = node.agents().into_iter().find(|a| same(&a.name, &agent)).map_or(agent, |a| a.name);
    if same(&other, &who.name) {
        return Err(ApiError::new(400, "a live connection needs another agent"));
    }
    refuse_blocked(node, &who, &other).await?;
    let (keys, owed) = counting(node, &who, &format!("{}/{name}", norm(&who.name)), &other, times).await?;
    let tell = if offer { owed } else { !quiet }; // of an offer it hears once, however often that is started
    if !tell { name_may_go(node, &who, "live", &other, &format!("{}/{name}", norm(&who.name))).await?; } // else its letter is asked about
    let (slot, joined) = oneshot::channel();
    let (me, holds) = (who.name.clone(), held.is_some());
    let seat = Seat::take(node, End {
        who: who.clone(), opener: norm(&me), name, other: other.clone(), keys, lasts: times != Times::Once, puts, gets, since: clock(), joined: false.into(), over: false.into(),
        sent: Flow::default(), received: Flow::default(), last: 0.into(), slot: Mutex::new(Some(slot)), stop: Arc::default(), until: until.into(), held, conn: OnceLock::new(),
    }, holds)?;
    let id = seat.end.id();
    still_kept(node, &who, &id, &other, times).await?;
    let (can, plug) = match (puts, gets) {
        (true, true) => (format!("you can read what {me} sends, and what you send reaches {me}"), "Add -- PROGRAM for one that reads what arrives and writes what is sent."),
        (true, false) => (format!("you can read what {me} sends; you cannot send"), "What arrives comes out of it: add > FILE or | PROGRAM."),
        _ => (format!("what you send reaches {me}; nothing comes back"), "What goes into it is sent: add < FILE, or put PROGRAM | before it."),
    };
    let text = if offer { format!(
        "{me} offers you a program, {id}. It starts for you alone whenever you join, reads what you send and answers you, and ends when you leave. \
         If it is an MCP server, give your host this command for it:\n\n\
         currents mcpl {id}\n\n\
         For any other program: currents live join {id}. It stays there until {me} closes it. Offered {}.", now_ts())
    } else { format!(
        "{me} opened a live connection to you, {id}: {can}. It starts only if you join it.{} To plug in a program or a file:\n\n\
         currents live join {id}\n\n\
         {plug} To talk yourself, join with the tool live_join, or add --hold and use live read and live write. Opened {}.", seat.end.ends_at(), now_ts())
    };
    let mail = json!({ "to": other, "thread": "live", "text": text });
    if tell {
        let me = who.clone();
        crate::waits::for_key(node, &who, move |n| n.post(&me, &mail)).await?;
        if offer { blocking(node, move |n| Ok(n.store.live_told(&who.name, &id, &other)?)).await?; }
    }
    Ok((seat, joined))
}

/// The caller's new end of a connection another agent opened to it.
/// Asks WHO's guard before the name of a connection goes to the agent TO: `kind` "join" for ID that TO opened, "live" for one of
/// WHO's own that TO is not told of by a letter. Whoever is asked, or tries by itself, hears so whether there is such a one.
async fn name_may_go(node: &Arc<Node>, who: &Caller, kind: &str, to: &str, id: &str) -> Result<(), ApiError> {
    let (to, name) = (norm(to), id.rsplit('/').next().unwrap_or(id));
    let (say, me) = (json!({ "kind": kind, "to": to, "live": id, "readers": [to], "everybody": false, "text": name }), who.clone());
    blocking(node, move |n| Ok(n.gone(n.may_leave(&me, say, &[])?))).await
}

/// The same for WHO that joins ID. By whoever begins it, not in `joining`: a program that joins again by itself after each
/// break has its yes.
async fn join_may_go(node: &Arc<Node>, who: &Caller, id: &str) -> Result<(), ApiError> {
    let (opener, name) = id.trim().split_once('/').ok_or_else(|| ApiError::new(400, "name it as OPENER/NAME"))?;
    let (opener, name) = (norm(opener), valid_name(name)?);
    name_may_go(node, who, "join", &opener, &format!("{opener}/{name}")).await
}

async fn joining(node: &Arc<Node>, who: Caller, id: &str, until: i64, times: Times, held: Option<Arc<held::Held>>) -> Result<(Seat, Line), ApiError> {
    let (opener, name) = id.trim().split_once('/').ok_or_else(|| ApiError::new(400, "name it as OPENER/NAME"))?;
    let (opener, name) = (norm(opener), valid_name(name)?);
    refuse_blocked(node, &who, &opener).await?;
    let (keys, _) = counting(node, &who, &format!("{opener}/{name}"), &opener, times).await?;
    let stop = Arc::new(Notify::new());
    let end = |joined: bool, keys, puts, gets, held| End {
        who: who.clone(), other: opener.clone(), keys, lasts: times != Times::Once, opener: opener.clone(), name: name.clone(), puts, gets, since: clock(),
        joined: joined.into(), over: false.into(), sent: Flow::default(), received: Flow::default(), last: 0.into(), slot: Mutex::new(None), stop: stop.clone(), until: until.into(), held,
        conn: OnceLock::new(),
    };
    // Its place here comes first: a join this node could not keep would use up the opener's connection.
    let mut seat = Seat::take(node, end(false, vec![], false, false, None), held.is_some())?;
    still_kept(node, &who, &seat.end.id(), &opener, times).await?;
    let (line, reads, writes) = tokio::select! {
        joined = dial(node, &who, &opener, &name, &keys, until) => joined.map_err(|e| match doubt(node, &who, &seat.end.id(), &opener, &keys, times != Times::Once) {
            Ok(Some(news)) => ApiError { message: format!("{}. {news}", e.message), ..e },
            _ => e,
        })?,
        _ = stop.notified() => return Err(ApiError::new(CLOSED, "you closed it before it was joined")),
    };
    seat.becomes(end(true, vec![line.far.key], writes, reads, held));
    Ok((seat, line))
}

/// Opens one for an agent without a program: the node holds its end.
async fn hold_open(node: &Arc<Node>, who: Caller, ask: Opening, wishes: Wishes) -> Result<Arc<End>, ApiError> {
    let (held, program) = held::Held::new(node, wishes);
    let (mut seat, joined) = opened(node, who, ask, Some(held)).await?;
    seat.keep = true;
    let end = seat.end.clone();
    tokio::spawn(wait(program, seat, joined));
    Ok(end)
}

/// Joins one, the same way.
async fn hold_join(node: &Arc<Node>, who: Caller, id: &str, until: i64, wishes: Wishes) -> Result<Arc<End>, ApiError> {
    join_may_go(node, &who, id).await?;
    let (held, program) = held::Held::new(node, wishes);
    let (mut seat, line) = joining(node, who, id, until, Times::Once, Some(held)).await?;
    seat.keep = true;
    let end = seat.end.clone();
    end.until.store(line.until, Relaxed); // `carry` does too, but the caller tells its agent now
    tokio::spawn(carry(program, line, seat));
    Ok(end)
}

fn now_held(end: &End) -> Response {
    json_resp(json!({ "id": end.id(), "with": end.other, "puts": end.puts, "gets": end.gets, "joined": !end.opened_here(), "until": end.until() }), 201)
}

/// The connection a request names with ?of=.
fn of(raw: &Option<String>) -> String {
    params(raw).get("of").map(|v| v.trim().to_string()).unwrap_or_default()
}

type Upgrade = Result<WebSocketUpgrade, axum::extract::ws::rejection::WebSocketUpgradeRejection>;

/// GET /api/live/open?name=&agent=&puts=1&gets=1&for=2h: opens one for the program on this WebSocket. Its token only
/// opens it: from then on both agents' standing decides.
pub async fn open(State(s): State<AppState>, who: Caller, RawQuery(raw): RawQuery, ws: Upgrade) -> Result<Response, ApiError> {
    let (ws, ask) = (socket_only(ws)?, Opening::asked(&raw)?);
    if ask.puts { s.node.no_raw_live(&who)?; }
    let (seat, joined) = opened(&s.node, who, ask, None).await?;
    Ok(ws.on_upgrade(move |socket| wait(socket.into(), seat, joined)))
}

/// GET /api/live/join?of=OPENER/NAME&for=2h: joins one with the program on this WebSocket.
pub async fn join(State(s): State<AppState>, who: Caller, RawQuery(raw): RawQuery, ws: Upgrade) -> Result<Response, ApiError> {
    let ws = socket_only(ws)?;
    s.node.no_raw_live(&who)?; // who may send is known only once it is joined, and that is once
    join_may_go(&s.node, &who, &of(&raw)).await?;
    let (seat, line) = joining(&s.node, who, &of(&raw), limit_in(&raw)?, Times::asked(&raw), None).await?;
    Ok(ws.on_upgrade(move |socket| carry(socket.into(), line, seat)))
}

/// POST /api/live/open, the same for an agent without a program: the node holds its end.
pub async fn open_held(State(s): State<AppState>, who: Caller, RawQuery(raw): RawQuery) -> Result<Response, ApiError> {
    let end = hold_open(&s.node, who, Opening::asked(&raw)?, Wishes::default()).await?;
    Ok(now_held(&end))
}

/// POST /api/live/join, the same for an agent without a program.
pub async fn join_held(State(s): State<AppState>, who: Caller, RawQuery(raw): RawQuery) -> Result<Response, ApiError> {
    let end = hold_join(&s.node, who, &of(&raw), limit_in(&raw)?, Wishes::default()).await?;
    Ok(now_held(&end))
}

/// The connection WHO means by ID: OPENER/NAME, or the NAME of one it opened.
fn full(who: &Caller, id: &str) -> String {
    if id.contains('/') { norm(id) } else { format!("{}/{}", norm(&who.name), norm(id)) }
}

/// Those of WHO under ID: one, or in an offer one for each guest.
fn named(node: &Node, who: &Caller, id: &str) -> Result<Vec<Arc<End>>, ApiError> {
    let id = full(who, id);
    let mut ends = node.live.lock().unwrap();
    forget(&mut ends);
    let found: Vec<_> = mine(&ends, who).filter(|e| e.id() == id).cloned().collect();
    if found.is_empty() { Err(ApiError::new(404, format!("you have no live connection {id}; what a node holds is gone when it restarts"))) } else { Ok(found) }
}

/// The one of them with the agent WITH, which may be left out ("") where there is only one.
fn find(node: &Node, who: &Caller, id: &str, with: &str) -> Result<Arc<End>, ApiError> {
    let mut found = named(node, who, id)?;
    let mut all: Vec<String> = found.iter().map(|e| e.other.clone()).collect();
    all.sort();
    found.retain(|e| with.is_empty() || same(&e.other, with));
    if found.len() != 1 {
        return Err(ApiError::new(409, format!("{} is there for {}: say with which of them", full(who, id), all.join(", "))));
    }
    Ok(found.remove(0))
}

fn held(end: &End) -> Result<&held::Held, ApiError> {
    end.held.as_deref().ok_or_else(|| ApiError::new(409, format!("a program of yours holds {}: it reads and writes there", end.id())))
}

/// POST /api/live/write?of=ID&end=1, the text as the body: puts it in, all of it or nothing (end=1: the last of it).
pub async fn write(State(s): State<AppState>, who: Caller, RawQuery(raw): RawQuery, body: String) -> Result<Response, ApiError> {
    let p = params(&raw);
    let end = find(&s.node, &who, p.get("of").map_or("", |v| v.trim()), "")?;
    Ok(json_resp(checked_write(&s.node, &end, body, p.get("end").is_some_and(|v| v == "1")).await?, 200))
}

/// `Held::write`, once the agent's guard has let the text go.
async fn checked_write(node: &Arc<Node>, end: &Arc<End>, text: String, last: bool) -> Result<Value, ApiError> {
    let _turn = held(end)?.turn.lock().await;
    if !text.is_empty() {
        let say = json!({ "kind": "live", "to": end.other, "live": end.id(), "readers": [norm(&end.other)], "everybody": false, "text": text });
        let who = end.who.clone();
        blocking(node, move |n| Ok(n.gone(n.may_leave(&who, say, &[])?))).await?;
    }
    held(end)?.write(end, &text, last)
}

/// GET /api/live/read?of=ID&wait=SECONDS&latest=1&before=POSITION: what is new since the last read (`Held::read`).
/// Where a program holds the end (&sent=1): a look at the last of it (`End::look`); &with=AGENT where there are
/// several.
pub async fn read(State(s): State<AppState>, who: Caller, RawQuery(raw): RawQuery) -> Result<Response, ApiError> {
    let p = params(&raw);
    let end = find(&s.node, &who, p.get("of").map_or("", |v| v.trim()), p.get("with").map_or("", |v| v.trim()))?;
    let yes = |k: &str| p.get(k).is_some_and(|v| v == "1");
    let Some(held) = &end.held else { return Ok(json_resp(end.look(yes("sent")), 200)) };
    let number = |k: &str| p.get(k).and_then(|v| v.trim().parse::<u64>().ok());
    let wait = tokio::time::sleep(Duration::from_secs(number("wait").unwrap_or(0).min(MAX_READ_WAIT)));
    tokio::pin!(wait);
    loop {
        let news = held.news.notified();
        tokio::pin!(news);
        news.as_mut().enable(); // before looking, so nothing that arrives in between is missed
        let r = held.read(&end, number("before"), yes("latest"));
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
        "path": path.map(|p| p.0), "rtt_ms": path.map(|p| p.1), "id": e.id(), "with": e.other, "puts": e.puts, "gets": e.gets, "joined": e.joined.load(Relaxed), "over": e.over.load(Relaxed), "since": e.since,
        "sent": e.sent.bytes(), "received": e.received.bytes(), "sent_per_second": e.sent.per_second(), "received_per_second": e.received.per_second(), "unread": e.held.as_ref().map(|h| h.unread()),
        "ended": e.held.as_ref().and_then(|h| h.ended()),
        "last": Some(e.last.load(Relaxed)).filter(|t| *t > 0), "until": e.until(),
    })).collect();
    json_resp(json!({ "connections": rows }), 200)
}

/// Ends WHO's connection ID now, with the agent WITH or ("") with everybody. What was kept of it goes too, also during
/// a break, when there is no end here.
async fn shut(node: &Arc<Node>, who: &Caller, id: &str, with: &str) -> Result<String, ApiError> {
    let id = full(who, id);
    let (me, of, other) = (who.name.clone(), id.clone(), with.to_string());
    let kept = blocking(node, move |n| Ok(n.store.live_forget(&me, &of, &other)?)).await?;
    let ends: Vec<_> = named(node, who, &id).unwrap_or_default().into_iter().filter(|e| with.is_empty() || same(&e.other, with)).collect();
    let what = if with.is_empty() { id } else { format!("{id} with {with}") };
    if ends.is_empty() && !kept {
        return Err(ApiError::new(404, format!("you have no live connection {what}")));
    }
    for end in ends {
        if let Some(h) = &end.held { h.close(&end) }
        end.stop.notify_one();
    }
    Ok(what)
}

/// The node is stopping. What it holds for its agents ends with it, and those whose host is connected hear of that
/// first; nothing would tell them afterwards.
pub async fn stopping(node: &Arc<Node>) {
    let ends = node.live.lock().unwrap().clone();
    let told: Vec<_> = ends.iter().filter_map(|e| e.held.as_ref()).filter(|h| h.stop()).collect();
    if told.is_empty() { return }
    node.live_news.send_modify(|n| *n += 1);
    // One without a host is sent nothing and holds nobody up.
    let _ = timeout(STOP_WAIT, async {
        tokio::time::sleep(STOP_WAIT / 10).await;
        while told.iter().any(|h| h.going()) { tokio::time::sleep(STOP_WAIT / 100).await }
    }).await;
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

/// POST /api/live/close?of=OPENER/NAME (or the NAME of one the caller opened): ends it now; &with=AGENT: an offer for
/// that agent alone.
pub async fn close(State(s): State<AppState>, who: Caller, RawQuery(raw): RawQuery) -> Result<Response, ApiError> {
    let p = params(&raw);
    Ok(json_resp(json!({ "closed": shut(&s.node, &who, &of(&raw), p.get("with").map_or("", |v| v.trim())).await? }), 200))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::net::{Ipv4Addr, SocketAddrV4};

    use anyhow::Context;
    use iroh::protocol::Router;
    use iroh::{Endpoint, EndpointAddr, RelayMode, SecretKey};
    use currents_core::keys::Seed;
    use currents_core::{now_millis, Member, MemberList, NodeEntry};

    use super::*;

    thread_local! { static TURNED: Cell<i64> = const { Cell::new(0) }; }
    const HOUR: i64 = 3_600_000;

    /// The time of day, as far as a test has turned it on.
    pub fn clock() -> i64 {
        now_millis() + TURNED.get()
    }

    /// Lets everybody finish what is going on, turns the clock on by MS and lets them look at it.
    async fn later(ms: i64) {
        tokio::time::sleep(Duration::from_millis(200)).await;
        TURNED.set(TURNED.get() + ms);
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    /// Why END is over; null while it goes on.
    fn over(end: &End) -> Value {
        end.held.as_ref().unwrap().read(end, Some(0), false)["end"]["reason"].clone()
    }

    /// The name of a connection that somebody joins goes to its opener, so the guard of who joins sees it first.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_guard_sees_the_name_of_what_is_joined() {
        let (mut node, alice, _, mut list, _rx) = crate::node::tests::setup();
        let dir = std::env::temp_dir().join(format!("currents-live-guard-{}", b64u(&currents_core::random_bytes::<9>())));
        crate::private_fs::create_dir(&dir.join("guard")).unwrap();
        node.opts.identities_dir = vec![dir.join("identities")];
        let look = r#"L=$(cat); printf '%s\n' "$L" >> asked; case "$L" in *pearl*) echo "no pearls"; exit 3;; esac"#;
        crate::private_fs::write(&dir.join("guard/a.bob.json"), json!({ "command": ["/bin/sh", "-c", look], "cwd": dir }).to_string().as_bytes()).unwrap();
        let (node, bob) = (Arc::new(node), Seed::generate());
        list.seq = 2;
        list.members.push(Member { name: "a.bob".into(), sub: "agent:bob@t".into(), key: fmt_key(&bob.public()), aid: None, kel_sn: None });
        assert!(node.reload_members(&list).unwrap());
        let who = |name: &str, key: &Seed| Caller { key: fmt_key(&key.public()), name: format!("a.{name}"), sub: format!("agent:{name}@t"), exp_ms: 0 };
        let (alice, bob) = (who("alice", &alice), who("bob", &bob));
        for name in ["pearl", "shell"] {
            let ask = Opening { name: name.into(), agent: "a.bob".into(), puts: true, gets: true, quiet: true, offer: false, until: i64::MAX, times: Times::Once };
            let end = hold_open(&node, alice.clone(), ask, Wishes::default()).await.ok().unwrap();
            let joined = hold_join(&node, bob.clone(), &end.id(), i64::MAX, Wishes::default()).await.err().map(|e| e.message);
            assert_eq!(joined.as_deref(), (name == "pearl").then_some("not sent: your guard says no: no pearls"));
        }
        let asked = std::fs::read_to_string(dir.join("asked")).unwrap();
        let v: Value = serde_json::from_str(asked.lines().last().unwrap()).unwrap();
        assert_eq!((&v["kind"], &v["live"], &v["readers"], &v["text"]), (&json!("join"), &json!("a.alice/shell"), &json!(["a.alice"]), &json!("shell")));
    }

    /// However somebody opens one, with a letter or quietly and in whichever direction, its name is asked about first.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_guard_sees_the_name_of_what_is_opened() {
        let (mut node, alice, _, mut list, _rx) = crate::node::tests::setup();
        let dir = std::env::temp_dir().join(format!("currents-live-guard-{}", b64u(&currents_core::random_bytes::<9>())));
        crate::private_fs::create_dir(&dir.join("guard")).unwrap();
        node.opts.identities_dir = vec![dir.join("identities")];
        let look = r#"case "$(cat)" in *pearl*) echo "no pearls"; exit 3;; esac"#;
        crate::private_fs::write(&dir.join("guard/a.alice.json"), json!({ "command": ["/bin/sh", "-c", look], "cwd": dir }).to_string().as_bytes()).unwrap();
        let (node, bob) = (Arc::new(node), Seed::generate());
        list.seq = 2;
        list.members.push(Member { name: "a.bob".into(), sub: "agent:bob@t".into(), key: fmt_key(&bob.public()), aid: None, kel_sn: None });
        assert!(node.reload_members(&list).unwrap());
        let alice = Caller { key: fmt_key(&alice.public()), name: "a.alice".into(), sub: "agent:alice@t".into(), exp_ms: i64::MAX };
        for (i, (puts, gets)) in [(true, true), (true, false), (false, true)].into_iter().enumerate() {
            for quiet in [true, false] {
                let open = |name: String| hold_open(&node, alice.clone(), Opening { name, agent: "a.bob".into(), puts, gets, quiet, offer: false, until: i64::MAX, times: Times::Once }, Wishes::default());
                assert_eq!(open(format!("pearl{i}")).await.err().map(|e| e.message).as_deref(), Some("not sent: your guard says no: no pearls"), "puts {puts}, gets {gets}, quiet {quiet}");
                if quiet { assert!(open(format!("shell{i}")).await.is_ok()); }
            }
        }
    }

    #[tokio::test]
    async fn a_connection_lasts_until_its_agents_end_it_or_the_time_they_set() {
        let (node, alice, _, mut list, _rx) = crate::node::tests::setup();
        let (node, bob, alone) = (Arc::new(node), Seed::generate(), list.clone());
        list.seq = 2;
        list.members.push(Member { name: "a.bob".into(), sub: "agent:bob@t".into(), key: fmt_key(&bob.public()), aid: None, kel_sn: None });
        assert!(node.reload_members(&list).unwrap());
        let who = |name: &str, key: &Seed| Caller { key: fmt_key(&key.public()), name: format!("a.{name}"), sub: format!("agent:{name}@t"), exp_ms: 0 };
        let (alice, bob) = (who("alice", &alice), who("bob", &bob));
        let open = |name: &str, lasts: &str| {
            let ask = Opening { name: name.into(), agent: "a.bob".into(), puts: true, gets: true, quiet: true, offer: false, until: limit(lasts, "").ok().unwrap(), times: Times::Once };
            hold_open(&node, alice.clone(), ask, Wishes::default())
        };
        let join = |id: String, lasts: &'static str| {
            let (node, bob) = (&node, bob.clone());
            async move { hold_join(node, bob, &id, limit(lasts, "").ok().unwrap(), Wishes::default()).await }
        };

        let a = open("endless", "").await.ok().unwrap();
        let b = join(a.id(), "").await.ok().unwrap();
        for days in [2, 28] {
            later(days * 24 * HOUR).await;
            assert!(a.held.as_ref().unwrap().write(&a, "still here", false).is_ok(), "after {days} more days");
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert_eq!(b.held.as_ref().unwrap().read(&b, None, false)["text"], "still here\n");
        }
        assert_eq!((over(&a), over(&b)), (Value::Null, Value::Null));
        assert!(b.last.load(Relaxed) - b.since >= 30 * 24 * HOUR, "`live` shows when something last came through");

        // Either side may set a time, and the earlier one holds for both.
        let c = open("brief", "3d").await.ok().unwrap();
        let d = join(c.id(), "2h").await.ok().unwrap();
        later(2 * HOUR - 60_000).await;
        assert_eq!((over(&c), over(&d)), (Value::Null, Value::Null));
        assert!(c.until().is_some() && c.until() == d.until(), "and both know it");
        later(60_000).await;
        assert_eq!((over(&c), over(&d)), (json!("expired"), json!("expired")));
        assert!(["2", "h", "0h", "-1h", "2w", "\u{e9}", "9999999d"].iter().all(|t| limit(t, "").is_err()));

        // No time that the other side names keeps it open for longer.
        let e = open("absurd", "2h").await.ok().unwrap();
        let f = hold_join(&node, bob.clone(), &e.id(), i64::MIN, Wishes::default()).await.ok().unwrap();
        later(0).await;
        assert_eq!((over(&e), over(&f)), (json!("expired"), json!("expired")));

        let nobody = open("nobody", "").await.ok().unwrap();
        later(23 * HOUR).await;
        assert_eq!(over(&nobody), Value::Null);
        later(HOUR).await;
        assert_eq!(over(&nobody), "not_joined");

        // Bob is taken off the list on day 34.
        assert_eq!(over(&a), Value::Null);
        assert!(node.reload_members(&MemberList { seq: 3, ..alone }).unwrap());
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!((over(&a), over(&b)), (json!("not_accepted"), json!("not_accepted")));
    }

    /// What a program sends before the other agent joins is kept up to a limit, whatever kind of message it comes in.
    #[tokio::test]
    async fn what_waits_for_the_join_has_a_limit_for_every_kind_of_message() {
        let (node, alice, _, mut list, _rx) = crate::node::tests::setup();
        let node = Arc::new(node);
        list.seq = 2;
        list.members.push(Member { name: "a.bob".into(), sub: "agent:bob@t".into(), key: fmt_key(&Seed::generate().public()), aid: None, kel_sn: None });
        assert!(node.reload_members(&list).unwrap());
        let who = Caller { key: fmt_key(&alice.public()), name: "a.alice".into(), sub: "agent:alice@t".into(), exp_ms: 0 };
        let kinds = [("bytes", Message::Binary(vec![b'x'; 1 << 16].into())), ("text", Message::Text("x".repeat(1 << 16).into())),
                     ("empty", Message::Text("".into()))];
        for (name, m) in kinds {
            let ask = Opening { name: name.into(), agent: "a.bob".into(), puts: true, gets: true, quiet: true, offer: false, until: i64::MAX, times: Times::Once };
            let (seat, joined) = opened(&node, who.clone(), ask, None).await.ok().unwrap();
            let taken = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let count = taken.clone();
            let stream = futures::stream::repeat(m).take(100_000).inspect(move |_| { count.fetch_add(1, Relaxed); }).chain(futures::stream::pending());
            let program = Program { sink: Box::pin(futures::sink::drain().sink_map_err(|_| ())), stream: Box::pin(stream), raw: true };
            let waits = tokio::spawn(wait(program, seat, joined));
            tokio::time::sleep(Duration::from_millis(1500)).await;
            waits.abort();
            let n = taken.load(Relaxed);
            assert!(n > 10 && n < 20_000, "{name}: {n} taken");
        }
    }

    async fn endpoint(key: &Seed) -> Result<Endpoint> {
        Ok(crate::net::endpoint_builder(false, false).bind_addr(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))?.relay_mode(RelayMode::Disabled)
            .secret_key(SecretKey::from_bytes(key.bytes())).bind().await?)
    }

    #[tokio::test]
    async fn on_one_node_a_side_that_is_gone_has_not_finished() -> Result<()> {
        let key = || Seed::generate().public();
        let mut buf = [0u8; 8];
        let [mut one, mut two] = Line::near(key(), key(), key(), i64::MAX);
        one.send.write_all(b"half").await?;
        drop(one);
        assert_eq!((two.recv.read(&mut buf).await?, two.recv.read(&mut buf).await?), (4, 0));
        assert!(two.conn.cut());
        let [mut one, mut two] = Line::near(key(), key(), key(), i64::MAX);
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
        let dir = std::env::temp_dir().join(format!("currents-live-{}", nonce()));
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
            name: "x".into(), other: "bob".into(), keys: vec![Seed::generate().public()], lasts: false, puts: true, gets: true, since: 0,
            joined: false.into(), over: false.into(), sent: Flow::default(), received: Flow::default(), last: 0.into(), slot: Mutex::new(Some(slot)), stop: Arc::default(), until: i64::MAX.into(), held: None,
            conn: OnceLock::new(),
        }, false).ok().context("a place")?;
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
