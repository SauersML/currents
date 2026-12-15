//! The API answers while the store is busy (#159). The store is one connection behind one lock, which one caller can
//! hold for long; a call that waits for it on an async worker stops everything else on that worker, accepting and
//! answering requests included. Each test holds the lock itself and lets the node's store calls through one at a time,
//! and before each one a node with a single async worker must still answer requests that need no store.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use islandmail_core::keys::{fmt_key, Seed};
use islandmail_core::{b64u, now_millis, random_bytes, Member, MemberList, NodeEntry};
use serde_json::{json, Value};
use tokio::runtime::Runtime;
use tokio::sync::mpsc;

use crate::api::{router, serve, AppState};
use crate::config::Config;
use crate::node::{Caller, Node, Opts};
use crate::store::Store;
use crate::ui::client::{open_answer, seal_request};

/// How long an answer may take while the store is held (it is held until the answer comes, so a slow machine only makes
/// a test slower). A healthy one takes about a millisecond.
const LIMIT: Duration = Duration::from_secs(5);

/// One HTTP request on its own connection: status and body, or None without a whole answer within `limit`.
fn http(addr: SocketAddr, limit: Duration, method: &str, path: &str, auth: &str, body: &[u8]) -> Option<(u16, Vec<u8>)> {
    let mut c = TcpStream::connect(addr).ok()?;
    c.set_read_timeout(Some(limit)).unwrap();
    let head = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {auth}\r\nContent-Type: application/json\r\n\
                        Content-Length: {}\r\nConnection: close\r\n\r\n", body.len());
    c.write_all(&[head.as_bytes(), body].concat()).ok()?;
    let mut out = Vec::new();
    c.read_to_end(&mut out).ok()?;
    let split = out.windows(4).position(|w| w == b"\r\n\r\n")?;
    let status = std::str::from_utf8(&out[..split]).ok()?.split(' ').nth(1)?.parse().ok()?;
    Some((status, out.split_off(split + 4)))
}

fn dir() -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("islandmail-node-stall-{}", b64u(&random_bytes::<9>())));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Two nodes; a.alice and a.bob are pinned, and b.* is the second node's to certify.
fn trust(nodes: [&Seed; 2], agents: [&Seed; 2], ports: [u16; 2]) -> MemberList {
    let member = |name: &str, s: &Seed| Member { name: name.into(), sub: format!("agent:{name}"), key: fmt_key(&s.public()), aid: None, kel_sn: None };
    let entry = |name: &str, s: &Seed, port: u16| NodeEntry { name: name.into(), key: fmt_key(&s.public()),
        addrs: vec![format!("127.0.0.1:{port}")], names: vec![format!("{name}.")] };
    MemberList { v: 1, network: b64u(&random_bytes::<32>()), seq: 1, relays: vec![], network_bound_only: false, scoped: vec![],
                 members: vec![member("a.alice", agents[0]), member("a.bob", agents[1])],
                 nodes: vec![entry("a", nodes[0], ports[0]), entry("b", nodes[1], ports[1])] }
}

/// A node with one async worker serving the API, and a view of /ui opened for a.alice.
struct Rig {
    node: Arc<Node>,
    addr: SocketAddr,
    seeds: [Seed; 2],
    alice: Caller,
    view: String,
    seen: Mutex<Seen>,
    rt: Runtime,
}

#[derive(Default)]
struct Seen {
    stalls: Vec<String>,
    calls: usize,
    slowest: Duration,
}

impl Rig {
    fn new(node: Arc<Node>, seeds: [Seed; 2]) -> Rig {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let state = AppState { node: node.clone(), ui: Default::default(), streams: Default::default(), sockets: Default::default() };
        let alice = Caller { key: fmt_key(&seeds[0].public()), name: "a.alice".into(), sub: "agent:a.alice".into(), exp_ms: i64::MAX };
        let (view, _) = state.ui.open(alice.clone(), true);
        let l = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let addr = l.local_addr().unwrap();
        rt.spawn(serve(l, router(state), 64, std::future::pending()));
        Rig { node, addr, seeds, alice, view, seen: Default::default(), rt }
    }

    fn token(&self, agent: usize) -> String {
        let name = ["a.alice", "a.bob"][agent];
        islandmail_core::agent_token::mint(&self.seeds[agent], None, name, &format!("agent:{name}"), &self.node.seed.public(), now_millis(), 600)
    }

