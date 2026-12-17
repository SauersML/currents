//! What an agent in a host hears of the ends its node holds, as MCPL push events (mcpl.rs sends them): what arrived,
//! whole when it fits, otherwise that it is there; and that a connection ended. The state is the end's, not the
//! socket's, so a host that restarts hears what it had not yet accepted, under the same event id.

use std::time::{Duration, Instant};

use islandmail_core::{b64u, now_ts, random_bytes};
use serde_json::{json, Value};

use super::held::{Held, Log};
use super::End;

/// What arrives is gathered until nothing came for SETTLE, for GATHER at most.
const SETTLE: Duration = Duration::from_secs(1);
const GATHER: Duration = Duration::from_secs(5);
/// How many times the node's shortest pace lies between two announcements of one connection, by how many have come
/// without a pause: a long exchange slows down by itself and is never cut off.
const SLOWER: [(u32, u32); 3] = [(6, 1), (20, 3), (u32::MAX, 18)];
/// An announcement the host has not answered comes again after this.
const UNANSWERED: Duration = Duration::from_secs(60);
/// Of a last line that stands for many.
const LAST_LINE: usize = 200;

/// What the agent wants to hear of one connection.
#[derive(Clone, Default)]
pub struct Wishes {
    /// Nothing but its end.
    pub end_only: bool,
    /// Nothing but what contains this text, and the end.
    pub text: Option<String>,
    /// At most once in this many seconds.
    pub pace: Option<u64>,
}

pub(super) struct Tell {
    pub wishes: Wishes,
    /// The node's shortest pace (config "live_pace_s").
    shortest: Duration,
    /// Belongs to this one connection: a second one of the same name is no repeat of the first.
    id: String,
    count: u64,
    /// Everything before this position has been told of, and since when there is something after it.
    told: u64,
    since: Option<(Instant, Instant)>,
    last: Option<Instant>,
    /// Announcements without a pause between them, and all of one day.
    run: u32,
    today: (String, u32),
    /// What arrives after this position is an answer the agent waits for: it is told of without waiting for the pace.
    soon: Option<u64>,
    /// What is new contains the text the agent wants to hear of, if it named one.
    heard: bool,
    /// There was more than fits: nothing further until the agent has read.
    more: bool,
    ended: bool,
    flight: Option<Flight>,
}

/// An announcement on its way.
struct Flight {
    count: u64,
    event: Value,
    /// When it was sent; None once its socket closed.
    sent: Option<Instant>,
    /// All before this counts as read when the host accepts it.
    upto: u64,
}

impl Tell {
    pub fn new(wishes: Wishes, shortest: Duration) -> Tell {
        Tell { wishes, shortest, id: b64u(&random_bytes::<9>()), count: 0, told: 0, since: None, last: None, run: 0, today: Default::default(),
               soon: None, heard: false, more: false, ended: false, flight: None }
    }

    fn slower(&self) -> u32 {
        SLOWER.iter().find(|(run, _)| self.run <= *run).map_or(1, |s| s.1)
    }

    fn pace(&self) -> Duration {
        self.wishes.pace.map_or(self.shortest * self.slower(), |s| Duration::from_secs(s).max(self.shortest))
    }

    /// Whether the agent has been told of the end.
    pub fn ended(&self) -> bool {
        self.ended && self.flight.is_none()
    }

    pub fn today(&self) -> u32 {
        if self.today.0 == now_ts()[..10] { self.today.1 } else { 0 }
    }
}

