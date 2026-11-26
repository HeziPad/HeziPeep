//! Local SQLite database: known (pinned) peers and chat history.

use anyhow::{bail, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::path::Path;
use std::sync::Mutex;

pub struct Store {
    db: Mutex<Connection>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Message {
    pub id: String,
    pub peer_id: String,
    pub outgoing: bool,
    pub text: String,
    /// Milliseconds since the Unix epoch.
    pub ts: i64,
    /// Outgoing: "pending" (queued) or "sent" (stored by the peer). Incoming: "received".
    pub status: String,
    pub read: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct KnownPeer {
    pub id: String,
    pub name: String,
    pub os: String,
    pub last_seen: i64,
    pub verified: bool,
    pub fingerprint: String,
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
}

const TR_COLS: &str = "peer_id, id, outgoing, name, size, bytes, status, ts, path, error";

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
    })
}

fn row_to_message(r: &rusqlite::Row) -> rusqlite::Result<Message> {
    Ok(Message {
        peer_id: r.get(0)?,
        id: r.get(1)?,
        outgoing: r.get(2)?,
        text: r.get(3)?,
        ts: r.get(4)?,
        status: r.get(5)?,
        read: r.get(6)?,
    })
}

const MSG_COLS: &str = "peer_id, id, outgoing, text, ts, status, read";

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.execute_batch(SCHEMA)?;
        Ok(Self { db: Mutex::new(db) })
    }

    #[cfg(test)]
    pub fn memory() -> Self {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(SCHEMA).unwrap();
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
        let mut st = db.prepare("SELECT id, name, os, last_seen, verified, public_key FROM known_peers")?;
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
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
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
            &format!("INSERT OR IGNORE INTO messages ({MSG_COLS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)"),
            params![m.peer_id, m.id, m.outgoing, m.text, m.ts, m.status, m.read],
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
        Ok(v)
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
        Ok(())
    }

    pub fn insert_transfer(&self, t: &Transfer) -> Result<bool> {
        let n = self.db.lock().unwrap().execute(
            &format!("INSERT OR IGNORE INTO transfers ({TR_COLS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)"),
            params![t.peer_id, t.id, t.outgoing, t.name, t.size as i64, t.bytes as i64, t.status, t.ts, t.path, t.error],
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

    /// The newest 200 transfers with a peer, oldest first.
    pub fn transfers(&self, peer_id: &str) -> Result<Vec<Transfer>> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare(&format!("SELECT {TR_COLS} FROM transfers WHERE peer_id = ?1 ORDER BY ts DESC LIMIT 200"))?;
        let mut v = st.query_map([peer_id], row_to_transfer)?.collect::<rusqlite::Result<Vec<_>>>()?;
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
                SELECT peer_id, COUNT(*) AS n FROM transfers WHERE outgoing = 0 AND status = 'offered' GROUP BY peer_id
             ) GROUP BY peer_id",
        )?;
        Ok(st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }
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
}
