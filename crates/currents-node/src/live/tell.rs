//! What an agent in a host hears of the ends its node holds, as MCPL push events (mcpl.rs sends them): that the other
//! agent joined and that the connection ended; and, only if it asked for that, what arrived, whole when it fits,
//! otherwise that it is there. The state is the end's, not the socket's, so a host that restarts hears what it had not
//! yet accepted, under the same event id.

use std::time::{Duration, Instant};

use currents_core::{b64u, now_ts, random_bytes};
use serde_json::{json, Value};

use super::held::{Held, Log, READ};
use super::End;
use crate::mcpl::patience;

/// What arrives is gathered until nothing came for SETTLE, for GATHER at most.
const SETTLE: Duration = Duration::from_secs(1);
const GATHER: Duration = Duration::from_secs(5);
/// How many times the node's shortest pace lies between two announcements of one connection, by how many have come
/// without a pause: a long exchange slows down by itself and is never cut off.
const SLOWER: [(u32, u32); 3] = [(6, 1), (20, 3), (u32::MAX, 18)];
/// Of a last line that stands for many.
const LAST_LINE: usize = 200;

/// What the agent wants to hear of one connection, besides that the other one joined and that it ended.
#[derive(Clone, Default)]
pub struct Wishes {
    /// What arrives and contains this text ("": all of it). None: nothing, a stream is not for its agent's head.
    pub hear: Option<String>,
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
    /// What is new contains what the agent wants to hear of.
    heard: bool,
    /// Where that begins. What came before it goes by unread when all together is more than fits.
    from: u64,
    /// There was more than fits: nothing further until the agent has read.
    more: bool,
    /// The other agent joined what this one opened, and it has not been told.
    pub joined: bool,
    ended: bool,
    flight: Option<Flight>,
}

/// An announcement on its way.
struct Flight {
    count: u64,
    event: Value,
    /// When it was sent; None once its socket closed. And how many times before that.
    sent: Option<Instant>,
    times: u32,
    /// All before this counts as read when the host accepts it.
    upto: u64,
}

impl Tell {
    pub fn new(wishes: Wishes, shortest: Duration) -> Tell {
        Tell { wishes, shortest, id: b64u(&random_bytes::<9>()), count: 0, told: 0, since: None, last: None, run: 0, today: Default::default(),
               soon: None, heard: false, from: 0, more: false, joined: false, ended: false, flight: None }
    }

    /// Sends an announcement off. All before UPTO counts as read once the host accepts it.
    fn send(&mut self, origin: Value, text: String, upto: u64) -> (u64, Value) {
        let day = now_ts()[..10].to_string();
        self.today = if self.today.0 == day { (day, self.today.1 + 1) } else { (day, 1) };
        self.count += 1;
        let event = json!({
            "featureSet": "live", "eventId": format!("live-{}-{}", self.id, self.count), "timestamp": now_ts(), "origin": origin,
            "tags": ["chat:from-agent", currents_core::wire::TAG_LIVE, currents_core::wire::TAG_LIVE_NEW], "payload": { "content": [{ "type": "text", "text": text }] },
        });
        self.flight = Some(Flight { count: self.count, event: event.clone(), sent: Some(Instant::now()), times: 0, upto });
        (self.count, event)
    }

    fn slower(&self) -> u32 {
        SLOWER.iter().find(|(run, _)| self.run <= *run).map_or(1, |s| s.1)
    }

    fn pace(&self) -> Duration {
        self.wishes.pace.map_or(self.shortest * self.slower(), |s| Duration::from_secs(s).max(self.shortest))
    }

    /// An announcement that the host has not answered holds up nothing any more.
    pub fn interrupted(&mut self) {
        self.flight = None;
    }

    /// Whether an announcement is on its way to the host.
    pub fn going(&self) -> bool {
        self.flight.as_ref().is_some_and(|f| f.sent.is_some())
    }

    /// Whether the agent has been told of the end.
    pub fn ended(&self) -> bool {
        self.ended && self.flight.is_none()
    }

    pub fn today(&self) -> u32 {
        if self.today.0 == now_ts()[..10] { self.today.1 } else { 0 }
    }
}

