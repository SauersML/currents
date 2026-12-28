//! The view of the currents at /ui. The page itself is public (it holds no data). An agent mints a view key with its
//! own agent token (`currents.py ui`); a view reads what that agent may read and moves its read cursors, for at most 12
//! hours. A posting key (`currents.py ui --post`) also posts, starts currents and replies as the agent: the node signs
//! with the agent key lent for that session, which it uses for nothing else and forgets with it. A node view key
//! (`currents.py ui --node`, minted with the node's own key) reads every current this node holds, never posts, and gets
//! message text with secret-shaped strings masked (`mask`).
//!
//! Whatever carries the page's calls sees only ciphertext. The key K stays in the link's fragment; page and node
//! derive from it an id and one AES-256-GCM key per direction. Each call is `POST /ui/api/x` with
//! `id || nonce || seal({t, r, p, b})`, answered by `nonce || seal({r, s, t, type} + data)`, both padded to a power of
//! two. A request id is taken once, within `FRESH_MS` of its time. The data routes are reachable only through here.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use aws_lc_rs::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
use axum::body::{Body, Bytes};
use axum::extract::{FromRequestParts, RawQuery, State};
use axum::http::{header, request::Parts, HeaderValue};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post as posted};
use axum::Router;
use currents_core::keys::Seed;
use currents_core::now_millis;
use futures::StreamExt;
use serde_json::json;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use zeroize::Zeroizing;

use crate::api::{blocking, json_resp, messages_json, named_current, params, parse_json, AppState};
use crate::node::{ApiError, Caller};
use crate::store::{Query, MAX_TEXT};
use crate::waits;

/// With the line ends a browser counts by when it checks `POLICY`.
static PAGE: LazyLock<String> = LazyLock::new(|| include_str!("ui.html").replace("\r\n", "\n"));
/// Only the page's own script and style run, each named by its hash; it asks nobody but its node, and no other page may
/// frame it or have it send a form.
static POLICY: LazyLock<String> = LazyLock::new(|| {
    let hash = |tag: &str| {
        let own = PAGE.split_once(&format!("<{tag}>")).and_then(|(_, r)| r.split_once(&format!("</{tag}>"))).expect("in the page").0;
        let sum = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, own.as_bytes());
        currents_core::b64u(sum.as_ref()).replace('-', "+").replace('_', "/") + "="
    };
    format!("default-src 'none'; script-src 'sha256-{}'; style-src 'sha256-{}'; img-src blob:; worker-src blob:; \
             connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'", hash("script"), hash("style"))
});
const SESSION_MS: i64 = 12 * 3_600_000;
const MAX_SESSIONS: usize = 256;
/// Of these one agent has at most so many.
const SESSIONS_EACH: usize = 32;
const FRESH_MS: i64 = 120_000;
const MAX_SEEN: usize = 4096;
const MIN_ANSWER: usize = 4096;

type Key = Zeroizing<[u8; 32]>;

fn derive(k: &[u8]) -> ([u8; 16], Key, Key) {
    let key = aws_lc_rs::hmac::Key::new(aws_lc_rs::hmac::HMAC_SHA256, k);
    let mac = |label: &str| {
        let mut out = Zeroizing::new([0u8; 32]);
        out.copy_from_slice(aws_lc_rs::hmac::sign(&key, format!("{}{label}", currents_core::wire::VIEW_KEYS).as_bytes()).as_ref());
        out
    };
    (mac("id")[..16].try_into().unwrap(), mac("request"), mac("response"))
}

fn aead(key: &[u8; 32]) -> LessSafeKey {
    LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).expect("32-byte key"))
}

/// How long `frame` makes N bytes.
fn framed(n: usize, min: usize) -> usize { (4 + n).max(min).next_power_of_two() }

/// The parts of `data`, one after the other, behind their 4-byte length, zero-padded to a power of two of at least `min`
/// bytes, and in `out`, which grows once: a file is held no more often than it must be.
fn frame(mut out: Vec<u8>, data: &[&[u8]], min: usize) -> Vec<u8> {
    let (n, before) = (data.iter().map(|d| d.len()).sum(), out.len());
    out.reserve_exact(framed(n, min) + aead_tag());
    out.extend_from_slice(&(n as u32).to_be_bytes());
    for d in data { out.extend_from_slice(d); }
    out.resize(before + framed(n, min), 0);
    out
}

fn aead_tag() -> usize { AES_256_GCM.tag_len() }

fn unframe(framed: &[u8]) -> Option<&[u8]> {
    let n = u32::from_be_bytes(framed.get(..4)?.try_into().ok()?) as usize;
    framed.get(4..4usize.checked_add(n)?)
}

/// More than this is worked on beside the async workers, which carry the network (`beside`).
const MUCH: usize = 64 * 1024;

/// F, which works on N bytes: off the async workers when these are many.
async fn beside<T: Send + 'static>(n: usize, f: impl FnOnce() -> T + Send + 'static) -> T {
    if n <= MUCH { return f(); }
    match tokio::task::spawn_blocking(f).await { Ok(out) => out, Err(e) => std::panic::resume_unwind(e.into_panic()) }
}

fn seal(key: &[u8; 32], aad: &[u8], plain: &[&[u8]], min: usize) -> Vec<u8> {
    if plain.iter().map(|p| p.len()).sum::<usize>() > MUCH { crate::store::off_the_workers(); }
    let nonce = currents_core::random_bytes::<NONCE_LEN>();
    let mut buf = frame(nonce.to_vec(), plain, min);
    let tag = aead(key).seal_in_place_separate_tag(Nonce::assume_unique_for_key(nonce), Aad::from(aad), &mut buf[NONCE_LEN..]).expect("seal");
    buf.extend_from_slice(tag.as_ref());
    buf
}

fn open(key: &[u8; 32], aad: &[u8], sealed: &[u8]) -> Option<Vec<u8>> {
    if sealed.len() > MUCH { crate::store::off_the_workers(); }
    let nonce = sealed.get(..NONCE_LEN)?.try_into().ok()?;
    let mut buf = sealed[NONCE_LEN..].to_vec();
    let plain = aead(key).open_in_place(Nonce::assume_unique_for_key(nonce), Aad::from(aad), &mut buf).ok()?;
    unframe(plain).map(<[u8]>::to_vec)
}

#[derive(Clone)]
struct Auth {
    who: Caller,
    /// The agent's key, lent for what this page posts; none: the view is read-only.
    lent: Option<Arc<Seed>>,
}

struct View {
    auth: Auth,
    request: Key,
    answer: Key,
    seen: HashMap<String, i64>,
}

pub struct Sessions {
    open: Mutex<HashMap<[u8; 16], View>>,
    /// Requests over SMALL that are read or worked on now.
    large: Arc<Semaphore>,
    /// Files that are read from the store and sealed now.
    files: Arc<Semaphore>,
    /// The search that is worked on now: of all pages one at a time, as it reads letter after letter.
    searches: Arc<Semaphore>,
    /// Room for answers on their way, in pieces of PIECE bytes.
    room: Arc<Semaphore>,
    /// What `waiting` said last, by viewer: for which list of threads, and when.
    waits: Mutex<HashMap<(String, String), (u64, Instant, serde_json::Value)>>,
}