    /// A sealed /ui call: status and data.
    fn ui(&self, limit: Duration, path: &str, body: Option<Value>) -> Option<(u64, Vec<u8>)> {
        let call = seal_request(&self.view, now_millis(), &b64u(&random_bytes::<16>()), path, body);
        let (head, data) = open_answer(&self.view, &http(self.addr, limit, "POST", "/ui/api/x", "", &call)?.1)?;
        Some((head["s"].as_u64()?, data))
    }

    /// What must work while the store is held: a request that needs neither store nor session, one that checks its
    /// agent's standing, and a change of the trust list (which everything on the workers reads).
    fn probe(&self) -> Result<Duration, &'static str> {
        let began = Instant::now();
        http(self.addr, LIMIT, "GET", "/api/node", "", b"").filter(|r| r.0 == 200).ok_or("GET /api/node")?;
        self.ui(LIMIT, "/ui/api/me", None).filter(|r| r.0 == 200).ok_or("an open /ui view")?;
        while self.node.members.try_write().is_err() {
            if began.elapsed() > LIMIT { return Err("a change of the trust list") }
            std::thread::yield_now();
        }
        Ok(began.elapsed())
    }

    /// Runs `act` on its own thread while this one holds the store, and lets the store calls that follow through one at
    /// a time, probing the node before each.
    fn stepped<T: Send>(&self, what: &str, act: impl FnOnce() -> T + Send) -> T {
        let store = &self.node.store;
        std::thread::scope(|s| {
            let mut held = store.conn();
            let act = s.spawn(act);
            let mut calls = 0;
            loop {
                while store.lock_counts().0 == 0 && !act.is_finished() { std::thread::sleep(Duration::from_micros(200)); }
                if act.is_finished() { break }
                calls += 1;
                let probed = self.probe();
                let mut seen = self.seen.lock().unwrap();
                seen.calls += 1;
                match probed {
                    Ok(took) => seen.slowest = seen.slowest.max(took),
                    Err(e) => {
                        seen.stalls.push(format!("{what} (its store call {calls}): {e} got no answer in {LIMIT:?}"));
                        break;
                    }
                }
                let taken = store.lock_counts().1;
                drop(held);
                while store.lock_counts().1 == taken { std::thread::yield_now(); }
                held = store.conn();
            }
            drop(held);
            let out = act.join().unwrap();
            assert!(calls > 0, "{what} made no store call");
            out
        })
    }

    /// `stepped` for one API request of a.alice.
    fn api(&self, method: &str, path: &str, body: &[u8], want: u16) -> Value {
        let token = self.token(0);
        let (status, data) = self.stepped(&format!("{method} {path}"), || http(self.addr, LIMIT * 4, method, path, &token, body)).expect(path);
        assert_eq!(status, want, "{method} {path}: {}", String::from_utf8_lossy(&data));
        serde_json::from_slice(&data).unwrap_or_default()
    }

    fn ui_api(&self, path: &str, body: Option<Value>) {
        let (status, data) = self.stepped(path, || self.ui(LIMIT * 4, path, body)).expect(path);
        assert!((200..300).contains(&status), "{path}: {status} {}", String::from_utf8_lossy(&data));
    }

    fn finish(self, what: &str) {
        let Seen { stalls, calls, slowest } = self.seen.into_inner().unwrap();
        eprintln!("{what}: {calls} store calls held, slowest probe {slowest:?}, {} stalls", stalls.len());
        assert!(stalls.is_empty(), "the node stopped answering while the store was held:\n{}", stalls.join("\n"));
    }
}

/// a.alice's and a.bob's node, alone, with a few messages.
fn rig() -> Rig {
    let (nodes, seeds) = ([Seed::generate(), Seed::generate()], [Seed::generate(), Seed::generate()]);
    let list = trust([&nodes[0], &nodes[1]], [&seeds[0], &seeds[1]], [1, 2]);
    let node = node(&list, &nodes[0], &seeds, &dir()).0;
    // The other node's key, as a sync brings it: mail is not held up waiting for it.
    node.store.put_identity_kem(&nodes[1].kem_record(None), false).unwrap();
    Rig::new(node, seeds)
}