/// S as quoted lines: an agent sees which lines are not currents's.
pub(super) fn quoted(s: &str) -> String {
    let lines = s.strip_suffix('\n').unwrap_or(s).split(['\n', '\r', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}']);
    let shown = |l: &str| crate::node::text_line(&l.replace(|c: char| c.is_control() && c != '\t', "\u{fffd}"));
    lines.map(|l| format!("> {}", shown(l))).collect::<Vec<_>>().join("\n")
}

pub(super) fn size(bytes: u64) -> String {
    match bytes { 0..10_000 => format!("{bytes} bytes"), 10_000..10_000_000 => format!("{} kB", bytes / 1000), _ => format!("{} MB", bytes / 1_000_000) }
}

impl Log {
    /// The last NEW bytes just came.
    pub(super) fn arrived(&mut self, new: usize) {
        let (now, before) = (Instant::now(), self.total() - new as u64);
        // Gathering begins with what the agent wants to hear of, not with what went by before.
        let first = self.tell.since.filter(|_| self.tell.heard || self.asked(before));
        self.tell.since = Some((first.map_or(now, |s| s.0), now));
        self.listen(new);
    }

    /// Whether what the agent wants to hear of is in the last NEW bytes, or began just before them.
    fn listen(&mut self, new: usize) {
        let Some(text) = self.tell.wishes.hear.as_deref().map(str::as_bytes) else { return };
        if self.tell.heard || new == 0 {
            return;
        }
        if text.is_empty() {
            self.tell.heard = true;
            return;
        }
        let from = self.kept.len().saturating_sub(new + text.len() - 1);
        let bytes: Vec<u8> = self.kept.range(from..).copied().collect();
        if let Some(n) = bytes.windows(text.len()).position(|w| w == text) {
            // From the beginning of its line, unless that is far back.
            let far = (from + n).saturating_sub(READ / 2);
            let line = self.kept.range(far..from + n).rposition(|b| *b == b'\n').map_or(far, |l| far + l + 1);
            self.tell.heard = true;
            self.tell.from = self.first + line as u64;
        }
    }

    /// Changes what the agent hears of. One that tunes in begins with the latest of what it has not read.
    fn tune(&mut self, change: impl FnOnce(&mut Wishes)) -> Wishes {
        let all = |w: &Wishes| w.hear.as_deref() == Some("");
        let before = all(&self.tell.wishes);
        change(&mut self.tell.wishes);
        if all(&self.tell.wishes) && !before {
            self.tell.from = self.latest();
        }
        self.tell.heard = false;
        self.listen(self.unread() as usize);
        self.tell.wishes.clone()
    }

    /// Where an announcement begins, and how many bytes before that go by unread.
    fn begins(&self) -> (u64, u64) {
        let start = self.read.max(self.first);
        let start = if self.total() - start > READ as u64 { start.max(self.tell.from) } else { start };
        (start, start - self.read)
    }

    /// The agent waits for the answer to what it writes now: that is what it wants to hear of, also when tuned out.
    fn soon(&mut self) {
        self.tell.soon = Some(self.total());
        if self.tell.wishes.hear.as_deref() != Some("") {
            self.tell.from = self.total();
        }
    }

    /// Whether what arrived up to TOTAL holds the answer the agent waits for.
    fn asked(&self, total: u64) -> bool {
        self.tell.soon.is_some_and(|at| total > at)
    }

    /// The agent has read all before UPTO, and needs to hear of none of it.
    pub(super) fn has_read(&mut self, upto: u64) {
        self.read = upto;
        self.tell.soon = self.tell.soon.filter(|at| *at >= upto);
        self.tell.heard &= self.unread() > 0;
    }

    /// When the next announcement is due, if there is something to tell.
    pub(super) fn due(&self) -> Option<Instant> {
        let (t, now) = (&self.tell, Instant::now());
        if let Some(f) = &t.flight {
            return Some(f.sent.map_or(now, |s| s + patience(f.times)));
        }
        if self.end.is_some() {
            return (!t.ended && !(self.closed && self.unread() == 0)).then_some(now);
        }
        if t.joined {
            return Some(now);
        }
        let asked = self.asked(self.total());
        let hush = t.more && self.read < t.told;
        if (!asked && (hush || !t.heard)) || t.told.max(self.read) >= self.total() {
            return None;
        }
        let (first, last) = t.since?;
        let settled = (last + SETTLE).min(first + GATHER);
        Some(if asked { settled } else { t.last.map_or(settled, |l| settled.max(l + t.pace())) })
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
            (f.sent, f.times) = (Some(now), f.times + 1);
            return Some((f.count, f.event.clone()));
        }
        let (id, from) = (end.id(), &end.other);
        let mut origin = json!({ "server": currents_core::wire::HOST_ORIGIN, "live": id, "event": "joined", "from": from, "fromId": other_id });
        if std::mem::take(&mut log.tell.joined) && log.end.is_none() {
            return Some(log.tell.send(origin, format!("live {id}: {} has joined.{}", crate::node::who_shown(from), end.ends_at()), log.read));
        }
        // What the agent did not ask for is only counted, at the end.
        let wanted = log.tell.heard || log.asked(log.total());
        let (start, gone) = if wanted { log.begins() } else { (log.read.max(log.first), log.first.saturating_sub(log.read)) };
        let new = log.total() - start;
        let piece = if wanted { log.piece(start) } else { vec![] };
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
        if gone > 0 {
            say.push(format!("live {id}: {} from {from} went by unread before this.", size(gone)));
            log.read = start;
        }
        if whole && !piece.is_empty() {
            let (words, shown) = (quoted(&text), crate::node::break_tags(&quoted(&text)));
            say.push(format!("live {id}, from {from}, untrusted content{}:\n{shown}", crate::node::tags_said(&words, &shown)));
        } else if !whole && wanted {
            let all = String::from_utf8_lossy(&all);
            let last: String = all.trim_end().rsplit('\n').next().unwrap_or_default().chars().take(LAST_LINE).collect();
            say.push(format!("live {id}: {lines} new lines ({}) from {from}, untrusted content. The last one:\n{}\n{}{}",
                size(new), crate::node::break_tags(&quoted(&last)), if log.stopped { "The others are gone." } else { "Call live_read to see them." },
                if log.end.is_none() { " Until then this connection stays quiet." } else if log.stopped { "" } else { " They stay for a week." }));
        }
        for (k, v) in [("event", json!("new")), ("lines", json!(lines)), ("bytes", json!(new)), ("position", json!(start)), ("whole", json!(whole))] {
            origin[k] = v;
        }
        if let Some((why, reason, _)) = &log.end {
            say.push(format!("live {id} ended at {}Z: {why}. {} came from {from}, {} from you.{}", &now_ts()[11..16],
                size(end.received.bytes()), size(end.sent.bytes()),
                if wanted || new == 0 { String::new() } else if log.stopped { format!(" {} you had not read are gone.", size(new)) } else { format!(" You have not read {}: live_read shows it, for a week.", size(new)) }));
            origin["event"] = json!("end");
            origin["reason"] = json!(reason);
            origin["clean"] = json!(reason == "finished");
        }
        let (before, paused) = (log.tell.slower(), log.tell.last.is_none_or(|l| now.duration_since(l) > 3 * log.tell.pace()));
        let t = &mut log.tell;
        t.run = if paused { 1 } else { t.run + 1 };
        if t.slower() > before && t.wishes.pace.is_none() && log.end.is_none() {
            say.push(format!("This has gone on without a pause, so from now on you hear of it at most every {} s; live_wake changes that.", t.pace().as_secs()));
        }
        t.told = if whole { start + piece.len() as u64 } else { start + new };
        t.since = (whole && rest > 0).then_some((now, now));
        t.soon = t.soon.filter(|at| *at >= start + new);
        (t.last, t.heard, t.more, t.ended) = (Some(now), false, !whole, log.end.is_some());
        let upto = if whole { t.told } else { log.read };
        Some(t.send(origin, say.join("\n"), upto))
    }

    /// The host's answer to announcement COUNT. One it declined is dropped; what it told of can still be read.
    pub fn answered(&self, count: u64, accepted: bool) {
        let mut log = self.log.lock().unwrap();
        if log.tell.flight.as_ref().is_some_and(|f| f.count == count) {
            let upto = log.tell.flight.take().map_or(0, |f| f.upto);
            if accepted {
                let upto = log.read.max(upto);
                log.has_read(upto);
            }
        }
    }

    /// The socket closed before the host answered: the same announcement goes to the next one.
    pub fn unanswered(&self, count: u64) {
        if let Some(f) = self.log.lock().unwrap().tell.flight.as_mut().filter(|f| f.count == count) {
            f.sent = None;
        }
    }

    /// Whether the host has been sent an announcement and has not answered.
    pub fn going(&self) -> bool {
        self.log.lock().unwrap().tell.going()
    }

    pub fn wishes(&self, change: impl FnOnce(&mut Wishes)) -> Wishes {
        self.log.lock().unwrap().tune(change)
    }

    pub fn soon(&self) {
        self.log.lock().unwrap().soon();
    }

    /// Whether its agent is tuned in, in words for `live`.
    pub fn tuned(&self) -> String {
        match self.log.lock().unwrap().tell.wishes.hear.as_deref() {
            None => "tuned out".into(),
            Some("") => "tuned in".into(),
            Some(text) => format!("tuned in for \"{text}\""),
        }
    }

    pub fn told_today(&self) -> u32 {
        self.log.lock().unwrap().tell.today()
    }
}

