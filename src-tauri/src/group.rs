//! Groups: a named set of members who share a chat.
//!
//! Every member keeps a full copy of the group. Copies merge entry by entry (the member
//! entry with the newest `ts` wins), so people can be added from several computers at
//! once and leaving is just a newer entry. Each member's copy is pushed to every other
//! member until they have it.
//!
//! Group messages go directly from the sender to each member and wait in a per-member
//! outbox until delivered, like 1:1 chat.

use crate::chat::MAX_TEXT_CHARS;
use crate::discovery::Discovery;
use crate::protocol::{clean, valid_id};
use crate::store::{now_ms, GroupInfo, GroupMessage, Member, Store};
use crate::transport::{Request, Response, Transport};
use anyhow::{anyhow, bail, Result};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Most people in one group (calls and screen sharing go to everyone directly).
pub const MAX_MEMBERS: usize = 16;
/// Member entries including people who left.
const MAX_ENTRIES: usize = 64;
pub const MAX_NAME: usize = 64;
const SYNC_EVERY: Duration = Duration::from_secs(3);
/// Entries stamped further in the future than this are refused (they would never lose a merge).
const MAX_CLOCK_SKEW_MS: i64 = 24 * 3600 * 1000;

#[derive(Clone, Debug, Serialize)]
pub struct MemberView {
    pub id: String,
    pub name: String,
    pub joined: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct GroupView {
    pub id: String,
    pub name: String,
    /// Everyone currently in the group, including me.
    pub members: Vec<MemberView>,
    /// Whether I am still in it.
    pub joined: bool,
    pub unread: u32,
    pub last_ts: i64,
}

pub type OnGroup = Arc<dyn Fn(&GroupView) + Send + Sync>;
pub type OnGroupMessage = Arc<dyn Fn(&GroupMessage) + Send + Sync>;

struct Inner {
    store: Arc<Store>,
    transport: Transport,
    disc: Discovery,
    me: String,
    on_group: OnGroup,
    on_message: OnGroupMessage,
    syncing: Mutex<HashSet<String>>,
}

#[derive(Clone)]
pub struct Groups(Arc<Inner>);

fn new_id() -> Result<String> {
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).map_err(|e| anyhow!("random generator failed: {e}"))?;
    Ok(hex::encode(b))
}

/// The newest change in a group copy.
fn rev(g: &GroupInfo) -> i64 {
    g.members.iter().map(|m| m.ts).chain([g.name_ts]).max().unwrap_or(0)
}

/// A timestamp newer than anything in the group, even if this clock is behind.
fn stamp(g: &GroupInfo) -> i64 {
    now_ms().max(rev(g) + 1)
}

/// Combine two copies of a group. Ties go to "left" for members and the larger name.
pub fn merge(local: &GroupInfo, incoming: &GroupInfo) -> GroupInfo {
    let mut members: HashMap<String, Member> = local.members.iter().map(|m| (m.id.clone(), m.clone())).collect();
    for m in &incoming.members {
        let take = match members.get(&m.id) {
            None => true,
            Some(cur) => (m.ts, !m.joined, &m.name) > (cur.ts, !cur.joined, &cur.name),
        };
        if take {
            members.insert(m.id.clone(), m.clone());
        }
    }
    let mut members: Vec<Member> = members.into_values().collect();
    members.sort_by(|a, b| a.id.cmp(&b.id));
    let (name, name_ts) = if (incoming.name_ts, &incoming.name) > (local.name_ts, &local.name) {
        (incoming.name.clone(), incoming.name_ts)
    } else {
        (local.name.clone(), local.name_ts)
    };
    GroupInfo { id: local.id.clone(), name, name_ts, members }
}

fn normalized(mut g: GroupInfo) -> GroupInfo {
    g.members.sort_by(|a, b| a.id.cmp(&b.id));
    g
}

pub fn is_joined(g: &GroupInfo, id: &str) -> bool {
    g.members.iter().any(|m| m.id == id && m.joined)
}

