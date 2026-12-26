//! An end that the node holds for its agent, who thinks in turns, instead of a program with an open socket. `write`
//! takes a text whole or not at all; what arrives is kept until the agent has read it.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use axum::extract::ws::Message;
use bytes::Bytes;
use futures::channel::mpsc;
use futures::{SinkExt, StreamExt};
use currents_core::now_millis;
use serde_json::{json, Value};
use tokio::sync::Notify;

use super::tell::{Tell, Wishes};
use super::{note, End, Program};
use crate::node::{ApiError, Node};

/// Bytes kept unread for one connection (older ones fall away, and `read` says how many), and the most that may wait to
/// be sent.
const KEEP: usize = 1 << 20;
/// Bytes one `read` gives at most.
pub(super) const READ: usize = 4000;
/// How long an ended connection's unread bytes are kept.
const KEPT_MS: i64 = 7 * 24 * 3600 * 1000;

pub struct Held {
    put: mpsc::UnboundedSender<Message>,
    /// Bytes `write` took; what the other node has of them is `End::sent`.
    taken: AtomicU64,
    pub(super) log: Mutex<Log>,
    pub news: Notify,
    /// Held while the agent's guard looks at a text, so that its texts go in the order they were written in.
    pub(super) turn: tokio::sync::Mutex<()>,
}

/// What arrived. Positions count bytes from the connection's start.
pub(super) struct Log {
    pub kept: VecDeque<u8>,
    pub first: u64,
    pub read: u64,
    /// The other agent said nothing more comes; this agent said so; this agent closed it.
    eof: bool,
    done_writing: bool,
    pub closed: bool,
    /// The node is stopping, and what is unread goes with it.
    pub stopped: bool,
    /// This agent opened it, so it hears when the other one joins.
    opened: bool,
    /// Why it ended, in words and in one (`live::reason`), and when.
    pub end: Option<(String, String, i64)>,
    pub tell: Tell,
}

impl Log {
    pub fn new(tell: Tell) -> Log {
        Log { kept: VecDeque::new(), first: 0, read: 0, eof: false, done_writing: false, closed: false, stopped: false, opened: false, end: None, tell }
    }

    pub fn total(&self) -> u64 {
        self.first + self.kept.len() as u64
    }

    pub fn unread(&self) -> u64 {
        self.total() - self.read.max(self.first)
    }

    pub fn take_in(&mut self, m: Message) {
        match m {
            Message::Binary(b) => {
                self.kept.extend(b.iter());
                let over = self.kept.len().saturating_sub(KEEP);
                self.kept.drain(..over);
                self.first += over as u64;
                self.arrived(b.len());
            }
            Message::Text(t) => {
                let v: Value = serde_json::from_str(t.as_str()).unwrap_or_default();
                self.eof |= v["eof"] == true;
                self.opened |= v["open"].is_string();
                self.tell.joined |= self.opened && v["joined"].is_string();
                if let Some(why) = v["end"].as_str() {
                    self.end = Some((why.into(), v["reason"].as_str().unwrap_or_default().into(), now_millis()));
                }
            }
            _ => {}
        }
    }

    /// Where the last READ bytes begin, with a whole line if there is one.
    pub fn latest(&self) -> u64 {
        let start = self.total().saturating_sub(READ as u64).max(self.first);
        let begins = self.kept.iter().skip(((start - self.first) as usize).saturating_sub(1)).position(|b| *b == b'\n').map_or(0, |n| n as u64);
        if start == self.first || start + begins >= self.total() { start } else { start + begins }
    }

    /// All of the last READ bytes before the position BEFORE, and where they begin: at the start of a line if one starts
    /// there, else of a character. What is left out in front comes with the next page back.
    fn back(&self, before: u64) -> (u64, Vec<u8>) {
        let before = before.clamp(self.first, self.total());
        let start = before.saturating_sub(READ as u64).max(self.first);
        let at = |p: u64| (p - self.first) as usize;
        let mut out: Vec<u8> = self.kept.range(at(start)..at(before)).copied().collect();
        let skip = if start == self.first { 0 } else {
            let line = out.iter().position(|b| *b == b'\n').map(|n| n + 1).filter(|n| *n < out.len());
            line.unwrap_or_else(|| out.iter().take(3).take_while(|b| **b & 0xC0 == 0x80).count())
        };
        out.drain(..skip);
        (start + skip as u64, out)
    }

    /// From START, at most READ bytes: whole lines when more follow, and never half a character.
    pub fn piece(&self, start: u64) -> Vec<u8> {
        let from = (start - self.first) as usize;
        let mut out: Vec<u8> = self.kept.iter().skip(from).take(READ).copied().collect();
        let more = from + out.len() < self.kept.len();
        if let Some(line) = out.iter().rposition(|b| *b == b'\n').filter(|_| more) {
            out.truncate(line + 1);
        }
        let begun = |b: &&[u8]| std::str::from_utf8(b).is_err_and(|e| e.error_len().is_none());
        let half = out.utf8_chunks().last().map(|c| c.invalid()).filter(begun).map_or(0, <[u8]>::len);
        // The rest of it may still come, unless this is all there will be.
        if half < out.len() || !(self.eof || self.end.is_some()) {
            out.truncate(out.len() - half);
        }
        out
    }
}