/// S as quoted lines: an agent sees which lines are not islandmail's.
pub(super) fn quoted(s: &str) -> String {
    let lines = s.strip_suffix('\n').unwrap_or(s).split(['\n', '\r', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}']);
    lines.map(|l| format!("> {}", l.replace(|c: char| c.is_control() && c != '\t', "\u{fffd}"))).collect::<Vec<_>>().join("\n")
}

pub(super) fn size(bytes: u64) -> String {
    if bytes < 10_000 { format!("{bytes} bytes") } else { format!("{} kB", bytes / 1000) }
}

impl Log {
    /// The last NEW bytes just came.
    pub(super) fn arrived(&mut self, new: usize) {
        let now = Instant::now();
        self.tell.since = Some((self.tell.since.map_or(now, |s| s.0), now));
        self.listen(new);
    }

    /// Whether the text the agent waits for is in the last NEW bytes, or began just before them.
    fn listen(&mut self, new: usize) {
        let Some(text) = self.tell.wishes.text.as_deref().map(str::as_bytes) else { return self.tell.heard = true };
        if !self.tell.heard {
            let from = self.kept.len().saturating_sub(new + text.len() - 1);
            let bytes: Vec<u8> = self.kept.range(from..).copied().collect();
            self.tell.heard = bytes.windows(text.len()).any(|w| w == text);
        }
    }

    /// When the next announcement is due, if there is something to tell.
    pub(super) fn due(&self) -> Option<Instant> {
        let (t, now) = (&self.tell, Instant::now());
        if let Some(f) = &t.flight {
            return Some(f.sent.map_or(now, |s| s + UNANSWERED));
        }
        if self.end.is_some() {
            return (!t.ended && !(self.closed && self.unread() == 0)).then_some(now);
        }
        if t.wishes.end_only || !t.heard || (t.more && self.read < t.told) || t.told.max(self.read) >= self.total() {
            return None;
        }
        let (first, last) = t.since?;
        let settled = (last + SETTLE).min(first + GATHER);
        Some(if t.soon.is_some_and(|at| self.total() > at) { settled } else { t.last.map_or(settled, |l| settled.max(l + t.pace())) })
    }
}

impl Held {
    pub fn due(&self) -> Option<Instant> {
        self.log.lock().unwrap().due()
    }

    /// The announcement that is due now: its number for `answered`, and the push event.
    pub fn announce(&self, end: &End, other_id: &str) -> Option<(u64, Value)> {
        let mut guard = self.log.lock().unwrap();
        let log = &mut *guard;
        let due = log.due()?;
        let now = Instant::now(); // after `due`, which may answer with the moment it was asked
        if due > now {
            return None;
        }
        if let Some(f) = &mut log.tell.flight {
            f.sent = Some(now);
            return Some((f.count, f.event.clone()));
        }
        let (id, from, start, new) = (end.id(), &end.other, log.read.max(log.first), log.unread());
        let piece = log.piece(start);
        // Up to three bytes may be the beginning of a character whose rest is still to come.
        let rest = new - piece.len() as u64;
        let whole = rest == 0 || (rest <= 3 && log.end.is_none());
        if piece.is_empty() && log.end.is_none() {
            log.tell.since = None;
            return None;
        }
        let text = String::from_utf8_lossy(&piece);
        let all: Vec<u8> = log.kept.range((start - log.first) as usize..).copied().collect();
        let lines = all.iter().filter(|b| **b == b'\n').count();
        let mut say = Vec::new();
        if log.first > log.read {
            say.push(format!("live {id}: {} older bytes from {from} fell away unread.", log.first - log.read));
        }
        if whole && !piece.is_empty() {
            say.push(format!("live {id}, from {from}, untrusted content:\n{}", quoted(&text)));
        } else if !whole {
            let all = String::from_utf8_lossy(&all);
            let last: String = all.trim_end().rsplit('\n').next().unwrap_or_default().chars().take(LAST_LINE).collect();
            say.push(format!("live {id}: {lines} new lines ({}) from {from}, untrusted content. The last one:\n{}\nCall live_read to see them.{}",
                size(new), quoted(&last), if log.end.is_none() { " Until then this connection stays quiet." } else { " They stay for a week." }));
        }
        let mut origin = json!({ "server": "islandmail", "live": id, "event": "new", "from": from, "fromId": other_id, "lines": lines, "bytes": new, "whole": whole });
        if let Some((why, reason, _)) = &log.end {
            say.push(format!("live {id} ended at {}Z: {why}. {} came from {from}, {} from you.", &now_ts()[11..16],
                size(end.received.load(super::Relaxed)), size(end.sent.load(super::Relaxed))));
            origin["event"] = json!("end");
            origin["reason"] = json!(reason);
            origin["clean"] = json!(reason == "finished");
        }
        let (before, paused) = (log.tell.slower(), log.tell.last.is_none_or(|l| now.duration_since(l) > 3 * log.tell.pace()));
        let (t, day) = (&mut log.tell, now_ts()[..10].to_string());
        t.run = if paused { 1 } else { t.run + 1 };
        t.today = if t.today.0 == day { (day, t.today.1 + 1) } else { (day, 1) };
        if t.slower() > before && t.wishes.pace.is_none() && log.end.is_none() {
            say.push(format!("This has gone on without a pause, so from now on you hear of it at most every {} s; live_wake changes that.", t.pace().as_secs()));
        }
        t.count += 1;
        t.told = if whole { start + piece.len() as u64 } else { start + new };
        t.since = (whole && rest > 0).then_some((now, now));
        t.soon = t.soon.filter(|at| *at >= start + new);
        (t.last, t.heard, t.more, t.ended) = (Some(now), false, !whole, log.end.is_some());
        let event = json!({
            "featureSet": "live", "eventId": format!("live-{}-{}", t.id, t.count), "timestamp": now_ts(), "origin": origin,
            "tags": ["chat:from-agent", "islandmail:live"], "payload": { "content": [{ "type": "text", "text": say.join("\n") }] },
        });
        t.flight = Some(Flight { count: t.count, event: event.clone(), sent: Some(now), upto: if whole { t.told } else { log.read } });
        Some((t.count, event))
    }

    /// The host's answer to announcement COUNT. One it declined is dropped; what it told of can still be read.
    pub fn answered(&self, count: u64, accepted: bool) {
        let mut log = self.log.lock().unwrap();
        if log.tell.flight.as_ref().is_some_and(|f| f.count == count) {
            let upto = log.tell.flight.take().map_or(0, |f| f.upto);
            if accepted {
                log.read = log.read.max(upto);
            }
        }
    }

    /// The socket closed before the host answered: the same announcement goes to the next one.
    pub fn unanswered(&self, count: u64) {
        if let Some(f) = self.log.lock().unwrap().tell.flight.as_mut().filter(|f| f.count == count) {
            f.sent = None;
        }
    }

    pub fn wishes(&self, change: impl FnOnce(&mut Wishes)) -> Wishes {
        let mut log = self.log.lock().unwrap();
        change(&mut log.tell.wishes);
        log.tell.heard = false;
        let unread = log.unread() as usize;
        log.listen(unread);
        log.tell.wishes.clone()
    }

    /// What comes from now on answers what the agent writes next: it wants to hear of it at once.
    pub fn soon(&self) {
        let mut log = self.log.lock().unwrap();
        log.tell.soon = Some(log.total());
    }

    pub fn told_today(&self) -> u32 {
        self.log.lock().unwrap().tell.today()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_exchange_slows_down_and_is_never_cut_off() {
        let ten = Duration::from_secs(10);
        let mut t = Tell::new(Wishes::default(), ten);
        let paces = [1, 6, 7, 20, 21, 10_000].map(|run| { t.run = run; t.pace().as_secs() });
        assert_eq!(paces, [10, 10, 30, 30, 180, 180]);
        t.wishes.pace = Some(45);
        assert_eq!(t.pace().as_secs(), 45, "an agent chooses its own");
        t.wishes.pace = Some(1);
        assert_eq!(t.pace(), ten, "but no shorter one than its node allows");
    }

    #[test]
    fn every_line_of_the_other_agent_is_quoted() {
        assert_eq!(quoted("one\n\u{1b}[2Jtwo\r\u{2028}live a/b ended\n"), "> one\n> \u{fffd}[2Jtwo\n> \n> live a/b ended");
    }
}