/// How long `waiting` holds while the list of threads stays the same.
const WAITS: Duration = Duration::from_secs(60);

impl Default for Sessions {
    fn default() -> Self { Sessions { open: Mutex::default(), large: Arc::new(Semaphore::new(LARGE_AT_ONCE)), files: Arc::new(Semaphore::new(LARGE_AT_ONCE)), searches: Arc::new(Semaphore::new(1)),
                                                 room: Arc::new(Semaphore::new(ROOM / PIECE)), waits: Mutex::default() } }
}

/// What all answers together may take while they are on their way: a phone on a slow line takes minutes for one.
const ROOM: usize = 256 * 1024 * 1024;
const PIECE: usize = 64 * 1024;
/// How long a file waits for its turn.
const TURN: Duration = Duration::from_secs(60);
/// An answer of which nothing goes out for so long is dropped.
const STILL: Duration = Duration::from_secs(180);

fn busy() -> ApiError {
    ApiError::new(503, "this computer is sending other files to its pages just now; try again in some seconds")
}

async fn turn(of: &Arc<Semaphore>, n: usize) -> Result<OwnedSemaphorePermit, ApiError> {
    tokio::time::timeout(TURN, of.clone().acquire_many_owned(n as u32)).await.ok().and_then(Result::ok).ok_or_else(busy)
}

/// SEALED as a body that holds ROOM until it is sent, or until nobody has taken any of it for STILL.
fn body_of(sealed: Vec<u8>, room: OwnedSemaphorePermit, still: Duration) -> Body {
    let left = Arc::new(Mutex::new(Some((Bytes::from(sealed), Instant::now(), room))));
    let watched = Arc::downgrade(&left);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(still / 4).await;
            let Some(left) = watched.upgrade() else { return };
            let mut left = left.lock().unwrap();
            if left.as_ref().is_some_and(|(_, at, _)| at.elapsed() >= still) { *left = None; }
            if left.is_none() { return; }
        }
    });
    Body::from_stream(futures::stream::unfold(left, |left| async move {
        let next = match left.lock().unwrap().as_mut() {
            None => Err(std::io::Error::from(std::io::ErrorKind::TimedOut)),
            Some((data, _, _)) if data.is_empty() => return None,
            // A copy: a piece of the same memory would keep all of it.
            Some((data, at, _)) => { *at = Instant::now(); let n = data.len().min(PIECE); Ok(Bytes::copy_from_slice(&data.split_to(n))) }
        };
        Some((next, left))
    }))
}

impl Sessions {
    /// Whether a live view has this id. Whoever sends one knows the link, or has seen a request of its page.
    #[cfg(test)]
    pub fn count(&self) -> usize { self.open.lock().unwrap().len() }

    async fn place(&self) -> Result<OwnedSemaphorePermit, ApiError> { turn(&self.files, 1).await }

    fn knows(&self, id: &[u8]) -> bool {
        <[u8; 16]>::try_from(id).is_ok_and(|id| self.open.lock().unwrap().get(&id).is_some_and(|v| v.auth.who.exp_ms > now_millis()))
    }

    /// A new view key for `who`, valid until the earlier of 12 hours and the agent token's own expiry. With its agent key it
    /// posts, too.
    pub fn open(&self, mut who: Caller, lent: Option<Seed>) -> (String, i64) {
        let now = now_millis();
        who.exp_ms = (now + SESSION_MS).min(who.exp_ms.max(now + 600_000));
        let k = Zeroizing::new(currents_core::random_bytes::<32>());
        let (id, request, answer) = derive(&k[..]);
        let mut open = self.open.lock().unwrap();
        open.retain(|_, v| v.auth.who.exp_ms > now);
        // Where there is no room, a view of who has the most makes it, the one that ends first: nobody pushes out another's.
        let mut of: HashMap<String, usize> = HashMap::new();
        for v in open.values() { *of.entry(v.auth.who.key.clone()).or_default() += 1; }
        let full = if of.get(&who.key).is_some_and(|n| *n >= SESSIONS_EACH) { Some(who.key.clone()) }
                   else if open.len() >= MAX_SESSIONS { of.into_iter().max_by_key(|(_, n)| *n).map(|(k, _)| k) } else { None };
        if let Some(whose) = full {
            let first = open.iter().filter(|(_, v)| v.auth.who.key == whose).min_by_key(|(_, v)| v.auth.who.exp_ms).map(|(k, _)| *k);
            if let Some(first) = first { open.remove(&first); }
        }
        let exp = who.exp_ms;
        open.insert(id, View { auth: Auth { who, lent: lent.map(Arc::new) }, request, answer, seen: HashMap::new() });
        (currents_core::b64u(&k[..]), exp)
    }
}

/// The agent of the view a request came through, while it is still an active member here.
pub struct Viewer(Caller);

/// A view that may also post, with the key it lent for that.
pub struct Poster(Caller, Arc<Seed>);

impl FromRequestParts<AppState> for Poster {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let Viewer(who) = Viewer::from_request_parts(parts, state).await?;
        match parts.extensions.get::<Auth>() {
            Some(Auth { lent: Some(seed), .. }) => Ok(Poster(who, seed.clone())),
            _ => Err(ApiError::new(403, "this link is read-only; for one that posts: currents ui --post")),
        }
    }
}

impl FromRequestParts<AppState> for Viewer {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let who = parts.extensions.get::<Auth>().map(|a| a.who.clone()).ok_or_else(expired)?;
        if !who.is_node_view() && !state.node.active(&who) {
            return Err(ApiError::new(401, "session expired or membership changed"));
        }
        Ok(Viewer(who))
    }
}

fn expired() -> ApiError {
    ApiError::new(401, "this view key expired; get a new link: currents ui")
}

/// The data routes; `full` adds those that write, which `ui_listen` (a tunnel may forward to it) never reaches.
fn data_routes(state: AppState, full: bool) -> Router {
    let r = Router::new()
        .route("/ui/api/ping", get(|| async { json_resp(json!({}), 200) }))
        .route("/ui/api/me", get(me))
        .route("/ui/api/currents", get(|s: State<AppState>, v: Viewer| currents(s, v, "currents")))
        .route("/ui/api/rooms", get(|s: State<AppState>, v: Viewer| currents(s, v, "rooms"))) // the old name
        .route("/ui/api/search", get(search))
        // Only a view of an agent, on this computer, opens a file: what it opens is fetched, and counts as opened.
        .route("/ui/api/files/{id}", get(move |s: State<AppState>, v: Viewer, id: axum::extract::Path<String>, q: RawQuery| {
            let may = full && !v.0.is_node_view();
            file(s, v, id, q, may)
        }));
    let r = if full {
        r.route("/ui/api/messages", get(messages).post(post))
            .route("/ui/api/files", posted(upload_file).layer(axum::extract::DefaultBodyLimit::max(UI_UPLOAD_BODY)))
            .route("/ui/api/currents/new", posted(new_current))
            .route("/ui/api/rooms/new", posted(new_current)) // the old name
            .route("/ui/api/read", posted(mark_read))
    } else {
        r.route("/ui/api/messages", get(messages))
    };
    r.fallback(|| async { ApiError::new(404, "no such endpoint") }).with_state(state)
}