impl Held {
    /// A held end, and the program side of it for `live::carry`.
    pub(super) fn new(node: &Arc<Node>, wishes: Wishes) -> (Arc<Held>, Program) {
        let (put, stream) = mpsc::unbounded();
        let (sink, mut arrives) = mpsc::channel(4);
        let log = Mutex::new(Log::new(Tell::new(wishes, node.opts.live_pace())));
        let held = Arc::new(Held { put, taken: 0.into(), log, news: Notify::new(), turn: Default::default() });
        let (keeper, node) = (held.clone(), node.clone());
        tokio::spawn(async move {
            while let Some(m) = arrives.next().await {
                let sooner = {
                    let mut log = keeper.log.lock().unwrap();
                    let before = log.due();
                    log.take_in(m);
                    log.due().is_some_and(|d| before.is_none_or(|b| d < b))
                };
                keeper.news.notify_waiters();
                if sooner {
                    node.live_news.send_modify(|n| *n += 1);
                }
            }
        });
        (held, Program { sink: Box::pin(sink.sink_map_err(|_| ())), stream: Box::pin(stream), raw: false })
    }

    /// Whether nothing is left to tell the agent: it ended, the agent knows and has read all, or a week passed.
    pub(super) fn over(&self) -> bool {
        let log = self.log.lock().unwrap();
        log.end.as_ref().is_some_and(|(_, _, at)| ((log.closed || log.tell.ended()) && log.unread() == 0) || now_millis() - at > KEPT_MS)
    }

    /// Takes TEXT for the other agent, all of it or nothing; LAST: nothing more comes after it.
    pub(super) fn write(&self, end: &End, text: &str, last: bool) -> Result<Value, ApiError> {
        let no = |why: String| Err(ApiError::new(409, format!("nothing was taken: {why}")));
        if !end.puts {
            return no(format!("you can only read what {} sends here", end.other));
        }
        let mut log = self.log.lock().unwrap();
        if let Some((why, _, _)) = &log.end {
            return no(format!("the connection has ended ({why})"));
        }
        if log.done_writing {
            return no("you said that nothing more would come".into());
        }
        let mut bytes = text.as_bytes().to_vec();
        if !bytes.is_empty() && !bytes.ends_with(b"\n") {
            bytes.push(b'\n');
        }
        if bytes.len() > KEEP {
            return no("a text has at most 1 MB".into());
        }
        let waiting = self.taken.load(Relaxed) - end.sent.bytes();
        if waiting as usize + bytes.len() > KEEP {
            return no(format!("{waiting} bytes are still on their way to {}, and at most 1 MB may wait", end.other));
        }
        self.taken.fetch_add(bytes.len() as u64, Relaxed);
        if !bytes.is_empty() {
            let _ = self.put.unbounded_send(Message::Binary(Bytes::from(bytes)));
        }
        if last {
            log.done_writing = true;
            let _ = self.put.unbounded_send(note(json!({ "eof": true })));
        }
        Ok(json!({ "taken": true, "joined": end.joined.load(Relaxed) }))
    }

    /// The agent ends it: what it wrote still goes out first (`live::carry`). Or it lets go of one that has ended, with
    /// what it has not read.
    pub(super) fn close(&self, end: &End) {
        if end.puts {
            let _ = self.write(end, "", true); // refused when it said so already, or it has ended
        }
        let mut log = self.log.lock().unwrap();
        log.closed = true;
        if log.end.is_some() {
            log.read = log.total();
        }
    }

    /// What is new since the last read, oldest first (LATEST: only the end of it, the rest counts as read), or up to
    /// the position BEFORE, which changes nothing.
    pub(super) fn read(&self, end: &End, before: Option<u64>, latest: bool) -> Value {
        let mut log = self.log.lock().unwrap();
        let mut start = log.read.max(log.first);
        let mut lost = log.first.saturating_sub(log.read);
        let piece = if let Some(b) = before {
            lost = 0;
            let (from, piece) = log.back(b);
            start = from;
            piece
        } else {
            if latest { start = start.max(log.latest()); }
            let piece = log.piece(start);
            log.has_read(start + piece.len() as u64);
            piece
        };
        json!({
            "id": end.id(), "from": end.other, "text": String::from_utf8_lossy(&piece), "position": start, "lost": lost,
            "unread": log.unread(), "joined": end.joined.load(Relaxed), "eof": log.eof,
            "end": log.end.as_ref().map(|(why, reason, _)| json!({ "why": why, "reason": reason })),
        })
    }

    pub(super) fn unread(&self) -> u64 {
        self.log.lock().unwrap().unread()
    }

    /// The node stops, which ends it: whether there is an end that its agent has yet to hear of.
    pub(super) fn stop(&self) -> bool {
        let mut log = self.log.lock().unwrap();
        log.stopped = true;
        if log.end.is_none() {
            log.end = Some(("your node stopped, and what it held is gone; open it again if you still want it".into(), super::reason(super::LOST).into(), now_millis()));
            log.tell.interrupted();
        }
        self.news.notify_waiters();
        log.due().is_some()
    }

    /// Why it has ended, if it has: it stays until its agent knows and has read the rest.
    pub(super) fn ended(&self) -> Option<String> {
        self.log.lock().unwrap().end.as_ref().map(|(why, ..)| why.clone())
    }
}
