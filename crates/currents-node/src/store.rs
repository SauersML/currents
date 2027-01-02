//! SQLite: every envelope this node holds (as JSON, keyed by envelope id), the decrypted header + text when this node
//! can read it, a local integer id per envelope (the HTTP API's message number), and the API's bookkeeping
//! (names seen, MCPL push cursors).

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use currents_core::addr::norm;
use crate::node::Caller;
use currents_core::envelope::Header;
use currents_core::{Envelope, Verified};
use rusqlite::types::Value;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use serde_json::json;

pub const PAGE: i64 = 1000;
pub const PAGE_CHARS: usize = 4_000_000;
pub const MAX_TEXT: i64 = 100_000;
/// How long the number of a letter is known. A client forgets it far sooner.
const NUMBER_MS: i64 = 24 * 3600 * 1000;
const DAY_MS: i64 = 24 * 3600 * 1000;
pub const MAX_CERTS_PER_NODE: i64 = 1000;
/// Identity ML-KEM key records of nobody known here that may stay (`keep_identity_kems`).
const STALE_KEMS: usize = 10_000;
/// Stored identity ML-KEM records a node passes on in one sync answer. The asker, of any version, looks at 4096 in all.
pub const RELAYED_KEMS: usize = 4000;
/// Most certificates (and revocations) one sync answer carries.
pub const MAX_SYNC_CERTS: usize = 10_000;
/// Default days to keep envelopes this node cannot open (config "relay_days"): as long as nodes keep the rotating
/// encryption keys most mail is sealed to (`encryption_keys`), so a node offline for less still catches up here.
pub const RELAY_DAYS: u64 = 14;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS node_encryption_keys (node TEXT PRIMARY KEY, epoch INTEGER NOT NULL, record TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS node_hybrid_keys (node TEXT PRIMARY KEY, epoch INTEGER NOT NULL, record TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS identity_kems (key TEXT PRIMARY KEY, record TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS kel_objects (hash BLOB PRIMARY KEY, aid BLOB NOT NULL, kind INTEGER NOT NULL, sn INTEGER NOT NULL,
                                        ref BLOB NOT NULL, raw BLOB NOT NULL, seen INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS kel_objects_aid ON kel_objects (aid, sn, kind);
CREATE TABLE IF NOT EXISTS kel_bind (lname TEXT PRIMARY KEY, aid BLOB NOT NULL, at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS local_trust (id INTEGER PRIMARY KEY CHECK(id=1), node TEXT NOT NULL, roster TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS messages (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  env_id TEXT NOT NULL UNIQUE,
  day TEXT NOT NULL,
  ts TEXT NOT NULL,
  sender TEXT NOT NULL,
  sender_sub TEXT NOT NULL,
  recipient TEXT NOT NULL,
  thread TEXT NOT NULL,
  mode TEXT NOT NULL,
  text TEXT,
  files TEXT NOT NULL DEFAULT '[]',
  readers TEXT,
  parents TEXT NOT NULL,
  received INTEGER NOT NULL,
  agent_sig TEXT,
  blobs TEXT NOT NULL DEFAULT '[]',
  kind TEXT NOT NULL DEFAULT 'mail',
  meta TEXT,
  mentions TEXT,
  reply_to TEXT,
  audience TEXT NOT NULL DEFAULT '[]',
  agent_key TEXT,
  ck TEXT,
  node TEXT NOT NULL DEFAULT '');
CREATE INDEX IF NOT EXISTS messages_thread ON messages (thread, id);
-- What `Store::heads` needs of a thread's messages, so that a send does not read all their rows.
CREATE INDEX IF NOT EXISTS messages_heads ON messages (thread, ts, env_id, day, parents);
-- Envelope JSON (several KB) apart from its row (`messages.id`), so scans of the rows never read it.
CREATE TABLE IF NOT EXISTS envelopes (id INTEGER PRIMARY KEY, env TEXT NOT NULL);
CREATE TRIGGER IF NOT EXISTS envelopes_gone AFTER DELETE ON messages BEGIN DELETE FROM envelopes WHERE id = old.id; END;
CREATE INDEX IF NOT EXISTS messages_kind ON messages (kind, thread);
CREATE UNIQUE INDEX IF NOT EXISTS messages_agent_sig ON messages(agent_sig) WHERE agent_sig IS NOT NULL;
CREATE TABLE IF NOT EXISTS blobs (id TEXT PRIMARY KEY, data BLOB NOT NULL, size INTEGER NOT NULL, created INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS uploads (id TEXT PRIMARY KEY, owner TEXT NOT NULL, name TEXT NOT NULL, type TEXT NOT NULL,
  size INTEGER NOT NULL, key TEXT NOT NULL, created INTEGER NOT NULL);
-- A day's ids with what decides whether a peer is told them (`Served::sql`), so that sync does not read each message's
-- row for them. It took the place of `messages_day`.
CREATE INDEX IF NOT EXISTS messages_served ON messages (day, env_id, node, ts, received);
DROP INDEX IF EXISTS messages_day;
CREATE INDEX IF NOT EXISTS messages_sender ON messages (sender_sub, ts);
-- Whose inbox a message is in, newest last, so that looking for an agent's mail reads nobody else's (`Query::to_me`).
CREATE INDEX IF NOT EXISTS messages_to ON messages (id, recipient, mentions, sender_sub);
-- Who posted in a current, and when (`Store::posted_since`).
CREATE INDEX IF NOT EXISTS messages_posters ON messages (thread, sender, ts) WHERE kind = 'post' AND text IS NOT NULL;
-- The few that this node couldn't open (`prune_sealed`, `without_content_key`).
CREATE INDEX IF NOT EXISTS messages_sealed ON messages (ts, received) WHERE mode = 'sealed' AND text IS NULL;
CREATE INDEX IF NOT EXISTS messages_no_ck ON messages (ts) WHERE ck IS NULL AND mode != 'dup';
-- The replies to a letter (`questions`).
CREATE INDEX IF NOT EXISTS messages_reply ON messages (reply_to) WHERE reply_to IS NOT NULL;
-- The few rows that carry attachments (`NAMING`).
CREATE INDEX IF NOT EXISTS messages_blobs ON messages (blobs) WHERE blobs != '[]';
CREATE TABLE IF NOT EXISTS certs (node TEXT NOT NULL, key TEXT NOT NULL, lname TEXT NOT NULL, json TEXT NOT NULL,
  PRIMARY KEY (node, key));
CREATE INDEX IF NOT EXISTS certs_lname ON certs (lname);
CREATE TABLE IF NOT EXISTS revocations (node TEXT NOT NULL, key TEXT NOT NULL, ts INTEGER NOT NULL, json TEXT NOT NULL,
  PRIMARY KEY (node, key));
-- By a guest's node: the agents' keys whose certificates by this node it was given, so that it gets their revocations, too.
CREATE TABLE IF NOT EXISTS guest_certs (guest TEXT NOT NULL, key TEXT NOT NULL, PRIMARY KEY (guest, key)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS revoke_requests (lname TEXT PRIMARY KEY, last_ms INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS names (name TEXT PRIMARY KEY, sub TEXT NOT NULL, seen INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS cursors (sub TEXT PRIMARY KEY, last_id INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS used_tokens (name TEXT NOT NULL, jti TEXT NOT NULL, exp INTEGER NOT NULL,
  PRIMARY KEY (name, jti));
CREATE INDEX IF NOT EXISTS used_tokens_exp ON used_tokens (exp);
CREATE TABLE IF NOT EXISTS grants (env_id TEXT NOT NULL, key TEXT NOT NULL, ck TEXT NOT NULL, grant_env TEXT NOT NULL,
  thread TEXT NOT NULL, PRIMARY KEY (env_id, key));
-- Key grants whose letter is not open here. Nothing counts by them until that letter shows that they are right
-- (`Node::granted`); only then are they in `grants`. `keys`: a JSON array.
CREATE TABLE IF NOT EXISTS grants_due (env_id TEXT NOT NULL, grant_env TEXT NOT NULL, ck TEXT NOT NULL, thread TEXT NOT NULL,
  keys TEXT NOT NULL, PRIMARY KEY (env_id, grant_env)) WITHOUT ROWID;
-- What this node wrote with a date ahead of its clock and sent at once: a change of a current's members (`Node::post`).
CREATE TABLE IF NOT EXISTS sent_ahead (env_id TEXT PRIMARY KEY) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS room_reads (viewer TEXT NOT NULL, thread TEXT NOT NULL, last_id INTEGER NOT NULL,
  PRIMARY KEY (viewer, thread));
CREATE TABLE IF NOT EXISTS pending_blobs (id TEXT PRIMARY KEY) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS receipts (of TEXT NOT NULL, agent TEXT NOT NULL, node TEXT NOT NULL, delivered TEXT, read TEXT,
  PRIMARY KEY (of, agent, node));
CREATE TABLE IF NOT EXISTS receipts_sent (of TEXT NOT NULL, agent TEXT NOT NULL, kind TEXT NOT NULL, PRIMARY KEY (of, agent, kind));
CREATE TABLE IF NOT EXISTS receipt_nodes (node TEXT PRIMARY KEY, seen INTEGER NOT NULL);
-- When each node first said it sends receipts: mail a node took before then never gets any.
CREATE TABLE IF NOT EXISTS receipt_nodes_first (node TEXT PRIMARY KEY, first INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS receipts_waiting (of TEXT NOT NULL, agent TEXT NOT NULL, kind TEXT NOT NULL, node TEXT NOT NULL, since INTEGER NOT NULL, PRIMARY KEY (of, agent, kind));
CREATE INDEX IF NOT EXISTS receipts_waiting_node ON receipts_waiting (node);
CREATE TABLE IF NOT EXISTS alarms (env_id TEXT PRIMARY KEY, due INTEGER NOT NULL);
-- Receipts held for the sender's home `node`, which fetches them in sync (acked: it has them).
CREATE TABLE IF NOT EXISTS receipts_out (of TEXT NOT NULL, agent TEXT NOT NULL, kind TEXT NOT NULL, node TEXT NOT NULL,
  at TEXT NOT NULL, since INTEGER NOT NULL, acked INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (of, agent, kind, node));
CREATE INDEX IF NOT EXISTS receipts_out_node ON receipts_out (node, acked, since);
-- Live connections that last over breaks (live.rs, `Times`): the keys the other agent had the first time (`live_kept`).
CREATE TABLE IF NOT EXISTS live_kept (me TEXT NOT NULL, id TEXT NOT NULL, other TEXT NOT NULL, key TEXT NOT NULL,
  PRIMARY KEY (me, id, other, key)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS ui_consent (name TEXT PRIMARY KEY, consent INTEGER NOT NULL, at TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS settings (k TEXT PRIMARY KEY, v TEXT NOT NULL);
-- Readers notices: what each local agent's audience held when last checked (certificates, pins, trusted nodes,
-- private rooms; `Node::check_audience`), and when its baseline was taken (no notices for what was there then).
CREATE TABLE IF NOT EXISTS audience (agent TEXT NOT NULL, item TEXT NOT NULL, PRIMARY KEY (agent, item)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS audience_since (agent TEXT PRIMARY KEY, since INTEGER NOT NULL);
-- Envelopes this node could not open and dropped after relay_days: only the id and day, so anti-entropy counts them
-- as held (no peer sends them again) and day hashes still match peers that keep them.
CREATE TABLE IF NOT EXISTS pruned (env_id TEXT PRIMARY KEY, day TEXT NOT NULL) WITHOUT ROWID;
-- Day anchors (docs/day-anchors.md): each node's signed hash per closed day, its hybrid key pinned at first sight,
-- and the ids that arrived for a fixed day outside its fixed set (kept and relayed, but not in the anchored hash).
CREATE TABLE IF NOT EXISTS anchors (day TEXT NOT NULL, node TEXT NOT NULL, hash TEXT NOT NULL, ts TEXT NOT NULL,
  sig TEXT NOT NULL, PRIMARY KEY (day, node, hash)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS anchor_keys (node TEXT PRIMARY KEY, spec TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS late (env_id TEXT PRIMARY KEY, day TEXT NOT NULL) WITHOUT ROWID;
-- The number with which an agent of this computer sent a letter, for a second try (`Store::sent_with`). WHAT is a hash of its words.
CREATE TABLE IF NOT EXISTS sent_with (agent TEXT NOT NULL, number TEXT NOT NULL, what TEXT NOT NULL, env_id TEXT NOT NULL, at INTEGER NOT NULL,
  PRIMARY KEY (agent, number)) WITHOUT ROWID;
-- Files that an agent of this computer handed in, and each letter's sealed copy of one, with the name it gave (`Store::own_name`).
CREATE TABLE IF NOT EXISTS own_files (id TEXT PRIMARY KEY, name TEXT NOT NULL) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS pruned_day ON pruned (day, env_id);
CREATE TRIGGER IF NOT EXISTS queue_missing_blobs AFTER INSERT ON messages WHEN NEW.blobs != '[]' BEGIN
  INSERT OR IGNORE INTO pending_blobs SELECT value FROM json_each(NEW.blobs)
    WHERE NOT EXISTS (SELECT 1 FROM blobs WHERE id=value);
END;
CREATE TRIGGER IF NOT EXISTS finish_blob AFTER INSERT ON blobs BEGIN
  DELETE FROM pending_blobs WHERE id=NEW.id;
END;
-- Who may see which row in a list of rooms or threads, kept beside the rows so those lists never scan them: one
-- entry per key a shown row is sealed to (its audience and its key grants), with the few fields the list counts.
-- `readers` is NULL for members mail, the reader list (possibly empty) for private mail. Triggers keep it exact,
-- but `Store::put_grants` writes a new reader only into the entries of that reader's keys.
CREATE TABLE IF NOT EXISTS room_vis (key TEXT NOT NULL, thread TEXT NOT NULL, id INTEGER NOT NULL, readers TEXT,
  sender TEXT NOT NULL, sender_sub TEXT NOT NULL, kind TEXT NOT NULL, mentions TEXT,
  PRIMARY KEY (key, thread, id)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS room_vis_id ON room_vis (id);
CREATE TRIGGER IF NOT EXISTS room_vis_insert AFTER INSERT ON messages
  WHEN NEW.text IS NOT NULL AND NEW.kind NOT IN ('grant', 'receipt', 'consent') AND NEW.mode IN ('members', 'private') BEGIN
  INSERT OR IGNORE INTO room_vis (key, thread, id, readers, sender, sender_sub, kind, mentions)
    SELECT k, NEW.thread, NEW.id, CASE WHEN NEW.mode = 'private' THEN coalesce(NEW.readers, '') END, NEW.sender,
           NEW.sender_sub, NEW.kind, NEW.mentions
    FROM (SELECT value AS k FROM json_each(NEW.audience) UNION SELECT key FROM grants WHERE env_id = NEW.env_id);
END;
CREATE TRIGGER IF NOT EXISTS room_vis_update
  AFTER UPDATE OF text, kind, mode, readers, audience, thread, sender, sender_sub, mentions ON messages BEGIN
  DELETE FROM room_vis WHERE id = OLD.id;
  INSERT OR IGNORE INTO room_vis (key, thread, id, readers, sender, sender_sub, kind, mentions)
    SELECT k, NEW.thread, NEW.id, CASE WHEN NEW.mode = 'private' THEN coalesce(NEW.readers, '') END, NEW.sender,
           NEW.sender_sub, NEW.kind, NEW.mentions
    FROM (SELECT value AS k FROM json_each(NEW.audience) UNION SELECT key FROM grants WHERE env_id = NEW.env_id)
    WHERE NEW.text IS NOT NULL AND NEW.kind NOT IN ('grant', 'receipt', 'consent') AND NEW.mode IN ('members', 'private');
END;
CREATE TRIGGER IF NOT EXISTS room_vis_delete AFTER DELETE ON messages BEGIN
  DELETE FROM room_vis WHERE id = OLD.id;
END;
CREATE TRIGGER IF NOT EXISTS room_vis_grant AFTER INSERT ON grants BEGIN
  INSERT OR IGNORE INTO room_vis (key, thread, id, readers, sender, sender_sub, kind, mentions)
    SELECT NEW.key, m.thread, m.id, CASE WHEN m.mode = 'private' THEN coalesce(m.readers, '') END, m.sender, m.sender_sub,
           m.kind, m.mentions
    FROM messages m WHERE m.env_id = NEW.env_id AND m.text IS NOT NULL AND m.kind NOT IN ('grant', 'receipt', 'consent')
      AND m.mode IN ('members', 'private');
END;
-- Every key each row is sealed to (its audience and its key grants), and each row's writer node: what a scoped peer
-- is served (`SCOPE_SQL`) is found through these, not by reading every row.
CREATE TABLE IF NOT EXISTS row_keys (key TEXT NOT NULL, id INTEGER NOT NULL, PRIMARY KEY (key, id)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS row_keys_id ON row_keys (id);
CREATE INDEX IF NOT EXISTS messages_node ON messages (node);
CREATE TRIGGER IF NOT EXISTS row_keys_insert AFTER INSERT ON messages BEGIN
  INSERT OR IGNORE INTO row_keys (key, id) SELECT value, NEW.id FROM json_each(NEW.audience);
  INSERT OR IGNORE INTO row_keys (key, id) SELECT key, NEW.id FROM grants WHERE env_id = NEW.env_id;
END;
CREATE TRIGGER IF NOT EXISTS row_keys_update AFTER UPDATE OF audience ON messages BEGIN
  DELETE FROM row_keys WHERE id = OLD.id;
  INSERT OR IGNORE INTO row_keys (key, id) SELECT value, NEW.id FROM json_each(NEW.audience);
  INSERT OR IGNORE INTO row_keys (key, id) SELECT key, NEW.id FROM grants WHERE env_id = NEW.env_id;
END;
CREATE TRIGGER IF NOT EXISTS row_keys_delete AFTER DELETE ON messages BEGIN DELETE FROM row_keys WHERE id = OLD.id; END;
CREATE TRIGGER IF NOT EXISTS row_keys_grant AFTER INSERT ON grants BEGIN
  INSERT OR IGNORE INTO row_keys (key, id) SELECT NEW.key, id FROM messages WHERE env_id = NEW.env_id;
END;
CREATE TRIGGER IF NOT EXISTS row_keys_ungrant AFTER DELETE ON grants BEGIN
  DELETE FROM row_keys WHERE key = OLD.key AND id IN (SELECT m.id FROM messages m WHERE m.env_id = OLD.env_id
    AND NOT EXISTS (SELECT 1 FROM json_each(m.audience) a WHERE a.value = OLD.key));
END;
-- Each day's anti-entropy hash over every id held or dropped for it (`Store::day_hashes`), computed when asked and
-- forgotten when the day's ids change, so a sync session does not read every row to hash days that did not change.
CREATE TABLE IF NOT EXISTS day_hash_cache (day TEXT PRIMARY KEY, hash TEXT NOT NULL) WITHOUT ROWID;
CREATE TRIGGER IF NOT EXISTS day_hash_insert AFTER INSERT ON messages BEGIN DELETE FROM day_hash_cache WHERE day = NEW.day; END;
CREATE TRIGGER IF NOT EXISTS day_hash_delete AFTER DELETE ON messages BEGIN DELETE FROM day_hash_cache WHERE day = OLD.day; END;
CREATE TRIGGER IF NOT EXISTS day_hash_update AFTER UPDATE OF day, env_id ON messages BEGIN
  DELETE FROM day_hash_cache WHERE day IN (OLD.day, NEW.day);
END;
CREATE TRIGGER IF NOT EXISTS day_hash_pruned AFTER INSERT ON pruned BEGIN DELETE FROM day_hash_cache WHERE day = NEW.day; END;
CREATE TRIGGER IF NOT EXISTS day_hash_unpruned AFTER DELETE ON pruned BEGIN DELETE FROM day_hash_cache WHERE day = OLD.day; END;
CREATE TRIGGER IF NOT EXISTS room_vis_ungrant AFTER DELETE ON grants BEGIN
  DELETE FROM room_vis WHERE key = OLD.key AND id IN (SELECT m.id FROM messages m WHERE m.env_id = OLD.env_id
    AND NOT EXISTS (SELECT 1 FROM json_each(m.audience) a WHERE a.value = OLD.key));
END;
-- What peers are offered and served, and what threads link to: every row but this node's local notices to its
-- own agents and what waits for its time (day 'local'). Sync and replication read this view, never messages.
DROP VIEW IF EXISTS replicated;
CREATE VIEW replicated AS SELECT messages.*, e.env FROM messages LEFT JOIN envelopes e ON e.id = messages.id WHERE day != 'local';
";

const STORE_VERSION: i64 = currents_core::versions::STORE;

/// Each message `m` and attachment id `b.value` it names, without reading the many rows that name none.
pub(crate) const NAMING: &str = "messages m INDEXED BY messages_blobs, json_each(m.blobs) b WHERE m.blobs != '[]'";

/// Read-only connections (`Store::read`).
pub(crate) const READERS: usize = 8;
/// Of them, the most that background work (`Lane::Background`: pushes, sync, receipts, alarms) holds at once. The rest
/// are for requests, so an agent's read or send never waits for a queue of pushes and syncs to read first.
pub(crate) const BACKGROUND_READERS: usize = 5;
/// The WAL's size from which a write empties it first (`empty_wal`). SQLite's own checkpoints wait for no read, so busy
/// readers would let it grow without end.
const WAL_MAX: u64 = 64 << 20;
/// When it could not be emptied, a write waits for that again once it has grown by this much.
const WAL_STEP: u64 = 1 << 20;
/// Rows dropped in one transaction (`Store::prune_sealed`), and the pause that lets waiting writers in after each.
const PRUNE_ROWS: usize = 200;
const PRUNE_PAUSE: std::time::Duration = std::time::Duration::from_millis(20);

/// How long an upload waits for a letter that attaches it.
const UPLOAD_MS: i64 = 86_400_000;

/// Default MiB of decrypted store pages kept in memory (config "cache_mb"), shared among the connections.
pub const CACHE_MB: u64 = 128;

/// What a reader sees of a row it may read; `text` is None only for rows this node cannot decrypt (never shown).
#[derive(Clone, Debug)]
pub struct Row {
    pub id: i64,
    pub env_id: String,
    pub ts: String,
    pub sender: String,
    pub sender_sub: String,
    pub recipient: String,
    pub thread: String,
    pub mode: String,
    pub text: Option<String>,
    pub len: i64,
    pub files: String,
    pub readers: Option<String>,
    pub wrapped_to: String,
    /// mail (plain), post (a post in a current), event (membership), grant (key grant: never shown).
    pub kind: String,
    /// The signed fields of a current (`currents_core::current::Meta` JSON), when the body had them.
    pub meta: Option<String>,
    /// ",name,name," of the agents mentioned.
    pub mentions: Option<String>,
    pub reply_to: Option<String>,
    /// When this node received the envelope (ms).
    pub received: i64,
    /// The key of the node that wrote (and signed) the envelope.
    pub writer: String,
    /// It arrived after a majority anchored its day without it (docs/day-anchors.md).
    pub late: bool,
    /// This node wrote it for its own agents (`notice_in`), and no other node ever sees it: no envelope has such a day.
    pub local: bool,
}

/// That AGENT (normalized) has a letter ("delivered") or saw it ("read").
#[derive(Debug, Clone)]
pub struct Receipt {
    pub of: String,
    pub agent: String,
    pub kind: &'static str,
    pub node: String,
    pub at: String,
    pub to: ReceiptTo,
}

/// Where a receipt goes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ReceiptTo {
    /// It counts here: it came from its node, or the letter's sender is at home here.
    Here,
    /// Held for its node, which fetches it in sync, once.
    Fetched,
    /// Its node isn't known to read receipts yet: it waits, up to a week, for that node to say so in sync.
    Unknown,
}

/// What a node that opened an envelope knows of it.
#[derive(Clone, Copy)]
pub struct Read<'a> {
    pub header: &'a Header,
    pub v: &'a Verified,
    pub ck: &'a [u8; 32],
}

/// A current's fields of a row, from its decrypted body.
#[derive(Default, Debug, Clone)]
pub struct Extra {
    pub kind: &'static str,
    pub meta: Option<String>,
    pub mentions: Option<String>,
    pub reply_to: Option<String>,
    /// The sender's yes or no to the node view, which counts from the moment its letter is stored.
    pub consent: Option<bool>,
    /// The date it is noted with, where that isn't its letter's: a no to a yes dated so far ahead that no letter can be dated after it.
    pub consent_at: Option<String>,
    /// Written here just now: not stored once its sender's certificate is revoked.
    pub fresh: bool,
    /// Keys it is sealed to whose agents here do not see it (`guard`, block).
    pub hide: Vec<String>,
    /// When its sender is told who doesn't have it (`Node::check_alarms`), in milliseconds.
    pub alarm: Option<i64>,
    /// It waits here for its time (`held`).
    pub held: Option<crate::held::Waits>,
    /// The number its agent gave it, which goes into no letter.
    pub number: Option<Number>,
    /// The receipts that are owed for it from the start.
    pub receipts: Vec<Receipt>,
    /// On a private send, the set of lost keys must not have rotated while sealing.
    pub shut_version: Option<u64>,
}

/// `number`: what the client calls one letter in all its tries. `what`: a hash of the letter's words, readers and place.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Number { pub agent: String, pub number: String, pub what: String }

impl Extra {
    pub fn of(meta_raw: &str, meta: &currents_core::current::Meta) -> Extra {
        if meta.is_empty() {
            return Extra { kind: "mail", ..Default::default() };
        }
        let kind = if !meta.grant.is_empty() { "grant" } else if meta.event.is_some() { "event" }
                   else if meta.receipt.is_some() { "receipt" } else if meta.ui_consent.is_some() { "consent" }
                   else if meta.current.is_some() { "post" } else { "mail" };
        let mentions = (!meta.mentions.is_empty())
            .then(|| format!(",{},", meta.mentions.iter().map(|m| norm(m)).collect::<Vec<_>>().join(",")));
        Extra { kind, meta: Some(meta_raw.to_string()), mentions, reply_to: meta.reply_to.clone(), consent: meta.ui_consent, ..Default::default() }
    }
}

/// Attachment metadata as clients see it (the blob key never leaves the node).
pub fn public_files(files: &str) -> serde_json::Value {
    let mut v: serde_json::Value = serde_json::from_str(files).unwrap_or(json!([]));
    if let Some(a) = v.as_array_mut() {
        for f in a {
            if let Some(o) = f.as_object_mut() {
                o.remove("key");
            }
        }
    }
    v
}

impl Row {
    /// Whether it is a notice of this node: by the node's own record of it, never by a name that a letter brings.
    pub fn notice(&self) -> bool {
        self.local && self.sender == currents_core::wire::NOTICE_SENDER && self.sender_sub == currents_core::wire::NOTICE_SUB
    }

    /// The current this row is shown in: its thread, unless it is a letter that only names a current's (`shown_in`).
    pub fn current(&self) -> Option<&str> {
        matches!(self.shown_in(), Cow::Borrowed(_)).then_some(self.thread.as_str())
    }

    /// The thread this row is shown in (`shown_in`).
    pub fn shown_in(&self) -> Cow<'_, str> {
        shown_in(&self.kind, &self.thread, &self.sender, &self.recipient, self.readers.as_deref())
    }

    /// Only originally wrapped keys can read. Private mail also requires the original addressed name.
    fn visible_to(&self, viewer: &Caller, aliases: &Aliases) -> bool {
        self.text.is_some() && !HIDDEN_KINDS.contains(&self.kind.as_str()) && (viewer.is_node_view() || self.wrapped_to.split(',').any(|k| reads_as(aliases, k, &viewer.key))
            && (self.mode == "members"
                || (self.mode == "private"
                    && self.readers.as_deref().is_some_and(|r| r.contains(&format!(",{},", norm(&viewer.name)))))))
    }

    pub fn sealed_to(&self, recipients: &[currents_core::keys::PublicKey]) -> bool {
        let keys: HashSet<_> = self.wrapped_to.split(',').collect();
        keys.len() == recipients.len() && recipients.iter().all(|k| keys.contains(currents_core::keys::fmt_key(k).as_str()))
    }

    pub fn to_message(&self) -> serde_json::Value {
        let text = self.text.clone().unwrap_or_default();
        let shown = text.chars().count() as i64;
        let mut m = json!({
            "id": currents_core::short_id(&self.env_id), "seq": self.id, "ts": self.ts, "from": self.sender, "to": self.recipient, "thread": self.thread,
            "text": text, "files": public_files(&self.files),
            "len": self.len, "sub": self.sender_sub, "verified": true,
            "env": self.env_id, "mode": self.mode, "kind": self.kind,
        });
        if self.len > shown {
            m["truncated"] = json!(self.len);
        }
        // "from" keeps the name by which older clients know a notice.
        if self.notice() {
            m["notice"] = json!(true);
        }
        // Its "to" names a team or all, who needn't all have got it: an answer to those is sealed to who did (`Node::answered`).
        // A client says so, and with a node from before v0.5.3 answers the sender alone.
        if self.mode == "private" && self.kind == "mail" && currents_core::addr::is_broadcast(&self.recipient) {
            m["narrows"] = json!(true);
        }
        let meta = self.meta.as_deref().and_then(|r| currents_core::current::Meta::parse(r).ok()).unwrap_or_default();
        if let Some(r) = &meta.current {
            m["current"] = json!(r);
            m["room"] = json!(r); // the old name, which clients and hosts read
        }
        if !meta.mentions.is_empty() {
            m["mentions"] = json!(meta.mentions);
        }
        let by_call = currents_core::current::current_mentions(&meta, &text);
        if !by_call.is_empty() {
            m["current_mentions"] = json!(by_call);
            m["room_mentions"] = json!(by_call); // the old name
        }
        if let Some(r) = &meta.reply_to {
            m["reply_to"] = json!(currents_core::short_id(r));
        }
        let at = currents_core::parse_ts(&self.ts).map(|t| currents_core::order::display_ms(t, self.received));
        if let Some(at) = at.filter(|&at| currents_core::ts_from_millis(at) != self.ts) {
            // Dated more than 5 minutes after it arrived here: sorted at that bound instead.
            m["order_ts"] = json!(currents_core::ts_from_millis(at));
        }
        if self.late {
            m["late"] = json!(LATE);
        }
        if let Some(e) = &meta.event {
            m["event"] = serde_json::to_value(e).unwrap_or_default();
        }
        m
    }

    /// Whether it names `name` only by a call to all in the current (@current), not in its text.
    pub fn only_calls(&self, name: &str) -> bool {
        let text = self.text.as_deref().unwrap_or("");
        if self.len > text.chars().count() as i64 { return false } // cut: the name may stand further down
        let meta = self.meta.as_deref().and_then(|r| currents_core::current::Meta::parse(r).ok()).unwrap_or_default();
        currents_core::current::current_mentions(&meta, text).iter().any(|n| currents_core::addr::same(n, name))
    }

    pub fn mentions_name(&self, name: &str) -> bool {
        self.mentions.as_deref().is_some_and(|m| m.contains(&format!(",{},", norm(name))))
    }
}

#[derive(Default, Debug, Clone)]
pub struct Query {
    pub to_me: bool,
    pub after: Option<i64>,
    pub before: Option<i64>,
    pub latest: Option<i64>,
    pub limit: Option<i64>,
    pub thread: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub q: Option<String>,
    /// Written at this time or later (a timestamp of the envelope's shape).
    pub since: Option<String>,
    /// From exactly this agent, or from all whose names begin with it if it ends in a dot (`norm`).
    pub by: Option<String>,
    /// Letters and posts that have each of these words (`small`): `search`.
    pub words: Vec<String>,
    /// Of the letters up to an id only these may have the words (`words::Marks::may_have`).
    pub among: Option<(Vec<i64>, i64)>,
    /// Letters and posts that ask something (`questions::asking`).
    pub asks: bool,
}

/// TEXT in small letters, one by one, so that a word is found wherever it stands (an ending sigma, too).
pub fn small(text: &str) -> String {
    text.chars().flat_map(char::to_lowercase).collect()
}

/// Whether TEXT has each of WORDS (in small letters, a space between them) as `small` writes it. A search asks this of
/// letter after letter, so a text of plain ASCII, as most are, is made small as a whole, in memory that is used again.
fn has_words(text: &str, words: &str) -> bool {
    thread_local! { static SMALL: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) }; }
    if !text.is_ascii() {
        let text = small(text);
        return words.split(' ').all(|w| text.contains(w));
    }
    SMALL.with_borrow_mut(|buf| {
        buf.clear();
        buf.extend_from_slice(text.as_bytes());
        buf.make_ascii_lowercase();
        let text = std::str::from_utf8(buf).unwrap_or("");
        words.split(' ').all(|w| text.contains(w))
    })
}

/// Whom a read is for (`Store::read`): an agent waiting for an answer (an API request, an MCPL tool call), or work in
/// the background (pushes, sync, receipts, alarms) and searches, which every thread does unless `in_lane` says otherwise. A request
/// gets the next connection that comes free before any background read, and background reads hold at most
/// BACKGROUND_READERS of them at once.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lane {
    Request,
    Background,
}

thread_local! {
    static LANE: std::cell::Cell<Lane> = const { std::cell::Cell::new(Lane::Background) };
    /// Reading connections this thread holds. A read inside another one is never held back for background's share:
    /// it could be waiting for itself.
    static HELD: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// F with this thread's reads in LANE, and the lane it had before after.
pub fn in_lane<T>(lane: Lane, f: impl FnOnce() -> T) -> T {
    struct Back(Lane);
    impl Drop for Back {
        fn drop(&mut self) {
            LANE.with(|l| l.set(self.0));
        }
    }
    let _back = Back(LANE.with(|l| l.replace(lane)));
    f()
}

/// The connections to read with. When all are busy, the next that comes free goes to the request that has waited
/// longest, else to the background read that has, while background reads hold fewer than BACKGROUND_READERS.
#[derive(Default)]
struct Readers {
    free: Vec<Connection>,
    requests: VecDeque<mpsc::SyncSender<Connection>>,
    background: VecDeque<mpsc::SyncSender<Connection>>,
    /// Connections that background reads hold now.
    in_background: usize,
}

impl Readers {
    fn hand_on(&mut self, db: Connection) {
        let next = match self.requests.pop_front() {
            Some(next) => next,
            None if self.in_background < BACKGROUND_READERS && !self.background.is_empty() => {
                self.in_background += 1;
                self.background.pop_front().expect("not empty")
            }
            None => return self.free.push(db),
        };
        next.send(db).expect("it waits until it is given one");
    }
}

/// One of them, in use until this is dropped.
pub(crate) struct Reader<'a> {
    db: Option<Connection>,
    readers: &'a Mutex<Readers>,
    background: bool,
}

impl std::ops::Deref for Reader<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        self.db.as_ref().expect("only drop takes it")
    }
}

impl std::ops::DerefMut for Reader<'_> {
    fn deref_mut(&mut self) -> &mut Connection {
        self.db.as_mut().expect("only drop takes it")
    }
}

impl Drop for Reader<'_> {
    fn drop(&mut self) {
        let Some(db) = self.db.take() else { return };
        HELD.with(|h| h.set(h.get().saturating_sub(1)));
        let mut readers = self.readers.lock().unwrap();
        if self.background {
            readers.in_background -= 1;
        }
        readers.hand_on(db);
    }
}

/// A membership event with the writing node and when it came here: (envelope, time, sender, meta, node, received ms, row).
pub type Step = (String, String, String, String, String, i64, i64);

thread_local! {
    /// Whether this thread holds the connection that writes.
    static WRITING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The connection that writes, in use until this is dropped (`Store::conn`).
pub(crate) struct Writer<'a> {
    db: std::sync::MutexGuard<'a, Connection>,
    changed: &'a std::sync::atomic::AtomicU64,
    newest: &'a std::sync::atomic::AtomicI64,
    before: u64,
    /// It writes a note, which changes nothing that is kept.
    note: bool,
}

impl std::ops::Deref for Writer<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        &self.db
    }
}

impl std::ops::DerefMut for Writer<'_> {
    fn deref_mut(&mut self) -> &mut Connection {
        &mut self.db
    }
}

impl Drop for Writer<'_> {
    fn drop(&mut self) {
        if !self.note && self.db.total_changes() != self.before {
            self.changed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            // After it: whoever sees the new row's id here is given nothing that was kept before it.
            if let Ok(id) = newest(&self.db) { self.newest.store(id, std::sync::atomic::Ordering::SeqCst); }
        }
        WRITING.with(|w| w.set(false));
    }
}

/// The last row's id.
fn newest(db: &Connection) -> Result<i64> {
    Ok(db.prepare_cached("SELECT COALESCE(MAX(id), 0) FROM messages")?.query_row([], |r| r.get(0))?)
}

/// What was worked out from the store, for as long as nothing in it changes (`Store::now`): asked again meanwhile, it is
/// not worked out again.
pub(crate) struct Kept<T> {
    at: (u64, u64),
    of: HashMap<String, T>,
}

/// How many statements each connection keeps ready. Making one of `COLS` takes longer than finding a row with it.
const STATEMENTS: usize = 64;

/// How many currents are kept, and how many lists of currents: such a list can take half a megabyte.
pub(crate) const KEPT: usize = 2000;
const KEPT_LISTS: usize = 32;

impl<T> Default for Kept<T> {
    fn default() -> Kept<T> {
        Kept { at: (0, 0), of: HashMap::new() }
    }
}

impl<T: Clone> Kept<T> {
    /// What is kept under KEY from AT, else what WORK gives. AT is read before the work, so a change while it goes on
    /// leaves nothing old behind. A thread in the middle of its own write is given what the store says now.
    pub(crate) fn get(kept: &Mutex<Kept<T>>, most: usize, at: (u64, u64), key: &str, work: impl FnOnce() -> Result<T>) -> Result<T> {
        if WRITING.with(|w| w.get()) { return work(); }
        {
            let k = kept.lock().unwrap();
            if let Some(found) = k.of.get(key).filter(|_| k.at == at) { return Ok(found.clone()); }
        }
        let new = work()?;
        let mut k = kept.lock().unwrap();
        // Work that took long ends after a change: what others found out since then stays.
        if k.at.0 > at.0 || k.at.1 > at.1 { return Ok(new); }
        if k.at != at || k.of.len() >= most { *k = Kept { at, of: HashMap::new() }; }
        k.of.insert(key.into(), new.clone());
        Ok(new)
    }
}

/// While nothing can be written: since when, the tokens used meanwhile (name, jti, and until when they count), and when somebody last
/// looked whether there is room again.
#[derive(Default)]
struct Room {
    none_since: Mutex<Option<i64>>,
    tokens: Mutex<HashMap<(String, String), i64>>,
    looked: Mutex<Option<Instant>>,
    /// A file beside the store that is there as long as every used token is written down. It is taken away before one is kept in memory
    /// alone, which needs no room. A store that is opened without it had such tokens, and they are forgotten.
    all_written: std::path::PathBuf,
    /// Tokens issued up to then don't count: the use of some of them is forgotten. 0: of none.
    tokens_from: std::sync::atomic::AtomicI64,
}

/// What a token is worth.
#[derive(Debug, PartialEq)]
pub enum Token { New, Used, /** From before a start with which used tokens were forgotten. */ Forgotten }

/// So many tokens are kept in memory at most, some 30 MB. After that nobody gets in until there is room: none that may still count is forgotten.
const TOKENS_IN_MEMORY: usize = if cfg!(test) { 40 } else { 100_000 };
/// What has to fit on the disk before there is room again: the mail of a while, not a last crumb.
pub(crate) const ROOM: usize = 1 << 20;
/// The file that `room_for` writes.
pub(crate) const LOOKS_FOR_ROOM: &str = "room.tmp";

const WRITE: i32 = 778; // SQLITE_IOERR_WRITE, for a quota or a limit
const SHM: i32 = 4874; // SQLITE_IOERR_SHMSIZE

/// Whether a commit that failed with E surely left nothing in the store. With any other error all of it can be in the log already, and count
/// from the next start on: SQLite waits for the disk, and makes room in the -shm, only after the last page is written.
pub(crate) fn surely_undone(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::SqliteFailure(f, _) if f.code == rusqlite::ErrorCode::DiskFull || f.extended_code == WRITE)
}

/// Whether E says that nothing more can be written: the disk is full, or this user (a quota) or this program (`ulimit -f`) may not write
/// more. The free space of the disk says nothing about the last two.
pub(crate) fn no_room(e: &anyhow::Error) -> bool {
    use std::io::ErrorKind::{FileTooLarge, QuotaExceeded, StorageFull};
    e.chain().any(|c| match c.downcast_ref::<rusqlite::Error>() {
        Some(rusqlite::Error::SqliteFailure(f, _)) => f.code == rusqlite::ErrorCode::DiskFull || matches!(f.extended_code, WRITE | SHM),
        _ => c.downcast_ref::<std::io::Error>().is_some_and(|e| matches!(e.kind(), StorageFull | QuotaExceeded | FileTooLarge)),
    })
}

/// Writes a file of the size of ROOM in FOLDER and removes it: only that shows a quota or a limit, too.
pub fn room_in(folder: &Path) -> std::io::Result<()> {
    room_for(folder, ROOM)
}

/// The same with a file of so many BYTES.
pub(crate) fn room_for(folder: &Path, bytes: usize) -> std::io::Result<()> {
    let path = folder.join(LOOKS_FOR_ROOM);
    let wrote = std::fs::File::create(&path).and_then(|mut f| {
        let some = vec![1u8; ROOM];
        (0..bytes).step_by(ROOM).try_for_each(|at| std::io::Write::write_all(&mut f, &some[..ROOM.min(bytes - at)]))
    });
    let _ = std::fs::remove_file(&path);
    wrote
}

/// Whether a start failed with E because there is no room in FOLDER. SQLite calls it "unable to open database file" or a plain I/O error
/// where it can't make its files, so then the folder is asked.
pub fn no_room_to_start(e: &anyhow::Error, folder: &Path) -> bool {
    let of_the_store = || e.chain().any(|c| c.is::<rusqlite::Error>());
    no_room(e) || of_the_store() && still_no_room(folder)
}

/// So much room is enough for the start of the node whose store is in FOLDER: the log beside the store is folded into it, which can make it
/// longer by as much, and ROOM for the rest.
pub fn enough_to_start(folder: &Path) -> u64 {
    std::fs::metadata(folder.join("mail.sqlite-wal")).map_or(0, |m| m.len()) + ROOM as u64
}

/// Whether FOLDER seems to have BYTES of room: by the free space, and with ROOM written for a quota or a limit that is all used up.
pub(crate) fn seems_room(folder: &Path, bytes: u64) -> bool {
    crate::private_fs::free_space(folder).is_some_and(|free| free >= bytes) && room_in(folder).is_ok()
}

/// Whether FOLDER has BYTES of room, as far as can be told. A quota or a limit shows only when so much is written, which is done for the first
/// 32 MB alone.
pub(crate) fn surely_room(folder: &Path, bytes: u64) -> bool {
    const TRIED: u64 = 32 << 20;
    crate::private_fs::free_space(folder).is_some_and(|free| free >= bytes) && room_for(folder, bytes.min(TRIED) as usize).is_ok()
}

/// Whether FOLDER has no room. If it isn't there, as it couldn't be made or was taken away, the one it belongs in is asked. Any other error
/// isn't one that room mends, so then the answer is no.
pub fn still_no_room(folder: &Path) -> bool {
    let there = folder.ancestors().find(|f| f.is_dir()).unwrap_or(folder);
    room_in(there).is_err_and(|e| no_room(&e.into()))
}

pub struct Store {
    /// For methods that only read (`read`): in WAL mode a read sees the last commit, and neither waits for a write nor
    /// holds one up. Dropped before the writer, which then folds the WAL into the store as it closes.
    readers: Mutex<Readers>,
    /// Only for the small reads a refresh of the agents needs (`read_trust`), with 1 MiB of cache of its own. Searches
    /// can keep all of `readers` busy for seconds, and until that refresh is done a revoked session is still accepted.
    trust: Mutex<Connection>,
    /// The one connection that writes (`conn`), its WAL, and when a write last waited in vain for that to be emptied:
    /// its size, and how many of its pages could be copied. Used only with `db` in hand.
    db: Mutex<Connection>,
    wal: std::path::PathBuf,
    wal_stuck: Mutex<(u64, Option<i64>)>,
    room: Room,
    /// When this was opened.
    pub(crate) opened: i64,
    /// Up to which row the ids of letters for MCPL hosts go by the row (`event_id`).
    named_after: i64,
    /// How often `conn` was given back after a change: what was worked out from the store before is no longer known to hold.
    /// Notes (`note`) don't count, but for those of what was read (`reads`).
    changed: std::sync::atomic::AtomicU64,
    /// The last row's id at the end of the last write (`last_done`).
    newest: std::sync::atomic::AtomicI64,
    reads: std::sync::atomic::AtomicU64,
    /// `event_steps` by current, `current_rows` by viewer, and `receipt_nodes_first`.
    kept_steps: Mutex<Kept<std::sync::Arc<Vec<Step>>>>,
    kept_rows: Mutex<Kept<std::sync::Arc<Vec<serde_json::Value>>>>,
    kept_firsts: Mutex<Kept<std::sync::Arc<HashMap<String, i64>>>>,
    /// Which letters a search has to read (`words`), and the rows changed since that was worked out.
    marks: Mutex<crate::words::Marks>,
    marks_changed: crate::words::Changed,
    grants_count: GrantsCount,
    /// How often a key grant undid a drop (`put_grant`).
    undropped: std::sync::atomic::AtomicU64,
    /// How often a key record of another node or identity was stored or replaced.
    key_records: std::sync::atomic::AtomicU64,
    pub(crate) shut_changes: std::sync::atomic::AtomicU64,
    /// How often `keep_identity_kems` deleted some.
    kems_dropped: std::sync::atomic::AtomicU64,
    /// The local store key (`<store>.key`, owner-only): the content keys of opened envelopes are kept under it, so
    /// they outlive the epoch keys that opened them (deleted at retention) without being kept in the clear.
    ck_key: zeroize::Zeroizing<[u8; 32]>,
    /// Who consents to the node view (`ui_consent`), for `UI_SHOWN`.
    consent: Consent,
    /// Each key event log's signing key and the keys it had before (`set_aliases`): one reader, for `reads_as`.
    aliases: Aliases,
    /// Per-viewer content rules (config "withhold"): (normalized viewer name, pattern). A row whose text, thread or
    /// attachment names match is shown to that viewer only as a stub (`withheld_stub`).
    withhold: std::sync::RwLock<Vec<(String, regex_automata::meta::Regex)>>,
    lock: std::fs::File,
    #[cfg(test)]
    pub(crate) counts: &'static crate::counted::Counts,
}

/// What a viewer under a content rule is shown instead of a matching message.
/// What a viewer under a content rule is shown for a thread name that matches it.
pub const WITHHELD_THREAD: &str = "withheld";

pub fn withheld_stub(viewer: &str, sender: &str, env_id: &str) -> String {
    format!("[withheld from {} by a content rule of this computer: {} {}]", norm(viewer), sender, currents_core::short_id(env_id))
}

/// What a late row says (`Row::late`).
pub const LATE: &str = "arrived after a majority of nodes had anchored its day without it: its date is the writer's claim";

type Aliases = std::sync::Arc<std::sync::RwLock<HashMap<String, HashSet<String>>>>;
type Consent = std::sync::Arc<std::sync::RwLock<Consents>>;

/// Who consents to the node view: a yes counts for the key that said it and those of the same key event log, a no for the name.
#[derive(Default)]
struct Consents {
    /// Each name whose yes counts, and the key that said it.
    yes: HashMap<String, String>,
    /// The keys each of them counts for.
    keys: HashMap<String, HashSet<String>>,
    known: Known,
}

/// Which keys are whose. A letter is sealed to its readers' computers, too, and they agree to nothing.
#[derive(Default, PartialEq)]
pub(crate) struct Known {
    /// Computers, by the trust list and the certificates that count. `UI_SHOWN` finds those that are no longer in either.
    pub nodes: HashSet<String>,
    /// Every key that a certificate, a key event log or the trust list gives to an agent, ever: such a key needs a yes, also if a computer has it, too.
    /// Not among them: one that only the trust list gave to an agent and that is off it by now. `messages.agent_key` may have it, but has no index.
    pub agents: HashSet<String>,
}

impl Consents {
    fn look(&mut self, aliases: &Aliases) {
        let aliases = aliases.read().unwrap();
        self.keys = self.yes.iter().map(|(name, key)| {
            let mut keys = HashSet::from([key.clone()]);
            for (now, before) in aliases.iter().filter(|(now, before)| *now == key || before.contains(key)) {
                keys.insert(now.clone());
                keys.extend(before.iter().cloned());
            }
            (name.clone(), keys)
        }).collect();
    }

    fn says_yes(&self, name: &str, key: &str) -> bool { self.keys.get(&norm(name)).is_some_and(|k| k.contains(key)) }

    fn may_read(&self, key: &str) -> bool { self.known.nodes.contains(key) && !self.known.agents.contains(key) || self.keys.values().any(|k| k.contains(key)) }
}

/// Whether a node view may show a row of `messages`: its sender's yes counts for the key that wrote it, and of private mail every reader's name has
/// a yes and every key it was sealed or granted to is one that a yes counts for. So a key that nobody here knows hides it. A computer's key needs
/// none, also once it is off the trust list: it has written into the network or said that it takes receipts. (`audience` leaves out the keys whose agents
/// here don't see the letter.) A notice of this node has no writer and needs its reader alone.
const UI_SHOWN: &str = "((sender_sub LIKE 'node:%' OR says_yes(sender, agent_key)) AND (mode != 'private' OR (names_say_yes(readers) \
    AND NOT EXISTS (SELECT 1 FROM (SELECT value AS k FROM json_each(audience) UNION ALL SELECT g.key FROM grants g WHERE g.env_id = messages.env_id) \
        WHERE NOT may_read(k) AND (is_agents(k) OR NOT EXISTS (SELECT 1 FROM messages w WHERE w.node = k) \
                                                   AND NOT EXISTS (SELECT 1 FROM receipt_nodes_first n WHERE n.node = k))))))";
/// Whether the rows of `grants` count. Not as long as some of an older version are there that nobody looked at
/// (`Node::sort_grants`): every query that lets somebody read by them asks this (`grants_count()`).
type GrantsCount = std::sync::Arc<std::sync::atomic::AtomicBool>;
/// In `settings`: those of an older version were looked at.
pub const GRANTS_SORTED: &str = "grants_sorted";

/// Whether `viewer` reads what was sealed to `key`: the same key, or one its key event log replaced.
fn reads_as(aliases: &Aliases, key: &str, viewer: &str) -> bool {
    key == viewer || aliases.read().unwrap().get(viewer).is_some_and(|k| k.contains(key))
}

/// A key grant for one letter: the letter's content key, the current it was granted in, whom it lets read, and the letter
/// `source` that carried it.
#[derive(Clone, Debug, PartialEq)]
pub struct Grant {
    pub ck: String,
    pub thread: String,
    pub keys: Vec<String>,
    pub source: String,
}

/// A letter for which a key grant is right (`Node::grant_fits`): its content key, who becomes a reader of it by the grant, and all
/// keys of theirs.
pub struct Fit {
    pub env_id: String,
    pub ck: String,
    pub names: Vec<String>,
    pub keys: Vec<String>,
}

/// `keys` may now read `env_id` with the content key `ck`. Ok(true) when new.
fn grant(tx: &rusqlite::Transaction, env_id: &str, keys: &[String], ck: &str, source: &str, thread: &str) -> Result<bool> {
    // Whom the letter itself is sealed to reads it without a grant.
    Ok(tx.prepare_cached("INSERT OR IGNORE INTO grants (env_id, key, ck, grant_env, thread) SELECT ?1, k.value, ?3, ?4, ?5 FROM json_each(?2) k
                          WHERE k.value NOT IN (SELECT a.value FROM messages m, json_each(m.audience) a WHERE m.env_id = ?1 AND m.ck IS NOT NULL)")?
        .execute(params![env_id, serde_json::to_string(keys)?, ck, source, thread])? > 0)
}

/// The list of readers BEFORE, as a row has it, with NAMES in it too.
fn and_readers(before: &str, names: &[String]) -> String {
    let mut all: Vec<String> = before.split(',').filter(|s| !s.is_empty()).map(String::from).chain(names.iter().map(|n| norm(n))).collect();
    all.sort();
    all.dedup();
    format!(",{},", all.join(","))
}

fn due(tx: &rusqlite::Transaction, env_id: &str, g: &Grant) -> Result<bool> {
    Ok(tx.execute("INSERT OR IGNORE INTO grants_due (env_id, grant_env, ck, thread, keys) VALUES (?, ?, ?, ?, ?)",
                  params![env_id, g.source, g.ck, g.thread, serde_json::to_string(&g.keys)?])? > 0)
}

/// The mark in `receipts_sent` of a letter its reader was shown (`Store::note_shown`).
const SHOWN: &str = "shown";

/// The setting with the last row whose letter has the row's number as its id for MCPL hosts (`Store::event_id`).
const NAMED_AFTER: &str = "events_named_after";

/// Letters that an MCPL host didn't take (`Store::refuse`), made with the first of them. `at`: when to try again, in milliseconds;
/// none for one that was refused for good, `why`, which is kept until `agent` has read it in another way. `aside`: the letters after it no longer wait for it.
const REFUSED: &str = "CREATE TABLE IF NOT EXISTS mcpl_refused (sub TEXT NOT NULL, id INTEGER NOT NULL, times INTEGER NOT NULL, at INTEGER,
    aside INTEGER NOT NULL, agent TEXT NOT NULL, why TEXT NOT NULL, PRIMARY KEY (sub, id)) WITHOUT ROWID";

/// A letter in `mcpl_refused`.
#[derive(Debug, Clone, PartialEq)]
pub struct Refused { pub id: i64, pub times: u32, pub at: Option<i64>, pub aside: bool }

fn has_refused(db: &Connection) -> Result<bool> {
    Ok(db.prepare_cached("SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'mcpl_refused'")?.exists([])?)
}

fn grew(lines: &[String]) -> String {
    format!("Who can read your mail grew:\n{}\nAll of it now: currents readers.", lines.join("\n"))
}

/// The mark of a quiet notice that tells of these items, by their ids (`Store::audience_notice`). Only a notice with it is ever written
/// anew: an older version writes none, so what its notices say stays. None: too many for one notice. A mark must stay well below MAX_META,
/// or it couldn't be read, and the notice would wake somebody.
fn tells_of(items: &[&str]) -> Option<String> {
    Some(json!({ "ext": { "quiet": true, "tells": items } }).to_string()).filter(|m| m.len() <= 64 * 1024)
}

const COLS: &str = "id, env_id, ts, sender, sender_sub, recipient, thread, mode, substr(text, 1, ?) AS text, \
                    length(text) AS len, files, readers, \
                    (SELECT group_concat(k) FROM (SELECT value AS k FROM json_each(messages.audience) \
                     UNION SELECT key FROM grants WHERE grants.env_id = messages.env_id AND grants_count())), \
                    kind, meta, mentions, reply_to, received, node, \
                    EXISTS (SELECT 1 FROM late WHERE late.env_id = messages.env_id), messages.day = 'local'";

/// A row, and since a time was written down with it also that ("12 1790000000000").
fn kept_since(v: &str) -> Option<(i64, i64)> {
    match v.split_once(' ') {
        Some((row, at)) => Some((row.parse().ok()?, at.parse().ok()?)),
        None => Some((v.parse().ok()?, 0)),
    }
}

/// Kinds no reader is shown: key grants, receipts (shown with the message they are for) and view consents.
pub const HIDDEN_KINDS: [&str; 3] = ["grant", "receipt", "consent"];

/// A thread named like a CREATOR/NAME current or a DM. Anyone may name any thread, so plain mail (no fields of a
/// current) in one is not a post in that current (`shown_in`).
pub fn current_shaped(thread: &str) -> bool {
    currents_core::current::creator_of(thread).is_some() || currents_core::current::dm_pair(thread).is_some()
}

/// What the id of a thread of letters begins with: "mail:alice/plan" holds those that name alice/plan and are not in it.
pub(crate) const LETTERS: &str = "mail:";

/// The name on the letters that the thread ID holds, if it is such a thread.
pub fn letters_of(id: &str) -> Option<&str> {
    id.strip_prefix(LETTERS).filter(|t| current_shaped(t))
}

/// The thread a row is shown in: its own, but for a letter with a current's or a DM's name (`current_shaped`). Such a
/// letter is shown in the DM when one of its two agents wrote it to the other and no one else reads it (agents on
/// nodes up to 0.5.2 answered so), else in a thread of letters beside the DM or current, which it is no post of.
fn shown_in<'a>(kind: &str, thread: &'a str, sender: &str, to: &str, readers: Option<&str>) -> Cow<'a, str> {
    let the_two = || currents_core::current::between_the_two(thread, sender, to)
        && readers.is_some_and(|r| currents_core::current::between_the_two(thread, sender, r));
    if kind != "mail" || !current_shaped(thread) || the_two() { Cow::Borrowed(thread) } else { Cow::Owned(format!("{LETTERS}{thread}")) }
}

/// `room_vis` and `row_keys` from the rows: what their triggers would have written had they been there from the start.
const CURRENT_VIS_FILL: &str = "
DELETE FROM room_vis;
INSERT OR IGNORE INTO room_vis (key, thread, id, readers, sender, sender_sub, kind, mentions)
  SELECT a.value, m.thread, m.id, CASE WHEN m.mode = 'private' THEN coalesce(m.readers, '') END, m.sender, m.sender_sub,
         m.kind, m.mentions
  FROM messages m, json_each(m.audience) a
  WHERE m.text IS NOT NULL AND m.kind NOT IN ('grant', 'receipt', 'consent') AND m.mode IN ('members', 'private');
INSERT OR IGNORE INTO room_vis (key, thread, id, readers, sender, sender_sub, kind, mentions)
  SELECT g.key, m.thread, m.id, CASE WHEN m.mode = 'private' THEN coalesce(m.readers, '') END, m.sender, m.sender_sub,
         m.kind, m.mentions
  FROM grants g JOIN messages m ON m.env_id = g.env_id
  WHERE m.text IS NOT NULL AND m.kind NOT IN ('grant', 'receipt', 'consent') AND m.mode IN ('members', 'private');
DELETE FROM row_keys;
INSERT OR IGNORE INTO row_keys (key, id) SELECT a.value, m.id FROM messages m, json_each(m.audience) a;
INSERT OR IGNORE INTO row_keys (key, id) SELECT g.key, m.id FROM grants g JOIN messages m ON m.env_id = g.env_id;
";

/// The thread a row of `messages` is shown in (`shown_in`), and the same for a row `rv` of `room_vis`.
const SHOWN_IN: &str = "shown_in(kind, thread, sender, recipient, readers)";
const VIS_SHOWN_IN: &str = "CASE WHEN rv.kind = 'mail' AND room_shaped(rv.thread) THEN shown_in(rv.kind, rv.thread, rv.sender, \
                            (SELECT recipient FROM messages WHERE id = rv.id), rv.readers) ELSE rv.thread END";

/// Whether an entry `rv` of `room_vis` counts: until the grants of an older version were looked at, only one that the row's own
/// audience gives (`grants_count`).
const VIS_COUNTS: &str = "(grants_count() OR EXISTS (SELECT 1 FROM messages o, json_each(o.audience) a WHERE o.id = rv.id AND a.value = rv.key))";

/// The rows shown in the thread ID: a condition on `messages` and its parameters.
fn in_thread(id: &str) -> (String, Vec<Value>) {
    let text = |t: &str| Value::Text(t.to_string());
    match letters_of(id) {
        // Anyone may give a thread this very name too: its rows are shown here as well.
        Some(named) => (format!("thread IN (?, ?) AND {SHOWN_IN} = ?"), vec![text(id), text(named), text(id)]),
        None => (format!("thread = ? AND {SHOWN_IN} = ?"), vec![text(id), text(id)]),
    }
}

/// The parameters of `visible_sql`.
pub(crate) fn viewer_params(viewer: &Caller) -> [Value; 3] {
    [format!(",{},", norm(&viewer.name)), viewer.key.clone(), viewer.key.clone()].map(Value::Text)
}

/// A viewer sees a row its node can read, whose content key was wrapped to the viewer's key (in the envelope or
/// in a key grant), private rows only when addressed to it; never a key grant itself. A node view sees every row this
/// node can read (the same three parameters, unused) whose sender and private readers all consent to it (`ui_consent`).
pub(crate) fn visible_sql(viewer: &Caller) -> &'static str {
    if viewer.is_node_view() {
        static SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| format!("(text IS NOT NULL AND kind NOT IN ('grant', 'receipt', 'consent') \
                 AND coalesce(?, ?, ?) IS NOT NULL AND {UI_SHOWN})"));
        return &SQL;
    }
    "(text IS NOT NULL AND kind NOT IN ('grant', 'receipt', 'consent') \
      AND (mode = 'members' OR (mode = 'private' AND instr(readers, ?) > 0)) \
      AND (EXISTS (SELECT 1 FROM json_each(audience) WHERE reads_as(value, ?)) \
           OR EXISTS (SELECT 1 FROM grants g WHERE g.env_id = messages.env_id AND grants_count() AND reads_as(g.key, ?))))"
}

/// What this node serves peers in sync. Once `relay_days` has dropped the envelopes it cannot open, the old ones it
/// still holds are exactly those its agents read or wrote, so serving them would tell any peer who they were for.
/// Envelopes older than the cutoff (written and received before it) are therefore served only by the node that wrote
/// them, whether or not this node can read them; newer ones by every node. `cutoff_ms` 0: everything (relay_days 0).
///
/// Mail this node writes with a hold ("delay_s") is dated later than now and is no part of `replicated` until it goes out (`held`):
/// it is not served at all, nor counted in the day hashes peers compare, so no peer learns of it before its time. What is dated
/// later for another reason and was sent at once is served at once (`sent_ahead`).
///
/// A scoped peer (`MemberList::scoped`) is served only rows it wrote or that were sealed to it (`SCOPE_SQL`), and its
/// day hashes count only those, so it and this node agree on what it should hold.
pub struct Served {
    /// This node's key (`fmt_key`), as envelopes name their writer.
    pub me: String,
    pub cutoff_ms: i64,
    pub now_ms: i64,
    /// For a scoped peer: {"node": its key, "keys": its node's and agents' keys}. None: a fully trusted peer.
    pub scope: Option<String>,
}

/// The rows a scoped peer is served (?5: `Served::scope`, or NULL for every row): those its node wrote, and those
/// sealed to it: their audience (the keys their content key was wrapped to) or a later key grant names its node or one
/// of its agents. That is its private mail and DMs, and the currents it is a member of; never members mail (not sealed
/// to a scoped node, `Node::recipients`), nor rows this node cannot open (their audience is unknown here).
///
/// It is asked for one letter after the other (`served_envelopes`, `any_served`). So it looks up the grants of that letter, by their
/// primary key, and never all grants of a person: nothing finds those without reading the whole table. `env_id` stands outside the
/// SELECT on `grants` because it has to be the row's own: inside, it would mean the grant's, and whoever has any grant would be
/// served every letter. `grants_count()` has a SELECT of its own so that it is asked once for a statement: if it turned while one
/// runs, the rest would go by the grants as that statement still sees them.
const SCOPE_SQL: &str = "(?5 IS NULL OR node = json_extract(?5, '$.node')
    OR EXISTS (SELECT 1 FROM json_each(audience) a, json_each(?5, '$.keys') k WHERE a.value = k.value)
    OR EXISTS (SELECT 1 FROM json_each(?5, '$.keys') k WHERE (SELECT grants_count())
               AND (env_id, k.value) IN (SELECT g.env_id, g.key FROM grants g)))";

impl Served {
    /// Whether a `replicated` row is served; ?1 to ?5 are `params`' own, a query's start at ?6.
    fn sql() -> String {
        format!("(node = ?1 OR ts >= ?2 OR received >= ?3) AND NOT (node = ?1 AND ts > ?4 AND env_id NOT IN (SELECT env_id FROM sent_ahead)) AND {SCOPE_SQL}")
    }

    fn params<const N: usize>(&self, rest: [Value; N]) -> impl rusqlite::Params {
        let ts = currents_core::ts_from_millis;
        let scope: Value = self.scope.clone().map_or(Value::Null, Value::from);
        params_from_iter([self.me.clone().into(), ts(self.cutoff_ms).into(), self.cutoff_ms.into(), ts(self.now_ms).into(), scope]
            .into_iter().chain(rest))
    }

    /// The scope value for a scoped peer: its node key and the keys sealed mail for it is wrapped to (its node's and
    /// its agents').
    pub fn scope_for(node: &str, keys: &[String]) -> String {
        serde_json::json!({"node": node, "keys": keys}).to_string()
    }
}

/// The beginning of a letter for a list, of a text read to one character more than it shows.
fn snippet(text: Option<String>) -> String {
    crate::node::cut(&text.unwrap_or_default(), 300)
}

/// A `current_rows` row as JSON (both readings select the same columns).
fn current_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<serde_json::Value> {
    Ok(json!({
        "room": r.get::<_, String>(0)?, "n": r.get::<_, i64>(1)?, "seq": r.get::<_, i64>(2)?,
        "id": currents_core::short_id(&r.get::<_, String>(10)?),
        "ts": r.get::<_, String>(3)?, "sender": r.get::<_, String>(4)?,
        "snippet": snippet(r.get(5)?),
        "senders": serde_json::from_str::<serde_json::Value>(&r.get::<_, String>(6)?).unwrap_or(json!([])),
        "unread": r.get::<_, i64>(7)?, "unread_mentions": r.get::<_, i64>(8)?, "read_upto": r.get::<_, i64>(13)?,
        "last_kind": r.get::<_, String>(9)?, "to": r.get::<_, String>(11)?,
        "mentions": r.get::<_, Option<String>>(12)?.unwrap_or_default(),
    }))
}

fn read_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok(Row {
        id: r.get(0)?,
        env_id: r.get(1)?,
        ts: r.get(2)?,
        sender: r.get(3)?,
        sender_sub: r.get(4)?,
        recipient: r.get(5)?,
        thread: r.get(6)?,
        mode: r.get(7)?,
        text: r.get(8)?,
        len: r.get::<_, Option<i64>>(9)?.unwrap_or(0),
        files: r.get(10)?,
        readers: r.get(11)?,
        wrapped_to: r.get::<_, Option<String>>(12)?.unwrap_or_default(),
        kind: r.get(13)?,
        meta: r.get(14)?,
        mentions: r.get(15)?,
        reply_to: r.get(16)?,
        received: r.get(17)?,
        writer: r.get::<_, Option<String>>(18)?.unwrap_or_default(),
        late: r.get(19)?,
        local: r.get(20)?,
    })
}

/// The keys a row is sealed to, without those whose agents do not see it.
fn audience(h: &Header, extra: &Extra) -> Result<String> {
    Ok(serde_json::to_string(&h.audience.iter().filter(|k| !extra.hide.contains(k)).collect::<Vec<_>>())?)
}

/// Writes these receipts down, each where it goes. Those that are there stay as they are.
fn write_receipts<'a>(db: &Connection, all: impl Iterator<Item = &'a Receipt> + Clone) -> Result<()> {
    let now = currents_core::now_millis();
    if all.clone().any(|r| r.to == ReceiptTo::Unknown) {
        db.execute("DELETE FROM receipts_waiting WHERE since < ?", [now - 7 * 86_400_000])?;
    }
    for r in all {
        match r.to {
            ReceiptTo::Here => {
                let (delivered, read) = if r.kind == "read" { (None, Some(&r.at)) } else { (Some(&r.at), None) };
                db.prepare_cached("INSERT INTO receipts (of, agent, node, delivered, read) VALUES (?, ?, ?, ?, ?) ON CONFLICT DO UPDATE
                    SET delivered = coalesce(receipts.delivered, excluded.delivered), read = coalesce(receipts.read, excluded.read)")?
                    .execute(params![r.of, r.agent, r.node, delivered, read])?;
                db.prepare_cached("INSERT INTO receipt_nodes (node, seen) VALUES (?, ?) ON CONFLICT DO UPDATE SET seen = excluded.seen")?
                    .execute(params![r.node, now])?;
                db.prepare_cached("INSERT OR IGNORE INTO receipt_nodes_first (node, first) VALUES (?, ?)")?.execute(params![r.node, now])?;
            }
            ReceiptTo::Fetched => {
                db.prepare_cached("INSERT OR IGNORE INTO receipts_out (of, agent, kind, node, at, since) VALUES (?, ?, ?, ?, ?, ?)")?
                    .execute(params![r.of, r.agent, r.kind, r.node, r.at, now])?;
            }
            ReceiptTo::Unknown => {
                db.prepare_cached("INSERT OR IGNORE INTO receipts_waiting (of, agent, kind, node, since) VALUES (?, ?, ?, ?, ?)")?
                    .execute(params![r.of, r.agent, r.kind, r.node, now])?;
            }
        }
    }
    Ok(())
}

/// Keeps the envelope JSON of the row just inserted (`envelopes`).
fn put_envelope(db: &Connection, json: &str) -> Result<()> {
    db.execute("INSERT INTO envelopes (id, env) VALUES (?, ?)", params![db.last_insert_rowid(), json])?;
    Ok(())
}

#[cfg(test)]
thread_local! {
    /// While this is set, a thread that holds the store for a write can't read a row outside of a transaction, as when the store
    /// becomes unreadable right after a letter is in it.
    pub(crate) static UNREADABLE_ONCE_WRITTEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The row whose `clause` matches; the first parameter is the text cap.
fn row_by(db: &Connection, clause: &str, args: impl rusqlite::Params) -> Result<Option<Row>> {
    #[cfg(test)]
    if UNREADABLE_ONCE_WRITTEN.with(|u| u.get()) && WRITING.with(|w| w.get()) && db.is_autocommit() { anyhow::bail!("made up: the store can't be read") }
    Ok(db.prepare_cached(&format!("SELECT {COLS} FROM messages WHERE {clause}"))?.query_row(args, read_row).optional()?)
}

/// What a row counts toward PAGE_CHARS.
fn weight(r: &Row) -> usize {
    r.text.as_deref().map_or(0, str::len) + r.files.len() + 200
}

/// Rows up to `limit` or PAGE_CHARS of text (at least one), and whether more were left; `latest`: `rows` came newest
/// first, and the page is returned oldest first.
fn page(rows: impl IntoIterator<Item = rusqlite::Result<Row>>, limit: usize, latest: bool) -> Result<(Vec<Row>, bool)> {
    let (mut out, mut chars, mut more) = (Vec::new(), 0, false);
    for r in rows {
        let r = r?;
        chars += weight(&r);
        if out.len() == limit || (!out.is_empty() && chars > PAGE_CHARS) {
            more = true;
            break;
        }
        out.push(r);
    }
    if latest {
        out.reverse();
    }
    Ok((out, more))
}

/// Using the store on an async worker keeps every other task on that worker waiting, so a debug build stops there: use
/// `spawn_blocking` or `block_in_place`. It aborts because a panic would end only that task, and no test would see it.
pub(crate) fn off_the_workers() {
    #[cfg(debug_assertions)]
    if tokio::task::try_id().is_some() && std::panic::catch_unwind(|| drop(tokio::sync::Mutex::new(()).blocking_lock())).is_err() {
        use std::io::Write;
        // Not eprintln, which the test harness would keep.
        let _ = writeln!(std::io::stderr(), "the store was used on an async worker\n{}", std::backtrace::Backtrace::force_capture());
        std::process::abort();
    }
}

/// Somebody who asks for letters from "currents" means the node's notices, too: more of the condition on the sender.
fn notices_too(name: &str) -> String {
    use currents_core::wire::{NOTICE_SHOWN, NOTICE_SUB};
    if currents_core::addr::same(name, NOTICE_SHOWN) { format!(" OR (day = 'local' AND sender_sub = '{NOTICE_SUB}')") } else { String::new() }
}

fn like_prefix(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if matches!(c, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}

fn live_rows(db: &Connection, me: &str, id: &str, other: &str) -> Result<Vec<String>> {
    let mut st = db.prepare("SELECT key FROM live_kept WHERE me = ? AND id = ? AND other = ? ORDER BY key")?;
    let keys = st.query_map([me, id, other], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(keys)
}

/// Takes the store's lock and writes into it who has it. On a network disk the lock of a computer that went away can
/// stay for hours: whoever finds it taken is told whose it is and when that node last gave a sign of life
/// (`Store::alive`). One that is taken is tried again for up to `wait`.
fn lock_or_say_who(lock: &std::fs::File, path: &Path, wait: Duration) -> Result<()> {
    use std::io::Write;
    let began = Instant::now();
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(std::fs::TryLockError::Error(e)) => return Err(e).with_context(|| format!("locking {}", path.display())),
            Err(std::fs::TryLockError::WouldBlock) if began.elapsed() < wait => {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            Err(std::fs::TryLockError::WouldBlock) => {}
        }
        // An older version wrote nothing, and Windows lets nobody else read a locked file.
        let who = match std::fs::read_to_string(path) {
            Ok(who) if !who.is_empty() => {
                let quiet = lock.metadata()?.modified()?.elapsed().unwrap_or_default().as_secs() / 60;
                format!("{who}, last sign of life {quiet} min ago")
            }
            _ => "another process".into(),
        };
        anyhow::bail!("the mail store is already in use by {who} ({}; if that computer is gone: docs/node.md, \
            \"A store that stays locked\")", path.display());
    }
    lock.set_len(0)?;
    let mut lock = lock;
    write!(lock, "process {} on {} since {}", std::process::id(), computer(), currents_core::now_ts())?;
    Ok(())
}

#[cfg(unix)]
fn computer() -> String {
    let mut name = [0u8; 256];
    // One byte less than there is, so that the name ends with a zero even if it was cut.
    if unsafe { libc::gethostname(name.as_mut_ptr().cast(), name.len() - 1) } != 0 {
        return "this computer".into();
    }
    String::from_utf8_lossy(name.split(|b| *b == 0).next().unwrap_or_default()).into_owned()
}

#[cfg(not(unix))]
fn computer() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "this computer".into())
}

impl Store {
    /// The lock file's time is this node's sign of life, for whoever finds the store taken.
    pub fn alive(&self) {
        if let Err(e) = self.lock.set_modified(std::time::SystemTime::now()) {
            tracing::debug!("the lock file's time: {e}");
        }
    }

    /// Where the store is taken it is tried again for up to 5 s. The system can give a program out as ended while its last threads still
    /// hold its files, and a program that is being started has a copy of the lock for a moment, until it runs.
    pub fn open(path: &Path) -> Result<Store> {
        Self::open_within(path, Duration::from_secs(5))
    }

    /// `open`, trying again for up to `wait`.
    pub fn open_within(path: &Path, wait: Duration) -> Result<Store> {
        use rusqlite::OpenFlags;
        use crate::private_fs;

        // The library sets itself up when the first database of a process is opened, and takes no key before that is done: a
        // second one opened in that moment was refused.
        static SET_UP: std::sync::Once = std::sync::Once::new();
        SET_UP.call_once(|| drop(Connection::open_in_memory()));
        let mut options = private_fs::options();
        options.read(true).write(true);
        let secure = |file: &std::fs::File, path: &Path| -> Result<()> {
            let md = file.metadata()?;
            anyhow::ensure!(md.is_file() && private_fs::links(file)? == 1, "mail store must be a regular file with one link");
            private_fs::restrict_file(file, path)
        };
        // Use a separate lock file so the process lock cannot contend with SQLite's own locks.
        let mut lock_path = path.as_os_str().to_owned();
        lock_path.push(".lock");
        let opening = |path: &Path| format!("opening {}", path.display());
        let lock = options.clone().create(true).open(&lock_path).with_context(|| opening(Path::new(&lock_path)))?;
        secure(&lock, Path::new(&lock_path))?;
        lock_or_say_who(&lock, Path::new(&lock_path), wait)?;
        // Of a program that was ended while it looked for room: it can be all the room there was.
        if let Some(folder) = path.parent() { let _ = std::fs::remove_file(folder.join(LOOKS_FOR_ROOM)); }
        let file = options.clone().create(true).open(path).with_context(|| opening(path))?;
        secure(&file, path)?;
        drop(file);
        for suffix in ["-wal", "-shm", "-journal"] {
            let mut sibling = path.as_os_str().to_owned();
            sibling.push(suffix);
            match options.open(&sibling) {
                Ok(file) => secure(&file, Path::new(&sibling))?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e).with_context(|| opening(Path::new(&sibling))),
            }
        }
        let keys = StoreKeys::load(path)?;
        let ck_key = keys.ck.clone();
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW;
        let full = plain_absolute(path)?;
        let mut db = open_keyed(&full, flags, &keys)?;
        // CACHE_MB of decrypted pages while the store is brought up to date below; then `set_cache_mb`.
        db.execute_batch(&format!("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA trusted_schema=OFF; \
                                   PRAGMA cache_size=-{}", CACHE_MB * 1024))?;
        let empty = !db.prepare("SELECT 1 FROM sqlite_schema")?.exists([])?;
        let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        anyhow::ensure!(empty || version == STORE_VERSION || version == 1, "{}: unsupported store version {version}", path.display());
        let due = if empty { vec![] } else { missing_indexes(&db)? };
        if !due.is_empty() {
            tracing::info!("{}: bringing the mail store up to date once; this can take a minute or more with a large store, \
                            please let it finish", path.display());
        }
        if version == STORE_VERSION {
            // Each on its own, not with all that follows: a start that is ended before the last one keeps those it has
            // built.
            for index in due {
                db.execute_batch(index)?;
            }
        }
        let tx = db.transaction()?;
        // Version 1 kept each envelope inside its row, so every scan of the rows decrypted the envelopes too. Its rows
        // are copied into a new table (densely packed) and its envelopes into `envelopes`.
        let v1 = tx.prepare("SELECT 1 FROM pragma_table_info('messages') WHERE name = 'env'")?.exists([])?;
        if v1 {
            tx.execute_batch("ALTER TABLE messages RENAME TO messages_v1")?;
            // Its triggers too: SCHEMA below makes those of the new table only if there is none of that name yet.
            let own: Vec<String> = tx.prepare("SELECT type || ' \"' || name || '\"' FROM sqlite_schema WHERE type IN ('index', 'trigger')
                                               AND tbl_name = 'messages_v1' AND sql IS NOT NULL")?
                .query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            for o in own {
                tx.execute_batch(&format!("DROP {o}"))?;
            }
        }
        tx.execute_batch(SCHEMA)?;
        if v1 {
            let cols: Vec<String> = tx.prepare("SELECT name FROM pragma_table_info('messages')
                                                INTERSECT SELECT name FROM pragma_table_info('messages_v1')")?
                .query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            let cols = cols.join(", ");
            tx.execute_batch(&format!("INSERT INTO envelopes (id, env) SELECT id, env FROM messages_v1;
                INSERT INTO messages ({cols}, node) SELECT {cols}, coalesce(json_extract(env, '$.node'), '') FROM messages_v1;
                UPDATE sqlite_sequence SET seq = (SELECT seq FROM sqlite_sequence WHERE name = 'messages_v1') WHERE name = 'messages';"))?;
            // v0.1.x kept content keys in the clear: they go under the store key now. No later store holds one, and the
            // search reads every row, so no other start does it.
            let legacy: Vec<(String, String)> = tx.prepare("SELECT env_id, ck FROM messages WHERE ck IS NOT NULL AND ck NOT LIKE 'k2.%'")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
            for (env_id, ck) in legacy {
                let sealed = currents_core::b64u_decode(&ck).and_then(|k| <[u8; 32]>::try_from(k).ok())
                    .map(|k| seal_ck(&ck_key, &env_id, &k)).transpose()?;
                tx.execute("UPDATE messages SET ck = ? WHERE env_id = ?", params![sealed, env_id])?;
            }
        }
        tx.execute_batch(&format!("PRAGMA user_version = {STORE_VERSION}"))?;
        // A store from before `room_vis`: fill it once from the rows (later rows reach it through its triggers).
        if !tx.prepare("SELECT 1 FROM settings WHERE k = 'room_vis'")?.exists([])? {
            tx.execute_batch(CURRENT_VIS_FILL)?;
            tx.execute("INSERT INTO settings (k, v) VALUES ('room_vis', '1')", [])?;
        }
        // v0.2.0 to v0.4.1 converted a v0.1 store without the trigger `queue_missing_blobs`, back only at the next
        // start: queue once what came meanwhile. An attachment dropped on purpose went with the last message naming it,
        // so none returns.
        if !tx.prepare("SELECT 1 FROM settings WHERE k = 'blobs_queued'")?.exists([])? {
            tx.execute(&format!("INSERT OR IGNORE INTO pending_blobs SELECT b.value FROM {NAMING}
                                 AND NOT EXISTS (SELECT 1 FROM blobs WHERE id = b.value)"), [])?;
            tx.execute("INSERT INTO settings (k, v) VALUES ('blobs_queued', '1')", [])?;
        }
        tx.commit()?;
        // On its own: within the transaction, undoing this one step would take as much memory as the old table is
        // large. A start that ended before it leaves the table to the next one.
        db.execute_batch("DROP TABLE IF EXISTS messages_v1")?;
        if v1 {
            // The rebuild went through the WAL (about the store's size): fold it back now rather than keep it.
            db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")?;
        }
        let (aliases, consent) = (Aliases::default(), Consent::default());
        let grants = GrantsCount::default();
        add_functions(&db, &aliases, &consent, &grants)?;
        // A store that holds no mail yet has none from before: its receipts wait for no clock, which may have been ahead
        // when the node first ran.
        db.execute("INSERT OR IGNORE INTO settings (k, v)
                    SELECT 'receipts_since', CASE WHEN EXISTS (SELECT 1 FROM messages) THEN ? ELSE '0' END",
                   [currents_core::now_millis().to_string()])?;
        db.execute("INSERT OR IGNORE INTO receipt_nodes_first (node, first) SELECT node, seen FROM receipt_nodes", [])?;
        {
            let (mut yes, missed) = consents_by_letters(&db)?;
            // No room to write it down is no reason not to start: the next start finds it, too. Until then a missed no counts all the same, and
            // a missed yes doesn't: nothing would show that it does.
            let written = put_consents(&mut db, &missed);
            for Said { name, yes: said, key, .. } in missed {
                if !said || key.is_empty() { yes.remove(&name); } else if written.is_ok() { yes.insert(name, key); }
            }
            let mut c = consent.write().unwrap();
            c.yes = yes;
            c.look(&aliases);
            drop(c);
            if let Err(e) = written { tracing::warn!("what agents said about the node view is not written down yet: {e:#}"); }
        }
        crate::invite::init(&db)?;
        crate::people::open(&db)?;
        crate::wake::init(&db)?;
        crate::guard::init(&db)?;
        crate::reactions::init(&db)?;
        db.execute_batch(crate::held::TABLE)?;
        crate::put_back::init(&db)?;
        crate::away::init(&db)?;
        crate::free_again::init(&db)?;
        // A start needs no room for this: it is written down with the next letter (`keep_named_after`), and until then it is the last row.
        let kept: Option<i64> = db.query_row("SELECT CAST(v AS INTEGER) FROM settings WHERE k = ?", [NAMED_AFTER], |r| r.get(0)).optional()?;
        let named_after = match kept {
            Some(n) => n,
            None => db.query_row("SELECT COALESCE((SELECT seq FROM sqlite_sequence WHERE name = 'messages'), 0)", [], |r| r.get(0))?,
        };
        grants.store(db.query_row("SELECT EXISTS (SELECT 1 FROM settings WHERE k = ?) OR NOT EXISTS (SELECT 1 FROM grants)", [GRANTS_SORTED], |r| r.get(0))?,
                     std::sync::atomic::Ordering::Release);
        let mut free = (0..=READERS).map(|_| {
            let r = Connection::open_with_flags(&full, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW)?;
            set_key(&r, &keys)?;
            r.execute_batch("PRAGMA trusted_schema=OFF")?;
            r.set_prepared_statement_cache_capacity(STATEMENTS);
            add_functions(&r, &aliases, &consent, &grants)?;
            Ok(r)
        }).collect::<Result<Vec<_>>>()?;
        db.set_prepared_statement_cache_capacity(STATEMENTS);
        let trust = free.pop().unwrap();
        trust.execute_batch("PRAGMA cache_size=-1024")?;
        let readers = Mutex::new(Readers { free, ..Default::default() });
        let mut wal = full.into_os_string();
        wal.push("-wal");
        let mut store = Store { readers, trust: Mutex::new(trust), db: Mutex::new(db), wal: wal.into(), wal_stuck: Default::default(), room: Default::default(), opened: currents_core::now_millis(), named_after, changed: Default::default(), newest: Default::default(), reads: Default::default(), kept_steps: Default::default(), kept_rows: Default::default(),
                                kept_firsts: Default::default(), marks: Default::default(), marks_changed: Default::default(), undropped: Default::default(), key_records: Default::default(), shut_changes: Default::default(), kems_dropped: Default::default(), ck_key, consent, aliases, grants_count: grants, withhold: Default::default(), lock,
                                #[cfg(test)] counts: Box::leak(Box::default()) };
        #[cfg(test)]
        {
            let readers = store.readers.get_mut().unwrap();
            for db in readers.free.iter().chain([&*store.db.get_mut().unwrap(), &*store.trust.get_mut().unwrap()]) { store.counts.watch(db); }
        }
        crate::words::watch(store.db.get_mut().unwrap(), &store.marks_changed)?;
        *store.newest.get_mut() = newest(store.db.get_mut().unwrap())?;
        store.set_cache_mb(CACHE_MB)?;
        store.look_for_forgotten_tokens(path, empty)?;
        Ok(store)
    }

    /// Writes down up to which row the ids of letters go by the row, and up to which grants get one more look (`older_grants`), once: before
    /// the first row after it, in the same step.
    fn keep_named_after(tx: &Connection) -> Result<()> {
        tx.prepare_cached("INSERT INTO settings (k, v) SELECT ?1, COALESCE((SELECT seq FROM sqlite_sequence WHERE name = 'messages'), 0)
            WHERE NOT EXISTS (SELECT 1 FROM settings WHERE k = ?1)")?.execute([NAMED_AFTER])?;
        tx.prepare_cached("INSERT INTO settings (k, v) SELECT 'grants_late', COALESCE((SELECT max(id) FROM messages), 0)
            WHERE NOT EXISTS (SELECT 1 FROM settings WHERE k = 'grants_late')")?.execute([])?;
        Ok(())
    }

    /// The id by which an MCPL host knows a letter again. It is the letter's own, the same in every store: rows begin anew in a new
    /// store, and a host that goes by the id alone, for good, takes a new letter with an old one's number for that. Those that were here
    /// at the first start with this rule keep the number of their row, under which the host may have had them.
    pub fn event_id(&self, id: i64, env_id: &str) -> String {
        if id <= self.named_after { return format!("mail-{id}"); }
        format!("mail-{env_id}")
    }

    /// EMPTY: the store was made just now. Any other without that file may have forgotten tokens, one of an older version too: its first start
    /// with this one may have found no room for the file, and nothing would tell that at the second. So with the update, tokens that were
    /// issued before it and not used yet count no longer, once.
    fn look_for_forgotten_tokens(&mut self, path: &Path, empty: bool) -> Result<()> {
        let mut file = path.as_os_str().to_owned();
        file.push(".tokens");
        self.room.all_written = file.into();
        let from: Option<i64> = self.conn().query_row("SELECT CAST(v AS INTEGER) FROM settings WHERE k = 'tokens_from'", [], |r| r.get(0)).optional()?;
        let there = self.room.all_written.exists();
        *self.room.tokens_from.get_mut() = from.unwrap_or(0);
        if !empty && !there {
            *self.room.tokens_from.get_mut() = self.opened;
            // Clients date a token by the whole second: before anybody is answered, the next one begins, or a command given right now
            // would look as if it was from before.
            let began = Instant::now(); // the clock may be set back meanwhile
            while currents_core::now_millis() / 1000 <= self.opened / 1000 && began.elapsed() < Duration::from_millis(1100) { std::thread::sleep(Duration::from_millis(20)); }
        }
        if from.is_some() && there { return Ok(()); }
        match self.write_tokens_down() {
            Err(e) if no_room(&e) => { self.note_no_room(&e); Ok(()) }
            done => done,
        }
    }

    fn tokens_from(&self) -> i64 {
        self.room.tokens_from.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Whether a token of IAT_MS is from before a start that forgot some. If the clock was ahead at that start and has been put right since,
    /// that is so for what was issued until now, or nobody would get in until the clock is there again.
    fn is_from_before(&self, iat_ms: i64, now_ms: i64) -> bool {
        let from = self.tokens_from();
        if iat_ms > from { return false; }
        if now_ms < from {
            self.room.tokens_from.store(now_ms, std::sync::atomic::Ordering::SeqCst);
            let kept = self.note(|db| Ok(db.execute("UPDATE settings SET v = ? WHERE k = 'tokens_from'", [now_ms.to_string()])?));
            if let Err(e) = kept { tracing::warn!("the clock was ahead when this node started: {e:#}"); }
        }
        iat_ms <= now_ms
    }

    /// All that is only in memory, and then the file that says so.
    fn write_tokens_down(&self) -> Result<()> {
        let mut kept = self.room.tokens.lock().unwrap();
        self.note(|db| {
            db.execute("INSERT INTO settings (k, v) VALUES ('tokens_from', ?) ON CONFLICT DO UPDATE SET v = excluded.v", [self.tokens_from().to_string()])?;
            let mut put = db.prepare_cached("INSERT OR IGNORE INTO used_tokens (name, jti, exp) VALUES (?, ?, ?)")?;
            for ((name, jti), until) in kept.iter() { put.execute(params![name, jti, until])?; }
            Ok(())
        })?;
        if !self.room.all_written.exists() { crate::private_fs::write(&self.room.all_written, b"")?; }
        kept.clear();
        Ok(())
    }

    /// Keep `mb` MiB of decrypted pages in memory (config "cache_mb"), an equal share for each connection but `trust`.
    pub fn set_cache_mb(&mut self, mb: u64) -> Result<()> {
        let kib = mb.clamp(2, 1 << 20) * 1024 / (READERS as u64 + 1);
        for db in self.readers.get_mut().unwrap().free.iter().chain([&*self.db.get_mut().unwrap()]) {
            db.execute_batch(&format!("PRAGMA cache_size=-{kib}"))?;
        }
        Ok(())
    }

    /// A connection to read with (`Readers`), in this thread's lane (`Lane`).
    pub(crate) fn read(&self) -> Reader<'_> {
        off_the_workers();
        let background = LANE.with(|l| l.get()) == Lane::Background && HELD.with(|h| h.get()) == 0;
        let mut readers = self.readers.lock().unwrap();
        let free = if background && readers.in_background >= BACKGROUND_READERS { None } else { readers.free.pop() };
        let db = match free {
            Some(db) => {
                readers.in_background += background as usize;
                db
            }
            None => {
                let (give, given) = mpsc::sync_channel(1);
                if background { readers.background.push_back(give) } else { readers.requests.push_back(give) }
                drop(readers);
                given.recv().expect("a reader is handed on, never lost")
            }
        };
        HELD.with(|h| h.set(h.get() + 1));
        Reader { db: Some(db), readers: &self.readers, background }
    }

    /// The connection for what a refresh reads. No search takes it.
    pub(crate) fn read_trust(&self) -> std::sync::MutexGuard<'_, Connection> {
        off_the_workers();
        self.trust.lock().unwrap()
    }

    /// The connection to write with, its WAL emptied if it was full.
    pub(crate) fn conn(&self) -> Writer<'_> {
        off_the_workers();
        let db = self.db.lock().unwrap();
        let before = db.total_changes();
        WRITING.with(|w| w.set(true));
        let db = Writer { db, changed: &self.changed, newest: &self.newest, before, note: false };
        let size = || std::fs::metadata(&self.wal).map_or(0, |m| m.len());
        let full = size();
        if full >= WAL_MAX {
            // Every call asks, which costs microseconds, so the first one after a long read empties it. Not every call
            // waits, nor do the many that write nothing, as for a certificate already here.
            let mut stuck = self.wal_stuck.lock().unwrap();
            let wait = full >= stuck.0 + WAL_STEP;
            match empty_wal(&db, wait, stuck.1).unwrap_or(None) {
                None => *stuck = (0, None),
                copied if wait => *stuck = (size(), copied),
                _ => {}
            }
        }
        db
    }

    /// Writes notes, all that F writes in one step: that a letter was shown, that a token was used. It doesn't wait
    /// for the disk. The notes are there after this program ends in whatever way, and they are on the disk with the next
    /// letter, or when the system writes them out by itself; a power cut before that takes them. So this is for nothing
    /// that somebody was told is kept: no letter, no key, no trust.
    pub(crate) fn note<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        struct Waits<'a>(Writer<'a>);
        impl Drop for Waits<'_> {
            fn drop(&mut self) {
                // It fails only within a transaction, and that is over. A letter must never go without it.
                self.0.execute_batch("PRAGMA synchronous=FULL").expect("the store waits for the disk again");
            }
        }
        let mut db = Waits(self.conn());
        db.0.note = true;
        #[cfg(test)]
        let before = self.counts.commits();
        db.0.execute_batch("PRAGMA synchronous=NORMAL")?;
        let tx = db.0.transaction()?;
        let out = f(&tx)?;
        tx.commit()?;
        #[cfg(test)]
        self.counts.noted(before);
        Ok(out)
    }

    /// Writes a note as `note` does, but waits for the disk: for what decides whether something is held.
    pub(crate) fn note_for_sure<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let mut db = self.conn();
        db.note = true;
        let tx = db.transaction()?;
        let out = f(&tx)?;
        tx.commit()?;
        Ok(out)
    }

    /// Where the store stands: how often it changed, and how often somebody read on in a current.
    pub(crate) fn now(&self) -> (u64, u64) {
        let at = |n: &std::sync::atomic::AtomicU64| n.load(std::sync::atomic::Ordering::SeqCst);
        (at(&self.changed), at(&self.reads))
    }

    /// A data directory belongs to one node and network. Keep the last accepted local revision across restarts.
    pub fn bind_roster(&self, key: &currents_core::keys::PublicKey, list: &currents_core::MemberList) -> Result<()> {
        let mut db = self.conn();
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        Self::bind_roster_in(&tx, key, list)?;
        tx.commit()?;
        Ok(())
    }

    /// The same as a part of `tx`. Writes nothing if the store has `list` already.
    pub(crate) fn bind_roster_in(tx: &Connection, key: &currents_core::keys::PublicKey, list: &currents_core::MemberList) -> Result<()> {
        let node = currents_core::keys::fmt_key(key);
        let stored = tx.query_row("SELECT node, roster FROM local_trust WHERE id=1", [],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).optional()?;
        if let Some((owner, raw)) = stored {
            let previous: currents_core::MemberList = serde_json::from_str(&raw)?;
            anyhow::ensure!(owner == node && previous.network == list.network, "use a separate data directory for each network and node");
            anyhow::ensure!(list.seq > previous.seq || *list == previous, "trust file conflicts with the last accepted local revision");
            if *list == previous { return Ok(()); }
        } else {
            anyhow::ensure!(!tx.prepare("SELECT 1 FROM messages UNION ALL SELECT 1 FROM uploads UNION ALL SELECT 1 FROM blobs LIMIT 1")?.exists([])?,
                "existing mail store predates locally pinned trust; start with a new data directory");
        }
        tx.execute("INSERT OR REPLACE INTO local_trust VALUES (1, ?, ?)", params![node, serde_json::to_string(list)?])?;
        Ok(())
    }

    /// Held here, or dropped after relay_days (not fetched again).
    pub fn has(&self, env_id: &str) -> Result<bool> {
        let db = self.read();
        Ok(db.query_row("SELECT 1 FROM messages WHERE env_id = ?1 UNION ALL SELECT 1 FROM pruned WHERE env_id = ?1",
                        [env_id], |_| Ok(())).optional()?.is_some())
    }

    /// Drops envelopes this node cannot open (sealed rows: mail for other hosts) written and received before
    /// `cutoff_ms`, keeping only their ids (`pruned`), and the attachment blobs no remaining message or upload names.
    /// Sealed rows a key grant names stay. Returns how many envelopes went. Each batch, at most PRUNE_ROWS and at most
    /// one with attachments (they can be large), is its own transaction, so other writers get in between.
    pub fn prune_sealed(&self, cutoff_ms: i64) -> Result<usize> {
        let cutoff_ts = currents_core::ts_from_millis(cutoff_ms);
        let old = "mode = 'sealed' AND text IS NULL AND ts < ?1 AND received < ?2
                   AND NOT EXISTS (SELECT 1 FROM grants g WHERE g.env_id = messages.env_id)
                   AND NOT EXISTS (SELECT 1 FROM grants_due g WHERE g.env_id = messages.env_id)";
        // `+id`: to give them in order, SQLite would else go through every letter by id, not through `messages_sealed`.
        let rows: Vec<(i64, bool)> = self.read().prepare(&format!("SELECT id, blobs != '[]' FROM messages WHERE {old} ORDER BY +id"))?
            .query_map(params![cutoff_ts, cutoff_ms], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        let mut n = 0;
        for batch in rows.split_inclusive(|r| r.1).flat_map(|run| run.chunks(PRUNE_ROWS)) {
            let ids = serde_json::to_string(&batch.iter().map(|r| r.0).collect::<Vec<_>>())?;
            // `old` again: a key grant may have come for one since.
            let these = format!("FROM messages WHERE id IN (SELECT value FROM json_each(?3)) AND {old}");
            let args = params![cutoff_ts, cutoff_ms, ids];
            let mut db = self.conn();
            let tx = db.transaction()?;
            tx.execute(&format!("INSERT OR IGNORE INTO pruned (env_id, day) SELECT env_id, day {these}"), args)?;
            let gone: Vec<String> = tx.prepare(&format!("DELETE {these} RETURNING blobs"))?
                .query_map(args, |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            n += gone.len();
            for blobs in &gone {
                for id in serde_json::from_str::<Vec<String>>(blobs)? {
                    for t in ["blobs", "pending_blobs"] {
                        tx.execute(&format!("DELETE FROM {t} WHERE id = ?1 AND NOT EXISTS (SELECT 1 FROM {NAMING} AND b.value = ?1)
                                             AND NOT EXISTS (SELECT 1 FROM uploads u WHERE u.id = ?1)"), [&id])?;
                    }
                }
            }
            tx.commit()?;
            drop(db);
            std::thread::sleep(PRUNE_PAUSE);
        }
        Ok(n)
    }

    /// The visible row of an agent-signed message, by its sender signature (canonical base64url).
    pub fn by_agent_sig(&self, sig: &str) -> Result<Option<Row>> {
        row_by(&self.read(), "agent_sig = ?", params![MAX_TEXT, sig])
    }

    /// Stores a verified envelope with the body's fields for its current. Returns None if it was already here (the
    /// envelope id is the dedupe key), or if it is another envelope carrying an agent-signed message already here
    /// (stored hidden, see agent_sig), or if it is `fresh` and its sender's certificate is revoked (not stored).
    #[allow(clippy::too_many_arguments)]
    pub fn insert_with(
        &self,
        env: &Envelope,
        read: Option<Read<'_>>,
        text: Option<&str>,
        files: &str,
        readers: Option<&str>,
        received_ms: i64,
        extra: &Extra,
    ) -> Result<Option<Row>> {
        let json = serde_json::to_string(env)?;
        let mut db = self.conn();
        // Under the same writer lock that records the cutoff at rotation. The writer retries
        // with fresh targets if a lost key went out of use during sealing.
        if extra.shut_version.is_some_and(|before| before != self.shut_version()) { return Ok(None); }
        // One transaction: no reader, and no crash, finds a row without its envelope.
        let tx = db.transaction()?;
        Self::keep_named_after(&tx)?;
        // A row this node cannot open keeps only what the wire shows (time, size, writer): no sender, thread or text.
        let Some(Read { header: h, v, ck }) = read else {
            let n = tx.execute(
                "INSERT OR IGNORE INTO messages (env_id, day, ts, sender, sender_sub, recipient, thread, mode, parents, node, \
                 received, blobs) VALUES (?,?,?,'','','','','sealed','[]',?,?,?)",
                params![env.id, env.day(), env.ts, env.node, received_ms, serde_json::to_string(&env.blobs)?])?;
            if n == 0 {
                return Ok(None);
            }
            put_envelope(&tx, &json)?;
            let row = row_by(&tx, "env_id = ?", params![MAX_TEXT, env.id])?;
            tx.commit()?;
            return Ok(row);
        };
        let parents = serde_json::to_string(&h.parents)?;
        let currents_core::Attest { sig, key, cert, .. } = &h.attest;
        if let Some(c) = cert.as_ref().filter(|_| extra.fresh) {
            if tx.prepare("SELECT 1 FROM revocations WHERE node = ? AND key = ?")?.exists([&c.node, &c.key])? { return Ok(None); }
        }
        let replay = tx.prepare("SELECT 1 FROM messages WHERE agent_sig = ?")?.exists([sig])?;
        if let Some(n) = &extra.number {
            tx.execute("INSERT OR REPLACE INTO sent_with (agent, number, what, env_id, at) VALUES (?, ?, ?, ?, ?)",
                       params![n.agent, n.number, n.what, env.id, received_ms])?;
        }
        let n = tx.execute(
            "INSERT OR IGNORE INTO messages (env_id, day, ts, sender, sender_sub, recipient, thread, mode, text, \
             readers, parents, node, received, blobs, files, agent_sig, kind, meta, mentions, reply_to, audience, agent_key, ck) \
             VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            params![
                env.id,
                if extra.held.is_some() { "local" } else { env.day() },
                env.ts,
                h.from,
                v.sender_sub,
                h.to,
                h.thread,
                if replay { "dup" } else { h.mode.as_str() },
                if replay { None } else { text },
                if replay { None } else { readers },
                parents,
                env.node,
                received_ms,
                serde_json::to_string(&env.blobs)?,
                if replay { "[]" } else { files },
                (!replay).then_some(sig),
                if replay || extra.kind.is_empty() { "mail" } else { extra.kind },
                if replay { None } else { extra.meta.as_deref() },
                if replay { None } else { extra.mentions.as_deref() },
                if replay { None } else { extra.reply_to.as_deref() },
                if replay { "[]".to_string() } else { audience(h, extra)? },
                key.trim_end_matches('='),
                (!replay).then(|| seal_ck(&self.ck_key, &env.id, ck)).transpose()?,
            ],
        )?;
        if n == 0 {
            return Ok(None);
        }
        put_envelope(&tx, &json)?;
        // Only now: `put_envelope` goes by the last row that was inserted.
        if !replay && extra.kind == "grant" { tx.execute("INSERT OR IGNORE INTO settings (k, v) SELECT 'grant_again:' || id, '0' FROM messages WHERE env_id = ?", [&env.id])?; }
        if let Some(w) = &extra.held {
            tx.execute("INSERT INTO held (env_id, due, who) VALUES (?, ?, ?)", params![env.id, w.due, serde_json::to_string(&w.who)?])?;
        }
        if let Some(due) = extra.alarm {
            tx.execute("INSERT OR IGNORE INTO alarms (env_id, due) VALUES (?, ?)", params![env.id, due])?;
        }
        // In one step with the letter: whoever wrote it would never hear that it arrived, if the computer stopped between the two.
        if !replay { write_receipts(&tx, extra.receipts.iter())?; }
        // Read before the end of the transaction: an error after it would say "server error" of a letter that is stored.
        let row = if replay { None } else { row_by(&tx, "env_id = ?", params![MAX_TEXT, env.id])? };
        let said = extra.consent.filter(|_| !replay).map(|c| put_consent(&tx, &Said::new(&h.from, c, extra.consent_at.as_deref().unwrap_or(&env.ts), &h.attest.key))).transpose()?.flatten();
        tx.commit()?;
        if let Some(s) = said { self.consent_counts(&s); }
        Ok(row)
    }

    pub fn last_id(&self) -> Result<i64> {
        newest(&self.read())
    }

    /// The last row's id as a mark for what is kept: a row counts from the end of its write on, when nothing kept from before it is
    /// given out any more. `last_id` shows it as soon as it is committed, a moment earlier. A thread in the middle of its own
    /// write is given what the store says now.
    pub(crate) fn last_done(&self) -> Result<i64> {
        if WRITING.with(|w| w.get()) { return self.last_id(); }
        Ok(self.newest.load(std::sync::atomic::Ordering::SeqCst))
    }

    #[cfg(test)]
    pub fn raw_ck(&self, env_id: &str) -> Result<Option<String>> {
        Ok(self.read().query_row("SELECT ck FROM messages WHERE env_id = ?", [env_id], |r| r.get(0))?)
    }

    #[cfg(test)]
    pub fn set_raw_ck(&self, env_id: &str, ck: Option<&str>) -> Result<()> {
        self.conn().execute("UPDATE messages SET ck = ? WHERE env_id = ?", params![ck, env_id])?;
        Ok(())
    }

    /// (recipient, text) of every local notice in `thread`, oldest first.
    #[cfg(test)]
    pub fn notices(&self, thread: &str) -> Result<Vec<(String, String)>> {
        let db = self.read();
        let mut st = db.prepare("SELECT recipient, text FROM messages WHERE day = 'local' AND thread = ? ORDER BY id")?;
        let rows = st.query_map([thread], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    #[cfg(test)]
    pub fn set_received(&self, env_id: &str, ms: i64) -> Result<()> {
        self.conn().execute("UPDATE messages SET received = ? WHERE env_id = ?", params![ms, env_id])?;
        Ok(())
    }

    pub fn get(&self, id: i64, viewer: &Caller) -> Result<Option<Row>> {
        let mut row = row_by(&self.read(), "id = ?", params![MAX_TEXT, id])?.filter(|r| self.visible(r, viewer));
        self.screen_rows(viewer, row.as_mut_slice())?;
        Ok(row)
    }

    /// Per-viewer content rules (config "withhold": {viewer: pattern}).
    pub fn set_withhold(&self, rules: &BTreeMap<String, String>) -> Result<()> {
        let mut out = Vec::new();
        for (viewer, pattern) in rules {
            let re = regex_automata::meta::Regex::new(pattern)
                .map_err(|e| anyhow::anyhow!("withhold rule for {viewer:?} is not a valid pattern: {e}"))?;
            out.push((norm(viewer), re));
        }
        *self.withhold.write().unwrap() = out;
        Ok(())
    }

    fn rule_for(&self, viewer: &Caller) -> Option<regex_automata::meta::Regex> {
        if viewer.is_node_view() {
            return None;
        }
        let me = norm(&viewer.name);
        self.withhold.read().unwrap().iter().find(|(v, _)| *v == me).map(|(_, re)| re.clone())
    }

    /// Whether text `s` falls under `viewer`'s content rule (a current's topic, say).
    pub fn rule_matches(&self, viewer: &Caller, s: &str) -> bool {
        self.rule_for(viewer).is_some_and(|re| re.is_match(s))
    }

    /// Whether row `id`'s whole text, thread, a current's fields or attachment names match `re`; with its sender and
    /// envelope id.
    fn matches_rule(&self, re: &regex_automata::meta::Regex, id: i64) -> Result<Option<(String, String)>> {
        Ok(self.matching(re, &[id])?.remove(&id))
    }

    /// Those of the rows `ids` that match `re` (`matches_rule`), by id.
    fn matching(&self, re: &regex_automata::meta::Regex, ids: &[i64]) -> Result<HashMap<i64, (String, String)>> {
        let mut out = HashMap::new();
        if ids.is_empty() { return Ok(out); }
        let db = self.read();
        let mut st = db.prepare_cached("SELECT id, text, thread, files, meta, sender, env_id FROM messages WHERE id IN (SELECT value FROM json_each(?))")?;
        let mut rows = st.query([json!(ids).to_string()])?;
        while let Some(r) = rows.next()? {
            let (text, thread, files, meta): (Option<String>, String, String, Option<String>) = (r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?);
            let names: Vec<String> = public_files(&files).as_array().into_iter().flatten()
                .filter_map(|f| f["name"].as_str().map(String::from)).collect();
            if re.is_match(text.as_deref().unwrap_or("")) || re.is_match(&thread) || re.is_match(meta.as_deref().unwrap_or(""))
                || names.iter().any(|n| re.is_match(n)) {
                out.insert(r.get(0)?, (r.get(5)?, r.get(6)?));
            }
        }
        Ok(out)
    }

    /// Rows as `viewer` may see them under its content rule: a matching row keeps its sender, id and time; its text
    /// becomes the stub, with no attachments or fields of a current, and a matching thread name reads "withheld".
    /// Returns the local ids withheld.
    pub fn screen_rows(&self, viewer: &Caller, rows: &mut [Row]) -> Result<HashSet<i64>> {
        let mut withheld = HashSet::new();
        let Some(re) = self.rule_for(viewer) else { return Ok(withheld) };
        let hit = self.matching(&re, &rows.iter().filter(|r| r.text.is_some()).map(|r| r.id).collect::<Vec<_>>())?;
        for r in rows {
            if !hit.contains_key(&r.id) {
                continue;
            }
            let stub = withheld_stub(&viewer.name, &r.sender, &r.env_id);
            r.len = stub.chars().count() as i64;
            r.text = Some(stub);
            r.files = "[]".into();
            r.meta = None;
            if re.is_match(&r.thread) {
                if r.recipient == format!("room:{}", r.thread) {
                    r.recipient = format!("room:{WITHHELD_THREAD}");
                }
                r.thread = WITHHELD_THREAD.into();
            }
            withheld.insert(r.id);
        }
        Ok(withheld)
    }

    /// Lists of threads or currents with a last-message snippet (`thread_rows`, `current_rows`) under `viewer`'s
    /// content rule: a thread or current whose name matches is left out, and a matching last row's snippet becomes the
    /// stub.
    /// `id_key` and `thread_key` name the fields holding the row's local id and the thread.
    pub fn screen_list(&self, viewer: &Caller, rows: &mut Vec<serde_json::Value>, id_key: &str, thread_key: &str) -> Result<()> {
        let Some(re) = self.rule_for(viewer) else { return Ok(()) };
        rows.retain(|r| !re.is_match(r[thread_key].as_str().unwrap_or("")));
        for r in rows {
            let Some(id) = r[id_key].as_i64() else { continue };
            if let Some((sender, env_id)) = self.matches_rule(&re, id)? {
                r["snippet"] = json!(withheld_stub(&viewer.name, &sender, &env_id));
                if let Some(m) = r.get_mut("mentions") { *m = json!(""); } // they stand in its text
            }
        }
        Ok(())
    }

    /// The first row here that was written on the day of TS or later: whoever wants only those reads no row before it.
    pub fn first_of_day(&self, ts: &str) -> Result<Option<i64>> {
        // Not this node's own notices, whose day is 'local', later than any date: the first of them is as old as the store.
        Ok(self.read().prepare_cached("SELECT MIN(id) FROM messages WHERE day >= ? AND day < 'local'")?.query_row([ts.get(..10).unwrap_or("")], |r| r.get(0))?)
    }

    /// Return rows in local-id order, at most `limit` (1000) or PAGE_CHARS of text, under the viewer's content rule.
    pub fn query(&self, q: &Query, viewer: &Caller, text_cap: i64) -> Result<(Vec<Row>, bool)> {
        self.query_upto(q, viewer, text_cap).map(|(rows, more, _)| (rows, more))
    }

    /// `query`, and how far it looked: every row up to that local id was considered, returned or not. A poller that
    /// resumes after it does not read again the rows it may not see (others' mail, receipts), so a poll with nothing
    /// new reads next to nothing.
    pub fn query_upto(&self, q: &Query, viewer: &Caller, text_cap: i64) -> Result<(Vec<Row>, bool, i64)> {
        if self.rule_for(viewer).is_none() { return self.query_unscreened(q, viewer, text_cap); }
        // A search matched the text the viewer may not see: no hit, or the search would tell what it holds. So the page is made
        // of what is left, and its end and `more` say nothing of the others.
        let (searches, latest) = (q.q.is_some() || !q.words.is_empty() || q.asks, q.latest.is_some());
        let limit = q.latest.or(q.limit).unwrap_or(PAGE).clamp(0, PAGE);
        let some = Some((limit + 1).min(PAGE));
        let mut next = Query { latest: q.latest.and(some), limit: some, ..q.clone() };
        let (mut found, mut chars, mut upto): (Vec<Row>, _, _) = (Vec::new(), 0, None);
        loop {
            let (mut rows, more, to) = self.query_unscreened(&next, viewer, text_cap)?;
            // Newest first, what came since the first read is not looked at.
            upto = if latest { upto.or(Some(to)) } else { Some(to) };
            if latest { next.before = rows.first().map(|r| r.id) } else { next.after = rows.last().map(|r| r.id) }
            let ended = !more || rows.is_empty();
            let withheld = self.screen_rows(viewer, &mut rows)?;
            rows.retain(|r| !withheld.contains(&r.id) || !(searches || (q.to.is_some() && r.thread == WITHHELD_THREAD)));
            if latest { rows.reverse(); }
            chars += rows.iter().map(weight).sum::<usize>();
            found.extend(rows);
            if ended || found.len() as i64 > limit || (found.len() > 1 && chars > PAGE_CHARS) { break; }
        }
        let (rows, more) = page(found.into_iter().map(Ok), limit as usize, latest)?;
        let upto = match rows.last() {
            Some(r) if more && !latest => r.id,
            _ => upto.unwrap_or(0),
        };
        Ok((rows, more, upto))
    }

    /// The newest `q.latest` letters with `q.words` in them that the viewer may read, newest last, and whether there are
    /// older ones that it may read. One that it may not read counts nowhere: it takes no place, and no "more" is due to it.
    /// It reads letter after letter, for a second or more in a large store, so several at once leave connections to requests.
    pub fn search(&self, q: &Query, viewer: &Caller) -> Result<(Vec<Row>, bool)> {
        in_lane(Lane::Background, || self.search_pages(q, viewer))
    }

    /// Works out which letters have which words, as far as that isn't known yet: at the first time of all of them.
    pub fn note_words(&self) -> Result<std::sync::MutexGuard<'_, crate::words::Marks>> {
        let mut marks = self.marks.lock().unwrap_or_else(|e| e.into_inner());
        let known = {
            // With the writer in hand every change noted so far is in the store, or was taken back.
            let _writer = self.db.lock().unwrap();
            self.marks_changed.lock().unwrap_or_else(|e| e.into_inner()).replace(Default::default())
        };
        let changed = known.unwrap_or_default();
        if let Err(e) = marks.catch_up(&self.read(), changed) {
            *marks = Default::default(); // from the start, the next time
            return Err(e);
        }
        Ok(marks)
    }

    fn search_pages(&self, q: &Query, viewer: &Caller) -> Result<(Vec<Row>, bool)> {
        let q = &Query { among: if q.words.is_empty() { None } else { self.note_words()?.may_have(&q.words) }, ..q.clone() };
        let want = q.latest.unwrap_or(PAGE).clamp(1, PAGE - 1) as usize;
        let (mut found, mut before): (Vec<Row>, _) = (Vec::new(), q.before);
        loop {
            let page = Query { latest: Some(want as i64 + 1), before, ..q.clone() };
            let (mut rows, more, _) = self.query_unscreened(&page, viewer, MAX_TEXT)?;
            before = rows.first().map(|r| r.id);
            let withheld = self.screen_rows(viewer, &mut rows)?;
            found.extend(rows.into_iter().rev().filter(|r| !withheld.contains(&r.id)));
            if found.len() > want || !more || before.is_none() {
                let older = found.len() > want;
                found.truncate(want);
                found.reverse();
                return Ok((found, older));
            }
        }
    }

    fn query_unscreened(&self, q: &Query, viewer: &Caller, text_cap: i64) -> Result<(Vec<Row>, bool, i64)> {
        self.query_rows(q, viewer, text_cap, true)
    }

    /// `query_unscreened`. BY_KEYS: an agent's rows (no thread, not to_me) found through `row_keys`, as they are unless
    /// a test compares that with a read of every row.
    fn query_rows(&self, q: &Query, viewer: &Caller, text_cap: i64, by_keys: bool) -> Result<(Vec<Row>, bool, i64)> {
        // Only a row sealed or granted to one of the viewer's keys can be visible to it (`visible_sql`, `row_keys`).
        let keys = (by_keys && !viewer.is_node_view() && !q.to_me && q.thread.is_none()).then(|| self.viewer_keys(viewer));
        let db = self.read();
        // The rows there are now: the query reads up to this id, so `upto` is exact even as rows arrive meanwhile.
        let newest: i64 = db.query_row("SELECT COALESCE(MAX(id), 0) FROM messages", [], |r| r.get(0))?;
        if q.latest.is_none() && q.after.is_some_and(|a| a >= newest) {
            return Ok((vec![], false, newest));
        }
        let mut wh = vec![visible_sql(viewer).to_string()];
        let mut args = vec![Value::Integer(text_cap)];
        let name = Value::Text(format!(",{},", norm(&viewer.name)));
        let (mut from, mut order) = ("messages", "id");
        let upto = q.before.map_or(newest, |b| newest.min(b.saturating_sub(1)));
        if q.to_me {
            // Addressed to the viewer, or mentioning it (a post in a current addresses no one).
            from = "(SELECT id AS mine FROM messages INDEXED BY messages_to WHERE id > ? AND id <= ? AND sender_sub != ?
                     AND (addressed_to(recipient, ?) OR instr(mentions, ?) > 0)) CROSS JOIN messages ON id = mine";
            order = "mine";
            args.extend([Value::Integer(q.after.unwrap_or(0)), Value::Integer(upto), Value::Text(viewer.sub.clone()),
                         Value::Text(viewer.name.clone()), name.clone()]);
        }
        // Most agents see a small part of the rows: theirs come from `row_keys` in id order, not from every row read
        // newest first (or after a cursor) until enough are visible. One key: that table's index, read as far as
        // needed.
        let after = q.after.unwrap_or(i64::MIN);
        let mut among = q.among.as_ref();
        if let Some([key]) = keys.as_deref() {
            from = "(SELECT id AS mine FROM row_keys WHERE key = ? AND id > ? AND id <= ?) CROSS JOIN messages ON id = mine";
            order = "mine";
            args.extend([Value::Text(key.clone()), Value::Integer(after), Value::Integer(upto)]);
            if let Some((ids, known)) = among.take() {
                from = "(SELECT id AS mine FROM row_keys WHERE key = ? AND id > ? AND id <= ?
                         AND (id > ? OR id IN (SELECT value FROM json_each(?)))) CROSS JOIN messages ON id = mine";
                args.extend([Value::Integer(*known), Value::Text(serde_json::to_string(ids)?)]);
            }
        }
        args.extend([name, Value::Text(viewer.key.clone()), Value::Text(viewer.key.clone())]);
        // Several keys (a key event log's earlier ones): their rows, each once.
        if let Some(keys) = keys.filter(|k| k.len() > 1) {
            wh.push("id IN (SELECT id FROM row_keys WHERE key IN (SELECT value FROM json_each(?)) AND id > ? AND id <= ?)".into());
            args.extend([Value::Text(serde_json::to_string(&keys)?), Value::Integer(after), Value::Integer(upto)]);
        }
        if let Some(a) = q.after {
            wh.push("id > ?".into());
            args.push(Value::Integer(a));
        }
        wh.push("id <= ?".into());
        args.push(Value::Integer(newest));
        if let Some(b) = q.before {
            wh.push("id < ?".into());
            args.push(Value::Integer(b));
        }
        if let Some(t) = &q.thread {
            let (shown, ids) = in_thread(t);
            wh.push(shown);
            args.extend(ids);
        }
        if let Some(f) = &q.from {
            // By the name it is shown with, a notice is found too.
            wh.push(format!("(sender LIKE ? ESCAPE '\\'{})", notices_too(f)));
            args.push(Value::Text(like_prefix(f)));
        }
        if let Some(t) = &q.to {
            wh.push("recipient LIKE ? ESCAPE '\\'".into());
            args.push(Value::Text(like_prefix(t)));
        }
        if let Some(s) = &q.q {
            wh.push("instr(lower(text), lower(?)) > 0".into());
            args.push(Value::Text(s.clone()));
        }
        if let Some(t) = &q.since {
            wh.push("ts >= ?".into());
            args.push(Value::Text(t.clone()));
        }
        if let Some(name) = &q.by {
            wh.push(format!("(written_by(sender, ?){})", notices_too(name)));
            args.push(Value::Text(name.clone()));
        }
        if !q.words.is_empty() {
            if let Some((ids, known)) = among {
                wh.push("(messages.id > ? OR messages.id IN (SELECT value FROM json_each(?)))".into());
                args.extend([Value::Integer(*known), Value::Text(serde_json::to_string(ids)?)]);
            }
            wh.push("kind != 'event' AND has_words(text, ?)".into());
            args.push(Value::Text(q.words.join(" ")));
        }
        if q.asks {
            wh.push("kind IN ('mail', 'post') AND asks(text)".into());
        }
        let limit = q.latest.or(q.limit).unwrap_or(PAGE).min(PAGE);
        args.push(Value::Integer(limit + 1));
        let sql = format!(
            "SELECT {COLS} FROM {from} WHERE {} ORDER BY {order} {} LIMIT ?",
            wh.join(" AND "),
            if q.latest.is_some() { "DESC" } else { "ASC" }
        );
        let mut st = db.prepare(&sql)?;
        let (rows, more) = page(st.query_map(params_from_iter(args), read_row)?, limit.max(0) as usize, q.latest.is_some())?;
        // Read in id order up to `newest`, a cut-off page covers up to its last row; newest first, it covers to
        // `newest`.
        let upto = match rows.last() {
            Some(r) if more && q.latest.is_none() => r.id,
            None if more && q.latest.is_none() => q.after.unwrap_or(0),
            _ => newest,
        };
        Ok((rows, more, upto))
    }

    /// The threads with a message the viewer can see, latest first: an agent's from `room_vis`, as `current_rows`.
    pub fn thread_rows(&self, viewer: &Caller, limit: i64) -> Result<Vec<serde_json::Value>> {
        let mut rows = self.thread_rows_unscreened(viewer, limit, viewer.is_node_view())?;
        self.screen_list(viewer, &mut rows, "seq", "thread")?;
        Ok(rows)
    }

    fn thread_rows_unscreened(&self, viewer: &Caller, limit: i64, scan: bool) -> Result<Vec<serde_json::Value>> {
        let (seen, keys) = if scan {
            (format!("(SELECT {SHOWN_IN} AS shown, id FROM messages WHERE {})", visible_sql(viewer)), viewer.key.clone())
        } else {
            (format!("(SELECT DISTINCT {VIS_SHOWN_IN} AS shown, rv.id FROM json_each(?3) k JOIN room_vis rv ON rv.key = k.value
               WHERE (rv.readers IS NULL OR instr(rv.readers, ?1) > 0) AND {VIS_COUNTS})"), self.keys_of(viewer)?)
        };
        let db = self.read();
        let mut st = db.prepare(&format!(
            "SELECT t.shown, t.n, m.id, m.ts, m.sender, m.recipient, substr(m.text, 1, 301) AS snippet, m.env_id
             FROM (SELECT shown, COUNT(*) AS n, MAX(id) AS last FROM {seen} GROUP BY shown) t
             JOIN messages m ON m.id = t.last ORDER BY m.id DESC LIMIT ?4"
        ))?;
        let rows = st
            .query_map(params![format!(",{},", norm(&viewer.name)), viewer.key, keys, limit], |r| {
                Ok(json!({
                    "thread": r.get::<_, String>(0)?, "n": r.get::<_, i64>(1)?, "seq": r.get::<_, i64>(2)?,
                    "id": currents_core::short_id(&r.get::<_, String>(7)?),
                    "ts": r.get::<_, String>(3)?, "sender": r.get::<_, String>(4)?,
                    "recipient": r.get::<_, String>(5)?, "snippet": snippet(r.get(6)?),
                }))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Sort lightweight metadata first, then load a page of visible bodies in display order (`currents_core::order`);
    /// `after` and `before` are local seq numbers of messages in that order.
    pub fn thread_causal(&self, thread: &str, viewer: &Caller, q: &Query, text_cap: i64) -> Result<(Vec<Row>, bool)> {
        let (mut rows, more) = self.thread_causal_unscreened(thread, viewer, q, text_cap)?;
        self.screen_rows(viewer, &mut rows)?;
        Ok((rows, more))
    }

    fn thread_causal_unscreened(&self, thread: &str, viewer: &Caller, q: &Query, text_cap: i64) -> Result<(Vec<Row>, bool)> {
        let db = self.read();
        let name = format!(",{},", norm(&viewer.name));
        // Only of what the viewer can see: where a message stands, and where a page begins or ends, says nothing of any other.
        let mut graph = db.prepare(&format!("SELECT id, env_id, ts, received, reply_to FROM messages WHERE thread IN (?, ?) AND {SHOWN_IN} = ? AND {}",
                                            visible_sql(viewer)))?;
        let mut nodes = Vec::new();
        let mut records = graph.query(params![thread, letters_of(thread).unwrap_or(thread), thread, name, viewer.key, viewer.key])?;
        while let Some(r) = records.next()? {
            let ts: String = r.get(2)?;
            let at = currents_core::order::display_ms(currents_core::parse_ts(&ts).unwrap_or(0), r.get(3)?);
            nodes.push((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, at, r.get::<_, Option<String>>(4)?));
        }
        let items: Vec<_> = nodes.iter()
            .map(|(_, id, at, reply_to)| currents_core::order::Item { id, at: *at, reply_to: reply_to.as_deref() })
            .collect();
        let mut order = currents_core::order::current_order(&items);
        let position = |id: i64| order.iter().position(|&i| nodes[i].0 == id);
        let start = match q.after.filter(|&id| id != 0) { Some(id) => position(id).map_or(order.len(), |i| i + 1), None => 0 };
        let end = match q.before { Some(id) => position(id).unwrap_or(0), None => order.len() };
        let window = &mut order[start.min(end)..end];
        if q.latest.is_some() { window.reverse(); }
        let limit = q.latest.or(q.limit).unwrap_or(PAGE).clamp(0, PAGE) as usize;
        let mut read = db.prepare(&format!("SELECT {COLS} FROM messages WHERE id IN (SELECT value FROM json_each(?)) AND {SHOWN_IN} = ? AND {}", visible_sql(viewer)))?;
        // Many with one query, and put back in this order.
        let mut fetch = |some: &[usize]| -> rusqlite::Result<Vec<Row>> {
            let ids = format!("[{}]", some.iter().map(|&i| nodes[i].0.to_string()).collect::<Vec<_>>().join(","));
            let mut found = read.query_map(params![text_cap, ids, thread, name, viewer.key, viewer.key], read_row)?
                .map(|r| r.map(|r| (r.id, r))).collect::<rusqlite::Result<HashMap<i64, Row>>>()?;
            Ok(some.iter().filter_map(|&i| found.remove(&nodes[i].0)).collect())
        };
        page(window.chunks(limit.clamp(1, 50) + 1).flat_map(|some| match fetch(some) {
            Ok(rows) => rows.into_iter().map(Ok).collect::<Vec<_>>(),
            Err(e) => vec![Err(e)],
        }), limit, q.latest.is_some())
    }

    /// Thread heads: envelopes of the thread no other envelope of it names as a parent (latest 16 by ts).
    pub fn heads(&self, thread: &str) -> Result<Vec<String>> {
        let db = self.read();
        let mut st = db.prepare("SELECT env_id FROM (
            SELECT env_id FROM replicated WHERE thread = ?1 AND env_id NOT IN (
                SELECT p.value FROM messages m, json_each(m.parents) p WHERE m.thread = ?1
            ) ORDER BY ts DESC, env_id DESC LIMIT ?2
        ) ORDER BY env_id")?;
        let ids = st.query_map(params![thread, currents_core::envelope::MAX_PARENTS as i64], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(ids)
    }

    /// The posts of a thread by id: who wrote each, when, and what it names as its parents.
    pub fn posts_in(&self, thread: &str) -> Result<HashMap<String, (String, String, Vec<String>)>> {
        let db = self.read();
        let mut st = db.prepare("SELECT env_id, sender, ts, parents FROM messages WHERE thread = ?")?;
        let rows = st.query_map([thread], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, String>(3)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter().map(|(id, from, ts, parents)| Ok((id, (from, ts, serde_json::from_str(&parents)?)))).collect()
    }

    /// Anti-entropy: BLAKE3 over the sorted envelope ids of each day (the day is the envelope's ts date).
    pub fn day_hashes(&self) -> Result<BTreeMap<String, String>> {
        self.day_hashes_for(None)
    }

    /// `day_hashes` as peers are told them: without this node's held mail (`Served`).
    pub fn served_day_hashes(&self, served: &Served) -> Result<BTreeMap<String, String>> {
        self.day_hashes_for(Some(served))
    }

    fn day_hashes_for(&self, served: Option<&Served>) -> Result<BTreeMap<String, String>> {
        if let Some(s) = served.filter(|s| s.scope.is_some()) {
            // A scoped peer: only the rows it is served, and no dropped ids (it never had them). Those are among the
            // rows its node wrote or sealed to its keys (`row_keys`), so only those rows are read.
            let db = self.read();
            let mut st = db.prepare(&format!("SELECT day, env_id FROM replicated WHERE id IN (
                    SELECT id FROM messages WHERE node = json_extract(?5, '$.node')
                    UNION SELECT rk.id FROM json_each(?5, '$.keys') k JOIN row_keys rk ON rk.key = k.value)
                  AND {} ORDER BY day, env_id", Served::sql()))?;
            let mut out = BTreeMap::<String, currents_core::anchor::DayHasher>::new();
            let mut rows = st.query(s.params([]))?;
            while let Some(r) = rows.next()? {
                out.entry(r.get(0)?).or_default().add(&r.get::<_, String>(1)?);
            }
            return Ok(out.into_iter().map(|(d, h)| (d, h.finish())).collect());
        }
        // Dropped envelopes (`pruned`) count as held: the hash matches peers that keep them, and no peer resends them.
        // Served, mail this node holds back (its own, dated later than now) is left out. Such mail is dated today or
        // later, so the days before today hash every id: those come from `day_hash_cache`. Unserved, every day does.
        let (me, now) = served.map_or((String::new(), "~".into()), |s| (s.me.clone(), currents_core::ts_from_millis(s.now_ms)));
        let today: String = if served.is_some() { now.chars().take(10).collect() } else { "~".into() };
        // This runs at every sync, so it reads beside whoever writes; only the hash of a day that has none is written.
        let missing = |db: &Connection| -> Result<Vec<String>> {
            // From day to day by the index, not through all ids of each.
            let mut days = db.prepare_cached("WITH RECURSIVE
                held(day) AS (SELECT min(day) FROM messages UNION ALL
                    SELECT (SELECT min(m.day) FROM messages m WHERE m.day > held.day) FROM held WHERE held.day IS NOT NULL),
                dropped(day) AS (SELECT min(day) FROM pruned UNION ALL
                    SELECT (SELECT min(p.day) FROM pruned p WHERE p.day > dropped.day) FROM dropped WHERE dropped.day IS NOT NULL)
                SELECT day FROM (SELECT day FROM held UNION SELECT day FROM dropped)
                WHERE day < ?1 AND day != 'local' AND day NOT IN (SELECT day FROM day_hash_cache)")?;
            let missing = days.query_map([&today], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            Ok(missing)
        };
        loop {
            {
                let mut db = self.read();
                let tx = db.transaction()?; // one state of the store for all of it
                if missing(&tx)?.is_empty() {
                    let mut out = tx.prepare("SELECT day, hash FROM day_hash_cache WHERE day < ?1 AND day != 'local'")?
                        .query_map([&today], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<BTreeMap<String, String>>>()?;
                    // Today and later (served only): by the day index, those days' rows alone.
                    let mut st = tx.prepare("SELECT day, env_id FROM replicated WHERE day >= ?3 AND NOT (ts > ?2 AND node = ?1 AND env_id NOT IN (SELECT env_id FROM sent_ahead))
                                             UNION SELECT day, env_id FROM pruned WHERE day >= ?3 ORDER BY day, env_id")?;
                    let mut live = BTreeMap::<String, currents_core::anchor::DayHasher>::new();
                    let mut rows = st.query(params![me, now, today])?;
                    while let Some(r) = rows.next()? {
                        live.entry(r.get(0)?).or_default().add(&r.get::<_, String>(1)?);
                    }
                    out.extend(live.into_iter().map(|(d, h)| (d, h.finish())));
                    return Ok(out);
                }
            }
            // Asked again in the transaction that writes them: a row that came meanwhile would be missing in a hash. One
            // that comes after it for a day gone by makes another round.
            let mut db = self.conn();
            let tx = db.transaction()?;
            {
                let mut ids = tx.prepare("SELECT env_id FROM messages WHERE day = ?1 UNION SELECT env_id FROM pruned WHERE day = ?1
                                          ORDER BY env_id")?;
                let mut put = tx.prepare("INSERT OR REPLACE INTO day_hash_cache (day, hash) VALUES (?, ?)")?;
                for day in missing(&tx)? {
                    let mut h = currents_core::anchor::DayHasher::default();
                    let mut rows = ids.query([&day])?;
                    while let Some(r) = rows.next()? {
                        h.add(&r.get::<_, String>(0)?);
                    }
                    put.execute(params![day, h.finish()])?;
                }
            }
            tx.commit()?;
        }
    }

    /// `day_hashes` by hashing every row (the reference `day_hash_cache` is checked against).
    pub(crate) fn day_hashes_scan(&self, served: Option<&Served>) -> Result<BTreeMap<String, String>> {
        let db = self.read();
        if let Some(s) = served.filter(|s| s.scope.is_some()) {
            let mut st = db.prepare(&format!("SELECT day, env_id FROM replicated WHERE {} ORDER BY day, env_id", Served::sql()))?;
            let mut out = BTreeMap::<String, currents_core::anchor::DayHasher>::new();
            let mut rows = st.query(s.params([]))?;
            while let Some(r) = rows.next()? {
                out.entry(r.get(0)?).or_default().add(&r.get::<_, String>(1)?);
            }
            return Ok(out.into_iter().map(|(d, h)| (d, h.finish())).collect());
        }
        // Dropped envelopes (`pruned`) count as held: the hash matches peers that keep them, and no peer resends them.
        let mut st = db.prepare("SELECT day, env_id FROM replicated
                                 WHERE NOT (ts > ?2 AND node = ?1 AND env_id NOT IN (SELECT env_id FROM sent_ahead))
                                 UNION SELECT day, env_id FROM pruned ORDER BY day, env_id")?;
        // Unserved, ?2 sorts after every ts: no row is left out.
        let (me, now) = served.map_or((String::new(), "~".into()), |s| (s.me.clone(), currents_core::ts_from_millis(s.now_ms)));
        let mut out = BTreeMap::<String, currents_core::anchor::DayHasher>::new();
        let mut rows = st.query(params![me, now])?;
        while let Some(r) = rows.next()? {
            out.entry(r.get(0)?).or_default().add(&r.get::<_, String>(1)?);
        }
        Ok(out.into_iter().map(|(d, h)| (d, h.finish())).collect())
    }

    /// A day's ids in the set an anchor signs: every id held or dropped for it but the late ones, from `after` on.
    pub fn anchored_ids(&self, day: &str, after: &str, limit: usize) -> Result<Vec<String>> {
        let db = self.read();
        let mut st = db.prepare("SELECT env_id FROM (SELECT env_id FROM messages WHERE day = ?1 AND env_id > ?2
                                   UNION SELECT env_id FROM pruned WHERE day = ?1 AND env_id > ?2)
                                 WHERE env_id NOT IN (SELECT env_id FROM late) ORDER BY env_id LIMIT ?3")?;
        let ids = st.query_map(params![day, after, limit as i64], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(ids)
    }

    /// The hash of `anchored_ids` for a day.
    pub fn anchored_hash(&self, day: &str) -> Result<String> {
        let mut h = currents_core::anchor::DayHasher::default();
        self.anchored_ids(day, "", usize::MAX >> 1)?.iter().for_each(|id| h.add(id));
        Ok(h.finish())
    }

    /// Marks ids late (`late`): held for `day`, but outside its fixed set.
    pub fn mark_late(&self, day: &str, ids: &[String]) -> Result<()> {
        let mut db = self.conn();
        let tx = db.transaction()?;
        for id in ids {
            tx.execute("INSERT OR IGNORE INTO late (env_id, day) VALUES (?, ?)", params![id, day])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Stores a verified anchor. A node's first hybrid key is pinned; at most two hashes per node and day are kept
    /// (two show that it equivocated). An earlier valid signing time for an existing (day, node, hash) replaces the
    /// later one so every host converges on the earliest signing time. Ok(true) when new or updated.
    pub fn put_anchor(&self, a: &currents_core::anchor::Anchor) -> Result<bool> {
        let mut db = self.conn();
        let tx = db.transaction()?;
        tx.execute("INSERT OR IGNORE INTO anchor_keys (node, spec) VALUES (?, ?)", params![a.node, a.spec])?;
        let pinned: String = tx.query_row("SELECT spec FROM anchor_keys WHERE node = ?", [&a.node], |r| r.get(0))?;
        anyhow::ensure!(pinned == a.spec, "anchor key differs from the one pinned for node {}", a.node);
        let existing: Option<String> = tx.query_row(
            "SELECT ts FROM anchors WHERE day = ? AND node = ? AND hash = ?",
            params![a.day, a.node, a.hash], |r| r.get(0)).optional()?;
        let new = if let Some(prev) = existing {
            let earlier = match (currents_core::parse_ts(&a.ts), currents_core::parse_ts(&prev)) {
                (Some(new_ms), Some(prev_ms)) => new_ms < prev_ms,
                _ => a.ts < prev,
            };
            earlier && tx.execute(
                "UPDATE anchors SET ts = ?, sig = ? WHERE day = ? AND node = ? AND hash = ?",
                params![a.ts, a.sig, a.day, a.node, a.hash])? == 1
        } else {
            let held: i64 = tx.query_row("SELECT count(*) FROM anchors WHERE day = ? AND node = ? AND hash <> ?",
                                         params![a.day, a.node, a.hash], |r| r.get(0))?;
            held < 2 && tx.execute("INSERT OR IGNORE INTO anchors (day, node, hash, ts, sig) VALUES (?, ?, ?, ?, ?)",
                                   params![a.day, a.node, a.hash, a.ts, a.sig])? == 1
        };
        tx.commit()?;
        Ok(new)
    }

    /// Stored signing time of `(day, node, hash)`, if held.
    pub fn anchor_ts(&self, day: &str, node: &str, hash: &str) -> Result<Option<String>> {
        let db = self.read();
        Ok(db.query_row("SELECT ts FROM anchors WHERE day = ?1 AND node = ?2 AND hash = ?3",
                        params![day, node, hash], |r| r.get(0)).optional()?)
    }

    /// Whether `node` anchored `day` here (with `hash`, when given).
    pub fn has_anchor(&self, day: &str, node: &str, hash: Option<&str>) -> Result<bool> {
        let db = self.read();
        Ok(db.query_row("SELECT EXISTS (SELECT 1 FROM anchors WHERE day = ?1 AND node = ?2 AND (?3 IS NULL OR hash = ?3))",
                        params![day, node, hash], |r| r.get(0))?)
    }

    /// Every stored anchor for these days.
    pub fn anchors(&self, days: &[String]) -> Result<Vec<currents_core::anchor::Anchor>> {
        let db = self.read();
        let mut st = db.prepare("SELECT a.node, a.hash, a.ts, a.sig, k.spec FROM anchors a JOIN anchor_keys k USING (node)
                                 WHERE a.day = ? ORDER BY a.node, a.hash")?;
        let mut out = Vec::new();
        for day in days {
            let rows = st.query_map([day], |r| Ok(currents_core::anchor::Anchor {
                v: 1, node: r.get(0)?, day: day.clone(), hash: r.get(1)?, ts: r.get(2)?, sig: r.get(3)?, spec: r.get(4)?,
            }))?;
            out.extend(rows.collect::<rusqlite::Result<Vec<_>>>()?);
        }
        Ok(out)
    }

    /// A day's envelope ids, as peers are told them (`Served`).
    pub fn ids_for_day(&self, day: &str, after: &str, limit: usize, served: &Served) -> Result<Vec<String>> {
        let db = self.read();
        let mut st = db.prepare(&format!("SELECT env_id FROM replicated WHERE day = ?6 AND env_id > ?7 AND {} ORDER BY env_id LIMIT ?8",
                                         Served::sql()))?;
        let ids = st.query_map(served.params([day.to_string().into(), after.to_string().into(), (limit as i64).into()]), |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(ids)
    }

    /// A sync hint must reveal no more than a pull would, even to a scoped peer.
    /// Check the same visibility predicate without loading the envelope bodies.
    pub fn any_served(&self, ids: &[String], served: &Served) -> Result<bool> {
        let db = self.read();
        let mut st = db.prepare(&format!("SELECT 1 FROM replicated WHERE env_id = ?6 AND {}", Served::sql()))?;
        for id in ids {
            if st.exists(served.params([id.clone().into()]))? { return Ok(true); }
        }
        Ok(false)
    }

    /// Outgoing private text letters only, newest first. Even a full peer gets only letters
    /// explicitly addressed to this name and originally sealed for this node. Exclude held mail.
    pub fn direct_letters(&self, served: &Served, from: &str, to: &str, peer: &str, limit: usize) -> Result<Vec<String>> {
        let db = self.read();
        let mut st = db.prepare(&format!(
            "SELECT env FROM replicated WHERE node = ?1 AND lower(sender) = ?6 AND lower(recipient) = ?7
             AND mode = 'private' AND kind IN ('mail','post') AND blobs = '[]'
             AND EXISTS (SELECT 1 FROM json_each(audience) WHERE value = ?8)
             AND {} ORDER BY id DESC LIMIT ?9", Served::sql()))?;
        let args = served.params([norm(from).into(), norm(to).into(), peer.to_string().into(), (limit as i64).into()]);
        let rows = st.query_map(args, |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// `envelopes` as peers get them (`Served`).
    pub fn served_envelopes(&self, ids: &[String], served: &Served) -> Result<Vec<String>> {
        let db = self.read();
        let mut st = db.prepare(&format!("SELECT env FROM replicated WHERE env_id = ?6 AND {}", Served::sql()))?;
        let mut out = Vec::new();
        for id in ids {
            if let Some(e) = st.query_row(served.params([id.clone().into()]), |r| r.get::<_, String>(0)).optional()? {
                out.push(e);
            }
        }
        Ok(out)
    }

    /// An attachment as peers get it: only while an envelope naming it is served (`Served`).
    pub fn served_blob(&self, id: &str, served: &Served) -> Result<Option<Vec<u8>>> {
        let db = self.read();
        Ok(db.query_row(&format!("SELECT data FROM blobs WHERE id = ?6 AND EXISTS (SELECT 1 FROM {NAMING} AND b.value = ?6
                                  AND day != 'local' AND {})", Served::sql()), served.params([id.to_string().into()]), |r| r.get(0)).optional()?)
    }

    /// Whether a peer that is served an envelope naming attachment `id` may have it (`served_blob`), held here or not.
    pub fn serves_blob(&self, id: &str, served: &Served) -> Result<bool> {
        Ok(self.read().prepare(&format!("SELECT 1 FROM {NAMING} AND b.value = ?6 AND day != 'local' AND {}", Served::sql()))?
            .exists(served.params([id.to_string().into()]))?)
    }

    pub fn envelopes(&self, ids: &[String]) -> Result<Vec<String>> {
        let db = self.read();
        let mut st = db.prepare("SELECT env FROM replicated WHERE env_id = ?")?;
        let mut out = Vec::new();
        for id in ids {
            if let Some(e) = st.query_row([id], |r| r.get::<_, String>(0)).optional()? {
                out.push(e);
            }
        }
        Ok(out)
    }

    /// Numbers are forgotten after a day: nobody tries that long. Which letter went again (`shut::again_number`) is known as long as it is here.
    pub fn forget_numbers(&self, now_ms: i64) -> Result<()> {
        self.conn().execute("DELETE FROM sent_with WHERE at < ? AND (number NOT LIKE 'resend:%' OR substr(number, 8) NOT IN (SELECT env_id FROM messages))", [now_ms - NUMBER_MS])?;
        Ok(())
    }

    /// The letter that the agent sent with this number, and the hash it had. One that was not sent (`held`) is none.
    pub fn sent_with(&self, agent: &str, number: &str) -> Result<Option<(Row, String)>> {
        let db = self.read();
        let Some((env, what)) = db.query_row("SELECT env_id, what FROM sent_with WHERE agent = ? AND number = ?", [agent, number],
                                             |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).optional()? else { return Ok(None) };
        Ok(row_by(&db, &format!("env_id = ? AND {}", crate::held::NOT_KEPT), params![MAX_TEXT, env])?.map(|r| (r, what)))
    }

    /// The letter as which its writer sent the letter `env` again, whatever key they had then. One that was not sent (`held`) is none.
    pub fn copy_of(&self, env: &str) -> Result<Option<Row>> {
        row_by(&self.read(), &format!("env_id IN (SELECT env_id FROM sent_with WHERE number = ?) \
               AND sender_sub = (SELECT sender_sub FROM messages WHERE env_id = ?) AND {} ORDER BY id LIMIT 1", crate::held::NOT_KEPT),
               params![MAX_TEXT, crate::shut::again_number(env), env])
    }

    /// The same sender's identical message within the repeat window (a client resending after a dropped answer).
    /// Of the same `kind`: a post with the words of one's own change to the current is a new one.
    pub fn repeat(&self, who: &Caller, kind: &str, since_ts: &str, to: &str, thread: &str, text: &str, reply_to: Option<&str>) -> Result<Option<Row>> {
        // One that was not sent (`held`) is none: the same words again are a new letter.
        row_by(&self.read(), &format!("sender_sub = ? AND sender = ? AND agent_key = ? AND ts > ? AND recipient = ? \
               AND thread = ? AND text = ? AND reply_to IS ? AND kind = ? AND files = '[]' AND {} ORDER BY id DESC LIMIT 1", crate::held::NOT_KEPT),
               params![MAX_TEXT, who.sub, who.name, who.key, since_ts, to, thread, text, reply_to, kind])
    }

    /// Records an agent token's jti as used. Ok(false): it was used before (a replay). Rows are kept until the token
    /// expires (plus the clock skew), so the check survives a restart; expired rows are dropped as new ones come in.
    /// Every request does this, so it is a note: what a power cut can take away here, `Node::verify` refuses by its age.
    /// While there is no room to write it down, the token of a request that only READS is kept in memory: reading goes on, and a token
    /// still works once. Any other is refused, as what it asks for would find no room either; its token is as good as before.
    /// A token can count for a day (`MAX_LIFETIME_S`). So after a start with which such tokens were forgotten, none from before it counts.
    pub fn use_token(&self, name: &str, jti: &str, (iat_ms, exp_ms): (i64, i64), now_ms: i64, reads: bool) -> Result<Token> {
        if self.is_from_before(iat_ms, now_ms) { return Ok(Token::Forgotten); }
        let id = (norm(name), jti.to_string());
        let mut kept = self.room.tokens.lock().unwrap();
        if kept.contains_key(&id) { return Ok(Token::Used); }
        match self.write_token(name, jti, exp_ms, now_ms) {
            Err(e) if no_room(&e) => {
                self.note_no_room(&e);
                // One dated ahead could look as if it was issued after the next start.
                if !reads || iat_ms > now_ms { return Err(e); }
                if self.read().query_row("SELECT EXISTS (SELECT 1 FROM used_tokens WHERE name = ? AND jti = ?)", params![id.0, jti], |r| r.get(0))? { return Ok(Token::Used); }
                let until = exp_ms + currents_core::agent_token::SKEW_S * 1000;
                if kept.len() >= TOKENS_IN_MEMORY { kept.retain(|_, t| *t >= now_ms); }
                if kept.len() >= TOKENS_IN_MEMORY { return Err(e); }
                match std::fs::remove_file(&self.room.all_written) {
                    Err(gone) if gone.kind() != std::io::ErrorKind::NotFound => return Err(e.context(gone)),
                    _ => {}
                }
                kept.insert(id, until);
                Ok(Token::New)
            }
            done => done.map(|new| if new { Token::New } else { Token::Used }),
        }
    }

    /// Nothing could be written. The log says so once, and once more when there is room again: it may be on the same disk.
    pub(crate) fn note_no_room(&self, e: &anyhow::Error) {
        let mut since = self.room.none_since.lock().unwrap();
        if since.is_none() {
            *since = Some(currents_core::now_millis());
            drop(since);
            tracing::error!("nothing more can be written: the disk is full or broken, or this user or program has reached its limit. What is here can be read, and all goes on once there is room ({e:#})");
        }
    }

    /// Since when nothing can be written; None: it can, as far as is known.
    pub(crate) fn no_room_since(&self) -> Option<i64> {
        *self.room.none_since.lock().unwrap()
    }

    /// The same, after a look whether there is room again (one every two seconds at most).
    pub(crate) fn look_for_room(&self) -> Option<i64> {
        let since = self.no_room_since()?;
        {
            let mut looked = self.room.looked.lock().unwrap();
            if looked.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) { return Some(since); }
            *looked = Some(Instant::now());
        }
        if let Err(e) = self.try_room() {
            tracing::debug!("still no room: {e:#}");
            return Some(since);
        }
        *self.room.none_since.lock().unwrap() = None;
        tracing::warn!("there is room again, and all goes on. Nothing could be written since {}", currents_core::ts_from_millis(since));
        None
    }

    /// Whether there is room beside the store; then the tokens that are only in memory are written.
    fn try_room(&self) -> Result<()> {
        if let Some(folder) = self.wal.parent() { room_in(folder)?; }
        self.write_tokens_down()
    }

    /// A note that may get lost where there is no room: without it a letter is shown once more, never less.
    pub(crate) fn note_if_room<T: Default>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        match self.note(f) {
            Err(e) if no_room(&e) => { self.note_no_room(&e); Ok(T::default()) }
            done => done,
        }
    }

    fn write_token(&self, name: &str, jti: &str, exp_ms: i64, now_ms: i64) -> Result<bool> {
        self.note(|db| {
            let fresh = db.prepare_cached("INSERT OR IGNORE INTO used_tokens (name, jti, exp) VALUES (?, ?, ?)")?
                .execute(params![norm(name), jti, exp_ms + currents_core::agent_token::SKEW_S * 1000])? == 1;
            if fresh && db.last_insert_rowid() % 256 == 0 {
                db.execute("DELETE FROM used_tokens WHERE exp < ?", params![now_ms])?;
            }
            Ok(fresh)
        })
    }

    pub fn seen(&self, name: &str, sub: &str, at_ms: i64) -> Result<()> {
        let db = self.conn();
        db.execute(
            "INSERT INTO names (name, sub, seen) VALUES (?, ?, ?) ON CONFLICT(name) DO UPDATE SET \
             sub = excluded.sub, seen = MAX(seen, excluded.seen)",
            params![name.chars().take(120).collect::<String>(), sub, at_ms],
        )?;
        Ok(())
    }

    /// The first authenticated public key seen for a peer in an interval survives restarts.
    pub fn remember_encryption_key(&self, key: &currents_core::node_key::NodeEncryptionKey) -> Result<()> {
        let db = self.conn();
        let record = serde_json::to_string(key)?;
        let changed = db.execute("INSERT INTO node_encryption_keys VALUES (?1,?2,?3)
            ON CONFLICT(node) DO UPDATE SET epoch=excluded.epoch, record=excluded.record
            WHERE excluded.epoch > node_encryption_keys.epoch",
            params![key.node, key.epoch, record])?;
        if changed == 0 {
            let matches = db.prepare("SELECT 1 FROM node_encryption_keys WHERE node=? AND epoch=? AND record->>'x25519'=?")?
                .exists(params![key.node, key.epoch, key.x25519])?;
            if !matches { crate::shut::conflict(&db, &key.node, key.epoch, 1)?; }
            anyhow::ensure!(matches, "peer encryption key rolled back or changed within an interval");
        } else {
            self.rotated(&db, &key.node, key.epoch, 1)?;
        }
        Ok(())
    }

    /// `remember_encryption_key` for the hybrid record: the first one seen for a peer in an interval survives restarts.
    pub fn remember_hybrid_key(&self, key: &currents_core::node_key::NodeHybridKey) -> Result<()> {
        let db = self.conn();
        let record = serde_json::to_string(key)?;
        // The one before stays for its node: put back from an earlier copy, it sees by it that it lacks a key (`put_back`).
        db.execute("INSERT INTO node_key_before SELECT node, record FROM node_hybrid_keys WHERE node = ?1 AND epoch < ?2
            ON CONFLICT DO UPDATE SET record = excluded.record", params![key.node, key.epoch])?;
        let changed = db.execute("INSERT INTO node_hybrid_keys VALUES (?1,?2,?3)
            ON CONFLICT(node) DO UPDATE SET epoch=excluded.epoch, record=excluded.record
            WHERE excluded.epoch > node_hybrid_keys.epoch",
            params![key.node, key.epoch, record])?;
        self.key_records.fetch_add(changed as u64, std::sync::atomic::Ordering::AcqRel);
        if changed == 0 {
            let matches = db.prepare("SELECT 1 FROM node_hybrid_keys WHERE node=? AND epoch=? AND record->>'x25519'=?
                AND record->>'mlkem'=?")?.exists(params![key.node, key.epoch, key.x25519, key.mlkem])?;
            if !matches { crate::shut::conflict(&db, &key.node, key.epoch, 2)?; }
            anyhow::ensure!(matches, "peer hybrid encryption key rolled back or changed within an interval");
        } else {
            self.rotated(&db, &key.node, key.epoch, 2)?;
        }
        Ok(())
    }

    pub fn peer_hybrid_keys(&self, nodes: &[String], epoch: i64) -> Result<Vec<currents_core::node_key::NodeHybridKey>> {
        let db = self.read();
        let mut st = db.prepare("SELECT record FROM node_hybrid_keys
            WHERE node IN (SELECT value FROM json_each(?)) AND epoch=? ORDER BY node")?;
        let rows = st.query_map(params![serde_json::to_string(nodes)?, epoch], |r| r.get::<_, String>(0))?;
        rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
    }

    /// Keeps an identity's self-signed ML-KEM key (checked by the caller, `Node::take_kem`). The first one for a key stays:
    /// an identity derives exactly one, so a record with another is refused. With `replace` this record of the same one
    /// takes the place of the one here. Ok(true) when new.
    pub fn put_identity_kem(&self, r: &currents_core::kem::IdentityKem, replace: bool) -> Result<bool> {
        let db = self.conn();
        let known: Option<String> = db.query_row("SELECT record->>'mlkem' FROM identity_kems WHERE key = ?", [&r.key],
                                                 |row| row.get(0)).optional()?;
        match known {
            Some(k) => {
                anyhow::ensure!(k == r.mlkem, "another ML-KEM key is already known for {}", r.key);
                if replace {
                    let changed = db.execute("UPDATE identity_kems SET record = ?1 WHERE key = ?2 AND record <> ?1", params![serde_json::to_string(r)?, r.key])?;
                    self.key_records.fetch_add(changed as u64, std::sync::atomic::Ordering::AcqRel);
                }
                Ok(false)
            }
            None => {
                let changed = db.execute("INSERT OR IGNORE INTO identity_kems (key, record) VALUES (?, ?)",
                                         params![r.key, serde_json::to_string(r)?])?;
                self.key_records.fetch_add(changed as u64, std::sync::atomic::Ordering::AcqRel);
                Ok(changed > 0)
            }
        }
    }

    /// Differs once a key record of another node or identity has changed here.
    pub fn key_records_version(&self) -> u64 {
        self.key_records.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Deletes the ML-KEM key records of identities that are not in `known` once they are more than `STALE_KEMS`, those an
    /// older version kept too. Whoever is known again is asked for again (`kems_dropped`).
    pub fn keep_identity_kems(&self, known: &HashSet<currents_core::keys::PublicKey>) -> Result<()> {
        let db = self.conn();
        let held: i64 = db.query_row("SELECT count(*) FROM identity_kems", [], |row| row.get(0))?;
        if held as usize <= known.len() + STALE_KEMS { return Ok(()) }
        let known: Vec<String> = known.iter().map(currents_core::keys::fmt_key).collect();
        db.execute("DELETE FROM identity_kems WHERE key NOT IN (SELECT value FROM json_each(?))", [serde_json::to_string(&known)?])?;
        for n in [&self.key_records, &self.kems_dropped] { n.fetch_add(1, std::sync::atomic::Ordering::AcqRel); }
        Ok(())
    }

    /// Differs once key records were deleted: what a peer gave before may be missing then.
    pub fn kems_dropped(&self) -> u64 {
        self.kems_dropped.load(std::sync::atomic::Ordering::Acquire)
    }

    /// The stored identity ML-KEM records of `keys` (to pass on in sync), in their order, `RELAYED_KEMS` at most.
    pub fn identity_kem_records(&self, keys: &[String]) -> Result<Vec<currents_core::kem::IdentityKem>> {
        let db = self.read();
        let mut st = db.prepare("SELECT k.record FROM json_each(?) j CROSS JOIN identity_kems k ON k.key = j.value ORDER BY j.key LIMIT ?")?;
        let rows = st.query_map(params![serde_json::to_string(keys)?, RELAYED_KEMS as i64], |r| r.get::<_, String>(0))?;
        rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
    }

    /// The ML-KEM key an identity published, if this node has its record.
    pub fn identity_kem(&self, key: &currents_core::keys::PublicKey, list: &currents_core::MemberList,
                        hybrid: Option<&currents_core::sigs::KeySpec>) -> Result<Option<currents_core::kem::KemPublic>> {
        let db = self.read();
        let record: Option<String> = db.query_row("SELECT record FROM identity_kems WHERE key = ?",
            [currents_core::keys::fmt_key(key)], |row| row.get(0)).optional()?;
        drop(db);
        let Some(record) = record else { return Ok(None) };
        // A v1 record once the trust file takes only bound ones counts as no record (its identity re-issues it bound).
        let Ok((signer, ek, _)) = serde_json::from_str::<currents_core::kem::IdentityKem>(&record)?.verify(list, hybrid) else { return Ok(None) };
        anyhow::ensure!(signer == *key, "stored ML-KEM key record is for another key");
        Ok(Some(ek))
    }

    pub fn peer_encryption_keys(&self, nodes: &[String], epoch: i64) -> Result<Vec<currents_core::node_key::NodeEncryptionKey>> {
        let db = self.read();
        let mut st = db.prepare("SELECT record FROM node_encryption_keys
            WHERE node IN (SELECT value FROM json_each(?)) AND epoch=? ORDER BY node")?;
        let rows = st.query_map(params![serde_json::to_string(nodes)?, epoch], |r| r.get::<_, String>(0))?;
        rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
    }

    /* Certificates, keyed by (issuing node, agent key): one node's certificate never displaces another's. */

    /// Ok(true) when new. A second certificate from the same node for the same key is ignored, and so is anything
    /// past MAX_CERTS_PER_NODE from one node, so no node can crowd out the others'; except that a network-bound one
    /// replaces the same node's v1 certificate for that key and name.
    pub fn put_cert(&self, c: &currents_core::Cert) -> Result<bool> {
        Self::insert_cert(&self.conn(), c)
    }

    /// `put_revocation` and `put_cert` for all that a peer has sent, in one step: how many are new, and what was refused.
    pub fn put_trust(&self, revocations: &[&currents_core::Revocation], certs: &[&currents_core::Cert]) -> Result<(usize, Vec<anyhow::Error>)> {
        let mut db = self.conn();
        let tx = db.transaction()?;
        let (mut new, mut refused) = (0, Vec::new());
        let done = revocations.iter().map(|r| Self::insert_revocation(&tx, r)).chain(certs.iter().map(|c| Self::insert_cert(&tx, c)));
        for one in done {
            match one { Ok(is_new) => new += is_new as usize, Err(e) => refused.push(e) }
        }
        tx.commit()?;
        Ok((new, refused))
    }

    fn insert_cert(db: &Connection, c: &currents_core::Cert) -> Result<bool> {
        if c.bound() && db.execute("UPDATE certs SET json = ? WHERE node = ? AND key = ? AND lname = ? AND json->>'v' = 1",
                                   params![serde_json::to_string(c)?, c.node, c.key, norm(&c.name)])? > 0 {
            return Ok(true);
        }
        let held: i64 = db.query_row("SELECT count(*) FROM certs WHERE node = ?", [&c.node], |r| r.get(0))?;
        anyhow::ensure!(held < MAX_CERTS_PER_NODE, "this node already holds {MAX_CERTS_PER_NODE} certificates from {}", c.node);
        Ok(db.execute("INSERT OR IGNORE INTO certs (node, key, lname, json) VALUES (?, ?, ?, ?)",
                      params![c.node, c.key, norm(&c.name), serde_json::to_string(c)?])? > 0)
    }

    /// How many certificates of `node` are here, revoked ones too.
    pub fn certs_from(&self, node: &str) -> Result<i64> {
        Ok(self.read().query_row("SELECT count(*) FROM certs WHERE node = ?", [node], |r| r.get(0))?)
    }

    fn trust_rows<T: serde::de::DeserializeOwned>(&self, table: &str, clause: &str, args: &[&dyn rusqlite::ToSql], limit: i64) -> Result<Vec<T>> {
        let db = self.read_trust();
        let mut st = db.prepare(&format!("SELECT json FROM {table} {clause} ORDER BY node, key LIMIT {limit}"))?;
        let rows = st.query_map(args, |r| r.get::<_, String>(0))?;
        rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
    }

    /// Stored certificates whose issuer had not revoked that key at the requested instant.
    pub fn certs_at(&self, name: Option<&str>, at_ms: i64) -> Result<Vec<currents_core::Cert>> {
        let eligible = "WHERE NOT EXISTS (SELECT 1 FROM revocations r
                        WHERE r.node=certs.node AND r.key=certs.key AND r.ts <= ?1)";
        match name {
            Some(name) => self.trust_rows("certs", &format!("{eligible} AND lname = ?2"), &[&at_ms, &norm(name)], -1),
            None => self.trust_rows("certs", eligible, &[&at_ms], -1),
        }
    }

    /// `node`'s v1 (unbound) rows of `table` (certs or revocations).
    pub fn v1_trust<T: serde::de::DeserializeOwned>(&self, table: &str, node: &str) -> Result<Vec<T>> {
        self.trust_rows(table, "WHERE node = ? AND json->>'v' = 1", &[&node], -1)
    }

    pub fn cert(&self, node: &str, key: &str) -> Result<Option<currents_core::Cert>> {
        Ok(self.trust_rows("certs", "WHERE node = ? AND key = ?", &[&node, &key], 1)?.pop())
    }

    pub fn sync_trust(&self, issuer: Option<&str>, limit: usize) -> Result<(Vec<currents_core::Cert>, Vec<currents_core::Revocation>, bool)> {
        let issuer_param: &[&dyn rusqlite::ToSql] = &[&issuer];
        let (clause, args) = if issuer.is_some() { ("WHERE node = ?", issuer_param) } else { ("", &[][..]) };
        let mut certs = self.trust_rows("certs", clause, args, limit as i64 + 1)?;
        let mut revocations = self.trust_rows("revocations", clause, args, limit as i64 + 1)?;
        let more = certs.len() > limit || revocations.len() > limit;
        certs.truncate(limit);
        revocations.truncate(limit);
        Ok((certs, revocations, more))
    }

    /// The certificates that `may_know` takes by name, agent's key and node, at most MAX_SYNC_CERTS.
    pub fn certs_of(&self, may_know: impl Fn(&str, &str, &str) -> bool) -> Result<Vec<currents_core::Cert>> {
        self.trust_of("certs", may_know)
    }

    /// The same of the revocations.
    pub fn revocations_of(&self, may_know: impl Fn(&str, &str, &str) -> bool) -> Result<Vec<currents_core::Revocation>> {
        self.trust_of("revocations", may_know)
    }

    /// Only what `may_know` takes is parsed: with hundreds of guests, each asks twice a minute.
    fn trust_of<T: serde::de::DeserializeOwned>(&self, table: &str, may_know: impl Fn(&str, &str, &str) -> bool) -> Result<Vec<T>> {
        let db = self.read_trust();
        let mut st = db.prepare(&format!("SELECT json->>'name', key, node, json FROM {table} ORDER BY node, key"))?;
        let (mut rows, mut out) = (st.query([])?, Vec::new());
        while let Some(r) = rows.next()?.filter(|_| out.len() < MAX_SYNC_CERTS) {
            if may_know(&r.get::<_, String>(0)?, &r.get::<_, String>(1)?, &r.get::<_, String>(2)?) { out.push(serde_json::from_str(&r.get::<_, String>(3)?)?); }
        }
        Ok(out)
    }

    /// The agents' keys whose certificates by this node the node `guest` was given.
    pub fn given_certs(&self, guest: &str) -> Result<std::collections::HashSet<String>> {
        let db = self.read();
        let mut st = db.prepare_cached("SELECT key FROM guest_certs WHERE guest = ?")?;
        let keys = st.query_map([guest], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(keys)
    }

    pub fn note_given_certs(&self, guest: &str, keys: &[&str]) -> Result<()> {
        let mut db = self.conn();
        let tx = db.transaction()?;
        for key in keys { tx.execute("INSERT OR IGNORE INTO guest_certs (guest, key) VALUES (?, ?)", [guest, key])?; }
        tx.commit()?;
        Ok(())
    }

    /// Whether a letter of `sub` waits here for its time or stays here for good (`held`).
    pub fn any_held_of(&self, sub: &str) -> Result<bool> {
        Ok(self.read().prepare_cached("SELECT 1 FROM held h CROSS JOIN messages m ON m.env_id = h.env_id WHERE m.sender_sub = ?")?.exists([sub])?)
    }

    /// Ok(true) when new or earlier than the one held (the earliest revocation of a (node, key) counts).
    pub fn put_revocation(&self, r: &currents_core::Revocation) -> Result<bool> {
        let db = self.conn();
        Self::insert_revocation(&db, r)
    }

    fn insert_revocation(db: &Connection, r: &currents_core::Revocation) -> Result<bool> {
        let held: i64 = db.query_row("SELECT count(*) FROM revocations WHERE node = ? AND key <> ?", [&r.node, &r.key], |x| x.get(0))?;
        anyhow::ensure!(held < MAX_CERTS_PER_NODE, "this node already holds {MAX_CERTS_PER_NODE} revocations from {}", r.node);
        Ok(db.execute("INSERT INTO revocations (node, key, ts, json) VALUES (?, ?, ?, ?)
                       ON CONFLICT (node, key) DO UPDATE SET ts = excluded.ts, json = excluded.json
                       WHERE excluded.ts < revocations.ts
                          OR (excluded.ts = revocations.ts AND revocations.json->>'v' = 1 AND excluded.json->>'v' = 2)",
                      params![r.node, r.key, r.ts_ms(), serde_json::to_string(r)?])? > 0)
    }

    /// Consume the owner's signed timestamp and revoke this generation in one durable transaction. `signing`, the key
    /// the name's log signs with now, goes only when no other key of the name still counts.
    /// Returning None means the same or a newer request has already been applied to this name.
    pub fn revoke_local(&self, seed: &currents_core::keys::Seed, network: Option<&str>, name: &str, signed_ms: i64,
                        signing: Option<&str>) -> Result<Option<Vec<currents_core::Revocation>>> {
        let mut db = self.conn();
        let tx = db.transaction()?;
        let name = norm(name);
        if tx.execute("INSERT INTO revoke_requests(lname,last_ms) VALUES (?,?)
                       ON CONFLICT(lname) DO UPDATE SET last_ms=excluded.last_ms
                       WHERE revoke_requests.last_ms < excluded.last_ms", params![name, signed_ms])? == 0 {
            return Ok(None);
        }
        let node = currents_core::keys::fmt_key(&seed.public());
        let now_ms = currents_core::now_millis();
        let certs = {
            // A revocation dated later (a replaced key's, at the end of its relay window) is brought forward.
            let mut st = tx.prepare("SELECT c.json FROM certs c LEFT JOIN revocations r USING(node,key)
                                     WHERE c.node=? AND c.lname=? AND (r.key IS NULL OR r.ts > ?)")?;
            let rows = st.query_map(params![node, name, now_ms], |r| r.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut live = Vec::new();
        for raw in certs {
            let c: currents_core::Cert = serde_json::from_str(&raw)?;
            if currents_core::parse_ts(&c.issued).context("invalid stored issuance time")? <= signed_ms { live.push(c); }
        }
        if live.iter().any(|c| signing != Some(c.key.as_str())) {
            live.retain(|c| signing != Some(c.key.as_str()));
        }
        let mut out = Vec::new();
        let now = currents_core::ts_from_millis(now_ms);
        for c in live {
            let r = currents_core::Revocation::sign(seed, network, &c.name, &c.agent_key()?, &now);
            Self::insert_revocation(&tx, &r)?;
            out.push(r);
        }
        tx.commit()?;
        Ok(Some(out))
    }

    pub fn revoked_at(&self, node: &str, key: &str) -> Result<Option<i64>> {
        let db = self.read();
        Ok(db.query_row("SELECT ts FROM revocations WHERE node = ? AND key = ?", params![node, key], |r| r.get(0)).optional()?)
    }

    pub fn names(&self, members: &[currents_core::Member]) -> Result<Vec<(String, String, i64)>> {
        let db = self.read();
        let mut st = db.prepare(
            "SELECT m.value->>'name', m.value->>'sub', COALESCE(n.seen, 0)
             FROM json_each(?) m LEFT JOIN names n ON n.name = m.value->>'name' AND n.sub = m.value->>'sub'
             ORDER BY COALESCE(n.seen, 0) DESC, m.value->>'name'")?;
        let rows = st.query_map([serde_json::to_string(members)?], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    pub fn cursor(&self, sub: &str) -> Result<i64> {
        // Nearly always there: read it, rather than wait for the connection that writes.
        let got = self.read().query_row("SELECT last_id FROM cursors WHERE sub = ?", [sub], |r| r.get(0)).optional()?;
        if let Some(last) = got {
            return Ok(last);
        }
        let db = self.conn();
        if db.execute("INSERT OR IGNORE INTO cursors (sub, last_id) SELECT ?, COALESCE(MAX(id), 0) FROM messages", [sub])? > 0 {
            db.execute("INSERT OR IGNORE INTO settings (k, v) VALUES ('cursor_from:' || ?, ?)", params![sub, currents_core::now_millis().to_string()])?;
        }
        Ok(db.query_row("SELECT last_id FROM cursors WHERE sub = ?", [sub], |r| r.get(0))?)
    }

    /// When the cursor of `sub` began here, in milliseconds. None: before that was written down, or there is none.
    pub fn cursor_from(&self, sub: &str) -> Result<Option<i64>> {
        let v: Option<String> = self.read().query_row("SELECT v FROM settings WHERE k = 'cursor_from:' || ?", [sub], |r| r.get(0)).optional()?;
        Ok(v.and_then(|v| v.parse().ok()))
    }

    /// `who` was shown `rows` by some other way than MCPL. Kept for those its cursor has not passed: MCPL does not bring
    /// them again (`shown`). Nothing for an agent that never had an MCPL connection here.
    pub fn note_shown(&self, who: &Caller, rows: &[Row]) -> Result<()> {
        let last: Option<i64> = self.read().query_row("SELECT last_id FROM cursors WHERE sub = ?", [&who.key], |r| r.get(0)).optional()?;
        let Some(last) = last else { return Ok(()) };
        let mut new = Vec::new();
        for r in rows.iter().filter(|r| r.id > last && r.text.is_some()) {
            if !self.receipt_sent(&r.env_id, &who.name, SHOWN)? { new.push(&r.env_id); }
        }
        if new.is_empty() { return Ok(()); }
        self.note_if_room(|db| {
            let mut put = db.prepare_cached("INSERT OR IGNORE INTO receipts_sent (of, agent, kind) VALUES (?, ?, ?)")?;
            for of in new { put.execute(params![of, norm(&who.name), SHOWN])?; }
            Ok(())
        })
    }

    pub fn shown(&self, who: &Caller, env_id: &str) -> Result<bool> {
        self.receipt_sent(env_id, &who.name, SHOWN)
    }

    /// A note: without it a letter is brought once more, never less.
    pub fn advance_cursor(&self, sub: &str, id: i64) -> Result<()> {
        self.note(|db| Ok(db.execute(
            "INSERT INTO cursors (sub, last_id) VALUES (?1, ?2) ON CONFLICT(sub) DO UPDATE SET last_id = excluded.last_id
             WHERE excluded.last_id > last_id",
            params![sub, id],
        ).map(|_| ())?))
    }

    /// The letters the host of `sub` didn't take, in order.
    pub fn refused(&self, sub: &str) -> Result<Vec<Refused>> {
        let db = self.read();
        if !has_refused(&db)? { return Ok(vec![]); }
        let mut st = db.prepare_cached("SELECT id, times, at, aside FROM mcpl_refused WHERE sub = ? ORDER BY id")?;
        let all = st.query_map([sub], |r| Ok(Refused { id: r.get(0)?, times: r.get(1)?, at: r.get(2)?, aside: r.get(3)? }))?.collect::<rusqlite::Result<_>>()?;
        Ok(all)
    }

    /// Keeps that the host of `who` didn't take R, for WHY. An error, also for want of room: then nothing may pass that letter.
    pub fn refuse(&self, who: &Caller, r: &Refused, why: &str) -> Result<()> {
        self.note(|db| {
            if !has_refused(db)? { db.execute_batch(REFUSED)?; }
            db.execute("DELETE FROM mcpl_refused WHERE sub = ? AND NOT EXISTS (SELECT 1 FROM messages m WHERE m.id = mcpl_refused.id)", [&who.key])?;
            db.execute("INSERT OR REPLACE INTO mcpl_refused (sub, id, times, at, aside, agent, why) VALUES (?, ?, ?, ?, ?, ?, ?)",
                       params![who.key, r.id, r.times, r.at, r.aside, norm(&who.name), why])?;
            Ok(())
        })
    }

    /// What the host of `agent` refused for good and it hasn't read: sender, node, why, how many. Without those that `waiting` counts.
    pub fn refused_for_good(&self, agent: &str) -> Result<Vec<(String, String, String, i64)>> {
        let db = self.read();
        if !has_refused(&db)? { return Ok(vec![]); }
        let mut st = db.prepare_cached("SELECT m.sender, m.node, r.why, count(*) FROM mcpl_refused r JOIN messages m ON m.id = r.id WHERE r.agent = ?1 AND r.at IS NULL
            AND NOT EXISTS (SELECT 1 FROM guard_wakes g WHERE g.agent = ?1 AND g.id = r.id AND g.wakes = 0 AND g.told = 0)
            GROUP BY m.sender, m.node, r.why ORDER BY count(*) DESC, m.sender")?;
        let all = st.query_map([norm(agent)], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(all)
    }

    /// Whether a letter before R in its thread waits aside, which the host of `sub` didn't take yet.
    pub fn refused_before(&self, sub: &str, r: &Row) -> Result<bool> {
        let db = self.read();
        if !has_refused(&db)? { return Ok(false); }
        let there = db.prepare_cached("SELECT 1 FROM mcpl_refused r JOIN messages m ON m.id = r.id
            WHERE r.sub = ? AND r.id < ? AND r.aside = 1 AND r.at IS NOT NULL AND m.thread = ?")?.exists(params![sub, r.id, r.thread])?;
        Ok(there)
    }

    /// `sub` has had IDS, or they are not for it any more: they don't come again.
    pub fn refused_done(&self, sub: &str, ids: &[i64]) -> Result<()> {
        let all = self.refused(sub)?;
        let done: Vec<i64> = all.iter().map(|r| r.id).filter(|id| ids.contains(id)).collect();
        if done.is_empty() { return Ok(()); }
        self.note_if_room(|db| {
            for id in done { db.execute("DELETE FROM mcpl_refused WHERE sub = ? AND id = ?", params![sub, id])?; }
            Ok(())
        })
    }

    /// The host of `sub` takes letters again: what was put aside waits no longer.
    pub fn refused_now(&self, sub: &str) -> Result<()> {
        if !self.refused(sub)?.iter().any(|r| r.aside && r.at.is_some_and(|at| at > 0)) { return Ok(()); }
        self.note_if_room(|db| Ok(db.execute("UPDATE mcpl_refused SET at = 0 WHERE sub = ? AND aside = 1 AND at > 0", [sub]).map(|_| ())?))
    }

    /* Live connections that last over breaks */

    /// What is kept of ME's live connection ID with OTHER: the keys that count, and "" until a letter told OTHER of it
    /// (`live_told`) or while OTHER had no key yet. Nothing if ME never began it, or closed it since.
    pub fn live_kept(&self, me: &str, id: &str, other: &str) -> Result<Vec<String>> {
        live_rows(&self.read(), &norm(me), &norm(id), &norm(other))
    }

    /// The same, after KEYS were kept if there were none yet. Only the FIRST time does this begin one.
    pub fn live_keep(&self, me: &str, id: &str, other: &str, keys: &[String], first: bool) -> Result<Vec<String>> {
        let (me, id, other) = (norm(me), norm(id), norm(other));
        let mut db = self.conn();
        let tx = db.transaction()?;
        let kept = live_rows(&tx, &me, &id, &other)?;
        if !kept.iter().all(String::is_empty) || kept.is_empty() && !first {
            return Ok(kept);
        }
        for key in keys.iter().map(String::as_str).chain([""]) {
            tx.execute("INSERT OR IGNORE INTO live_kept (me, id, other, key) VALUES (?, ?, ?, ?)", [me.as_str(), id.as_str(), other.as_str(), key])?;
        }
        let kept = live_rows(&tx, &me, &id, &other)?;
        tx.commit()?;
        Ok(kept)
    }

    pub fn live_told(&self, me: &str, id: &str, other: &str) -> Result<()> {
        self.conn().execute("DELETE FROM live_kept WHERE me = ? AND id = ? AND other = ? AND key = ''", [norm(me), norm(id), norm(other)])?;
        Ok(())
    }

    /// Forgets it, with OTHER or ("") with everybody: whether there was anything.
    pub fn live_forget(&self, me: &str, id: &str, other: &str) -> Result<bool> {
        Ok(self.conn().execute("DELETE FROM live_kept WHERE me = ?1 AND id = ?2 AND (?3 = '' OR other = ?3)", [norm(me), norm(id), norm(other)])? > 0)
    }

    /* Attachments */

    pub fn put_blob(&self, id: &str, data: &[u8], now_ms: i64) -> Result<()> {
        let mut db = self.conn();
        let tx = db.transaction()?;
        let asked = crate::guard::asked_for(&tx, id)?;
        let new = tx.execute(
            "INSERT OR IGNORE INTO blobs (id, data, size, created) VALUES (?, ?, ?, ?)",
            params![id, data, data.len() as i64, now_ms],
        )?;
        if new > 0 {
            crate::guard::stored_blob(&tx, id, data.len(), asked)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn get_blob(&self, id: &str) -> Result<Option<Vec<u8>>> {
        let db = self.read();
        Ok(db.query_row("SELECT data FROM blobs WHERE id = ?", [id], |r| r.get(0)).optional()?)
    }



    /// The node that wrote an envelope naming attachment `id`.
    pub fn blob_writer(&self, id: &str) -> Result<Option<currents_core::keys::PublicKey>> {
        let db = self.read();
        let node: Option<String> = db.query_row(&format!("SELECT m.node FROM {NAMING} AND b.value = ? LIMIT 1"), [id], |r| r.get(0))
            .optional()?;
        node.map(|n| currents_core::keys::parse_key(&n)).transpose()
    }

    pub fn holds_blob(&self, id: &str) -> Result<bool> {
        Ok(self.read().prepare("SELECT 1 FROM blobs WHERE id = ?")?.exists([id])?)
    }

    /// Blob ids some stored envelope references that this node does not hold yet, without those that wait to be opened
    /// (`guard`).
    pub fn missing_blobs(&self, after: &str, limit: usize) -> Result<Vec<String>> {
        let db = self.read();
        let mut st = db.prepare("SELECT id FROM pending_blobs p WHERE id > ?
            AND NOT EXISTS (SELECT 1 FROM guard_ask a WHERE a.id = p.id AND a.wanted = 0) ORDER BY id LIMIT ?")?;
        let rows = st.query_map(params![after, i64::try_from(limit)?], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn save_upload(&self, id: &str, blob: &[u8], owner: &str, name: &str, ty: &str, size: i64,
                       key: &str, now: i64, quota: i64) -> Result<bool> {
        let mut db = self.conn();
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        // A letter takes its attachments along sealed anew, so an old upload is of no more use and gives its room back.
        let old: Vec<String> = tx.prepare("DELETE FROM uploads WHERE owner = ? AND created < ? RETURNING id")?
            .query_map(params![owner, now - UPLOAD_MS], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        for id in old {
            // Letters of the first versions name the upload itself.
            tx.execute(&format!("DELETE FROM blobs WHERE id = ?1 AND NOT EXISTS (SELECT 1 FROM {NAMING} AND b.value = ?1)"), [id])?;
        }
        let used: i64 = tx.query_row("SELECT COALESCE(SUM(size), 0) FROM uploads WHERE owner=?", [owner], |r| r.get(0))?;
        if size > quota - used { return Ok(false); }
        tx.execute("INSERT INTO blobs (id, data, size, created) VALUES (?, ?, ?, ?)", params![id, blob, blob.len() as i64, now])?;
        tx.execute("INSERT INTO uploads (id, owner, name, type, size, key, created) VALUES (?, ?, ?, ?, ?, ?, ?)",
                   params![id, owner, name, ty, size, key, now])?;
        tx.execute("INSERT OR IGNORE INTO own_files (id, name) VALUES (?, ?)", [id, name])?;
        tx.commit()?;
        Ok(true)
    }

    /// The name that an agent of this computer gave the file `id` when it handed it in. None: it came from another computer, also where
    /// an agent here passed it on. It is not the name in a letter, as a letter from elsewhere can name a file of this computer, too.
    pub fn own_name(&self, id: &str) -> Result<Option<String>> {
        Ok(self.read().query_row("SELECT name FROM own_files WHERE id = ?", [id], |r| r.get(0)).optional()?)
    }

    /// COPY is the file `id` sealed anew for a letter: the same file under another id.
    pub fn own_copy(&self, id: &str, copy: &str) -> Result<()> {
        self.conn().execute("INSERT OR IGNORE INTO own_files (id, name) SELECT ?2, name FROM own_files WHERE id = ?1", [id, copy])?;
        Ok(())
    }

    /// File references {id, name, type, size, key} the viewer may use: its own upload first, then the attachments with
    /// this id of messages it can read, oldest first. Several messages can name one blob, and a member node can write
    /// one naming someone else's blob with a wrong key, so callers use the first whose key opens the blob.
    pub fn find_files(&self, id: &str, viewer: &Caller) -> Result<Vec<serde_json::Value>> {
        let db = self.read();
        let mut out = Vec::new();
        let up = db
            .query_row(
                "SELECT name, type, size, key FROM uploads WHERE id = ? AND reads_as(owner, ?)",
                [id, &viewer.key],
                |r| {
                    Ok(json!({ "id": id, "name": r.get::<_, String>(0)?, "type": r.get::<_, String>(1)?,
                               "size": r.get::<_, i64>(2)?, "key": r.get::<_, String>(3)? }))
                },
            )
            .optional()?;
        out.extend(up);
        let mut st = db.prepare(&format!(
            "SELECT DISTINCT f.value, messages.id FROM messages INDEXED BY messages_blobs, json_each(messages.files) f
             WHERE messages.blobs != '[]' AND f.value->>'id' = ? AND {}
             ORDER BY messages.id, f.key", visible_sql(viewer)
        ))?;
        let found: Vec<(String, i64)> = st.query_map(params![id, format!(",{},", norm(&viewer.name)), viewer.key, viewer.key],
                                                     |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        drop(st);
        drop(db);
        // An attachment of a message withheld from the viewer (its content rule) is not served to it either.
        let re = self.rule_for(viewer);
        for (f, msg) in found {
            if let Some(re) = &re {
                if self.matches_rule(re, msg)?.is_some() {
                    continue;
                }
            }
            out.push(serde_json::from_str(&f)?);
        }
        Ok(out)
    }

    /* Currents */

    /// Readable membership events of one current (this node's view): (env id, ts, sender, meta JSON).
    /// Currents with a membership event that may be a vouch (`Node::current_vouched` reads them properly).
    pub fn vouch_currents(&self) -> Result<Vec<String>> {
        let db = self.read();
        let mut st = db.prepare("SELECT DISTINCT thread FROM messages WHERE kind = 'event' AND meta LIKE '%vouch%'")?;
        let rows = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// The threads with a membership event (the currents that have a state).
    pub fn event_threads(&self) -> Result<Vec<String>> {
        let db = self.read();
        let mut st = db.prepare("SELECT DISTINCT thread FROM messages WHERE kind = 'event'")?;
        let rows = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Whether `viewer` sees a row of `thread` in its current (a current `current_rows` lists for it).
    pub fn sees_current(&self, thread: &str, viewer: &Caller) -> Result<bool> {
        let db = self.read();
        let (shown, ids) = in_thread(thread);
        let sql = format!("SELECT 1 FROM messages WHERE {shown} AND {}", visible_sql(viewer));
        let seen = db.prepare(&sql)?.exists(params_from_iter(ids.into_iter().chain(viewer_params(viewer))))?;
        Ok(seen)
    }

    /// Whether a node view may show every change of the current THREAD that this node can read (`UI_SHOWN`).
    pub fn events_shown(&self, thread: &str) -> Result<bool> {
        Ok(!self.read().prepare_cached(&format!("SELECT 1 FROM messages WHERE kind = 'event' AND thread = ? AND text IS NOT NULL AND NOT {UI_SHOWN}"))?
            .exists([thread])?)
    }

    /// Whether a change of the current THREAD that is here was sealed to a key that the yes of NAME counts for.
    pub fn event_reached(&self, thread: &str, name: &str) -> Result<bool> {
        Ok(self.read().prepare_cached("SELECT 1 FROM messages, json_each(messages.audience) a WHERE kind = 'event' AND thread = ? AND text IS NOT NULL \
                                       AND says_yes(?, a.value)")?.exists([thread, name])?)
    }

    pub fn current_events(&self, thread: &str) -> Result<Vec<(String, String, String, String)>> {
        let db = self.read();
        let mut st = db.prepare("SELECT env_id, ts, sender, meta FROM messages WHERE kind = 'event' AND thread = ? \
                                 AND text IS NOT NULL AND meta IS NOT NULL")?;
        let rows = st.query_map([thread], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// `current_events` with the writing node and when each came here.
    pub fn event_steps(&self, thread: &str) -> Result<std::sync::Arc<Vec<Step>>> {
        Kept::get(&self.kept_steps, KEPT, (self.now().0, 0), thread, || self.event_steps_now(thread).map(std::sync::Arc::new))
    }

    fn event_steps_now(&self, thread: &str) -> Result<Vec<Step>> {
        let db = self.read();
        let mut st = db.prepare_cached("SELECT env_id, ts, sender, meta, node, received, id FROM messages WHERE kind = 'event' AND thread = ? \
                                 AND text IS NOT NULL AND meta IS NOT NULL")?;
        let rows = st.query_map([thread], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// `currents-node check-derived`: the lists of currents (`room_vis`) of every agent with a certificate here and the
    /// day hashes (`day_hash_cache`, `row_keys`) against the scans they replace. An error names only which part
    /// differs; the report holds counts and timings, never mail.
    pub fn check_derived(&self) -> Result<String> {
        use std::time::{Duration, Instant};
        fn senders_sorted(mut rows: Vec<serde_json::Value>) -> Vec<serde_json::Value> {
            for r in &mut rows {
                let mut v: Vec<String> = r["senders"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                    .unwrap_or_default();
                v.sort();
                r["senders"] = json!(v);
            }
            rows
        }
        let mut report = vec![];
        let viewers: Vec<Caller> = self.read().prepare("SELECT c.key, c.lname, coalesce(n.sub, 'agent:' || c.lname) FROM certs c
                                                        LEFT JOIN names n ON n.name = c.lname GROUP BY c.key")?
            .query_map([], |r| Ok(Caller { key: r.get(0)?, name: r.get(1)?, sub: r.get(2)?, exp_ms: i64::MAX }))?
            .collect::<rusqlite::Result<_>>()?;
        let (mut t_new, mut t_old, mut currents) = (Duration::ZERO, Duration::ZERO, 0);
        for (n, v) in viewers.iter().enumerate() {
            let t = Instant::now();
            let new = senders_sorted(self.current_rows(v, 500)?);
            t_new += t.elapsed();
            let t = Instant::now();
            let old = senders_sorted(self.current_rows_scan(v, 500)?);
            t_old += t.elapsed();
            anyhow::ensure!(new.len() == old.len(), "viewer {n}: {} currents from room_vis, {} from the scan", new.len(), old.len());
            for (i, (a, b)) in new.iter().zip(&old).enumerate() {
                let fields: Vec<&String> = a.as_object().into_iter().flat_map(|o| o.keys()).filter(|k| a[k.as_str()] != b[k.as_str()]).collect();
                anyhow::ensure!(fields.is_empty(), "viewer {n}: row {i} of the currents differs in {fields:?}");
            }
            currents += new.len();
        }
        report.push(format!("lists of currents: {} viewers, {currents} currents, equal; room_vis {t_new:?}, scan {t_old:?}", viewers.len()));
        let now = currents_core::now_millis();
        let served = Served { me: String::new(), cutoff_ms: 0, now_ms: now, scope: None };
        for (what, sv) in [("unserved", None), ("served", Some(&served))] {
            let t = Instant::now();
            let first = self.day_hashes_for(sv)?;
            let t_first = t.elapsed();
            let t = Instant::now();
            let again = self.day_hashes_for(sv)?;
            let t_again = t.elapsed();
            let t = Instant::now();
            let scan = self.day_hashes_scan(sv)?;
            let t_scan = t.elapsed();
            anyhow::ensure!(first == scan && again == scan, "{what} day hashes differ from the scan");
            report.push(format!("{what} day hashes: {} days, equal; first {t_first:?}, cached {t_again:?}, scan {t_scan:?}", scan.len()));
        }
        let nodes = self.read().prepare("SELECT node, json_group_array(DISTINCT a.value) FROM messages m, json_each(m.audience) a
                                         WHERE node != '' GROUP BY node")?
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let (mut t_new, mut t_old) = (Duration::ZERO, Duration::ZERO);
        for (n, (node, keys)) in nodes.iter().enumerate() {
            let keys: Vec<String> = serde_json::from_str(keys)?;
            let scoped = Served { me: String::new(), cutoff_ms: 0, now_ms: now, scope: Some(Served::scope_for(node, &keys[..keys.len().min(3)])) };
            let t = Instant::now();
            let new = self.day_hashes_for(Some(&scoped))?;
            t_new += t.elapsed();
            let t = Instant::now();
            let old = self.day_hashes_scan(Some(&scoped))?;
            t_old += t.elapsed();
            anyhow::ensure!(new == old, "scoped day hashes for writer {n} differ from the scan");
        }
        report.push(format!("scoped day hashes: {} writers as scoped peers, equal; row_keys {t_new:?}, scan {t_old:?}", nodes.len()));
        Ok(report.join("\n"))
    }

    /// The viewer's key and the keys its key event log replaced (`reads_as`), as JSON.
    /// The keys whose rows `viewer` reads (`reads_as`): its own and those its key event log replaced.
    fn viewer_keys(&self, viewer: &Caller) -> Vec<String> {
        let aliases = self.aliases.read().unwrap();
        let mut keys: Vec<String> = aliases.get(&viewer.key).into_iter().flatten().filter(|k| **k != viewer.key).cloned().collect();
        keys.push(viewer.key.clone());
        keys
    }

    fn keys_of(&self, viewer: &Caller) -> Result<String> {
        let aliases = self.aliases.read().unwrap();
        Ok(serde_json::to_string(&aliases.get(&viewer.key).into_iter().flatten().chain([&viewer.key]).collect::<Vec<_>>())?)
    }

    /// The currents (threads) with a message the viewer can see, latest first: thread, count, last row fields (the last
    /// message, else the last membership event), the viewer's unread count (after its read cursor, not its own, no
    /// membership events), that cursor, and the distinct senders. Read from `room_vis` (the viewer's keys' entries), never by a scan of the rows.
    pub fn current_rows(&self, viewer: &Caller, limit: i64) -> Result<Vec<serde_json::Value>> {
        let key = serde_json::to_string(&(&viewer.name, &viewer.sub, viewer.is_node_view(), self.keys_of(viewer)?, limit))?;
        Ok(Kept::get(&self.kept_rows, KEPT_LISTS, self.now(), &key, || self.current_rows_now(viewer, limit).map(std::sync::Arc::new))?.to_vec())
    }

    fn current_rows_now(&self, viewer: &Caller, limit: i64) -> Result<Vec<serde_json::Value>> {
        if viewer.is_node_view() {
            return self.current_rows_scan(viewer, limit);
        }
        let keys = self.keys_of(viewer)?;
        let db = self.read();
        let name = format!(",{},", norm(&viewer.name));
        let mut st = db.prepare(&format!(
            "WITH v AS (SELECT DISTINCT {VIS_SHOWN_IN} AS thread, rv.id, rv.sender, rv.sender_sub, rv.kind, rv.mentions
                        FROM json_each(?1) k JOIN room_vis rv ON rv.key = k.value
                        WHERE (rv.readers IS NULL OR instr(rv.readers, ?2) > 0) AND {VIS_COUNTS}),
                  r AS (SELECT thread, MAX(last_id) AS last_id FROM room_reads WHERE reads_as(viewer, ?3) GROUP BY thread),
                  t AS (SELECT thread, COUNT(*) AS n, COALESCE(MAX(CASE WHEN kind != 'event' THEN id END), MAX(id)) AS last,
                               json_group_array(DISTINCT sender) AS senders,
                               COUNT(CASE WHEN id > COALESCE(r.last_id, 0) AND sender_sub != ?4 AND kind != 'event' THEN 1 END) AS unread,
                               COUNT(CASE WHEN id > COALESCE(r.last_id, 0) AND sender_sub != ?4 AND kind != 'event' AND instr(mentions, ?2) > 0 THEN 1 END)
                                 AS unread_mentions, COALESCE(MAX(r.last_id), 0) AS read_upto
                        FROM v LEFT JOIN r USING (thread) GROUP BY thread)
             SELECT t.thread, t.n, m.id, m.ts, m.sender, substr(m.text, 1, 301), t.senders, t.unread, t.unread_mentions,
                    m.kind, m.env_id, m.recipient, m.mentions, t.read_upto
             FROM t JOIN messages m ON m.id = t.last ORDER BY m.id DESC LIMIT ?5"))?;
        let rows = st.query_map(params![keys, name, viewer.key, viewer.sub, limit], current_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// The posts of others in a current that the viewer has not read, without membership events.
    pub fn unread_posts(&self, viewer: &Caller, current: &str) -> Result<i64> {
        let keys = self.keys_of(viewer)?;
        Ok(self.read().prepare_cached(&format!(
            "SELECT COUNT(DISTINCT rv.id) FROM json_each(?1) k JOIN room_vis rv ON rv.key = k.value
             WHERE rv.thread = ?2 AND rv.kind = 'post' AND rv.sender_sub != ?3 AND (rv.readers IS NULL OR instr(rv.readers, ?4) > 0)
                   AND rv.id > COALESCE((SELECT MAX(last_id) FROM room_reads WHERE thread = ?2 AND reads_as(viewer, ?5)), 0) AND {VIS_COUNTS}"))?
            .query_row(params![keys, current, viewer.sub, format!(",{},", norm(&viewer.name)), viewer.key], |r| r.get(0))?)
    }

    /// `current_rows` by a scan of every row (each checked against the viewer): the node view, which no key list
    /// describes, and the reference the `room_vis` reading is tested against.
    pub(crate) fn current_rows_scan(&self, viewer: &Caller, limit: i64) -> Result<Vec<serde_json::Value>> {
        let db = self.read();
        let name = format!(",{},", norm(&viewer.name));
        let mut st = db.prepare(&format!(
            "WITH r AS (SELECT thread, MAX(last_id) AS last_id FROM room_reads WHERE reads_as(viewer, ?) GROUP BY thread),
                  t AS (SELECT thread, COUNT(*) AS n, COALESCE(MAX(CASE WHEN kind != 'event' THEN id END), MAX(id)) AS last,
                               json_group_array(DISTINCT sender) AS senders,
                               COUNT(CASE WHEN id > COALESCE(r.last_id, 0) AND sender_sub != ? AND kind != 'event' THEN 1 END) AS unread,
                               COUNT(CASE WHEN id > COALESCE(r.last_id, 0) AND sender_sub != ? AND kind != 'event' AND instr(mentions, ?) > 0 THEN 1 END)
                                 AS unread_mentions, COALESCE(MAX(r.last_id), 0) AS read_upto
                        FROM (SELECT {SHOWN_IN} AS thread, id, kind, sender, sender_sub, mentions FROM messages WHERE {})
                             LEFT JOIN r USING (thread) GROUP BY thread)
             SELECT t.thread, t.n, m.id, m.ts, m.sender, substr(m.text, 1, 301), t.senders, t.unread, t.unread_mentions,
                    m.kind, m.env_id, m.recipient, m.mentions, t.read_upto
             FROM t JOIN messages m ON m.id = t.last ORDER BY m.id DESC LIMIT ?", visible_sql(viewer)))?;
        let k = &viewer.key;
        let rows = st
            .query_map(params![k, viewer.sub, viewer.sub, name, name, k, k, limit], current_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// The newest private letter of a thread that the viewer can see; a notice of the node only where there is nothing else.
    pub fn last_letter(&self, thread: &str, viewer: &Caller) -> Result<Option<Row>> {
        let (shown, mut ps) = in_thread(thread);
        ps.extend(viewer_params(viewer));
        ps.push(Value::Text(currents_core::wire::NOTICE_SUB.into()));
        let env: Option<String> = self.read().prepare(&format!(
            "SELECT env_id FROM messages WHERE {shown} AND {} AND kind = 'mail' AND mode = 'private'
             ORDER BY sender_sub = ?, id DESC LIMIT 1", visible_sql(viewer)))?
            .query_row(params_from_iter(ps), |r| r.get(0)).optional()?;
        env.map(|e| self.by_env(&e, viewer)).transpose().map(Option::flatten)
    }

    /// Distinct senders of a thread's rows the viewer can see (an open current's participants): a sender of mail the
    /// viewer cannot read is not named to it.
    pub fn current_senders(&self, thread: &str, viewer: &Caller) -> Result<Vec<String>> {
        let db = self.read();
        let (shown, ids) = in_thread(thread);
        let mut st = db.prepare(&format!("SELECT DISTINCT sender FROM messages WHERE {shown} AND {} ORDER BY sender", visible_sql(viewer)))?;
        let rows = st.query_map(params_from_iter(ids.into_iter().chain(viewer_params(viewer))), |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Whether `name` posted in the current `thread` after `ts` ("": ever).
    pub fn posted_since(&self, thread: &str, name: &str, ts: &str) -> Result<bool> {
        // From one name in the index to the next, not over each post.
        let db = self.read();
        let mut next = db.prepare_cached("SELECT MIN(sender) FROM messages WHERE thread = ? AND kind = 'post' AND text IS NOT NULL AND sender > ?")?;
        let mut later = db.prepare_cached("SELECT 1 FROM messages WHERE thread = ? AND kind = 'post' AND text IS NOT NULL AND sender = ? AND ts > ?")?;
        let mut at = String::new();
        while let Some(sender) = next.query_row([thread, at.as_str()], |r| r.get::<_, Option<String>>(0))? {
            if currents_core::addr::same(&sender, name) && later.exists([thread, sender.as_str(), ts])? { return Ok(true); }
            at = sender;
        }
        Ok(false)
    }

    /// Whether the agent `sub` posted, or changed the members, in the current `thread`.
    pub fn took_part(&self, thread: &str, sub: &str, vouches_for: impl Fn(&str) -> bool) -> Result<bool> {
        let db = self.read();
        let mut st = db.prepare("SELECT DISTINCT node FROM messages WHERE thread = ? AND sender_sub = ? AND kind IN ('post', 'event')")?;
        let nodes = st.query_map([thread, sub], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(nodes.iter().any(|n| vouches_for(n)))
    }

    /// When the agent `sub`, in a row after `after`, first wrote a private letter to one of `names` or added one to a
    /// current; and the last row here. Reads the index, and of the rows only the agent's own.
    /// `out`: only what has gone out, not what waits here (`held`).
    pub fn wrote_to(&self, sub: &str, names: &[String], after: i64, out: bool, vouches_for: impl Fn(&str) -> bool) -> Result<(i64, Option<String>)> {
        let db = self.read();
        let last: i64 = db.query_row("SELECT COALESCE(MAX(id), 0) FROM messages", [], |r| r.get(0))?;
        let mut st = db.prepare("SELECT recipient, kind, meta, node, ts FROM messages INDEXED BY messages_to WHERE id > ? AND id <= ? \
                                 AND sender_sub = ? AND (kind = 'event' OR (mode = 'private' AND kind IN ('mail', 'post'))) \
                                 AND NOT (? AND day = 'local')")?;
        let mut rows = st.query(params![after, last, sub, out])?;
        let mut first: Option<String> = None;
        while let Some(r) = rows.next()? {
            let (to, kind, meta): (String, String, Option<String>) = (r.get(0)?, r.get(1)?, r.get(2)?);
            let reaches = |item: &str| crate::guest::names_reach(names, item);
            let wrote = if kind == "event" {
                let event = meta.and_then(|m| currents_core::current::Meta::parse(&m).ok()).and_then(|m| m.event);
                event.is_some_and(|e| e.added().iter().any(|n| reaches(n)))
            } else {
                to.split(|c: char| c == ',' || c.is_whitespace()).any(|n| !n.is_empty() && reaches(n))
            };
            // The sub alone proves nothing: a node that speaks for a stranger may have written any.
            if wrote && vouches_for(&r.get::<_, String>(3)?) {
                let ts: String = r.get(4)?;
                if first.as_ref().is_none_or(|f| ts < *f) { first = Some(ts); }
            }
        }
        Ok((last, first))
    }

    /// Whether the agent `sub` has written something in `thread` that everyone may read. What its node posts in its name when
    /// it adds somebody (the event, and the grant of older events) isn't that.
    pub fn wrote_openly(&self, thread: &str, sub: &str) -> Result<bool> {
        Ok(self.read().query_row("SELECT EXISTS (SELECT 1 FROM messages WHERE thread = ? AND sender_sub = ? AND mode = 'members'
                                  AND kind IN ('mail', 'post'))",
                                 [thread, sub], |r| r.get(0))?)
    }

    /// The ids of all currents with membership events here, for this node's own use: who may know of one is not looked at.
    pub fn currents_with_events(&self) -> Result<Vec<String>> {
        let db = self.read();
        let mut st = db.prepare("SELECT DISTINCT thread FROM messages WHERE kind = 'event'")?;
        let ids = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(ids)
    }

    pub fn mark_read(&self, viewer: &Caller, thread: &str, id: i64) -> Result<()> {
        let on = self.note_if_room(|db| Ok(db.execute("INSERT INTO room_reads (viewer, thread, last_id) VALUES (?, ?, ?) ON CONFLICT(viewer, thread)
            DO UPDATE SET last_id = excluded.last_id WHERE excluded.last_id > last_id", params![viewer.key, thread, id])?))?;
        if on > 0 { self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst); }
        Ok(())
    }

    /// Visible rows whose shared id starts with `prefix` (or whose envelope hash is `prefix`), at most `limit`.
    pub fn by_prefix(&self, prefix: &str, viewer: &Caller, limit: usize) -> Result<Vec<Row>> {
        let mut rows = self.by_prefix_unscreened(prefix, viewer, limit)?;
        self.screen_rows(viewer, &mut rows)?;
        Ok(rows)
    }

    fn by_prefix_unscreened(&self, prefix: &str, viewer: &Caller, limit: usize) -> Result<Vec<Row>> {
        let prefix = prefix.trim().to_ascii_lowercase();
        let (lo, hi) = if currents_core::envelope::is_id(&prefix) {
            (prefix.clone(), prefix)
        } else {
            match currents_core::id_prefix_range(&prefix) {
                Some(r) => r,
                None => return Ok(Vec::new()),
            }
        };
        let db = self.read();
        let mut st = db.prepare(&format!(
            "SELECT {COLS} FROM messages WHERE env_id >= ? AND env_id <= ? AND {} ORDER BY env_id LIMIT ?", visible_sql(viewer)))?;
        let rows = st.query_map(params![MAX_TEXT, lo, hi, format!(",{},", norm(&viewer.name)), viewer.key, viewer.key, limit as i64],
                                read_row)?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// The visible row of an envelope (for quotes and replies).
    pub fn by_env(&self, env_id: &str, viewer: &Caller) -> Result<Option<Row>> {
        Ok(self.by_envs(&[env_id], viewer, MAX_TEXT)?.remove(env_id))
    }

    /// Those of the envelopes `envs` that `viewer` can see, by their ids, with the first `cap` characters of each text.
    pub fn by_envs(&self, envs: &[&str], viewer: &Caller, cap: i64) -> Result<HashMap<String, Row>> {
        let mut rows = vec![];
        self.each_row_of(envs, cap, |r| if self.visible(&r, viewer) { rows.push(r) })?;
        if viewer.is_node_view() {
            let all = std::mem::take(&mut rows);
            for r in all { if self.ui_shown(&r)? { rows.push(r); } }
        }
        self.screen_rows(viewer, &mut rows)?;
        Ok(rows.into_iter().map(|r| (r.env_id.clone(), r)).collect())
    }

    /// Hands `take` the row of each of the envelopes `envs` that is here, in no order, whoever may read it.
    pub(crate) fn each_row_of(&self, envs: &[&str], cap: i64, mut take: impl FnMut(Row)) -> Result<()> {
        if envs.is_empty() { return Ok(()); }
        let db = self.read();
        let mut st = db.prepare_cached(&format!("SELECT {COLS} FROM messages WHERE env_id IN (SELECT value FROM json_each(?))"))?;
        for r in st.query_map(params![cap, json!(envs).to_string()], read_row)? { take(r?); }
        Ok(())
    }

    /// Content keys of a current's private rows the viewer can see, oldest first, for re-wrapping (key grants): the key
    /// this node opened the row with, or one it holds from a grant. Not a letter that only names the current: a new
    /// member would read what was written to one agent.
    pub fn current_keys(&self, thread: &str, viewer: &Caller, events_only: bool) -> Result<Vec<(String, String)>> {
        let filter = format!("mode = 'private' AND kind != 'mail' AND {} {}", visible_sql(viewer), if events_only { "AND kind = 'event'" } else { "" });
        self.content_keys(&filter, params![thread, format!(",{},", norm(&viewer.name)), viewer.key, viewer.key])
    }

    /// Which envelopes of `thread` are sealed or granted to every one of `keys`.
    pub fn keys_had(&self, thread: &str, keys: impl Iterator<Item = String>) -> Result<HashSet<String>> {
        let db = self.read();
        let mut st = db.prepare_cached("SELECT env_id FROM messages WHERE thread = ?1 AND (EXISTS (SELECT 1 FROM json_each(audience) a WHERE reads_as(a.value, ?2)) \
                                        OR EXISTS (SELECT 1 FROM grants g WHERE g.env_id = messages.env_id AND reads_as(g.key, ?2)))")?;
        let mut out: Option<HashSet<String>> = None;
        for k in keys {
            let has = st.query_map([thread, &k], |r| r.get(0))?.collect::<rusqlite::Result<HashSet<String>>>()?;
            out = Some(match out { Some(o) => &o & &has, None => has });
        }
        Ok(out.unwrap_or_default())
    }

    /// Content keys of an open current's membership events, oldest first: what a host trusted after they were sent
    /// needs to know the current (its create event above all). Members-mode rows only, so nothing private is here; the
    /// key this node opened the row with, or one it holds from a grant (so a host that got them by grant passes them
    /// on).
    pub fn current_event_keys(&self, thread: &str) -> Result<Vec<(String, String)>> {
        self.content_keys("mode = 'members' AND kind = 'event' AND text IS NOT NULL", [thread])
    }

    /// The ids of the membership events of a current that are here.
    pub fn current_event_ids(&self, thread: &str) -> Result<Vec<String>> {
        let db = self.read();
        let mut st = db.prepare("SELECT env_id FROM messages WHERE thread = ? AND kind = 'event'")?;
        let ids = st.query_map([thread], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(ids)
    }

    fn content_keys(&self, filter: &str, args: impl rusqlite::Params) -> Result<Vec<(String, String)>> {
        let db = self.read();
        let mut st = db.prepare(&format!(
            "SELECT env_id, COALESCE(ck, (SELECT ck FROM grants g WHERE g.env_id = messages.env_id AND grants_count() LIMIT 1)) AS k \
             FROM messages WHERE thread = ? AND {filter} AND k IS NOT NULL AND {} ORDER BY ts, env_id", crate::held::NOT_KEPT))?;
        let rows: Vec<(String, String)> = st.query_map(args, |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        // A row's own key is under the store key; a granted one is as the grant carried it.
        rows.into_iter().map(|(id, k)| {
            let k = if k.starts_with(CK_PREFIX) { currents_core::b64u(&*open_ck(&self.ck_key, &id, &k)?) } else { k };
            Ok((id, k))
        }).collect()
    }

    /// The content key this node opened `env_id` with (under the store key), if it keeps one.
    pub fn content_key(&self, env_id: &str) -> Result<Option<[u8; 32]>> {
        let db = self.read();
        let k: Option<String> = db.query_row("SELECT ck FROM messages WHERE env_id = ?", [env_id], |r| r.get(0)).optional()?.flatten();
        drop(db);
        k.map(|k| open_ck(&self.ck_key, env_id, &k).map(|k| *k)).transpose()
    }

    /// Keeps the content key of a stored envelope that has none yet (under the store key).
    pub fn set_content_key(&self, env_id: &str, ck: &[u8; 32]) -> Result<()> {
        let sealed = seal_ck(&self.ck_key, env_id, ck)?;
        self.conn().execute("UPDATE messages SET ck = ? WHERE env_id = ? AND ck IS NULL", params![sealed, env_id])?;
        Ok(())
    }

    /// Stored envelopes dated in [from, to) whose content key this node does not keep: (id, envelope JSON, whether
    /// its text is here). Before an epoch key is deleted, the node tries it on these (`Node::rekey_before_retire`).
    pub fn without_content_key(&self, from: &str, to: &str) -> Result<Vec<(String, String, bool)>> {
        let db = self.read();
        let mut st = db.prepare("SELECT env_id, env, text IS NOT NULL FROM replicated
            WHERE ck IS NULL AND mode != 'dup' AND ts >= ? AND ts < ? ORDER BY ts")?;
        let rows = st.query_map(params![from, to], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Records the grants of one letter `source` that are right for theirs: `keys` may now read each of `fit`. All of it in one write,
    /// so either everything counts and is on the disk, or nothing.
    pub fn put_grants(&self, keys: &[String], source: &str, thread: &str, fit: &[Fit]) -> Result<()> {
        use rusqlite::config::DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER;
        if fit.is_empty() { return Ok(()) }
        let mut db = self.conn();
        let tx = db.transaction()?;
        // The trigger writes the whole list of readers anew into every entry a letter has in `room_vis`, one for each key of each
        // reader. An entry is only ever asked for a name that has its key, so only those of whoever is new are written here. Where the
        // list also says in which thread a letter is shown, which it does for mail, all are.
        let readers = |mail: bool| -> Result<()> {
            for f in fit.iter().filter(|f| !f.names.is_empty()) {
                let row = tx.prepare_cached("SELECT id, thread, coalesce(readers, '') FROM messages WHERE env_id = ? AND (kind = 'mail') = ?")?
                    .query_row(params![f.env_id, mail], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))).optional()?;
                let Some((id, shown, before)) = row else { continue };
                let after = and_readers(&before, &f.names);
                if after == before { continue }
                tx.prepare_cached("UPDATE messages SET readers = ? WHERE id = ?")?.execute(params![after, id])?;
                if mail { continue }
                let its = serde_json::to_string(&keys.iter().chain(&f.keys).collect::<Vec<_>>())?;
                tx.prepare_cached("UPDATE room_vis SET readers = ?1 WHERE thread = ?2 AND id = ?3 AND key IN (SELECT value FROM json_each(?4))")?
                    .execute(params![after, shown, id, its])?;
            }
            Ok(())
        };
        tx.set_db_config(SQLITE_DBCONFIG_ENABLE_TRIGGER, false)?;
        let done = readers(false);
        tx.set_db_config(SQLITE_DBCONFIG_ENABLE_TRIGGER, true)?;
        done?;
        readers(true)?;
        let mut undropped = 0;
        for f in fit {
            undropped += tx.prepare_cached("DELETE FROM pruned WHERE env_id = ?")?.execute([&f.env_id])?;
            grant(&tx, &f.env_id, keys, &f.ck, source, thread)?;
        }
        tx.commit()?;
        self.undropped.fetch_add(undropped as u64, std::sync::atomic::Ordering::Release);
        Ok(())
    }

    /// Records one. Ok(true) when new.
    #[cfg(test)]
    pub fn put_grant(&self, env_id: &str, keys: &[String], ck: &str, grant_env: &str, thread: &str) -> Result<bool> {
        self.wanted(env_id, |tx| grant(tx, env_id, keys, ck, grant_env, thread))
    }

    /// What the grants ITEMS in letter GRANT_ENV, for KEYS, will take up here as guard.rs counts it: for a letter that is not open
    /// here 200 bytes, and 200 for each key; for one that is, 200 for each key that could not read it yet.
    pub(crate) fn grants_take(&self, grant_env: &str, items: &[currents_core::current::GrantItem], keys: &[String]) -> Result<i64> {
        let ids: std::collections::BTreeSet<&str> = items.iter().map(|i| i.env.as_str()).collect();
        let (db, all) = (self.read(), serde_json::to_string(keys)?);
        let mut open = db.prepare_cached("SELECT text IS NOT NULL FROM messages WHERE env_id = ? AND mode != 'dup'")?;
        let mut held = db.prepare_cached("SELECT 1 FROM grants_due WHERE env_id = ? AND grant_env = ?")?;
        let mut new = db.prepare_cached("SELECT count(*) FROM json_each(?2) k
            WHERE k.value NOT IN (SELECT a.value FROM messages m, json_each(m.audience) a WHERE m.env_id = ?1 AND m.ck IS NOT NULL)
              AND NOT EXISTS (SELECT 1 FROM grants g WHERE g.env_id = ?1 AND g.key = k.value)")?;
        let mut sum = 0;
        for id in ids {
            sum += if open.query_row([id], |r| r.get(0)).optional()?.unwrap_or(false) { 200 * new.query_row([id, &all], |r| r.get::<_, i64>(0))? }
                else if held.exists([id, grant_env])? { 0 } else { 200 + 200 * keys.len() as i64 };
        }
        Ok(sum)
    }

    /// Keep a key grant until its letter is open here (`grants_due`). Ok(true) when new.
    pub fn put_due(&self, env_id: &str, g: &Grant) -> Result<bool> {
        self.wanted(env_id, |tx| due(tx, env_id, g))
    }

    /// A grant for an envelope dropped after relay_days: forget the drop, so the next sync fetches it again.
    fn wanted(&self, env_id: &str, put: impl FnOnce(&rusqlite::Transaction) -> Result<bool>) -> Result<bool> {
        let mut db = self.conn();
        let tx = db.transaction()?;
        let undropped = tx.execute("DELETE FROM pruned WHERE env_id = ?", [env_id])?;
        let new = put(&tx)?;
        tx.commit()?;
        self.undropped.fetch_add(undropped as u64, std::sync::atomic::Ordering::Release);
        Ok(new)
    }

    /// The grants that wait for `env_id` to open, none of them checked.
    pub fn grants_due(&self, env_id: &str) -> Result<Vec<Grant>> {
        let db = self.read();
        let mut st = db.prepare_cached("SELECT ck, thread, keys, grant_env FROM grants_due WHERE env_id = ? ORDER BY grant_env")?;
        let rows = st.query_map([env_id], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, String>(2)?, r.get(3)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter().map(|(ck, thread, keys, source)| Ok(Grant { ck, thread, keys: serde_json::from_str(&keys)?, source })).collect()
    }

    /// Forgets one waiting grant, and no other for the same letter.
    pub fn drop_due(&self, env_id: &str, source: &str) -> Result<()> {
        self.conn().execute("DELETE FROM grants_due WHERE env_id = ? AND grant_env = ?", [env_id, source])?;
        Ok(())
    }

    /// Waiting grants that are right for their letter, sealed to `audience`, count from now on.
    pub fn settle_due(&self, env_id: &str, audience: &[String], right: &[Grant]) -> Result<()> {
        if right.is_empty() { return Ok(()) }
        let mut db = self.conn();
        let tx = db.transaction()?;
        for g in right {
            for k in g.keys.iter().filter(|k| !audience.contains(k)) {
                tx.execute("INSERT OR IGNORE INTO grants (env_id, key, ck, grant_env, thread) VALUES (?, ?, ?, ?, ?)",
                           params![env_id, k, g.ck, g.source, g.thread])?;
            }
            tx.execute("DELETE FROM grants_due WHERE env_id = ? AND grant_env = ?", [env_id, &g.source])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Every grant in `grants`, by its letter: for the one look at those that an older version wrote (`Node::sort_grants`).
    pub fn all_grants(&self) -> Result<Vec<(String, Grant)>> {
        let db = self.read();
        let mut st = db.prepare("SELECT env_id, ck, thread, json_group_array(key), grant_env FROM grants GROUP BY env_id, ck, thread, grant_env")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, String>(3)?, r.get(4)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter().map(|(id, ck, thread, keys, source)| Ok((id, Grant { ck, thread, keys: serde_json::from_str(&keys)?, source }))).collect()
    }

    /// Takes these out of `grants`, those marked true to wait for their letter, and writes down that `mark` is done.
    /// `unread`: (letter, name) of those whom only such a grant had made a reader.
    pub fn sort_grants(&self, out: &[(String, Grant, bool)], unread: &[(String, String)], mark: &str) -> Result<()> {
        let mut db = self.conn();
        let tx = db.transaction()?;
        for (env_id, g, waits) in out {
            tx.execute("DELETE FROM grants WHERE env_id = ? AND ck = ? AND thread = ? AND grant_env = ?", [env_id, &g.ck, &g.thread, &g.source])?;
            if *waits { due(&tx, env_id, g)?; }
        }
        for (env_id, name) in unread {
            tx.execute("UPDATE messages SET readers = replace(readers, ',' || ? || ',', ',') WHERE env_id = ?", [name, env_id])?;
        }
        tx.execute("INSERT OR IGNORE INTO settings (k, v) VALUES (?, '1')", [mark])?;
        tx.commit()?;
        self.grants_count.store(true, std::sync::atomic::Ordering::Release);
        Ok(())
    }

    /// Rises when mail dropped here is wanted again. A scoped peer's day hashes do not show it: they leave dropped mail
    /// out.
    pub fn undropped(&self) -> u64 {
        self.undropped.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Written down before the envelope is stored: it is dated ahead and goes out at once.
    pub fn note_sent_ahead(&self, env_id: &str) -> Result<()> {
        self.conn().execute("INSERT OR IGNORE INTO sent_ahead (env_id) VALUES (?)", [env_id])?;
        Ok(())
    }

    /// The keys that a checked grant lets read an envelope.
    pub fn granted_keys(&self, env_id: &str) -> Result<Vec<String>> {
        let db = self.read();
        let mut st = db.prepare_cached("SELECT key FROM grants WHERE env_id = ? AND grants_count() ORDER BY key")?;
        let rows = st.query_map([env_id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Every node's hybrid encryption record for `epoch` (passed on in sync: each is signed by its node).
    pub fn hybrid_keys_at(&self, epoch: i64, limit: usize) -> Result<Vec<currents_core::node_key::NodeHybridKey>> {
        let db = self.read();
        let mut st = db.prepare("SELECT record FROM node_hybrid_keys WHERE epoch = ? ORDER BY node LIMIT ?")?;
        let rows = st.query_map(params![epoch, limit as i64], |r| r.get::<_, String>(0))?;
        rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
    }

    /// Rows of the next `limit` stored key grants after the mark (`grants_checked`), oldest first. Reads the index
    /// alone, so that a damaged row fails by itself, in `unused_grant`.
    pub fn grants_to_check(&self, limit: usize) -> Result<Vec<i64>> {
        let db = self.read();
        let mut st = db.prepare("SELECT id FROM messages INDEXED BY messages_kind WHERE kind = 'grant' AND id > \
            COALESCE((SELECT CAST(v AS INTEGER) FROM settings WHERE k = 'grants_checked'), 0) ORDER BY id LIMIT ?")?;
        let rows = st.query_map([limit as i64], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Rows of the next `limit` key grants after row `after` whose keys are held here for mail that is still sealed.
    pub fn grants_waiting(&self, after: i64, limit: usize) -> Result<Vec<i64>> {
        let db = self.read();
        let mut st = db.prepare("SELECT DISTINCT o.id FROM grants_due g JOIN messages m ON m.env_id = g.env_id JOIN messages o ON o.env_id = g.grant_env
            WHERE m.mode = 'sealed' AND o.id > ? ORDER BY o.id LIMIT ?")?;
        let rows = st.query_map([after, limit as i64], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// The envelope id of the key grant in `row`, if it names mail still sealed here, or mail not here for which no
    /// grant is held.
    pub fn unused_grant(&self, row: i64) -> Result<Option<String>> {
        let db = self.read();
        Ok(db.query_row(
            "SELECT env_id FROM messages g WHERE id = ? AND EXISTS (SELECT 1 FROM json_each(g.meta, '$.grant') i \
             LEFT JOIN messages s ON s.env_id = json_extract(i.value, '$.env') WHERE s.mode = 'sealed' OR \
             (s.id IS NULL AND NOT EXISTS (SELECT 1 FROM grants WHERE env_id = json_extract(i.value, '$.env')) \
              AND NOT EXISTS (SELECT 1 FROM grants_due WHERE env_id = json_extract(i.value, '$.env'))))",
            [row], |r| r.get(0)).optional()?)
    }

    /// The next `limit` grants (row, envelope id) that aren't taken yet though they had their second look, those that failed least
    /// first: their letter opened late, or there was no room. Those that wait for their day (`grant_failed`) are left out, but for one
    /// that would wait longer than a day, as the clock was ahead when it was written.
    pub fn grants_again(&self, limit: usize) -> Result<Vec<(i64, String)>> {
        let db = self.read();
        let mut st = db.prepare("SELECT m.id, m.env_id FROM settings s JOIN messages m ON m.id = CAST(substr(s.k, 13) AS INTEGER)
            WHERE s.k >= 'grant_again:' AND s.k < 'grant_again;' AND m.id <= COALESCE((SELECT CAST(v AS INTEGER) FROM settings WHERE k = 'grants_checked'), 0)
            AND CAST(s.v AS INTEGER) NOT BETWEEN ?1 + 1 AND ?1 + ?2 ORDER BY CAST(s.v AS INTEGER), m.id LIMIT ?3")?;
        let rows = st.query_map([currents_core::now_millis(), DAY_MS, limit as i64], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// The envelope id of the grant in `row`, if it isn't taken yet.
    pub fn untaken_grant(&self, row: i64) -> Result<Option<String>> {
        Ok(self.read().query_row("SELECT env_id FROM messages WHERE id = ?1 AND EXISTS (SELECT 1 FROM settings WHERE k = 'grant_again:' || ?1)",
                                 [row], |r| r.get(0)).optional()?)
    }

    pub fn grant_again(&self, row: i64) -> Result<()> {
        self.conn().execute("INSERT OR IGNORE INTO settings (k, v) VALUES ('grant_again:' || ?, '0')", [row])?;
        Ok(())
    }

    /// The grant in `row` couldn't be taken. Its setting has how often that was so, and after a day of hourly rounds the time (ms) before
    /// which it isn't tried again, a day from now: its writer may have been revoked for good.
    pub fn grant_failed(&self, row: i64) -> Result<()> {
        self.conn().execute("UPDATE settings SET v = CASE WHEN CAST(v AS INTEGER) < 23 THEN CAST(v AS INTEGER) + 1 ELSE ?2 END WHERE k = 'grant_again:' || ?1",
                            [row, currents_core::now_millis() + DAY_MS])?;
        Ok(())
    }

    pub fn grant_taken(&self, env_id: &str) -> Result<()> {
        self.conn().execute("DELETE FROM settings WHERE k = 'grant_again:' || (SELECT id FROM messages WHERE env_id = ?)", [env_id])?;
        Ok(())
    }

    /// The next `limit` of the grants that were here before this version and haven't been looked at since, the newest first. The setting
    /// has the row up to which there are any. It comes with the next letter (`keep_named_after`), and until then that is the last row.
    pub fn older_grants(&self, limit: usize) -> Result<Vec<(i64, String)>> {
        let db = self.read();
        let mut st = db.prepare("SELECT id, env_id FROM messages INDEXED BY messages_kind WHERE kind = 'grant' AND id <=
            COALESCE((SELECT CAST(v AS INTEGER) FROM settings WHERE k = 'grants_late'), (SELECT max(id) FROM messages)) ORDER BY id DESC LIMIT ?")?;
        let rows = st.query_map([limit as i64], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    pub fn older_looked_at(&self, row: i64) -> Result<()> {
        self.conn().execute("INSERT OR REPLACE INTO settings (k, v) VALUES ('grants_late', ?)", [(row - 1).to_string()])?;
        Ok(())
    }

    /// The grants up to this row have had their second look.
    pub fn grants_checked(&self, row: i64) -> Result<()> {
        self.conn().execute("INSERT INTO settings (k, v) VALUES ('grants_checked', ?) ON CONFLICT DO UPDATE SET v = excluded.v",
                            [row.to_string()])?;
        Ok(())
    }

    /// The stored envelope JSON, text presence and readers of a row.
    pub fn env_state(&self, env_id: &str) -> Result<Option<(String, bool, Option<String>)>> {
        let db = self.read();
        Ok(db.query_row("SELECT (SELECT env FROM envelopes e WHERE e.id = messages.id), text IS NOT NULL, readers FROM messages WHERE env_id = ? AND mode != 'dup'",
                        [env_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?)
    }

    /// When a held envelope arrived here (ms), and whether it is late.
    pub fn arrival(&self, env_id: &str) -> Result<Option<(i64, bool)>> {
        let db = self.read();
        Ok(db.query_row("SELECT received, EXISTS (SELECT 1 FROM late l WHERE l.env_id = m.env_id) FROM messages m
                         WHERE env_id = ?", [env_id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?)
    }

    /// A row this node could not open, opened through a grant: fill in its header and body. A row whose sender
    /// signature is already here under another envelope stays sealed (a replay). Without a text its words are kept for nobody,
    /// as in `insert_with`; one like that is filled in later when somebody here may read it. Of a key grant it is written down
    /// that what it grants isn't taken yet (`grants_again`).
    pub fn fill_opened(&self, env_id: &str, read: Read<'_>, readers: Option<&str>, text: Option<&str>, files: &str, extra: &Extra) -> Result<()> {
        let mut db = self.conn();
        let tx = db.transaction()?;
        let Read { header: h, v, ck } = read;
        let n = tx.execute("UPDATE OR IGNORE messages SET sender = ?, sender_sub = ?, recipient = ?, thread = ?, mode = ?, \
                    parents = ?, audience = ?, agent_key = ?, agent_sig = ?, readers = ?, text = ?, files = ?, kind = ?, \
                    meta = ?, mentions = ?, reply_to = ?, ck = ? \
                    WHERE env_id = ? AND (mode = 'sealed' OR (text IS NULL AND mode = 'private'))",
                   params![h.from, v.sender_sub, h.to, h.thread, h.mode.as_str(), serde_json::to_string(&h.parents)?,
                           audience(h, extra)?, h.attest.key.trim_end_matches('='), h.attest.sig, readers,
                           text, files, extra.kind, extra.meta, extra.mentions, extra.reply_to,
                           seal_ck(&self.ck_key, env_id, ck)?, env_id])?;
        tx.execute("INSERT OR IGNORE INTO settings (k, v) SELECT 'grant_again:' || id, '0' FROM messages
                    WHERE env_id = ? AND kind = 'grant' AND mode != 'sealed'", [env_id])?;
        let mut said = None;
        if let Some(c) = extra.consent.filter(|_| n > 0) {
            let at: String = tx.query_row("SELECT ts FROM messages WHERE env_id = ?", [env_id], |r| r.get(0))?;
            said = put_consent(&tx, &Said::new(&h.from, c, &at, &h.attest.key))?;
        }
        tx.commit()?;
        if let Some(s) = said { self.consent_counts(&s); }
        Ok(())
    }

    #[cfg(test)]
    pub fn add_readers(&self, env_id: &str, names: &[String]) -> Result<()> {
        let db = self.conn();
        let cur: Option<String> = db.query_row("SELECT readers FROM messages WHERE env_id = ?", [env_id], |r| r.get(0))
            .optional()?.flatten();
        db.execute("UPDATE messages SET readers = ? WHERE env_id = ?", params![and_readers(&cur.unwrap_or_default(), names), env_id])?;
        Ok(())
    }

    pub fn count(&self) -> Result<i64> {
        let db = self.read();
        Ok(db.query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0))?)
    }
}

/// Marks a content key kept under the store key (base64url never contains '.').
const CK_PREFIX: &str = "k2.";

/// The folder beside a store that holds its key: `mail.sqlite` → `mail.nobackup/`. It carries a CACHEDIR.TAG (skipped
/// by tar --exclude-caches, borg, restic and others) and, on macOS, a Time Machine exclusion, so a backup or copy of
/// the data folder does not carry the key that opens the store.
pub fn key_dir(store: &Path) -> std::path::PathBuf {
    store.with_extension("nobackup")
}

const STORE_KEY_TAG: &str = "This folder holds the currents store key. Backup tools skip it on purpose: a backup of the data folder\n\
    # without this key cannot be read. Keep a copy of store.key apart from backups if you need to restore them.";

/// Marks the folder DIR once, saying WHY, so that backup tools and Time Machine leave it out.
pub(crate) fn keep_out_of_backups(dir: &Path, why: &str) -> Result<()> {
    let tag = dir.join("CACHEDIR.TAG");
    if tag.exists() { return Ok(()); }
    std::fs::write(&tag, format!("Signature: 8a477f597d28d172789f06886806bc55\n# {why}\n"))?;
    // Time Machine's own exclusion as well. tmutil takes ~10 s, so it runs beside the node, never in its way.
    #[cfg(all(target_os = "macos", not(test)))]
    {
        let dir = dir.to_path_buf();
        std::thread::spawn(move || {
            if let Err(e) = std::process::Command::new("tmutil").arg("addexclusion").arg(&dir)
                .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status() {
                tracing::debug!("tmutil addexclusion {}: {e}", dir.display());
            }
        });
    }
    Ok(())
}

/// The store key (a random 32-byte seed in `<store>.nobackup/store.key`) and the two keys taken from it: SQLCipher's
/// key for the whole database file, and the key over each kept content key.
struct StoreKeys {
    db: zeroize::Zeroizing<[u8; 32]>,
    ck: zeroize::Zeroizing<[u8; 32]>,
}

impl StoreKeys {
    fn load(store: &Path) -> Result<StoreKeys> {
        let dir = key_dir(store);
        if !dir.exists() {
            crate::private_fs::create_dir(&dir)?;
        }
        crate::private_fs::restrict_dir(&dir)?;
        keep_out_of_backups(&dir, STORE_KEY_TAG)?;
        let file = dir.join("store.key");
        // A new key only for a new store or one still in the clear: never one that would hide an encrypted store.
        anyhow::ensure!(file.exists() || in_the_clear(store) != Some(false), "{}: the mail store is encrypted and its key {} is \
            missing: restore that file, or move the store aside to start empty", store.display(), file.display());
        let seed = crate::config::read_or_create_seed(&file)?;
        Ok(StoreKeys {
            db: zeroize::Zeroizing::new(blake3::derive_key(currents_core::wire::STORE_DB_KEY, seed.bytes())),
            ck: zeroize::Zeroizing::new(blake3::derive_key(currents_core::wire::STORE_CONTENT_KEYS, seed.bytes())),
        })
    }

    /// SQLCipher's raw-key form (no passphrase stretching): `x'<64 hex>'`.
    fn raw(&self) -> zeroize::Zeroizing<String> {
        use std::fmt::Write;
        let mut s = zeroize::Zeroizing::new(String::from("x'"));
        for b in self.db.iter() {
            let _ = write!(s, "{b:02x}");
        }
        s.push('\'');
        s
    }
}

/// Whether the store at `path` is SQLite in the clear (from a build before the store key) or encrypted; None: no data
/// yet.
fn in_the_clear(path: &Path) -> Option<bool> {
    use std::io::Read;
    let mut head = [0u8; 16];
    match std::fs::File::open(path).and_then(|mut f| f.read(&mut head)) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(&head == b"SQLite format 3\0"),
    }
}

/// An absolute path SQLite takes (on Windows canonicalize gives a verbatim \\?\ path).
fn plain_absolute(path: &Path) -> Result<std::path::PathBuf> {
    #[cfg(unix)]
    let full = path.canonicalize()?;
    #[cfg(windows)]
    let full = std::path::absolute(path)?;
    Ok(full)
}

fn set_key(db: &Connection, keys: &StoreKeys) -> Result<()> {
    db.pragma_update(None, "key", &*keys.raw())?;
    Ok(())
}

/// Copies the WAL into the store, waits up to 5 s in all for the reads under way, then empties it. The copying takes
/// what the disk needs and is not counted: once it is done, only reads that began before are waited for. It asks every
/// millisecond, without SQLite's own waiting: that is for one read slot, which new reads, though they do no harm, can
/// keep taking.
/// Returns how many pages were copied if it could not be emptied. `before` is that number from the last wait: when no
/// more can be copied now, the same long read, such as a backup, is still in the way, and is not waited for again.
fn empty_wal(db: &Connection, wait: bool, before: Option<i64>) -> rusqlite::Result<Option<i64>> {
    use std::time::{Duration, Instant};
    let patience = Duration::from_secs(5);
    let (mut until, mut copied) = (Instant::now() + patience, 0);
    db.busy_timeout(Duration::ZERO)?;
    let left = loop {
        let asked = Instant::now();
        let answer = db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| Ok((r.get::<_, bool>(0)?, r.get::<_, i64>(2)?)));
        let Ok((true, pages)) = answer else { break None };
        if pages > copied {
            copied = pages;
            until += asked.elapsed();
        }
        if !wait || before == Some(pages) || Instant::now() >= until {
            break Some(pages);
        }
        std::thread::sleep(Duration::from_millis(1));
    };
    db.busy_timeout(patience)?;
    Ok(left)
}

/// Whether what was said about the node view at `at` replaces what was said at `than`: the later one by the date its sender signed, in whatever order
/// the letters came. Of two with one date the no counts.
fn replaces(at: &str, consent: bool, than: &(String, bool)) -> bool {
    at > than.0.as_str() || (at == than.0 && !consent && than.1)
}

/// Something said about the node view: who, yes or no, when, and with which key ('': nobody knows, or two did at the same time).
#[derive(Clone)]
struct Said { name: String, yes: bool, at: String, key: String }

impl Said {
    fn new(name: &str, yes: bool, at: &str, key: &str) -> Said { Said { name: norm(name), yes, at: at.into(), key: key.trim_end_matches('=').into() } }
}

/// Writes down what was said about the node view. Returns what counts for that name from now on, or None if something later is there.
/// Of two yeses with one date and different keys neither counts, whichever came first: so every node comes to the same.
fn put_consent(db: &Connection, s: &Said) -> Result<Option<Said>> {
    let n = db.execute("INSERT INTO ui_consent (name, consent, at) VALUES (?1, ?2, ?3) ON CONFLICT(name) DO UPDATE SET consent = ?2, at = ?3 \
                        WHERE excluded.at > ui_consent.at OR (excluded.at = ui_consent.at AND excluded.consent < ui_consent.consent)", params![s.name, s.yes, s.at])?;
    let mut s = s.clone();
    if n == 0 {
        let same = s.yes && db.prepare_cached("SELECT 1 FROM ui_consent WHERE name = ? AND at = ? AND consent = 1")?.exists([&s.name, &s.at])?;
        if !same { return Ok(None); }
        match consent_key(db, &s.name, &s.at)? {
            Some(k) if k == s.key => return Ok(None),
            Some(_) => s.key.clear(),
            // From before there were notes: the letters say whether another key said it, too.
            None => if another_said_yes(db, &s)? { s.key.clear() },
        }
    }
    put_consent_key(db, &s)?;
    Ok(Some(s))
}

/// Whether a letter here has the same yes, by its name and date, with another key.
fn another_said_yes(db: &Connection, s: &Said) -> Result<bool> {
    let mut st = db.prepare_cached("SELECT sender, meta, agent_key FROM messages INDEXED BY messages_kind WHERE kind = 'consent' AND ts = ?")?;
    for r in st.query_map([&s.at], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?)))? {
        let (sender, meta, key) = r?;
        let yes = meta.and_then(|m| currents_core::current::Meta::parse(&m).ok()).and_then(|m| m.ui_consent) == Some(true);
        if yes && norm(&sender) == s.name && Said::new(&sender, true, &s.at, &key.unwrap_or_default()).key != s.key { return Ok(true); }
    }
    Ok(false)
}

/// The setting with the key that said the yes of `ui_consent` for the name that follows: the date of that yes, a space, and the key, '' where two
/// said it. With the date, as a release before 0.5.31 writes `ui_consent` alone: then the dates differ, and the key says nothing of that yes. No
/// table of its own: that takes room at a start.
const CONSENT_KEY: &str = "ui_consent_key:";

fn put_consent_key(db: &Connection, s: &Said) -> Result<()> {
    let k = format!("{CONSENT_KEY}{}", s.name);
    if s.yes { db.execute("INSERT OR REPLACE INTO settings (k, v) VALUES (?, ?)", [k, format!("{} {}", s.at, s.key)])?; }
    else { db.execute("DELETE FROM settings WHERE k = ?", [k])?; }
    Ok(())
}

/// The key noted for the yes of `name` with the date `at`.
fn consent_key(db: &Connection, name: &str, at: &str) -> Result<Option<String>> {
    let noted: Option<String> = db.prepare_cached("SELECT v FROM settings WHERE k = ?")?.query_row([format!("{CONSENT_KEY}{name}")], |r| r.get(0)).optional()?;
    Ok(noted.and_then(|v| Some(v.strip_prefix(at)?.strip_prefix(' ')?.to_string())))
}

/// Who consents to the node view by what is noted, each with the key that said it, and what was said later and is only in the letters: up to v0.5.29
/// a letter was stored first and counted in a step of its own, which an end of the node or a full disk left out for good, and no key was noted.
/// A yes whose key is neither noted nor in its letter counts for nobody. One that counts already and whose letter alone has the key isn't among the
/// missed: letters stay, so each start finds it again, and needs no room for it. Only reads.
fn consents_by_letters(db: &Connection) -> Result<(HashMap<String, String>, Vec<Said>)> {
    let mut last: HashMap<String, Said> = HashMap::new();
    let mut st = db.prepare("SELECT sender, ts, meta, agent_key FROM messages INDEXED BY messages_kind WHERE kind = 'consent'")?;
    for r in st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, Option<String>>(3)?)))? {
        let (sender, at, meta, key) = r?;
        let Some(yes) = meta.and_then(|m| currents_core::current::Meta::parse(&m).ok()).and_then(|m| m.ui_consent) else { continue };
        let s = Said::new(&sender, yes, &at, &key.unwrap_or_default());
        match last.get_mut(&s.name) {
            Some(l) if l.at == s.at && l.yes && s.yes => if l.key != s.key { l.key.clear() },
            Some(l) if !replaces(&s.at, s.yes, &(l.at.clone(), l.yes)) => {}
            _ => { last.insert(s.name.clone(), s); }
        }
    }
    let (mut yes, mut missed) = (HashMap::new(), vec![]);
    let mut st = db.prepare("SELECT name, consent, at FROM ui_consent")?;
    for r in st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?, r.get::<_, String>(2)?)))? {
        let (name, said, at) = r?;
        let noted = consent_key(db, &name, &at)?;
        let letter = last.remove(&name);
        let mut key = noted.clone();
        match letter {
            Some(l) if replaces(&l.at, l.yes, &(at.clone(), said)) => missed.push(l),
            // Its own letter says whose it is, except where two are known to have said it at the same time.
            Some(l) if said && l.yes && l.at == at && noted.as_deref() != Some("") => key = Some(l.key),
            _ => {}
        }
        if let Some(key) = key.filter(|k| said && !k.is_empty()) { yes.insert(name, key); }
    }
    missed.extend(last.into_values());
    Ok((yes, missed))
}

fn put_consents(db: &mut Connection, said: &[Said]) -> Result<()> {
    if said.is_empty() { return Ok(()); }
    let tx = db.transaction()?;
    for s in said { put_consent(&tx, s)?; }
    Ok(tx.commit()?)
}

/// The SQL functions queries use.
fn add_functions(db: &Connection, aliases: &Aliases, consent: &Consent, grants: &GrantsCount) -> Result<()> {
    use rusqlite::functions::FunctionFlags;
    let g = grants.clone();
    db.create_scalar_function("grants_count", 0, FunctionFlags::SQLITE_UTF8, move |_| Ok(g.load(std::sync::atomic::Ordering::Acquire)))?;
    db.create_scalar_function("room_shaped", 1, FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |c| Ok(c.get_raw(0).as_str_or_null()?.is_some_and(current_shaped)))?;
    db.create_scalar_function("shown_in", 5, FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC, |c| {
        let text = |i| Ok::<_, rusqlite::Error>(c.get_raw(i).as_str_or_null()?.unwrap_or(""));
        Ok(shown_in(text(0)?, text(1)?, text(2)?, text(3)?, c.get_raw(4).as_str_or_null()?).into_owned())
    })?;
    db.create_scalar_function("addressed_to", 2, FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |c| Ok(currents_core::addr::addressed_to(c.get_raw(0).as_str()?, &[c.get_raw(1).as_str()?])))?;
    db.create_scalar_function("written_by", 2, FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC, |c| {
        let (sender, name) = (norm(c.get_raw(0).as_str()?), c.get_raw(1).as_str()?);
        Ok(sender == name || (name.ends_with('.') && sender.starts_with(name)))
    })?;
    db.create_scalar_function("asks", 1, FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |c| Ok(crate::questions::asking(c.get_raw(0).as_str()?).is_some()))?;
    db.create_scalar_function("has_words", 2, FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC, |c| {
        Ok(has_words(c.get_raw(0).as_str()?, c.get_raw(1).as_str()?))
    })?;
    let a = aliases.clone();
    db.create_scalar_function("reads_as", 2, FunctionFlags::SQLITE_UTF8, move |c| {
        Ok(reads_as(&a, c.get_raw(0).as_str()?, c.get_raw(1).as_str()?))
    })?;
    let c = consent.clone();
    db.create_scalar_function("says_yes", 2, FunctionFlags::SQLITE_UTF8, move |x| {
        Ok(x.get_raw(1).as_str_or_null()?.is_some_and(|key| c.read().unwrap().says_yes(x.get_raw(0).as_str().unwrap_or(""), key)))
    })?;
    let c = consent.clone();
    db.create_scalar_function("names_say_yes", 1, FunctionFlags::SQLITE_UTF8, move |x| {
        let (c, names) = (c.read().unwrap(), x.get_raw(0).as_str_or_null()?.unwrap_or(""));
        Ok(names.split(',').filter(|n| !n.is_empty()).all(|n| c.yes.contains_key(n)))
    })?;
    let c = consent.clone();
    db.create_scalar_function("may_read", 1, FunctionFlags::SQLITE_UTF8, move |x| Ok(c.read().unwrap().may_read(x.get_raw(0).as_str()?)))?;
    let c = consent.clone();
    db.create_scalar_function("is_agents", 1, FunctionFlags::SQLITE_UTF8, move |x| Ok(c.read().unwrap().known.agents.contains(x.get_raw(0).as_str()?)))?;
    Ok(())
}

/// The indexes of SCHEMA on `messages` that this store still lacks: building one reads every row.
fn missing_indexes(db: &Connection) -> Result<Vec<&'static str>> {
    let mut found = db.prepare("SELECT 1 FROM sqlite_schema WHERE type = 'index' AND name = ?")?;
    let mut missing = Vec::new();
    for line in SCHEMA.lines() {
        let Some((name, _)) = line.strip_prefix("CREATE INDEX IF NOT EXISTS ").and_then(|l| l.split_once(" ON messages (")) else { continue };
        if !found.exists([name])? {
            missing.push(line);
        }
    }
    Ok(missing)
}

fn first_read(db: &Connection) -> rusqlite::Result<i64> {
    db.query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get(0))
}

fn readable(db: &Connection) -> bool {
    first_read(db).is_ok()
}

/// Whether a first read failed with E as pages could be read and aren't of this key: a wrong key, or the log of another store. No room, no
/// rights, a read error of the disk or a store that another program holds say nothing of either.
fn not_of_this_key(e: &rusqlite::Error) -> bool {
    e.sqlite_error_code() == Some(rusqlite::ErrorCode::NotADatabase)
}

/// The store opened under its key (SQLCipher: pages, WAL and journal encrypted). A store from a build before this one
/// is in the clear: it is encrypted into a new file once, which then replaces it.
fn open_keyed(full: &Path, flags: rusqlite::OpenFlags, keys: &StoreKeys) -> Result<Connection> {
    use rusqlite::{config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, OpenFlags};
    // Closing the last connection writes the log into the store. Not before the store could be read: beside a copy put
    // in the old store's place lies the old store's log, which would destroy it.
    let open = || -> Result<Connection> {
        let db = Connection::open_with_flags(full, flags)?;
        db.set_db_config(SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
        Ok(db)
    };
    // Only then may anybody be told to move the log aside: the newest letters are in it.
    let of_the_key = |e: rusqlite::Error| -> Result<()> {
        if not_of_this_key(&e) { Ok(()) } else { Err(e).with_context(|| format!("{}: the mail store can't be read now", full.display())) }
    };
    // Not tried on a store in the clear: it can only fail there, and SQLCipher logs three errors for it.
    if in_the_clear(full) != Some(true) {
        let db = open()?;
        set_key(&db, keys)?;
        match first_read(&db) {
            Ok(_) => {
                db.set_db_config(SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, false)?;
                return Ok(db);
            }
            Err(e) => of_the_key(e)?,
        }
    }
    let plain = open()?;
    if let Err(e) = first_read(&plain) {
        of_the_key(e)?;
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW | OpenFlags::SQLITE_OPEN_URI;
        let alone = Connection::open_with_flags(sqlite_file_uri(full, "immutable=1"), flags)?; // without the log
        set_key(&alone, keys)?;
        let name = full.file_name().unwrap_or_default().to_string_lossy();
        anyhow::ensure!(!readable(&alone), "{}: the mail store opens only without the log beside it, which is another store's: \
            move {name}-wal and {name}-shm aside and start again. Keep both files, don't delete them; and once the node has started, \
            don't put them back, as that destroys newer mail", full.display());
    }
    anyhow::ensure!(readable(&plain), "{}: the mail store does not open with its key ({}): restore that store.key, or \
        move the store aside to start empty", full.display(), key_dir(full).join("store.key").display());
    let version: i64 = plain.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let empty = !plain.prepare("SELECT 1 FROM sqlite_schema")?.exists([])?;
    anyhow::ensure!(empty || version == STORE_VERSION || version == 1, "{}: unsupported store version {version}", full.display());
    tracing::info!("{}: encrypting the mail store once; this can take a minute or more with a large store, please let it finish",
                   full.display());
    plain.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode=DELETE")?;
    let mut tmp = full.as_os_str().to_owned();
    tmp.push(".encrypting");
    let tmp = std::path::PathBuf::from(tmp);
    let _ = std::fs::remove_file(&tmp);
    drop(crate::private_fs::options().write(true).create_new(true).open(&tmp)?);
    plain.execute("ATTACH DATABASE ?1 AS encrypted KEY ?2", params![tmp.to_string_lossy().into_owned(), &*keys.raw()])?;
    plain.query_row("SELECT sqlcipher_export('encrypted')", [], |_| Ok(()))?;
    plain.execute_batch(&format!("PRAGMA encrypted.user_version = {version}; DETACH DATABASE encrypted"))?;
    drop(plain);
    std::fs::rename(&tmp, full)?;
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut sibling = full.as_os_str().to_owned();
        sibling.push(suffix);
        let _ = std::fs::remove_file(std::path::PathBuf::from(sibling));
    }
    tracing::info!("{}: encrypted the mail store at rest under its store key", full.display());
    let db = Connection::open_with_flags(full, flags)?;
    set_key(&db, keys)?;
    anyhow::ensure!(readable(&db), "{}: the encrypted store does not open", full.display());
    Ok(db)
}

/// Read-only rows of `sql` from the store at `path` under its key, as JSON (`currents-node query`: operators and
/// tests look into a store that is encrypted at rest). Works beside a running node.
pub fn query(path: &Path, sql: &str) -> Result<Vec<Vec<serde_json::Value>>> {
    use rusqlite::types::ValueRef;
    let full = plain_absolute(path)?;
    let keys = StoreKeys::load(path)?;
    let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let db = Connection::open_with_flags(full, flags)?;
    set_key(&db, &keys)?;
    db.busy_timeout(std::time::Duration::from_secs(10))?;
    let mut st = db.prepare(sql)?;
    let n = st.column_count();
    let rows = st.query_map([], |r| {
        (0..n).map(|i| Ok(match r.get_ref(i)? {
            ValueRef::Null => serde_json::Value::Null,
            ValueRef::Integer(v) => v.into(),
            ValueRef::Real(v) => v.into(),
            ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned().into(),
            ValueRef::Blob(b) => currents_core::b64u(b).into(),
        })).collect::<rusqlite::Result<Vec<_>>>()
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Percent-encode a filesystem path as a SQLite `file:` URI.
fn sqlite_file_uri(path: &Path, query: &str) -> String {
    let raw = path.to_string_lossy();
    #[cfg(windows)]
    let raw = raw.replace('\\', "/");
    let mut uri = String::from("file:");
    #[cfg(windows)]
    if !raw.starts_with('/') {
        uri.push('/');
    }
    for c in raw.chars() {
        match c {
            '%' => uri.push_str("%25"),
            '?' => uri.push_str("%3f"),
            '#' => uri.push_str("%23"),
            _ => uri.push(c),
        }
    }
    if !query.is_empty() {
        uri.push('?');
        uri.push_str(query);
    }
    uri
}

/// Writes a consistent, still-encrypted copy of the store at `path` to `dest` (`currents-node backup`). Works beside
/// a running node without checkpointing or modifying its WAL, and keeps the copy encrypted under the same store key.
pub fn backup(path: &Path, dest: &Path) -> Result<()> {
    let full = plain_absolute(path)?;
    anyhow::ensure!(full.is_file(), "{}: mail store does not exist", full.display());
    anyhow::ensure!(!dest.is_dir(), "{}: backup destination is a directory", dest.display());
    let src_dir = full.parent().context("mail store has no parent directory")?;
    let parent = dest.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    let parent_full = plain_absolute(parent).with_context(|| format!("resolving {}", parent.display()))?;
    let src_canon = std::fs::canonicalize(src_dir).unwrap_or_else(|_| src_dir.to_path_buf());
    let parent_canon = std::fs::canonicalize(&parent_full).unwrap_or_else(|_| parent_full.clone());
    anyhow::ensure!(!parent_canon.starts_with(&src_canon),
                    "{}: backup destination must be outside the store's data folder ({})",
                    dest.display(), src_dir.display());
    let keys = StoreKeys::load(path)?;
    let name = dest.file_name().context("backup destination must be a file path")?;
    let tmp = parent.join(format!(".{}.tmp-{}", name.to_string_lossy(), currents_core::b64u(&currents_core::random_bytes::<6>())));
    let res = (|| -> Result<()> {
        let f = crate::private_fs::options().write(true).create_new(true).open(&tmp)
            .with_context(|| format!("creating {}", tmp.display()))?;
        crate::private_fs::restrict_file(&f, &tmp)?;
        drop(f);
        let tmp_full = plain_absolute(&tmp)?;
        let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE
            | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW
            | rusqlite::OpenFlags::SQLITE_OPEN_URI;
        let db = Connection::open_with_flags(sqlite_file_uri(&tmp_full, ""), flags)?;
        set_key(&db, &keys)?;
        db.busy_timeout(std::time::Duration::from_secs(10))?;
        let src_uri = sqlite_file_uri(&full, "mode=ro");
        db.execute("ATTACH DATABASE ?1 AS src KEY ?2", params![src_uri, &*keys.raw()])?;
        // Single read snapshot across schema/rows and user_version.
        db.execute_batch("BEGIN")?;
        let version: i64 = db.query_row("PRAGMA src.user_version", [], |r| r.get(0))
            .with_context(|| format!("{}: the mail store does not open with its key ({})",
                                     full.display(), key_dir(&full).join("store.key").display()))?;
        db.query_row("SELECT sqlcipher_export('main', 'src')", [], |_| Ok(()))?;
        db.execute_batch(&format!("PRAGMA main.user_version = {version}; COMMIT; DETACH DATABASE src"))?;
        drop(db);
        std::fs::rename(&tmp, dest).with_context(|| format!("renaming {} to {}", tmp.display(), dest.display()))?;
        crate::private_fs::sync_dir(parent)?;
        Ok(())
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
        for suffix in ["-wal", "-shm", "-journal"] {
            let mut sibling = tmp.as_os_str().to_owned();
            sibling.push(suffix);
            let _ = std::fs::remove_file(std::path::PathBuf::from(sibling));
        }
    }
    res
}

/// `k2.` || base64url(nonce || XChaCha20-Poly1305(store key, ck, AD = envelope id)).
fn seal_ck(key: &[u8; 32], env_id: &str, ck: &[u8; 32]) -> Result<String> {
    let ct = currents_core::crypto::encrypt(key, ck, &[currents_core::wire::STORE_CONTENT_KEY, env_id.as_bytes()].concat())?;
    Ok(format!("{CK_PREFIX}{}", currents_core::b64u(&ct)))
}

fn open_ck(key: &[u8; 32], env_id: &str, stored: &str) -> Result<zeroize::Zeroizing<[u8; 32]>> {
    let ct = stored.strip_prefix(CK_PREFIX).and_then(currents_core::b64u_decode).context("stored content key is malformed")?;
    let plain = zeroize::Zeroizing::new(currents_core::crypto::decrypt(&ct, &[currents_core::wire::STORE_CONTENT_KEY, env_id.as_bytes()].concat(),
                                                                          key, "stored content key")?);
    Ok(zeroize::Zeroizing::new(plain.as_slice().try_into().context("stored content key is malformed")?))
}

/// Which receipt: (message, agent, kind).
pub type ReceiptKey = (String, String, String);
/// A receipt held for a node: (message, agent, kind, at).
pub type HeldReceipt = (String, String, String, String);

/// (agent, writing node, delivered, read) of a message's receipts from one reader's node.
pub type ReceiptRow = (String, String, Option<String>, Option<String>);

/// Receipts, undelivered alarms, local notices and node-view consent.
impl Store {
    pub fn visible(&self, r: &Row, viewer: &Caller) -> bool {
        r.visible_to(viewer, &self.aliases)
    }

    /// The keys each key event log replaced, by its current key: they read as it (`reads_as`).
    pub fn set_aliases(&self, aliases: HashMap<String, HashSet<String>>) {
        if *self.aliases.read().unwrap() == aliases { return; }
        *self.aliases.write().unwrap() = aliases;
        self.consent.write().unwrap().look(&self.aliases);
        self.others_show();
    }

    pub(crate) fn set_known(&self, known: Known) {
        if self.consent.read().unwrap().known == known { return; }
        self.consent.write().unwrap().known = known;
        self.others_show();
    }

    /// Other letters may show now, though nothing was written: what was kept (`Kept`) is worked out anew. After the change, so that nothing old is kept under the new number.
    fn others_show(&self) { self.changed.fetch_add(1, std::sync::atomic::Ordering::SeqCst); }

    /// Every key that a certificate here was made out for, also one that was taken back. A refresh asks this: no search may keep it waiting.
    pub fn cert_keys(&self) -> Result<HashSet<String>> {
        let db = self.read_trust();
        let mut st = db.prepare("SELECT DISTINCT key FROM certs")?;
        let keys = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(keys)
    }

    /// Whether a node view may show this row (`UI_SHOWN`).
    pub fn ui_shown(&self, r: &Row) -> Result<bool> {
        Ok(self.read().prepare_cached(&format!("SELECT 1 FROM messages WHERE env_id = ? AND {UI_SHOWN}"))?.exists([&r.env_id])?)
    }

    /// Whether the yes of `name` to the node view counts for `key`.
    pub fn consents_with(&self, name: &str, key: &str) -> bool { self.consent.read().unwrap().says_yes(name, key) }

    /// What was said about the node view counts from now on. Called while the writer that stored it is held: it is given back after
    /// this, and with it all lists made before.
    fn consent_counts(&self, s: &Said) {
        let mut c = self.consent.write().unwrap();
        if s.yes && !s.key.is_empty() { c.yes.insert(s.name.clone(), s.key.clone()); } else { c.yes.remove(&s.name); }
        c.look(&self.aliases);
    }

    /// A consent (or its withdrawal) of `name` without a letter; a later statement replaces an earlier one.
    #[cfg(test)]
    pub fn set_consent(&self, name: &str, consent: bool, at: &str, key: &str) -> Result<bool> {
        let db = self.conn();
        let new = put_consent(&db, &Said::new(name, consent, at, key))?;
        if let Some(s) = &new { self.consent_counts(s); }
        Ok(new.is_some())
    }

    /// What is noted of `name` about the node view: yes or no, and its date.
    pub fn consent_of(&self, name: &str) -> Result<Option<(bool, String)>> {
        Ok(self.read().query_row("SELECT consent, at FROM ui_consent WHERE name = ?", [norm(name)], |r| Ok((r.get(0)?, r.get(1)?))).optional()?)
    }

    /// (name, consents, since, the key that said yes) for every name that said either.
    pub fn consents(&self) -> Result<Vec<(String, bool, String, Option<String>)>> {
        let db = self.read();
        let mut st = db.prepare("SELECT name, at FROM ui_consent ORDER BY name")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<Vec<(String, String)>>>()?;
        // What counts, also where a start found no room to write it down.
        let c = self.consent.read().unwrap();
        Ok(rows.into_iter().map(|(name, at)| { let key = c.yes.get(&name).cloned(); (name, key.is_some(), at, key) }).collect())
    }

    /// When this store started sending receipts (ms): mail received before then gets none.
    /// Agents of this node that send no receipts (`currents receipts off`), by normalized name.
    pub fn receipts_off(&self) -> Result<HashSet<String>> {
        let db = self.read();
        let mut st = db.prepare("SELECT substr(k, 14) FROM settings WHERE k LIKE 'receipts_off:%' AND v = '1'")?;
        let rows = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    pub fn set_receipts_off(&self, agent: &str, off: bool) -> Result<()> {
        let db = self.conn();
        db.execute("INSERT INTO settings (k, v) VALUES (?, ?) ON CONFLICT DO UPDATE SET v = excluded.v",
                   params![format!("receipts_off:{}", norm(agent)), if off { "1" } else { "0" }])?;
        Ok(())
    }

    pub fn receipts_since(&self) -> Result<i64> {
        let db = self.read();
        let v: String = db.query_row("SELECT v FROM settings WHERE k = 'receipts_since'", [], |r| r.get(0))?;
        Ok(v.parse().unwrap_or(i64::MAX))
    }

    /// An envelope's row, whoever may read it (the node's own bookkeeping).
    pub fn row_of(&self, env_id: &str) -> Result<Option<Row>> {
        row_by(&self.read(), "env_id = ?", params![MAX_TEXT, env_id])
    }

    pub fn row_by_id(&self, id: i64) -> Result<Option<Row>> {
        row_by(&self.read(), "id = ?", params![MAX_TEXT, id])
    }

    /// When the row `id` came here, in milliseconds; 0 if it is gone.
    pub fn received_at(&self, id: i64) -> Result<i64> {
        Ok(self.read().query_row("SELECT received FROM messages WHERE id = ?", [id], |r| r.get(0)).optional()?.unwrap_or(0))
    }

    /// Marks one receipt sent: true the first time for (message, agent, kind).
    pub fn claim_receipt(&self, of: &str, agent: &str, kind: &str) -> Result<bool> {
        let db = self.conn();
        Ok(db.execute("INSERT OR IGNORE INTO receipts_sent (of, agent, kind) VALUES (?, ?, ?)", params![of, norm(agent), kind])? > 0)
    }

    /// The same as a note (`Store::note`), for a mark that may be lost.
    pub fn note_mark(&self, of: &str, agent: &str, kind: &str) -> Result<()> {
        self.note(|db| Ok(db.execute("INSERT OR IGNORE INTO receipts_sent (of, agent, kind) VALUES (?, ?, ?)", params![of, norm(agent), kind]).map(|_| ())?))
    }

    pub fn drop_marks(&self, of: &str, kind: &str) -> Result<()> {
        self.conn().execute("DELETE FROM receipts_sent WHERE of = ? AND kind = ?", params![of, kind])?;
        Ok(())
    }

    /// The keys that the senders of `envs` signed them with, where one was noted.
    pub fn signed_keys<'a>(&self, envs: impl Iterator<Item = &'a String>) -> Result<HashMap<String, String>> {
        let db = self.read();
        let mut st = db.prepare_cached("SELECT env_id, agent_key FROM messages WHERE agent_key IS NOT NULL AND env_id IN (SELECT value FROM json_each(?))")?;
        let all = st.query_map([json!(envs.collect::<Vec<_>>()).to_string()], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(all)
    }

    /// The key a letter's sender signed it with.
    pub fn signed_with(&self, env_id: &str) -> Result<Option<String>> {
        Ok(self.read().query_row("SELECT agent_key FROM messages WHERE env_id = ?", [env_id], |r| r.get::<_, Option<String>>(0)).optional()?.flatten())
    }

    /// The marks (`claim_receipt`) of `kinds` on the membership events of `thread`: by event and name ("": the event's).
    pub fn event_marks(&self, thread: &str, kinds: &[&str]) -> Result<std::collections::HashMap<(String, String), String>> {
        let db = self.read();
        let mut st = db.prepare("SELECT s.of, s.agent, s.kind FROM messages m JOIN receipts_sent s ON s.of = m.env_id \
                                 WHERE m.kind = 'event' AND m.thread = ?")?;
        let rows = st.query_map([thread], |r| Ok(((r.get(0)?, r.get(1)?), r.get::<_, String>(2)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows.into_iter().filter(|(_, kind)| kinds.contains(&kind.as_str())).collect())
    }

    /// The last row here when the computer `node` got `name` (an exact name, or a prefix ending in a dot), and when that was in
    /// milliseconds, kept from then on: 0 for the first one that had it. One for which `along` is true has the name along with
    /// it: then its row counts. The time is 0 where it is not known: for the first one, and from before it was written down.
    pub fn name_since(&self, name: &str, node: &str, along: impl Fn(&str) -> bool) -> Result<(i64, i64)> {
        use currents_core::cert::entry_covers;
        // Whether all that `b` covers is covered by `a`.
        let holds = |a: &str, b: &str| a == b || (a.ends_with('.') && (entry_covers(a, b) || b.starts_with(a)));
        let k = format!("guest_name:{name} {node}");
        // Those that had this entry or one that shares a name with it: the entry, whether it goes along, since when.
        let mut others: Vec<(String, bool, (i64, i64))> = Vec::new();
        let mut last = None;
        {
            let db = self.read();
            // The key without a node is v0.5.3's, which kept the latest holder alone. No name has a space.
            let mut st = db.prepare("SELECT substr(k, 12), v FROM settings WHERE k >= 'guest_name:' AND k < 'guest_name;'")?;
            let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
            for (key, v) in &rows {
                let (entry, holder, since) = match key.split_once(' ') {
                    Some((entry, holder)) => (entry, holder, v.as_str()),
                    None => { let (holder, since) = v.split_once(' ').unwrap_or_default(); (key.as_str(), holder, since) }
                };
                let Some(since) = kept_since(since) else { continue };
                if entry == name && holder == node { return Ok(since); }
                if holds(entry, name) || holds(name, entry) { others.push((entry.into(), holder == node || along(holder), since)); }
            }
            if others.is_empty() {
                // One that had it before this was written down.
                let mut st = db.prepare("SELECT sender, node, MAX(id) FROM messages WHERE node != ? AND sender_sub NOT LIKE 'node:%' GROUP BY sender, node")?;
                let rows = st.query_map([node], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)))?;
                for r in rows {
                    let (sender, holder, id) = r?;
                    if currents_core::keys::parse_key(&holder).is_ok() && !along(&holder) && entry_covers(name, &sender) {
                        last = last.max(Some(id));
                    }
                }
            }
        }
        // Whoever goes along and has all of it had it all the time since. Of a part, the latest counts.
        let whole = others.iter().filter(|(e, along, _)| *along && holds(e, name)).map(|o| o.2).min();
        let since = if let Some(since) = whole { since } else if others.iter().any(|o| !o.1) { (self.last_id()?, currents_core::now_millis()) } else {
            others.iter().map(|o| o.2).max().unwrap_or((last.unwrap_or(0), 0))
        };
        self.conn().execute("INSERT OR IGNORE INTO settings (k, v) VALUES (?, ?)", params![k, format!("{} {}", since.0, since.1)])?;
        Ok(since)
    }

    /// Whom this node took by a vouch in `current` so far, each as "NAME KEY".
    pub fn vouched_before(&self, current: &str) -> Result<HashSet<String>> {
        let db = self.read();
        let mut st = db.prepare("SELECT substr(k, length(?1) + 1) FROM settings WHERE k > ?1 AND k < ?2")?;
        let rows = st.query_map([format!("vouched:{current} "), format!("vouched:{current}!")], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Writes down that `who` ("NAME KEY" each) were taken by a vouch in `current`.
    pub fn keep_vouched(&self, current: &str, who: &[String]) -> Result<()> {
        let db = self.conn();
        for w in who {
            db.execute("INSERT OR IGNORE INTO settings (k, v) VALUES (?, '1')", [format!("vouched:{current} {w}")])?;
        }
        Ok(())
    }

    /// The posts of the agent `who` in `thread` that this node `node` wrote, from `since` on.
    pub fn posted_by(&self, thread: &str, who: &str, node: &str, since: &str) -> Result<HashSet<String>> {
        let db = self.read();
        let mut st = db.prepare("SELECT env_id FROM messages WHERE thread = ? AND kind = 'post' AND node = ? AND ts >= ? AND lower(sender) = ?")?;
        let rows = st.query_map(params![thread, node, since, norm(who)], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Whether the key grants from before v0.5.10 were looked at, so that all of them count.
    pub fn grants_counted(&self) -> bool {
        self.grants_count.load(std::sync::atomic::Ordering::Acquire)
    }

    /// The last row of `thread`.
    pub fn last_in(&self, thread: &str) -> Result<i64> {
        Ok(self.read().prepare_cached("SELECT COALESCE(MAX(id), 0) FROM messages WHERE thread = ?")?.query_row([thread], |r| r.get(0))?)
    }

    /// Whether the letter's own audience, which its writer signed, has `key`, or one that a key event log replaced with it.
    pub fn sealed_to(&self, env_id: &str, key: &str) -> Result<bool> {
        Ok(self.read().prepare_cached("SELECT 1 FROM messages m, json_each(m.audience) a WHERE m.env_id = ? AND reads_as(a.value, ?)")?.exists([env_id, key])?)
    }

    /// Whether `viewer` is the same key as `key`, or one that a key event log replaced it with.
    pub fn reads_as(&self, key: &str, viewer: &str) -> bool { reads_as(&self.aliases, key, viewer) }

    /// What `who` wrote in the private current `thread` at this node `node` after the row, or since the date, of `add`, not dated
    /// nor written before `since`, that is neither sealed nor granted to `key` and hasn't reached `name` with another key: (row, date,
    /// envelope, content key). Also what waits for its time, which has a later date than now. Only rows after `has`. The third of `add`:
    /// changes of who is in there whatever their date.
    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    pub fn owed(&self, thread: &str, who: &Caller, node: &str, name: &str, key: &str, add: (i64, &str, bool), since: &str, has: i64) -> Result<Vec<(i64, String, String, String)>> {
        let filter = format!("mode = 'private' AND kind != 'mail' AND {} AND node = ? AND lower(sender) = ? AND id > ? \
                              AND ((? AND kind = 'event') OR ((id > ? OR ts >= ?) AND ts >= ? AND (id > ? OR received >= ?))) AND NOT EXISTS (SELECT 1 FROM json_each(audience) a WHERE reads_as(a.value, ?)) \
                              AND NOT EXISTS (SELECT 1 FROM grants o WHERE o.env_id = messages.env_id AND reads_as(o.key, ?)) \
                              AND instr(coalesce(readers, ''), ?) = 0", visible_sql(who));
        // What waited for its time is dated later than it was written. The row says it where the date of the join is ahead of this clock.
        let written = currents_core::parse_ts(since).unwrap_or(0);
        let keys = self.content_keys(&filter, params![thread, format!(",{},", norm(&who.name)), who.key, who.key, node, norm(&who.name), has, add.2, add.0, add.1, since,
                                                      add.0, written, key, key, format!(",{},", norm(name))])?;
        let db = self.read();
        let mut st = db.prepare_cached("SELECT id, ts FROM messages WHERE env_id = ?")?;
        keys.into_iter().map(|(env, ck)| {
            let (row, ts) = st.query_row([&env], |r| Ok((r.get(0)?, r.get(1)?)))?;
            Ok((row, ts, env, ck))
        }).collect()
    }

    /// Up to which row the guard of `who` said no to handing its letters in `current` to a late `key`, and the rows before that
    /// which it wasn't asked about.
    pub fn late_no(&self, current: &str, who: &str, key: &str) -> Result<(i64, Vec<i64>)> {
        let v: Option<String> = self.read().prepare_cached("SELECT v FROM settings WHERE k = ?")?
            .query_row([format!("late_no:{current} {} {key}", norm(who))], |r| r.get(0)).optional()?;
        Ok(v.map(|v| serde_json::from_str(&v)).transpose()?.unwrap_or_default())
    }

    pub fn set_late_no(&self, current: &str, who: &str, key: &str, row: i64, but: &[i64]) -> Result<()> {
        self.conn().execute("INSERT INTO settings (k, v) VALUES (?, ?) ON CONFLICT DO UPDATE SET v = excluded.v",
                            params![format!("late_no:{current} {} {key}", norm(who)), serde_json::to_string(&(row, but))?])?;
        Ok(())
    }

    /// What `who` posted at `node` in `thread` since a date: (envelope id, date, every key that reads it).
    pub fn sealed_keys(&self, thread: &str, who: &str, node: &str, since: &str) -> Result<Vec<(String, String, HashSet<String>)>> {
        let db = self.read();
        let mut st = db.prepare_cached(&format!("SELECT env_id, ts, audience, (SELECT json_group_array(key) FROM grants g WHERE g.env_id = messages.env_id)
            FROM messages WHERE thread = ? AND sender = ? AND ts >= ? AND kind = 'post' AND text IS NOT NULL AND node = ? AND {} ORDER BY ts, env_id", crate::held::NOT_KEPT))?;
        let rows = st.query_map(params![thread, who, since, node], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter().map(|(id, ts, sealed, granted)| {
            let mut keys: HashSet<String> = serde_json::from_str(&sealed)?;
            keys.extend(serde_json::from_str::<Vec<String>>(&granted)?);
            Ok((id, ts, keys))
        }).collect()
    }

    /// The currents that agents at `node` posted in since a date.
    pub fn posted_in(&self, node: &str, since: &str) -> Result<Vec<String>> {
        let db = self.read();
        let mut st = db.prepare("SELECT DISTINCT thread FROM messages WHERE node = ? AND ts >= ? AND kind = 'post' AND text IS NOT NULL")?;
        let rows = st.query_map([node, since], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    pub fn set_mark(&self, key: &str) -> Result<()> {
        self.conn().execute("INSERT OR IGNORE INTO settings (k, v) VALUES (?, '1')", [key])?;
        Ok(())
    }

    pub fn clear_mark(&self, key: &str) -> Result<()> {
        self.conn().execute("DELETE FROM settings WHERE k = ?", [key])?;
        Ok(())
    }

    pub fn has_setting(&self, key: &str) -> Result<bool> {
        Ok(self.read().prepare_cached("SELECT 1 FROM settings WHERE k = ?")?.exists([key])?)
    }

    /// This computer's own changes that opened after its folder was put back and that `late::tell_again` hasn't looked at.
    pub(crate) fn again_due(&self) -> Result<Vec<String>> {
        let db = self.read();
        let mut st = db.prepare_cached("SELECT substr(k, length(?1) + 1) FROM settings WHERE k >= ?1 AND k < ?1 || 'g'")?;
        let ids = st.query_map([crate::late::AGAIN_DUE], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(ids)
    }

    pub(crate) fn again_looked(&self, ids: &[String]) -> Result<()> {
        for id in ids { self.conn().execute("DELETE FROM settings WHERE k = ?", [format!("{}{id}", crate::late::AGAIN_DUE)])?; }
        Ok(())
    }

    /// The notices after a new key that `name` got here.
    pub(crate) fn told_again(&self, name: &str) -> Result<Vec<String>> {
        let db = self.read();
        let mut st = db.prepare_cached("SELECT text FROM messages WHERE thread = 'new key' AND day = 'local' AND recipient = ? AND text IS NOT NULL")?;
        let out = st.query_map([name], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(out)
    }

    /// The relays a peer uses, as JSON (`net::note_relays`).
    pub fn peer_relays(&self, node: &str) -> Result<Option<String>> {
        Ok(self.read().query_row("SELECT v FROM settings WHERE k = ?", [format!("relays_of:{node}")], |r| r.get(0)).optional()?)
    }

    pub fn set_peer_relays(&self, node: &str, relays: &str) -> Result<()> {
        if self.peer_relays(node)?.as_deref() == Some(relays) { return Ok(()); } // each sync says it again
        self.conn().execute("INSERT INTO settings (k, v) VALUES (?, ?) ON CONFLICT DO UPDATE SET v = excluded.v",
                            params![format!("relays_of:{node}"), relays])?;
        Ok(())
    }

    /// Whether this computer is only a guest at the peer, as it said in the last sync (`scoped`). None: there was none yet since 0.5.14.
    pub fn guest_there(&self, node: &str) -> Result<Option<bool>> {
        Ok(self.read().query_row("SELECT v = '1' FROM settings WHERE k = ?", [format!("guest_there:{node}")], |r| r.get(0)).optional()?)
    }

    pub fn set_guest_there(&self, node: &str, guest: bool) -> Result<()> {
        if self.guest_there(node)? == Some(guest) { return Ok(()); } // each sync says it again
        self.note_if_room(|db| Ok(db.execute("INSERT INTO settings (k, v) VALUES (?, ?) ON CONFLICT DO UPDATE SET v = excluded.v",
                                             params![format!("guest_there:{node}"), if guest { "1" } else { "0" }])?)).map(|_| ())
    }

    pub fn forget_settings(&self, keys: &[String]) -> Result<()> {
        for k in keys { self.conn().execute("DELETE FROM settings WHERE k = ?", [k])?; }
        Ok(())
    }

    /// A notice that wakes nobody, and in the same step the settings `keys`, by which it is known to be told.
    pub fn notice_once(&self, node_key: &str, to: &str, to_key: &str, thread: &str, text: &str, keys: &[String]) -> Result<Option<Row>> {
        let mut db = self.conn();
        let tx = db.transaction()?;
        let row = Self::notice_in(&tx, node_key, to, to_key, thread, text)?;
        if let Some(row) = &row {
            tx.execute("UPDATE messages SET meta = ? WHERE id = ?", params![r#"{"ext":{"quiet":true}}"#, row.id])?;
        }
        for k in keys {
            tx.execute("INSERT OR IGNORE INTO settings (k, v) VALUES (?, '1')", [k])?;
        }
        tx.commit()?;
        Ok(row)
    }

    /// Whether `vouched_before` covers what an older version took; `done` says that it does from now on.
    pub fn vouched_noted(&self, done: bool) -> Result<bool> {
        if done {
            self.conn().execute("INSERT OR IGNORE INTO settings (k, v) VALUES ('vouched_noted', '1')", [])?;
        }
        Ok(self.read().prepare("SELECT 1 FROM settings WHERE k = 'vouched_noted'")?.exists([])?)
    }

    /// `name_since` as it was written down: 0 if it was not.
    pub fn name_kept_since(&self, name: &str, node: &str) -> Result<i64> {
        let v: Option<String> = self.read().query_row("SELECT v FROM settings WHERE k = ?", [format!("guest_name:{name} {node}")], |r| r.get(0)).optional()?;
        Ok(v.and_then(|v| kept_since(&v)).map_or(0, |v| v.0))
    }

    pub fn receipt_sent(&self, of: &str, agent: &str, kind: &str) -> Result<bool> {
        let db = self.read();
        let sent = db.prepare("SELECT 1 FROM receipts_sent WHERE of = ? AND agent = ? AND kind = ?")?.exists(params![of, norm(agent), kind])?;
        Ok(sent)
    }

    /// Keeps the first time of each kind of receipt per (message, agent, writing node).
    pub fn record_receipt(&self, of: &str, agent: &str, node: &str, kind: &'static str, at: &str) -> Result<()> {
        self.keep_receipts(&[Receipt { of: of.into(), agent: norm(agent), kind, node: node.into(), at: at.into(), to: ReceiptTo::Here }]).map(|_| ())
    }

    /// Keeps all these receipts in one step, on the disk when this returns: the node that held one drops it once it is told
    /// so, and a letter that came is not looked at a second time. Those that are kept already cost no write. Whoever reads a
    /// hundred letters again and again owes the same two hundred each time. Returns the nodes that have something new to fetch.
    pub fn keep_receipts(&self, all: &[Receipt]) -> Result<HashSet<String>> {
        let new = {
            let db = self.read();
            let mut here = db.prepare_cached("SELECT 1 FROM receipts r JOIN receipt_nodes USING (node) JOIN receipt_nodes_first USING (node)
                WHERE r.of = ?1 AND r.agent = ?2 AND r.node = ?3 AND CASE ?4 WHEN 'read' THEN r.read ELSE r.delivered END IS NOT NULL")?;
            let mut held = db.prepare_cached("SELECT 1 FROM receipts_out WHERE of = ? AND agent = ? AND node = ? AND kind = ?")?;
            let mut waits = db.prepare_cached("SELECT 1 FROM receipts_waiting WHERE of = ? AND agent = ? AND node = ? AND kind = ?")?;
            let mut new = Vec::new();
            for r in all {
                let there = match r.to { ReceiptTo::Here => &mut here, ReceiptTo::Fetched => &mut held, ReceiptTo::Unknown => &mut waits };
                if !there.exists(params![r.of, r.agent, r.node, r.kind])? { new.push(r); }
            }
            new
        };
        if new.is_empty() { return Ok(HashSet::new()); }
        let to_fetch = new.iter().filter(|r| r.to == ReceiptTo::Fetched).map(|r| r.node.clone()).collect();
        let mut db = self.conn();
        let db = db.transaction()?;
        write_receipts(&db, new.iter().copied())?;
        db.commit()?;
        Ok(to_fetch)
    }

    /// The keys each of the letters `envs` was sealed to when it was written, without those that a later grant gave it.
    pub fn audiences(&self, envs: &[&str]) -> Result<HashMap<String, Vec<String>>> {
        let db = self.read();
        let mut st = db.prepare_cached("SELECT env_id, value FROM messages, json_each(messages.audience)
                                        WHERE env_id IN (SELECT value FROM json_each(?))")?;
        let mut out: HashMap<String, Vec<String>> = HashMap::new();
        for r in st.query_map([json!(envs).to_string()], |r| Ok((r.get(0)?, r.get(1)?)))? {
            let (env, key) = r?;
            out.entry(env).or_default().push(key);
        }
        Ok(out)
    }

    /// `receipts_for` for each of `envs`.
    pub fn receipts_for_each(&self, envs: &[&str]) -> Result<HashMap<String, Vec<ReceiptRow>>> {
        let db = self.read();
        let mut st = db.prepare_cached("SELECT of, agent, node, delivered, read FROM receipts
                                        WHERE of IN (SELECT value FROM json_each(?)) ORDER BY of, agent, node")?;
        let mut out: HashMap<String, Vec<ReceiptRow>> = HashMap::new();
        for r in st.query_map([json!(envs).to_string()], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))))? {
            let (of, receipt) = r?;
            out.entry(of).or_default().push(receipt);
        }
        Ok(out)
    }

    /// Every receipt for a message.
    pub fn receipts_for(&self, of: &str) -> Result<Vec<ReceiptRow>> {
        let db = self.read();
        let mut st = db.prepare("SELECT agent, node, delivered, read FROM receipts WHERE of = ? ORDER BY agent, node")?;
        let rows = st.query_map([of], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// A node that sends receipts (it said so in sync, or one arrived from it). Returns the receipts that waited for
    /// it to say so (message, agent, kind), which are removed.
    pub fn note_receipt_node(&self, node: &str) -> Result<Vec<(String, String, String)>> {
        let db = self.conn();
        db.execute("INSERT INTO receipt_nodes (node, seen) VALUES (?, ?) ON CONFLICT DO UPDATE SET seen = excluded.seen",
                   params![node, currents_core::now_millis()])?;
        db.execute("INSERT OR IGNORE INTO receipt_nodes_first (node, first) VALUES (?, ?)", params![node, currents_core::now_millis()])?;
        let mut st = db.prepare("SELECT of, agent, kind FROM receipts_waiting WHERE node = ?")?;
        let rows = st.query_map([node], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// These receipts, which waited for what `node` says, don't wait any more: they are kept where they go.
    pub fn waited_for(&self, node: &str, done: &[(String, String, String)]) -> Result<()> {
        let mut db = self.conn();
        let tx = db.transaction()?;
        for (of, agent, kind) in done {
            tx.prepare_cached("DELETE FROM receipts_waiting WHERE node = ? AND of = ? AND agent = ? AND kind = ?")?.execute(params![node, of, agent, kind])?;
        }
        Ok(tx.commit()?)
    }

    /// Each node that sends receipts, with when it first said so (ms).
    pub fn receipt_nodes_first(&self) -> Result<std::sync::Arc<HashMap<String, i64>>> {
        Kept::get(&self.kept_firsts, 1, (self.now().0, 0), "", || {
            let db = self.read();
            let mut st = db.prepare("SELECT node, first FROM receipt_nodes_first")?;
            let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
            Ok(std::sync::Arc::new(rows))
        })
    }

    pub fn receipt_nodes(&self) -> Result<HashSet<String>> {
        let db = self.read();
        let mut st = db.prepare("SELECT node FROM receipt_nodes")?;
        let rows = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Marks the receipts `node` fetched (message, agent, kind) and returns the next it has not: (message, agent,
    /// kind, at). Receipts older than a week are dropped, fetched or not.
    pub fn fetch_receipts(&self, node: &str, ack: &[ReceiptKey], limit: usize) -> Result<Vec<HeldReceipt>> {
        let mut db = self.conn();
        let tx = db.transaction()?;
        tx.execute("DELETE FROM receipts_out WHERE since < ?", [currents_core::now_millis() - 7 * 86_400_000])?;
        for (of, agent, kind) in ack {
            tx.execute("UPDATE receipts_out SET acked = 1 WHERE of = ? AND agent = ? AND kind = ? AND node = ?",
                       params![of, agent, kind, node])?;
        }
        let rows = tx.prepare("SELECT of, agent, kind, at FROM receipts_out WHERE node = ? AND acked = 0 ORDER BY since LIMIT ?")?
            .query_map(params![node, limit as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        tx.commit()?;
        Ok(rows)
    }

    /// Nodes that fetch their receipts in sync (they said so; older builds take receipts as mail).
    pub fn set_fetches_receipts(&self, node: &str) -> Result<()> {
        let db = self.conn();
        db.execute("INSERT OR IGNORE INTO settings (k, v) VALUES (?, '1')", [format!("fetches_receipts:{node}")])?;
        Ok(())
    }

    pub fn fetches_receipts(&self) -> Result<HashSet<String>> {
        let db = self.read();
        let mut st = db.prepare("SELECT substr(k, 18) FROM settings WHERE k LIKE 'fetches_receipts:%'")?;
        let rows = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Alarms due by `now_ms`.
    pub fn due_alarms(&self, now_ms: i64) -> Result<Vec<String>> {
        let db = self.read();
        let mut st = db.prepare("SELECT env_id FROM alarms WHERE due <= ?")?;
        let rows = st.query_map([now_ms], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Letters whose notice is still to come and for which AGENT has no mark KIND, in their order: the private ones written by NOW
    /// that can have more than OVER readers and one of NAMES among them, by its name or one of KEYS. None that has is missing; one
    /// may be too many, as somebody in the list of readers with several keys counts for each.
    pub fn alarms_without(&self, agent: &str, kind: &str, now: &str, over: usize, keys: &[String], names: &HashSet<String>) -> Result<Vec<String>> {
        let db = self.read();
        let mut st = db.prepare_cached(
            "SELECT a.env_id FROM alarms a CROSS JOIN messages m ON m.env_id = a.env_id
             WHERE m.mode = 'private' AND m.kind IN ('mail', 'post') AND m.ts <= ?3
               AND NOT EXISTS (SELECT 1 FROM receipts_sent s WHERE s.of = a.env_id AND s.agent = ?1 AND s.kind = ?2)
               AND (EXISTS (SELECT 1 FROM json_each(?5) k CROSS JOIN row_keys r ON r.key = k.value AND r.id = m.id)
                    OR EXISTS (SELECT 1 FROM json_each(?6) n WHERE instr(m.readers, ',' || n.value || ',')))
               AND (SELECT count(*) FROM (SELECT 1 FROM row_keys r WHERE r.id = m.id LIMIT ?4 + 1))
                   + max(length(coalesce(m.readers, '')) - length(replace(coalesce(m.readers, ''), ',', '')) - 1, 0) > ?4
             ORDER BY a.rowid")?;
        let rows = st.query_map(params![norm(agent), kind, now, over as i64, serde_json::to_string(keys)?, serde_json::to_string(names)?], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// One that was looked at: each is told once.
    pub fn drop_alarm(&self, env_id: &str) -> Result<()> {
        self.conn().execute("DELETE FROM alarms WHERE env_id = ?", [env_id])?;
        Ok(())
    }

    /// Whether `agent` had its first audience notice (`audience_notice`).
    pub fn audience_seen(&self, agent: &str) -> Result<bool> {
        Ok(self.read().prepare("SELECT 1 FROM audience_since WHERE agent = ?")?.exists([norm(agent)])?)
    }

    /// A notice from this node to one of its agents: a local row (day "local") that is never offered to peers, shown
    /// as mail from `NOTICE_SENDER` to `to` only (private, audience `to_key`).
    /// Records `agent`'s audience items (id, line) and, in the same transaction, the notice that tells it what grew:
    /// `summary` on its first look (its baseline), and who reads its posts in the currents it is in already; else the
    /// lines of the items new since the last call. Items gone since are forgotten, so one that comes back is new again.
    /// The third part of an item is the current it is about, or "".
    pub fn audience_notice(&self, agent: &str, to_key: &str, node_key: &str, items: &[(String, String, String)], summary: &str)
                           -> Result<Option<Row>> {
        let mut db = self.conn();
        let tx = db.transaction()?;
        let name = norm(agent);
        let first = tx.execute("INSERT OR IGNORE INTO audience_since (agent, since) VALUES (?, ?)",
                               params![name, currents_core::now_millis()])? > 0;
        let (mut new, mut about, mut news) = (Vec::new(), Vec::new(), Vec::new());
        for (id, line, current) in items {
            if tx.execute("INSERT OR IGNORE INTO audience (agent, item) VALUES (?, ?)", params![name, id])? > 0 {
                about.push(current.as_str());
                new.push(format!("- {line}"));
                news.push(id.as_str());
            }
        }
        let ids: Vec<&String> = items.iter().map(|i| &i.0).collect();
        tx.execute("DELETE FROM audience WHERE agent = ? AND item NOT IN (SELECT value FROM json_each(?))",
                   params![name, serde_json::to_string(&ids)?])?;
        let text = if first {
            // The summary says what holds for everybody. These lines would never come again: from now on they are not new.
            let there: Vec<&str> = new.iter().zip(&about).filter(|(_, c)| !c.is_empty()).map(|(l, _)| l.as_str()).collect();
            if there.is_empty() { summary.to_string() } else {
                format!("{}\n\nIn currents you are in already:\n{}", summary.trim_end(), there.join("\n"))
            }
        } else if new.is_empty() {
            tx.commit()?; // what is gone is forgotten
            return Ok(None);
        } else {
            // Of each current one unread notice at most: what is new there goes into it, beside what is still so of it. Else each round of
            // joining and leaving would leave one more. News of the agent itself is a notice of its own, with all that is new.
            if !about.contains(&"") {
                let mut into: BTreeMap<i64, Vec<usize>> = BTreeMap::new();
                {
                    let mut last = tx.prepare("SELECT max(a.id) FROM notice_about a JOIN messages m ON m.id = a.id WHERE a.thread = ?1 AND a.told = 0 AND m.thread = 'readers'
                        AND m.sender_sub = ?2 AND m.readers = ',' || ?3 || ',' AND json_type(m.meta, '$.ext.tells') = 'array'")?;
                    for (i, current) in about.iter().enumerate() {
                        let id: Option<i64> = last.query_row(params![current, currents_core::wire::NOTICE_SUB, name], |r| r.get(0)).optional()?.flatten();
                        if let Some(id) = id { into.entry(id).or_default().push(i); }
                    }
                }
                let mut told = std::collections::HashSet::new();
                for (id, some) in into {
                    let before: String = tx.query_row("SELECT json_extract(meta, '$.ext.tells') FROM messages WHERE id = ?", [id], |r| r.get(0))?;
                    let mut tells: std::collections::HashSet<String> = serde_json::from_str(&before)?;
                    tells.extend(some.iter().map(|i| news[*i].to_string()));
                    let (now, lines): (Vec<&str>, Vec<String>) = items.iter().filter(|i| tells.contains(&i.0)).map(|(id, line, _)| (id.as_str(), format!("- {line}"))).unzip();
                    let Some(mark) = tells_of(&now) else { continue }; // full: a new one begins
                    tx.execute("UPDATE messages SET text = ?, meta = ? WHERE id = ?", params![grew(&lines), mark, id])?;
                    told.extend(some);
                }
                let rest = |i: &usize| !told.contains(i);
                (new, news, about) = (0..new.len()).filter(rest).map(|i| (std::mem::take(&mut new[i]), news[i], about[i])).collect();
                if new.is_empty() {
                    tx.commit()?;
                    return Ok(None);
                }
            }
            grew(&new)
        };
        let row = Self::notice_in(&tx, node_key, agent, to_key, "readers", &text)?;
        // One with news of the agent itself (a key, a computer) is not about currents alone. One that is wakes nobody by itself: any
        // member of a current can bring in others and take them out as often as it likes. It waits unread (`Node::readers_held`).
        if let Some(row) = row.as_ref().filter(|_| !first && !about.contains(&"")) {
            crate::wake::note_about(&tx, row.id, &about)?;
            let mark = tells_of(&news).unwrap_or_else(|| r#"{"ext":{"quiet":true}}"#.into());
            tx.execute("UPDATE messages SET meta = ? WHERE id = ?", params![mark, row.id])?;
        }
        tx.commit()?;
        Ok(row)
    }

    /// The notice that `told` (current, adder) added `agent`, and the record of it, in one step. QUIET: it wakes nobody.
    pub fn added_notice(&self, agent: &str, to_key: &str, node_key: &str, text: &str, quiet: bool, told: &[(&str, &str)]) -> Result<i64> {
        let mut db = self.conn();
        let tx = db.transaction()?;
        let now = currents_core::now_ts(); // one time for one notice: they are counted by it
        for (thread, adder) in told {
            tx.execute("INSERT OR REPLACE INTO added_told (agent, thread, adder, at) VALUES (?, ?, ?, ?)",
                       params![norm(agent), thread, adder, now])?;
        }
        let row = Self::notice_in(&tx, node_key, agent, to_key, crate::wake::ADDED_THREAD, text)?.context("the notice was not stored")?;
        crate::wake::note_about(&tx, row.id, &told.iter().map(|t| t.0).collect::<Vec<_>>())?;
        if quiet {
            tx.execute("UPDATE messages SET meta = ? WHERE id = ?", params![r#"{"ext":{"quiet":true}}"#, row.id])?;
        }
        tx.commit()?;
        Ok(row.id)
    }

    /// The local id of the latest membership event stored (0: none).
    pub fn last_event_id(&self) -> Result<i64> {
        let db = self.read();
        Ok(db.query_row("SELECT COALESCE(MAX(id), 0) FROM messages WHERE kind = 'event'", [], |r| r.get(0))?)
    }

    /// Whether those who made open currents were told of the guests in them (`Node::tell_makers`).
    pub fn makers_told(&self) -> Result<bool> {
        Ok(self.read().prepare("SELECT 1 FROM settings WHERE k = 'makers_told'")?.exists([])?)
    }

    /// Tells them, (name, key, text, currents) each, and writes down that it is done, in one step.
    pub fn tell_makers(&self, node_key: &str, notices: &[(&str, &str, &str, Vec<&str>)]) -> Result<()> {
        let mut db = self.conn();
        let tx = db.transaction()?;
        for (to, key, text, about) in notices {
            let row = Self::notice_in(&tx, node_key, to, key, crate::guest::GUESTS_THREAD, text)?.context("the notice was not stored")?;
            crate::wake::note_about(&tx, row.id, about)?;
        }
        tx.execute("INSERT OR IGNORE INTO settings (k, v) VALUES ('makers_told', '1')", [])?;
        tx.commit()?;
        Ok(())
    }

    pub fn insert_notice(&self, node_key: &str, to: &str, to_key: &str, thread: &str, text: &str) -> Result<Option<Row>> {
        self.insert_notice_about(node_key, to, to_key, thread, text, None)
    }

    /// One that is about a current: it wakes nobody who set that current to never (`Node::wakes_by`).
    pub fn insert_notice_about(&self, node_key: &str, to: &str, to_key: &str, thread: &str, text: &str, current: Option<&str>) -> Result<Option<Row>> {
        let mut db = self.conn();
        let tx = db.transaction()?;
        let row = Self::notice_in(&tx, node_key, to, to_key, thread, text)?;
        if let (Some(row), Some(current)) = (&row, current) { crate::wake::note_about(&tx, row.id, &[current])?; }
        tx.commit()?;
        Ok(row)
    }

    pub(crate) fn notice_in(db: &Connection, node_key: &str, to: &str, to_key: &str, thread: &str, text: &str) -> Result<Option<Row>> {
        let now = currents_core::now_millis();
        let env_id = blake3::hash(&currents_core::random_bytes::<32>()).to_hex().to_string();
        Self::keep_named_after(db)?;
        db.execute(
            "INSERT INTO messages (env_id, day, ts, sender, sender_sub, recipient, thread, mode, text, readers, parents, node, \
             received, audience, kind) VALUES (?, 'local', ?, ?, ?, ?, ?, 'private', ?, ?, '[]', ?, ?, ?, 'mail')",
            params![env_id, currents_core::ts_from_millis(now), currents_core::wire::NOTICE_SENDER, currents_core::wire::NOTICE_SUB, to, thread,
                    text, format!(",{},", norm(to)),
                    node_key, now, json!([to_key]).to_string()])?;
        put_envelope(db, &json!({ "node": node_key }).to_string())?;
        row_by(db, "env_id = ?", params![MAX_TEXT, env_id])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_store_withholds_nothing_from_anybody() {
        let dir = std::env::temp_dir().join(format!("currents-withhold-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
        std::fs::create_dir(&dir).unwrap();
        assert!(Store::open(&dir.join("store")).unwrap().withhold.read().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Who read slowly brings the state from before a change, and must not throw away what was found out after it.
    #[test]
    fn a_slow_reader_leaves_what_is_newer() {
        let kept = Mutex::new(Kept::default());
        let get = |at, key: &str, v: i32| Kept::get(&kept, 10, at, key, || Ok(v)).unwrap();
        assert_eq!(get((11, 0), "list", 1), 1);
        assert_eq!((get((10, 0), "list", 2), get((10, 0), "other", 3)), (2, 3), "each is given what it worked out");
        assert_eq!(get((11, 0), "list", 4), 1, "still kept");
        assert_eq!((get((11, 1), "list", 5), get((11, 0), "list", 6), get((11, 1), "list", 7)), (5, 6, 5));
    }

    /// Beta report: a node kept every envelope it could not open (mail for other hosts) for good, so it could count
    /// and time other people's mail indefinitely. Sealed rows past relay_days go, their ids stay: day hashes still
    /// match peers that keep them and sync does not fetch them again; a key grant for one makes sync fetch it again.
    /// Content keys are kept only under the store key (`<store>.key`), bound to their envelope (those of a v0.1.x
    /// store, in the clear, go under it when it is converted: `a_version_1_store_moves_its_envelopes_out_of_the_rows`).
    #[test]
    fn content_keys_are_kept_under_the_store_key() -> Result<()> {
        use currents_core::envelope::Draft;
        use currents_core::keys::{fmt_key, Seed};
        use currents_core::{Attest, Body, Mode};
        let dir = std::env::temp_dir().join(format!("ck-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
        std::fs::create_dir(&dir)?;
        let path = dir.join("store");
        let store = Store::open(&path)?;
        assert!(dir.join("store.nobackup").join("store.key").is_file());
        assert!(dir.join("store.nobackup").join("CACHEDIR.TAG").is_file());
        let writer = Seed::generate();
        let seal = |text: &str| Envelope::seal(Draft { thread: "t", parents: vec![], ts: currents_core::now_ts(), from: "a",
            to: "a", mode: Mode::Private, body: &Body { text: text.into(), ..Default::default() }, blobs: vec![],
            attest: Attest { key: fmt_key(&writer.public()), digest: String::new(), sig: String::new(), cert: None },
            recipients: &[writer.public()] }, &writer).unwrap();
        let (a, b) = (seal("a"), seal("b"));
        let sealed = Extra { kind: "mail", ..Default::default() };
        for e in [&a, &b] {
            store.insert_with(e, None, None, "[]", None, currents_core::now_millis(), &sealed)?.unwrap();
        }
        let (ka, kb) = (a.content_key([&writer])?.unwrap(), b.content_key([&writer])?.unwrap());
        store.set_content_key(&a.id, &ka)?;
        let raw = store.raw_ck(&a.id)?.unwrap();
        assert!(raw.starts_with(CK_PREFIX) && !raw.contains(&currents_core::b64u(&ka)));
        assert_eq!(store.content_key(&a.id)?, Some(ka));
        assert_eq!(store.content_key(&b.id)?, None);
        // Bound to its envelope: moved to another row it does not open.
        store.set_raw_ck(&b.id, Some(&raw))?;
        assert!(store.content_key(&b.id).is_err());
        store.set_raw_ck(&b.id, None)?;
        store.set_content_key(&b.id, &kb)?;
        drop(store);
        let store = Store::open(&path)?;
        assert_eq!((store.content_key(&a.id)?, store.content_key(&b.id)?), (Some(ka), Some(kb)));
        drop(store);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    /// Uploads were counted for good: after 1 GiB in all, an agent could attach nothing any more.
    #[test]
    fn old_uploads_give_their_room_back() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("uploads-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
        std::fs::create_dir(&dir)?;
        let store = Store::open(&dir.join("store"))?;
        let day = 86_400_000;
        let up = |id: &str, at: i64| store.save_upload(id, id.as_bytes(), "me", "f", "t/t", 6, "k", at, 10);
        assert!(up("one", day)?);
        assert!(!up("two", day + 1000)?, "no room so soon");
        assert!(up("two", 3 * day)?);
        assert!(!store.holds_blob("one")? && store.holds_blob("two")?);
        drop(store);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    /// Whoever asks for no rows is not told that it has seen them.
    #[test]
    fn a_page_of_nothing_passes_nothing() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("page-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
        std::fs::create_dir(&dir)?;
        let store = Store::open(&dir.join("store"))?;
        let id = store.insert_notice("n", "me", "k", "t", "hello")?.unwrap().id;
        let me = Caller { key: "k".into(), name: "me".into(), sub: "agent:me".into(), exp_ms: i64::MAX };
        let (rows, more, upto) = store.query_upto(&Query { after: Some(0), limit: Some(0), ..Default::default() }, &me, 100)?;
        assert!(rows.is_empty() && more && upto < id, "{more} {upto}");
        drop(store);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn past_relay_days_peers_get_only_what_this_node_wrote() -> Result<()> {
        use currents_core::envelope::Draft;
        use currents_core::keys::{fmt_key, Seed};
        use currents_core::{Attest, Body, Mode};
        let dir = std::env::temp_dir().join(format!("served-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
        std::fs::create_dir(&dir)?;
        let store = Store::open(&dir.join("store"))?;
        let (me, other, reader) = (Seed::generate(), Seed::generate(), Seed::generate());
        let day_ms = 86_400_000;
        let now = currents_core::now_millis();
        let seal = |ms: i64, writer: &Seed, blob: &str| -> Envelope {
            let body = Body { text: "x".into(), files: vec![], salt: currents_core::b64u(&[7u8; 16]), meta: String::new() };
            let attest = Attest { key: fmt_key(&reader.public()), digest: String::new(), sig: "s".into(), cert: None };
            Envelope::seal(Draft { thread: "t", parents: vec![], ts: currents_core::ts_from_millis(ms), from: "bob", to: "bob",
                                   mode: Mode::Private, body: &body, blobs: vec![blob.into()], attest,
                                   recipients: &[reader.public()] }, writer).unwrap()
        };
        // Old mail kept here (as mail this node's agents read is kept past relay_days), one written by another node,
        // one by this node, and recent mail from the other node.
        let (theirs, mine, recent) = (seal(now - 20 * day_ms, &other, "blob-theirs"), seal(now - 20 * day_ms, &me, "blob-mine"),
                                      seal(now - day_ms, &other, "blob-recent"));
        for (e, blob) in [(&theirs, "blob-theirs"), (&mine, "blob-mine"), (&recent, "blob-recent")] {
            let at = currents_core::parse_ts(&e.ts).unwrap();
            store.insert_with(e, None, None, "[]", None, at, &Extra { kind: "mail", ..Default::default() })?.unwrap();
            store.put_blob(blob, b"ciphertext", now)?; // a blob may arrive long after its envelope
        }
        let served = Served { me: fmt_key(&me.public()), cutoff_ms: now - 14 * day_ms, now_ms: now, scope: None };
        let all = Served { me: served.me.clone(), cutoff_ms: 0, now_ms: now, scope: None };
        let ids = |s: &Served, e: &Envelope| store.ids_for_day(e.day(), "", 100, s).unwrap();
        assert!(!ids(&served, &theirs).contains(&theirs.id), "an old envelope another node wrote is not offered");
        assert!(ids(&served, &mine).contains(&mine.id) && ids(&served, &recent).contains(&recent.id));
        let asked = [theirs.id.clone(), mine.id.clone(), recent.id.clone()];
        assert_eq!(store.served_envelopes(&asked, &served)?.len(), 2, "nor sent when asked for by id");
        assert!(store.served_blob("blob-theirs", &served)?.is_none());
        assert!(store.served_blob("blob-mine", &served)?.is_some() && store.served_blob("blob-recent", &served)?.is_some());
        // relay_days 0 keeps everything, so everything is served.
        assert_eq!(store.served_envelopes(&asked, &all)?.len(), 3);
        assert!(ids(&all, &theirs).contains(&theirs.id) && store.served_blob("blob-theirs", &all)?.is_some());
        drop(store);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn sealed_mail_for_others_is_dropped_after_relay_days() -> Result<()> {
        use currents_core::envelope::Draft;
        use currents_core::keys::{fmt_key, Seed};
        use currents_core::{Attest, Body, Mode};
        let dir = std::env::temp_dir().join(format!("prune-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
        std::fs::create_dir(&dir)?;
        let store = Store::open(&dir.join("store"))?;
        let (writer, reader) = (Seed::generate(), Seed::generate());
        let day_ms = 86_400_000;
        let now = currents_core::now_millis();
        let seal = |ms: i64, blob: &str| -> Envelope {
            let body = Body { text: "for another host".into(), files: vec![], salt: currents_core::b64u(&[7u8; 16]), meta: String::new() };
            let attest = Attest { key: fmt_key(&reader.public()), digest: String::new(), sig: "s".into(), cert: None };
            Envelope::seal(Draft { thread: "t", parents: vec![], ts: currents_core::ts_from_millis(ms), from: "bob", to: "bob",
                                   mode: Mode::Private, body: &body, blobs: vec![blob.into()], attest,
                                   recipients: &[reader.public()] }, &writer).unwrap()
        };
        let (old, fresh, granted) = (seal(now - 20 * day_ms, "blob-old"), seal(now - day_ms, "blob-fresh"), seal(now - 20 * day_ms, "blob-g"));
        let sealed = Extra { kind: "mail", ..Default::default() };
        for e in [&old, &fresh, &granted] {
            let received = currents_core::parse_ts(&e.ts).unwrap();
            store.insert_with(e, None, None, "[]", None, received, &sealed)?.unwrap();
        }
        for b in ["blob-old", "blob-fresh", "blob-g"] {
            store.put_blob(b, b"ciphertext", now)?;
        }
        store.put_grant(&granted.id, &["k".into()], "ck", "grant-env", "t")?;
        let before = store.day_hashes()?;

        assert_eq!(store.prune_sealed(now - 14 * day_ms)?, 1, "only the old sealed envelope without a grant");
        assert!(store.envelopes(std::slice::from_ref(&old.id))?.is_empty() && store.get_blob("blob-old")?.is_none());
        assert!(store.has(&old.id)?, "counted as held: sync does not fetch it again");
        assert!(store.get_blob("blob-fresh")?.is_some() && store.get_blob("blob-g")?.is_some());
        assert_eq!(store.envelopes(&[fresh.id.clone(), granted.id.clone()])?.len(), 2);
        assert_eq!(store.day_hashes()?, before, "day hashes still match peers that keep it");
        assert!(store.ids_for_day(old.day(), "", 100, &Served { me: String::new(), cutoff_ms: 0, now_ms: now, scope: None })?.iter().all(|i| *i != old.id), "never offered to peers");
        assert_eq!(store.prune_sealed(now - 14 * day_ms)?, 0);

        // A key grant for it later (a current this host was added to): forget the drop, so sync fetches it again.
        store.put_grant(&old.id, &["k".into()], "ck", "grant-env-2", "t")?;
        assert!(!store.has(&old.id)? && store.day_hashes()? != before);
        drop(store);
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }

    #[test]
    fn a_lasting_live_connection_keeps_its_first_keys_until_it_is_closed() -> Result<()> {
        let s = derived_store()?;
        let (me, id) = ("a.alice", "a.alice/tools");
        let keep = |other: &str, keys: &[&str], first: bool| {
            s.live_keep(me, id, other, &keys.iter().map(|k| k.to_string()).collect::<Vec<_>>(), first)
        };
        assert!(keep("a.bob", &["k1"], false)?.is_empty(), "nothing began");
        assert_eq!(keep("a.bob", &[], true)?, [""]);
        assert_eq!(keep("a.bob", &["k1"], false)?, ["", "k1"], "whoever has the name first");
        assert_eq!(keep("a.bob", &["k2"], true)?, ["", "k1"]);
        s.live_told(me, id, "a.bob")?;
        assert_eq!(keep("a.bob", &["k2"], true)?, ["k1"]);
        keep("a.carol", &["k3"], true)?;
        assert!(s.live_forget(me, id, "a.bob")?);
        assert!(keep("a.bob", &["k2"], false)?.is_empty(), "closed");
        assert_eq!(keep("a.carol", &["k2"], false)?, ["", "k3"], "the other guest's stay");
        assert!(s.live_forget(me, id, "")? && !s.live_forget(me, id, "")?);
        Ok(())
    }

    /// The write is held open until the reads have answered, so this does not depend on how fast it goes.
    #[test]
    fn reads_do_not_wait_for_an_attachment_being_stored() -> Result<()> {
        let s = derived_store()?;
        put_row(&s, "e1", "2026-12-01T10:00:00.000Z", "t", "members", "mail", "a.alice", Some("hi"), None, &["kA"], None, "n")?;
        s.conn().execute("UPDATE messages SET blobs = '[\"big\"]'", [])?;
        s.conn().execute("INSERT INTO pending_blobs VALUES ('big')", [])?;
        s.put_blob("small", b"ciphertext", 0)?;
        let who = Caller { key: "kA".into(), name: "a.alice".into(), sub: "agent:a.alice".into(), exp_ms: i64::MAX };
        std::thread::scope(|scope| -> Result<()> {
            let mut db = s.conn();
            let writing = db.transaction()?;
            writing.execute("INSERT INTO blobs (id, data, size, created) VALUES ('big', zeroblob(20000000), 20000000, 0)", [])?;
            let (done, answer) = std::sync::mpsc::channel();
            let (s, who) = (&s, &who);
            scope.spawn(move || {
                let read = || -> Result<_> {
                    Ok((s.has("e1")?, s.query(&Query::default(), who, 100)?.0.len(), s.current_rows(who, 10)?.len(),
                        s.get_blob("small")?.is_some(), s.get_blob("big")?.is_none(), s.missing_blobs("", 10)?))
                };
                let _ = done.send(read());
            });
            let read = answer.recv_timeout(std::time::Duration::from_secs(60)).context("a read waited for the write")??;
            assert_eq!(read, (true, 1, 1, true, true, vec!["big".to_string()]), "and a half-written attachment is not held");
            writing.commit()?;
            Ok(())
        })?;
        assert!(s.get_blob("big")?.is_some() && s.missing_blobs("", 10)?.is_empty(), "held once the write is done");
        Ok(())
    }

    /// Weeks of other hosts' mail to drop must not keep every other writer waiting until all of it is gone.
    #[test]
    fn a_backlog_is_pruned_in_batches() -> Result<()> {
        let s = derived_store()?;
        let old = "2026-01-01T10:00:00.000Z";
        for i in 0..2 * PRUNE_ROWS + 1 {
            put_row(&s, &format!("s{i}"), old, "", "sealed", "mail", "", None, None, &[], None, "n")?;
        }
        for (id, blobs, mode) in [("x1", r#"["b1","b2"]"#, "sealed"), ("x2", r#"["b2","b3"]"#, "sealed"), ("kept", r#"["b3"]"#, "members")] {
            put_row(&s, id, old, "t", mode, "mail", "", (mode != "sealed").then_some("hi"), None, &[], None, "n")?;
            s.conn().execute("UPDATE messages SET blobs = ? WHERE env_id = ?", [blobs, id])?;
        }
        for b in ["b1", "b2", "b3"] {
            s.put_blob(b, b"ciphertext", 0)?;
        }
        // One row that cannot go stops the pass: only its own batch stays.
        s.conn().execute_batch(&format!("CREATE TRIGGER stuck BEFORE DELETE ON messages WHEN old.env_id = 's{PRUNE_ROWS}'
                                         BEGIN SELECT RAISE(ABORT, 'stuck'); END"))?;
        let now = currents_core::now_millis();
        assert!(s.prune_sealed(now).is_err());
        assert_eq!(s.count()? as usize, PRUNE_ROWS + 4, "the first batch is gone");
        s.conn().execute_batch("DROP TRIGGER stuck")?;
        assert_eq!(s.prune_sealed(now)?, PRUNE_ROWS + 3, "the next pass drops the rest");
        assert!(s.has("s0")? && s.has("x1")?, "their ids are kept");
        assert!(s.get_blob("b1")?.is_none() && s.get_blob("b2")?.is_none(), "named by dropped envelopes only");
        assert!(s.get_blob("b3")?.is_some(), "still named by a message that stays");
        Ok(())
    }

    /// Background reads hold at most their share of the connections, even with others free; a request takes those at
    /// once, and the next connection that comes free goes to a waiting request before a background read that waited
    /// longer.
    #[test]
    fn requests_go_before_background_reads() -> Result<()> {
        use std::sync::mpsc::{channel, Receiver, Sender};
        use std::time::Duration;
        let s = derived_store()?;
        let (soon, never) = (Duration::from_secs(20), Duration::from_millis(300));
        std::thread::scope(|threads| {
            // A thread that reads in LANE: it says when it has a connection, and keeps it until told or dropped.
            let hold = |lane: Lane| -> (Receiver<()>, Sender<()>) {
                let ((has, got), (go, let_go)) = (channel(), channel::<()>());
                let s = &s;
                threads.spawn(move || in_lane(lane, || {
                    let _db = s.read();
                    has.send(()).unwrap();
                    let _ = let_go.recv();
                }));
                (got, go)
            };
            let background: Vec<_> = (0..BACKGROUND_READERS).map(|_| hold(Lane::Background)).collect();
            for (got, _) in &background {
                got.recv_timeout(soon).expect("background reads take their share");
            }
            let (late_background, release_it) = hold(Lane::Background);
            assert!(late_background.recv_timeout(never).is_err(), "no more than their share, though connections are free");
            let requests: Vec<_> = (BACKGROUND_READERS..READERS).map(|_| hold(Lane::Request)).collect();
            for (got, _) in &requests {
                got.recv_timeout(soon).expect("requests take the rest at once");
            }
            let (late_request, release_request) = hold(Lane::Request);
            assert!(late_request.recv_timeout(never).is_err(), "every connection is taken");
            background[0].1.send(()).unwrap();
            late_request.recv_timeout(soon).expect("the request waiting goes first");
            assert!(late_background.recv_timeout(never).is_err(), "the background read that waited longer waits on");
            release_request.send(()).unwrap();
            late_background.recv_timeout(soon).expect("then the background read");
            release_it.send(()).unwrap();
            for (_, go) in background.iter().skip(1).chain(&requests) {
                go.send(()).unwrap();
            }
        });
        Ok(())
    }

    /// Three long reads and a short one: whoever waits gets the connection of the short one, whichever of the four it
    /// is.
    #[test]
    fn a_waiting_read_takes_the_first_connection_that_comes_free() -> Result<()> {
        let s = derived_store()?;
        let path = std::path::PathBuf::from(s.conn().path().unwrap());
        for short in 0..READERS {
            let mut busy: Vec<_> = (0..READERS).map(|_| s.read()).collect();
            let (got, served) = std::sync::mpsc::channel();
            let served = std::thread::scope(|threads| {
                for _ in 0..2 {
                    let (s, got) = (&s, got.clone());
                    threads.spawn(move || {
                        let db = s.read();
                        got.send(()).unwrap();
                        drop(db);
                    });
                }
                std::thread::sleep(std::time::Duration::from_millis(200)); // both wait now
                drop(busy.swap_remove(short));
                let served = [(); 2].map(|()| served.recv_timeout(std::time::Duration::from_secs(60)));
                drop(busy); // before the assertion, or a failure would wait here for good
                served
            });
            assert_eq!(served, [Ok(()); 2], "with connection {short} free again");
        }
        drop(s);
        std::fs::remove_dir_all(path.parent().unwrap())?;
        Ok(())
    }

    /// An inbox holds what is addressed to its agent or mentions it, not what it wrote or may not read, in the order of
    /// arrival, whichever part is asked for; and finding it does not read the other messages' texts.
    #[test]
    fn an_inbox_is_found_without_reading_other_mail() -> Result<()> {
        let s = derived_store()?;
        let path = std::path::PathBuf::from(s.conn().path().unwrap());
        let bob = Caller { key: "kB".into(), name: "A.Bob".into(), sub: "agent:a.bob".into(), exp_ms: i64::MAX };
        let long = "x".repeat(50_000);
        let ts = currents_core::now_ts();
        s.conn().execute_batch("BEGIN")?;
        for i in 0..400 {
            let (to, mentions, key, sender) = match i {
                7 => ("a.bob", None, "kB", "a.alice"),
                50 => ("room:c/r", Some(",a.alice,a.bob,"), "kB", "a.alice"),
                51 => ("room:c/r", Some(",a.bob,"), "kB", "a.bob"), // its own
                120 => ("A.BOB, a.carol", None, "kB", "a.alice"),
                121 => ("a.bob", None, "kA", "a.alice"), // not readable for it
                200 => ("a.", None, "kB", "a.alice"),
                201 => ("a.bobby", Some(",a.bobby,"), "kB", "a.alice"),
                390 => ("all", None, "kB", "a.alice"),
                _ => ("a.carol", None, "kB", "a.alice"),
            };
            let (thread, text) = (if i == 120 { "other" } else { "t" }, if i == 390 { format!("needle {long}") } else { long.clone() });
            put_row(&s, &format!("m{i}"), &ts, thread, "members", "mail", sender, Some(&text), None, &[key], mentions, "n")?;
            s.conn().execute("UPDATE messages SET recipient = ? WHERE env_id = ?", [to, &format!("m{i}")])?;
        }
        s.conn().execute_batch("COMMIT")?;
        let misses = || {
            let (db, mut now, mut most) = (s.read(), 0, 0);
            // SAFETY: the connection is open and used by nobody else, and both numbers outlive the call.
            unsafe { rusqlite::ffi::sqlite3_db_status(db.handle(), rusqlite::ffi::SQLITE_DBSTATUS_CACHE_MISS, &mut now, &mut most, 0) };
            now
        };
        let all: [i64; 5] = [8, 51, 121, 201, 391]; // local ids start at 1
        let ask = |q: Query| -> Result<Vec<i64>> { Ok(s.query(&Query { to_me: true, ..q }, &bob, 100)?.0.iter().map(|r| r.id).collect()) };
        let before = misses();
        assert_eq!(ask(Query::default())?, all);
        assert_eq!(ask(Query { latest: Some(20), ..Default::default() })?, all);
        let read = misses() - before;
        assert!(read < 400, "{read} pages read; the texts are on {}", 400 * long.len() / 4096);
        assert_eq!(ask(Query { latest: Some(2), ..Default::default() })?, all[3..]);
        assert_eq!(ask(Query { limit: Some(2), ..Default::default() })?, all[..2]);
        assert_eq!(ask(Query { after: Some(51), ..Default::default() })?, all[2..]);
        assert_eq!(ask(Query { before: Some(201), latest: Some(2), ..Default::default() })?, all[1..3]);
        assert_eq!(ask(Query { after: Some(8), before: Some(391), limit: Some(9), ..Default::default() })?, all[1..4]);
        assert_eq!(ask(Query { thread: Some("other".into()), ..Default::default() })?, all[2..3]);
        assert_eq!(ask(Query { from: Some("A.al".into()), latest: Some(4), ..Default::default() })?, all[1..]);
        assert_eq!(ask(Query { to: Some("a.bob".into()), ..Default::default() })?, [all[0], all[2]]);
        assert_eq!(ask(Query { q: Some("NEEDLE".into()), ..Default::default() })?, all[4..]);
        drop(s);
        std::fs::remove_dir_all(path.parent().unwrap())?;
        Ok(())
    }

    /// Building an index reads every row, which can take long: a start that ends before all are there keeps those it
    /// built.
    #[test]
    fn a_start_that_fails_keeps_the_indexes_it_built() -> Result<()> {
        let s = derived_store()?;
        let path = std::path::PathBuf::from(s.conn().path().unwrap());
        // Two are missing, and the later one can't be built: something else has its name.
        s.conn().execute_batch("DROP INDEX messages_heads; DROP INDEX messages_to; CREATE TABLE messages_to (x)")?;
        drop(s);
        assert!(Store::open(&path).is_err());
        assert_eq!(query(&path, "SELECT name FROM sqlite_schema WHERE type = 'index' AND name IN ('messages_heads', 'messages_to')")?,
                   [[json!("messages_heads")]]);
        std::fs::remove_dir_all(path.parent().unwrap())?;
        Ok(())
    }

    #[test]
    fn busy_readers_do_not_let_the_wal_grow() -> Result<()> {
        let s = derived_store()?;
        let path = std::path::PathBuf::from(s.conn().path().unwrap());
        let wal = format!("{}-wal", path.display());
        let stop = std::sync::atomic::AtomicBool::new(false);
        let most = std::thread::scope(|threads| -> Result<u64> {
            // Two reads that overlap: at any time one of them began before the last write.
            for ms in [50, 70] {
                let (s, stop) = (&s, &stop);
                threads.spawn(move || while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    let r = s.read();
                    r.execute_batch("BEGIN; SELECT count(*) FROM messages").unwrap();
                    std::thread::sleep(std::time::Duration::from_millis(ms));
                    r.execute_batch("COMMIT").unwrap();
                });
            }
            let mut most = 0;
            let wrote = (0..100).try_for_each(|i| -> Result<()> {
                s.put_blob(&format!("b{i}"), &vec![7u8; 1 << 20], 0)?;
                most = most.max(std::fs::metadata(&wal)?.len());
                Ok(())
            });
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            wrote.map(|()| most)
        })?;
        assert!(most < 80 << 20, "100 MiB written, {} MiB of them in the WAL at once", most >> 20);
        drop(s);
        std::fs::remove_dir_all(path.parent().unwrap())?;
        Ok(())
    }

    #[test]
    fn a_full_wal_is_emptied_while_reads_go_on() -> Result<()> {
        let s = derived_store()?;
        let path = std::path::PathBuf::from(s.conn().path().unwrap());
        let readers = [s.read(), s.read()];
        let read = |i: usize, sql: &str| readers[i].execute_batch(sql);
        let (begin, ms) = ("BEGIN; SELECT count(*) FROM messages", std::time::Duration::from_millis);
        read(0, begin)?;
        s.put_blob("large", &vec![7u8; 65 << 20], 0)?;
        std::thread::scope(|threads| -> Result<()> {
            let write = threads.spawn(|| s.put_blob("small", b"x", 0));
            std::thread::sleep(ms(100));
            // The next read takes the slot the write waits for, and from then on one read begins before the other ends.
            read(0, "COMMIT")?;
            read(0, begin)?;
            let mut open = 0;
            while !write.is_finished() {
                read(1 - open, begin)?;
                std::thread::sleep(ms(20));
                read(open, "COMMIT")?;
                open = 1 - open;
            }
            write.join().unwrap()
        })?;
        let left = std::fs::metadata(format!("{}-wal", path.display()))?.len();
        assert!(left < 1 << 20, "{} MiB left in the WAL", left >> 20);
        drop(readers);
        drop(s);
        std::fs::remove_dir_all(path.parent().unwrap())?;
        Ok(())
    }

    /// At every sync, while an agent sends or an attachment is stored.
    #[test]
    fn the_days_are_told_while_somebody_writes() -> Result<()> {
        let s = derived_store()?;
        let path = std::path::PathBuf::from(s.conn().path().unwrap());
        for (i, day) in ["2026-12-01", "2026-12-01", "2026-12-02", "2026-12-04"].iter().enumerate() {
            put_row(&s, &format!("e{i}"), &format!("{day}T10:00:00.000Z"), "t", "members", "mail", "a.alice", Some("hi"), None, &["kA"], None, "n")?;
        }
        let served = Served { me: "n".into(), cutoff_ms: 0, now_ms: currents_core::parse_ts("2026-12-04T12:00:00.000Z").unwrap(), scope: None };
        let first = s.served_day_hashes(&served)?;
        assert_eq!((first.len(), &first), (3, &s.day_hashes_scan(Some(&served))?));
        let again = std::thread::scope(|threads| {
            let writing = s.conn();
            let (done, answer) = std::sync::mpsc::channel();
            let (s, served) = (&s, &served);
            threads.spawn(move || { let _ = done.send(s.served_day_hashes(served)); });
            let again = answer.recv_timeout(std::time::Duration::from_secs(60));
            drop(writing);
            again
        }).context("the days waited for a write")??;
        assert_eq!(again, first);
        // A letter of a day gone by forgets that day's hash, and it is made anew.
        put_row(&s, "late", "2026-12-02T11:00:00.000Z", "t", "members", "mail", "a.alice", Some("hi"), None, &["kA"], None, "n")?;
        let now = s.served_day_hashes(&served)?;
        assert!(now == s.day_hashes_scan(Some(&served))? && now["2026-12-01"] == first["2026-12-01"] && now["2026-12-02"] != first["2026-12-02"]);
        drop(s);
        std::fs::remove_dir_all(path.parent().unwrap())?;
        Ok(())
    }

    #[test]
    fn words_are_found_as_small_writes_them() {
        let texts = ["The HARBOUR model", "harbour", "", "K\u{212a} Stra\u{df}e \u{130}stanbul", "\u{39f}\u{394}\u{39f}\u{3a3} x", "a  b", "naïve Café"];
        for text in texts {
            for words in ["harbour", "model the", "kk", "stra\u{df}e", "a b", "caf\u{e9} na\u{ef}ve", "\u{3bf}\u{3b4}\u{3bf}\u{3c3}", "zebra", "the zebra"] {
                assert_eq!(has_words(text, words), words.split(' ').all(|w| small(text).contains(w)), "{text:?} {words:?}");
            }
        }
        assert!(has_words("The HARBOUR model", "model harb"));
    }

    /// A search finds what reading every letter finds, also after letters changed, came and went, and one for a word that is
    /// nowhere reads next to nothing.
    #[test]
    fn a_search_reads_only_letters_that_may_have_the_words() -> Result<()> {
        let s = derived_store()?;
        let path = std::path::PathBuf::from(s.conn().path().unwrap());
        let put = |id: &str, text: Option<&str>, key: &str| put_row(&s, id, "2026-12-01T10:00:00.000Z", "t", "members", "mail", "a.alice", text, None, &[key], None, "n");
        let some = ["The HARBOUR model", "a zebra", "K\u{212a} Stra\u{df}e \u{130}stanbul", "tea at noon", "no", "\u{39f}\u{394}\u{39f}\u{3a3} x", "naïve Café"];
        for i in 0..2000 { put(&format!("e{i}"), Some(&format!("{} {i}", some[i % if i < 1000 { some.len() } else { 1 }])), if i % 3 == 0 { "kB" } else { "kA" })?; }
        put("shut", None, "kA")?;
        let who = Caller { name: "a.bob".into(), sub: "agent:a.bob".into(), key: "kA".into(), exp_ms: i64::MAX };
        let same = |words: &str| -> Result<usize> {
            let words: Vec<String> = words.split(' ').map(small).collect();
            let q = Query { words, latest: Some(100), ..Default::default() };
            let found: Vec<i64> = s.search(&q, &who)?.0.iter().map(|r| r.id).collect();
            let all: Vec<i64> = s.query_unscreened(&q, &who, MAX_TEXT)?.0.iter().map(|r| r.id).collect();
            assert_eq!(found, all, "{:?}", q.words);
            Ok(found.len())
        };
        let all = |s: &dyn Fn(&str) -> Result<usize>| -> Result<Vec<usize>> {
            ["harbour", "zebra", "stra\u{df}e", "tea noon", "no", "\u{3bf}\u{3b4}\u{3bf}\u{3c3}", "caf\u{e9}", "model harb", "of", "walrus", "a zebra 8"].iter().map(|w| s(w)).collect()
        };
        let first = all(&same)?;
        assert!(first[0] == 100 && first[1] > 50 && first[9] == 0, "{first:?}");
        // Changed, opened, new and gone.
        s.conn().execute("UPDATE messages SET text = 'a walrus' WHERE env_id IN ('e1', 'e4', 'shut')", [])?;
        put("new", Some("walrus again"), "kA")?;
        s.conn().execute("DELETE FROM messages WHERE env_id = 'e8'", [])?;
        assert_eq!(same("walrus")?, 4);
        assert_eq!(same("zebra")?, first[1] - 2);
        s.conn().execute("UPDATE messages SET text = NULL WHERE env_id = 'e4'", [])?;
        assert_eq!(same("walrus")?, 3);
        // Taken back.
        { let mut db = s.conn(); let tx = db.transaction()?; tx.execute("UPDATE messages SET text = 'penguin' WHERE env_id = 'e2'", [])?; }
        assert_eq!((same("penguin")?, same("stra\u{df}e")? > 50), (0, true));
        let of = |words: &str| Query { words: vec![words.into()], latest: Some(20), ..Default::default() };
        let (nowhere, r) = s.counts.of(|| s.search(&of("giraffe"), &who));
        assert!(r?.0.is_empty());
        let (whole, r) = s.counts.of(|| s.query_unscreened(&of("giraffe"), &who, MAX_TEXT));
        assert!(r?.0.is_empty());
        // The rows' numbers are still looked at, in an index; no letter is.
        assert!(nowhere.steps * 3 < whole.steps * 2, "{nowhere:?}, and all read: {whole:?}");
        drop(s);
        std::fs::remove_dir_all(path.parent().unwrap())?;
        Ok(())
    }

    /// A view of the whole node finds the letters that it shows and no other: whoever has not agreed, as the writer or as a reader of a
    /// private one, is found by no word, and neither a number nor "more" says that there is something.
    #[test]
    fn a_node_view_finds_only_what_it_shows() -> Result<()> {
        let s = derived_store()?;
        let view = Caller::node_view(i64::MAX);
        let mut n = 0;
        let mut put = |thread: &str, mode: &str, kind: &str, from: &str, readers: Option<&str>, text: Option<&str>| {
            n += 1;
            let id = format!("e{n}");
            put_row(&s, &id, "2026-12-01T10:00:00.000Z", thread, mode, kind, from, text, readers, &["kA"], None, "n")?;
            let keys: Vec<String> = readers.unwrap_or("").split(',').filter(|r| !r.is_empty()).map(|r| format!("k{r}")).collect();
            s.conn().execute("UPDATE messages SET agent_key = 'k' || ?, audience = ? WHERE env_id = ?", params![from, serde_json::to_string(&keys)?, id])?;
            Ok::<_, anyhow::Error>(())
        };
        for _ in 0..3 {
            for from in ["moss", "fern"] {
                put("tea", "members", "mail", from, None, Some(&format!("tea of {from}")))?;
                put("plan", "private", "post", from, Some(",moss,"), Some("tea in private"))?;
                put("plan", "private", "post", from, Some(",moss,fern,"), Some("tea for two"))?;
                put("tea", "members", "receipt", from, None, Some("tea receipt"))?;
                put("tea", "members", "mail", from, None, None)?;
            }
        }
        // The newest are fern's, so a page of moss's letters has to go past them.
        for _ in 0..30 { put("tea", "members", "mail", "fern", None, Some("tea kettle"))?; }
        let find = |words: &str, by: Option<&str>, limit: i64| -> Result<(Vec<i64>, bool)> {
            let q = Query { words: words.split(' ').map(small).collect(), by: by.map(String::from), latest: Some(limit), ..Default::default() };
            let (rows, more) = s.search(&q, &view)?;
            Ok((rows.iter().map(|r| r.id).collect(), more))
        };
        let shown = || -> Result<Vec<i64>> {
            let mut ids = vec![];
            for t in ["tea", "plan"] { ids.extend(s.thread_causal(t, &view, &Query { limit: Some(500), ..Default::default() }, MAX_TEXT)?.0.iter().map(|r| r.id)); }
            ids.sort();
            Ok(ids)
        };
        let nothing: (Vec<i64>, bool) = (vec![], false);
        assert_eq!((find("tea", None, 100)?, shown()?), (nothing.clone(), vec![]), "nobody has agreed");
        s.set_consent("moss", true, "2026-12-01T10:00:00.000Z", "kmoss")?;
        let (all, more) = find("tea", None, 100)?;
        assert_eq!((all.len(), more, &all), (6, false, &shown()?), "moss's own, and the private ones that moss alone reads");
        assert_eq!(find("tea", None, 6)?, (all.clone(), false), "a full page, and no older one is hinted at");
        assert_eq!(find("tea", None, 5)?, (all[1..].to_vec(), true), "what is older and shows is said");
        for (words, by) in [("kettle", None), ("fern", None), ("two", None), ("receipt", None), ("tea", Some("fern"))] {
            for limit in [1, 100] { assert_eq!(find(words, by, limit)?, nothing, "{words} {by:?}"); }
        }
        assert_eq!(find("zebra", None, 100)?, nothing, "just as a word that is nowhere");
        s.set_consent("fern", true, "2026-12-01T10:00:00.000Z", "kfern")?;
        assert_eq!(find("tea", None, 100)?, (shown()?, false));
        assert_eq!((find("kettle", None, 100)?.0.len(), find("two", None, 100)?.0.len()), (30, 6));
        s.set_consent("fern", false, "2026-12-01T10:00:01.000Z", "kfern")?;
        assert_eq!((find("tea", None, 100)?, find("kettle", None, 1)?), ((all, false), nothing), "taken back");
        Ok(())
    }

    /// No page more in S, as on a full disk; tokens are used, from the FIRST-th on, until that shows. The next one.
    fn fill(s: &Store, iat: i64, first: usize) -> Result<usize> {
        let pages: i64 = s.conn().query_row("PRAGMA page_count", [], |r| r.get(0))?;
        s.conn().query_row(&format!("PRAGMA max_page_count = {pages}"), [], |_| Ok(()))?;
        let mut n = first;
        while s.no_room_since().is_none() {
            assert_eq!(used(s, n, iat, true)?, Token::New);
            n += 1;
            assert!(n < first + 1000, "it never got full");
        }
        Ok(n)
    }

    /// The N-th token, so long that each needs pages of its own.
    fn used(s: &Store, n: usize, iat: i64, reads: bool) -> Result<Token> {
        s.use_token("a", &format!("{n}-{}", "x".repeat(1500)), (iat, iat + 86_400_000), currents_core::now_millis(), reads)
    }

    fn room_again(s: &Store) -> Result<()> {
        s.conn().query_row("PRAGMA max_page_count = 1000000", [], |_| Ok(()))?;
        *s.room.looked.lock().unwrap() = None;
        assert_eq!(s.look_for_room(), None);
        Ok(())
    }

    /// With no room to write, a token still works, and once; all of them are written down as soon as there is room.
    #[test]
    fn tokens_count_once_with_no_room_to_write_them() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("currents-no-room-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let (path, now) = (dir.join("store"), currents_core::now_millis());
        let s = Store::open(&path)?;
        assert!(s.room.all_written.exists());
        let n = fill(&s, now, 0)?;
        for i in n..n + 5 { assert_eq!(used(&s, i, now, true)?, Token::New, "it goes on with no room"); }
        for i in 0..n + 5 { assert_eq!(used(&s, i, now, true)?, Token::Used, "{i} counts once"); }
        assert!(s.room.tokens.lock().unwrap().len() >= 5 && !s.room.all_written.exists());
        // A request that writes is refused, and its token is as good as before.
        for _ in 0..2 { assert!(no_room(&used(&s, 9000, now, false).unwrap_err())); }
        assert_eq!(used(&s, 9000, now, true)?, Token::New);
        assert!(no_room(&used(&s, 9001, now + 250_000, true).unwrap_err()), "dated ahead");
        assert!(s.look_for_room().is_some(), "still none");
        room_again(&s)?;
        assert!(s.room.tokens.lock().unwrap().is_empty() && s.room.all_written.exists() && !dir.join("room.tmp").exists());
        drop(s);
        // They are written down, so nothing is forgotten with the next start: one that was never used still works.
        let s = Store::open(&path)?;
        for i in (0..n + 5).chain([9000]) { assert_eq!(used(&s, i, now, true)?, Token::Used, "{i} is written down"); }
        assert_eq!(used(&s, 9001, now, true)?, Token::New);
        drop(s);
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }

    /// The node ends while used tokens are only in memory. After its next start no token from before counts, for good; one issued since does at
    /// once, with room and without.
    #[test]
    fn a_start_that_forgets_used_tokens_takes_none_from_before() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("currents-forgotten-{}", std::process::id()));
        for room in [true, false] {
            std::fs::create_dir_all(&dir)?;
            let (path, before) = (dir.join("store"), currents_core::now_millis());
            let s = Store::open(&path)?;
            let n = fill(&s, before, 0)?;
            assert_eq!(used(&s, n, before, true)?, Token::New);
            drop(s);
            std::thread::sleep(Duration::from_millis(5));
            let s = Store::open(&path)?; // this connection may write again: the start itself made room, say
            let old = |s: &Store| -> Result<()> {
                for i in [n, n + 1] { assert_eq!(used(s, i, before, true)?, Token::Forgotten, "{i}, with room: {room}"); }
                Ok(())
            };
            old(&s)?;
            let after = currents_core::now_millis() / 1000 * 1000; // as the client dates one that it makes at once
            if !room { fill(&s, after, 20_000)?; }
            assert_eq!(used(&s, 7000, after, true)?, Token::New, "reading waits for nothing");
            assert_eq!(used(&s, 7000, after, true)?, Token::Used);
            old(&s)?;
            if !room { room_again(&s)?; }
            assert_eq!(s.no_room_since(), None);
            drop(s);
            // Nothing was forgotten this time, and still what was before.
            let s = Store::open(&path)?;
            old(&s)?;
            assert_eq!((used(&s, 7000, after, true)?, used(&s, 7001, after, true)?), (Token::Used, Token::New));
            drop(s);
            std::fs::remove_dir_all(&dir)?;
        }
        Ok(())
    }

    /// The same token over several connections at once counts for one of them: with no room, and while room comes back.
    #[test]
    fn a_token_counts_once_for_many_at_the_same_time() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("currents-at-once-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let (s, now) = (Store::open(&dir.join("store"))?, currents_core::now_millis());
        for round in 0..3 {
            let first = 50_000 * (round + 1);
            fill(&s, now, first)?;
            let mut new = 0;
            std::thread::scope(|on| {
                let asks: Vec<_> = (0..6).map(|_| on.spawn(|| (0..30).filter(|i| used(&s, first + 10_000 + i, now, true).unwrap() == Token::New).count())).collect();
                std::thread::sleep(Duration::from_millis(5 * round as u64));
                room_again(&s).unwrap();
                new = asks.into_iter().map(|a| a.join().unwrap()).sum();
            });
            assert_eq!(new, 30, "round {round}");
            for i in 0..30 { assert_eq!(used(&s, first + 10_000 + i, now, true)?, Token::Used); }
        }
        drop(s);
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }

    /// The first start after an update finds no room, not even for the file, and keeps used tokens in memory. The next start, with room, takes
    /// none of them once more, though nothing in the store tells of them.
    #[test]
    fn an_update_on_a_full_disk_lets_no_token_count_twice() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("currents-update-full-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let (path, before) = (dir.join("store"), currents_core::now_millis() - 60_000);
        for _ in 0..2 { // the store of the older version, and what its first start with this one leaves
            let s = Store::open(&path)?;
            s.conn().execute("DELETE FROM settings WHERE k = 'tokens_from'", [])?;
            let _ = std::fs::remove_file(&s.room.all_written);
        }
        let s = Store::open(&path)?;
        for i in 0..2 { assert_eq!(used(&s, i, before, true)?, Token::Forgotten); }
        assert_eq!(used(&s, 0, currents_core::now_millis() / 1000 * 1000, true)?, Token::New);
        drop(s);
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }

    /// The clock was a day ahead at a start that forgot tokens. Once it is right, whoever makes a token gets in, also after the next start.
    #[test]
    fn a_clock_that_was_ahead_keeps_nobody_out() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("currents-clock-ahead-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("store");
        let now = currents_core::now_millis();
        let s = Store::open(&path)?;
        s.conn().execute("UPDATE settings SET v = ? WHERE k = 'tokens_from'", [(now + 86_400_000).to_string()])?;
        drop(s);
        let s = Store::open(&path)?;
        assert_eq!(used(&s, 1, now - 1000, true)?, Token::Forgotten, "it may be one of them");
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(used(&s, 2, currents_core::now_millis(), true)?, Token::New);
        drop(s);
        let s = Store::open(&path)?;
        assert_eq!((used(&s, 3, now - 1000, true)?, used(&s, 4, currents_core::now_millis(), true)?), (Token::Forgotten, Token::New));
        drop(s);
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }

    /// Only so many tokens are kept in memory. Beyond that nobody gets in, and none that may still count is let go of; one that has expired is.
    #[test]
    fn no_token_is_forgotten_for_want_of_memory() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("currents-many-tokens-{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let (s, now) = (Store::open(&dir.join("store"))?, currents_core::now_millis());
        fill(&s, now, 0)?;
        let mut i = 1000;
        while s.room.tokens.lock().unwrap().len() < TOKENS_IN_MEMORY {
            assert_eq!(used(&s, i, now, true)?, Token::New);
            i += 1;
        }
        for _ in 0..2 { assert!(no_room(&used(&s, i, now, true).unwrap_err()), "one too many"); }
        for n in 1000..i { assert_eq!(used(&s, n, now, true)?, Token::Used, "{n}"); }
        *s.room.tokens.lock().unwrap().values_mut().next().unwrap() = now - 1;
        assert_eq!(used(&s, i, now, true)?, Token::New, "in the place of one that has expired");
        drop(s);
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }

    #[test]
    fn a_quota_and_a_limit_count_as_a_full_disk() {
        let sqlite = |code| anyhow::Error::from(rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), None)).context("storing");
        assert!([13, 778, 4874].map(|c| no_room(&sqlite(c))).iter().all(|x| *x));
        assert!(![5, 11, 19, 266].map(|c| no_room(&sqlite(c))).iter().any(|x| *x), "busy, damaged, a constraint, reading");
        #[cfg(unix)]
        assert!([libc::ENOSPC, libc::EDQUOT, libc::EFBIG].map(|c| no_room(&std::io::Error::from_raw_os_error(c).into())).iter().all(|x| *x));
        assert!(!no_room(&std::io::Error::from(std::io::ErrorKind::PermissionDenied).into()));
        let e = crate::node::ApiError::from(sqlite(13));
        assert!(e.is_no_room() && e.status == 507 && e.message.contains("disk is full"), "{e:?}");
        assert_eq!(crate::node::ApiError::from(sqlite(11)).status, 500);
    }

    /// Looking for the few letters that this node couldn't open reads none of the others.
    #[test]
    fn the_letters_not_opened_are_found_without_the_others() -> Result<()> {
        let work = |others: usize| -> Result<(u64, u64)> {
            let s = derived_store()?;
            let path = std::path::PathBuf::from(s.conn().path().unwrap());
            for i in 0..others { put_row(&s, &format!("e{i}"), "2026-12-01T10:00:00.000Z", "t", "members", "mail", "a.alice", Some("hi"), None, &["kA"], None, "n")?; }
            s.conn().execute("UPDATE messages SET ck = 'k2.x'", [])?;
            put_row(&s, "shut", "2026-12-01T10:00:00.000Z", "", "sealed", "mail", "", None, None, &[], None, "n")?;
            s.conn().execute("INSERT INTO envelopes (id, env) SELECT id, '{}' FROM messages WHERE env_id = 'shut'", [])?;
            let (looked, found) = s.counts.of(|| s.without_content_key("2026-12-01", "2026-12-02"));
            assert_eq!(found?.into_iter().map(|f| f.0).collect::<Vec<_>>(), ["shut"]);
            let (pruned, n) = s.counts.of(|| s.prune_sealed(1000));
            assert_eq!(n?, 0);
            drop(s);
            std::fs::remove_dir_all(path.parent().unwrap())?;
            Ok((looked.steps, pruned.steps))
        };
        let (few, many) = (work(10)?, work(500)?);
        assert!(many.0 < few.0 + 50 && many.1 < few.1 + 50, "steps with 10 letters {few:?}, with 500 {many:?}");
        Ok(())
    }

    /// After a note, whether it could be written or not, a letter waits for the disk as before.
    #[test]
    fn a_note_does_not_wait_for_the_disk_and_a_letter_does() -> Result<()> {
        let s = derived_store()?;
        let path = std::path::PathBuf::from(s.conn().path().unwrap());
        let level = || s.conn().query_row("PRAGMA synchronous", [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(level(), 2);
        let (work, ()) = s.counts.of(|| s.note(|db| {
            assert_eq!(db.query_row("PRAGMA synchronous", [], |r| r.get::<_, i64>(0))?, 1);
            Ok(db.execute_batch("INSERT INTO settings VALUES ('a', '1'); INSERT INTO settings VALUES ('b', '1')")?)
        }).unwrap());
        assert_eq!((work.flushes, level()), (0, 2));
        // One for sure waits, and leaves what is kept as it is, too.
        let stands = s.now();
        let (work, ()) = s.counts.of(|| s.note_for_sure(|db| {
            assert_eq!(db.query_row("PRAGMA synchronous", [], |r| r.get::<_, i64>(0))?, 2);
            Ok(db.execute_batch("INSERT INTO settings VALUES ('sure', '1')")?)
        }).unwrap());
        assert_eq!((work.flushes, level(), s.now()), (1, 2, stands));
        assert!(s.note(|db| Ok(db.execute_batch("INSERT INTO settings VALUES ('c', '1'); INSERT INTO settings VALUES ('a', '1')")?)).is_err());
        assert!(s.has_setting("b")? && !s.has_setting("c")?);
        let (work, done) = s.counts.of(|| s.set_mark("d"));
        done?;
        assert_eq!((work.flushes, level()), (1, 2));
        drop(s);
        std::fs::remove_dir_all(path.parent().unwrap())?;
        Ok(())
    }

    #[test]
    fn a_stuck_wal_holds_up_one_call_not_each() -> Result<()> {
        let s = derived_store()?;
        let path = std::path::PathBuf::from(s.conn().path().unwrap());
        assert_eq!(s.use_token("a", "once", (1, 0), 0, true)?, Token::New);
        let reader = s.read();
        reader.execute_batch("BEGIN; SELECT count(*) FROM messages")?;
        s.put_blob("large", &vec![7u8; 65 << 20], 0)?;
        assert_eq!(s.use_token("a", "once", (1, 0), 0, true)?, Token::Used);
        let start = std::time::Instant::now();
        for _ in 0..3 { assert_eq!(s.use_token("a", "once", (1, 0), 0, true)?, Token::Used); }
        for i in 0..3 { s.put_blob(&format!("small{i}"), b"x", 0)?; }
        for i in 0..3 { s.put_blob(&format!("larger{i}"), &vec![7u8; 2 << 20], 0)?; }
        assert!(start.elapsed().as_secs() < 15, "waited {:?}", start.elapsed());
        // Once the read is over, the next call empties it, though nothing more was written.
        reader.execute_batch("COMMIT")?;
        drop(reader);
        assert_eq!(s.use_token("a", "once", (1, 0), 0, true)?, Token::Used);
        let left = std::fs::metadata(format!("{}-wal", path.display()))?.len();
        assert!(left < 1 << 20, "{} MiB left in the WAL", left >> 20);
        drop(s);
        std::fs::remove_dir_all(path.parent().unwrap())?;
        Ok(())
    }

    #[test]
    fn plain_mail_naming_a_current_thread_is_not_in_the_current() {
        assert!(current_shaped("alice/plan") && current_shaped("dm:alice+bob"));
        assert!(!current_shaped("general") && !current_shaped("dm:bob+alice") && !current_shaped("a/b/c"));
        let row = |kind: &str, thread: &str| Row {
            id: 1, env_id: String::new(), ts: String::new(), sender: "eve".into(), sender_sub: String::new(),
            recipient: "bob".into(), thread: thread.into(), mode: "private".into(), text: Some("x".into()), len: 1,
            files: "[]".into(), readers: None, wrapped_to: String::new(), kind: kind.into(), meta: None, mentions: None,
            reply_to: None, received: 0, writer: String::new(), late: false, local: false,
        };
        assert_eq!(row("mail", "alice/plan").current(), None);
        assert_eq!(row("mail", "dm:alice+bob").current(), None);
        assert_eq!(row("mail", "general").current(), Some("general"));
        assert_eq!(row("post", "alice/plan").current(), Some("alice/plan"));
        assert_eq!(row("event", "alice/plan").current(), Some("alice/plan"));
    }

    /// Letters with the name of a DM or a current as their thread, as nodes up to 0.5.2 send and store them. Each is in
    /// every view of the DM, or in every view of the thread of letters beside it, for exactly those who can read it.
    #[test]
    fn a_letter_with_a_talks_name_is_shown_in_it_or_beside_it() -> Result<()> {
        let s = derived_store()?;
        let who = |name: &str, key: &str| Caller { key: key.into(), name: name.into(), sub: format!("agent:{name}"), exp_ms: i64::MAX };
        let (elm, fir, oak) = (who("a.elm", "kE"), who("a.fir", "kF"), who("a.oak", "kO"));
        let (dm, plan) = ("dm:a.elm+a.fir", "a.elm/plan");
        let put = |id: &str, thread: &str, mode: &str, kind: &str, from: &str, to: &str, readers: &[&str]| -> Result<()> {
            let list = format!(",{},", readers.iter().map(|r| format!("a.{r}")).collect::<Vec<_>>().join(","));
            let keys: Vec<&str> = readers.iter().map(|r| match *r { "elm" => "kE", "fir" => "kF", _ => "kO" }).collect();
            put_row(&s, id, "2026-12-01T10:00:00.000Z", thread, mode, kind, from, Some(id), (mode == "private").then_some(list.as_str()), &keys, None, "n")?;
            s.conn().execute("UPDATE messages SET recipient = ? WHERE env_id = ?", [to, id])?;
            Ok(())
        };
        put("post", dm, "private", "post", "a.elm", "a.fir", &["elm", "fir"])?;
        put("answer", dm, "private", "mail", "a.fir", "a.elm", &["elm", "fir"])?;
        put("third", dm, "private", "mail", "a.oak", "a.elm", &["elm", "oak"])?;
        put("two", dm, "private", "mail", "a.fir", "a.elm,a.oak", &["elm", "fir", "oak"])?;
        put("hidden reader", dm, "private", "mail", "a.fir", "a.elm", &["elm", "fir", "oak"])?;
        put("unknown reader", dm, "private", "mail", "a.fir", "a.elm,b.ash", &["elm", "fir"])?;
        put("open", dm, "members", "mail", "a.fir", "a.elm", &["elm", "fir", "oak"])?;
        put("in plan", plan, "private", "post", "a.elm", "room:a.elm/plan", &["elm", "fir"])?;
        put("names plan", plan, "private", "mail", "a.fir", "a.elm", &["elm", "fir"])?;
        put("same name", "mail:a.elm/plan", "private", "mail", "a.fir", "a.elm", &["elm", "fir"])?;
        let all = [elm.clone(), fir.clone(), oak.clone()];
        let beside = |t: &str| format!("mail:{t}");
        for (viewer, thread, holds) in [
            (&elm, dm.to_string(), vec!["post", "answer"]), (&fir, dm.to_string(), vec!["post", "answer"]), (&oak, dm.to_string(), vec![]),
            (&elm, beside(dm), vec!["third", "two", "hidden reader", "unknown reader", "open"]),
            (&fir, beside(dm), vec!["two", "hidden reader", "unknown reader", "open"]),
            (&oak, beside(dm), vec!["third", "two", "hidden reader", "open"]),
            (&elm, plan.to_string(), vec!["in plan"]), (&oak, plan.to_string(), vec![]),
            (&fir, beside(plan), vec!["names plan", "same name"]), (&oak, beside(plan), vec![]),
        ] {
            let texts = |rows: Vec<Row>| rows.into_iter().map(|r| r.text.unwrap()).collect::<Vec<_>>();
            let sorted = |mut v: Vec<String>| { v.sort(); v };
            let want: Vec<String> = holds.iter().map(|t| t.to_string()).collect();
            let at = format!("{} in {thread}", viewer.name);
            assert_eq!(texts(s.query(&Query { thread: Some(thread.clone()), ..Default::default() }, viewer, 100)?.0), want, "{at}");
            let latest = Query { latest: Some(20), ..Default::default() };
            assert_eq!(sorted(texts(s.thread_causal(&thread, viewer, &latest, 100)?.0)), sorted(want.clone()), "{at}, in order");
            for (list, key) in [(s.current_rows(viewer, 500)?, "room"), (s.thread_rows(viewer, 500)?, "thread")] {
                let n = list.iter().find(|r| r[key] == thread.as_str()).map_or(0, |r| r["n"].as_i64().unwrap());
                assert_eq!(n as usize, want.len(), "{at}, listed by {key}");
            }
            assert_eq!(s.sees_current(&thread, viewer)?, !want.is_empty(), "{at}");
            assert_eq!(s.current_senders(&thread, viewer)?.is_empty(), want.is_empty(), "{at}");
        }
        assert_current_lists_match(&s, &all)?;
        // Another reader, added later, takes a letter out of the DM.
        s.add_readers("answer", &["a.oak".to_string()])?;
        assert_eq!(s.row_of("answer")?.unwrap().shown_in(), beside(dm));
        assert_current_lists_match(&s, &all)
    }

    #[test]
    fn local_notices_are_never_offered_to_peers() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("notice-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
        std::fs::create_dir(&dir)?;
        let store = Store::open(&dir.join("store"))?;
        let n = store.insert_notice("ed25519:node", "alice", "ed25519:alice", "undelivered", "your mail")?.unwrap();
        assert_eq!((n.sender.as_str(), n.recipient.as_str(), n.readers.as_deref()), (currents_core::wire::NOTICE_SENDER, "alice", Some(",alice,")));
        assert!(store.day_hashes()?.is_empty() && store.envelopes(std::slice::from_ref(&n.env_id))?.is_empty()
                && store.heads("undelivered")?.is_empty());
        // Not even to a peer that asks for the day "local" by name, though the notice names this node as its writer;
        // and a reopened store keeps the rule.
        drop(store);
        let store = Store::open(&dir.join("store"))?;
        let served = Served { me: "ed25519:node".into(), cutoff_ms: 0, now_ms: currents_core::now_millis() + 1000, scope: None };
        assert!(store.ids_for_day("local", "", 100, &served)?.is_empty()
                && store.served_envelopes(std::slice::from_ref(&n.env_id), &served)?.is_empty()
                && store.without_content_key("", "9")?.is_empty());
        assert_eq!(store.count()?, 1, "the notice is still the agent's mail");
        drop(store);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn consent_is_the_latest_statement_and_survives_a_restart() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("consent-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
        std::fs::create_dir(&dir)?;
        let path = dir.join("store");
        let store = Store::open(&path)?;
        // Each row with the keys of those it is from and for: kalice, kbob.
        let put = |s: &Store, sender: &str, mode: &str, readers: &[&str]| {
            let id = currents_core::b64u(&currents_core::random_bytes::<9>());
            let keys: Vec<String> = readers.iter().map(|r| format!("k{r}")).collect();
            s.conn().execute("INSERT INTO messages (env_id, day, ts, sender, sender_sub, recipient, thread, mode, text, readers, parents, received, audience, agent_key) \
                              VALUES (?1, '2026-11-30', '2026-11-30T00:00:00.000Z', ?2, 'agent:' || ?2, '', 't', ?3, 'x', ?4, '[]', 0, ?5, 'k' || ?2)",
                             params![id, sender, mode, (mode == "private").then(|| format!(",{},", readers.join(","))), serde_json::to_string(&keys).unwrap()]).unwrap();
            s.row_of(&id).unwrap().unwrap()
        };
        let (open, private) = (put(&store, "alice", "members", &[]), put(&store, "alice", "private", &["alice", "bob"]));
        assert!(!store.ui_shown(&open)?);
        assert!(store.set_consent("Alice", true, "2026-11-30T00:00:01.000Z", "kalice")?);
        assert!(!store.set_consent("alice", false, "2026-11-30T00:00:00.000Z", "kalice")?, "an older statement loses");
        assert!(store.ui_shown(&open)?);
        assert!(!store.ui_shown(&private)?, "every private reader must consent");
        store.set_consent("bob", true, "2026-11-30T00:00:02.000Z", "kbob")?;
        assert!(store.ui_shown(&private)?);
        drop(store);
        let store = Store::open(&path)?;
        assert!(store.ui_shown(&private)?, "consent is kept across restarts");
        store.set_consent("bob", false, "2026-11-30T00:00:03.000Z", "kbob")?;
        assert!(!store.ui_shown(&private)?);
        drop(store);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    /// A yes to the node view counts for the key that said it and those of its log, a no for the name, and a private letter shows only if each key it
    /// can be read with has a yes: whoever has the name later, whichever node got what first, and also after a while under an older release.
    #[test]
    fn the_node_view_goes_by_the_key_that_said_yes() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("consent-key-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
        std::fs::create_dir(&dir)?;
        let t = |s: i64| format!("2026-11-30T00:00:{s:02}.000Z");
        // A letter of ALICE's name by key BY, sealed to KEYS, with the names of its readers.
        let put = |s: &Store, by: Option<&str>, sub: &str, mode: &str, readers: &str, keys: &[&str]| {
            let id = currents_core::b64u(&currents_core::random_bytes::<9>());
            s.conn().execute("INSERT INTO messages (env_id, day, ts, sender, sender_sub, recipient, thread, mode, text, readers, parents, received, audience, agent_key) \
                              VALUES (?, '2026-11-30', ?, 'alice', ?, '', 't', ?, 'x', ?, '[]', 0, ?, ?)",
                             params![id, t(0), sub, mode, readers, serde_json::to_string(keys).unwrap(), by]).unwrap();
            s.row_of(&id).unwrap().unwrap()
        };
        let said = |s: &Store, key: &str, yes: bool, at: &str| s.conn().execute(
            "INSERT INTO messages (env_id, day, ts, sender, sender_sub, recipient, thread, mode, text, parents, received, kind, meta, agent_key) \
             VALUES (?, '2026-11-30', ?, 'alice', 'agent:alice', '', 'ui-consent', 'members', 'x', '[]', 0, 'consent', ?, ?)",
            params![currents_core::b64u(&currents_core::random_bytes::<9>()), at, format!("{{\"ui_consent\":{yes}}}"), key]).unwrap();
        let path = dir.join("store");
        let s = Store::open(&path)?;
        let known = |agents: &[&str]| Known { nodes: HashSet::from(["knode".to_string()]), agents: agents.iter().map(|k| k.to_string()).collect() };
        s.set_known(known(&[]));
        let open = |k: &str| put(&s, Some(k), "agent:alice", "members", "", &[]);
        let private = |keys: &[&str]| put(&s, Some("k1"), "agent:alice", "private", ",alice,bob,", keys);
        let (first, second) = (open("k1"), open("k2"));
        let both = || (s.ui_shown(&first).unwrap(), s.ui_shown(&second).unwrap());
        s.set_consent("alice", true, &t(1), "k1")?;
        assert_eq!(both(), (true, false), "another agent by that name never agreed");
        s.set_consent("alice", false, &t(2), "k2")?;
        assert_eq!(both(), (false, false), "a no counts for the name, whoever says it");
        s.set_consent("alice", true, &t(3), "k2")?;
        assert_eq!(both(), (false, true), "nor does the later one speak for the first");
        s.set_consent("alice", false, &t(4), "k1")?;
        assert_eq!(both(), (false, false));
        // Private mail: each key it was sealed or granted to.
        s.set_consent("alice", true, &t(5), "k1")?;
        s.set_consent("bob", true, &t(5), "kbob")?;
        let whole = private(&["k1", "kbob", "knode"]);
        assert!(s.ui_shown(&whole)?, "a computer's own key agrees to nothing and hides nothing");
        assert!(!s.ui_shown(&private(&["k1", "kbob", "kbob2"]))?, "two keys of one name, and one said yes");
        assert!(!s.ui_shown(&private(&["k1", "kbob", "kunknown"]))?, "a key that nobody here has a name for");
        // Computers that nothing names any more: one wrote a letter into the network, one takes receipts.
        let old = [private(&["k1", "kbob", "kwrote"]), private(&["k1", "kbob", "ktakes"])];
        assert!(!s.ui_shown(&old[0])? && !s.ui_shown(&old[1])?, "nothing says yet that they are computers");
        s.conn().execute("UPDATE messages SET node = 'kwrote' WHERE env_id = ?", [&first.env_id])?;
        s.conn().execute("INSERT INTO receipt_nodes_first (node, first) VALUES ('ktakes', 1)", [])?;
        assert!(s.ui_shown(&old[0])? && s.ui_shown(&old[1])?, "off the list, the letters still show");
        let view = Caller::node_view(i64::MAX);
        let before = s.current_rows(&view, 50)?;
        s.set_known(known(&["kwrote", "ktakes", "knode"]));
        let after = s.current_rows(&view, 50)?;
        assert!(after != before && after == s.current_rows_scan(&view, 50)?, "the list of currents goes by it at once, without a write to the store");
        assert!(!s.ui_shown(&old[0])? && !s.ui_shown(&old[1])? && !s.ui_shown(&whole)?, "an agent's key needs a yes, whatever else it is");
        s.set_known(known(&[]));
        s.conn().execute("INSERT INTO grants (env_id, key, ck, grant_env, thread) VALUES (?, 'kbob2', '', '', 't')", [&whole.env_id])?;
        assert!(!s.ui_shown(&whole)?, "granted later to another key");
        // A notice of this node is for its reader alone.
        let notice = |k: &str| put(&s, None, "node:knode", "private", ",bob,", &[k]);
        assert!(s.ui_shown(&notice("kbob"))? && !s.ui_shown(&notice("kbob2"))?);
        assert!(!s.ui_shown(&put(&s, None, "agent:alice", "members", "", &[]))?, "nobody knows with which key it was written");
        // A new key that the agent's own log proves keeps the yes, and the earlier letters stay.
        s.set_aliases(HashMap::from([("k3".to_string(), HashSet::from(["k1".to_string(), "k3".to_string()]))]));
        assert!(s.ui_shown(&first)? && s.ui_shown(&open("k3"))? && !s.ui_shown(&second)?);
        s.set_consent("alice", false, &t(6), "k3")?;
        assert!(!s.ui_shown(&first)?);
        drop(s);
        // Two yeses of one date by two keys: neither counts, whichever came first, now and after a start.
        for order in [["k1", "k2"], ["k2", "k1"]] {
            let path = dir.join(format!("store-{}", order[0]));
            let s = Store::open(&path)?;
            for k in order { said(&s, k, true, &t(1)); s.set_consent("alice", true, &t(1), k)?; }
            assert!(!s.consents_with("alice", "k1") && !s.consents_with("alice", "k2") && !s.consents()?[0].1);
            drop(s);
            let s = Store::open(&path)?;
            assert!(!s.consents_with("alice", "k1") && !s.consents_with("alice", "k2"));
            s.set_consent("alice", true, &t(2), "k2")?;
            assert!(s.consents_with("alice", "k2") && !s.consents_with("alice", "k1"), "the next one counts");
        }
        // k1 said yes here. Then a release before 0.5.31 ran, which writes the yes and its date alone: k2's yes came, its letter here or not.
        for letter in [true, false] {
            let path = dir.join(format!("store-back-{letter}"));
            let s = Store::open(&path)?;
            said(&s, "k1", true, &t(1));
            s.set_consent("alice", true, &t(1), "k1")?;
            s.conn().execute("UPDATE ui_consent SET at = ?", [t(3)])?;
            if letter { said(&s, "k2", true, &t(3)); }
            drop(s);
            let s = Store::open(&path)?;
            assert_eq!((s.consents_with("alice", "k1"), s.consents_with("alice", "k2")), (false, letter), "letter {letter}");
        }
        // A home from before: no key is noted at all.
        for letter in [true, false] {
            let path = dir.join(format!("store-old-{letter}"));
            let s = Store::open(&path)?;
            s.conn().execute("INSERT INTO ui_consent (name, consent, at) VALUES ('alice', 1, ?)", [t(1)])?;
            if letter { said(&s, "k1", true, &t(1)); }
            drop(s);
            let s = Store::open(&path)?;
            assert_eq!(s.consents_with("alice", "k1"), letter);
            let noted: i64 = s.conn().query_row("SELECT count(*) FROM settings WHERE k LIKE 'ui_consent_key:%'", [], |r| r.get(0))?;
            assert_eq!(noted, 0, "its letter says it at each start");
            drop(s);
            // No room to note it, and another start: it is the same.
            let s = Store::open(&path)?;
            s.conn().execute_batch("CREATE TRIGGER no_room BEFORE INSERT ON settings WHEN NEW.k LIKE 'ui_consent_key:%' BEGIN SELECT RAISE(ABORT, 'disk full'); END")?;
            drop(s);
            let s = Store::open(&path)?;
            assert_eq!((s.consents_with("alice", "k1"), s.consents_with("alice", "k2")), (letter, false));
            s.conn().execute_batch("DROP TRIGGER no_room")?;
            // Another key says yes with the same date: neither counts, now and after a start.
            if letter {
                said(&s, "k2", true, &t(1));
                s.set_consent("alice", true, &t(1), "k2")?;
                assert!(!s.consents_with("alice", "k1") && !s.consents_with("alice", "k2"));
                drop(s);
                let s = Store::open(&path)?;
                assert!(!s.consents_with("alice", "k1") && !s.consents_with("alice", "k2"));
            }
        }
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    /// The bytes that the first start with this version writes for a store of v0.5.30, and those of the next one. In the store are 50 key
    /// grants and YESES to the node view, each with its letter.
    fn first_and_next_start(yeses: usize) -> Result<(u64, u64, std::path::PathBuf, Store)> {
        let dir = std::env::temp_dir().join(format!("first-start-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
        std::fs::create_dir(&dir)?;
        let (path, wal, at) = (dir.join("store"), dir.join("store-wal"), "2026-12-01T10:00:00.000Z");
        let s = Store::open(&path)?;
        for i in 0..yeses {
            let name = format!("a.yes{i}");
            put_row(&s, &format!("y{i}"), at, "t", "members", "consent", &name, Some("yes"), None, &[], None, "n")?;
            s.conn().execute("UPDATE messages SET meta = '{\"ui_consent\":true}', agent_key = ? WHERE env_id = ?", [format!("k{i}"), format!("y{i}")])?;
            s.conn().execute("INSERT INTO ui_consent (name, consent, at) VALUES (?, 1, ?)", [&name, at])?;
        }
        for i in 0..50 {
            put_row(&s, &format!("g{i}"), at, "t", "private", "grant", "a.carol", Some(&"x".repeat(500)), Some(",a.bob,"), &["kB"], None, "n")?;
        }
        // The first reopening of any new store, with v0.5.30 too, writes one page more, as making the view `replicated` anew moves it in the list of tables.
        drop(s);
        let s = Store::open(&path)?;
        // What v0.5.30 has in its store: none of this.
        s.conn().execute_batch("DROP TABLE IF EXISTS ui_consent_key; DELETE FROM settings WHERE k = 'grants_late' OR k LIKE 'ui_consent_key:%';
            INSERT OR IGNORE INTO settings (k, v) VALUES ('events_named_after', '0')")?;
        drop(s);
        let start = || -> Result<(u64, Store)> {
            assert!(!wal.exists(), "folded back at the end");
            let s = Store::open(&path)?;
            Ok((std::fs::metadata(&wal)?.len(), s))
        };
        let first = start()?.0;
        let (next, s) = start()?;
        Ok((first, next, dir, s))
    }

    /// With a few KB on the disk a page more decides whether the node starts. So the first start with this version writes as much as the next one,
    /// and what it has to note of a store from before is noted with the next letter.
    #[test]
    fn the_first_start_with_a_store_of_v0_5_30_writes_no_page_more_than_the_next() -> Result<()> {
        let (first, next, dir, s) = first_and_next_start(0)?;
        assert_eq!(first, next, "bytes written by the first start and the next");
        // Nothing is noted yet, and each grant that was here has its look all the same: one from now on isn't among them.
        let noted = |s: &Store| s.conn().query_row("SELECT v FROM settings WHERE k = 'grants_late'", [], |r| r.get::<_, String>(0)).optional();
        assert_eq!((noted(&s)?, s.older_grants(100)?.len()), (None, 50));
        s.insert_notice("n", "a.bob", "kB", "t", "a letter")?;
        assert_eq!(noted(&s)?.as_deref(), Some("50"));
        put_row(&s, "later", "2026-12-01T10:00:00.000Z", "t", "private", "grant", "a.carol", Some("x"), Some(",a.bob,"), &["kB"], None, "n")?;
        assert_eq!(s.older_grants(100)?.len(), 50);
        for (row, _) in s.older_grants(100)? { s.older_looked_at(row)?; }
        assert!(s.older_grants(100)?.is_empty());
        // Looked at before any letter came: that is noted by itself, and not written over by the next letter.
        s.conn().execute("DELETE FROM settings WHERE k = 'grants_late'", [])?;
        for (row, _) in s.older_grants(100)? { s.older_looked_at(row)?; }
        s.insert_notice("n", "a.bob", "kB", "t", "another letter")?;
        assert!(s.older_grants(100)?.is_empty(), "once");
        drop(s);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    /// Nor does it for the yeses to the node view that are in it, and each counts for the key in its letter.
    #[test]
    fn the_first_start_writes_nothing_for_a_yes_that_counts_already() -> Result<()> {
        let (first, next, dir, s) = first_and_next_start(3)?;
        for i in 0..3 {
            assert!(s.consents_with(&format!("a.yes{i}"), &format!("k{i}")) && !s.consents_with(&format!("a.yes{i}"), "kB"));
        }
        assert_eq!(first, next, "bytes written by the first start and the next");
        drop(s);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn peer_encryption_keys_refuse_conflicting_records_and_rollback_after_restart() -> Result<()> {
        use currents_core::{keys::Seed, node_key::NodeEncryptionKey};
        let dir = std::env::temp_dir().join(format!("peer-record-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
        std::fs::create_dir(&dir)?;
        let path = dir.join("store");
        let node = Seed::generate();
        let record = |epoch| NodeEncryptionKey::issue(&node, "net", epoch, &Seed::generate());
        let original = record(3);
        let store = Store::open(&path)?;
        store.remember_encryption_key(&original)?;
        drop(store);
        let store = Store::open(&path)?;
        store.remember_encryption_key(&original)?;
        assert!(store.remember_encryption_key(&record(3)).is_err());
        store.remember_encryption_key(&record(4))?;
        assert!(store.remember_encryption_key(&original).is_err());
        drop(store);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn pending_attachments_survive_reopen_and_page_past_missing_files() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("mail-blobs-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
        std::fs::create_dir(&dir)?;
        let path = dir.join("mail.sqlite");
        let row = "INSERT INTO messages(env_id,day,ts,sender,sender_sub,recipient,thread,mode,parents,received,blobs)
                   VALUES (?,'','','','','','','members','[]',0,?)";
        let store = Store::open(&path)?;
        store.db.lock().unwrap().execute("INSERT INTO blobs VALUES ('b',x'00',1,0)", [])?;
        store.db.lock().unwrap().execute(row, ["one", r#"["c","a","b","a"]"#])?;
        assert_eq!(store.missing_blobs("", 1)?, ["a"]);
        assert_eq!(store.missing_blobs("a", 10)?, ["c"]);
        store.db.lock().unwrap().execute(row, ["two", r#"["b","c","d"]"#])?;
        assert_eq!(store.missing_blobs("", 10)?, ["a", "c", "d"]);
        store.put_blob("c", b"c", 0)?;
        drop(store);
        let reopened = Store::open(&path)?;
        assert_eq!(reopened.missing_blobs("a", 1)?, ["d"]);
        assert!(reopened.missing_blobs("d", 1)?.is_empty());
        assert_eq!(reopened.missing_blobs("", 1)?, ["a"]);
        // A store converted from v0.1 by v0.2.0 to v0.4.1 may lack some in its queue: they are queued once.
        reopened.conn().execute_batch("DELETE FROM pending_blobs; DELETE FROM settings WHERE k = 'blobs_queued'")?;
        drop(reopened);
        let caught_up = Store::open(&path)?;
        assert_eq!(caught_up.missing_blobs("", 10)?, ["a", "d"], "not those it holds");
        caught_up.conn().execute("DELETE FROM pending_blobs", [])?;
        drop(caught_up);
        assert!(Store::open(&path)?.missing_blobs("", 10)?.is_empty(), "once");
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn backup_copies_a_live_wal_store_encrypted_at_rest() -> Result<()> {
        let special = if cfg!(unix) { "ü#?%" } else { "ü#%" };
        let dir = std::env::temp_dir().join(format!("mail-backup-{special}-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
        let data_dir = dir.join("data");
        std::fs::create_dir_all(&data_dir)?;
        let path = data_dir.join("mail.sqlite");
        // Missing store must fail without creating a key directory.
        assert!(backup(&path, &dir.join("out.sqlite")).is_err());
        assert!(!key_dir(&path).exists(), "backup of missing store must not create store.key");

        let store = Store::open(&path)?;
        // Write while the store stays open so new rows sit in the live WAL.
        store.conn().execute("INSERT INTO settings (k, v) VALUES ('marker', 'still in the wal')", [])?;
        store.conn().execute(
            "INSERT INTO messages(id,env_id,day,ts,sender,sender_sub,recipient,thread,mode,text,parents,received,blobs)
             VALUES (42,'e42','2026-12-17','2026-12-17T00:00:00Z','a','s','b','t','members','secret wal body','[]',1,'[]')",
            [],
        )?;
        let wal = data_dir.join("mail.sqlite-wal");
        assert!(wal.metadata()?.len() > 0, "live write should be in the WAL");
        let wal_before = std::fs::read(&wal)?;

        // Refuses any destination inside the store's data folder (live store, WAL, key dir) or a directory.
        assert!(backup(&path, &path).is_err());
        assert!(backup(&path, &wal).is_err());
        assert!(backup(&path, &key_dir(&path).join("store.key")).is_err());
        assert!(backup(&path, &dir).is_err());

        // Backs up cleanly beside the running store, including replacing an existing destination.
        let restored_name = if cfg!(unix) { "restored#1?%20" } else { "restored#1%20" };
        let restored_dir = dir.join(restored_name);
        std::fs::create_dir(&restored_dir)?;
        let copy = restored_dir.join("mail.sqlite");
        backup(&path, &copy)?;
        store.conn().execute("INSERT INTO settings (k, v) VALUES ('second', 'after first backup')", [])?;
        backup(&path, &copy)?;

        // Must stay encrypted at rest, owner-only, and not leak plaintext or a SQLite header.
        let bytes = std::fs::read(&copy)?;
        assert!(!bytes.starts_with(b"SQLite format 3"), "backup must stay encrypted");
        assert!(!bytes.windows(15).any(|w| w == b"secret wal body"), "no plaintext in backup");
        assert!(Connection::open(&copy)?.query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get::<_, i64>(0)).is_err(),
                "unkeyed SQLite must not open the backup");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&copy)?.permissions().mode() & 0o777, 0o600);
        }
        assert!(std::fs::read(&wal)?.len() >= wal_before.len(), "source WAL was not truncated");
        // No leftover temp files in destination directory.
        let entries: Vec<_> = std::fs::read_dir(&restored_dir)?.map(|e| e.unwrap().file_name()).collect();
        assert_eq!(entries, vec![std::ffi::OsString::from("mail.sqlite")]);

        // Restoring with the matching store.key opens cleanly as a full Store (schema, views, autoincrement).
        crate::private_fs::create_dir(&key_dir(&copy))?;
        std::fs::copy(key_dir(&path).join("store.key"), key_dir(&copy).join("store.key"))?;
        let reopened = Store::open(&copy)?;
        let check: String = reopened.conn().query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
        assert_eq!(check, "ok");
        let version: i64 = reopened.conn().query_row("PRAGMA user_version", [], |r| r.get(0))?;
        assert_eq!(version, STORE_VERSION);
        assert_eq!(query(&copy, "SELECT v FROM settings WHERE k = 'marker'")?, vec![vec![serde_json::json!("still in the wal")]]);
        assert_eq!(query(&copy, "SELECT v FROM settings WHERE k = 'second'")?, vec![vec![serde_json::json!("after first backup")]]);
        assert_eq!(query(&copy, "SELECT id, text FROM replicated WHERE env_id = 'e42'")?,
                   vec![vec![serde_json::json!(42), serde_json::json!("secret wal body")]]);
        reopened.conn().execute(
            "INSERT INTO messages(env_id,day,ts,sender,sender_sub,recipient,thread,mode,parents,received,blobs)
             VALUES ('e43','2026-12-17','2026-12-17T00:00:01Z','a','s','b','t','members','[]',2,'[]')",
            [],
        )?;
        let next_id: i64 = reopened.conn().query_row("SELECT id FROM messages WHERE env_id = 'e43'", [], |r| r.get(0))?;
        assert!(next_id > 42, "sqlite_sequence must survive backup");
        drop(reopened);

        // Put over the old store with that one's log still there: the error names the log, and neither is touched.
        let old_log = std::fs::read(&wal)?;
        drop(store);
        std::fs::copy(&copy, &path)?;
        std::fs::write(&wal, &old_log)?;
        let err = Store::open(&path).err().expect("opened with another store's log");
        assert!(["mail.sqlite-wal and ", "Keep both files", "don't put them back"].iter().all(|w| err.to_string().contains(w)), "{err:#}");
        assert!(std::fs::read(&path)? == std::fs::read(&copy)?, "the copy was changed");
        assert!(std::fs::read(&wal)? == old_log, "the log was changed");
        std::fs::remove_file(&wal)?;
        drop(Store::open(&path)?);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    /// A version 1 store kept each envelope inside its row; opened, its rows move to a dense table and their
    /// envelopes to `envelopes`, ids and writer kept.
    #[test]
    fn a_version_1_store_moves_its_envelopes_out_of_the_rows() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("v1-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
        std::fs::create_dir(&dir)?;
        let path = dir.join("mail.sqlite");
        {
            let plain = Connection::open(&path)?;
            plain.execute_batch("CREATE TABLE messages (id INTEGER PRIMARY KEY AUTOINCREMENT, env_id TEXT NOT NULL UNIQUE,
                day TEXT NOT NULL, ts TEXT NOT NULL, sender TEXT NOT NULL, sender_sub TEXT NOT NULL, recipient TEXT NOT NULL,
                thread TEXT NOT NULL, mode TEXT NOT NULL, text TEXT, parents TEXT NOT NULL, env TEXT NOT NULL,
                received INTEGER NOT NULL, kind TEXT NOT NULL DEFAULT 'mail', ck TEXT, blobs TEXT NOT NULL DEFAULT '[]');
                CREATE INDEX messages_thread ON messages (thread, id);
                CREATE TABLE blobs (id TEXT PRIMARY KEY, data BLOB NOT NULL, size INTEGER NOT NULL, created INTEGER NOT NULL);
                CREATE TABLE pending_blobs (id TEXT PRIMARY KEY) WITHOUT ROWID;
                CREATE TRIGGER queue_missing_blobs AFTER INSERT ON messages WHEN NEW.blobs != '[]' BEGIN
                  INSERT OR IGNORE INTO pending_blobs SELECT value FROM json_each(NEW.blobs)
                  WHERE NOT EXISTS (SELECT 1 FROM blobs WHERE id=value); END;
                INSERT INTO messages (id, env_id, day, ts, sender, sender_sub, recipient, thread, mode, text, parents, env, received)
                  VALUES (7, 'e7', '2026-12-01', '2026-12-01T00:00:00Z', 'a', 's', 'b', 't', 'members', 'hi', '[]',
                          '{\"node\":\"n1\",\"pad\":\"x\"}', 1);
                PRAGMA user_version = 1;")?;
            // v0.1.x kept content keys in the clear.
            plain.execute("UPDATE messages SET ck = ?", [currents_core::b64u(&[7; 32])])?;
            assert!(!missing_indexes(&plain)?.is_empty());
        }
        let store = Store::open(&path)?;
        assert!(store.raw_ck("e7")?.unwrap().starts_with(CK_PREFIX));
        assert_eq!(store.content_key("e7")?, Some([7; 32]));
        assert_eq!(store.envelopes(&["e7".into()])?, vec![r#"{"node":"n1","pad":"x"}"#.to_string()]);
        let db = store.conn();
        assert_eq!(db.query_row("SELECT id, node, text FROM messages", [], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?,
                   r.get::<_, String>(2)?)))?, (7, "n1".into(), "hi".into()));
        assert!(!db.prepare("SELECT 1 FROM pragma_table_info('messages') WHERE name = 'env'")?.exists([])?);
        assert!(missing_indexes(&db)?.is_empty());
        db.execute("DELETE FROM messages WHERE id = 7", [])?;
        assert_eq!(db.query_row("SELECT count(*) FROM envelopes", [], |r| r.get::<_, i64>(0))?, 0, "an envelope goes with its row");
        assert!(!db.prepare("SELECT 1 FROM sqlite_schema WHERE name = 'messages_v1'")?.exists([])?);
        db.execute("INSERT INTO messages (env_id, day, ts, sender, sender_sub, recipient, thread, mode, parents, received, blobs)
                    VALUES ('e8', '', '', '', '', '', '', 'members', '[]', 0, '[\"late\"]')", [])?;
        drop(db);
        assert_eq!(store.missing_blobs("", 10)?, ["late"], "attachments are queued before the next start too");
        drop(store);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn the_store_is_encrypted_at_rest_and_a_clear_store_is_encrypted_once() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("at-rest-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
        std::fs::create_dir(&dir)?;
        // A store from a build before encryption at rest: SQLite in the clear.
        let path = dir.join("mail.sqlite");
        {
            let plain = Connection::open(&path)?;
            plain.execute_batch(SCHEMA)?;
            plain.execute_batch(&format!("PRAGMA user_version = {STORE_VERSION}"))?;
            plain.execute("INSERT INTO settings (k, v) VALUES ('marker', 'the quiet words')", [])?;
        }
        let clear = std::fs::read(&path)?;
        assert!(clear.starts_with(b"SQLite format 3\0"));
        // The key is tried on every store but one in the clear, so also on a new, empty file.
        let new = dir.join("new.sqlite");
        std::fs::write(&new, "")?;
        assert_eq!((in_the_clear(&new), in_the_clear(&path)), (None, Some(true)));
        let store = Store::open(&path)?;
        drop(store);
        assert_eq!(in_the_clear(&path), Some(false));
        let bytes = std::fs::read(&path)?;
        assert!(!bytes.starts_with(b"SQLite format 3"), "no SQLite header in the clear");
        assert!(!bytes.windows(15).any(|w| w == b"the quiet words"), "no stored text in the clear");
        assert!(Connection::open(&path)?.query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get::<_, i64>(0)).is_err(),
                "SQLite without the key cannot read it");
        // Its rows survived, read back under the key (also beside a running node: `query`).
        let rows = query(&path, "SELECT v FROM settings WHERE k = 'marker'")?;
        assert_eq!(rows, vec![vec![serde_json::json!("the quiet words")]]);
        drop(Store::open(&path)?);
        // Without its key file the store does not open (and is not overwritten).
        let bytes = std::fs::read(&path)?;
        std::fs::rename(key_dir(&path).join("store.key"), dir.join("moved.key"))?;
        let err = Store::open(&path).err().expect("opened without its key");
        assert!(err.to_string().contains("its key") && err.to_string().contains("is missing"), "{err:#}");
        assert!(!key_dir(&path).join("store.key").exists(), "no new key made for it");
        assert_eq!(std::fs::read(&path)?, bytes);
        // Another key does not open it either.
        crate::config::write_seed(&key_dir(&path).join("store.key"), &currents_core::keys::Seed::generate())?;
        let err = Store::open(&path).err().expect("opened under another key");
        assert!(err.to_string().contains("does not open with its key"), "{err:#}");
        std::fs::remove_file(key_dir(&path).join("store.key"))?;
        std::fs::rename(dir.join("moved.key"), key_dir(&path).join("store.key"))?;
        drop(Store::open(&path)?);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn refuses_a_store_of_another_format() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("mail-format-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
        std::fs::create_dir(&dir)?;
        let path = dir.join("mail.sqlite");
        Connection::open(&path)?.execute_batch("CREATE TABLE messages (id INTEGER PRIMARY KEY)")?;
        let err = Store::open(&path).err().expect("a store without the format tag must be refused");
        assert!(err.to_string().contains("unsupported store version 0"), "{err:#}");
        std::fs::remove_dir_all(&dir)?;
        std::fs::create_dir(&dir)?;
        drop(Store::open(&path)?);
        // A program that another test starts just now holds a copy of the lock for a moment.
        drop(Store::open_within(&path, Duration::from_secs(5))?);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn bounded_trust_snapshots_report_truncation_and_cover_each_issuer() -> Result<()> {
        use currents_core::keys::{fmt_key, Seed};
        let path = std::env::temp_dir().join(format!("trust-sync-{}.sqlite", currents_core::b64u(&currents_core::random_bytes::<9>())));
        let store = Store::open(&path)?;
        let issuers = [Seed::generate(), Seed::generate()];
        let ts = currents_core::now_ts();
        for issuer in &issuers {
            let key = Seed::generate().public();
            store.put_cert(&currents_core::Cert::issue(issuer, None, "x", &key, &ts))?;
            store.put_revocation(&currents_core::Revocation::sign(issuer, None, "x", &key, &ts))?;
        }
        let (certs, revs, more) = store.sync_trust(None, 1)?;
        assert!(more && certs.len() == 1 && revs.len() == 1);
        for issuer in &issuers {
            let node = fmt_key(&issuer.public());
            let (certs, revs, more) = store.sync_trust(Some(&node), 1)?;
            assert!(!more && certs.len() == 1 && revs.len() == 1);
            assert_eq!(certs[0].node, node);
            assert!(revs[0].revokes(&certs[0]));
        }
        drop(store);
        std::fs::remove_file(path)?;
        Ok(())
    }

    #[test]
    fn revocation_sequence_survives_restart() -> Result<()> {
        let node = currents_core::keys::Seed::generate();
        let key = currents_core::keys::Seed::generate();
        let path = std::env::temp_dir().join(format!("revoke-{}.sqlite", currents_core::b64u(&currents_core::random_bytes::<9>())));
        let now = currents_core::now_millis();
        let store = Store::open(&path)?;
        assert!(store.revoke_local(&node, None, "x", now, None)?.unwrap().is_empty());
        drop(store);
        let store = Store::open(&path)?;
        let cert = currents_core::Cert::issue(&node, None, "x", &key.public(), &currents_core::ts_from_millis(now + 2));
        store.put_cert(&cert)?;
        assert!(store.revoke_local(&node, None, "X", now, None)?.is_none());
        assert!(store.revoke_local(&node, None, "x", now + 1, None)?.unwrap().is_empty());
        assert_eq!(store.revoke_local(&node, None, "x", now + 2, None)?.unwrap().len(), 1);
        drop(store);
        std::fs::remove_file(path)?;
        Ok(())
    }

    #[test]
    fn store_rejects_network_switches_and_local_trust_rollback() {
        let key = currents_core::keys::Seed::generate().public();
        let mut list = currents_core::MemberList { network_bound_only: false, scoped: vec![], v: 1, network: currents_core::b64u(&currents_core::random_bytes::<32>()),
            seq: 1, members: vec![], nodes: vec![currents_core::NodeEntry { name: "me".into(),
                    key: currents_core::keys::fmt_key(&key), addrs: vec![], names: vec![] }], relays: vec![] };
        let path = std::env::temp_dir().join(format!("currents-node-store-{}.sqlite", currents_core::b64u(&currents_core::random_bytes::<9>())));
        let store = Store::open(&path).unwrap();
        store.alive();
        let taken = Store::open_within(&path, Duration::ZERO).err().expect("a second live node must not share the same store").to_string();
        assert!(taken.contains("already in use by "), "{taken}");
        #[cfg(unix)]
        assert!(taken.contains(&format!("by process {} on ", std::process::id())) && taken.contains("last sign of life 0 min ago"), "{taken}");
        store.bind_roster(&key, &list).unwrap();
        list.seq += 1;
        store.bind_roster(&key, &list).unwrap();
        drop(store);
        let store = Store::open(&path).unwrap();
        store.bind_roster(&key, &list).unwrap();
        list.seq -= 1;
        assert!(store.bind_roster(&key, &list).is_err());
        list.seq += 2;
        list.network = currents_core::b64u(&currents_core::random_bytes::<32>());
        assert!(store.bind_roster(&key, &list).is_err());
        drop(store);
        std::fs::remove_file(path).unwrap();
    }

    /// The node before has just ended, and the system still closes its files. A store that stays taken is refused as ever.
    #[test]
    fn a_store_that_is_just_let_go_is_waited_for() {
        let path = std::env::temp_dir().join(format!("currents-node-store-{}.sqlite", currents_core::b64u(&currents_core::random_bytes::<9>())));
        let before = Store::open(&path).unwrap();
        let began = Instant::now();
        let taken = Store::open_within(&path, Duration::from_millis(300)).err().expect("it is still in use").to_string();
        assert!(taken.contains("the mail store is already in use by ") && began.elapsed() >= Duration::from_millis(300), "{taken}");
        let ends = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(before);
        });
        let store = Store::open_within(&path, Duration::from_secs(60)).unwrap();
        ends.join().unwrap();
        drop(store);
        std::fs::remove_file(path).unwrap();
    }

    /// Whoever is told that the log is another store's moves it aside, and the newest letters with it.
    #[test]
    fn only_a_log_of_another_key_is_called_another_stores() {
        use rusqlite::ffi;
        let failed = |code| not_of_this_key(&rusqlite::Error::SqliteFailure(ffi::Error::new(code), None));
        assert!(failed(ffi::SQLITE_NOTADB));
        for code in [ffi::SQLITE_FULL, 4874, ffi::SQLITE_PERM, ffi::SQLITE_READONLY, ffi::SQLITE_CANTOPEN, 266, ffi::SQLITE_IOERR, ffi::SQLITE_BUSY, ffi::SQLITE_LOCKED] {
            assert!(!failed(code), "{code}"); // 4874: no room for the -shm; 266: the disk can't read
        }
    }

    /// The same with a real store.
    #[test]
    fn a_store_that_is_held_or_forbidden_is_not_said_to_have_another_stores_log() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("currents-log-{}", std::process::id()));
        crate::private_fs::create_dir(&dir)?;
        drop(Store::open(&dir.join("mail.sqlite"))?);
        let path = plain_absolute(&dir.join("mail.sqlite"))?;
        let keys = StoreKeys::load(&path)?;
        let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE;
        let said = || format!("{:#}", open_keyed(&path, flags, &keys).err().expect("opened"));
        let holds = Connection::open_with_flags(&path, flags)?;
        set_key(&holds, &keys)?;
        holds.execute_batch("PRAGMA locking_mode=EXCLUSIVE; BEGIN IMMEDIATE; CREATE TABLE written_by_another_program(x)")?;
        let held = said();
        assert!(held.contains("can't be read now") && held.contains("locked") && !held.contains("aside"), "{held}");
        drop(holds);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for suffix in ["-wal", "-shm"] { let _ = std::fs::remove_file(dir.join(format!("mail.sqlite{suffix}"))); }
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500))?;
            if std::fs::write(dir.join("root"), b"").is_err() { // root may write all the same
                let no_rights = said();
                assert!(no_rights.contains("can't be read now") && !no_rights.contains("aside"), "{no_rights}");
            }
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        }
        drop(open_keyed(&path, flags, &keys)?);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn what_looked_for_room_is_gone_afterwards_and_with_the_next_start() {
        let dir = std::env::temp_dir().join(format!("currents-looked-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let file = dir.join("room.tmp");
        room_for(&dir, 2 * ROOM + 7).unwrap();
        std::fs::write(dir.join("mail.sqlite-wal"), [0; 5000]).unwrap();
        assert_eq!(enough_to_start(&dir), ROOM as u64 + 5000);
        assert!(seems_room(&dir, 5000) && !seems_room(&dir, u64::MAX) && surely_room(&dir, 5000) && !surely_room(&dir, u64::MAX) && !dir.join(LOOKS_FOR_ROOM).exists());
        assert!(!file.exists());
        let store = dir.join("mail.sqlite");
        drop(Store::open(&store).unwrap());
        std::fs::write(&file, "of a program that was killed meanwhile").unwrap();
        // This start makes no index, so it doesn't look for room itself.
        drop(Store::open(&store).unwrap());
        assert!(!file.exists(), "it gives that room back");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Else a node would wait for ever where its folder couldn't be made, or was taken away.
    #[test]
    fn a_folder_that_is_not_there_does_not_count_as_a_full_disk() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("currents-room-{}", std::process::id()));
        std::fs::create_dir(&dir)?;
        assert!(room_in(&dir.join("a/b")).is_err() && !still_no_room(&dir.join("a/b")));
        let failed = |e: std::io::Error| no_room_to_start(&anyhow::Error::from(e), &dir);
        assert!(failed(std::io::ErrorKind::StorageFull.into()) && !failed(std::io::ErrorKind::NotFound.into()));
        assert_eq!(std::fs::read_dir(&dir)?.count(), 0, "what was tried is gone");
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    /// A program started while the store is open has a copy of the lock's descriptor until it runs: the store is closed here, and still taken.
    #[cfg(unix)]
    #[test]
    fn a_copy_of_the_lock_in_a_program_that_starts_is_waited_for() {
        let path = std::env::temp_dir().join(format!("currents-node-store-{}.sqlite", currents_core::b64u(&currents_core::random_bytes::<9>())));
        let store = Store::open(&path).unwrap();
        let copy = store.lock.try_clone().unwrap();
        drop(store);
        let taken = Store::open_within(&path, Duration::ZERO).err().expect("the copy holds it").to_string();
        assert!(taken.contains("already in use by "), "{taken}");
        let runs = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(copy);
        });
        drop(Store::open(&path).unwrap());
        runs.join().unwrap();
        std::fs::remove_file(path).unwrap();
    }

    fn derived_store() -> Result<Store> {
        let dir = std::env::temp_dir().join(format!("derived-{}", currents_core::b64u(&currents_core::random_bytes::<9>())));
        std::fs::create_dir(&dir)?;
        Store::open(&dir.join("store"))
    }

    /// A row as the store keeps it (`insert_with` without an envelope): the fields lists of currents and sync read.
    #[allow(clippy::too_many_arguments)]
    fn put_row(s: &Store, env_id: &str, ts: &str, thread: &str, mode: &str, kind: &str, sender: &str, text: Option<&str>,
               readers: Option<&str>, audience: &[&str], mentions: Option<&str>, node: &str) -> Result<()> {
        s.conn().execute("INSERT INTO messages (env_id, day, ts, sender, sender_sub, recipient, thread, mode, text, readers, \
                          parents, received, kind, audience, mentions, node) VALUES (?,?,?,?,?,'',?,?,?,?,'[]',0,?,?,?,?)",
                         params![env_id, &ts[..10], ts, sender, format!("agent:{sender}"), thread, mode, text, readers, kind,
                                 serde_json::to_string(audience)?, mentions, node])?;
        Ok(())
    }

    fn sorted_senders(mut rows: Vec<serde_json::Value>) -> Vec<serde_json::Value> {
        for r in &mut rows {
            let mut v: Vec<String> = r["senders"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect();
            v.sort();
            r["senders"] = json!(v);
        }
        rows
    }

    /// A list says how far it looked (`query_upto`): past the rows its viewer may not see, to the newest row when it
    /// returned everything, to its last row when cut off. Resumed after that, a poll with nothing new reads nothing.
    #[test]
    fn a_list_covers_the_rows_its_viewer_may_not_see() -> Result<()> {
        let s = derived_store()?;
        let who = |name: &str, key: &str| Caller { key: key.into(), name: name.into(), sub: format!("agent:{name}"), exp_ms: i64::MAX };
        let (alice, bob) = (who("a.alice", "kA"), who("a.bob", "kB"));
        let ts = "2026-12-01T10:00:00.000Z";
        put_row(&s, "v1", ts, "t", "members", "mail", "a.carol", Some("for both"), None, &["kA", "kB"], None, "n")?;
        for i in 0..5 {
            put_row(&s, &format!("b{i}"), ts, "t", "private", "mail", "a.carol", Some("bob only"), Some(",a.bob,"), &["kB"], None, "n")?;
        }
        let newest = s.last_id()?;
        let (rows, more, upto) = s.query_upto(&Query::default(), &alice, 100)?;
        assert_eq!((rows.len(), more, upto), (1, false, newest), "alice sees one row, and the list looked at all six");
        let after = Query { after: Some(upto), ..Default::default() };
        let (rows, more, again) = s.query_upto(&after, &alice, 100)?;
        assert!(rows.is_empty() && !more && again == newest, "resumed after upto: nothing to read");
        let (rows, more, upto) = s.query_upto(&Query { limit: Some(2), ..Default::default() }, &bob, 100)?;
        assert_eq!((rows.len(), more, upto), (2, true, rows[1].id), "a cut-off page covers up to its last row");
        put_row(&s, "v2", ts, "t", "members", "mail", "a.carol", Some("new"), None, &["kA"], None, "n")?;
        let (rows, _, upto) = s.query_upto(&after, &alice, 100)?;
        assert_eq!((rows.len(), upto), (1, s.last_id()?));
        Ok(())
    }

    /// The list of currents read from `room_vis` is the one a scan of every row gives (senders compared as sets), for
    /// every viewer, through inserts, opened rows, added readers, key grants and their removal, deletes and key
    /// aliases; and what the triggers keep is what a fill from the rows writes.
    pub(crate) fn assert_current_lists_match(s: &Store, viewers: &[Caller]) -> Result<()> {
        for v in viewers {
            let (new, old) = (sorted_senders(s.current_rows(v, 500)?), sorted_senders(s.current_rows_scan(v, 500)?));
            assert_eq!(new, old, "list of currents of {}", v.name);
            let threads = |scan| s.thread_rows_unscreened(v, 500, scan);
            assert_eq!(threads(v.is_node_view())?, threads(true)?, "thread list of {}", v.name);
            assert_lists_match(s, v)?;
        }
        Ok(())
    }

    /// A list of an agent's rows found through `row_keys` is the one a read of every row gives: the same rows in the
    /// same order, `more` and `upto`, for every kind of list.
    fn assert_lists_match(s: &Store, v: &Caller) -> Result<()> {
        let newest = s.last_id()?;
        let mut lists = vec![Query::default()];
        for n in 0..=newest + 1 {
            lists.extend([Query { after: Some(n), ..Default::default() }, Query { before: Some(n), ..Default::default() },
                          Query { latest: Some(n), ..Default::default() }, Query { limit: Some(n), ..Default::default() },
                          Query { after: Some(n), limit: Some(1), ..Default::default() },
                          Query { before: Some(n + 1), latest: Some(2), ..Default::default() },
                          Query { after: Some(n / 2), before: Some(n + 2), limit: Some(2), ..Default::default() }]);
        }
        for who in ["a.alice", "a.b", "a.dora", "x"] {
            lists.extend([Query { from: Some(who.into()), ..Default::default() }, Query { to: Some(who.into()), ..Default::default() }]);
        }
        lists.extend(["o", "TO", "zz"].map(|t| Query { q: Some(t.into()), latest: Some(3), ..Default::default() }));
        let shown = |(rows, more, upto): (Vec<Row>, bool, i64)| (rows.iter().map(|r| (r.id, r.text.clone())).collect::<Vec<_>>(), more, upto);
        for q in lists {
            assert_eq!(shown(s.query_rows(&q, v, 100, true)?), shown(s.query_rows(&q, v, 100, false)?), "{} {q:?}", v.name);
        }
        Ok(())
    }

    #[test]
    fn current_lists_come_from_current_vis_and_match_a_scan() -> Result<()> {
        let s = derived_store()?;
        let who = |name: &str, key: &str| Caller { key: key.into(), name: name.into(), sub: format!("agent:{name}"), exp_ms: i64::MAX };
        let (alice, bob, carol) = (who("a.alice", "kA"), who("a.bob", "kB"), who("a.carol", "kC"));
        let all = [alice.clone(), bob.clone(), carol.clone()];
        let ts = "2026-12-01T10:00:00.000Z";
        put_row(&s, "e1", ts, "t", "members", "mail", "a.alice", Some("hi"), None, &["kA", "kB"], Some(",a.bob,"), "n")?;
        put_row(&s, "e2", ts, "t", "private", "mail", "a.bob", Some("to alice"), Some(",a.alice,"), &["kA"], None, "n")?;
        put_row(&s, "e3", ts, "t2", "private", "mail", "a.carol", Some("to carol"), Some(",a.carol,"), &["kA", "kC"], None, "n")?;
        put_row(&s, "e4", ts, "a.alice/r", "private", "post", "a.alice", Some("post"), Some(",a.alice,a.bob,"), &["kA", "kB"], None, "n")?;
        put_row(&s, "e5", ts, "a.alice/r", "members", "mail", "a.bob", Some("plain mail in a current's thread"), None, &["kA", "kB"], None, "n")?;
        put_row(&s, "e6", ts, "a.alice/r", "private", "event", "a.alice", Some("added"), Some(",a.alice,a.bob,"), &["kA", "kB"], None, "n")?;
        put_row(&s, "e7", ts, "t", "private", "receipt", "a.bob", Some("r"), Some(",a.alice,"), &["kA"], None, "n")?;
        put_row(&s, "e8", ts, "", "sealed", "mail", "", None, None, &[], None, "n")?;
        put_row(&s, "e9", ts, "t3", "members", "mail", "a.dora", Some("to an old key"), None, &["kOld"], None, "n")?;
        put_row(&s, "e10", ts, "t4", "members", "mail", "a.carol", Some("granted later"), None, &["kC"], None, "n")?;
        put_row(&s, "e11", ts, "t6", "members", "mail", "a.dora", Some("to both keys"), None, &["kA", "kOld"], None, "n")?;
        s.conn().execute("INSERT INTO room_reads (viewer, thread, last_id) VALUES ('kA', 't', 1)", [])?;
        assert_current_lists_match(&s, &all)?;
        // Key aliases (`reads_as`): alice's key replaced kOld.
        s.set_aliases(HashMap::from([("kA".to_string(), HashSet::from(["kOld".to_string()]))]));
        assert_current_lists_match(&s, &all)?;
        assert!(s.current_rows(&alice, 500)?.iter().any(|r| r["room"] == "t3"), "alice reads what kOld was sealed to");
        // A sealed row opened through a grant (`fill_opened` updates the row in place).
        s.conn().execute("UPDATE messages SET sender = 'a.bob', sender_sub = 'agent:a.bob', thread = 't5', mode = 'private', \
                          readers = ',a.bob,', text = 'opened', audience = '[\"kB\"]' WHERE env_id = 'e8'", [])?;
        assert_current_lists_match(&s, &all)?;
        assert!(s.current_rows(&bob, 500)?.iter().any(|r| r["room"] == "t5"));
        // Readers added to private mail (`add_readers`).
        s.add_readers("e3", &["a.alice".to_string()])?;
        assert_current_lists_match(&s, &all)?;
        assert!(s.current_rows(&alice, 500)?.iter().any(|r| r["room"] == "t2"));
        // A key grant, then its removal.
        assert!(s.put_grant("e10", &["kB".to_string()], "ck", "g1", "t4")?);
        assert_current_lists_match(&s, &all)?;
        assert!(s.current_rows(&bob, 500)?.iter().any(|r| r["room"] == "t4"));
        s.conn().execute("DELETE FROM grants WHERE env_id = 'e10'", [])?;
        assert_current_lists_match(&s, &all)?;
        assert!(!s.current_rows(&bob, 500)?.iter().any(|r| r["room"] == "t4"));
        // A grant to a key the audience already names stays visible after the grant goes.
        assert!(s.put_grant("e1", &["kB".to_string()], "ck", "g2", "t")?);
        s.conn().execute("DELETE FROM grants WHERE env_id = 'e1'", [])?;
        assert_current_lists_match(&s, &all)?;
        assert!(s.current_rows(&bob, 500)?.iter().any(|r| r["room"] == "t"));
        // Deleted rows leave the list.
        s.conn().execute("DELETE FROM messages WHERE env_id = 'e2'", [])?;
        assert_current_lists_match(&s, &all)?;
        // What the triggers kept is what a fill from the rows writes.
        let snapshot = |s: &Store| -> Result<(Vec<Vec<String>>, Vec<(String, i64)>)> {
            let db = s.conn();
            let a = db.prepare("SELECT key, thread, id, coalesce(readers, '-'), sender, kind FROM room_vis ORDER BY 1, 2, 3")?
                .query_map([], |r| (0..6).map(|i| r.get::<_, rusqlite::types::Value>(i).map(|v| format!("{v:?}"))).collect())?
                .collect::<rusqlite::Result<Vec<Vec<String>>>>()?;
            let b = db.prepare("SELECT key, id FROM row_keys ORDER BY 1, 2")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok((a, b))
        };
        let kept = snapshot(&s)?;
        s.conn().execute_batch(CURRENT_VIS_FILL)?;
        assert_eq!(snapshot(&s)?, kept);
        // The grants of one letter, for a post and for mail: both or none.
        let fit = |id: &str| Fit { env_id: id.into(), ck: "ck".into(), names: vec!["a.dora".into()], keys: vec!["kD".into()] };
        let dora = who("a.dora", "kD");
        let all: Vec<Caller> = all.iter().cloned().chain([dora.clone()]).collect();
        let readers = || -> Result<Vec<Option<String>>> { ["e4", "e3"].iter().map(|id| Ok(s.row_of(id)?.context(*id)?.readers)).collect() };
        let before = readers()?;
        s.conn().execute_batch("CREATE TRIGGER full BEFORE INSERT ON grants WHEN NEW.env_id = 'e3' BEGIN SELECT RAISE(ABORT, 'full'); END")?;
        assert!(s.put_grants(&["kD".to_string()], "g3", "a.alice/r", &[fit("e4"), fit("e3")]).is_err());
        s.conn().execute_batch("DROP TRIGGER full")?;
        assert_eq!(readers()?, before);
        assert!(s.current_rows(&dora, 500)?.is_empty());
        assert_current_lists_match(&s, &all)?;
        s.put_grants(&["kD".to_string()], "g3", "a.alice/r", &[fit("e4"), fit("e3")])?;
        assert!(readers()?.iter().all(|r| r.as_ref().is_some_and(|r| r.contains(",a.dora,"))));
        assert!(["a.alice/r", "t2"].iter().all(|t| s.current_rows(&dora, 500).unwrap().iter().any(|r| r["room"] == *t)));
        assert_current_lists_match(&s, &all)?;
        Ok(())
    }

    /// Triggers are off on one connection for a moment while a grant is written (`put_grants`). They are on again after an error in
    /// that moment, and when the program ended in it: the store is as before, and what is written next gets its entries.
    #[test]
    fn triggers_are_on_again_whatever_ends_the_writing_of_a_grant() -> Result<()> {
        use rusqlite::config::DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER;
        let mut s = derived_store()?;
        let who = |name: &str, key: &str| Caller { key: key.into(), name: name.into(), sub: format!("agent:{name}"), exp_ms: i64::MAX };
        let all = [who("a.alice", "kA"), who("a.bob", "kB"), who("a.dora", "kD")];
        let post = |s: &Store, id: &str| put_row(s, id, "2026-12-27T10:00:00.000Z", "a.alice/r", "private", "post", "a.alice", Some("post"),
                                                 Some(",a.alice,a.bob,"), &["kA", "kB"], None, "n");
        let whole = |s: &Store, posts: i64| -> Result<()> {
            assert!(s.conn().db_config(SQLITE_DBCONFIG_ENABLE_TRIGGER)?);
            assert_eq!(s.conn().query_row("SELECT count(*) FROM room_vis WHERE readers = ',a.alice,a.bob,'", [], |r| r.get::<_, i64>(0))?, 2 * posts);
            assert!(s.current_rows(&all[2], 500)?.is_empty());
            assert_current_lists_match(s, &all)
        };
        post(&s, "p1")?;
        whole(&s, 1)?;
        // An error between off and on: the entries can't be written.
        s.conn().execute_batch("CREATE TEMP TABLE room_vis (other TEXT)")?;
        let fit = [Fit { env_id: "p1".into(), ck: "ck".into(), names: vec!["a.dora".into()], keys: vec!["kD".into()] }];
        assert!(s.put_grants(&["kD".to_string()], "g", "a.alice/r", &fit).is_err());
        s.conn().execute_batch("DROP TABLE temp.room_vis")?;
        whole(&s, 1)?;
        post(&s, "p2")?;
        whole(&s, 2)?;
        // The end of the program between off and on.
        let path = std::path::PathBuf::from(s.conn().path().context("a file")?);
        {
            let db = s.conn();
            db.set_db_config(SQLITE_DBCONFIG_ENABLE_TRIGGER, false)?;
            db.execute_batch("BEGIN; UPDATE messages SET readers = ',a.alice,a.bob,a.dora,' WHERE env_id = 'p1'")?;
        }
        drop(s);
        s = Store::open(&path)?;
        whole(&s, 2)?;
        post(&s, "p3")?;
        whole(&s, 3)?;
        s.put_grants(&["kD".to_string()], "g", "a.alice/r", &fit)?;
        assert_eq!(s.current_rows(&all[2], 500)?.len(), 1);
        assert_current_lists_match(&s, &all)
    }

    /// Anti-entropy hashes from `day_hash_cache` (closed days) and the day index (today on) equal a hash of every row,
    /// unserved, served (mail held back left out) and for a scoped peer (`row_keys`), as rows and drops come and go.
    #[test]
    fn cached_day_hashes_match_a_scan() -> Result<()> {
        let s = derived_store()?;
        let now = currents_core::now_millis();
        let at = |ms: i64| currents_core::ts_from_millis(ms);
        let day_ms = 86_400_000;
        let served = Served { me: "me".into(), cutoff_ms: 0, now_ms: now, scope: None };
        let scoped = Served { me: "me".into(), cutoff_ms: 0, now_ms: now, scope: Some(Served::scope_for("robin", &["kK".into()])) };
        let check = |s: &Store| -> Result<()> {
            assert_eq!(s.day_hashes_for(None)?, s.day_hashes_scan(None)?);
            assert_eq!(s.day_hashes_for(Some(&served))?, s.day_hashes_scan(Some(&served))?);
            assert_eq!(s.day_hashes_for(Some(&scoped))?, s.day_hashes_scan(Some(&scoped))?);
            Ok(())
        };
        for (i, d) in [3, 2, 2, 1, 0].iter().enumerate() {
            put_row(&s, &format!("d{i}"), &at(now - d * day_ms), "t", "members", "mail", "a.alice", Some("x"), None, &["kA"], None, "n")?;
        }
        put_row(&s, "k1", &at(now - 2 * day_ms), "dm", "private", "mail", "a.bob", Some("x"), Some(",robin.setup,"), &["kK"], None, "n")?;
        put_row(&s, "k2", &at(now - day_ms), "dm", "private", "mail", "robin.setup", Some("x"), None, &[], None, "robin")?;
        put_row(&s, "held", &at(now + 3_600_000), "t", "members", "mail", "a.alice", Some("later"), None, &["kA"], None, "me")?;
        put_row(&s, "local", &at(now - day_ms), "t", "members", "mail", "a.alice", Some("x"), None, &["kA"], None, "n")?;
        s.conn().execute("UPDATE messages SET day = 'local' WHERE env_id = 'local'", [])?;
        check(&s)?;
        let cached: i64 = s.conn().query_row("SELECT count(*) FROM day_hash_cache", [], |r| r.get(0))?;
        assert!(cached >= 3, "closed days are cached: {cached}");
        // A new row on a cached day, a drop, and a key grant for the scoped peer change the hashes they should.
        let before = s.day_hashes_for(None)?;
        put_row(&s, "late", &at(now - 3 * day_ms), "t", "members", "mail", "a.alice", Some("late"), None, &["kA"], None, "n")?;
        check(&s)?;
        assert_ne!(s.day_hashes_for(None)?, before);
        s.conn().execute("INSERT INTO pruned (env_id, day) VALUES ('gone', ?)", [&at(now - 2 * day_ms)[..10]])?;
        check(&s)?;
        assert!(s.put_grant("d1", &["kK".to_string()], "ck", "g", "t")?);
        check(&s)?;
        s.conn().execute("DELETE FROM grants WHERE env_id = 'd1'", [])?;
        s.conn().execute("DELETE FROM messages WHERE env_id = 'd0'", [])?;
        check(&s)?;
        Ok(())
    }

    /// What it costs to see whether one letter is for a guest doesn't grow with how many others were granted how many letters: it was a
    /// look at every grant there is, for each letter of each guest that fills up.
    #[test]
    fn whether_a_letter_is_served_costs_the_same_among_many_grants() -> Result<()> {
        let s = derived_store()?;
        let at = currents_core::ts_from_millis(currents_core::now_millis() - 86_400_000);
        let all: Vec<String> = (0..20).map(|i| format!("p{i}")).collect();
        for id in &all { put_row(&s, id, &at, "a.alice/r", "private", "post", "a.alice", Some("x"), Some(",a.alice,"), &["kA"], None, "me")?; }
        let served = Served { me: "me".into(), cutoff_ms: 0, now_ms: currents_core::now_millis(), scope: Some(Served::scope_for("robin", &["robin".into(), "kK".into()])) };
        // Each step that SQLite takes for a letter.
        let steps = || -> Result<Vec<(bool, usize)>> {
            use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
            let taken = std::sync::Arc::new(AtomicUsize::new(0));
            let (count, mut db) = (taken.clone(), s.conn());
            db.progress_handler(1, Some(move || { count.fetch_add(1, SeqCst); false }))?;
            let mut out = Vec::new();
            for id in &all {
                let mut st = db.prepare(&format!("SELECT env FROM replicated WHERE env_id = ?6 AND {}", Served::sql()))?;
                taken.store(0, SeqCst);
                let there = st.exists(served.params([id.clone().into()]))?;
                out.push((there, taken.load(SeqCst)));
            }
            db.progress_handler(1, None::<fn() -> bool>)?;
            Ok(out)
        };
        for id in &all[1..] { s.put_grant(id, &["kK".to_string()], "ck", "g", "a.alice/r")?; }
        let few = steps()?;
        let others: Vec<String> = (0..60).map(|i| format!("k{i}")).collect();
        for id in &all { s.put_grant(id, &others, "ck", "g2", "a.alice/r")?; }
        let many = steps()?;
        assert!(!many[0].0 && many[1..].iter().all(|m| m.0), "{many:?}");
        for ((_, a), (_, b)) in few.iter().zip(&many) { assert!(*a > 0 && *b <= a + 20, "{a} steps among 19 grants, {b} among 1,219"); }
        Ok(())
    }

    /// `SCOPE_SQL` looks at the grants of the letter in question. It lets the same letters through as when it looked for the letter among
    /// all grants of the peer's keys.
    #[test]
    fn a_guest_is_served_the_same_letters_as_by_all_its_grants() -> Result<()> {
        const BY_ALL: &str = "(?5 IS NULL OR node = json_extract(?5, '$.node')
            OR EXISTS (SELECT 1 FROM json_each(audience) a, json_each(?5, '$.keys') k WHERE a.value = k.value)
            OR env_id IN (SELECT g.env_id FROM grants g, json_each(?5, '$.keys') k WHERE g.key = k.value AND grants_count()))";
        let s = derived_store()?;
        let at = currents_core::ts_from_millis(currents_core::now_millis() - 86_400_000);
        for (id, keys, node) in [("sealed", &["kA", "kK"][..], "n"), ("own", &[][..], "robin"), ("granted", &["kA"][..], "n"), ("granted2", &["kA"][..], "n"), ("both", &["kK"][..], "n"),
                                 ("other", &["kA"][..], "n"), ("none", &["kA"][..], "n")] {
            put_row(&s, id, &at, "a.alice/r", "private", "post", "a.alice", Some("x"), Some(",a.alice,"), keys, None, node)?;
        }
        for (id, keys) in [("granted", &["kK", "kB"][..]), ("granted2", &["kL"][..]), ("both", &["kK", "kL"][..]), ("other", &["kB"][..]), ("not_here", &["kK"][..])] {
            for k in keys { s.conn().execute("INSERT INTO grants (env_id, key, ck, grant_env, thread) VALUES (?, ?, 'ck', 'g', 'a.alice/r')", [id, k])?; }
        }
        let ask = |table: &str, scoped: &str, scope: Option<&str>| -> Result<Vec<String>> {
            let db = s.read();
            let mut st = db.prepare(&format!("SELECT env_id FROM {table} WHERE ?1 = ?1 AND ?2 = ?2 AND ?3 = ?3 AND ?4 = ?4 AND {scoped} ORDER BY env_id"))?;
            let ids = st.query_map(params![1, 1, 1, 1, scope], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
            Ok(ids)
        };
        let scope = |node: &str, keys: &[&str]| Served::scope_for(node, &keys.iter().map(|k| k.to_string()).collect::<Vec<_>>());
        assert_eq!(ask("replicated", SCOPE_SQL, Some(&scope("robin", &["kK"])))?, ["both", "granted", "own", "sealed"]);
        for of in [None, Some(scope("robin", &["kK"])), Some(scope("robin", &["kK", "kL"])), Some(scope("robin", &[])), Some(scope("x", &["kB"])), Some(scope("x", &["kX"]))] {
            // `served_blob` asks for `messages m`.
            for table in ["replicated", "messages m"] {
                assert_eq!(ask(table, SCOPE_SQL, of.as_deref())?, ask(table, BY_ALL, of.as_deref())?, "{table} {of:?}");
            }
        }
        Ok(())
    }

    /// `check_derived` on a copy of a real store (`CURRENTS_EQUIV_STORE`: its mail.sqlite, beside its key folder).
    /// Run by hand on a copy, never the live store: `cargo test -p currents-node -- --ignored real_store`.
    #[test]
    #[ignore]
    fn real_store_current_lists_and_day_hashes_match_the_scans() -> Result<()> {
        let s = Store::open(&std::path::PathBuf::from(std::env::var("CURRENTS_EQUIV_STORE")?))?;
        println!("{}", s.check_derived()?);
        Ok(())
    }
}