/// What anybody may send to /ui/api/x before it is known who it is.
const SMALL: usize = 2 * 1024 * 1024;
/// How many larger requests, each a file, are held at once. Opening one takes several times its size.
const LARGE_AT_ONCE: usize = 2;
/// How long a sender may pause, and how long a whole request may take.
const PAUSE: Duration = Duration::from_secs(15);
const WHOLE: Duration = Duration::from_secs(300);
/// A request comes at least this fast after its first seconds, in bytes a second: half of what a phone on a slow line does.
const SLOWEST: usize = 10_000;
/// How long the id at its beginning may take, and how long one that is refused is still read.
const FIRST: Duration = Duration::from_secs(10);
const REFUSED: Duration = Duration::from_secs(3);

/// Reads a request to /ui/api/x: only what begins with the id of a live view, over SMALL only on a view that can post
/// (`full`), and LARGE_AT_ONCE of these. The rest is read and dropped for a moment (REFUSED), so that its sender gets to
/// the answer, and then ended: there are only so many connections. The permit goes on until the request is done with. Err:
/// the answer.
async fn take_body(s: &AppState, body: Body, full: bool) -> Result<(Vec<u8>, Option<OwnedSemaphorePermit>), ApiError> {
    let (mut out, mut n, mut permit, mut refused) = (Vec::new(), 0usize, None, None);
    let mut body = body.into_data_stream();
    let slow = || ApiError::new(408, "the request came too slowly; send it again");
    let (began, mut known, mut until) = (tokio::time::Instant::now(), false, tokio::time::Instant::now() + FIRST);
    loop {
        let next = match tokio::time::timeout_at(until.min(tokio::time::Instant::now() + PAUSE), body.next()).await {
            Ok(next) => next,
            Err(_) => return Err(refused.unwrap_or_else(slow)),
        };
        let Some(chunk) = next else { break };
        let chunk = chunk.map_err(|_| ApiError::new(400, "the request was cut off"))?;
        n += chunk.len();
        if n > UI_EXCHANGE_BODY { return Err(ApiError::new(413, "the request is too large")); }
        if refused.is_some() { continue; }
        out.extend_from_slice(&chunk);
        if !known && out.len() >= 16 {
            known = s.ui.knows(&out[..16]);
            if !known { refused = Some(expired()); }
        }
        if known {
            until = began + WHOLE.min(PAUSE + Duration::from_secs((n / SLOWEST) as u64));
            if n > SMALL && permit.is_none() {
                permit = s.ui.large.clone().try_acquire_owned().ok();
                if !full { refused = Some(expired()); } else if permit.is_none() {
                    refused = Some(ApiError::new(503, "this computer is taking other files from its pages just now; try again in some seconds"));
                }
            }
        }
        if refused.is_some() { (out, permit, until) = (Vec::new(), None, tokio::time::Instant::now() + REFUSED); }
    }
    match refused { Some(e) => Err(e), None => Ok((out, permit)) }
}

/// Whether a request dated `t`, any number at all, is of about `now`.
fn fresh(now: i64, t: i64) -> bool {
    now.abs_diff(t) <= FRESH_MS as u64
}

