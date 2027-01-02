//! Loopback HTTP API for Currents and streams.

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{FromRequestParts, RawQuery, State};
use axum::http::{header, request::Parts, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

use crate::mcpl;
use crate::node::{ApiError, Caller, Node};
use crate::questions::Side;
use crate::store::{in_lane, Lane, Query, MAX_TEXT};
use crate::waits;

const HEARTBEAT_MS: u64 = 25_000;
/// The longest a list request waits for new mail (`wait=`), under clients' usual 30 s HTTP timeouts.
const MAX_LIST_WAIT_S: i64 = 25;
const MAX_STREAMS_PER_SUB: usize = 4;
const MAX_STREAMS: usize = 200;

#[derive(Clone)]
pub struct AppState {
    pub node: Arc<Node>,
    pub ui: Arc<crate::ui::Sessions>,
    pub streams: Arc<Mutex<HashMap<String, usize>>>,
    pub sockets: Arc<mcpl::Sockets>,
    /// Where clients reach this node: `api_listen`, and what its owner names in `api_also`.
    pub addresses: Arc<Vec<std::net::SocketAddr>>,
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut said = json!({ "error": self.message });
        if let Some(Value::Object(held)) = self.held.map(|h| *h) { said.as_object_mut().into_iter().for_each(|s| s.extend(held.clone())); }
        let mut r = json_resp(said, self.status);
        if let Some(s) = self.retry_after {
            r.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from(s));
        }
        r
    }
}

pub fn json_resp(v: Value, status: u16) -> Response {
    let mut r = (StatusCode::from_u16(status).unwrap_or(StatusCode::OK), v.to_string()).into_response();
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json; charset=utf-8"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/node", get(node_info))
        .route("/api/me", get(me))
        .route("/api/again", get(|s: State<AppState>, who: Caller| async move {
            let all = blocking(&s.node, move |n| -> Result<Value, ApiError> {
                let again: Vec<Value> = n.again(&who)?.into_iter().map(|a| json!({ "current": a.current, "what": a.what, "does": a.does })).collect();
                Ok(json!({ "again": again, "given_up": n.kel_view().of(&who.name).is_some_and(crate::late::given_up) }))
            }).await?;
            Ok::<_, ApiError>(json_resp(all, 200))
        }))
        .route("/api/check", get(|s: State<AppState>, _who: Caller| async move { json_resp(crate::net::check(&s.node).await, 200) }))
        .route("/api/sync", axum::routing::post(|s: State<AppState>, _who: Caller, b: Bytes| async move {
            let v = serde_json::from_slice::<Value>(&b).unwrap_or_default();
            let (secs, tell) = (v["secs"].as_u64().unwrap_or(5), v["tell"].as_bool().unwrap_or(true));
            json_resp(crate::net::sync_now(&s.node, Duration::from_secs(secs.min(60)), tell, v["since"].as_i64()).await, 200)
        }))
        .route("/api/agents", get(agents).post(certify))
        .route("/api/revocations", axum::routing::post(revoke))
        .route("/api/kel", get(kel_get).post(kel_post))
        .route("/api/kel/vouches", axum::routing::post(kel_vouch))
        .route("/api/invites", axum::routing::post(|s: State<AppState>, h: HeaderMap, b: Bytes| owner_step(s, h, b, crate::invite::invite)))
        .route("/api/exchange", axum::routing::post(exchange))
        .route("/api/joins", axum::routing::post(join))
        .route("/api/invites/joined", get(joined).post(joined_seen))
        .route("/api/invites/open", axum::routing::post(|s: State<AppState>, h: HeaderMap, b: Bytes| owner_step(s, h, b, crate::invite::open_invites)))
        .route("/api/invites/widen", axum::routing::post(|s: State<AppState>, h: HeaderMap, b: Bytes| owner_step(s, h, b, crate::invite::widen)))
        .route("/api/invites/revoke", axum::routing::post(|s: State<AppState>, h: HeaderMap, b: Bytes| owner_step(s, h, b, crate::invite::revoke)))
        .route("/api/names/remove", axum::routing::post(|s: State<AppState>, h: HeaderMap, b: Bytes| owner_step(s, h, b, crate::take_off::take_off)))
        .route("/api/names/keep", axum::routing::post(|s: State<AppState>, h: HeaderMap, b: Bytes| owner_step(s, h, b, crate::take_off::keep)))
        .route("/api/accepts", axum::routing::post(|s: State<AppState>, h: HeaderMap, b: Bytes| owner_step(s, h, b, crate::invite::accept)))
        .route("/api/stop", axum::routing::post(|s: State<AppState>, h: HeaderMap, b: Bytes| owner_step(s, h, b, crate::invite::stop)))
        .route("/api/people", get(people).post(people_act))
        .route("/api/messages", get(list).post(post))
        .route("/api/messages/{id}", get(one))
        .route("/api/search", get(search))
        .route("/api/questions", get(questions))
        .route("/api/reactions", axum::routing::post(react))
        .route("/api/currents", get(|s: State<AppState>, w: Caller| currents(s, w, "currents")))
        .route("/api/current", get(|s: State<AppState>, w: Caller, q: RawQuery| current(s, w, q, "current")))
        .route("/api/current-ops", axum::routing::post(current_ops))
        .route("/api/one-computer", axum::routing::post(one_computer))
        .route("/api/current-read", axum::routing::post(current_read))
        // The same under the names from before Currents had this one: clients of every age use them.
        .route("/api/rooms", get(|s: State<AppState>, w: Caller| currents(s, w, "rooms")))
        .route("/api/room", get(|s: State<AppState>, w: Caller, q: RawQuery| current(s, w, q, "room")))
        .route("/api/room-ops", axum::routing::post(current_ops))
        .route("/api/room-read", axum::routing::post(current_read))
        .route("/api/ui-consent", get(ui_consents).post(ui_consent))
        .route("/api/receipts", get(receipts_setting).post(set_receipts))
        .route("/api/wake", axum::routing::post(wake))
        .route("/api/rules", get(rules).post(set_rules))
        .route("/api/guard", get(guard))
        .route("/api/storage", get(storage).post(set_storage))
        .route("/api/readers", get(readers))
        .route("/api/welcome", get(welcome))
        .route("/api/ui-sessions", axum::routing::post(ui_session))
        .route("/ui", get(crate::ui::page))
        .route("/ui/api/x", axum::routing::post(|s: State<AppState>, b: Body| crate::ui::exchange(s.0, b, true)))
        .route("/api/names", get(names))
        .route("/api/stream", get(stream))
        .route(
            "/api/files",
            axum::routing::post(upload).layer(axum::extract::DefaultBodyLimit::max(crate::node::MAX_FILE + 1)),
        )
        .route("/api/files/{id}", get(download))
        .route("/api/files/{id}/name", get(own_file_name))
        .route("/mcpl", get(mcpl::handler))
        .route("/api/live", get(crate::live::list))
        .route("/api/live/open", get(crate::live::open).post(crate::live::open_held))
        .route("/api/live/join", get(crate::live::join).post(crate::live::join_held))
        .route("/api/live/write", axum::routing::post(crate::live::write))
        .route("/api/live/read", get(crate::live::read))
        .route("/api/live/close", axum::routing::post(crate::live::close))
        .route("/api/live/mcpl", get(crate::live::friend::handler))
        .fallback(|| async { ApiError::new(404, "no such endpoint") })
        .with_state(state)
}

/// The read-only /ui alone, for `ui_listen` (a tunnel may forward to it): the page and its sealed read calls, no /api.
/// Its requests come with whatever Host the tunnel sends, so there is no Host check: every call is sealed (see `ui`).
pub fn ui_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(crate::ui::page))
        .route("/ui", get(crate::ui::page))
        .route("/ui/api/x", axum::routing::post(|s: State<AppState>, b: Body| crate::ui::exchange(s.0, b, false)))
        .fallback(|| async { ApiError::new(404, "no such endpoint") })
        .with_state(state)
}

/// The Host header values this node answers to: the loopback names with the API's port (and the listen address as
/// written). A page whose own name a DNS rebinding pointed at 127.0.0.1 sends that name, so it reads nothing.
pub fn allowed_hosts(listen: std::net::SocketAddr) -> Vec<String> {
    let port = listen.port();
    let mut out: Vec<String> = ["127.0.0.1", "localhost", "[::1]"].iter().map(|h| format!("{h}:{port}")).collect();
    out.push(listen.to_string());
    if port == 80 {
        out.extend(["127.0.0.1", "localhost", "[::1]"].map(String::from));
    }
    out.sort();
    out.dedup();
    out
}

/// Whether a request's Host is one of `allowed` (exactly, ignoring case). A request without one is refused.
pub fn host_allowed(headers: &HeaderMap, allowed: &[String]) -> bool {
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("").trim().to_ascii_lowercase();
    !host.is_empty() && allowed.contains(&host)
}

/// Whether a request that may change something was sent by a page of another origin: browsers name it in every POST and
/// WebSocket, and programs name none. What such a page may read is settled by its missing token and by `host_allowed`.
fn from_another_page(req: &axum::extract::Request) -> bool {
    let word = |k: header::HeaderName| req.headers().get(k).map(|v| v.to_str().unwrap_or("?").to_ascii_lowercase());
    let socket = req.headers().contains_key(header::UPGRADE);
    if !socket && (req.method() == axum::http::Method::GET || req.method() == axum::http::Method::HEAD) { return false }
    let own = word(header::HOST).map(|h| format!("http://{h}"));
    // A program may name an origin of its own making for a WebSocket; a page's is one of these.
    let page = |o: &str| o == "null" || ["http:", "https:", "file:"].iter().any(|s| o.starts_with(s));
    word(header::ORIGIN).is_some_and(|o| Some(&o) != own.as_ref() && (!socket || page(&o)))
}

pub fn guarded(app: Router, allowed: Vec<String>) -> Router {
    let allowed = Arc::new(allowed);
    app.layer(axum::middleware::from_fn(move |req: axum::extract::Request, next: axum::middleware::Next| {
        let allowed = allowed.clone();
        async move {
            if from_another_page(&req) {
                ApiError::new(403, "this node takes nothing from a page of another origin").into_response()
            } else if host_allowed(req.headers(), &allowed) {
                next.run(req).await
            } else {
                ApiError::new(403, format!("this node answers requests for Host {} only",
                                           allowed.join(", "))).into_response()
            }
        }
    }))
}

/// Time a client has to send each request's headers (and an idle keep-alive connection its next request): a
/// slowloris connection that trickles bytes is closed after this.
pub const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(10);

/// How many API connections may be open at once, given the open-file limit: room for the store, the trust file,
/// QUIC sockets and key files besides them, so idle connections cannot starve those.
pub fn max_connections(open_files: u64) -> usize {
    open_files.saturating_sub(128).clamp(16, 1024) as usize
}

/// How long a closing connection keeps reading what the client still sends (see `Slot::poll_shutdown`).
const LINGER: Duration = Duration::from_secs(2);

/// An accepted connection, holding one of `serve`'s slots until it closes (an upgraded WebSocket included).
struct Slot {
    tcp: tokio::net::TcpStream,
    _permit: tokio::sync::OwnedSemaphorePermit,
    linger: Option<std::pin::Pin<Box<tokio::time::Sleep>>>,
}

impl tokio::io::AsyncRead for Slot {
    fn poll_read(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>, buf: &mut tokio::io::ReadBuf<'_>)
        -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.tcp).poll_read(cx, buf)
    }
}