fn joined_count(g: &GroupInfo) -> usize {
    g.members.iter().filter(|m| m.joined).count()
}

/// Make a group received from the network safe to store. `None` if unusable.
fn sanitize(mut g: GroupInfo) -> Option<GroupInfo> {
    let limit = now_ms() + MAX_CLOCK_SKEW_MS;
    if !valid_id(&g.id) || g.members.len() > MAX_ENTRIES || g.name_ts > limit {
        return None;
    }
    g.name = clean(&g.name, MAX_NAME);
    if g.name.is_empty() {
        g.name = "Group".into();
    }
    let mut seen = HashSet::new();
    for m in &mut g.members {
        if !valid_id(&m.id) || !seen.insert(m.id.clone()) || m.ts > limit {
            return None;
        }
        m.name = clean(&m.name, MAX_NAME);
        if m.name.is_empty() {
            m.name = "Unknown".into();
        }
    }
    if joined_count(&g) > MAX_MEMBERS {
        return None;
    }
    Some(normalized(g))
}

impl Groups {
    pub fn new(store: Arc<Store>, transport: Transport, disc: Discovery, me: String, on_group: OnGroup, on_message: OnGroupMessage) -> Self {
        Self(Arc::new(Inner { store, transport, disc, me, on_group, on_message, syncing: Mutex::default() }))
    }

