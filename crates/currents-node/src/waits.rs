//! Waiting for what comes with a sync: the key of somebody a letter goes to, or an attachment that is fetched once somebody
//! opens it. Who waits holds no thread meanwhile, so it keeps nobody else from an answer, and only so many wait at once.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::time::{sleep, Instant};

use crate::api::blocking;
use crate::node::{ApiError, Caller, Node, KEY_COMING, NO_KEM};

/// How many wait at once: of one agent, and of all.
const EACH: usize = 8;
const ALL: usize = 128;
/// How long for a key, and for an attachment.
const KEY_WAIT: Duration = Duration::from_secs(20);
const FILE_WAIT: Duration = Duration::from_secs(25);

/// Who waits, by the agent's key, and with how many requests.
#[derive(Default)]
pub struct Waiting(Mutex<HashMap<String, usize>>);

/// One that waits, until it is dropped.
struct Place { node: Arc<Node>, key: String }

impl Place {
    /// None: enough wait already.
    fn take(node: &Arc<Node>, who: &Caller) -> Option<Place> {
        let mut all = node.waiting.0.lock().unwrap();
        if all.get(&who.key).is_some_and(|n| *n >= EACH) || all.values().sum::<usize>() >= ALL { return None; }
        *all.entry(who.key.clone()).or_default() += 1;
        Some(Place { node: node.clone(), key: who.key.clone() })
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut all = self.node.waiting.0.lock().unwrap();
        if let Some(n) = all.get_mut(&self.key) { *n -= 1; }
        all.retain(|_, n| *n > 0);
    }
}

/// Whether E says that a key is missing which the next sync may bring: a reader's ML-KEM key (503 NO_KEM), or the key of
/// somebody who was let in (`key_is_coming`).
pub fn key_may_come(e: &ApiError) -> bool {
    e.status == 503 && e.message.starts_with(NO_KEM) || e.message.ends_with(KEY_COMING)
}

/// Every send (API, /ui, MCPL, the operations on currents) goes through here: F, and while a key it needs may still come, a
/// sync and F again, up to KEY_WAIT. It goes on when whoever asked no longer waits for the answer.
pub async fn for_key<T: Send + 'static>(node: &Arc<Node>, who: &Caller, f: impl Fn(&Node) -> Result<T, ApiError> + Send + Sync + 'static)
                                        -> Result<T, ApiError> {
    let (node, who, f) = (node.clone(), who.clone(), Arc::new(f));
    tokio::spawn(async move {
        let until = Instant::now() + KEY_WAIT;
        let mut place = None;
        loop {
            let again = f.clone();
            let e = match blocking(&node, move |n| again(n)).await {
                Err(e) if key_may_come(&e) => e,
                done => return done,
            };
            if place.is_none() { place = Place::take(&node, &who); }
            if place.is_none() || Instant::now() >= until {
                return blocking(&node, move |n| Err(n.or_no_way(e))).await;
            }
            node.resync.notify_one();
            sleep(Duration::from_secs(1)).await;
        }
    }).await.map_err(|e| ApiError::from(anyhow::anyhow!(e)))?
}

