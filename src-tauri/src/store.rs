//! Local SQLite database: known (pinned) peers and chat history.

use anyhow::{bail, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

pub struct Store {
    db: Mutex<Connection>,
}

/// People who reacted to a message with one emoji (device ids, mine included).
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Reaction {
    pub emoji: String,
    pub by: Vec<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq, Default)]
pub struct Message {
    pub id: String,
    pub peer_id: String,
    pub outgoing: bool,
    pub text: String,
    /// Milliseconds since the Unix epoch.
    pub ts: i64,
    /// Outgoing: "pending" (queued), "sent" (stored by the peer) or "read" (they saw it).
    /// Incoming: "received".
    pub status: String,
    pub read: bool,
    /// The message this answers ("" = none).
    pub reply_to: String,
    /// The text after the author's last edit (the original stays in `text`).
    pub edited_text: Option<String>,
    pub edited_ts: i64,
    /// Deleted by its author: show "deleted", not the text.
    pub deleted: bool,
    pub reactions: Vec<Reaction>,
}

/// A call that ended, shown in the chat with that person or group.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct CallLogEntry {
    pub id: String,
    /// 1:1: the other person. Group: who rang me (empty if I started or joined it myself).
    pub peer_id: String,
    /// Empty for 1:1 calls.
    pub group_id: String,
    pub outgoing: bool,
    /// answered, missed, declined, no_answer, busy, canceled or failed.
    pub outcome: String,
    /// When the call started ringing, ms since epoch.
    pub ts: i64,
    pub duration_ms: i64,
    /// Only missed calls start unread.
    pub read: bool,
}

const LOG_COLS: &str = "id, peer_id, group_id, outgoing, outcome, ts, duration_ms, read";

fn row_to_log(r: &rusqlite::Row) -> rusqlite::Result<CallLogEntry> {
    Ok(CallLogEntry {
        id: r.get(0)?,
        peer_id: r.get(1)?,
        group_id: r.get(2)?,
        outgoing: r.get(3)?,
        outcome: r.get(4)?,
        ts: r.get(5)?,
        duration_ms: r.get(6)?,
        read: r.get(7)?,
    })
}