    /// Start the loop that pushes group changes and queued messages to members.
    pub fn start(&self) {
        let g = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(SYNC_EVERY).await;
                match g.peers_waiting() {
                    Ok(peers) => {
                        for p in peers.into_iter().filter(|p| g.0.disc.is_online(p)) {
                            tokio::spawn(g.clone().sync_peer(p));
                        }
                    }
                    Err(e) => log::warn!("group sync check failed: {e:#}"),
                }
            }
        });
    }

    /// Members that lack the newest copy of a group or have messages waiting.
    fn peers_waiting(&self) -> Result<HashSet<String>> {
        let mut out: HashSet<String> = self.0.store.outbox_peers()?.into_iter().collect();
        for id in self.0.store.group_ids()? {
            let Some((g, version)) = self.0.store.group_versioned(&id)? else { continue };
            let sent = self.0.store.sent_revs(&id)?;
            for m in g.members.iter().filter(|m| m.joined && m.id != self.0.me) {
                if sent.get(&m.id).copied().unwrap_or(0) < version {
                    out.insert(m.id.clone());
                }
            }
        }
        Ok(out)
    }

    fn kick(&self, peers: impl IntoIterator<Item = String>) {
        for p in peers {
            if p != self.0.me && self.0.disc.is_online(&p) {
                tokio::spawn(self.clone().sync_peer(p));
            }
        }
    }

    /// Bring one member up to date: group copies first, then queued messages in order.
    async fn sync_peer(self, peer: String) {
        if !self.0.syncing.lock().unwrap().insert(peer.clone()) {
            return; // already running for this peer
        }
        if let Err(e) = self.sync_peer_inner(&peer).await {
            log::debug!("group sync with {peer} stopped: {e:#}");
        }
        self.0.syncing.lock().unwrap().remove(&peer);
    }

    async fn sync_peer_inner(&self, peer: &str) -> Result<()> {
        for id in self.0.store.group_ids()? {
            let Some((g, version)) = self.0.store.group_versioned(&id)? else { continue };
            if !is_joined(&g, peer) {
                continue;
            }
            if self.0.store.sent_revs(&id)?.get(peer).copied().unwrap_or(0) >= version {
                continue;
            }
            match self.0.transport.request(peer, &Request::GroupUpdate { group: g }).await? {
                Response::Ok => self.0.store.set_sent_rev(&id, peer, version)?,
                Response::Error { message } => bail!("refused group {id}: {message}"),
            }
        }
        for m in self.0.store.outbox_for(peer)? {
            let req = Request::GroupChat { group_id: m.group_id.clone(), id: m.id.clone(), ts: m.ts, text: m.text.clone() };
            match self.0.transport.request(peer, &req).await? {
                Response::Ok => {
                    self.0.store.outbox_done(&m.group_id, &m.id, peer)?;
                    if let Some(m) = self.0.store.group_message(&m.group_id, &m.id)? {
                        (self.0.on_message)(&m);
                    }
                }
                Response::Error { message } => bail!("refused message: {message}"),
            }
        }
        Ok(())
    }

    // ---- views ----

    fn view(&self, g: &GroupInfo, activity: &HashMap<String, (u32, i64)>) -> GroupView {
        let (unread, last_ts) = activity.get(&g.id).copied().unwrap_or((0, 0));
        GroupView {
            id: g.id.clone(),
            name: g.name.clone(),
            members: g
                .members
                .iter()
                .filter(|m| m.joined)
                .map(|m| MemberView { id: m.id.clone(), name: m.name.clone(), joined: m.joined })
                .collect(),
            joined: is_joined(g, &self.0.me),
            unread,
            last_ts,
        }
    }

    /// All groups, most recently active first.
    pub fn list(&self) -> Result<Vec<GroupView>> {
        let activity = self.0.store.group_activity()?;
        let mut v = Vec::new();
        for id in self.0.store.group_ids()? {
            if let Some(g) = self.0.store.group(&id)? {
                v.push(self.view(&g, &activity));
            }
        }
        v.sort_by(|a, b| b.last_ts.cmp(&a.last_ts).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        Ok(v)
    }

    pub fn get(&self, id: &str) -> Result<GroupInfo> {
        self.0.store.group(id)?.ok_or_else(|| anyhow!("There's no such group."))
    }

    fn emit(&self, g: &GroupInfo) {
        let activity = self.0.store.group_activity().unwrap_or_default();
        (self.0.on_group)(&self.view(g, &activity));
    }

    fn save_and_announce(&self, g: &GroupInfo) -> Result<GroupView> {
        self.0.store.save_group(g)?;
        self.emit(g);
        self.kick(g.members.iter().filter(|m| m.joined).map(|m| m.id.clone()));
        let activity = self.0.store.group_activity()?;
        Ok(self.view(g, &activity))
    }

    // ---- local actions ----

    /// `members` are (id, name) of the others; I am added automatically.
    pub fn create(&self, name: &str, my_name: &str, members: &[(String, String)]) -> Result<GroupView> {
        let name = clean(name, MAX_NAME);
        if name.is_empty() {
            bail!("Give the group a name.");
        }
        let others: Vec<&(String, String)> = members.iter().filter(|(id, _)| *id != self.0.me).collect();
        if others.is_empty() {
            bail!("Pick at least one person for the group.");
        }
        if others.len() + 1 > MAX_MEMBERS {
            bail!("A group can have at most {MAX_MEMBERS} people.");
        }
        let ts = now_ms();
        let mut list = vec![Member { id: self.0.me.clone(), name: clean(my_name, MAX_NAME), joined: true, ts }];
        for (id, n) in others {
            if !valid_id(id) {
                bail!("Unknown computer.");
            }
            list.push(Member { id: id.clone(), name: clean(n, MAX_NAME), joined: true, ts });
        }
        let g = normalized(GroupInfo { id: new_id()?, name, name_ts: ts, members: list });
        self.save_and_announce(&g)
    }

    pub fn add_members(&self, group_id: &str, members: &[(String, String)]) -> Result<GroupView> {
        let mut g = self.get(group_id)?;
        if !is_joined(&g, &self.0.me) {
            bail!("You're no longer in this group.");
        }
        let ts = stamp(&g);
        for (id, n) in members {
            if !valid_id(id) {
                bail!("Unknown computer.");
            }
            match g.members.iter_mut().find(|m| m.id == *id) {
                Some(m) if m.joined => {}
                Some(m) => {
                    m.joined = true;
                    m.ts = ts;
                    m.name = clean(n, MAX_NAME);
                }
                None => g.members.push(Member { id: id.clone(), name: clean(n, MAX_NAME), joined: true, ts }),
            }
        }
        if joined_count(&g) > MAX_MEMBERS {
            bail!("A group can have at most {MAX_MEMBERS} people.");
        }
        if g.members.len() > MAX_ENTRIES {
            bail!("This group has had too many members.");
        }
        self.save_and_announce(&normalized(g))
    }

    pub fn rename(&self, group_id: &str, name: &str) -> Result<GroupView> {
        let mut g = self.get(group_id)?;
        if !is_joined(&g, &self.0.me) {
            bail!("You're no longer in this group.");
        }
        let name = clean(name, MAX_NAME);
        if name.is_empty() {
            bail!("Give the group a name.");
        }
        g.name_ts = stamp(&g);
        g.name = name;
        self.save_and_announce(&g)
    }

    pub fn leave(&self, group_id: &str) -> Result<GroupView> {
        let mut g = self.get(group_id)?;
        let ts = stamp(&g);
        if let Some(m) = g.members.iter_mut().find(|m| m.id == self.0.me) {
            m.joined = false;
            m.ts = ts;
        }
        self.save_and_announce(&g)
    }

    pub fn send(&self, group_id: &str, text: &str) -> Result<GroupMessage> {
        let text = text.trim_end();
        if text.trim().is_empty() {
            bail!("Message is empty.");
        }
        if text.chars().count() > MAX_TEXT_CHARS {
            bail!("Message is too long (at most {MAX_TEXT_CHARS} characters).");
        }
        let g = self.get(group_id)?;
        if !is_joined(&g, &self.0.me) {
            bail!("You're no longer in this group.");
        }
        let recipients: Vec<String> = g.members.iter().filter(|m| m.joined && m.id != self.0.me).map(|m| m.id.clone()).collect();
        let m = GroupMessage {
            group_id: group_id.to_string(),
            id: new_id()?,
            sender: self.0.me.clone(),
            outgoing: true,
            text: text.to_string(),
            ts: now_ms(),
            read: true,
            recipients: recipients.len() as u32,
            pending: recipients.len() as u32,
        };
        self.0.store.insert_group_message(&m, &recipients)?;
        (self.0.on_message)(&m);
        self.kick(recipients);
        Ok(m)
    }

    // ---- from the network ----

    pub fn on_update(&self, from: &str, incoming: GroupInfo) -> Response {
        let Some(incoming) = sanitize(incoming) else {
            return Response::Error { message: "invalid group".into() };
        };
        let local = match self.0.store.group(&incoming.id) {
            Ok(l) => l,
            Err(e) => {
                log::warn!("can't read group: {e:#}");
                return Response::Error { message: "storage error".into() };
            }
        };
        // The sender must be in the group, by our copy or theirs (they may have been added
        // by someone we haven't heard from yet). Group ids are only known to members.
        let allowed = local.as_ref().is_some_and(|l| is_joined(l, from)) || is_joined(&incoming, from);
        if !allowed {
            return Response::Error { message: "not a member".into() };
        }
        if local.is_none() && !incoming.members.iter().any(|m| m.id == self.0.me) {
            return Response::Error { message: "not a member".into() };
        }
        let merged = match &local {
            Some(l) => merge(l, &incoming),
            None => incoming.clone(),
        };
        if local.as_ref() != Some(&merged) {
            if merged.members.len() > MAX_ENTRIES || joined_count(&merged) > MAX_MEMBERS {
                return Response::Error { message: "group is full".into() };
            }
            if let Err(e) = self.0.store.save_group(&merged) {
                log::warn!("can't store group: {e:#}");
                return Response::Error { message: "storage error".into() };
            }
            self.emit(&merged);
        }
        // If they sent exactly what we now have, they need nothing back.
        if merged == incoming {
            if let Ok(Some((_, version))) = self.0.store.group_versioned(&merged.id) {
                let _ = self.0.store.set_sent_rev(&merged.id, from, version);
            }
        }
        Response::Ok
    }

    pub fn on_chat(&self, from: &str, group_id: String, id: String, ts: i64, text: String) -> Response {
        if !valid_id(&group_id) || id.is_empty() || id.len() > 64 || text.chars().count() > MAX_TEXT_CHARS || text.trim().is_empty() {
            return Response::Error { message: "invalid message".into() };
        }
        let g = match self.0.store.group(&group_id) {
            Ok(Some(g)) => g,
            Ok(None) => return Response::Error { message: "unknown group".into() },
            Err(e) => {
                log::warn!("can't read group: {e:#}");
                return Response::Error { message: "storage error".into() };
            }
        };
        if !is_joined(&g, &self.0.me) {
            return Response::Ok; // we left: let them drop it
        }
        if !is_joined(&g, from) {
            return Response::Error { message: "not a member".into() };
        }
        let m = GroupMessage {
            group_id,
            id,
            sender: from.to_string(),
            outgoing: false,
            text,
            // Don't let a peer's clock put messages in our future.
            ts: ts.min(now_ms()),
            read: false,
            recipients: 0,
            pending: 0,
        };
        match self.0.store.insert_group_message(&m, &[]) {
            Ok(true) => {
                (self.0.on_message)(&m);
                self.emit(&g);
                Response::Ok
            }
            Ok(false) => Response::Ok, // duplicate after a retry
            Err(e) => {
                log::warn!("can't store group message: {e:#}");
                Response::Error { message: "storage error".into() }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(id: &str, joined: bool, ts: i64) -> Member {
        Member { id: id.repeat(16), name: id.into(), joined, ts }
    }

    fn g(name: &str, name_ts: i64, members: Vec<Member>) -> GroupInfo {
        normalized(GroupInfo { id: "0".repeat(16), name: name.into(), name_ts, members })
    }

    #[test]
    fn concurrent_adds_both_survive() {
        let base = g("team", 1, vec![m("a", true, 1), m("b", true, 1)]);
        let mut x = base.clone();
        x.members.push(m("c", true, 5));
        let mut y = base.clone();
        y.members.push(m("d", true, 6));
        let xy = merge(&normalized(x.clone()), &normalized(y.clone()));
        let yx = merge(&normalized(y), &normalized(x));
        assert_eq!(xy, yx, "merge order doesn't matter");
        assert_eq!(joined_count(&xy), 4);
    }

    #[test]
    fn newest_entry_wins_and_ties_go_to_leaving() {
        let a = g("team", 1, vec![m("a", true, 1), m("b", true, 5)]);
        let left = g("team", 1, vec![m("a", true, 1), m("b", false, 7)]);
        assert!(!is_joined(&merge(&a, &left), &"b".repeat(16)));
        assert!(!is_joined(&merge(&left, &a), &"b".repeat(16)), "an older 'joined' doesn't undo leaving");
        let readded = g("team", 1, vec![m("b", true, 9)]);
        assert!(is_joined(&merge(&left, &readded), &"b".repeat(16)));
        let tie = g("team", 1, vec![m("b", false, 5)]);
        assert!(!is_joined(&merge(&a, &tie), &"b".repeat(16)));
    }

    #[test]
    fn newest_name_wins() {
        let a = g("old", 1, vec![m("a", true, 1)]);
        let b = g("new", 2, vec![m("a", true, 1)]);
        assert_eq!(merge(&a, &b).name, "new");
        assert_eq!(merge(&b, &a).name, "new");
    }

    #[test]
    fn sanitize_rejects_junk() {
        let mut x = g("  evil\u{7}  ", 1, vec![m("a", true, 1)]);
        assert_eq!(sanitize(x.clone()).unwrap().name, "evil");
        x.members.push(m("a", true, 2));
        assert!(sanitize(x).is_none(), "duplicate member");
        let far = g("x", now_ms() + 2 * MAX_CLOCK_SKEW_MS, vec![m("a", true, 1)]);
        assert!(sanitize(far).is_none(), "far-future stamp");
        let big = g("x", 1, (0..MAX_MEMBERS + 1).map(|i| Member { id: format!("{i:016x}"), name: "p".into(), joined: true, ts: 1 }).collect());
        assert!(sanitize(big).is_none(), "too many members");
    }
}