fn node(list: &MemberList, seed: &Seed, held: &[Seed; 2], dir: &std::path::Path) -> (Arc<Node>, mpsc::Receiver<islandmail_core::Envelope>) {
    let held = ["a.alice", "a.bob"].iter().map(|n| n.to_string()).zip(held.iter().cloned()).collect();
    let opts = Opts { public_url: "http://x".into(), identities: std::sync::RwLock::new(held), ..Default::default() };
    let store = Store::open(&dir.join("mail.sqlite")).unwrap();
    store.bind_roster(&seed.public(), list).unwrap();
    let (tx, rx) = mpsc::channel(32);
    (Arc::new(Node::new(store, list.clone(), seed.clone(), opts, tx)), rx)
}

#[test]
fn http_and_ui_calls_do_not_stop_the_api() {
    let r = rig();
    let post = |v: Value| r.api("POST", "/api/messages", v.to_string().as_bytes(), 201);
    let first = post(json!({ "to": "a.bob", "thread": "t", "text": "hello" }));
    let id = first["message"]["id"].as_str().unwrap().to_string();
    let file = r.api("POST", "/api/files?name=notes.txt", b"plain bytes", 201)["file"]["id"].as_str().unwrap().to_string();
    r.api("POST", "/api/room-ops", json!({ "op": "new", "name": "plan", "members": ["a.bob"] }).to_string().as_bytes(), 200);
    let sent = post(json!({ "room": "a.alice/plan", "text": "in the room", "files": [file] }));
    let file = sent["message"]["files"][0]["id"].as_str().unwrap().to_string();
    for path in ["/api/me", "/api/messages", "/api/messages?order=causal&thread=t", "/api/rooms", "/api/room?id=a.alice/plan", "/api/agents",
                 "/api/names", "/api/receipts", "/api/readers", "/api/ui-consent", "/api/invites/joined", &format!("/api/messages/{id}"),
                 &format!("/api/files/{file}")] {
        r.api("GET", path, b"", 200);
    }
    r.api("POST", "/api/room-read", json!({ "room": "a.alice/plan", "seq": 1 }).to_string().as_bytes(), 200);
    r.api("POST", "/api/receipts", br#"{"send": true}"#, 200);
    r.api("POST", "/api/ui-consent", br#"{"consent": true}"#, 200);
    r.api("POST", "/api/ui-sessions", b"{}", 201);
    // A stream never ends: its first event is enough.
    let token = r.token(0);
    r.stepped("GET /api/stream", || {
        let mut c = TcpStream::connect(r.addr).unwrap();
        write!(c, "GET /api/stream?after=0 HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\n\r\n").unwrap();
        let (mut got, mut buf) = (String::new(), [0u8; 4096]);
        while !got.contains("data: ") {
            let n = c.read(&mut buf).unwrap();
            assert!(n > 0, "the stream ended: {got}");
            got += &String::from_utf8_lossy(&buf[..n]);
        }
    });
    r.ui_api("/ui/api/rooms", None);
    r.ui_api("/ui/api/messages?room=a.alice/plan", None);
    r.ui_api("/ui/api/messages", Some(json!({ "room": "a.alice/plan", "text": "from the page" })));
    r.ui_api("/ui/api/read", Some(json!({ "room": "a.alice/plan", "seq": 1 })));
    r.ui_api("/ui/api/rooms/new", Some(json!({ "name": "second", "members": ["a.bob"] })));
    r.ui_api(&format!("/ui/api/files/{file}"), None);
    r.finish("HTTP and /ui");
}

/// A bare WebSocket client: text frames, masked with zeros.
struct Ws(TcpStream);

impl Ws {
    fn open(addr: SocketAddr, token: &str) -> Ws {
        let mut c = TcpStream::connect(addr).unwrap();
        c.set_read_timeout(Some(LIMIT * 4)).unwrap();
        write!(c, "GET /mcpl HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
                   Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: AAAAAAAAAAAAAAAAAAAAAA==\r\n\r\n").unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            let mut b = [0];
            c.read_exact(&mut b).unwrap();
            head.push(b[0]);
        }
        assert!(head.starts_with(b"HTTP/1.1 101"), "{}", String::from_utf8_lossy(&head));
        Ws(c)
    }

    fn send(&mut self, v: &Value) {
        let text = format!("{:130}", v.to_string()).into_bytes(); // over 125 bytes: one length format
        let frame = [&[0x81, 0x80 | 126][..], &(text.len() as u16).to_be_bytes(), &[0; 4], &text].concat();
        self.0.write_all(&frame).unwrap();
    }

    fn next(&mut self) -> Value {
        let mut head = [0; 2];
        self.0.read_exact(&mut head).unwrap();
        let mut len = [0; 8];
        let n = match head[1] { 126 => 2, 127 => 8, _ => 0 };
        self.0.read_exact(&mut len[8 - n..]).unwrap();
        let mut data = vec![0; if n == 0 { head[1] as usize } else { u64::from_be_bytes(len) as usize }];
        self.0.read_exact(&mut data).unwrap();
        assert_eq!(head[0], 0x81, "not a text frame: {}", String::from_utf8_lossy(&data));
        serde_json::from_slice(&data).unwrap()
    }

    /// Sends `v`, then a ping, and returns what came before the ping's answer.
    fn say(&mut self, v: Value) -> Vec<Value> {
        self.send(&v);
        self.send(&json!({ "jsonrpc": "2.0", "id": "last", "method": "ping" }));
        let mut out = vec![];
        loop {
            match self.next() {
                m if m["id"] == "last" => return out,
                m => out.push(m),
            }
        }
    }
}

/// A whole MCPL session of a.alice: sign-in, grant, every tool that reads or writes the store, pushes and their
/// acknowledgements, and rows that arrive while it is open.
#[test]
fn an_mcpl_session_does_not_stop_the_api() {
    let r = rig();
    let bob = Caller { key: fmt_key(&r.seeds[1].public()), name: "a.bob".into(), sub: "agent:a.bob".into(), exp_ms: i64::MAX };
    r.node.new_room(&r.alice, "plan", &["a.bob".into()], "", false).unwrap();
    r.node.store.cursor(&r.alice.key).unwrap(); // pushes start after what is here now
    let mail = r.node.post(&bob, &json!({ "to": "a.alice", "thread": "t", "text": "one" })).unwrap().row;
    let token = r.token(0);
    let mut ws = r.stepped("MCPL sign-in", || Ws::open(r.addr, &token));
    ws.say(json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "capabilities": { "experimental": { "mcpl": { "version": "0.5" } } } } }));
    ws.say(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    let seen = r.stepped("featureSets/update", || ws.say(json!({ "jsonrpc": "2.0", "id": 2, "method": "featureSets/update",
        "params": { "effectiveCapabilities": ["tools", "pushEvents", "channels"] } })));
    let accepted = |id: &Value| json!({ "jsonrpc": "2.0", "id": id, "result": { "accepted": true } });
    let of = |method: &str| seen.iter().find(|m| m["method"] == method).unwrap_or_else(|| panic!("no {method}: {seen:?}"))["id"].clone();
    let early = ws.say(accepted(&of("channels/register")));
    assert!(early.is_empty(), "one push at a time: {early:?}");
    r.stepped("a push acknowledged", || ws.say(accepted(&of("push/event"))));
    assert_eq!(r.node.store.cursor(&r.alice.key).unwrap(), mail.id, "the cursor moved");
    r.stepped("channels/open", || ws.say(json!({ "jsonrpc": "2.0", "id": 3, "method": "channels/open",
        "params": { "channelId": "room:a.alice/plan", "history": { "limit": 10 } } })));
    let incoming = r.stepped("a new row", || {
        r.node.room_send(&bob, "a.alice/plan", json!({ "text": "two" }), None).unwrap();
        ws.next()
    });
    assert_eq!(incoming["method"], "channels/incoming", "{incoming}");
    r.stepped("a channel message acknowledged", || ws.say(accepted(&incoming["id"])));
    let id = islandmail_core::short_id(&mail.env_id);
    let call = |ws: &mut Ws, name: &str, args: Value| {
        let out = r.stepped(&format!("tool {name}"), || ws.say(json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": { "name": name, "arguments": args } })));
        let answer = out.iter().find(|m| m["id"] == 4).expect(name);
        assert!(answer["result"]["isError"].is_null(), "{name}: {answer}");
    };
    for (name, args) in [("inbox", json!({})), ("thread", json!({ "thread": "t" })), ("threads", json!({})), ("who", json!({})),
                         ("search", json!({ "q": "two" })), ("get", json!({ "id": id })), ("rooms", json!({})),
                         ("ui_consent", json!({ "consent": false })), ("receipts", json!({ "send": true })), ("readers", json!({})),
                         ("send", json!({ "to": "a.bob", "thread": "t", "text": "four" })),
                         ("room_new", json!({ "name": "second", "members": ["a.bob"] })),
                         ("room_send", json!({ "room": "a.alice/plan", "text": "five" }))] {
        call(&mut ws, name, args);
    }
    r.stepped("channels/publish", || ws.say(json!({ "jsonrpc": "2.0", "id": 5, "method": "channels/publish",
        "params": { "channelId": "room:a.alice/plan", "content": [{ "type": "text", "text": "six" }] } })));
    r.finish("MCPL");
}

/// A change of trust, from the trust file or a peer, waits for the store with no lock that a request needs.
#[test]
fn a_trust_change_does_not_stop_the_api() {
    let r = rig();
    let list = |seq: u64| MemberList { seq, ..r.node.members.read().unwrap().clone() };
    let two = list(2);
    assert!(r.stepped("a new trust list", || r.node.reload_members(&two)).unwrap());
    let carol = islandmail_core::Cert::issue(&r.node.seed, None, "a.carol", &Seed::generate().public(), &islandmail_core::now_ts());
    assert!(r.stepped("a new certificate", || r.node.take_cert(&carol)).unwrap());
    let d = dir();
    let three = list(3);
    std::fs::write(d.join("members.json"), serde_json::to_vec(&three).unwrap()).unwrap();
    let cfg: Config = serde_json::from_value(json!({ "data_dir": d, "members_file": d.join("members.json"), "node_key_file": "unused" })).unwrap();
    let adopted = Arc::new(AtomicBool::new(false));
    r.stepped("the trust file's watcher", || {
        let told = adopted.clone();
        r.rt.spawn(crate::net::watch_trust_file(cfg, r.node.clone(), move || told.store(true, Ordering::SeqCst)));
        while !adopted.load(Ordering::SeqCst) { std::thread::sleep(Duration::from_millis(5)); }
    });
    assert_eq!(r.node.members.read().unwrap().seq, 3);
    r.finish("trust");
}

/// A first sync with a peer, from the keys and certificates to an attachment.
#[test]
fn a_sync_does_not_stop_the_api() {
    let (nodes, seeds) = ([Seed::generate(), Seed::generate()], [Seed::generate(), Seed::generate()]);
    let port = || std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let ports = [port(), port()];
    let list = trust([&nodes[0], &nodes[1]], [&seeds[0], &seeds[1]], ports);
    let dirs = [dir(), dir()];
    let cfg = |i: usize| -> Config { serde_json::from_value(json!({ "data_dir": dirs[i], "members_file": dirs[i].join("none.json"),
        "node_key_file": "unused", "sync_secs": 1, "iroh_port": ports[i] })).unwrap() };
    // The peer, on a runtime of its own, holds a.bob's mail with an attachment.
    let (peer, out) = node(&list, &nodes[1], &seeds, &dirs[1]);
    peer.store.put_identity_kem(&nodes[0].kem_record(None), false).unwrap();
    let bob = Caller { key: fmt_key(&seeds[1].public()), name: "a.bob".into(), sub: "agent:a.bob".into(), exp_ms: i64::MAX };
    let file = peer.upload(&bob, "notes.txt", "text/plain", b"plain bytes").unwrap()["id"].clone();
    let mail = peer.post(&bob, &json!({ "to": "a.alice", "thread": "t", "text": "with a file", "files": [file] })).unwrap().row;
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let peer_net = rt.block_on(crate::net::start(&cfg(1), peer.clone(), out)).unwrap();

    let (node, out) = node(&list, &nodes[0], &seeds, &dirs[0]);
    let r = Rig::new(node.clone(), seeds);
    let net = r.stepped("a sync", || {
        let net = r.rt.block_on(crate::net::start(&cfg(0), node.clone(), out)).unwrap();
        while !node.synced.lock().unwrap().contains_key(&nodes[1].public()) { std::thread::sleep(Duration::from_millis(5)); }
        net
    });
    assert!(node.store.has(&mail.env_id).unwrap(), "the mail came");
    let blob = mail.to_message()["files"][0]["id"].as_str().unwrap().to_string();
    assert!(node.store.get_blob(&blob).unwrap().is_some(), "and its attachment");
    r.rt.block_on(net.shutdown()).unwrap();
    rt.block_on(peer_net.shutdown()).unwrap();
    r.finish("sync");
}