/// The sealed answer to request RID of the live view ID. A large one waits until there is room for it.
async fn reply(ui: &Sessions, (id, answer): ([u8; 16], Key), rid: &str, mut status: u16, mut kind: &str, mut data: Bytes) -> Response {
    let mut room = None;
    if data.len() > MUCH {
        match turn(&ui.room, framed(data.len() + 1024, MIN_ANSWER).div_ceil(PIECE)).await {
            Ok(r) => room = Some(r),
            Err(e) => (status, kind, data) = (e.status, "application/json", Bytes::from(json!({ "error": e.message }).to_string())),
        }
    }
    let head = serde_json::to_vec(&json!({ "r": rid, "s": status, "t": now_millis(), "type": kind })).unwrap();
    let sealed = beside(head.len() + 4 + data.len(), move || seal(&answer, &id, &[&(head.len() as u32).to_be_bytes()[..], &head, &data], MIN_ANSWER)).await;
    let n = sealed.len();
    let mut r = Response::new(match room { Some(room) => body_of(sealed, room, STILL), None => Body::from(sealed) });
    r.headers_mut().insert(header::CONTENT_LENGTH, HeaderValue::from(n));
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/octet-stream"));
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

/// POST /ui/api/x. Anything that does not open under a live view's key gets the same 401; a stale or repeated request
/// gets a sealed 409 carrying the node's time.
pub async fn exchange(s: AppState, body: Body, full: bool) -> Response {
    let (body, _large) = match take_body(&s, body, full).await { Ok(b) => b, Err(e) => return e.into_response() };
    let now = now_millis();
    let Some(id) = body.get(..16).and_then(|b| <[u8; 16]>::try_from(b).ok()) else { return expired().into_response() };
    let view = {
        let mut open = s.ui.open.lock().unwrap();
        open.retain(|_, v| v.auth.who.exp_ms > now); // and with each the key it lent
        open.get(&id).map(|v| (v.auth.clone(), v.request.clone(), v.answer.clone()))
    };
    let Some((auth, request, answer)) = view else { return expired().into_response() };
    // The request, and what it posts as JSON.
    let opened = beside(body.len(), move || {
        let req = serde_json::from_slice::<serde_json::Value>(&open(&request, &id, &body[16..])?).ok()?;
        let posts = (!req["b"].is_null()).then(|| req["b"].to_string());
        Some((req["r"].as_str().unwrap_or("").to_string(), req["t"].as_i64().unwrap_or(0), req["p"].as_str().unwrap_or("").to_string(), posts))
    }).await;
    let Some((rid, t, path, posts)) = opened else { return expired().into_response() };
    let taken = match s.ui.open.lock().unwrap().get_mut(&id) {
        Some(v) => {
            v.seen.retain(|_, at| *at >= now - FRESH_MS);
            let ok = fresh(now, t) && (16..=64).contains(&rid.len()) && v.seen.len() < MAX_SEEN;
            !(ok && v.seen.insert(rid.clone(), t).is_none())
        }
        None => return expired().into_response(),
    };
    if taken {
        return reply(&s.ui, (id, answer), &rid, 409, "application/json", Bytes::from_static(br#"{"error":"stale or repeated request"}"#)).await;
    }
    let inner = match posts {
        None => axum::http::Request::get(&path).body(Body::empty()),
        Some(b) => axum::http::Request::post(&path).header(header::CONTENT_TYPE, "application/json").body(Body::from(b)),
    };
    let Ok(mut inner) = inner else { return reply(&s.ui, (id, answer), &rid, 400, "application/json", Bytes::from_static(br#"{"error":"bad path"}"#)).await };
    inner.extensions_mut().insert(auth);
    let Ok(mut res) = tower::ServiceExt::oneshot(data_routes(s.clone(), full), inner).await;
    let _place = res.extensions_mut().remove::<Arc<OwnedSemaphorePermit>>();
    let status = res.status().as_u16();
    let kind = res.headers().get("x-file-type").or_else(|| res.headers().get(header::CONTENT_TYPE))
        .and_then(|v| v.to_str().ok()).unwrap_or("application/octet-stream").to_string();
    match axum::body::to_bytes(res.into_body(), crate::node::MAX_FILE + (1 << 20)).await {
        Ok(data) => reply(&s.ui, (id, answer), &rid, status, &kind, data).await,
        Err(_) => reply(&s.ui, (id, answer), &rid, 500, "application/json", Bytes::from_static(br#"{"error":"answer too large"}"#)).await,
    }
}

pub async fn page() -> Response {
    let mut r = Response::new(Body::from(PAGE.as_str()));
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    h.insert(header::HeaderName::from_static("x-frame-options"), HeaderValue::from_static("DENY"));
    // No looking up of the names in links before somebody follows one: whoever wrote it could see that.
    h.insert(header::HeaderName::from_static("x-dns-prefetch-control"), HeaderValue::from_static("off"));
    for (k, v) in [("cross-origin-opener-policy", "same-origin"), ("cross-origin-resource-policy", "same-origin")] {
        h.insert(header::HeaderName::from_static(k), HeaderValue::from_static(v));
    }
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_str(&POLICY).expect("ASCII"));
    r
}

async fn me(State(s): State<AppState>, Viewer(who): Viewer, parts: axum::http::Extensions) -> Result<Response, ApiError> {
    let post = parts.get::<Auth>().is_some_and(|a| a.lent.is_some());
    let agents: Vec<String> = s.node.agents().iter().map(|a| a.name.clone()).collect();
    let node = currents_core::keys::fmt_key(&s.node.seed.public());
    let name = if who.is_node_view() { s.node.host_name(&node) } else { who.name.clone() };
    Ok(json_resp(json!({ "name": name, "sub": who.sub, "node": node, "node_view": who.is_node_view(),
                         "expires": currents_core::ts_from_millis(who.exp_ms), "post": post, "agents": agents }), 200))
}

/// The largest file the page may attach (the node takes up to MAX_FILE from its own clients). The page sends it as
/// base64url in its padded, sealed request, so the request is up to twice that: see UI_EXCHANGE_BODY.
pub const UI_MAX_UPLOAD: usize = 16 * 1024 * 1024;
const UI_UPLOAD_BODY: usize = UI_MAX_UPLOAD / 3 * 4 + 4096;
/// What /ui/api/x takes on a view that can post: a request padded to the next power of two over UI_UPLOAD_BODY, with its id,
/// nonce and tag (`take_body`).
const UI_EXCHANGE_BODY: usize = UI_UPLOAD_BODY.next_power_of_two() + 64;

/// POST /ui/api/files {name, type, data}: store a file for a post of the key's agent; data is base64url. Answers {file}
/// as POST /api/files does, whose id then goes in /ui/api/messages' files.
async fn upload_file(State(s): State<AppState>, Poster(who, _): Poster, body: Bytes) -> Result<Response, ApiError> {
    let (v, data) = beside(body.len(), move || {
        let v = parse_json(&body)?;
        let data = v["data"].as_str().and_then(currents_core::b64u_decode).ok_or_else(|| ApiError::new(400, "data must be the file in base64url"))?;
        Ok::<_, ApiError>((json!({ "name": v["name"], "type": v["type"] }), data))
    }).await?;
    if data.is_empty() {
        return Err(ApiError::new(400, "the file is empty"));
    }
    if data.len() > UI_MAX_UPLOAD {
        return Err(ApiError::new(413, format!("a file from this page can be at most {} MB; use currents send --file",
                                              UI_MAX_UPLOAD / (1024 * 1024))));
    }
    let name = crate::node::file_name(v["name"].as_str());
    let ty = crate::node::mime_type(v["type"].as_str());
    let f = blocking(&s.node, move |n| n.upload(&who, &name, &ty, &data)).await?;
    Ok(json_resp(json!({ "file": f }), 201))
}

/// POST /ui/api/messages {current, text, reply_to?, open?, files?}: post in a current as the key's agent, or answer a
/// letter; files are ids from /ui/api/files.
async fn post(State(s): State<AppState>, Poster(who, seed): Poster, body: Bytes) -> Result<Response, ApiError> {
    let v = parse_json(&body)?;
    let current = named_current(&v).ok_or_else(|| ApiError::new(400, "current is required"))?.to_string();
    let text = v["text"].as_str().unwrap_or("").to_string();
    let files: Vec<String> = match &v["files"] {
        serde_json::Value::Null => vec![],
        serde_json::Value::Array(a) if a.iter().all(|x| x.is_string()) => a.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
        _ => return Err(ApiError::new(400, "files must be a list of file ids from /ui/api/files")),
    };
    if text.trim().is_empty() && files.is_empty() {
        return Err(ApiError::new(400, "nothing to send"));
    }
    let reply_to = v["reply_to"].as_str().map(String::from);
    let open = v["open"] == true;
    let me = who.clone();
    let out = waits::for_key(&s.node, &me, move |n| {
        let p = n.page_answer_with(&who, &current, &text, reply_to.as_deref(), open, &files, Some(&seed))?;
        let mut out = json!({ "message": messages_json(n, &[p.row], &who).pop() });
        if let Some(sealed) = &p.sealed {
            out["sealed"] = sealed.json();
        }
        Ok(out)
    }).await?;
    Ok(json_resp(out, 201))
}

/// POST /ui/api/currents/new {name, members: [..], topic?}: a private current NAME of the key's agent with those
/// members.
async fn new_current(State(s): State<AppState>, Poster(who, seed): Poster, body: Bytes) -> Result<Response, ApiError> {
    let v = parse_json(&body)?;
    let name = v["name"].as_str().unwrap_or("").to_string();
    let members: Vec<String> = match &v["members"] {
        serde_json::Value::Array(a) => a.iter().filter_map(|m| m.as_str().map(String::from)).collect(),
        serde_json::Value::String(t) => t.split(|c: char| c == ',' || c.is_whitespace()).filter(|x| !x.is_empty()).map(String::from).collect(),
        _ => Vec::new(),
    };
    let topic = v["topic"].as_str().unwrap_or("").to_string();
    let me = who.clone();
    let (current, unknown) = waits::for_key(&s.node, &me, move |n| n.new_current_with(&who, &name, &members, &topic, false, Some(&seed))).await?;
    Ok(json_resp(json!({ "current": current, "room": current, "unknown": unknown }), 201))
}

/// POST /ui/api/read {current, seq}: the viewer has seen the current up to `seq` (clears its unread count).
async fn mark_read(State(s): State<AppState>, Viewer(who): Viewer, body: Bytes) -> Result<Response, ApiError> {
    let v = parse_json(&body)?;
    let current = named_current(&v).ok_or_else(|| ApiError::new(400, "current is required"))?.to_string();
    let seq = v["seq"].as_i64().filter(|&i| i >= 0).ok_or_else(|| ApiError::new(400, "seq is required"))?;
    if who.is_node_view() {
        return Err(ApiError::new(403, "a node view is read-only"));
    }
    blocking(&s.node, move |n| Ok(n.store.mark_read(&who, &current, seq)?)).await?;
    Ok(json_resp(json!({ "ok": true }), 200))
}

async fn currents(State(s): State<AppState>, Viewer(who): Viewer, key: &'static str) -> Result<Response, ApiError> {
    let ui = s.ui.clone();
    let out = blocking(&s.node, move |n| {
        let mut out = json!({ key: n.currents(&who)? });
        if who.is_node_view() { mask_json(&mut out); } else { out["waiting"] = ui.waiting(n, &who, &out)?; }
        out["names"] = names(n.opts.ui_names.as_deref());
        Ok(out)
    }).await?;
    Ok(json_resp(out, 200))
}

impl Sessions {
    /// `waiting`, counted again only when LIST, which the page asks for every few seconds, has changed, or after WAITS (for
    /// what doesn't show in it, such as somebody muted): it reads two weeks of letters.
    fn waiting(&self, n: &crate::node::Node, who: &Caller, list: &serde_json::Value) -> Result<serde_json::Value, ApiError> {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let (mut h, whose) = (DefaultHasher::new(), (who.key.clone(), who.name.clone()));
        list.to_string().hash(&mut h);
        let list = h.finish();
        if let Some((_, _, v)) = self.waits.lock().unwrap().get(&whose).filter(|(of, at, _)| *of == list && at.elapsed() < WAITS) { return Ok(v.clone()); }
        let v = waiting(n, who)?;
        let mut kept = self.waits.lock().unwrap();
        kept.retain(|_, (_, at, _)| at.elapsed() < WAITS);
        kept.insert(whose, (list, Instant::now(), v.clone()));
        Ok(v)
    }
}

/// Who is asked something and hasn't answered, by thread, as `currents whoami` and `sent --waiting` count it (questions.rs):
/// the viewer, and those the viewer asked.
fn waiting(n: &crate::node::Node, who: &Caller) -> Result<serde_json::Value, ApiError> {
    use crate::questions::Side;
    let mut out: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> = Default::default();
    for (side, me) in [(Side::ToMe, Some(currents_core::addr::norm(&who.name))), (Side::Mine, None)] {
        for q in n.questions(who, side, None)? {
            out.entry(q.row.shown_in().into_owned()).or_default().extend(me.clone().map_or(q.asked, |me| vec![me]));
        }
    }
    Ok(json!(out))
}

/// The operator's names file (config "ui_names"), as it is now: {} when there is none or it does not parse.
fn names(path: Option<&std::path::Path>) -> serde_json::Value {
    let read = path.and_then(|p| std::fs::read(p).ok()).filter(|b| b.len() <= 1 << 20);
    match read.and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()) {
        Some(v) if v.is_object() => v,
        _ => {
            static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if let Some(p) = path.filter(|_| !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed)) {
                tracing::warn!("ui_names {}: not a readable JSON object of at most 1 MiB; showing addresses", p.display());
            }
            json!({})
        }
    }
}

/// GET /ui/api/messages?current=ID&limit=N[&before=SEQ][&after=SEQ]: one current in display order (`before`/`after` are
/// the seq of a message in that order). `since=SEQ` instead returns what arrived after that seq, in arrival order, for
/// the page to merge into its own copy of the display order. The newest page also has `letter`, without its text: the
/// thread's newest private letter, however old, because the page says who gets an answer.
async fn messages(State(s): State<AppState>, Viewer(who): Viewer, RawQuery(raw): RawQuery) -> Result<Response, ApiError> {
    let p = params(&raw);
    let current = p.get("current").or_else(|| p.get("room")).ok_or_else(|| ApiError::new(400, "missing current"))?.clone();
    let num = |k: &str| p.get(k).and_then(|v| v.parse::<i64>().ok()).filter(|&v| v >= 0);
    let limit = num("limit").unwrap_or(60).clamp(1, 500);
    let since = num("since");
    let q = match (since, num("after")) {
        (Some(since), _) => Query { after: Some(since), limit: Some(limit), thread: Some(current.clone()), ..Default::default() },
        (None, Some(after)) => Query { after: Some(after), limit: Some(limit), ..Default::default() },
        (None, None) => Query { before: num("before"), latest: Some(limit), ..Default::default() },
    };
    let out = blocking(&s.node, move |n| {
        let (rows, more) = if since.is_some() { n.store.query(&q, &who, MAX_TEXT)? }
                           else { n.store.thread_causal(&current, &who, &q, MAX_TEXT)? };
        let info = n.current_view(&who, &current)?;
        let mut out = json!({ "current": info, "room": info, "messages": messages_json(n, &rows, &who), "more": more });
        // Letters the page has already may have got one since.
        if let Some(since) = since { out["reactions"] = json!(n.reactions_since(&who, &current, since)?); }
        if q.latest.is_some() && q.before.is_none() && !who.is_node_view() {
            if let Some(mut m) = n.store.last_letter(&current, &who)?.map(|r| r.to_message()) {
                // What the page says of it: who wrote it, and to whom.
                if let Some(o) = m.as_object_mut() { o.retain(|k, _| ["id", "seq", "from", "to", "sub", "mode", "kind"].contains(&k.as_str())); }
                out["letter"] = m;
            }
        }
        if who.is_node_view() { mask_json(&mut out); }
        Ok(out)
    }).await?;
    Ok(json_resp(out, 200))
}

/// GET /ui/api/search?q=WORDS[&from=][&limit=]: a line of each letter with these words, as GET /api/search gives an agent.
/// Nothing is marked as read by it. Not for a node view: what it masks could be found out by searching for it.
async fn search(State(s): State<AppState>, Viewer(who): Viewer, RawQuery(raw): RawQuery) -> Result<Response, ApiError> {
    if who.is_node_view() {
        return Err(ApiError::new(403, "a node view has no search in letters"));
    }
    let p = params(&raw);
    let ask = json!({ "q": p.get("q"), "from": p.get("from"), "limit": p.get("limit").and_then(|v| v.parse::<i64>().ok()) });
    let turn = tokio::time::timeout(PAUSE, s.ui.searches.clone().acquire_owned()).await.ok().and_then(Result::ok)
        .ok_or_else(|| ApiError::new(503, "this computer is busy with other searches just now; try again in some seconds"))?;
    // The turn ends with the work, also when nobody waits for the answer any more.
    Ok(json_resp(blocking(&s.node, move |n| { let _turn = turn; Ok(n.search(&who, &ask)?.json(n, &who)) }).await?, 200))
}

/// GET /ui/api/files/{id}: an attachment. With ?open=1 somebody opens it: it is fetched if it waited for that, and stays when
/// its writer is put out. Without, the page only shows what is here.
async fn file(State(s): State<AppState>, Viewer(who): Viewer, axum::extract::Path(id): axum::extract::Path<String>, RawQuery(raw): RawQuery, may: bool)
    -> Result<Response, ApiError> {
    if !currents_core::envelope::is_id(&id) {
        return Err(ApiError::new(404, "no such file"));
    }
    let opens = may && params(&raw).get("open").is_some_and(|v| v == "1");
    if opens { waits::for_file(&s.node, &id, &who).await?; }
    let place = s.ui.place().await?; // after the waiting, before it is read
    let (f, bytes) = blocking(&s.node, move |n| if opens { n.open_file(&id, &who) } else { n.download(&id, &who) }).await?;
    // Served only to the page's fetch (blob URLs), never rendered as a document.
    let mut r = (axum::http::StatusCode::OK, bytes).into_response();
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/octet-stream"));
    if let Ok(v) = HeaderValue::from_str(f["type"].as_str().unwrap_or("application/octet-stream")) {
        h.insert(header::HeaderName::from_static("x-file-type"), v);
    }
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("sandbox; default-src 'none'"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r.extensions_mut().insert(Arc::new(place)); // until it is sealed (`exchange`)
    Ok(r)
}

/// The text people read in a node view's JSON (messages, quotes, snippets, topics), through `mask`.
fn mask_json(v: &mut serde_json::Value) {
    match v {
        serde_json::Value::Object(o) => for (k, x) in o.iter_mut() {
            match x {
                serde_json::Value::String(t) if ["text", "snippet", "topic"].contains(&k.as_str()) => *t = mask(t),
                _ => mask_json(x),
            }
        },
        serde_json::Value::Array(a) => a.iter_mut().for_each(mask_json),
        _ => {}
    }
}

/// `text` with secret-shaped strings replaced by "[redacted]": API keys and tokens by their prefixes (sk-, hf_, ghp_,
/// github_pat_, xoxb-, AKIA, PASETO v4.local./v4.public.), the credential after "Bearer ", and key-sized random runs
/// (64+ hex digits, or 40+ base64 characters mixing upper case, lower case and digits).
pub fn mask(text: &str) -> String {
    const PREFIXES: [(&str, usize); 14] = [("sk-", 20), ("hf_", 20), ("ghp_", 20), ("gho_", 20), ("ghs_", 20), ("ghu_", 20),
        ("github_pat_", 30), ("xoxb-", 15), ("xoxp-", 15), ("xoxa-", 15), ("AKIA", 20), ("v4.local.", 30), ("v4.public.", 30),
        ("bearer ", 27)];
    let b = text.as_bytes();
    let word = |c: u8| c.is_ascii_alphanumeric() || b"-_.+/=~".contains(&c);
    let mut cuts: Vec<(usize, usize)> = Vec::new();
    for i in (0..b.len()).filter(|&i| i == 0 || !b[i - 1].is_ascii_alphanumeric()) {
        for (p, min) in PREFIXES {
            let at = &b[i..(i + p.len()).min(b.len())];
            if if p == "bearer " { at.eq_ignore_ascii_case(p.as_bytes()) } else { at == p.as_bytes() } {
                let mut end = (i + p.len()..b.len()).find(|&j| !word(b[j])).unwrap_or(b.len());
                while b[end - 1] == b'.' && end > i + p.len() {
                    end -= 1; // a sentence's full stop
                }
                if end - i >= min {
                    cuts.push((if p == "bearer " { i + p.len() } else { i }, end));
                }
            }
        }
    }
    // Runs of base64 (and hex) characters; dots split them, so dotted names and URLs stay readable.
    let run = |c: u8| c.is_ascii_alphanumeric() || b"+/=_-".contains(&c);
    let mut i = 0;
    while i < b.len() {
        let end = (i..b.len()).find(|&j| !run(b[j])).unwrap_or(b.len());
        let r = &b[i..end];
        let has = |f: fn(&u8) -> bool| r.iter().any(f);
        let slashes = r.iter().filter(|&&c| c == b'/').count();
        if (r.len() >= 64 && r.iter().all(u8::is_ascii_hexdigit))
            || (r.len() >= 40 && has(u8::is_ascii_uppercase) && has(u8::is_ascii_lowercase) && has(u8::is_ascii_digit)
                && slashes * 16 <= r.len()) {
            cuts.push((i, end));
        }
        i = end + 1;
    }
    cuts.sort();
    let (mut out, mut at) = (String::with_capacity(text.len()), 0);
    for (s, e) in cuts {
        if s < at {
            at = at.max(e);
            continue;
        }
        out.push_str(&text[at..s]);
        out.push_str("[redacted]");
        at = e;
    }
    out.push_str(&text[at..]);
    out
}

#[cfg(test)]
pub(crate) mod client {
    use super::*;

    pub fn seal_request(k: &str, t: i64, rid: &str, path: &str, body: Option<serde_json::Value>) -> Vec<u8> {
        let (id, request, _) = derive(&currents_core::b64u_decode(k).unwrap());
        let req = json!({ "t": t, "r": rid, "p": path, "b": body });
        [&id[..], &seal(&request, &id, &[&serde_json::to_vec(&req).unwrap()], 1024)].concat()
    }

    pub fn open_answer(k: &str, sealed: &[u8]) -> Option<(serde_json::Value, Vec<u8>)> {
        let (id, _, answer) = derive(&currents_core::b64u_decode(k).unwrap());
        let plain = open(&answer, &id, sealed)?;
        let head = unframe(&plain)?;
        Some((serde_json::from_slice(head).ok()?, plain[4 + head.len()..].to_vec()))
    }
}

#[cfg(test)]
mod tests {
    use super::{derive, frame, fresh, mask, open, seal, unframe, FRESH_MS, MIN_ANSWER};

    #[test]
    fn a_request_is_of_now_or_it_is_not_whatever_number_it_is_dated() {
        let now = currents_core::now_millis();
        for t in [now, now - FRESH_MS, now + FRESH_MS] { assert!(fresh(now, t), "{}", t - now); }
        for t in [now - FRESH_MS - 1, now + FRESH_MS + 1, 0, i64::MAX, i64::MIN, now.wrapping_add(i64::MIN)] { assert!(!fresh(now, t), "{t}"); }
    }

    #[test]
    fn sealed_frames_pad_to_a_power_of_two_and_open_only_under_their_key_and_id() {
        assert_eq!(frame(vec![], &[], 1024).len(), 1024);
        assert_eq!(frame(vec![], &[&[7u8; 1021]], 1024).len(), 2048);
        assert_eq!(unframe(&frame(vec![], &[b"hel", b"lo"], 64)), Some(&b"hello"[..]));
        assert_eq!(unframe(&[0, 0, 0, 9, 1, 2]), None);
        let (id, request, answer) = derive(&[0u8; 32]);
        let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
        assert_eq!(hex(&id), "c9399d5fd8a4fca9fe8dc566eb763a48", "as the page's WebCrypto derives it");
        assert_eq!(hex(&request[..]), "00942cc7720cfffe9cf78eb7d5b20ba1e39753376a758354978ddc060f10a1f4");
        assert_eq!(hex(&answer[..]), "24fb42f256694cf97ab6e80d5b74a5b352790e57b1848eabae4d6cf0366aa92e");
        let (other_id, _, other) = derive(b"another key");
        let sealed = seal(&answer, &id, &[b"mail text"], MIN_ANSWER);
        assert_eq!(sealed.len(), 12 + MIN_ANSWER + 16);
        assert!(!sealed.windows(9).any(|w| w == b"mail text"));
        assert_eq!(open(&answer, &id, &sealed).as_deref(), Some(&b"mail text"[..]));
        let mut bad = sealed.clone();
        bad[40] ^= 1;
        for (k, i, s) in [(&request, &id, &sealed), (&other, &id, &sealed), (&answer, &other_id, &sealed), (&answer, &id, &bad)] {
            assert!(open(k, i, s).is_none());
        }
    }

    /// What others write goes into the page as text: nothing in it makes HTML of a string, and the browser runs only the
    /// one script and style that the policy names.
    #[tokio::test]
    async fn the_page_makes_no_html_and_runs_only_its_own_script() {
        let r = super::page().await;
        let policy = r.headers()["content-security-policy"].to_str().unwrap().to_string();
        assert!(!policy.contains("unsafe") && policy.contains("default-src 'none'; script-src 'sha256-") && policy.contains("style-src 'sha256-"), "{policy}");
        assert!(["frame-ancestors 'none'", "base-uri 'none'", "form-action 'none'", "connect-src 'self'"].iter().all(|p| policy.contains(p)), "{policy}");
        assert_eq!((&r.headers()["x-frame-options"], &r.headers()["cross-origin-opener-policy"]), (&"DENY".parse().unwrap(), &"same-origin".parse().unwrap()));
        let page = super::PAGE.as_str();
        assert!(!page.contains('\r') && page.matches("<script").count() == 1 && page.matches("<style").count() == 1);
        assert_eq!(r.headers()["x-dns-prefetch-control"], "off");
        // Once: an HTML file is read into a document that is never shown, and only text comes out of it (htmlView).
        assert_eq!((page.matches("DOMParser").count(), page.matches("new DOMParser().parseFromString(some, 'text/html').body, out);").count()), (1, 1));
        for no in ["innerHTML", "outerHTML", "insertAdjacentHTML", "document.write", "createContextualFragment", "importNode", "adoptNode", "el('iframe", "srcdoc", "eval(", "new Function",
                   "setAttribute('on", " style=\"", " onclick=\"", " onload=\"", "javascript:"] {
            assert!(!page.contains(no), "{no}");
        }
    }

    /// Someone who just joined has no ML-KEM key here yet: a group made in the page waits for it, as a letter does.
    #[tokio::test]
    async fn a_new_group_waits_for_a_members_key() {
        use super::{AppState, Bytes, Poster, State};
        let (mac, pod, _ops, bob) = crate::node::tests::sealed_net();
        mac.store.conn().execute("DELETE FROM identity_kems", []).unwrap();
        let seed = std::sync::Arc::new(mac.local_key(&bob).unwrap().1);
        let mac = std::sync::Arc::new(mac);
        let s = AppState { node: mac.clone(), ui: Default::default(), streams: Default::default(), sockets: Default::default(), addresses: Default::default() };
        let later = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            for r in pod.kem_records(None) { mac.store.put_identity_kem(&r, false).unwrap(); }
        });
        let made = super::new_current(State(s), Poster(bob, seed), Bytes::from_static(br#"{"name":"plan","members":["dana"]}"#)).await;
        later.join().unwrap();
        assert_eq!(made.map(|r| r.status().as_u16()).map_err(|e| e.message), Ok(201));
    }

    /// The pages of a computer search one after the other, and a view of the whole node, which masks secrets, not at all.
    #[tokio::test]
    async fn one_search_at_a_time_and_none_for_a_node_view() {
        use super::{search, AppState, Caller, RawQuery, State, Viewer};
        let (node, alice, _, _, _rx) = crate::node::tests::setup();
        let who = Caller { key: currents_core::keys::fmt_key(&alice.public()), name: "a.alice".into(), sub: "agent:alice@t".into(), exp_ms: i64::MAX };
        let s = AppState { node: std::sync::Arc::new(node), ui: Default::default(), streams: Default::default(), sockets: Default::default(), addresses: Default::default() };
        let ask = |who: &Caller| search(State(s.clone()), Viewer(who.clone()), RawQuery(Some("q=beans".into())));
        assert_eq!(ask(&who).await.map(|r| r.status().as_u16()).map_err(|e| e.message), Ok(200));
        let other = s.ui.searches.clone().try_acquire_owned().expect("the turn was given back");
        let beside = tokio::time::timeout(std::time::Duration::from_millis(300), ask(&who)).await;
        assert!(beside.is_err(), "beside another one");
        drop(other);
        assert_eq!(ask(&who).await.map(|r| r.status().as_u16()).map_err(|e| e.message), Ok(200));
        let node_view = Caller::node_view(i64::MAX);
        assert_eq!(ask(&node_view).await.map(|_| ()).unwrap_err().status, 403);
    }

    /// A large request is known by its first 16 bytes, however they are cut into pieces on the way.
    #[tokio::test]
    async fn a_large_request_is_known_by_its_id_however_it_is_cut() {
        use super::{take_body, AppState, Body, Bytes, Caller, SMALL};
        let (node, alice, _, _, _rx) = crate::node::tests::setup();
        let who = Caller { key: currents_core::keys::fmt_key(&alice.public()), name: "a.alice".into(), sub: "agent:alice@t".into(), exp_ms: i64::MAX };
        let s = AppState { node: std::sync::Arc::new(node), ui: Default::default(), streams: Default::default(), sockets: Default::default(), addresses: Default::default() };
        let (key, _) = s.ui.open(who, Some(alice));
        let id = derive(&currents_core::b64u_decode(&key).unwrap()).0;
        let whole = [&id[..], &vec![7u8; SMALL + 100]].concat();
        for cut in [0, 1, 8, 15, 16, 17, 100] {
            let send = |b: &[u8]| {
                let parts: Vec<Result<Bytes, std::io::Error>> = vec![Ok(Bytes::copy_from_slice(&b[..cut])), Ok(Bytes::copy_from_slice(&b[cut..]))];
                Body::from_stream(futures::stream::iter(parts))
            };
            let got = take_body(&s, send(&whole), true).await;
            assert!(got.is_ok_and(|(b, permit)| b == whole && permit.is_some()), "cut after {cut}");
            let mut other = whole.clone();
            other[0] ^= 1;
            assert_eq!(take_body(&s, send(&other), true).await.map(|_| ()).unwrap_err().status, 401, "cut after {cut}");
        }
    }

    /// Large requests and answers of the page are opened and sealed beside the async workers: on one, a debug build stops.
    #[tokio::test]
    async fn a_large_request_keeps_no_worker_busy() {
        use super::{exchange, AppState, Body, Caller, MUCH};
        let (node, alice, _, _, _rx) = crate::node::tests::setup();
        let who = Caller { key: currents_core::keys::fmt_key(&alice.public()), name: "a.alice".into(), sub: "agent:alice@t".into(), exp_ms: i64::MAX };
        let s = AppState { node: std::sync::Arc::new(node), ui: Default::default(), streams: Default::default(), sockets: Default::default(), addresses: Default::default() };
        let (key, _) = s.ui.open(who, Some(alice));
        let (id, request, answer) = derive(&currents_core::b64u_decode(&key).unwrap());
        let data = currents_core::b64u(&vec![7u8; 8 * MUCH]);
        let ask = serde_json::json!({ "r": "0123456789abcdef", "t": currents_core::now_millis(), "p": "/ui/api/files", "b": { "name": "a.txt", "type": "text/plain", "data": data } });
        let sealed = tokio::task::spawn_blocking(move || seal(&request, &id, &[ask.to_string().as_bytes()], MIN_ANSWER)).await.unwrap();
        let r = exchange(s, Body::from([&id[..], &sealed].concat()), true).await;
        assert_eq!(r.status(), 200);
        let bytes = axum::body::to_bytes(r.into_body(), 1 << 24).await.unwrap();
        let plain = open(&answer, &id, &bytes).unwrap();
        assert!(String::from_utf8_lossy(&plain).contains("\"s\":201"), "{}", String::from_utf8_lossy(&plain));
    }

    /// However many views one agent opens, everybody else's stay.
    #[test]
    fn no_agent_pushes_out_the_views_of_another() {
        use super::{Caller, Seed, Sessions, MAX_SESSIONS, SESSIONS_EACH};
        let ui = Sessions::default();
        let who = |n: &str, exp: i64| Caller { key: format!("key of {n}"), name: n.into(), sub: format!("agent:{n}"), exp_ms: currents_core::now_millis() + exp };
        let id = |k: &str| derive(&currents_core::b64u_decode(k).unwrap()).0;
        let bob = id(&ui.open(who("bob", 3_600_000), Some(Seed::generate())).0);  // of all of them it ends first
        let eves: Vec<_> = (0..300).map(|i| id(&ui.open(who("eve", 4_000_000 + i), Some(Seed::generate())).0)).collect();
        assert!(ui.knows(&bob) && ui.count() == 1 + SESSIONS_EACH);
        assert!(!ui.knows(&eves[0]) && ui.knows(&eves[299]), "eve's own oldest make room");
        for i in 0..MAX_SESSIONS { ui.open(who(&format!("guest{}", i / 20), 5_000_000), None); }
        assert!(ui.knows(&bob) && ui.count() == MAX_SESSIONS, "{}", ui.count());
    }

    /// Whoever sends without a live view's id is answered at once and holds no connection; with one, a slow line will do.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_slow_sender_holds_a_place_only_with_a_live_view() {
        use super::{take_body, AppState, Body, Bytes, Caller, Duration, Instant};
        let (node, alice, _, _, _rx) = crate::node::tests::setup();
        let who = Caller { key: currents_core::keys::fmt_key(&alice.public()), name: "a.alice".into(), sub: "agent:alice@t".into(), exp_ms: i64::MAX };
        let s = AppState { node: std::sync::Arc::new(node), ui: Default::default(), streams: Default::default(), sockets: Default::default(), addresses: Default::default() };
        let id = derive(&currents_core::b64u_decode(&s.ui.open(who, Some(alice)).0).unwrap()).0;
        // FIRST, and then PIECES of N bytes, one each 100 ms.
        let slowly = |first: Vec<u8>, pieces: usize, n: usize| Body::from_stream(futures::stream::unfold((Some(first), pieces), move |(first, left)| async move {
            if let Some(f) = first { return Some((Ok::<_, std::io::Error>(Bytes::from(f)), (None, left))); }
            if left == 0 { return None; }
            tokio::time::sleep(Duration::from_millis(100)).await;
            Some((Ok(Bytes::from(vec![0; n])), (None, left - 1)))
        }));
        let t = Instant::now();
        let e = take_body(&s, slowly(vec![7; 16], 10_000, 1), true).await.err().unwrap();
        assert!(e.status == 401 && t.elapsed() < Duration::from_secs(8), "{} after {:?}", e.status, t.elapsed());
        let t = Instant::now();
        let e = take_body(&s, slowly(vec![7; 3], 10_000, 0), true).await.err().unwrap();
        assert!(e.status == 408 && t.elapsed() < Duration::from_secs(15), "{} after {:?}", e.status, t.elapsed());
        // 20 kB a second for 20 seconds, longer than any pause may be; and a trickle under a live view, which ends.
        let (got, _) = take_body(&s, slowly(id.to_vec(), 200, 2_000), true).await.map_err(|e| e.message).unwrap();
        assert_eq!(got.len(), 16 + 400_000);
        let t = Instant::now();
        let e = take_body(&s, slowly(id.to_vec(), 10_000, 1), true).await.err().unwrap();
        assert!(e.status == 408 && t.elapsed() < Duration::from_secs(25), "{} after {:?}", e.status, t.elapsed());
    }

    /// An answer that nobody takes gives its room back.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_answer_that_nobody_takes_is_dropped() {
        use super::{body_of, turn, Duration, Semaphore};
        let room = std::sync::Arc::new(Semaphore::new(4));
        let body = body_of(vec![1; 200_000], turn(&room, 4).await.map_err(|e| e.message).unwrap(), Duration::from_millis(400));
        assert_eq!(room.available_permits(), 0);
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(room.available_permits(), 4);
        assert!(axum::body::to_bytes(body, 1 << 20).await.is_err(), "and its reader hears that it broke off");
        let body = body_of(vec![1; 200_000], turn(&room, 4).await.map_err(|e| e.message).unwrap(), Duration::from_secs(60));
        assert_eq!(axum::body::to_bytes(body, 1 << 20).await.unwrap().len(), 200_000);
        assert_eq!(room.available_permits(), 4);
    }

    #[test]
    fn masks_secret_shaped_strings_only() {
        let hex64 = "ab".repeat(32);
        for (text, want) in [
            ("key sk-proj-abcdefghijklmnopqrstuvwx1234 ok", "key [redacted] ok"),
            ("export OPENAI=sk-abcdefghijklmnopqrstu", "export OPENAI=[redacted]"),
            ("hf_AbCdEfGhIjKlMnOpQrStUv and ghp_abcdefghijklmnopqrstuvwxyz0123456789", "[redacted] and [redacted]"),
            ("github_pat_11ABCDEFG0123456789_abcdefghijklmnop", "[redacted]"),
            ("slack xoxb-1234-5678-abcdefghij.", "slack [redacted]."),
            ("aws AKIAIOSFODNN7EXAMPLE", "aws [redacted]"),
            ("Authorization: Bearer abcdefghijklmnopqrstuvwxyz", "Authorization: Bearer [redacted]"),
            ("tok v4.public.eyJzdWIiOiJhZ2VudDphbGljZSJ9abcdefghij", "tok [redacted]"),
            ("v4.local.AAAABBBBCCCCDDDDEEEEFFFFGGGG", "[redacted]"),
            (&format!("seed {hex64}"), "seed [redacted]"),
            ("b64 Zm9vYmFyYmF6cXV4MTIzNDU2Nzg5MEFCQ0RFRkdISUpL==", "b64 [redacted]"),
        ] {
            assert_eq!(mask(text), want, "{text}");
        }
        // Ordinary text, commit hashes, URLs, short ids and words that merely start like a prefix stay.
        for keep in ["see commit 35e44e4c0ffee0123456789abcdef0123456789a today", "sk-learn and hf_hub", "Bearer of bad news",
                     "https://github.com/example/currents/blob/main/crates/currents-node/src/ui.rs#L10",
                     "mail 3f9a2c1b from alice/plan", "ünïcødé text, emoji \u{1F600}, and AKIA alone",
                     "a_very_long_snake_case_identifier_name_without_digits_at_all"] {
            assert_eq!(mask(keep), keep);
        }
        assert_eq!(mask("sk-abcdefghijklmnopqrstuvwxyz Bearer sk-abcdefghijklmnopqrstuvwxyz"), "[redacted] Bearer [redacted]");
    }
}