#[derive(Clone, Debug, Serialize)]
pub struct KnownPeer {
    pub id: String,
    pub name: String,
    pub os: String,
    pub last_seen: i64,
    pub verified: bool,
    pub fingerprint: String,
    pub color: String,
    pub avatar: String,
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS known_peers (
    id TEXT PRIMARY KEY,
    public_key BLOB NOT NULL,
    name TEXT NOT NULL,
    os TEXT NOT NULL DEFAULT '',
    first_seen INTEGER NOT NULL,
    last_seen INTEGER NOT NULL,
    verified INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS messages (
    peer_id TEXT NOT NULL,
    id TEXT NOT NULL,
    outgoing INTEGER NOT NULL,
    text TEXT NOT NULL,
    ts INTEGER NOT NULL,
    status TEXT NOT NULL,
    read INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (peer_id, id)
);
CREATE INDEX IF NOT EXISTS messages_peer_ts ON messages(peer_id, ts);
CREATE INDEX IF NOT EXISTS messages_pending ON messages(status) WHERE status = 'pending';
CREATE TABLE IF NOT EXISTS transfers (
    peer_id TEXT NOT NULL,
    id TEXT NOT NULL,
    outgoing INTEGER NOT NULL,
    name TEXT NOT NULL,
    size INTEGER NOT NULL,
    bytes INTEGER NOT NULL DEFAULT 0,
    status TEXT NOT NULL,
    ts INTEGER NOT NULL,
    path TEXT NOT NULL DEFAULT '',
    error TEXT,
    PRIMARY KEY (peer_id, id)
);
CREATE INDEX IF NOT EXISTS transfers_peer_ts ON transfers(peer_id, ts);
CREATE TABLE IF NOT EXISTS groups (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    name_ts INTEGER NOT NULL,
    created_ms INTEGER NOT NULL,
    -- Local counter, bumped on every change; members' sent_rev refers to it.
    version INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS group_members (
    group_id TEXT NOT NULL,
    peer_id TEXT NOT NULL,
    name TEXT NOT NULL,
    joined INTEGER NOT NULL,
    ts INTEGER NOT NULL,
    -- The group `version` this member is known to have (0 = maybe none).
    sent_rev INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (group_id, peer_id)
);
CREATE TABLE IF NOT EXISTS group_messages (
    group_id TEXT NOT NULL,
    id TEXT NOT NULL,
    sender TEXT NOT NULL,
    outgoing INTEGER NOT NULL,
    text TEXT NOT NULL,
    ts INTEGER NOT NULL,
    read INTEGER NOT NULL DEFAULT 0,
    recipients INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (group_id, id)
);
CREATE INDEX IF NOT EXISTS group_messages_ts ON group_messages(group_id, ts);
CREATE TABLE IF NOT EXISTS call_log (
    id TEXT NOT NULL,
    peer_id TEXT NOT NULL,
    group_id TEXT NOT NULL,
    outgoing INTEGER NOT NULL,
    outcome TEXT NOT NULL,
    ts INTEGER NOT NULL,
    duration_ms INTEGER NOT NULL,
    read INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS call_log_peer ON call_log(peer_id, ts) WHERE group_id = '';
CREATE INDEX IF NOT EXISTS call_log_group ON call_log(group_id, ts) WHERE group_id != '';
CREATE TABLE IF NOT EXISTS group_outbox (
    group_id TEXT NOT NULL,
    msg_id TEXT NOT NULL,
    peer_id TEXT NOT NULL,
    ts INTEGER NOT NULL,
    PRIMARY KEY (group_id, msg_id, peer_id)
);
";

/// A file being sent or received.
///
/// Outgoing: pending (offer not delivered yet) → offered → transferring → done.
/// Incoming: offered → transferring (accepted) → done.
/// Either may end in declined, canceled or failed.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Transfer {
    pub id: String,
    pub peer_id: String,
    pub outgoing: bool,
    pub name: String,
    pub size: u64,
    pub bytes: u64,
    pub status: String,
    pub ts: i64,
    /// Outgoing: the source file. Incoming: the partial file, then the saved file.
    pub path: String,
    pub error: Option<String>,
    /// Bytes per second right now (not stored).
    pub rate: u64,
    /// Sent within a group (empty for 1:1). An outgoing group file has one row per member, same id.
    pub group_id: String,
}

const TR_COLS: &str = "peer_id, id, outgoing, name, size, bytes, status, ts, path, error, group_id";

fn row_to_transfer(r: &rusqlite::Row) -> rusqlite::Result<Transfer> {
    Ok(Transfer {
        peer_id: r.get(0)?,
        id: r.get(1)?,
        outgoing: r.get(2)?,
        name: r.get(3)?,
        size: r.get::<_, i64>(4)? as u64,
        bytes: r.get::<_, i64>(5)? as u64,
        status: r.get(6)?,
        ts: r.get(7)?,
        path: r.get(8)?,
        error: r.get(9)?,
        rate: 0,
        group_id: r.get(10)?,
    })
}

fn row_to_message(r: &rusqlite::Row) -> rusqlite::Result<Message> {
    let edited_ts: i64 = r.get(9)?;
    Ok(Message {
        peer_id: r.get(0)?,
        id: r.get(1)?,
        outgoing: r.get(2)?,
        text: r.get(3)?,
        ts: r.get(4)?,
        status: r.get(5)?,
        read: r.get(6)?,
        reply_to: r.get(7)?,
        edited_text: if edited_ts > 0 { Some(r.get(8)?) } else { None },
        edited_ts,
        deleted: r.get(10)?,
        reactions: vec![],
    })
}

const MSG_COLS: &str = "peer_id, id, outgoing, text, ts, status, read, reply_to, edit_text, edited_ts, deleted";

/// Scope of a 1:1 chat or a group in the reactions table.
pub fn scope_peer(peer_id: &str) -> String {
    format!("p:{peer_id}")
}
pub fn scope_group(group_id: &str) -> String {
    format!("g:{group_id}")
}

/// A change to an earlier message waiting to be sent to one peer.
#[derive(Clone, Debug)]
pub struct QueuedEvent {
    pub seq: i64,
    pub group_id: String,
    pub body: String,
}

fn has_column(db: &Connection, table: &str, column: &str) -> Result<bool> {
    Ok(db.prepare(&format!("SELECT 1 FROM pragma_table_info('{table}') WHERE name = ?1"))?.exists([column])?)
}

/// Columns added after the first release.
fn migrate(db: &Connection) -> Result<()> {
    if !has_column(db, "group_members", "history_from")? {
        // Messages from this time on may be passed to the member (0 = from when they joined).
        db.execute_batch("ALTER TABLE group_members ADD COLUMN history_from INTEGER NOT NULL DEFAULT 0;")?;
    }
    if !has_column(db, "group_messages", "sig")? {
        // The author's public key and signature: lets members pass messages on.
        db.execute_batch(
            "ALTER TABLE group_messages ADD COLUMN pk BLOB;
             ALTER TABLE group_messages ADD COLUMN sig BLOB;",
        )?;
    }
    if !has_column(db, "known_peers", "color")? {
        db.execute_batch(
            "ALTER TABLE known_peers ADD COLUMN color TEXT NOT NULL DEFAULT '';
             ALTER TABLE known_peers ADD COLUMN avatar TEXT NOT NULL DEFAULT '';",
        )?;
    }
    if !has_column(db, "messages", "reply_to")? {
        // Replies, edits (the original text stays: group messages are signed), deletes, reactions,
        // and changes waiting to be sent.
        db.execute_batch(
            "ALTER TABLE messages ADD COLUMN reply_to TEXT NOT NULL DEFAULT '';
             ALTER TABLE messages ADD COLUMN edit_text TEXT NOT NULL DEFAULT '';
             ALTER TABLE messages ADD COLUMN edited_ts INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE messages ADD COLUMN deleted INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE group_messages ADD COLUMN reply_to TEXT NOT NULL DEFAULT '';
             ALTER TABLE group_messages ADD COLUMN mentions TEXT NOT NULL DEFAULT '';
             ALTER TABLE group_messages ADD COLUMN edit_text TEXT NOT NULL DEFAULT '';
             ALTER TABLE group_messages ADD COLUMN edited_ts INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE group_messages ADD COLUMN deleted INTEGER NOT NULL DEFAULT 0;
             CREATE TABLE IF NOT EXISTS reactions (
                 scope TEXT NOT NULL, msg_id TEXT NOT NULL, by TEXT NOT NULL, emoji TEXT NOT NULL, ts INTEGER NOT NULL,
                 PRIMARY KEY (scope, msg_id, by, emoji)
             );
             CREATE TABLE IF NOT EXISTS events_out (
                 seq INTEGER PRIMARY KEY AUTOINCREMENT, peer_id TEXT NOT NULL, group_id TEXT NOT NULL DEFAULT '',
                 kind TEXT NOT NULL, body TEXT NOT NULL, ts INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS events_out_peer ON events_out(peer_id, seq);",
        )?;
    }
    if !has_column(db, "groups", "looks_ts")? {
        // A group's color and picture, merged like its name.
        db.execute_batch(
            "ALTER TABLE groups ADD COLUMN color TEXT NOT NULL DEFAULT '';
             ALTER TABLE groups ADD COLUMN avatar TEXT NOT NULL DEFAULT '';
             ALTER TABLE groups ADD COLUMN looks_ts INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    let has_group: bool = db
        .prepare("SELECT 1 FROM pragma_table_info('transfers') WHERE name = 'group_id'")?
        .exists([])?;
    if !has_group {
        db.execute_batch(
            "ALTER TABLE transfers ADD COLUMN group_id TEXT NOT NULL DEFAULT '';
             CREATE INDEX IF NOT EXISTS transfers_group_ts ON transfers(group_id, ts);",
        )?;
    }
    Ok(())
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.execute_batch(SCHEMA)?;
        migrate(&db)?;
        Ok(Self { db: Mutex::new(db) })
    }

    #[cfg(test)]
    pub fn memory() -> Self {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(SCHEMA).unwrap();
        migrate(&db).unwrap();
        Self { db: Mutex::new(db) }
    }

    /// Trust on first use: remember the key the first time; afterwards it must match.
    pub fn pin(&self, id: &str, key: &[u8; 32], name: &str, os: &str) -> Result<()> {
        let db = self.db.lock().unwrap();
        let existing: Option<Vec<u8>> = db
            .query_row("SELECT public_key FROM known_peers WHERE id = ?1", [id], |r| r.get(0))
            .optional()?;
        let now = now_ms();
        match existing {
            Some(k) if k.as_slice() != key.as_slice() => {
                bail!("device {id} presented a different key than before; refusing to connect")
            }
            Some(_) => {
                db.execute(
                    "UPDATE known_peers SET last_seen = ?2,
                        name = CASE WHEN ?3 = '' THEN name ELSE ?3 END,
                        os = CASE WHEN ?4 = '' THEN os ELSE ?4 END
                     WHERE id = ?1",
                    params![id, now, name, os],
                )?;
            }
            None => {
                db.execute(
                    "INSERT INTO known_peers (id, public_key, name, os, first_seen, last_seen) VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
                    params![id, key.as_slice(), if name.is_empty() { "Unknown" } else { name }, os, now],
                )?;
            }
        }
        Ok(())
    }

    pub fn known_peers(&self) -> Result<Vec<KnownPeer>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare("SELECT id, name, os, last_seen, verified, public_key, color, avatar FROM known_peers")?;
        let rows = st.query_map([], |r| {
            let key: Vec<u8> = r.get(5)?;
            let key: [u8; 32] = key.try_into().unwrap_or([0; 32]);
            Ok(KnownPeer {
                id: r.get(0)?,
                name: r.get(1)?,
                os: r.get(2)?,
                last_seen: r.get(3)?,
                verified: r.get(4)?,
                fingerprint: crate::identity::fingerprint(&key),
                color: r.get(6)?,
                avatar: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Keep a known peer's name and look up to date (no-op when unknown or unchanged).
    pub fn update_looks(&self, id: &str, name: &str, color: &str, avatar: &str) -> Result<()> {
        self.db.lock().unwrap().execute(
            "UPDATE known_peers SET name = ?2, color = ?3, avatar = ?4
             WHERE id = ?1 AND (name != ?2 OR color != ?3 OR avatar != ?4)",
            params![id, name, color, avatar],
        )?;
        Ok(())
    }

    pub fn set_verified(&self, id: &str, verified: bool) -> Result<()> {
        let n = self.db.lock().unwrap().execute("UPDATE known_peers SET verified = ?2 WHERE id = ?1", params![id, verified])?;
        if n == 0 {
            bail!("connect to this computer once before verifying it");
        }
        Ok(())
    }

    pub fn insert_message(&self, m: &Message) -> Result<bool> {
        let n = self.db.lock().unwrap().execute(
            "INSERT OR IGNORE INTO messages (peer_id, id, outgoing, text, ts, status, read, reply_to)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![m.peer_id, m.id, m.outgoing, m.text, m.ts, m.status, m.read, m.reply_to],
        )?;
        Ok(n == 1)
    }

    /// Newest `limit` messages before `before_ts` (or the newest overall), oldest first.
    pub fn messages(&self, peer_id: &str, before_ts: Option<i64>, limit: u32) -> Result<Vec<Message>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare(&format!(
            "SELECT {MSG_COLS} FROM messages WHERE peer_id = ?1 AND ts < ?2 ORDER BY ts DESC, rowid DESC LIMIT ?3"
        ))?;
        let mut v = st
            .query_map(params![peer_id, before_ts.unwrap_or(i64::MAX), limit], row_to_message)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        v.reverse();
        let mut r = reactions_in(&db, &scope_peer(peer_id), v.iter().map(|m| m.id.as_str()))?;
        for m in &mut v {
            m.reactions = r.remove(&m.id).unwrap_or_default();
        }
        Ok(v)
    }

    pub fn message(&self, peer_id: &str, id: &str) -> Result<Option<Message>> {
        let db = self.db.lock().unwrap();
        let m = db
            .query_row(&format!("SELECT {MSG_COLS} FROM messages WHERE peer_id = ?1 AND id = ?2"), [peer_id, id], row_to_message)
            .optional()?;
        Ok(match m {
            Some(mut m) => {
                m.reactions = reactions_in(&db, &scope_peer(peer_id), [id])?.remove(id).unwrap_or_default();
                Some(m)
            }
            None => None,
        })
    }

    /// The author changed a message (newer edits win). Returns whether anything changed.
    pub fn edit_message(&self, peer_id: &str, id: &str, outgoing: bool, text: &str, ts: i64) -> Result<bool> {
        let n = self.db.lock().unwrap().execute(
            "UPDATE messages SET edit_text = ?4, edited_ts = ?5
             WHERE peer_id = ?1 AND id = ?2 AND outgoing = ?3 AND deleted = 0 AND edited_ts < ?5",
            params![peer_id, id, outgoing, text, ts],
        )?;
        Ok(n == 1)
    }

    /// The author deleted a message: its text is gone for good.
    pub fn delete_message(&self, peer_id: &str, id: &str, outgoing: bool) -> Result<bool> {
        let n = self.db.lock().unwrap().execute(
            "UPDATE messages SET deleted = 1, text = '', edit_text = '' WHERE peer_id = ?1 AND id = ?2 AND outgoing = ?3 AND deleted = 0",
            params![peer_id, id, outgoing],
        )?;
        Ok(n == 1)
    }

    /// They saw my messages up to `ts`. Returns whether any changed.
    pub fn mark_read_by_peer(&self, peer_id: &str, ts: i64) -> Result<bool> {
        let n = self.db.lock().unwrap().execute(
            "UPDATE messages SET status = 'read' WHERE peer_id = ?1 AND outgoing = 1 AND status = 'sent' AND ts <= ?2",
            params![peer_id, ts],
        )?;
        Ok(n > 0)
    }

    /// The newest message they sent me (for read receipts).
    pub fn last_incoming_ts(&self, peer_id: &str) -> Result<Option<i64>> {
        Ok(self.db.lock().unwrap().query_row(
            "SELECT MAX(ts) FROM messages WHERE peer_id = ?1 AND outgoing = 0",
            [peer_id],
            |r| r.get(0),
        )?)
    }

    /// Add (`on`) or take back a reaction. Returns whether anything changed.
    pub fn set_reaction(&self, scope: &str, msg_id: &str, by: &str, emoji: &str, on: bool) -> Result<bool> {
        let db = self.db.lock().unwrap();
        let n = if on {
            db.execute(
                "INSERT OR IGNORE INTO reactions (scope, msg_id, by, emoji, ts) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![scope, msg_id, by, emoji, now_ms()],
            )?
        } else {
            db.execute("DELETE FROM reactions WHERE scope = ?1 AND msg_id = ?2 AND by = ?3 AND emoji = ?4", params![scope, msg_id, by, emoji])?
        };
        Ok(n > 0)
    }

    /// Messages containing `query` (case-insensitive for ASCII), newest first.
    pub fn search_messages(&self, peer_id: &str, query: &str, limit: u32) -> Result<Vec<Message>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare(&format!(
            "SELECT {MSG_COLS} FROM messages WHERE peer_id = ?1 AND deleted = 0
             AND (CASE WHEN edited_ts > 0 THEN edit_text ELSE text END) LIKE ?2 ESCAPE '\\'
             ORDER BY ts DESC LIMIT ?3"
        ))?;
        Ok(st.query_map(params![peer_id, like_pattern(query), limit], row_to_message)?.collect::<rusqlite::Result<_>>()?)
    }

    pub fn search_group_messages(&self, group_id: &str, query: &str, limit: u32) -> Result<Vec<GroupMessage>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare(&format!(
            "SELECT {GM_COLS} FROM group_messages m WHERE group_id = ?1 AND deleted = 0
             AND (CASE WHEN edited_ts > 0 THEN edit_text ELSE text END) LIKE ?2 ESCAPE '\\'
             ORDER BY ts DESC LIMIT ?3"
        ))?;
        Ok(st.query_map(params![group_id, like_pattern(query), limit], row_to_gm)?.collect::<rusqlite::Result<_>>()?)
    }

    /// Queue a change for one peer. A newer read receipt replaces the older one.
    pub fn queue_event(&self, peer_id: &str, group_id: &str, kind: &str, body: &str) -> Result<()> {
        let db = self.db.lock().unwrap();
        if kind == "read" {
            db.execute("DELETE FROM events_out WHERE peer_id = ?1 AND group_id = ?2 AND kind = 'read'", params![peer_id, group_id])?;
        }
        db.execute(
            "INSERT INTO events_out (peer_id, group_id, kind, body, ts) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![peer_id, group_id, kind, body, now_ms()],
        )?;
        Ok(())
    }

    pub fn events_for(&self, peer_id: &str) -> Result<Vec<QueuedEvent>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare("SELECT seq, group_id, body FROM events_out WHERE peer_id = ?1 ORDER BY seq")?;
        Ok(st
            .query_map([peer_id], |r| Ok(QueuedEvent { seq: r.get(0)?, group_id: r.get(1)?, body: r.get(2)? }))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn event_done(&self, seq: i64) -> Result<()> {
        self.db.lock().unwrap().execute("DELETE FROM events_out WHERE seq = ?1", [seq])?;
        Ok(())
    }

    pub fn peers_with_events(&self) -> Result<Vec<String>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare("SELECT DISTINCT peer_id FROM events_out")?;
        Ok(st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    pub fn pending(&self, peer_id: &str) -> Result<Vec<Message>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare(&format!(
            "SELECT {MSG_COLS} FROM messages WHERE status = 'pending' AND peer_id = ?1 ORDER BY ts, rowid"
        ))?;
        Ok(st.query_map([peer_id], row_to_message)?.collect::<rusqlite::Result<_>>()?)
    }

    pub fn peers_with_pending(&self) -> Result<Vec<String>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare("SELECT DISTINCT peer_id FROM messages WHERE status = 'pending'")?;
        Ok(st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    pub fn mark_sent(&self, peer_id: &str, id: &str) -> Result<()> {
        self.db.lock().unwrap().execute(
            "UPDATE messages SET status = 'sent' WHERE peer_id = ?1 AND id = ?2 AND outgoing = 1",
            params![peer_id, id],
        )?;
        Ok(())
    }

    pub fn mark_read(&self, peer_id: &str) -> Result<()> {
        self.db
            .lock()
            .unwrap()
            .execute("UPDATE messages SET read = 1 WHERE peer_id = ?1 AND read = 0", [peer_id])?;
        self.db
            .lock()
            .unwrap()
            .execute("UPDATE call_log SET read = 1 WHERE peer_id = ?1 AND group_id = '' AND read = 0", [peer_id])?;
        Ok(())
    }

    pub fn insert_call_log(&self, e: &CallLogEntry) -> Result<()> {
        self.db.lock().unwrap().execute(
            &format!("INSERT INTO call_log ({LOG_COLS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)"),
            params![e.id, e.peer_id, e.group_id, e.outgoing, e.outcome, e.ts, e.duration_ms, e.read],
        )?;
        Ok(())
    }

    /// The newest 200 calls with a person (1:1) or in a group, oldest first.
    pub fn call_log(&self, peer_id: Option<&str>, group_id: Option<&str>) -> Result<Vec<CallLogEntry>> {
        let db = self.db.lock().unwrap();
        let (cond, key) = match (peer_id, group_id) {
            (_, Some(g)) => ("group_id = ?1 AND group_id != ''", g),
            (Some(p), None) => ("peer_id = ?1 AND group_id = ''", p),
            (None, None) => bail!("which call log?"),
        };
        let mut st = db.prepare(&format!("SELECT {LOG_COLS} FROM call_log WHERE {cond} ORDER BY ts DESC, rowid DESC LIMIT 200"))?;
        let mut v = st.query_map([key], row_to_log)?.collect::<rusqlite::Result<Vec<_>>>()?;
        v.reverse();
        Ok(v)
    }

    pub fn insert_transfer(&self, t: &Transfer) -> Result<bool> {
        let n = self.db.lock().unwrap().execute(
            &format!("INSERT OR IGNORE INTO transfers ({TR_COLS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)"),
            params![t.peer_id, t.id, t.outgoing, t.name, t.size as i64, t.bytes as i64, t.status, t.ts, t.path, t.error, t.group_id],
        )?;
        Ok(n == 1)
    }

    pub fn transfer(&self, peer_id: &str, id: &str) -> Result<Option<Transfer>> {
        Ok(self
            .db
            .lock()
            .unwrap()
            .query_row(&format!("SELECT {TR_COLS} FROM transfers WHERE peer_id = ?1 AND id = ?2"), [peer_id, id], row_to_transfer)
            .optional()?)
    }

    /// The newest 200 1:1 transfers with a peer, oldest first.
    pub fn transfers(&self, peer_id: &str) -> Result<Vec<Transfer>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare(&format!(
            "SELECT {TR_COLS} FROM transfers WHERE peer_id = ?1 AND group_id = '' ORDER BY ts DESC LIMIT 200"
        ))?;
        let mut v = st.query_map([peer_id], row_to_transfer)?.collect::<rusqlite::Result<Vec<_>>>()?;
        v.reverse();
        Ok(v)
    }

    /// The newest transfers in a group (one row per member for files we sent), oldest first.
    pub fn group_transfers(&self, group_id: &str) -> Result<Vec<Transfer>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare(&format!("SELECT {TR_COLS} FROM transfers WHERE group_id = ?1 ORDER BY ts DESC LIMIT 1000"))?;
        let mut v = st.query_map([group_id], row_to_transfer)?.collect::<rusqlite::Result<Vec<_>>>()?;
        v.reverse();
        Ok(v)
    }

    pub fn transfers_with_status(&self, outgoing: bool, status: &str) -> Result<Vec<Transfer>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare(&format!("SELECT {TR_COLS} FROM transfers WHERE outgoing = ?1 AND status = ?2 ORDER BY ts"))?;
        Ok(st.query_map(params![outgoing, status], row_to_transfer)?.collect::<rusqlite::Result<_>>()?)
    }

    /// Change status only if the current status is one of `from`. Returns whether it changed.
    pub fn transition(&self, peer_id: &str, id: &str, from: &[&str], to: &str, error: Option<&str>) -> Result<bool> {
        let db = self.db.lock().unwrap();
        let cur: Option<String> = db
            .query_row("SELECT status FROM transfers WHERE peer_id = ?1 AND id = ?2", [peer_id, id], |r| r.get(0))
            .optional()?;
        match cur {
            Some(c) if from.contains(&c.as_str()) => {
                db.execute(
                    "UPDATE transfers SET status = ?3, error = ?4 WHERE peer_id = ?1 AND id = ?2",
                    params![peer_id, id, to, error],
                )?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    pub fn set_transfer_bytes(&self, peer_id: &str, id: &str, bytes: u64) -> Result<()> {
        self.db.lock().unwrap().execute(
            "UPDATE transfers SET bytes = ?3 WHERE peer_id = ?1 AND id = ?2",
            params![peer_id, id, bytes as i64],
        )?;
        Ok(())
    }

    pub fn set_transfer_path(&self, peer_id: &str, id: &str, path: &str) -> Result<()> {
        self.db.lock().unwrap().execute(
            "UPDATE transfers SET path = ?3 WHERE peer_id = ?1 AND id = ?2",
            params![peer_id, id, path],
        )?;
        Ok(())
    }

    /// peer id → number of unread incoming messages.
    pub fn unread_counts(&self) -> Result<std::collections::HashMap<String, u32>> {
        let db = self.db.lock().unwrap();
        // Unread messages plus file offers waiting for an answer.
        let mut st = db.prepare(
            "SELECT peer_id, SUM(n) FROM (
                SELECT peer_id, COUNT(*) AS n FROM messages WHERE outgoing = 0 AND read = 0 GROUP BY peer_id
                UNION ALL
                SELECT peer_id, COUNT(*) AS n FROM transfers WHERE outgoing = 0 AND status = 'offered' AND group_id = '' GROUP BY peer_id
                UNION ALL
                SELECT peer_id, COUNT(*) AS n FROM call_log WHERE read = 0 AND group_id = '' GROUP BY peer_id
             ) GROUP BY peer_id",
        )?;
        Ok(st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    // ---- groups ----

    pub fn group(&self, id: &str) -> Result<Option<GroupInfo>> {
        Ok(self.group_versioned(id)?.map(|(g, _)| g))
    }

    /// The group and its local version, read together.
    pub fn group_versioned(&self, id: &str) -> Result<Option<(GroupInfo, i64)>> {
        let db = self.db.lock().unwrap();
        type Head = (String, i64, i64, String, String, i64);
        let head: Option<Head> = db
            .query_row("SELECT name, name_ts, version, color, avatar, looks_ts FROM groups WHERE id = ?1", [id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))
            })
            .optional()?;
        let Some((name, name_ts, version, color, avatar, looks_ts)) = head else { return Ok(None) };
        let mut st =
            db.prepare("SELECT peer_id, name, joined, ts, history_from FROM group_members WHERE group_id = ?1 ORDER BY peer_id")?;
        let members = st
            .query_map([id], |r| {
                Ok(Member { id: r.get(0)?, name: r.get(1)?, joined: r.get(2)?, ts: r.get(3)?, history_from: r.get(4)? })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Some((GroupInfo { id: id.to_string(), name, name_ts, members, color, avatar, looks_ts }, version)))
    }

    pub fn group_ids(&self) -> Result<Vec<String>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare("SELECT id FROM groups ORDER BY created_ms")?;
        Ok(st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    /// Insert or replace a group and its members, keeping what members are known to have.
    /// Returns the new local version.
    pub fn save_group(&self, g: &GroupInfo) -> Result<i64> {
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction()?;
        tx.execute(
            "INSERT INTO groups (id, name, name_ts, created_ms, version, color, avatar, looks_ts) VALUES (?1, ?2, ?3, ?4, 1, ?5, ?6, ?7)
             ON CONFLICT(id) DO UPDATE SET name = ?2, name_ts = ?3, version = version + 1, color = ?5, avatar = ?6, looks_ts = ?7",
            params![g.id, g.name, g.name_ts, now_ms(), g.color, g.avatar, g.looks_ts],
        )?;
        for m in &g.members {
            // Someone (re)joining starts over: they need every group copy from now on.
            tx.execute(
                "INSERT INTO group_members (group_id, peer_id, name, joined, ts, history_from) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(group_id, peer_id) DO UPDATE SET name = ?3, ts = ?5, history_from = ?6,
                    sent_rev = CASE WHEN ?4 AND NOT joined THEN 0 ELSE sent_rev END, joined = ?4",
                params![g.id, m.id, m.name, m.joined, m.ts, m.history_from],
            )?;
            if !m.joined {
                // Nothing more goes to someone who left.
                tx.execute("DELETE FROM group_outbox WHERE group_id = ?1 AND peer_id = ?2", params![g.id, m.id])?;
            }
        }
        let version = tx.query_row("SELECT version FROM groups WHERE id = ?1", [&g.id], |r| r.get(0))?;
        tx.commit()?;
        Ok(version)
    }

    /// peer id → the group version that peer is known to have.
    pub fn sent_revs(&self, group_id: &str) -> Result<std::collections::HashMap<String, i64>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare("SELECT peer_id, sent_rev FROM group_members WHERE group_id = ?1")?;
        Ok(st.query_map([group_id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
    }

    /// They lost their copy (e.g. a reinstall): send it again.
    pub fn reset_sent_rev(&self, group_id: &str, peer_id: &str) -> Result<()> {
        self.db
            .lock()
            .unwrap()
            .execute("UPDATE group_members SET sent_rev = 0 WHERE group_id = ?1 AND peer_id = ?2", params![group_id, peer_id])?;
        Ok(())
    }

    pub fn set_sent_rev(&self, group_id: &str, peer_id: &str, rev: i64) -> Result<()> {
        self.db.lock().unwrap().execute(
            "UPDATE group_members SET sent_rev = MAX(sent_rev, ?3) WHERE group_id = ?1 AND peer_id = ?2",
            params![group_id, peer_id, rev],
        )?;
        Ok(())
    }

    /// Store a group message; for an outgoing one, queue it for each recipient.
    /// Returns false if it was already stored.
    pub fn insert_group_message(&self, m: &GroupMessage, recipients: &[String]) -> Result<bool> {
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction()?;
        let n = tx.execute(
            "INSERT OR IGNORE INTO group_messages (group_id, id, sender, outgoing, text, ts, read, recipients, pk, sig, reply_to, mentions)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![m.group_id, m.id, m.sender, m.outgoing, m.text, m.ts, m.read, recipients.len() as i64, m.pk, m.sig, m.reply_to, m.mentions.join(",")],
        )?;
        if n == 1 {
            for p in recipients {
                tx.execute(
                    "INSERT OR IGNORE INTO group_outbox (group_id, msg_id, peer_id, ts) VALUES (?1, ?2, ?3, ?4)",
                    params![m.group_id, m.id, p, m.ts],
                )?;
            }
        }
        tx.commit()?;
        Ok(n == 1)
    }

    pub fn group_message(&self, group_id: &str, id: &str) -> Result<Option<GroupMessage>> {
        let db = self.db.lock().unwrap();
        let m = db
            .query_row(&format!("SELECT {GM_COLS} FROM group_messages m WHERE group_id = ?1 AND id = ?2"), [group_id, id], row_to_gm)
            .optional()?;
        Ok(match m {
            Some(mut m) => {
                m.reactions = reactions_in(&db, &scope_group(group_id), [id])?.remove(id).unwrap_or_default();
                Some(m)
            }
            None => None,
        })
    }

    /// The author changed a group message (newer edits win).
    pub fn edit_group_message(&self, group_id: &str, id: &str, sender: &str, text: &str, ts: i64) -> Result<bool> {
        let n = self.db.lock().unwrap().execute(
            "UPDATE group_messages SET edit_text = ?4, edited_ts = ?5
             WHERE group_id = ?1 AND id = ?2 AND sender = ?3 AND deleted = 0 AND edited_ts < ?5",
            params![group_id, id, sender, text, ts],
        )?;
        Ok(n == 1)
    }

    /// The author deleted a group message. The signed original stays (unshown) so members can
    /// still pass it on and compare what they have.
    pub fn delete_group_message(&self, group_id: &str, id: &str, sender: &str) -> Result<bool> {
        let n = self.db.lock().unwrap().execute(
            "UPDATE group_messages SET deleted = 1, edit_text = '' WHERE group_id = ?1 AND id = ?2 AND sender = ?3 AND deleted = 0",
            params![group_id, id, sender],
        )?;
        Ok(n == 1)
    }

    /// Newest `limit` messages before `before_ts` (or the newest overall), oldest first.
    pub fn group_messages(&self, group_id: &str, before_ts: Option<i64>, limit: u32) -> Result<Vec<GroupMessage>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare(&format!(
            "SELECT {GM_COLS} FROM group_messages m WHERE group_id = ?1 AND ts < ?2 ORDER BY ts DESC, rowid DESC LIMIT ?3"
        ))?;
        let mut v = st
            .query_map(params![group_id, before_ts.unwrap_or(i64::MAX), limit], row_to_gm)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        v.reverse();
        let mut r = reactions_in(&db, &scope_group(group_id), v.iter().map(|m| m.id.as_str()))?;
        for m in &mut v {
            m.reactions = r.remove(&m.id).unwrap_or_default();
        }
        Ok(v)
    }

    /// Peers that queued group messages are waiting for.
    pub fn outbox_peers(&self) -> Result<Vec<String>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare("SELECT DISTINCT peer_id FROM group_outbox")?;
        Ok(st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    /// Messages waiting for one peer, oldest first.
    pub fn outbox_for(&self, peer_id: &str) -> Result<Vec<GroupMessage>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare(&format!(
            "SELECT {GM_COLS} FROM group_outbox o JOIN group_messages m ON m.group_id = o.group_id AND m.id = o.msg_id
             WHERE o.peer_id = ?1 ORDER BY o.ts, m.rowid"
        ))?;
        Ok(st.query_map([peer_id], row_to_gm)?.collect::<rusqlite::Result<_>>()?)
    }

    /// Members a message is still waiting for.
    pub fn waiting_for(&self, group_id: &str, msg_id: &str) -> Result<Vec<String>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare("SELECT peer_id FROM group_outbox WHERE group_id = ?1 AND msg_id = ?2 ORDER BY peer_id")?;
        Ok(st.query_map([group_id, msg_id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    /// Ids of the signed messages (the ones members can pass on) since `since`, newest
    /// `limit`, sorted by id.
    pub fn signed_ids_since(&self, group_id: &str, since: i64, limit: u32) -> Result<Vec<String>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare(
            "SELECT id FROM group_messages WHERE group_id = ?1 AND ts >= ?2 AND sig IS NOT NULL
             ORDER BY ts DESC, id DESC LIMIT ?3",
        )?;
        let mut v: Vec<String> = st.query_map(params![group_id, since, limit], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        v.sort();
        Ok(v)
    }

    /// These signed messages, oldest first.
    pub fn signed_messages(&self, group_id: &str, ids: &[String]) -> Result<Vec<GroupMessage>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare(&format!("SELECT {GM_COLS} FROM group_messages m WHERE group_id = ?1 AND id = ?2 AND sig IS NOT NULL"))?;
        let mut v = Vec::new();
        for id in ids {
            if let Some(m) = st.query_row([group_id, id.as_str()], row_to_gm).optional()? {
                v.push(m);
            }
        }
        v.sort_by_key(|m| m.ts);
        Ok(v)
    }

    pub fn outbox_done(&self, group_id: &str, msg_id: &str, peer_id: &str) -> Result<()> {
        self.db.lock().unwrap().execute(
            "DELETE FROM group_outbox WHERE group_id = ?1 AND msg_id = ?2 AND peer_id = ?3",
            params![group_id, msg_id, peer_id],
        )?;
        Ok(())
    }

    pub fn mark_group_read(&self, group_id: &str) -> Result<()> {
        self.db
            .lock()
            .unwrap()
            .execute("UPDATE group_messages SET read = 1 WHERE group_id = ?1 AND read = 0", [group_id])?;
        self.db
            .lock()
            .unwrap()
            .execute("UPDATE call_log SET read = 1 WHERE group_id = ?1 AND read = 0", [group_id])?;
        Ok(())
    }

    /// group id → (unread messages plus file offers waiting for an answer, newest activity time,
    /// newest thing received: message, file offer or call from someone else; 0 = none).
    pub fn group_activity(&self) -> Result<std::collections::HashMap<String, (u32, i64, i64)>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare(
            "SELECT group_id, SUM(n), MAX(ts), MAX(t_in) FROM (
                SELECT group_id, SUM(outgoing = 0 AND read = 0) AS n, MAX(ts) AS ts,
                    MAX(CASE WHEN outgoing = 0 THEN ts END) AS t_in FROM group_messages GROUP BY group_id
                UNION ALL
                SELECT group_id, SUM(outgoing = 0 AND status = 'offered') AS n, MAX(ts) AS ts,
                    MAX(CASE WHEN outgoing = 0 THEN ts END) AS t_in FROM transfers WHERE group_id != '' GROUP BY group_id
                UNION ALL
                SELECT group_id, SUM(read = 0) AS n, MAX(ts) AS ts,
                    MAX(CASE WHEN outgoing = 0 THEN ts END) AS t_in FROM call_log WHERE group_id != '' GROUP BY group_id
             ) GROUP BY group_id",
        )?;
        Ok(st
            .query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get::<_, Option<i64>>(3)?.unwrap_or(0)))))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// peer id → time of the newest thing received from them in our 1:1 chat (message, file
    /// offer, call). Chats are sorted by it.
    pub fn last_incoming(&self) -> Result<std::collections::HashMap<String, i64>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare(
            "SELECT peer_id, MAX(ts) FROM (
                SELECT peer_id, MAX(ts) AS ts FROM messages WHERE outgoing = 0 GROUP BY peer_id
                UNION ALL
                SELECT peer_id, MAX(ts) AS ts FROM transfers WHERE outgoing = 0 AND group_id = '' GROUP BY peer_id
                UNION ALL
                SELECT peer_id, MAX(ts) AS ts FROM call_log WHERE outgoing = 0 AND group_id = '' GROUP BY peer_id
             ) GROUP BY peer_id",
        )?;
        Ok(st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }
}

/// One entry of a group's member list. The entry with the newest `ts` wins when copies merge.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Member {
    pub id: String,
    pub name: String,
    pub joined: bool,
    pub ts: i64,
    /// Messages from this time on may be passed to them (0: from `ts`, when they joined).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub history_from: i64,
}

/// A group as stored and as sent between members.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct GroupInfo {
    pub id: String,
    pub name: String,
    pub name_ts: i64,
    pub members: Vec<Member>,
    /// Its color and picture (like a person's: `""`, `b:<name>` or `c:<hash>`), and when they
    /// last changed. Older versions drop these and pass the group on without them.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub color: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub avatar: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub looks_ts: i64,
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq, Default)]
pub struct GroupMessage {
    pub group_id: String,
    pub id: String,
    pub sender: String,
    pub outgoing: bool,
    pub text: String,
    pub ts: i64,
    pub read: bool,
    /// Outgoing: how many members it was sent to, and how many still haven't got it.
    pub recipients: u32,
    pub pending: u32,
    /// The author's public key and signature (none for messages from before 0.3).
    #[serde(skip)]
    pub pk: Option<Vec<u8>>,
    #[serde(skip)]
    pub sig: Option<Vec<u8>>,
    /// The message this answers ("" = none) and the members it mentions (not signed).
    pub reply_to: String,
    pub mentions: Vec<String>,
    /// The text after the author's last edit (`text` stays as signed, so it can be passed on).
    pub edited_text: Option<String>,
    pub edited_ts: i64,
    pub deleted: bool,
    pub reactions: Vec<Reaction>,
}

const GM_COLS: &str = "m.group_id, m.id, m.sender, m.outgoing, m.text, m.ts, m.read, m.recipients,
    (SELECT COUNT(*) FROM group_outbox x WHERE x.group_id = m.group_id AND x.msg_id = m.id), m.pk, m.sig,
    m.reply_to, m.mentions, m.edit_text, m.edited_ts, m.deleted";

fn like_pattern(q: &str) -> String {
    let esc = q.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
    format!("%{esc}%")
}

/// Reactions to these messages, by message id.
fn reactions_in<'a>(db: &Connection, scope: &str, ids: impl IntoIterator<Item = &'a str>) -> Result<HashMap<String, Vec<Reaction>>> {
    let mut st = db.prepare_cached("SELECT emoji, by FROM reactions WHERE scope = ?1 AND msg_id = ?2 ORDER BY ts")?;
    let mut out = HashMap::new();
    for id in ids {
        let mut list: Vec<Reaction> = Vec::new();
        for row in st.query_map([scope, id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (emoji, by) = row?;
            match list.iter_mut().find(|x| x.emoji == emoji) {
                Some(x) => x.by.push(by),
                None => list.push(Reaction { emoji, by: vec![by] }),
            }
        }
        if !list.is_empty() {
            out.insert(id.to_string(), list);
        }
    }
    Ok(out)
}

fn row_to_gm(r: &rusqlite::Row) -> rusqlite::Result<GroupMessage> {
    Ok(GroupMessage {
        group_id: r.get(0)?,
        id: r.get(1)?,
        sender: r.get(2)?,
        outgoing: r.get(3)?,
        text: r.get(4)?,
        ts: r.get(5)?,
        read: r.get(6)?,
        recipients: r.get(7)?,
        pending: r.get(8)?,
        pk: r.get(9)?,
        sig: r.get(10)?,
        reply_to: r.get(11)?,
        mentions: r.get::<_, String>(12)?.split(',').filter(|x| !x.is_empty()).map(String::from).collect(),
        edited_text: {
            let ts: i64 = r.get(14)?;
            if ts > 0 { Some(r.get(13)?) } else { None }
        },
        edited_ts: r.get(14)?,
        deleted: r.get(15)?,
        reactions: vec![],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(id: &str, outgoing: bool, ts: i64) -> Message {
        Message {
            id: id.into(),
            peer_id: "p".into(),
            outgoing,
            text: format!("hi {id}"),
            ts,
            status: if outgoing { "pending".into() } else { "received".into() },
            read: outgoing,
            ..Default::default()
        }
    }

    #[test]
    fn pinning() {
        let s = Store::memory();
        s.pin("p", &[1; 32], "Desk", "linux").unwrap();
        s.pin("p", &[1; 32], "Desk 2", "").unwrap();
        assert!(s.pin("p", &[2; 32], "Evil", "linux").is_err());
        let k = s.known_peers().unwrap();
        assert_eq!((k[0].name.as_str(), k[0].os.as_str(), k[0].verified), ("Desk 2", "linux", false));
        s.set_verified("p", true).unwrap();
        assert!(s.known_peers().unwrap()[0].verified);
        s.update_looks("p", "Desk 3", "#112233", "b:fox").unwrap();
        s.update_looks("unknown", "X", "", "").unwrap();
        let k = &s.known_peers().unwrap()[0];
        assert_eq!((k.name.as_str(), k.color.as_str(), k.avatar.as_str()), ("Desk 3", "#112233", "b:fox"));
        assert!(s.set_verified("nobody", true).is_err());
    }

    #[test]
    fn transfer_transitions() {
        let s = Store::memory();
        let t = Transfer {
            id: "t1".into(),
            peer_id: "p".into(),
            outgoing: false,
            name: "a.txt".into(),
            size: 10,
            bytes: 0,
            status: "offered".into(),
            ts: 1,
            path: String::new(),
            error: None,
            rate: 0,
            group_id: String::new(),
        };
        assert!(s.insert_transfer(&t).unwrap());
        assert!(!s.insert_transfer(&t).unwrap());
        assert!(s.transition("p", "t1", &["offered"], "transferring", None).unwrap());
        assert!(!s.transition("p", "t1", &["offered"], "declined", None).unwrap(), "wrong current status");
        s.set_transfer_bytes("p", "t1", 7).unwrap();
        assert_eq!(s.transfers_with_status(false, "transferring").unwrap()[0].bytes, 7);
        assert!(s.transition("p", "t1", &["transferring"], "failed", Some("boom")).unwrap());
        assert_eq!(s.transfer("p", "t1").unwrap().unwrap().error.as_deref(), Some("boom"));
    }

    #[test]
    fn messages_flow() {
        let s = Store::memory();
        assert!(s.insert_message(&msg("a", true, 10)).unwrap());
        assert!(!s.insert_message(&msg("a", true, 10)).unwrap(), "duplicates are ignored");
        s.insert_message(&msg("b", false, 20)).unwrap();
        s.insert_message(&msg("c", false, 30)).unwrap();

        assert_eq!(s.peers_with_pending().unwrap(), vec!["p"]);
        assert_eq!(s.pending("p").unwrap().len(), 1);
        s.mark_sent("p", "a").unwrap();
        assert!(s.pending("p").unwrap().is_empty());

        assert_eq!(s.unread_counts().unwrap()["p"], 2);
        s.mark_read("p").unwrap();
        assert!(s.unread_counts().unwrap().is_empty());

        let all = s.messages("p", None, 50).unwrap();
        assert_eq!(all.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["a", "b", "c"]);
        let page = s.messages("p", Some(30), 1).unwrap();
        assert_eq!(page[0].id, "b");
    }

    #[test]
    fn last_incoming_ignores_my_messages() {
        // Chats sort by it: my own later message doesn't move the chat.
        let s = Store::memory();
        s.insert_message(&msg("b", false, 20)).unwrap();
        s.insert_message(&msg("c", false, 30)).unwrap();
        s.insert_message(&msg("d", true, 40)).unwrap();
        assert_eq!(s.last_incoming().unwrap()["p"], 30);
        s.mark_read("p").unwrap();
        assert_eq!(s.last_incoming().unwrap()["p"], 30, "reading doesn't change it");
    }
}