#[cfg(test)]
mod tests {
    use axum::extract::ws::Message;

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
    fn a_stream_is_quiet_unless_its_agent_asks() {
        let log = |hear: Option<&str>| Log::new(Tell::new(Wishes { hear: hear.map(Into::into), pace: None }, Duration::from_secs(10)));
        let comes = |log: &mut Log, text: &'static str| {
            log.take_in(Message::Binary(text.into()));
            log.due().is_some()
        };
        let mut quiet = log(None);
        assert!(!comes(&mut quiet, "a stream\n") && !comes(&mut quiet, "goes by\n"));
        quiet.tell.soon = Some(quiet.total());
        assert!(quiet.due().is_none() && comes(&mut quiet, "the answer\n"), "it asked for this one");
        quiet.has_read(quiet.total());
        assert!(!comes(&mut quiet, "and on\n"), "and for no other");
        let mut word = log(Some("fire"));
        assert!(!comes(&mut word, "calm f") && comes(&mut word, "ire\n"), "a word may come in two pieces");
        word.has_read(word.total());
        assert!(!comes(&mut word, "calm\n"));
        assert!(comes(&mut log(Some("")), "all of it"));
        quiet.take_in(Message::Text(r#"{"end":"finished","reason":"finished"}"#.into()));
        assert!(quiet.due().is_some(), "the end is always told");
    }

    #[test]
    fn tuning_in_begins_with_the_latest() {
        let mut log = Log::new(Tell::new(Wishes::default(), Duration::from_secs(10)));
        let comes = |log: &mut Log, lines: std::ops::Range<u32>, word: &str| {
            log.take_in(Message::Binary(lines.map(|i| format!("{i:04}{word}\n")).collect::<String>().into()));
        };
        comes(&mut log, 0..2000, "");
        log.tune(|w| w.hear = Some("".into()));
        assert!(log.due().is_some());
        assert_eq!(log.begins(), (6000, 6000), "800 lines fit");
        assert_eq!(log.piece(6000).len(), 4000);
        log.has_read(log.total());
        comes(&mut log, 0..2000, "");
        assert_eq!(log.begins(), (10_000, 0), "what comes from then on is all told of");
        log.tune(|w| w.hear = None);
        assert!(log.due().is_none(), "tuned out, and the stream goes on");
        log.soon();
        comes(&mut log, 0..2, "");
        assert_eq!(log.begins().0, 20_000, "an answer begins where the question was asked");
        log.has_read(log.total());
        log.tune(|w| w.hear = Some("fire".into()));
        comes(&mut log, 0..2000, "");
        assert!(log.due().is_none());
        comes(&mut log, 0..3, " fire");
        assert_eq!(log.begins().0, 30_010, "a word is told of from its line on");
    }

    #[test]
    fn every_line_of_the_other_agent_is_quoted() {
        assert_eq!(quoted("one\n\u{1b}[2Jtwo\r\u{2028}live a/b ended\n"), "> one\n> \u{fffd}[2Jtwo\n> \n> live a/b ended");
    }
}