impl tokio::io::AsyncWrite for Slot {
    fn poll_write(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>, buf: &[u8])
        -> std::task::Poll<std::io::Result<usize>> {
        std::pin::Pin::new(&mut self.tcp).poll_write(cx, buf)
    }
    fn poll_write_vectored(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>, bufs: &[std::io::IoSlice<'_>])
        -> std::task::Poll<std::io::Result<usize>> {
        std::pin::Pin::new(&mut self.tcp).poll_write_vectored(cx, bufs)
    }
    fn is_write_vectored(&self) -> bool {
        self.tcp.is_write_vectored()
    }
    fn poll_flush(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.tcp).poll_flush(cx)
    }
    /// A lingering close. A handler that refuses a request from its headers (401, 403) answers before the body has
    /// arrived, and hyper then closes without reading it. Closing a socket with unread data sends a reset, and on
    /// Windows a reset throws away the answer the client has not read yet (WinError 10053). So after the answer and
    /// our FIN, read and drop whatever the client still sends until it closes, for at most LINGER.
    fn poll_shutdown(self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<std::io::Result<()>> {
        use std::future::Future;
        use std::task::Poll;
        let this = self.get_mut();
        if this.linger.is_none() {
            std::task::ready!(std::pin::Pin::new(&mut this.tcp).poll_shutdown(cx))?;
            this.linger = Some(Box::pin(tokio::time::sleep(LINGER)));
        }
        let mut scratch = [0u8; 4096];
        loop {
            if this.linger.as_mut().expect("set above").as_mut().poll(cx).is_ready() {
                return Poll::Ready(Ok(()));
            }
            let mut buf = tokio::io::ReadBuf::new(&mut scratch);
            match tokio::io::AsyncRead::poll_read(std::pin::Pin::new(&mut this.tcp), cx, &mut buf) {
                Poll::Ready(Ok(())) if !buf.filled().is_empty() => continue,
                Poll::Ready(_) => return Poll::Ready(Ok(())), // the client closed (or reset): done
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

/// Serves the API: at most `cap` connections at once (a slot is taken before accept, so more wait in the listen
/// backlog and hold no file descriptor here), each request's headers within HEADER_READ_TIMEOUT. Streams, uploads
/// and WebSockets run as long as they need. Returns when `shutdown` resolves.
pub async fn serve(listener: tokio::net::TcpListener, app: Router, cap: usize, shutdown: impl std::future::Future<Output = ()>) {
    let slots = Arc::new(tokio::sync::Semaphore::new(cap));
    tokio::pin!(shutdown);
    loop {
        let permit = tokio::select! {
            p = slots.clone().acquire_owned() => p.expect("the semaphore is never closed"),
            _ = &mut shutdown => return,
        };
        let tcp = tokio::select! {
            r = listener.accept() => match r {
                Ok((tcp, _)) => tcp,
                Err(e) => {
                    // EMFILE and the like: back off instead of spinning.
                    tracing::warn!("API accept failed: {e}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            },
            _ = &mut shutdown => return,
        };
        let _ = tcp.set_nodelay(true);
        let io = hyper_util::rt::TokioIo::new(Slot { tcp, _permit: permit, linger: None });
        let svc = hyper_util::service::TowerToHyperService::new(app.clone());
        tokio::spawn(async move {
            let mut b = hyper::server::conn::http1::Builder::new();
            b.timer(hyper_util::rt::TokioTimer::new()).header_read_timeout(HEADER_READ_TIMEOUT);
            if let Err(e) = b.serve_connection(io, svc).with_upgrades().await {
                tracing::debug!("API connection: {e}");
            }
        });
    }
}

pub fn bearer(headers: &HeaderMap) -> Option<String> {
    let v = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let t = v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")).unwrap_or(v);
    Some(t.trim().to_string())
}

/// With no room to write: that nothing came of this request.
fn undone(mut e: ApiError, path: &str) -> ApiError {
    if e.is_no_room() {
        e.message.push_str(if path == "/api/messages" { ". This was not sent: send it again then" } else { ". This was not done: do it again then" });
    }
    e
}

impl FromRequestParts<AppState> for Caller {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let token = bearer(&parts.headers).ok_or_else(|| ApiError::new(401, "sign in first"))?;
        // verify records the token's use in the store (a synced write behind the store's one lock): off the async
        // workers, so requests waiting on that lock never leave the runtime without a thread to accept or answer.
        let reads = parts.method.is_safe();
        blocking(&state.node, move |n| n.verify_for(&token, reads)).await.map_err(|e| if reads { e } else { undone(e, parts.uri.path()) })
    }
}

pub fn params(raw: &Option<String>) -> HashMap<String, String> {
    let mut m = HashMap::new();
    if let Some(q) = raw {
        for (k, v) in url::form_urlencoded::parse(q.as_bytes()) {
            m.entry(k.into_owned()).or_insert_with(|| v.into_owned());
        }
    }
    m
}

fn int_param(p: &HashMap<String, String>, name: &str) -> Result<Option<i64>, ApiError> {
    let Some(v) = p.get(name) else { return Ok(None) };
    let v = v.trim();
    if v.is_empty() {
        return Ok(Some(0));
    }
    match v.parse::<f64>() {
        Ok(f) if f >= 0.0 && f.fract() == 0.0 && f <= 9_007_199_254_740_991.0 => Ok(Some(f as i64)),
        _ => Err(ApiError::new(400, format!("{name} must be a whole number"))),
    }
}

pub fn query_from(p: &HashMap<String, String>) -> Result<Query, ApiError> {
    let to_me = match p.get("to_me").map(String::as_str) {
        None | Some("0") => false,
        Some("1") => true,
        _ => return Err(ApiError::new(400, "to_me must be 0 or 1")),
    };
    Ok(Query {
        to_me,
        after: int_param(p, "after")?,
        before: int_param(p, "before")?,
        latest: int_param(p, "latest")?,
        limit: int_param(p, "limit")?,
        thread: p.get("thread").cloned(),
        from: p.get("from").cloned(),
        to: p.get("to").cloned(),
        q: p.get("q").cloned(),
        ..Default::default()
    })
}

/// Public facts a client needs before it can sign in: the node key (an agent token's aud) and which tokens it takes.
/// With `?nonce=` (16-128 base64url characters) the node also proves it holds that key: `proof` is its signature over
/// `currents_core::statement(NODE_PROOF)` over NONCE and TS for its network (`bound`), and, until the trust file
/// says `network_bound_only`, in the v1 form too (`sig`), so a process that took the port while the node was down
/// cannot pass for it. A client puts the address it asks at into the nonce (`for_another_address`).
async fn node_info(State(s): State<AppState>, RawQuery(raw): RawQuery) -> Response {
    let nonce = params(&raw).remove("nonce");
    if nonce.as_ref().is_some_and(|n| !(16..=128).contains(&n.len()) || !n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')) {
        return ApiError::new(400, "nonce must be 16-128 base64url characters").into_response();
    }
    if let Some(e) = nonce.as_ref().and_then(|n| for_another_address(n, &s.addresses)) {
        return e.into_response();
    }
    let no_room = match s.node.store.no_room_since() {
        Some(t) => blocking(&s.node, |n| Ok(n.store.look_for_room())).await.unwrap_or(Some(t)),
        None => None,
    };
    let members = s.node.members.read().unwrap();
    let mut info = json!({ "node": currents_core::keys::fmt_key(&s.node.seed.public()), "network": members.network, "network_id": currents_core::b64u(&members.topic()),
                // The client protocol (unchanged by envelope v2, which clients never handle).
                "envelope_version": 1,
                "versions": currents_core::versions::report(), "build": env!("CARGO_PKG_VERSION"),
                "encryption_key": s.node.encryption_key_in_use(),
                "members_seq": members.seq, "auth": ["agent-token"],
                // No other node on the trust file: these agents write to each other on this computer only.
                "this_computer_only": members.nodes.len() < 2,
                "stood_still": s.node.stood_still(),
                // A change of the trust file waits until another program is done with it.
                "trust_held": s.node.trust_held.load(std::sync::atomic::Ordering::Relaxed) > 0,
                // Since when nothing can be written here, as on a full disk.
                "no_room_since": no_room.map(currents_core::ts_from_millis),
                "names": members.node_by_key(&s.node.seed.public()).map(|n| n.names.clone()).unwrap_or_default(),
                "agent_token": { "format": "PASETO v4.public", "implicit_assertion": currents_core::wire::AGENT_TOKEN,
                                 "max_lifetime_s": currents_core::agent_token::MAX_LIFETIME_S } });
    if let Some(n) = nonce {
        let ts = currents_core::now_ts();
        let sign = |net: Option<&str>| currents_core::b64u(&s.node.seed.sign(&currents_core::statement(NODE_PROOF, net, &[&n, &ts])));
        info["proof"] = json!({ "ts": ts, "bound": sign(Some(&members.network)) });
        if !members.network_bound_only {
            info["proof"]["sig"] = sign(None).into();
        }
    }
    json_resp(info, 200)
}

/// Why a nonce is not signed: it names an address that is none of `own`. The client writes `RANDOM-ADDRESS-` and the
/// base64url of `IP:PORT`, and checks the signature over all of it. So a program at another address, such as this node's
/// port of before, cannot pass this node's proof on as its own. A nonce without an address, as clients before 0.5.4
/// send, is signed.
fn for_another_address(nonce: &str, own: &[std::net::SocketAddr]) -> Option<ApiError> {
    let (_, at) = nonce.split_once("-ADDRESS-")?;
    let at = currents_core::b64u_decode(at).and_then(|b| String::from_utf8(b).ok()?.parse::<std::net::SocketAddr>().ok());
    let Some(at) = at else { return Some(ApiError::new(400, "the nonce names no address")) };
    let place = |a: &std::net::SocketAddr| (a.ip().to_canonical(), a.port());
    (!own.iter().any(|a| place(a) == place(&at))).then(|| ApiError::new(403, format!("{at} is not an address of this node")))
}

/// The domain of what a node signs to show a client it holds its key (GET /api/node?nonce=).
pub const NODE_PROOF: &str = currents_core::wire::NODE_PROOF;

/// Runs F, which somebody waits for, off the async workers: its reads come before those of the background (`Lane`).
pub async fn blocking<T: Send + 'static>(node: &Arc<Node>, f: impl FnOnce(&Node) -> Result<T, ApiError> + Send + 'static)
                                        -> Result<T, ApiError> {
    let node = node.clone();
    tokio::task::spawn_blocking(move || {
        let done = in_lane(Lane::Request, || f(&node));
        if let Err(e) = &done { if e.is_no_room() { node.store.note_no_room(&anyhow::anyhow!("a request")); } }
        done
    }).await.map_err(|e| ApiError::from(anyhow::anyhow!(e)))?
}

pub fn parse_json(body: &[u8]) -> Result<Value, ApiError> {
    serde_json::from_slice(body).map_err(|_| ApiError::new(400, "body is not valid JSON"))
}

/// A JSON object body of at most `max` bytes, sent as JSON (no simple cross-site form posts).
fn json_object(headers: &HeaderMap, body: &[u8], max: usize) -> Result<Value, ApiError> {
    let ct = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_lowercase();
    if !ct.starts_with("application/json") {
        return Err(ApiError::new(415, "send Content-Type: application/json"));
    }
    if body.len() > max {
        return Err(ApiError::new(413, format!("body is over {max} bytes")));
    }
    Some(parse_json(body)?).filter(|v| v.is_object()).ok_or_else(|| ApiError::new(400, "body must be a JSON object"))
}

/// The unauthenticated POSTs also take a loopback Host only (no DNS rebinding).
fn local_json(headers: &HeaderMap, body: &Bytes) -> Result<Value, ApiError> {
    loopback_host(headers)?;
    json_object(headers, body, 16 * 1024)
}

fn loopback_host(headers: &HeaderMap) -> Result<(), ApiError> {
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
    let bare = host.rsplit_once(':').filter(|(_, p)| p.bytes().all(|b| b.is_ascii_digit())).map_or(host, |(h, _)| h);
    let ip = match bare.strip_prefix('[').and_then(|b| b.strip_suffix(']')) {
        Some(v6) => v6.parse().ok().map(std::net::IpAddr::V6),
        None => bare.parse().ok().map(std::net::IpAddr::V4),
    };
    if !bare.eq_ignore_ascii_case("localhost") && !ip.is_some_and(|ip| ip.is_loopback()) {
        return Err(ApiError::new(403, "this endpoint answers loopback requests only"));
    }
    Ok(())
}

/// POST /api/agents {name, key, ts, sig}: certify an agent of this host (proof of key; no token, since the agent
/// has no certificate yet). 201 new, 200 already certified with this key.
async fn certify(State(s): State<AppState>, headers: HeaderMap, body: Bytes) -> Result<Response, ApiError> {
    let v = local_json(&headers, &body)?;
    let (status, out) = blocking(&s.node, move |n| n.certify(&v)).await?;
    Ok(json_resp(out, status))
}

/// GET /api/agents: every agent this host accepts now, with its homes.
async fn agents(State(s): State<AppState>, _: Caller) -> Result<Response, ApiError> {
    let list = s.node.members.read().unwrap().clone();
    let out: Vec<Value> = s.node.agents().iter().map(|a| json!({
        "name": a.name, "sub": a.sub, "key": currents_core::keys::fmt_key(&a.key), "pinned": a.pinned,
        "homes": a.homes.iter().map(|h| list.node_by_key(h).map_or_else(|| currents_core::keys::fmt_key(h), |n| n.name.clone()))
            .collect::<Vec<_>>(),
    })).collect();
    Ok(json_resp(json!({ "agents": out }), 200))
}

/// POST /api/revocations {name, ts, sig}, signed with the node key (`currents-node revoke`). `current` in the answer:
/// the key the name goes on with, if any.
async fn revoke(State(s): State<AppState>, headers: HeaderMap, body: Bytes) -> Result<Response, ApiError> {
    let v = local_json(&headers, &body)?;
    let out = blocking(&s.node, move |n| {
        let revoked = n.revoke(&v)?;
        Ok(json!({ "revoked": revoked, "current": n.certified_now(v["name"].as_str().unwrap_or(""))? }))
    }).await?;
    Ok(json_resp(out, 200))
}

/// POST /api/kel {objects: [base64url]}: key event log objects for this node to take and pass on (they carry their own
/// signatures; loopback Host only, like the other unauthenticated POSTs).
async fn kel_post(State(s): State<AppState>, headers: HeaderMap, body: Bytes) -> Result<Response, ApiError> {
    loopback_host(&headers)?;
    let v = json_object(&headers, &body, 2 << 20)?;
    let out = blocking(&s.node, move |n| n.kel_submit(&v).map_err(|e| ApiError::new(400, format!("{e:#}")))).await?;
    Ok(json_resp(out, 200))
}

/// POST /api/kel/vouches {event, ts, sig}: the operator of a witness node vouches for a recovery (signed with the
/// node key over the event's digest: currents.py identity vouch --config CONFIG).
async fn kel_vouch(State(s): State<AppState>, headers: HeaderMap, body: Bytes) -> Result<Response, ApiError> {
    loopback_host(&headers)?;
    let v = json_object(&headers, &body, 64 << 10)?;
    let raw = v["event"].as_str().and_then(currents_core::b64u_decode)
        .ok_or_else(|| ApiError::new(400, "expected {\"event\": base64url, \"ts\", \"sig\"}"))?;
    let digest = currents_core::kel::Event::decode(&raw).map(|e| currents_core::b64u(&e.digest()))
        .map_err(|e| ApiError::new(400, format!("{e:#}")))?;
    crate::invite::operator(&s.node, &v, "vouch", &digest)?;
    let out = blocking(&s.node, move |n| n.kel_vouch(&raw).map_err(|e| ApiError::new(409, format!("{e:#}")))).await?;
    Ok(json_resp(out, 200))
}

/// GET /api/kel?name=NAME: the key event log this node accepts for NAME (its state and objects); 404 if none. `joins`: whether NAME has
/// joins to look at (GET /api/invites/joined). Its client asks for its log with every command, and for those only then.
async fn kel_get(State(s): State<AppState>, headers: HeaderMap, RawQuery(raw): RawQuery) -> Result<Response, ApiError> {
    loopback_host(&headers)?;
    let q = raw.unwrap_or_default();
    let name = url::form_urlencoded::parse(q.as_bytes()).find(|(k, _)| k == "name").map(|(_, v)| v.into_owned())
        .ok_or_else(|| ApiError::new(400, "GET /api/kel?name=NAME"))?;
    let info = move |n: &Node| -> Result<Option<Value>, ApiError> {
        let Some(mut v) = n.kel_info(&name)? else { return Ok(None) };
        v["joins"] = json!(crate::invite::has_joined(n, &name)?);
        Ok(Some(v))
    };
    match blocking(&s.node, info).await? {
        Some(v) => Ok(json_resp(v, 200)),
        None => Err(ApiError::new(404, "no key event log for that name here")),
    }
}

/// POST /api/invites, /api/joins, /api/accepts: host-owner steps signed with the node key (see invite.rs).
async fn owner_step(State(s): State<AppState>, headers: HeaderMap, body: Bytes,
                    step: fn(&Node, &Value) -> Result<Value, ApiError>) -> Result<Response, ApiError> {
    let v = local_json(&headers, &body)?;
    Ok(json_resp(blocking(&s.node, move |n| step(n, &v)).await?, 200))
}

// A signed file can be larger than an invite. Keep the ordinary 2 MiB axum limit.
async fn exchange(State(s): State<AppState>, headers: HeaderMap, body: Bytes) -> Result<Response, ApiError> {
    loopback_host(&headers)?;
    let v = json_object(&headers, &body, 2 << 20)?;
    Ok(json_resp(blocking(&s.node, move |n| crate::exchange::step(n, &v)).await?, 200))
}

/// POST /api/joins {invite, ts, sig, wait_s?, turn_s?}: check the invite, present this node to the inviting node (up to
/// wait_s, default 60, to reach it, and up to turn_s, at least wait_s, until it answers), and trust it unless it refused. Unreachable: the answer carries the reply for `accept` instead.
async fn join(State(s): State<AppState>, headers: HeaderMap, body: Bytes) -> Result<Response, ApiError> {
    let v = local_json(&headers, &body)?;
    let secs = |k: &str, max| Duration::from_secs(v.get(k).and_then(|x| x.as_u64()).unwrap_or(60).clamp(1, max));
    // A client from before v0.5.4 names no turn_s, and hangs up soon after wait_s.
    let (wait, turn) = (secs("wait_s", 120), if v.get("turn_s").is_some() { secs("turn_s", 600) } else { Duration::ZERO });
    let asked = v.clone();
    if let Some(done) = blocking(&s.node, move |n| crate::invite::joined_already(n, &asked)).await? {
        // Used before, and since then perhaps put out: only the inviting node knows.
        if crate::net::put_out_by(&s.node, done["inviter"]["key"].as_str().unwrap_or("")).await { return Err(crate::invite::put_out()); }
        return Ok(json_resp(done, 200));
    }
    let plan = blocking(&s.node, move |n| crate::invite::join_prepare(n, &v)).await?;
    let outcome = crate::net::dial_join(&s.node, &plan.inv.node, &plan.reply, wait, turn).await;
    Ok(json_resp(blocking(&s.node, move |n| crate::invite::join_finish(n, plan, outcome)).await?, 200))
}

async fn joined(State(s): State<AppState>, who: Caller) -> Result<Response, ApiError> {
    Ok(json_resp(blocking(&s.node, move |n| crate::invite::joined_for(n, &who.name)).await?, 200))
}

async fn joined_seen(State(s): State<AppState>, who: Caller, body: Bytes) -> Result<Response, ApiError> {
    let v: Value = serde_json::from_slice(&body).map_err(|_| ApiError::new(400, "body must be JSON {nonce}"))?;
    Ok(json_resp(blocking(&s.node, move |n| crate::invite::joined_seen(n, &who.name, v["nonce"].as_str().unwrap_or(""))).await?, 200))
}

async fn me(State(s): State<AppState>, who: Caller) -> Result<Response, ApiError> {
    let (island, seq) = { let m = s.node.members.read().unwrap(); (m.network.clone(), m.seq) };
    let last = blocking(&s.node, |n| Ok(n.store.last_id()?)).await?;
    let no_relay = s.node.dialer.lock().unwrap().as_ref().is_some_and(|d| d.reaches_no_relay());
    let (closed, unsaid) = s.node.computers_without(&who.name);
    Ok(json_resp(json!({ "name": who.name, "no_relay": no_relay, "not_let_in": closed, "unsaid": unsaid, "sub": who.sub, "island": island, "last_seq": last,
                         "node": currents_core::keys::fmt_key(&s.node.seed.public()), "members_seq": seq,
                         "unsynced": s.node.lost_peers(std::time::Instant::now()) }), 200))
}

async fn list(State(s): State<AppState>, who: Caller, RawQuery(raw): RawQuery) -> Result<Response, ApiError> {
    let p = params(&raw);
    let mut q = query_from(&p)?;
    // seen=1: the caller shows these messages to its agent (currents read): its read receipts go out. Other lists
    // (pollers, pushers, `sent`) send none.
    let seen = p.get("seen").map(String::as_str) == Some("1");
    // wait=N (at most MAX_LIST_WAIT_S): a poll that finds nothing waits up to N s for a new row it may see, instead of
    // the caller polling again.
    let wait = Duration::from_secs(int_param(&p, "wait")?.unwrap_or(0).clamp(0, MAX_LIST_WAIT_S) as u64);
    let causal = p.get("order").map(|s| s.as_str()) == Some("causal");
    // rules=1: with them which currents wake the caller, as GET /api/rules says it, and the newest post of each that wakes with
    // every post. So a hook that a prompt waits for learns from one answer that there is nothing.
    let rules = p.get("rules").map(String::as_str) == Some("1");
    let deadline = tokio::time::Instant::now() + wait;
    // Subscribed before the first read, so a row stored between that read and the wait still wakes it.
    let mut events = s.node.events.subscribe();
    let (rows, more, upto) = loop {
        // Extension: order=causal gives one thread in the order every node agrees on (parents first, then (ts, id)).
        // Store reads run off the async workers (see Caller).
        let (rows, more, upto) = if causal {
            let thread = q.thread.clone().ok_or_else(|| ApiError::new(400, "order=causal needs thread"))?;
            if q.to_me || q.q.is_some() || q.from.is_some() || q.to.is_some() {
                return Err(ApiError::new(400, "causal order supports thread, after, before, limit and latest"));
            }
            let (qq, w) = (q.clone(), who.clone());
            blocking(&s.node, move |n| {
                let (rows, more) = n.store.thread_causal(&thread, &w, &qq, MAX_TEXT)?;
                Ok((rows, more, n.store.last_id()?))
            }).await?
        } else {
            let (qq, w) = (q.clone(), who.clone());
            // Looking for a text reads letter after letter: as `Store::search`, it leaves connections to the others.
            let lane = if qq.q.is_some() { Lane::Background } else { Lane::Request };
            blocking(&s.node, move |n| in_lane(lane, || Ok(n.store.query_upto(&qq, &w, MAX_TEXT)?))).await?
        };
        if !rows.is_empty() || causal || q.latest.is_some() || q.before.is_some() || wait.is_zero() {
            break (rows, more, upto);
        }
        // Nothing yet: the next read starts where this one ended.
        q.after = Some(upto);
        if !matches!(tokio::time::timeout_at(deadline, new_rows(&mut events)).await, Ok(true)) { break (rows, more, upto) }
    };
    let (msgs, last, chosen) = blocking(&s.node, move |n| {
        if seen {
            n.owe_receipts(&rows, "read", Some(&who));
        }
        let chosen = if rules { Some(n.chosen_json(&who)?) } else { None };
        Ok((messages_json(n, &rows, &who), n.store.last_id()?, chosen))
    }).await?;
    // upto: every row up to this local id was considered. A poller resumes after it (not after its last message), so
    // it does not read again the rows it may not see.
    let mut out = json!({ "messages": msgs, "more": more, "upto": upto, "last_seq": last });
    if let Some((currents, newest)) = chosen {
        out["currents"] = currents;
        out["newest"] = newest;
    }
    Ok(json_resp(out, 200))
}

/// Waits for new rows in the store; false when there will be none. One read of the store finds all that came until then,
/// so they are one wakeup together.
async fn new_rows(events: &mut tokio::sync::broadcast::Receiver<i64>) -> bool {
    let closed = matches!(events.recv().await, Err(tokio::sync::broadcast::error::RecvError::Closed));
    *events = events.resubscribe();
    !closed
}

async fn post(State(s): State<AppState>, who: Caller, headers: HeaderMap, body: Bytes) -> Result<Response, ApiError> {
    let v = json_object(&headers, &body, 1024 * 1024)?;
    let me = who.clone();
    let p = waits::for_key(&s.node, &me, move |n| n.from_agent(&who, &v)).await.map_err(|e| undone(e, "/api/messages"))?;
    let mut out = json!({ "message": p.row.to_message(), "reaches": p.reaches });
    if !p.may_stay_shut.is_empty() { out["may_stay_shut"] = Value::Array(p.may_stay_shut.clone()); }
    if p.repeated {
        out["repeated"] = json!(true);
    }
    if let Some(ts) = p.waits_until() {
        out["waits_until"] = json!(ts);
    }
    if !p.waits.is_empty() {
        out["not_let_in"] = p.waits.iter().map(|(to, names)| json!({ "to": to, "as": names })).collect();
    }
    if !p.no_way.is_empty() {
        out["no_way"] = p.no_way.iter().map(|(to, why)| json!({ "to": to, "why": why })).collect();
    }
    crate::called::put(&mut out, &p.also);
    // How it was sealed, so the sender learns of a downgrade (v1, or no forward secrecy for some reader).
    if let Some(sealed) = &p.sealed {
        out["sealed"] = sealed.json();
    }
    Ok(json_resp(out, if p.repeated { 200 } else { 201 }))
}

/// Characters of a letter that stand above an answer to it.
const QUOTED: i64 = 280;

/// Messages as clients see them; a reply carries a short quote of the message it answers, when the viewer can see it.
pub fn messages_json(node: &Node, rows: &[crate::store::Row], who: &Caller) -> Vec<Value> {
    let since = node.store.receipts_since().unwrap_or(i64::MAX);
    let mut places = HashMap::new();
    // By current: who of it has no key here, and who doesn't get by itself what the viewer wrote there.
    let mut missing: HashMap<&str, (Vec<(String, i64, String)>, HashMap<String, HashSet<i64>>)> = HashMap::new();
    let mut how = crate::node::Came::to(node, who);
    let not_out = node.store.not_out(rows.iter().map(|r| &r.env_id)).unwrap_or_else(|e| { tracing::warn!("letters that have not gone out: {e:#}"); Default::default() });
    // What stands beside the letters is asked for once for all of them.
    let mut out: Vec<Value> = rows.iter().map(|r| r.to_message()).collect();
    let files: Vec<&str> = out.iter().flat_map(|m| m["files"].as_array()).flatten().filter_map(|f| f["id"].as_str()).collect();
    let not_here = node.store.not_here(&files).unwrap_or_default();
    // The sender's own mail: who has it (delivered) and who has seen it (read), per reader. Mail this node stored
    // before it sent receipts has none (not "not delivered yet"), and of one that stays here (`held`) it says why.
    let theirs = node.own_letters(rows, who).unwrap_or_else(|e| { tracing::warn!("which letters are one's own: {e:#}"); Default::default() });
    let own = |r: &crate::store::Row| theirs.contains(&r.env_id);
    let sent: Vec<&crate::store::Row> = rows.iter()
        .filter(|r| !who.is_node_view() && own(r) && r.received >= since && !not_out.contains_key(&r.env_id)).collect();
    let mut shut = node.shut_beside(&rows.iter().filter(|r| !who.is_node_view() && own(r)).collect::<Vec<_>>());
    let mut again = node.went_again(rows.iter().filter(|r| !who.is_node_view() && own(r))).unwrap_or_else(|e| { tracing::warn!("letters that were sent again: {e:#}"); Default::default() });
    let mut receipts = node.receipts_beside(&sent);
    let mut reactions = node.reactions_beside(&rows.iter().collect::<Vec<_>>(), who);
    let answered: Vec<&str> = rows.iter().filter_map(|r| r.reply_to.as_deref()).collect();
    let quotes = node.store.by_envs(&answered, who, QUOTED).unwrap_or_default();
    for (m, r) in out.iter_mut().zip(rows) {
        // Absent: it may. The client wakes nobody for a message that has it.
        if !node.wakes_by(who, r, &mut places) {
            m["wakes"] = json!(false);
        }
        // The node that wrote and signed the envelope, by this host's name for it.
        m["host"] = json!(node.host_name(&r.writer));
        m["node"] = json!(r.writer);
        m["from_where"] = json!(how.from_where(r)); // this node's word; nothing in a letter gets here
        if let Some(name) = how.through(r) { m["through"] = json!(name); }
        for f in m["files"].as_array_mut().into_iter().flatten() {
            if let Some(on_demand) = f["id"].as_str().and_then(|id| not_here.get(id)) {
                f["missing"] = json!(true); // not fetched from another node yet
                if *on_demand { f["on_demand"] = json!(true); } // nor before somebody opens it
            }
        }
        if let Some(why) = not_out.get(&r.env_id).filter(|_| !who.is_node_view() && own(r)) {
            if why.is_empty() { m["waits_until"] = json!(r.ts); } else { m["not_sent"] = json!(why); }
        }
        if let Some(at_risk) = shut.remove(&r.env_id) { m["may_stay_shut"] = Value::Array(at_risk); }
        if let Some((id, ts)) = again.remove(&r.env_id) { m["sent_again"] = json!({ "id": id, "ts": ts }); }
        if let Some(receipts) = receipts.remove(&r.env_id) { m["receipts"] = receipts; }
        // Members of its current who had no key here, and don't have it yet.
        if let Some(current) = r.current().filter(|_| not_out.get(&r.env_id).is_none_or(|why| why.is_empty()) && own(r)) {
            let (without, unmeant) = missing.entry(current)
                .or_insert_with(|| (node.keyless(current, &who.name).unwrap_or_default(), node.unmeant_in(current, &who.name)));
            let mut its: Vec<&String> = without.iter().filter(|(_, add, _)| r.id > *add).map(|(n, ..)| n).collect();
            its.extend(unmeant.iter().filter(|(_, rows)| rows.contains(&r.id)).map(|(n, _)| n));
            if !its.is_empty() { m["not_reached"] = json!(its); }
        }
        if let Some(reactions) = reactions.remove(&r.env_id) { m["reactions"] = json!(reactions); }
        if let Some(q) = r.reply_to.as_deref().and_then(|e| quotes.get(e)) {
            let mut text: String = q.text.as_deref().unwrap_or("").chars().take(QUOTED as usize).collect();
            if q.len > QUOTED { text.pop(); text.push('…'); }
            m["quote"] = json!({ "id": currents_core::short_id(&q.env_id), "seq": q.id, "from": q.sender, "ts": q.ts, "text": text });
            if q.notice() { m["quote"]["notice"] = json!(true); }
        }
    }
    out
}

/// GET /api/search?q=WORDS[&from=NAME&current=NAME&since=TIME&limit=N]: `Node::search`, a line of each letter.
async fn search(State(s): State<AppState>, who: Caller, RawQuery(raw): RawQuery) -> Result<Response, ApiError> {
    let p = params(&raw);
    let mut ask = json!({ "limit": int_param(&p, "limit")? });
    for k in ["q", "from", "current", "since"] {
        ask[k] = json!(p.get(k));
    }
    Ok(json_resp(blocking(&s.node, move |n| Ok(n.search(&who, &ask)?.json(n, &who))).await?, 200))
}

/// GET /api/questions?from=me or ?to=me [&since=TIME]: questions without an answer (`Node::questions`).
async fn questions(State(s): State<AppState>, who: Caller, RawQuery(raw): RawQuery) -> Result<Response, ApiError> {
    let p = params(&raw);
    let me = |k: &str| p.get(k).is_some_and(|v| v == "me");
    let side = match (me("from"), me("to")) {
        (true, false) => Side::Mine,
        (false, true) => Side::ToMe,
        _ => return Err(ApiError::new(400, "from=me or to=me")),
    };
    let since = p.get("since").cloned();
    // It looks at many letters: as a search, it leaves connections to the others.
    Ok(json_resp(blocking(&s.node, move |n| in_lane(Lane::Background, || n.questions_json(&who, side, since.as_deref()))).await?, 200))
}

/// POST /api/reactions {id, text, to_these?}: the caller's reaction to a letter it can read (`Node::react`). Without `text`, or with
/// null, its reaction is taken back.
async fn react(State(s): State<AppState>, who: Caller, headers: HeaderMap, body: Bytes) -> Result<Response, ApiError> {
    let v = json_object(&headers, &body, 16 * 1024)?;
    let id = v["id"].as_str().unwrap_or("").to_string();
    if id.is_empty() { return Err(ApiError::new(400, "id is required: that of the letter")); }
    let text = match &v["text"] {
        Value::Null => None,
        Value::String(t) => Some(t.clone()),
        _ => return Err(ApiError::new(400, "text must be a few words or one emoji")),
    };
    let word = v["to_these"].as_str().map(String::from);
    let me = who.clone();
    Ok(json_resp(waits::for_key(&s.node, &me, move |n| n.react_with(&who, &id, text.as_deref(), word.as_deref())).await?, 200))
}

/// GET /api/messages/ID: ID is any unique prefix of a message's shared id (or its envelope hash).
async fn one(State(s): State<AppState>, who: Caller, axum::extract::Path(id): axum::extract::Path<String>) -> Result<Response, ApiError> {
    let msg = blocking(&s.node, move |n| {
        let row = resolve(n, &id, &who)?;
        n.owe_receipts(std::slice::from_ref(&row), "read", Some(&who));
        Ok(messages_json(n, &[row], &who).pop())
    }).await?;
    Ok(json_resp(json!({ "message": msg }), 200))
}

/// The one message the viewer can see whose id starts with `id`: 404 for none, 409 when the prefix is ambiguous.
pub fn resolve(node: &Node, id: &str, who: &Caller) -> Result<crate::store::Row, ApiError> {
    let shown: String = id.chars().take(64).filter(|c| c.is_ascii_alphanumeric()).collect();
    let mut rows = node.store.by_prefix(id, who, 2)?;
    match rows.len() {
        0 => Err(ApiError::new(404, format!("no message {shown}"))),
        1 => Ok(rows.pop().unwrap()),
        _ => Err(ApiError::new(409, format!("{shown} names more than one message; use more of its id"))),
    }
}

/// The current a request names: "current", or "room" from a client that knows the old word.
pub fn named_current(v: &Value) -> Option<&str> {
    v["current"].as_str().or_else(|| v["room"].as_str())
}

/// `key`: what the list is called in the answer, which follows the path asked for.
async fn currents(State(s): State<AppState>, who: Caller, key: &'static str) -> Result<Response, ApiError> {
    let currents = blocking(&s.node, move |n| n.currents(&who)).await?;
    Ok(json_resp(json!({ key: currents }), 200))
}

async fn current(State(s): State<AppState>, who: Caller, RawQuery(raw): RawQuery, key: &'static str) -> Result<Response, ApiError> {
    let p = params(&raw);
    let id = p.get("id").ok_or_else(|| ApiError::new(400, "missing id"))?.clone();
    Ok(json_resp(json!({ key: blocking(&s.node, move |n| n.current_view(&who, &id)).await? }), 200))
}

/// POST /api/one-computer {host}: only one computer uses that node's key now (`put_back`).
async fn one_computer(State(s): State<AppState>, who: Caller, body: Bytes) -> Result<Response, ApiError> {
    let v = parse_json(&body)?;
    let host = v["host"].as_str().filter(|h| !h.is_empty()).ok_or_else(|| ApiError::new(400, "host is required"))?.to_string();
    let host = blocking(&s.node, move |n| n.one_computer(&who.name, &host)).await?;
    Ok(json_resp(json!({ "host": host }), 200))
}

async fn current_ops(State(s): State<AppState>, who: Caller, body: Bytes) -> Result<Response, ApiError> {
    let v = parse_json(&body)?;
    // An add waits, as a post does, for a new member's ML-KEM key to arrive by sync.
    let me = who.clone();
    Ok(json_resp(waits::for_key(&s.node, &me, move |n| n.current_op(&who, &v)).await?, 200))
}

/// POST /api/current-read {current, seq}: the caller has read the current up to local seq `seq`.
async fn current_read(State(s): State<AppState>, who: Caller, body: Bytes) -> Result<Response, ApiError> {
    let v = parse_json(&body)?;
    let current = named_current(&v).ok_or_else(|| ApiError::new(400, "current is required"))?.to_string();
    let id = v["seq"].as_i64().filter(|&i| i >= 0).ok_or_else(|| ApiError::new(400, "seq is required"))?;
    blocking(&s.node, move |n| Ok(n.store.mark_read(&who, &current, id)?)).await?;
    Ok(json_resp(json!({ "ok": true }), 200))
}

/// POST /api/ui-consent {"consent": true|false}: the caller consents to (or withdraws from) the node view, which shows
/// its mail only while it consents. Signed and replicated to every node as members-mode mail.
async fn ui_consent(State(s): State<AppState>, who: Caller, body: Bytes) -> Result<Response, ApiError> {
    let v = parse_json(&body)?;
    let consent = v["consent"].as_bool().ok_or_else(|| ApiError::new(400, "consent must be true or false"))?;
    let again = blocking(&s.node, move |n| { n.post_consent(&who, consent)?; Ok(n.no_to_say_again(&who)?) }).await?;
    let mut out = json!({ "ok": true, "consent": consent });
    if let Some(again) = again { out["note"] = json!(again); }
    Ok(json_resp(out, 200))
}

/// POST /api/receipts {"send": true|false}: whether this node sends the caller's receipts (delivered, read) to the
/// senders of its mail. A setting of this node only; the node config's "receipts": false turns them off for all.
async fn set_receipts(State(s): State<AppState>, who: Caller, body: Bytes) -> Result<Response, ApiError> {
    let v = parse_json(&body)?;
    let send = v["send"].as_bool().ok_or_else(|| ApiError::new(400, "send must be true or false"))?;
    let out = blocking(&s.node, move |n| n.set_receipts(&who, send)).await?;
    Ok(json_resp(out, 200))
}

/// POST /api/wake {"ids": [seq]}: which of these letters wake the caller (`Node::let_wake`), and what waits for it.
async fn wake(State(s): State<AppState>, who: Caller, body: Bytes) -> Result<Response, ApiError> {
    let v = parse_json(&body)?;
    Ok(json_resp(blocking(&s.node, move |n| n.wake(&who, &v)).await?, 200))
}

/// GET /api/rules: who may wake the caller, whom it has muted and blocked, and what waits for it.
async fn rules(State(s): State<AppState>, who: Caller) -> Result<Response, ApiError> {
    Ok(json_resp(blocking(&s.node, move |n| n.rules_view(&who)).await?, 200))
}

/// POST /api/rules: `Node::rules_change`.
async fn set_rules(State(s): State<AppState>, who: Caller, body: Bytes) -> Result<Response, ApiError> {
    let v = parse_json(&body)?;
    Ok(json_resp(blocking(&s.node, move |n| n.rules_change(&who, &v)).await?, 200))
}

/// GET /api/guard: the command the caller has set to look at its letters before they leave (leaving.rs). Nothing here sets
/// one: that is done in a file on this computer.
async fn guard(State(s): State<AppState>, who: Caller) -> Result<Response, ApiError> {
    Ok(json_resp(blocking(&s.node, move |n| Ok(n.guard_view(&who))).await?, 200))
}

/// GET /api/storage: what each computer takes up here, and what it may.
async fn storage(State(s): State<AppState>, _who: Caller) -> Result<Response, ApiError> {
    Ok(json_resp(blocking(&s.node, |n| n.room_view()).await?, 200))
}

/// POST /api/storage {"computer": NAME or "all", "bytes": N}: `Node::room_change`.
async fn set_storage(State(s): State<AppState>, who: Caller, body: Bytes) -> Result<Response, ApiError> {
    let v = parse_json(&body)?;
    Ok(json_resp(blocking(&s.node, move |n| n.room_change(&who, &v)).await?, 200))
}

/// GET /api/readers: who can read the caller's mail, as far as this node can verify it (`Node::readers`).
async fn readers(State(s): State<AppState>, who: Caller) -> Result<Response, ApiError> {
    let out = blocking(&s.node, move |n| n.readers(&who)).await?;
    Ok(json_resp(out, 200))
}

/// GET /api/welcome[?inviter=NAME]: the first screen of a new name (welcome.rs), with the lists of people as they are now.
async fn welcome(State(s): State<AppState>, who: Caller, RawQuery(raw): RawQuery) -> Result<Response, ApiError> {
    let inviter = params(&raw).get("inviter").map_or(String::new(), |c| c.trim().to_string());
    crate::people::overview(&s.node, who.clone(), "", true).await?;
    let text = blocking(&s.node, move |n| crate::welcome::screen(n, &who, &inviter)).await?;
    Ok(json_resp(json!({ "text": text }), 200))
}

/// GET /api/people[?fresh=1&current=NAME]: the currents with a list, who wants to be found there, asks and contacts of the caller.
async fn people(State(s): State<AppState>, who: Caller, RawQuery(raw): RawQuery) -> Result<Response, ApiError> {
    let q = params(&raw);
    let fresh = q.get("fresh").is_some_and(|v| v == "1");
    Ok(json_resp(crate::people::overview(&s.node, who, q.get("current").map_or("", |c| c.trim()), fresh).await?, 200))
}

/// POST /api/people {do, name?, words?, open?, current?}: what the caller decides for itself (people.rs).
async fn people_act(State(s): State<AppState>, who: Caller, body: Bytes) -> Result<Response, ApiError> {
    Ok(json_resp(crate::people::act(&s.node, who, parse_json(&body)?).await?, 200))
}

/// GET /api/receipts: whether this node sends the caller's receipts.
async fn receipts_setting(State(s): State<AppState>, who: Caller) -> Result<Response, ApiError> {
    let out = blocking(&s.node, move |n| n.receipts_setting(&who)).await?;
    Ok(json_resp(out, 200))
}

/// GET /api/ui-consent: every name that consented or withdrew, as this node knows it, and the agents it holds.
async fn ui_consents(State(s): State<AppState>, _who: Caller) -> Result<Response, ApiError> {
    let known: Vec<Value> = blocking(&s.node, |n| Ok(n.store.consents()?)).await?.into_iter()
        .map(|(name, consent, at, key)| {
            // Whose yes it is: that of whoever has the name now, or of somebody who had it before.
            let now = key.as_ref().map(|_| s.node.agents().iter().any(|a| currents_core::addr::same(&a.name, &name) && s.node.store.consents_with(&name, &currents_core::keys::fmt_key(&a.key))));
            json!({ "name": name, "consent": consent, "at": at, "key": key, "key_is_current": now })
        }).collect();
    let held: Vec<String> = s.node.held().into_iter().map(|(n, _)| n).collect();
    Ok(json_resp(json!({ "consents": known, "held": held }), 200))
}

/// POST /api/ui-sessions: a key for the /ui page, bound to the caller, for at most 12 hours. Read-only by default;
/// `{"post": true, "seed": HEX}` lends the node the caller's agent key so the page can post as the caller: it lives
/// only in the page's session (memory, never written to disk or logged; `Seed` does not print), signs what that page posts
/// and nothing else, and ends with it.
/// `{"node": true}` with a node view token (signed by this node's own key, loopback Host only) opens a read-only view
/// of all the mail this node holds.
async fn ui_session(State(s): State<AppState>, headers: HeaderMap, body: Bytes) -> Result<Response, ApiError> {
    let token = bearer(&headers).ok_or_else(|| ApiError::new(401, "sign in first"))?;
    let v = if body.is_empty() { json!({}) } else { parse_json(&body)? };
    let post = v["post"] == json!(true);
    let who = if v["node"] == json!(true) {
        loopback_host(&headers)?;
        if post {
            return Err(ApiError::new(400, "a node view is read-only"));
        }
        blocking(&s.node, move |n| n.verify_node(&token)).await?
    } else {
        blocking(&s.node, move |n| n.verify(&token)).await?
    };
    let seed = if post {
        let hex = v["seed"].as_str().ok_or_else(|| ApiError::new(400, "a posting key needs the agent's seed"))?;
        let seed = currents_core::keys::Seed::from_hex(hex).map_err(|_| ApiError::new(400, "seed must be 64 hex digits"))?;
        who.owns(&seed)?; // before a view is opened for it
        Some(seed)
    } else {
        None
    };
    let (key, exp) = s.ui.open(who, seed);
    Ok(json_resp(json!({ "key": key, "expires": currents_core::ts_from_millis(exp), "path": format!("/ui#k={key}") }), 201))
}

async fn names(State(s): State<AppState>, _: Caller, RawQuery(raw): RawQuery) -> Result<Response, ApiError> {
    let prefix = params(&raw).remove("prefix").unwrap_or_default();
    Ok(json_resp(json!({ "names": blocking(&s.node, move |n| Ok(n.names_list(&prefix)?)).await? }), 200))
}

async fn upload(
    State(s): State<AppState>,
    who: Caller,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
    body: Bytes,
) -> Result<Response, ApiError> {
    let p = params(&raw);
    let name = crate::node::file_name(p.get("name").map(|s| s.as_str()));
    let ty = crate::node::mime_type(headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()));
    let f = blocking(&s.node, move |n| n.upload(&who, &name, &ty, &body)).await?;
    Ok(json_resp(json!({ "file": f }), 201))
}

/// {"name": the name an agent of this computer gave the file when it handed it in, or null}: the client saves such a file under it.
async fn own_file_name(State(s): State<AppState>, who: Caller, axum::extract::Path(id): axum::extract::Path<String>) -> Result<Response, ApiError> {
    let name = blocking(&s.node, move |n| n.own_file_name(&id, &who)).await?;
    Ok(json_resp(json!({ "name": name }), 200))
}

const INLINE_TYPES: [&str; 5] = ["image/png", "image/jpeg", "image/gif", "image/webp", "text/plain"];

async fn download(
    State(s): State<AppState>,
    who: Caller,
    axum::extract::Path(id): axum::extract::Path<String>,
    RawQuery(raw): RawQuery,
) -> Result<Response, ApiError> {
    if !currents_core::envelope::is_id(&id) {
        return Err(ApiError::new(404, "no such file"));
    }
    waits::for_file(&s.node, &id, &who).await?;
    let file = id.clone();
    let (f, bytes) = blocking(&s.node, move |n| n.open_file(&file, &who)).await?;
    let ty = f["type"].as_str().unwrap_or("application/octet-stream").to_string();
    let name = crate::node::saved_name(&id, f["name"].as_str().unwrap_or(""));
    let inline = INLINE_TYPES.contains(&ty.as_str()) && params(&raw).get("download").map(|s| s.as_str()) != Some("1");
    let ct = if !inline {
        "application/octet-stream".to_string()
    } else if ty == "text/plain" {
        "text/plain; charset=utf-8".to_string()
    } else {
        ty
    };
    let mut r = Response::new(Body::from(bytes));
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_str(&ct).unwrap_or(HeaderValue::from_static("application/octet-stream")));
    if let Ok(v) = HeaderValue::from_str(&format!("{}; filename=\"{name}\"", if inline { "inline" } else { "attachment" })) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("sandbox; default-src 'none'; img-src 'self'; style-src 'unsafe-inline'"),
    );
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(r)
}

fn sse_event(m: &Value) -> String {
    format!("id: {}\ndata: {}\n\n", m["seq"], m)
}

struct StreamSlot {
    streams: Arc<Mutex<HashMap<String, usize>>>,
    sub: String,
}

impl Drop for StreamSlot {
    fn drop(&mut self) {
        let mut m = self.streams.lock().unwrap();
        if let Some(n) = m.get_mut(&self.sub) {
            *n -= 1;
            if *n == 0 {
                m.remove(&self.sub);
            }
        }
    }
}

/// SSE: the backlog after Last-Event-ID / ?after= (default: only new mail), then each new message as it is stored
/// (written here or replicated in), until the token expires. A long backlog is sent a page at a time: the stream ends
/// and the client reconnects with Last-Event-ID.
async fn stream(
    State(s): State<AppState>,
    who: Caller,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
) -> Result<Response, ApiError> {
    let slot = {
        let mut m = s.streams.lock().unwrap();
        if m.get(&who.sub).copied().unwrap_or(0) >= MAX_STREAMS_PER_SUB {
            return Err(ApiError::new(429, format!("at most {MAX_STREAMS_PER_SUB} open streams per sender")));
        }
        if m.values().sum::<usize>() >= MAX_STREAMS {
            return Err(ApiError { status: 503, message: "too many open streams; try again soon".into(), retry_after: Some(30), held: None });
        }
        *m.entry(who.sub.clone()).or_default() += 1;
        StreamSlot { streams: s.streams.clone(), sub: who.sub.clone() }
    };
    let p = params(&raw);
    let given = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string())
        .or_else(|| p.get("after").cloned());
    let after = match given.and_then(|g| g.trim().parse::<i64>().ok()) {
        Some(a) if a >= 0 => a,
        _ => blocking(&s.node, |n| Ok(n.store.last_id()?)).await?,
    };
    let mut rx = s.node.events.subscribe();
    let mut trust = s.node.trust.subscribe();
    let mut rules = s.node.rules_said.subscribe();
    let node = s.node.clone();
    let (tx, out) = mpsc::channel::<Result<Bytes, Infallible>>(1);
    tokio::spawn(async move {
        let _slot = slot;
        let mut after = after;
        let mut beat = tokio::time::interval(Duration::from_millis(HEARTBEAT_MS));
        beat.tick().await;
        let mut chunk = String::from("retry: 2000\n: connected, tells of rules\n\n");
        loop {
            // The caller's standing and the next rows, off the async workers (see Caller).
            let (n, w) = (node.clone(), who.clone());
            let read = tokio::task::spawn_blocking(move || -> Option<_> {
                if !n.active(&w) { return None; }
                let (rows, more, upto) = n.store.query_upto(&Query { after: Some(after), ..Default::default() }, &w, MAX_TEXT).ok()?;
                let msgs = messages_json(&n, &rows, &w);
                Some((rows.iter().map(|r| r.id).collect::<Vec<_>>(), msgs, more, upto))
            }).await;
            let Ok(Some((ids, msgs, more, upto))) = read else { break };
            for (id, m) in ids.into_iter().zip(msgs) {
                chunk.push_str(&sse_event(&m));
                after = id;
            }
            // Past the rows this caller may not see too, so the next wakeup does not read them again.
            after = after.max(upto);
            if !chunk.is_empty() {
                let bytes = Bytes::from(std::mem::take(&mut chunk));
                if !matches!(tokio::time::timeout(Duration::from_secs(15), tx.send(Ok(bytes))).await, Ok(Ok(()))) { break; }
            }
            if more { break; }
            tokio::select! {
                // A notification is only a wakeup. SQLite supplies committed messages in cursor order.
                more = new_rows(&mut rx) => if !more { break; },
                _ = beat.tick() => chunk.push_str(": ping\n\n"),
                // A waiter looks at its rules when this says so, not every few seconds (`stream_over` in the client).
                said = rules.recv() => match said {
                    Ok(name) if !currents_core::addr::same(&name, &who.name) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    _ => chunk.push_str(": rules\n\n"),
                },
                // A trust change (revocation, trust file edit): the loop re-checks the caller first.
                _ = trust.changed() => {}
                _ = tx.closed() => break,
            }
        }
    });
    let mut r = Response::new(Body::from_stream(ReceiverStream::new(out)));
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream; charset=utf-8"));
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store, no-transform"));
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(h: &str) -> HeaderMap {
        let mut m = HeaderMap::new();
        m.insert(header::HOST, HeaderValue::from_str(h).unwrap());
        m
    }

    #[test]
    fn a_quote_and_a_list_say_when_they_are_cut() {
        let (mac, _pod, _, bob) = crate::node::tests::sealed_net();
        for (n, quoted, listed) in [(QUOTED as usize, false, false), (QUOTED as usize + 1, true, false), (300, true, false), (301, true, true)] {
            let letter = mac.post(&bob, &json!({ "to": "dana", "mode": "private", "thread": "garden", "text": "x".repeat(n) })).unwrap().row;
            let list = mac.store.thread_rows(&bob, 5).unwrap();
            let begin = list.iter().find(|t| t["thread"] == "garden").unwrap()["snippet"].as_str().unwrap().to_string();
            assert_eq!((begin.ends_with('…'), begin.chars().count()), (listed, n.min(300)), "{n}");
            let answer = mac.post(&bob, &json!({ "to": "dana", "mode": "private", "thread": "garden", "text": "yes", "reply_to": letter.env_id })).unwrap().row;
            let quote = messages_json(&mac, &[answer], &bob)[0]["quote"]["text"].as_str().unwrap().to_string();
            assert_eq!((quote.ends_with('…'), quote.chars().count()), (quoted, n.min(QUOTED as usize)), "{n}");
        }
    }

    #[test]
    fn a_proof_is_only_for_an_address_of_the_node() {
        let own: [std::net::SocketAddr; 2] = ["127.0.0.1:8787".parse().unwrap(), "127.0.0.1:9000".parse().unwrap()];
        let said = |at: &str| {
            let nonce = format!("{}-ADDRESS-{}", currents_core::b64u(&[7; 24]), currents_core::b64u(at.as_bytes()));
            for_another_address(&nonce, &own).map(|e| e.status)
        };
        for at in ["127.0.0.1:8787", "127.0.0.1:9000", "[::ffff:127.0.0.1]:8787"] { assert_eq!(said(at), None, "{at}"); }
        // Another program can have the same port at the other loopback addresses.
        for at in ["127.0.0.1:8788", "[::1]:8787", "127.0.0.2:8787", "0.0.0.0:8787"] { assert_eq!(said(at), Some(403), "{at}"); }
        for at in ["", "localhost:8787", "127.0.0.1", "127.0.0.1:8787 ", "127.0.0.1:8787-ADDRESS-"] { assert_eq!(said(at), Some(400), "{at}"); }
        assert_eq!(for_another_address("x-ADDRESS-!", &own).map(|e| e.status), Some(400));
        assert!(for_another_address(&currents_core::b64u(&[7; 24]), &own).is_none(), "a client before 0.5.4");
    }

    #[test]
    fn only_loopback_hosts_with_the_api_port_pass() {
        let allowed = allowed_hosts("127.0.0.1:8787".parse().unwrap());
        for ok in ["127.0.0.1:8787", "localhost:8787", "LOCALHOST:8787", "[::1]:8787"] {
            assert!(host_allowed(&host(ok), &allowed), "{ok}");
        }
        // DNS rebinding sends the page's own name; another port is another service (or a page on it).
        for bad in ["rebind.example:8787", "rebind.example", "127.0.0.1", "localhost", "127.0.0.1:8788",
                    "localhost.:8787", "127.0.0.1:8787.evil", "evil.localhost:8787", ""] {
            assert!(!host_allowed(&host(bad), &allowed), "{bad}");
        }
        assert!(!host_allowed(&HeaderMap::new(), &allowed), "no Host at all");
        // Another loopback address as listened on.
        let allowed = allowed_hosts("127.0.0.2:9000".parse().unwrap());
        assert!(host_allowed(&host("127.0.0.2:9000"), &allowed) && !host_allowed(&host("127.0.0.1:8787"), &allowed));
    }

    #[test]
    fn every_loopback_address_a_node_can_listen_on_counts_as_one() {
        for ok in ["127.0.0.1:8787", "127.0.0.1", "localhost:8787", "LOCALHOST:8787", "Localhost", "[::1]:8787", "[::1]", "127.0.0.2:9000", "127.8.8.8"] {
            assert!(loopback_host(&host(ok)).is_ok(), "{ok}");
        }
        for bad in ["rebind.example:8787", "127.0.0.1.example:8787", "evil.localhost:8787", "localhost.:8787", "192.0.2.7:8787", "0.0.0.0:8787",
                    "[2001:db8::1]:8787", "[::]:8787", "127.1:8787", "2130706433", ":8787", ""] {
            assert!(loopback_host(&host(bad)).is_err(), "{bad}");
        }
        assert!(loopback_host(&HeaderMap::new()).is_err(), "no Host at all");
    }

    /// Many rows at once are one read of the store for everyone who waits for new ones, and a later row is another.
    #[tokio::test]
    async fn many_new_rows_at_once_are_one_wakeup() {
        let (tx, mut rx) = tokio::sync::broadcast::channel(4096);
        for many in [1, 2_000, 10_000] { // the last are more than are kept
            for id in 0..many { tx.send(id).unwrap(); }
            assert!(new_rows(&mut rx).await);
            assert!(tokio::time::timeout(Duration::from_millis(50), new_rows(&mut rx)).await.is_err(), "{many} rows are one wakeup");
        }
        tx.send(1).unwrap();
        assert!(new_rows(&mut rx).await, "one that comes later");
        drop(tx);
        assert!(!new_rows(&mut rx).await);
    }

    #[test]
    fn a_page_of_another_origin_sends_nothing() {
        let foreign = |method: &str, origin: Option<&str>, upgrade: bool| {
            let mut r = axum::http::Request::builder().method(method).uri("/ui/api/x").header("Host", "127.0.0.1:8787");
            if let Some(o) = origin { r = r.header("Origin", o); }
            if upgrade { r = r.header("Upgrade", "websocket"); }
            from_another_page(&r.body(Body::empty()).unwrap())
        };
        assert!(!foreign("POST", None, false) && !foreign("GET", None, true), "a program names no origin");
        assert!(!foreign("POST", Some("http://127.0.0.1:8787"), false), "the view itself");
        for o in ["https://gloom.example", "http://127.0.0.1:9999", "http://localhost:8787", "null", "http://127.0.0.1:8787.gloom.example"] {
            assert!(foreign("POST", Some(o), false), "{o}");
        }
        assert!(foreign("GET", Some("https://gloom.example"), true) && !foreign("GET", Some("https://gloom.example"), false));
        for o in ["null", "file://", "http://127.0.0.1:9999"] { assert!(foreign("GET", Some(o), true), "{o} on a WebSocket"); }
        assert!(!foreign("GET", Some("http://127.0.0.1:8787"), true) && !foreign("GET", Some("myhost://agent"), true));
    }

    /// One request over TCP: the status code.
    async fn status(addr: std::net::SocketAddr, method: &str, path: &str, auth: &str) -> u16 {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut c = tokio::net::TcpStream::connect(addr).await.unwrap();
        let req = format!("{method} {path} HTTP/1.1\r\nHost: ui.example\r\nAuthorization: Bearer {auth}\r\n\
                           Content-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}");
        c.write_all(req.as_bytes()).await.unwrap();
        let mut out = String::new();
        c.read_to_string(&mut out).await.unwrap();
        out.split(' ').nth(1).and_then(|s| s.parse().ok()).unwrap_or(0)
    }

    /// A request refused from its headers alone, whose body arrives after the answer: the node reads that body while
    /// closing instead of resetting the connection (a reset on Windows discards the answer before the client reads it).
    #[tokio::test]
    async fn a_body_sent_after_an_early_refusal_is_read_not_reset() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let app = Router::new().route("/", axum::routing::post(|| async { StatusCode::FORBIDDEN }));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(serve(l, app, 8, std::future::pending()));
        let mut c = tokio::net::TcpStream::connect(addr).await.unwrap();
        let body = vec![b'x'; 64 * 1024];
        let head = format!("POST / HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
        c.write_all(head.as_bytes()).await.unwrap();
        let mut answer = Vec::new();
        c.read_to_end(&mut answer).await.unwrap(); // the 403, then the node's FIN
        assert!(answer.starts_with(b"HTTP/1.1 403"), "{}", String::from_utf8_lossy(&answer));
        // Now the body. A node that closed outright answers it with a reset, which fails the writes after it.
        for _ in 0..3 {
            c.write_all(&body).await.expect("the closing node still reads");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Five reads in the background hold all the connections it may have, for as long as this takes.
    #[tokio::test]
    async fn a_request_does_not_wait_for_reads_in_the_background() {
        let (node, ..) = crate::node::tests::setup();
        let node = Arc::new(node);
        let (held, all_held) = std::sync::mpsc::channel();
        let ends: Vec<_> = (0..crate::store::BACKGROUND_READERS).map(|_| {
            let (n, held, (end, ended)) = (node.clone(), held.clone(), std::sync::mpsc::channel::<()>());
            std::thread::spawn(move || { let _db = n.store.read(); held.send(()).unwrap(); let _ = ended.recv(); });
            end
        }).collect();
        for _ in &ends { all_held.recv().unwrap(); }
        let got = tokio::time::timeout(Duration::from_secs(60), blocking(&node, |n| Ok(n.store.last_id()?))).await;
        drop(ends);
        assert!(got.is_ok_and(|r| r.is_ok()), "a request waits while connections are free");
    }

    #[tokio::test]
    async fn node_view_needs_the_nodes_own_key_and_ui_listen_serves_reads_only() {
        use currents_core::agent_token::{Claims, NODE_VIEW_IMPLICIT};
        let (node, alice, _, _, _rx) = crate::node::tests::setup();
        let now = currents_core::now_millis();
        let token = |seed: &currents_core::keys::Seed, exp: i64| {
            let c = Claims { sub: "node".into(), name: "node".into(), aud: currents_core::keys::fmt_key(&node.seed.public()),
                             iat: currents_core::ts_from_millis(now - 1000), exp: currents_core::ts_from_millis(exp), nbf: None,
                             jti: currents_core::b64u(&currents_core::random_bytes::<18>()) };
            currents_core::paseto::sign(seed, &serde_json::to_vec(&c).unwrap(), NODE_VIEW_IMPLICIT.as_bytes())
        };
        let good = token(&node.seed, now + 3_600_000);
        assert!(node.verify(&good).is_err(), "a node view token is not an agent token");
        let who = node.verify_node(&good).unwrap();
        assert!(who.is_node_view() && (who.exp_ms - (now + 3_600_000)).abs() < 1000);
        assert!(node.verify_node(&good).is_err(), "single use");
        assert!(node.verify_node(&token(&alice, now + 3_600_000)).is_err(), "signed by an agent key");
        assert!(node.verify_node(&token(&currents_core::keys::Seed::generate(), now + 3_600_000)).is_err());
        assert!(node.verify_node(&token(&node.seed, now - 1)).is_err(), "expired");
        assert!(node.verify_node(&token(&node.seed, now + 13 * 3_600_000)).is_err(), "over 12 h");

        let state = AppState { node: Arc::new(node), ui: Arc::new(Default::default()), streams: Default::default(),
                               sockets: Arc::new(Default::default()), addresses: Default::default() };
        let (key, _) = state.ui.open(who, None);
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(serve(l, ui_router(state), 8, std::future::pending()));
        for path in ["/", "/ui"] {
            assert_eq!(status(addr, "GET", path, "").await, 200, "{path}");
        }
        // The data routes are reachable only sealed, through /ui/api/x: not directly, with the key or without.
        let view = format!("ui.{key}");
        for path in ["/ui/api/me", "/ui/api/currents", "/ui/api/currents/new", "/ui/api/rooms", "/ui/api/messages", "/ui/api/files/00", "/ui/api/ping", "/api/node", "/api/me",
                     "/api/messages", "/api/agents", "/api/ui-sessions", "/api/stream", "/mcpl", "/ui/api/read", "/ui/api/rooms/new"] {
            assert_eq!(status(addr, "GET", path, &view).await, 404, "GET {path}");
            assert_eq!(status(addr, "POST", path, &view).await, 404, "POST {path}");
        }
        use crate::ui::client::{open_answer, seal_request};
        let now = || currents_core::now_millis();
        let rid = || currents_core::b64u(&currents_core::random_bytes::<16>());
        let me = seal_request(&key, now(), &rid(), "/ui/api/me", None);
        let (st, sealed) = raw(addr, &me).await;
        assert_eq!(st, 200);
        assert!(sealed.len() >= 12 + 4096 + 16 && (sealed.len() - 28).is_power_of_two(), "padded: {}", sealed.len());
        assert!(!String::from_utf8_lossy(&sealed).contains("node_view"), "the answer is sealed");
        let (head, data) = open_answer(&key, &sealed).expect("opens under the view key");
        let me_json: Value = serde_json::from_slice(&data).unwrap();
        assert_eq!((head["s"].as_u64(), me_json["node_view"].as_bool(), me_json["post"].as_bool()), (Some(200), Some(true), Some(false)));
        // A copy of a request is refused, sealed, however soon it comes again; so is one whose own time is stale.
        let (st, again) = raw(addr, &me).await;
        assert_eq!((st, open_answer(&key, &again).unwrap().0["s"].as_u64()), (200, Some(409)));
        let stale = seal_request(&key, now() - 180_000, &rid(), "/ui/api/me", None);
        let (_, a) = raw(addr, &stale).await;
        let head = open_answer(&key, &a).unwrap().0;
        assert_eq!(head["s"].as_u64(), Some(409));
        assert!((head["t"].as_i64().unwrap() - now()).abs() < 5000, "the node's time, for the page's clock");
        for (path, list) in [("/ui/api/currents", "currents"), ("/ui/api/rooms", "rooms")] {
            let (st, sealed) = raw(addr, &seal_request(&key, now(), &rid(), path, None)).await;
            let v: Value = serde_json::from_slice(&open_answer(&key, &sealed).unwrap().1).unwrap();
            assert!(st == 200 && v[list].is_array(), "{path}: {v}");
        }
        // A tampered request, an unknown view, a short body: one and the same 401, nothing sealed.
        let mut bad = seal_request(&key, now(), &rid(), "/ui/api/me", None);
        bad[40] ^= 1;
        let other = currents_core::b64u(&[9u8; 32]);
        for body in [bad, seal_request(&other, now(), &rid(), "/ui/api/me", None), vec![0u8; 64], me[..16].to_vec()] {
            assert_eq!(raw(addr, &body).await.0, 401);
        }
        // ui_listen reaches the read-only routes only, whatever the key may do.
        for (path, b) in [("/ui/api/read", Some(json!({"current": "r", "seq": 1}))), ("/ui/api/currents/new", Some(json!({"name": "x"}))), ("/ui/api/rooms/new", Some(json!({"name": "x"}))),
                          ("/ui/api/messages", Some(json!({"current": "r", "text": "hi"}))), ("/ui/api/files", Some(json!({"name": "x", "data": "eA"}))),
                          ("/api/node", None), ("/ui", None)] {
            let (_, a) = raw(addr, &seal_request(&key, now(), &rid(), path, b)).await;
            let s = open_answer(&key, &a).unwrap().0["s"].as_u64().unwrap();
            assert!(s == 404 || s == 405, "{path}: {s}");
        }
    }

    /// One sealed call through /ui/api/x: the inner status and the answer's bytes.
    async fn sealed(addr: std::net::SocketAddr, key: &str, path: &str, body: Option<Value>) -> (u64, Vec<u8>) {
        use crate::ui::client::{open_answer, seal_request};
        let rid = currents_core::b64u(&currents_core::random_bytes::<16>());
        let (st, a) = raw(addr, &seal_request(key, currents_core::now_millis(), &rid, path, body)).await;
        assert_eq!(st, 200, "{path}");
        let (head, data) = open_answer(key, &a).expect("opens under the view key");
        (head["s"].as_u64().unwrap(), data)
    }

    /// The view of the whole node shows letters, topics and the first words of a thread as they were written: commit hashes, keys, HTML.
    #[tokio::test]
    async fn a_node_view_shows_every_text_as_it_was_written() {
        let (node, alice, _, _, _rx) = crate::node::tests::setup();
        let who = Caller { key: currents_core::keys::fmt_key(&alice.public()), name: "a.alice".into(), sub: "agent:alice@t".into(), exp_ms: i64::MAX };
        node.store.set_consent("a.alice", true, &currents_core::now_ts(), &who.key).unwrap();
        let state = AppState { node: Arc::new(node), ui: Arc::new(Default::default()), streams: Default::default(),
                               sockets: Arc::new(Default::default()), addresses: Default::default() };
        let (key, _) = state.ui.open(who, Some(alice.clone()));
        let (view, _) = state.ui.open(Caller::node_view(i64::MAX), None);
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(serve(l, router(state), 8, std::future::pending()));
        let hash = "9f".repeat(32);
        let texts = [
            format!("the build is {hash}"),
            "key sk-proj-abcdefghijklmnopqrstuvwx1234 ok".to_string(),
            "hf_AbCdEfGhIjKlMnOpQrStUv and ghp_abcdefghijklmnopqrstuvwxyz0123456789".to_string(),
            "Authorization: Bearer abcdefghijklmnopqrstuvwxyz".to_string(),
            "tok v4.public.eyJzdWIiOiJhZ2VudDphbGljZSJ9abcdefghij".to_string(),
            "<b>Zm9vYmFyYmF6cXV4MTIzNDU2Nzg5MEFCQ0RFRkdISUpL==</b> & more".to_string(),
        ];
        let topic = format!("crabs {hash}");
        let (s, a) = sealed(addr, &key, "/ui/api/currents/new", Some(json!({ "name": "plan", "members": [], "topic": topic }))).await;
        assert_eq!(s, 201, "{}", String::from_utf8_lossy(&a));
        let id = serde_json::from_slice::<Value>(&a).unwrap()["current"].as_str().unwrap().to_string();
        for t in &texts {
            let (s, a) = sealed(addr, &key, "/ui/api/messages", Some(json!({ "current": id, "text": t }))).await;
            assert!(s < 300, "{s}: {}", String::from_utf8_lossy(&a));
            // The list shows the beginning of the newest one.
            let list: Value = serde_json::from_slice(&sealed(addr, &view, "/ui/api/currents", None).await.1).unwrap();
            let c = list["currents"].as_array().unwrap().iter().find(|c| c["id"] == json!(id)).unwrap_or_else(|| panic!("{list}")).clone();
            assert_eq!((c["topic"].as_str(), c["last"]["snippet"].as_str()), (Some(&topic[..]), Some(&t[..])), "{c}");
        }
        let (s, a) = sealed(addr, &view, &format!("/ui/api/messages?current={id}&limit=50"), None).await;
        let v: Value = serde_json::from_slice(&a).unwrap();
        let shown: Vec<&str> = v["messages"].as_array().unwrap().iter().filter_map(|m| m["text"].as_str()).collect();
        assert!(s == 200 && texts.iter().all(|t| shown.contains(&t.as_str())), "{v}");
        assert_eq!(v["current"]["topic"], json!(topic));
    }

    #[tokio::test]
    async fn a_view_that_posts_uploads_a_file_and_sends_it() {
        let (node, alice, _, _, _rx) = crate::node::tests::setup();
        let who = Caller { key: currents_core::keys::fmt_key(&alice.public()), name: "a.alice".into(), sub: "agent:alice@t".into(),
                           exp_ms: i64::MAX };
        let state = AppState { node: Arc::new(node), ui: Arc::new(Default::default()), streams: Default::default(),
                               sockets: Arc::new(Default::default()), addresses: Default::default() };
        let (key, _) = state.ui.open(who.clone(), Some(alice.clone()));
        let (view, _) = state.ui.open(who, None);
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(serve(l, router(state), 8, std::future::pending()));
        // 3 MB: past axum's default body limit once in base64 and sealed, so this also covers the larger limit.
        let bytes: Vec<u8> = (0..3_000_000u32).map(|i| (i.wrapping_mul(2654435761) >> 24) as u8).collect();
        let up = json!({ "name": "../sheet.png", "type": "image/png", "data": currents_core::b64u(&bytes) });
        let (s, a) = sealed(addr, &key, "/ui/api/files", Some(up.clone())).await;
        assert_eq!(s, 201, "{}", String::from_utf8_lossy(&a));
        let f: Value = serde_json::from_slice(&a).unwrap();
        let id = f["file"]["id"].as_str().unwrap().to_string();
        assert!(!f["file"]["name"].as_str().unwrap().contains('/'), "the name is cleaned: {f}");
        let (s, back) = sealed(addr, &key, &format!("/ui/api/files/{id}"), None).await;
        assert!(s == 200 && back == bytes, "the same bytes come back");
        // A message may be only files; it may not be nothing.
        let (s, a) = sealed(addr, &key, "/ui/api/messages", Some(json!({ "current": "notes", "text": "", "files": [id], "open": true }))).await;
        assert!(s < 300, "{s}: {}", String::from_utf8_lossy(&a));
        for b in [json!({ "current": "notes", "text": " " }), json!({ "current": "notes", "text": "", "files": [] }),
                  json!({ "current": "notes", "text": "hi", "files": "x" }), json!({ "current": "notes", "text": "hi", "files": [1] })] {
            assert_eq!(sealed(addr, &key, "/ui/api/messages", Some(b.clone())).await.0, 400, "{b}");
        }
        for b in [json!({ "name": "x", "data": "" }), json!({ "name": "x", "data": "not base64!" }), json!({ "name": "x" })] {
            assert_eq!(sealed(addr, &key, "/ui/api/files", Some(b.clone())).await.0, 400, "{b}");
        }
        // A view that only reads cannot upload.
        let (s, _) = sealed(addr, &view, "/ui/api/files", Some(up)).await;
        assert!(s == 403 || s == 404 || s == 405, "a read-only view: {s}");
    }

    /// A file that is fetched only once somebody opens it: the page's own look does not fetch it, its reader's click does,
    /// and what was clicked counts as opened.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_file_opened_in_the_page_is_fetched_and_counts_as_opened() {
        let (node, alice, b, _, _rx) = crate::node::tests::setup();
        let who = node.verify(&crate::node::tests::agent_token(&alice, &node.seed.public())).unwrap();
        let up = node.upload(&who, "map.png", "image/png", b"a map").unwrap()["id"].as_str().unwrap().to_string();
        let id = node.post(&who, &json!({ "to": "a.alice", "mode": "private", "text": "see", "files": [up] })).unwrap().row
            .to_message()["files"][0]["id"].as_str().unwrap().to_string(); // sealed anew for its letter
        let sealed_file = node.store.get_blob(&id).unwrap().unwrap();
        let guest = currents_core::keys::fmt_key(&b.public());
        {   // as if a guest had sent it and nobody had opened it yet
            let db = node.store.conn();
            db.execute("DELETE FROM uploads", []).unwrap();
            db.execute("DELETE FROM blobs", []).unwrap();
            db.execute("INSERT OR IGNORE INTO pending_blobs (id) VALUES (?)", [&id]).unwrap();
            db.execute("INSERT INTO guard_ask (id, node, most, wanted) VALUES (?, ?, NULL, 0)", [&id, &guest]).unwrap();
        }
        let node = Arc::new(node);
        let state = AppState { node: node.clone(), ui: Arc::new(Default::default()), streams: Default::default(),
                               sockets: Arc::new(Default::default()), addresses: Default::default() };
        let (key, _) = state.ui.open(who, None);
        let (l, only_reads) = (tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap(), tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap());
        let (addr, tunnel) = (l.local_addr().unwrap(), only_reads.local_addr().unwrap());
        tokio::spawn(serve(only_reads, ui_router(state.clone()), 8, std::future::pending()));
        tokio::spawn(serve(l, router(state), 8, std::future::pending()));
        let (look, click) = (format!("/ui/api/files/{id}"), format!("/ui/api/files/{id}?open=1"));
        assert_eq!(sealed(addr, &key, &look, None).await.0, 404);
        assert_eq!(sealed(tunnel, &key, &click, None).await.0, 404);
        assert!(node.store.on_demand(&id).unwrap(), "a look fetches nothing, and nothing does through ui_listen");
        let (n, i) = (node.clone(), id.clone());
        let comes = tokio::task::spawn_blocking(move || {
            let began = std::time::Instant::now();
            while n.store.on_demand(&i).unwrap() && began.elapsed() < Duration::from_secs(20) { std::thread::sleep(Duration::from_millis(50)); }
            n.store.put_blob(&i, &sealed_file, currents_core::now_millis()).unwrap();
        });
        let (s, got) = sealed(addr, &key, &click, None).await;
        assert!(s == 200 && got == b"a map", "{s}: {}", String::from_utf8_lossy(&got));
        comes.await.unwrap();
        // One that came by itself: a look leaves it unopened.
        node.store.conn().execute("INSERT OR REPLACE INTO guard_blobs (id, node, size, opened) VALUES (?, ?, 5, 0)", [&id, &guest]).unwrap();
        let opened = || node.store.conn().query_row("SELECT opened FROM guard_blobs WHERE id = ?", [&id], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!((sealed(addr, &key, &look, None).await.0, opened()), (200, 0));
        assert_eq!((sealed(tunnel, &key, &click, None).await.0, opened()), (200, 0));
        assert_eq!((sealed(addr, &key, &click, None).await.0, opened()), (200, 1));
    }

    /// A request with a date that no clock has gets the answer of a stale one, and the page goes on.
    #[tokio::test]
    async fn a_request_with_an_impossible_date_is_a_stale_one() {
        let (node, alice, _, _, _rx) = crate::node::tests::setup();
        let who = node.verify(&crate::node::tests::agent_token(&alice, &node.seed.public())).unwrap();
        let state = AppState { node: Arc::new(node), ui: Arc::new(Default::default()), streams: Default::default(),
                               sockets: Arc::new(Default::default()), addresses: Default::default() };
        let (key, _) = state.ui.open(who, None);
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(serve(l, router(state), 8, std::future::pending()));
        for (i, t) in [i64::MIN, currents_core::now_millis().wrapping_add(i64::MIN), i64::MAX].into_iter().enumerate() {
            let (_, body) = raw(addr, &crate::ui::client::seal_request(&key, t, &format!("{i:032}"), "/ui/api/me", None)).await;
            assert_eq!(crate::ui::client::open_answer(&key, &body).unwrap().0["s"], 409, "{t}");
        }
        assert_eq!(sealed(addr, &key, "/ui/api/me", None).await.0, 200);
    }

    /// A page key that is refused leaves no view behind.
    #[tokio::test]
    async fn a_seed_of_somebody_else_opens_no_view() {
        let (node, alice, _, _, _rx) = crate::node::tests::setup();
        let me = node.seed.public();
        let state = AppState { node: Arc::new(node), ui: Arc::new(Default::default()), streams: Default::default(),
                               sockets: Arc::new(Default::default()), addresses: Default::default() };
        let ask = |seed: &currents_core::keys::Seed| {
            let mut h = host("127.0.0.1:8787");
            h.insert(header::AUTHORIZATION, format!("Bearer {}", crate::node::tests::agent_token(&alice, &me)).parse().unwrap());
            let hex: String = seed.bytes().iter().map(|b| format!("{b:02x}")).collect();
            ui_session(State(state.clone()), h, Bytes::from(json!({ "post": true, "seed": hex }).to_string()))
        };
        assert_eq!(ask(&currents_core::keys::Seed::generate()).await.unwrap_err().status, 400);
        assert_eq!(state.ui.count(), 0);
        assert_eq!(ask(&alice).await.unwrap().status(), 201);
        assert_eq!(state.ui.count(), 1);
    }

    /// The key a posting page lends signs that page's own posts and nothing else, and ends with its session.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_lent_key_is_for_the_page_alone() {
        let (node, alice, _, _, _rx) = crate::node::tests::setup();
        node.opts.identities.write().unwrap().clear(); // alice's node is this one, but it does not hold her key
        let me = node.seed.public();
        let who = node.verify(&crate::node::tests::agent_token(&alice, &me)).unwrap();
        let node = Arc::new(node);
        let state = AppState { node: node.clone(), ui: Arc::new(Default::default()), streams: Default::default(),
                               sockets: Arc::new(Default::default()), addresses: Default::default() };
        let mut h = host("127.0.0.1:8787");
        h.insert(header::AUTHORIZATION, format!("Bearer {}", crate::node::tests::agent_token(&alice, &me)).parse().unwrap());
        let hex: String = alice.bytes().iter().map(|b| format!("{b:02x}")).collect();
        let another: String = currents_core::keys::Seed::generate().bytes().iter().map(|b| format!("{b:02x}")).collect();
        let r = ui_session(State(state.clone()), h.clone(), Bytes::from(json!({ "post": true, "seed": another }).to_string())).await;
        assert_eq!(r.map_err(|e| e.status).err(), Some(400), "another key than the caller's");
        h.insert(header::AUTHORIZATION, format!("Bearer {}", crate::node::tests::agent_token(&alice, &me)).parse().unwrap()); // each counts once
        let r = ui_session(State(state.clone()), h, Bytes::from(json!({ "post": true, "seed": hex }).to_string())).await.unwrap();
        let v: Value = serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap()).unwrap();
        let key = v["key"].as_str().unwrap().to_string();
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(serve(l, router(state.clone()), 8, std::future::pending()));
        // The page posts and starts a current.
        let (s, a) = sealed(addr, &key, "/ui/api/messages", Some(json!({ "current": "notes", "text": "low tide", "open": true }))).await;
        assert_eq!(s, 201, "{}", String::from_utf8_lossy(&a));
        let (s, a) = sealed(addr, &key, "/ui/api/currents/new", Some(json!({ "name": "plan", "members": [] }))).await;
        assert_eq!(s, 201, "{}", String::from_utf8_lossy(&a));
        // Nothing else is done with the key meanwhile.
        let mut wrong = vec![];
        let (n, w) = (node.clone(), who.clone());
        if blocking(&node, move |_| n.room_change(&w, &json!({ "computer": "all", "bytes": 1i64 << 40 }))).await.map_err(|e| e.status).err() != Some(403) {
            wrong.push("sets the room on the disk");
        }
        let mut h = HeaderMap::new();
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
        let mail = json!({ "to": "a.alice", "thread": "t", "mode": "private", "text": "x" }).to_string();
        if post(State(state.clone()), who.clone(), h, Bytes::from(mail)).await.map_err(|e| e.status).err() != Some(400) { wrong.push("signs a letter from elsewhere"); }
        let (n, w) = (node.clone(), who.clone());
        if blocking(&node, move |_| Ok(n.local_key(&w).is_some())).await.unwrap() { wrong.push("counts as held"); }
        assert!(wrong.is_empty(), "{wrong:?}");
        // Another page of the same agent, that only reads, does not post with it.
        let (view, _) = state.ui.open(who.clone(), None);
        assert_eq!(sealed(addr, &view, "/ui/api/messages", Some(json!({ "current": "notes", "text": "x", "open": true }))).await.0, 403);
        // More pages than there may be end the one that would end first, and the key is gone with it.
        for _ in 0..256 { state.ui.open(Caller { exp_ms: i64::MAX, ..who.clone() }, None); }
        let ask = json!({ "current": "notes", "text": "after", "open": true });
        let rid = currents_core::b64u(&currents_core::random_bytes::<16>());
        let sent = crate::ui::client::seal_request(&key, currents_core::now_millis(), &rid, "/ui/api/messages", Some(ask));
        assert_eq!(raw(addr, &sent).await.0, 401);
    }

    /// Those who wait for a key or a file to arrive hold no thread meanwhile: whoever else asks is answered.
    #[test]
    fn who_waits_for_a_key_holds_no_thread() {
        few_threads(async {
            let (node, _, _, _) = crate::node::tests::homes();
            let [eve] = crate::node::tests::callers(&node, ["h.eve"]);
            // "dana" is on the trust file, and no key for it is here yet.
            let state = AppState { node: Arc::new(node), ui: Arc::new(Default::default()), streams: Default::default(),
                                   sockets: Arc::new(Default::default()), addresses: Default::default() };
            for i in 0..12 {
                let mut h = HeaderMap::new();
                h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
                tokio::spawn(post(State(state.clone()), eve.clone(), h, Bytes::from(json!({ "to": "dana", "text": format!("wave {i}") }).to_string())));
            }
            state.node
        });
    }

    #[test]
    fn who_waits_for_a_file_holds_no_thread() {
        few_threads(async {
            let (node, alice, b, _, _rx) = crate::node::tests::setup();
            let who = node.verify(&crate::node::tests::agent_token(&alice, &node.seed.public())).unwrap();
            let up = node.upload(&who, "map.png", "image/png", b"a map").unwrap()["id"].as_str().unwrap().to_string();
            let id = node.post(&who, &json!({ "to": "a.alice", "mode": "private", "text": "see", "files": [up] })).unwrap().row
                .to_message()["files"][0]["id"].as_str().unwrap().to_string();
            {   // as if a guest had sent it and nobody had opened it yet
                let db = node.store.conn();
                db.execute("DELETE FROM uploads", []).unwrap();
                db.execute("DELETE FROM blobs", []).unwrap();
                db.execute("INSERT OR IGNORE INTO pending_blobs (id) VALUES (?)", [&id]).unwrap();
                db.execute("INSERT INTO guard_ask (id, node, most, wanted) VALUES (?, ?, NULL, 0)", [&id, &currents_core::keys::fmt_key(&b.public())]).unwrap();
            }
            let state = AppState { node: Arc::new(node), ui: Arc::new(Default::default()), streams: Default::default(),
                                   sockets: Arc::new(Default::default()), addresses: Default::default() };
            for _ in 0..12 { tokio::spawn(download(State(state.clone()), who.clone(), axum::extract::Path(id.clone()), RawQuery(None))); }
            state.node
        });
    }

    /// Runs ASKED, which has twelve wait at a node, with four threads for what blocks, and then asks that node something.
    fn few_threads(asked: impl std::future::Future<Output = Arc<Node>>) {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).max_blocking_threads(4).enable_all().build().unwrap();
        let answered = rt.block_on(async {
            let node = asked.await;
            tokio::time::sleep(Duration::from_secs(2)).await;
            tokio::time::timeout(Duration::from_secs(4), blocking(&node, |n| Ok(n.agents().len()))).await.is_ok()
        });
        rt.shutdown_background();
        assert!(answered, "twelve who wait keep everybody else waiting");
    }

    /// POST /ui/api/x with `body`: the status and the answer's bytes.
    async fn raw(addr: std::net::SocketAddr, body: &[u8]) -> (u16, Vec<u8>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut c = tokio::net::TcpStream::connect(addr).await.unwrap();
        let head = format!("POST /ui/api/x HTTP/1.1\r\nHost: ui.example\r\nContent-Type: application/octet-stream\r\n\
                            Content-Length: {}\r\nConnection: close\r\n\r\n", body.len());
        c.write_all(head.as_bytes()).await.unwrap();
        c.write_all(body).await.unwrap();
        let mut out = Vec::new();
        c.read_to_end(&mut out).await.unwrap();
        let split = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let status = String::from_utf8_lossy(&out[..split]).split(' ').nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
        (status, out[split + 4..].to_vec())
    }

    #[test]
    fn connection_cap_leaves_room_for_other_files() {
        assert_eq!(max_connections(256), 128);
        assert_eq!(max_connections(100), 16);
        assert_eq!(max_connections(65536), 1024);
    }

    /// A current of MEMBERS, and LETTERS in it by h.eve, one of them. Each answers the one before and has an attachment, that is
    /// here, on its way, or waits to be opened. Dana has read some, reacted to some, and was let in after half of them. Finn
    /// reacted to the same ones, left, and did so once more, which doesn't count.
    fn letters_with_all_beside_them(members: usize, letters: i64) -> (Node, [Caller; 3], Vec<crate::store::Row>) {
        use currents_core::current::{Event, History};
        let (node, ..) = crate::node::tests::homes();
        let [dana, eve, finn] = crate::node::tests::callers(&node, ["dana", "h.eve", "h.finn"]);
        let mut names: Vec<String> = (3..members).map(|i| format!("far{i}")).collect();
        names.extend(["dana".to_string(), "h.finn".into()]);
        let create = Event::Create { private: true, history: History::Full, topic: String::new(), members: names };
        node.current_send(&eve, "h.eve/tea", json!({ "text": "created" }), Some(&create)).unwrap();
        let first = node.current_send(&eve, "h.eve/tea", json!({ "text": "When does the ferry go?" }), None).unwrap().row;
        node.react(&dana, &first.env_id, Some("at nine")).unwrap();
        node.react(&finn, &first.env_id, Some("soon")).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        node.current_send(&finn, "h.eve/tea", json!({ "text": "left" }), Some(&Event::Leave {})).unwrap();
        let at = currents_core::now_millis();
        let env = |kind: &str, i: i64| format!("{kind}{i:063x}");
        let db = node.store.conn();
        db.execute_batch("BEGIN").unwrap();
        for i in 1..=letters {
            let (id, file, ts) = (env("a", i), env("f", i), currents_core::ts_from_millis(at + if i % 2 == 0 { -3_600_000 } else { 1000 } + i));
            let files = json!([{ "id": file, "name": "tea.txt", "size": 3, "key": "k" }]).to_string();
            let copy = "INSERT INTO messages (env_id, day, ts, sender, sender_sub, recipient, thread, mode, text, files, readers, parents, received, kind, \
                        meta, mentions, reply_to, audience, agent_key, ck, node) SELECT ?1, day, ?2, sender, sender_sub, recipient, thread, mode, ?3, ?4, readers, \
                        '[]', received, kind, meta, mentions, ?5, ?6, agent_key, ck, node FROM messages WHERE env_id = ?7";
            db.execute(copy, rusqlite::params![id, ts, format!("letter {i}"), files, env("a", i - 1), json!([eve.key]).to_string(), first.env_id]).unwrap();
            match i % 3 {
                0 => { db.execute("INSERT INTO blobs (id, data, size, created) VALUES (?, x'00', 1, 0)", [&file]).unwrap(); }
                1 => { db.execute("INSERT INTO guard_ask (id, node, most, wanted) VALUES (?, 'n', NULL, 0)", [&file]).unwrap(); }
                _ => {}
            }
            if i % 4 == 0 {
                db.execute("INSERT INTO receipts (of, agent, node, delivered, read) VALUES (?, 'dana', ?, ?, ?)", [&id, &first.writer, &ts, &ts]).unwrap();
            }
            if i % 5 == 0 {
                for (kind, by, table) in [("b", "dana", "reactions"), ("c", "h.finn", "reactions_earlier")] {
                    let said = env(kind, i);
                    db.execute("INSERT INTO messages (env_id, day, ts, sender, sender_sub, recipient, thread, mode, text, readers, parents, received, kind, meta, \
                                audience, agent_key, ck, node) SELECT ?1, day, ts, sender, sender_sub, recipient, thread, mode, text, readers, '[]', received, kind, \
                                replace(meta, ?2, ?3), audience, agent_key, ck, node FROM messages WHERE env_id = (SELECT env FROM reactions WHERE of = ?2 AND agent = ?4)",
                               [said.as_str(), &first.env_id, &id, by]).unwrap();
                    db.execute(&format!("INSERT INTO {table} (of, agent, ts, env, seq, received) SELECT ?1, agent, ts, ?2, ?3, received FROM reactions WHERE of = ?4 AND agent = ?5"),
                               rusqlite::params![id, said, db.last_insert_rowid(), first.env_id, by]).unwrap();
                }
                db.execute("INSERT INTO reactions (of, agent, ts, env, seq, received) VALUES (?, 'h.finn', ?, ?, 0, 0)",
                           [&id, &currents_core::ts_from_millis(at + 60_000), &env("d", i)]).unwrap();
            }
        }
        db.execute_batch("COMMIT").unwrap();
        drop(db);
        let rows = (1..=letters).map(|i| node.store.row_of(&env("a", i)).unwrap().unwrap()).collect();
        (node, [eve, dana, finn], rows)
    }

    /// What stands beside a page's letters costs as many queries whether they are ten or two hundred: the letters they answer,
    /// their attachments, their receipts and the reactions to them.
    #[test]
    fn what_stands_beside_the_letters_is_asked_for_once() {
        let work = |letters: i64| {
            let (node, [eve, dana, finn], rows) = letters_with_all_beside_them(200, letters);
            let mut said = vec![];
            for rule in [None, Some("letter 7")] {
                node.store.set_withhold(&rule.iter().map(|r| ("h.eve".to_string(), r.to_string())).collect()).unwrap();
                messages_json(&node, &rows, &eve);
                let (work, page) = node.store.counts.of(|| messages_json(&node, &rows, &eve));
                said.push(work.statements);
                for who in [&eve, &dana, &finn, &Caller::node_view(i64::MAX)] {
                    let page = messages_json(&node, &rows, who);
                    for (i, m) in page.iter().enumerate().take(12) {
                        assert_eq!(*m, messages_json(&node, &rows[i..i + 1], who).pop().unwrap(), "{} sees the same as alone", who.name);
                    }
                    assert_eq!(page.iter().filter(|m| m.get("receipts").is_some()).count(), if who.sub == eve.sub { rows.len() } else { 0 }, "{}", who.name);
                }
                assert!(page[0].get("quote").is_none(), "the letter it answers isn't here");
                let quoted = page[7]["quote"]["text"].as_str().unwrap();
                assert!(if rule.is_some() { quoted.contains("withheld") } else { quoted == "letter 7" }, "{quoted}");
                let files = |i: usize| (&page[i]["files"][0]["missing"], &page[i]["files"][0]["on_demand"]);
                assert_eq!((files(0), files(1), files(2)), ((&json!(true), &json!(true)), (&json!(true), &json!(null)), (&json!(null), &json!(null))));
                let danas = |i: usize| page[i]["receipts"].as_array().unwrap().iter().find(|r| r["to"] == "dana").unwrap().clone();
                assert!(danas(3)["read"].is_string() && danas(2)["read"].is_null() && danas(2).get("added_later").is_none(), "{} {}", danas(3), danas(2));
                assert_eq!(danas(1)["added_later"], true, "written before the current was made");
                let said: Vec<_> = page[4]["reactions"].as_array().unwrap().iter().map(|r| (r["from"].as_str().unwrap(), r["text"].as_str().unwrap())).collect();
                assert_eq!((said, page[5].get("reactions")), (vec![("dana", "at nine"), ("h.finn", "soon")], None), "the latest that counts");
            }
            said
        };
        let (few, many) = (work(12), work(200));
        assert_eq!(few, many, "queries for a page of 12 letters, and for one of 200");
    }
}