/// Before WHO opens the attachment ID (`Node::open_file`): if it is fetched only for that, waits until it is here, up to
/// FILE_WAIT. Whether WHO may have it is not said here.
pub async fn for_file(node: &Arc<Node>, id: &str, who: &Caller) -> Result<(), ApiError> {
    let (i, w) = (id.to_string(), who.clone());
    if !blocking(node, move |n| n.ask_for_file(&i, &w)).await? { return Ok(()); }
    let Some(_place) = Place::take(node, who) else {
        return Err(ApiError::new(503, "that file is asked for from its computer now, and many wait for one here already: try again in a minute"));
    };
    let until = Instant::now() + FILE_WAIT;
    while Instant::now() < until {
        node.resync.notify_one();
        for _ in 0..10 {
            sleep(Duration::from_millis(300)).await;
            let i = id.to_string();
            if blocking(node, move |n| Ok(n.store.holds_blob(&i)?)).await? { return Ok(()); }
        }
    }
    let i = id.to_string();
    blocking(node, move |n| {
        let from = n.store.blob_writer(&i)?.map(|k| n.host_name(&currents_core::keys::fmt_key(&k))).unwrap_or_default();
        Err(ApiError::new(404, format!("that file is fetched only once somebody opens it, and it has not come yet: the computer {from} has to be on. \
                                        It is asked for from now on; try again later")))
    }).await
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    use serde_json::json;

    use super::*;
    use crate::node::tests::{callers, certified, homes, sealed_net};

    /// Every send path tries again while a reader's key may still sync (and asks for a sync), and after no other error.
    #[tokio::test]
    async fn only_a_missing_key_is_waited_for() {
        let (mac, _pod, _ops, bob) = sealed_net();
        let (mac, tries) = (Arc::new(mac), Arc::new(AtomicUsize::new(0)));
        let t = tries.clone();
        let got = for_key(&mac, &bob, move |_| match t.fetch_add(1, Relaxed) + 1 {
            n if n < 3 => Err(ApiError::new(503, format!("{NO_KEM}node pod yet"))),
            n => Ok(n),
        }).await;
        assert_eq!(got.unwrap(), 3);
        let t = tries.clone();
        let e = for_key(&mac, &bob, move |_| -> Result<(), ApiError> { t.fetch_add(1, Relaxed); Err(ApiError::new(503, "busy")) }).await.unwrap_err();
        assert_eq!((e.message.as_str(), tries.load(Relaxed)), ("busy", 4));
        assert!(mac.waiting.0.lock().unwrap().is_empty(), "nobody waits any more");
    }

    /// The first thing after a join is a letter, and the other's key comes a few seconds later with a sync.
    #[tokio::test]
    async fn a_letter_to_somebody_let_in_waits_for_their_key() {
        let (mac, _, _, _) = homes();
        let [eve] = callers(&mac, ["h.eve"]);
        // "dana" is on the trust file, and no key for it is here yet. The tool `send` and a DM.
        for body in [json!({ "to": "dana", "text": "hello" }), json!({ "to": "dana", "text": "hello", "thread": currents_core::current::dm_id("dana", "h.eve") })] {
            let e = mac.send(&eve, &body).err().unwrap();
            assert!(e.status == 409 && e.message.starts_with("dana's key has not reached this node yet"), "{}", e.message);
        }
        let mac = Arc::new(mac);
        // Nobody waits for a name that no node was given: under a prefix, or unknown.
        for (to, status) in [("ops.typo", 400), ("nobody", 400)] {
            let (tries, me) = (Arc::new(AtomicUsize::new(0)), eve.clone());
            let t = tries.clone();
            let e = for_key(&mac, &eve, move |n| { t.fetch_add(1, Relaxed); n.send(&me, &json!({ "to": to, "text": "hello" })) }).await.err().unwrap();
            assert_eq!((e.status, tries.load(Relaxed)), (status, 1), "{}", e.message);
        }
        let node = mac.clone();
        let comes = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(1500));
            certified(&node, "dana");
        });
        let me = eve.clone();
        let p = for_key(&mac, &eve, move |n| n.send(&me, &json!({ "to": "dana", "text": "hello" }))).await;
        comes.join().unwrap();
        assert_eq!(p.unwrap().row.readers.as_deref(), Some(",dana,h.eve,"));
    }

    /// So many wait at once, of one agent and of all; the next hears at once what it would have waited for.
    #[tokio::test]
    async fn only_so_many_wait_at_once() {
        let (mac, _, _, _) = homes();
        let [eve, finn] = callers(&mac, ["h.eve", "h.finn"]);
        let mac = Arc::new(mac);
        let places: Vec<Place> = (0..EACH).map(|_| Place::take(&mac, &eve).unwrap()).collect();
        let began = Instant::now();
        let me = eve.clone();
        let e = for_key(&mac, &eve, move |n| n.send(&me, &json!({ "to": "dana", "text": "hello" }))).await.err().unwrap();
        assert!(e.status == 409 && e.message.ends_with(KEY_COMING) && began.elapsed() < Duration::from_secs(5), "{}: {:?}", e.message, began.elapsed());
        let other = Place::take(&mac, &finn);
        assert!(other.is_some(), "another agent still may");
        drop(places);
        let many: Vec<Place> = (0..ALL).map_while(|i| Place::take(&mac, &Caller { key: format!("k{i}"), ..finn.clone() })).collect();
        assert_eq!(many.len(), ALL - 1);
        assert!(Place::take(&mac, &eve).is_none());
        drop((many, other));
        assert!(mac.waiting.0.lock().unwrap().is_empty());
    }
}
