//! Groups: a named set of members who share a chat.
//!
//! Every member keeps a full copy of the group. Copies merge entry by entry (the member
//! entry with the newest `ts` wins), so people can be added from several computers at
//! once and leaving is just a newer entry. Each member's copy is pushed to every other
//! member until they have it.
//!
//! Group messages go directly from the sender to each member and wait in a per-member
//! outbox until delivered, like 1:1 chat. They are also signed by their author, so any
//! member can pass them on: members regularly compare which messages of the last 30 days
//! they have (a digest, then the ids) and send each other what's missing. A message
//! therefore reaches someone who was offline even if its sender has gone offline since,
//! and new members can get the recent history.
//!
//! Any member can add or remove people. Someone removed can't add themselves back.

use crate::chat::MAX_TEXT_CHARS;
use crate::discovery::Discovery;
use crate::protocol::{clean, valid_id};
use crate::identity::device_id;
use crate::store::{now_ms, GroupInfo, GroupMessage, Member, Store};
use crate::transport::{Request, Response, Transport};
use anyhow::{anyhow, bail, Result};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Most people in one group (calls and screen sharing go to everyone directly).
pub const MAX_MEMBERS: usize = 16;
/// Member entries including people who left.
const MAX_ENTRIES: usize = 64;
pub const MAX_NAME: usize = 64;
const SYNC_EVERY: Duration = Duration::from_secs(3);
/// How often members compare messages even when nothing seems to be waiting.
const RELAY_EVERY: Duration = Duration::from_secs(60);
/// Members pass on messages up to this old.
pub const HISTORY_MS: i64 = 30 * 24 * 3600 * 1000;
/// At most this many message ids are compared per group.
const MAX_HAVE_IDS: u32 = 2000;
/// Messages per `GroupMessages` request are capped by size (the RPC limit is 256 KiB).
const BATCH_BYTES: usize = 128 * 1024;
const MAX_BATCH: usize = 200;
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
    /// Newest message, file or call received from someone else (0 = none): chats sort by it.
    pub last_in: i64,
    pub color: String,
    pub avatar: String,
}

/// A group message as its author signed it; any member can pass it on.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct SignedMsg {
    pub id: String,
    pub sender: String,
    pub ts: i64,
    pub text: String,
    /// The author's Ed25519 public key (hex); its hash is the sender's device id.
    pub pk: String,
    pub sig: String,
    /// The message this answers and the members it mentions. Not signed (old versions verify
    /// only the fields above): someone passing it on could change which message a reply quotes.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reply_to: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<String>,
}

fn signed_bytes(group_id: &str, id: &str, sender: &str, ts: i64, text: &str) -> Vec<u8> {
    let mut b = Vec::with_capacity(64 + text.len());
    b.extend_from_slice(b"PPS-GM1");
    for part in [group_id, id, sender] {
        b.extend_from_slice(part.as_bytes());
        b.push(0);
    }
    b.extend_from_slice(&ts.to_le_bytes());
    b.extend_from_slice(text.as_bytes());
    b
}

fn to_signed(m: &GroupMessage) -> Option<SignedMsg> {
    Some(SignedMsg {
        id: m.id.clone(),
        sender: m.sender.clone(),
        ts: m.ts,
        text: m.text.clone(),
        pk: hex::encode(m.pk.as_ref()?),
        sig: hex::encode(m.sig.as_ref()?),
        reply_to: m.reply_to.clone(),
        mentions: m.mentions.clone(),
    })
}

/// Check a signed message; on success, its key and signature bytes.
fn verify(group_id: &str, m: &SignedMsg) -> Option<(Vec<u8>, Vec<u8>)> {
    let pk: [u8; 32] = hex::decode(&m.pk).ok()?.try_into().ok()?;
    let sig: [u8; 64] = hex::decode(&m.sig).ok()?.try_into().ok()?;
    if device_id(&pk) != m.sender {
        return None; // the key isn't the sender's
    }
    let key = VerifyingKey::from_bytes(&pk).ok()?;
    key.verify(&signed_bytes(group_id, &m.id, &m.sender, m.ts, &m.text), &Signature::from_bytes(&sig)).ok()?;
    Some((pk.to_vec(), sig.to_vec()))
}

/// A message id someone refers to (reply, edit, reaction).
pub fn valid_ref(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn digest(ids: &[String]) -> String {
    hex::encode(Sha256::digest(ids.join("\n").as_bytes()))
}

/// Split messages into requests that fit the RPC size limit.
fn batches(msgs: Vec<SignedMsg>) -> Vec<Vec<SignedMsg>> {
    let mut out: Vec<Vec<SignedMsg>> = Vec::new();
    let mut size = 0;
    for m in msgs {
        let n = m.text.len() + 300;
        if out.is_empty() || size + n > BATCH_BYTES || out.last().is_some_and(|b| b.len() >= MAX_BATCH) {
            out.push(Vec::new());
            size = 0;
        }
        size += n;
        out.last_mut().expect("just pushed").push(m);
    }
    out
}

/// From when messages may be passed to this member.
fn window_start(g: &GroupInfo, peer: &str) -> i64 {
    let base = g.members.iter().find(|m| m.id == peer).map(|m| if m.history_from > 0 { m.history_from } else { m.ts }).unwrap_or(i64::MAX);
    base.max(now_ms() - HISTORY_MS)
}

pub type OnGroup = Arc<dyn Fn(&GroupView) + Send + Sync>;
pub type OnGroupMessage = Arc<dyn Fn(&GroupMessage) + Send + Sync>;

struct Inner {
    store: Arc<Store>,
    transport: Transport,
    disc: Discovery,
    me: String,
    key: SigningKey,
    on_group: OnGroup,
    on_message: OnGroupMessage,
    syncing: Mutex<HashSet<String>>,
    /// Tests: stop sending (as if this computer had gone away), to see others pass messages on.
    #[cfg(test)]
    paused: std::sync::atomic::AtomicBool,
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
    g.members.iter().map(|m| m.ts).chain([g.name_ts, g.looks_ts]).max().unwrap_or(0)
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
    let looks = |g: &GroupInfo| (g.looks_ts, g.avatar.clone(), g.color.clone());
    let (looks_ts, avatar, color) = looks(local).max(looks(incoming));
    GroupInfo { id: local.id.clone(), name, name_ts, members, color, avatar, looks_ts }
}

fn normalized(mut g: GroupInfo) -> GroupInfo {
    g.members.sort_by(|a, b| a.id.cmp(&b.id));
    g
}

pub fn is_joined(g: &GroupInfo, id: &str) -> bool {
    g.members.iter().any(|m| m.id == id && m.joined)
}

/// May `from` speak for this group? By our copy if it knows them; else by theirs (someone
/// may have added them and we haven't heard yet).
fn member_per_us(local: Option<&GroupInfo>, incoming: Option<&GroupInfo>, from: &str) -> bool {
    match local.and_then(|l| l.members.iter().find(|m| m.id == from)) {
        Some(m) => m.joined,
        None => incoming.is_some_and(|g| is_joined(g, from)),
    }
}

fn joined_count(g: &GroupInfo) -> usize {
    g.members.iter().filter(|m| m.joined).count()
}

/// Make a group received from the network safe to store. `None` if unusable.
fn sanitize(mut g: GroupInfo) -> Option<GroupInfo> {
    let limit = now_ms() + MAX_CLOCK_SKEW_MS;
    if !valid_id(&g.id) || g.members.len() > MAX_ENTRIES || g.name_ts > limit || g.looks_ts > limit {
        return None;
    }
    if !crate::profile::valid_color(&g.color) || !crate::profile::valid_avatar(&g.avatar) {
        (g.color, g.avatar, g.looks_ts) = (String::new(), String::new(), 0);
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
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        store: Arc<Store>,
        transport: Transport,
        disc: Discovery,
        me: String,
        key: SigningKey,
        on_group: OnGroup,
        on_message: OnGroupMessage,
    ) -> Self {
        Self(Arc::new(Inner {
            store,
            transport,
            disc,
            me,
            key,
            on_group,
            on_message,
            syncing: Mutex::default(),
            #[cfg(test)]
            paused: Default::default(),
        }))
    }

    #[cfg(test)]
    pub fn pause(&self, paused: bool) {
        self.0.paused.store(paused, std::sync::atomic::Ordering::SeqCst);
    }

    /// Start the loop that pushes group changes and queued messages to members, and
    /// compares messages with members who come online (and with everyone now and then).
    pub fn start(&self) {
        let g = self.clone();
        tokio::spawn(async move {
            let mut online_before: HashSet<String> = HashSet::new();
            let mut last_relay = Instant::now();
            loop {
                tokio::time::sleep(SYNC_EVERY).await;
                let mut targets = match g.peers_waiting() {
                    Ok(p) => p,
                    Err(e) => {
                        log::warn!("group sync check failed: {e:#}");
                        continue;
                    }
                };
                let online: HashSet<String> =
                    g.fellow_members().unwrap_or_default().into_iter().filter(|p| g.0.disc.is_online(p)).collect();
                targets.extend(online.difference(&online_before).cloned());
                if last_relay.elapsed() >= RELAY_EVERY {
                    last_relay = Instant::now();
                    targets.extend(online.iter().cloned());
                }
                online_before = online;
                for p in targets.into_iter().filter(|p| g.0.disc.is_online(p)) {
                    tokio::spawn(g.clone().sync_peer(p));
                }
            }
        });
    }

    /// Everyone in a group I'm in.
    fn fellow_members(&self) -> Result<HashSet<String>> {
        let mut out = HashSet::new();
        for id in self.0.store.group_ids()? {
            let Some(g) = self.0.store.group(&id)? else { continue };
            if is_joined(&g, &self.0.me) {
                out.extend(g.members.iter().filter(|m| m.joined && m.id != self.0.me).map(|m| m.id.clone()));
            }
        }
        Ok(out)
    }

    /// Members that lack the newest copy of a group or have messages waiting. Someone who
    /// left or was removed gets one more copy, so they learn it.
    fn peers_waiting(&self) -> Result<HashSet<String>> {
        let mut out: HashSet<String> = self.0.store.outbox_peers()?.into_iter().collect();
        for id in self.0.store.group_ids()? {
            let Some((g, version)) = self.0.store.group_versioned(&id)? else { continue };
            let sent = self.0.store.sent_revs(&id)?;
            for m in g.members.iter().filter(|m| m.id != self.0.me) {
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
        #[cfg(test)]
        if self.0.paused.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        if !self.0.syncing.lock().unwrap().insert(peer.clone()) {
            return; // already running for this peer
        }
        if let Err(e) = self.sync_peer_inner(&peer).await {
            log::debug!("group sync with {peer} stopped: {e:#}");
        }
        self.0.syncing.lock().unwrap().remove(&peer);
    }

    async fn sync_peer_inner(&self, peer: &str) -> Result<()> {
        // 1. Group copies.
        for id in self.0.store.group_ids()? {
            let Some((g, version)) = self.0.store.group_versioned(&id)? else { continue };
            let Some(entry) = g.members.iter().find(|m| m.id == peer) else { continue };
            let joined = entry.joined;
            if self.0.store.sent_revs(&id)?.get(peer).copied().unwrap_or(0) >= version {
                continue;
            }
            match self.0.transport.request(peer, &Request::GroupUpdate { group: g }).await? {
                // Someone who left gets this last copy only (until they're added again).
                Response::Ok => self.0.store.set_sent_rev(&id, peer, if joined { version } else { i64::MAX })?,
                Response::Error { message } if joined => bail!("refused group {id}: {message}"),
                _ => self.0.store.set_sent_rev(&id, peer, i64::MAX)?,
            }
        }

        // 2. Messages queued for them, oldest first, a group at a time.
        let mut queued: Vec<(String, Vec<GroupMessage>)> = Vec::new();
        for m in self.0.store.outbox_for(peer)? {
            match queued.last_mut() {
                Some((g, list)) if *g == m.group_id => list.push(m),
                _ => queued.push((m.group_id.clone(), vec![m])),
            }
        }
        for (group_id, msgs) in queued {
            self.deliver(peer, &group_id, msgs).await?;
        }

        // 3. Compare recent signed messages in every group we share; send what they lack.
        for id in self.0.store.group_ids()? {
            let Some(g) = self.0.store.group(&id)? else { continue };
            if !is_joined(&g, &self.0.me) || !is_joined(&g, peer) {
                continue;
            }
            let since = window_start(&g, peer);
            let ours = self.0.store.signed_ids_since(&id, since, MAX_HAVE_IDS)?;
            let req = Request::GroupHave { group_id: id.clone(), since, digest: digest(&ours) };
            let theirs: HashSet<String> = match self.0.transport.request(peer, &req).await? {
                Response::Ok | Response::Avatar { .. } => ours.iter().cloned().collect(),
                Response::Have { ids } => ids.into_iter().collect(),
                Response::Error { message } => {
                    self.refused(peer, &id, &message)?;
                    continue;
                }
            };
            // What they have is delivered, whoever passed it on.
            let had: Vec<String> = ours.iter().filter(|i| theirs.contains(*i)).cloned().collect();
            self.delivered(peer, &id, &had)?;
            let missing: Vec<String> = ours.into_iter().filter(|i| !theirs.contains(i)).collect();
            if !missing.is_empty() {
                let msgs = self.0.store.signed_messages(&id, &missing)?;
                log::info!("passing {} message(s) of group {id} to {peer}", msgs.len());
                self.deliver(peer, &id, msgs).await?;
            }
        }
        Ok(())
    }

    /// Send these messages of one group to a peer (signed ones in batches, older unsigned
    /// ones one by one) and mark them delivered.
    async fn deliver(&self, peer: &str, group_id: &str, msgs: Vec<GroupMessage>) -> Result<()> {
        let (signed, unsigned): (Vec<GroupMessage>, Vec<GroupMessage>) = msgs.into_iter().partition(|m| m.sig.is_some());
        let mut legacy = unsigned;
        for batch in batches(signed.iter().filter_map(to_signed).collect()) {
            let ids: Vec<String> = batch.iter().map(|m| m.id.clone()).collect();
            let req = Request::GroupMessages { group_id: group_id.to_string(), msgs: batch };
            match self.0.transport.request(peer, &req).await? {
                Response::Error { message } if message == "unknown request" => {
                    // An older version: send them the plain way.
                    legacy.extend(signed.iter().filter(|m| ids.contains(&m.id)).cloned());
                }
                Response::Error { message } => {
                    self.refused(peer, group_id, &message)?;
                    bail!("refused messages: {message}");
                }
                _ => self.delivered(peer, group_id, &ids)?,
            }
        }
        legacy.sort_by_key(|m| m.ts);
        for m in legacy {
            let req = Request::GroupChat { group_id: m.group_id.clone(), id: m.id.clone(), ts: m.ts, text: m.text.clone() };
            match self.0.transport.request(peer, &req).await? {
                Response::Error { message } => {
                    self.refused(peer, group_id, &message)?;
                    bail!("refused message: {message}");
                }
                _ => self.delivered(peer, group_id, std::slice::from_ref(&m.id))?,
            }
        }
        Ok(())
    }

    /// They have these messages: clear them from their outbox and update the marks.
    fn delivered(&self, peer: &str, group_id: &str, ids: &[String]) -> Result<()> {
        for id in ids {
            if self.0.store.waiting_for(group_id, id)?.iter().any(|p| p == peer) {
                self.0.store.outbox_done(group_id, id, peer)?;
                if let Some(m) = self.0.store.group_message(group_id, id)? {
                    (self.0.on_message)(&m);
                }
            }
        }
        Ok(())
    }

    /// A peer refused a group request. If they don't have the group (a reinstall), send
    /// them our copy again on the next round.
    fn refused(&self, peer: &str, group_id: &str, message: &str) -> Result<()> {
        if message == "unknown group" {
            log::info!("{peer} doesn't have group {group_id}; sending it again");
            self.0.store.reset_sent_rev(group_id, peer)?;
        }
        Ok(())
    }

    // ---- views ----

    fn view(&self, g: &GroupInfo, activity: &HashMap<String, (u32, i64, i64)>) -> GroupView {
        let (unread, last_ts, last_in) = activity.get(&g.id).copied().unwrap_or((0, 0, 0));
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
            last_in,
            color: g.color.clone(),
            avatar: g.avatar.clone(),
        }
    }

    /// All groups, the one with the newest received message first.
    pub fn list(&self) -> Result<Vec<GroupView>> {
        let activity = self.0.store.group_activity()?;
        let mut v = Vec::new();
        for id in self.0.store.group_ids()? {
            if let Some(g) = self.0.store.group(&id)? {
                v.push(self.view(&g, &activity));
            }
        }
        v.sort_by(|a, b| b.last_in.cmp(&a.last_in).then(b.last_ts.cmp(&a.last_ts)).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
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
        self.kick(g.members.iter().map(|m| m.id.clone()));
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
        let mut list = vec![Member { id: self.0.me.clone(), name: clean(my_name, MAX_NAME), joined: true, ts, history_from: 0 }];
        for (id, n) in others {
            if !valid_id(id) {
                bail!("Unknown computer.");
            }
            list.push(Member { id: id.clone(), name: clean(n, MAX_NAME), joined: true, ts, history_from: 0 });
        }
        let g = normalized(GroupInfo { id: new_id()?, name, name_ts: ts, members: list, ..Default::default() });
        self.save_and_announce(&g)
    }

    /// `share_history`: the new members also get the last 30 days of messages.
    pub fn add_members(&self, group_id: &str, members: &[(String, String)], share_history: bool) -> Result<GroupView> {
        let mut g = self.get(group_id)?;
        if !is_joined(&g, &self.0.me) {
            bail!("You're no longer in this group.");
        }
        let ts = stamp(&g);
        let history_from = if share_history { ts - HISTORY_MS } else { ts };
        for (id, n) in members {
            if !valid_id(id) {
                bail!("Unknown computer.");
            }
            match g.members.iter_mut().find(|m| m.id == *id) {
                Some(m) if m.joined => {}
                Some(m) => {
                    m.joined = true;
                    m.ts = ts;
                    m.history_from = history_from;
                    m.name = clean(n, MAX_NAME);
                }
                None => g.members.push(Member { id: id.clone(), name: clean(n, MAX_NAME), joined: true, ts, history_from }),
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

    /// Change the group's color and picture (any member can).
    pub fn set_looks(&self, group_id: &str, color: &str, avatar: &str) -> Result<GroupView> {
        let mut g = self.get(group_id)?;
        if !is_joined(&g, &self.0.me) {
            bail!("You're no longer in this group.");
        }
        if !crate::profile::valid_color(color) || !crate::profile::valid_avatar(avatar) {
            bail!("That color or picture can't be used.");
        }
        g.looks_ts = stamp(&g);
        (g.color, g.avatar) = (color.into(), avatar.into());
        self.save_and_announce(&g)
    }

    /// Take someone out of the group (e.g. a computer that was reinstalled and has a new
    /// identity now). Their queued messages are dropped; they get one last copy of the group.
    pub fn remove_member(&self, group_id: &str, peer: &str) -> Result<GroupView> {
        if peer == self.0.me {
            bail!("To leave the group yourself, use Leave.");
        }
        let mut g = self.get(group_id)?;
        if !is_joined(&g, &self.0.me) {
            bail!("You're no longer in this group.");
        }
        let ts = stamp(&g);
        match g.members.iter_mut().find(|m| m.id == peer && m.joined) {
            Some(m) => {
                m.joined = false;
                m.ts = ts;
            }
            None => bail!("They're not in this group."),
        }
        self.save_and_announce(&g)
    }

    /// Members a message of mine is still waiting for.
    pub fn waiting_for(&self, group_id: &str, msg_id: &str) -> Result<Vec<String>> {
        self.0.store.waiting_for(group_id, msg_id)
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

    pub fn send(&self, group_id: &str, text: &str, reply_to: Option<String>, mentions: Vec<String>) -> Result<GroupMessage> {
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
        let (id, ts) = (new_id()?, now_ms());
        let sig = self.0.key.sign(&signed_bytes(group_id, &id, &self.0.me, ts, text));
        let m = GroupMessage {
            group_id: group_id.to_string(),
            id,
            sender: self.0.me.clone(),
            outgoing: true,
            text: text.to_string(),
            ts,
            read: true,
            recipients: recipients.len() as u32,
            pending: recipients.len() as u32,
            pk: Some(self.0.key.verifying_key().to_bytes().to_vec()),
            sig: Some(sig.to_bytes().to_vec()),
            reply_to: reply_to.filter(|r| valid_ref(r)).unwrap_or_default(),
            mentions: mentions.into_iter().filter(|id| g.members.iter().any(|m| &m.id == id)).collect(),
            ..Default::default()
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
        // The sender must be in the group: by our copy if it knows them, else by theirs (they
        // may have been added by someone we haven't heard from yet). Group ids are only known
        // to members. Someone who left or was removed can't put themselves back in.
        if !member_per_us(local.as_ref(), Some(&incoming), from) {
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

    /// Signed messages, from their author or passed on by another member.
    pub fn on_messages(&self, from: &str, group_id: String, msgs: Vec<SignedMsg>) -> Response {
        if !valid_id(&group_id) || msgs.len() > MAX_BATCH {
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
        if !member_per_us(Some(&g), None, from) {
            return Response::Error { message: "not a member".into() };
        }
        let limit = now_ms() + MAX_CLOCK_SKEW_MS;
        let mut new = false;
        for sm in msgs {
            let ok_shape = !sm.id.is_empty()
                && sm.id.len() <= 64
                && sm.ts <= limit
                && !sm.text.trim().is_empty()
                && sm.text.chars().count() <= MAX_TEXT_CHARS
                // The author is (or was) in the group.
                && g.members.iter().any(|m| m.id == sm.sender);
            let Some((pk, sig)) = ok_shape.then(|| verify(&group_id, &sm)).flatten() else {
                log::warn!("dropping a group message from {from} that doesn't check out");
                continue;
            };
            let mine = sm.sender == self.0.me; // e.g. after restoring this computer's identity
            let m = GroupMessage {
                group_id: group_id.clone(),
                id: sm.id,
                sender: sm.sender,
                outgoing: mine,
                text: sm.text,
                ts: sm.ts,
                read: mine,
                recipients: 0,
                pending: 0,
                pk: Some(pk),
                sig: Some(sig),
                reply_to: if valid_ref(&sm.reply_to) { sm.reply_to } else { String::new() },
                mentions: sm.mentions.into_iter().filter(|m| crate::protocol::valid_id(m)).take(50).collect(),
                ..Default::default()
            };
            match self.0.store.insert_group_message(&m, &[]) {
                Ok(true) => {
                    (self.0.on_message)(&m);
                    new = true;
                }
                Ok(false) => {}
                Err(e) => {
                    log::warn!("can't store group message: {e:#}");
                    return Response::Error { message: "storage error".into() };
                }
            }
        }
        if new {
            self.emit(&g);
        }
        Response::Ok
    }

    /// Do we have the same signed messages since `since`? If not, say which we have.
    pub fn on_have(&self, from: &str, group_id: String, since: i64, their_digest: String) -> Response {
        if !valid_id(&group_id) {
            return Response::Error { message: "invalid group".into() };
        }
        let g = match self.0.store.group(&group_id) {
            Ok(Some(g)) => g,
            Ok(None) => return Response::Error { message: "unknown group".into() },
            Err(e) => {
                log::warn!("can't read group: {e:#}");
                return Response::Error { message: "storage error".into() };
            }
        };
        if !is_joined(&g, &self.0.me) || !member_per_us(Some(&g), None, from) {
            return Response::Error { message: "not a member".into() };
        }
        match self.0.store.signed_ids_since(&group_id, since, MAX_HAVE_IDS) {
            Ok(ids) if digest(&ids) == their_digest => Response::Ok,
            Ok(ids) => Response::Have { ids },
            Err(e) => {
                log::warn!("can't read group messages: {e:#}");
                Response::Error { message: "storage error".into() }
            }
        }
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
            pk: None,
            sig: None,
            ..Default::default()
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
        Member { id: id.repeat(16), name: id.into(), joined, ts, history_from: 0 }
    }

    fn g(name: &str, name_ts: i64, members: Vec<Member>) -> GroupInfo {
        normalized(GroupInfo { id: "0".repeat(16), name: name.into(), name_ts, members, ..Default::default() })
    }

    #[test]
    fn looks_merge_and_survive_old_copies() {
        let mut pic = g("T", 1, vec![]);
        (pic.color, pic.avatar, pic.looks_ts) = ("#123456".into(), "b:owl".into(), 5);
        // A copy from an older version has no looks: it doesn't erase them.
        let old = g("T", 1, vec![]);
        assert_eq!(merge(&pic, &old).avatar, "b:owl");
        assert_eq!(merge(&old, &pic).avatar, "b:owl");
        let mut newer = pic.clone();
        (newer.avatar, newer.looks_ts) = ("b:fox".into(), 6);
        assert_eq!(merge(&pic, &newer).avatar, "b:fox");
        assert_eq!(rev(&newer), 6);
        // Bad looks from the network are dropped, the group kept.
        let mut bad = pic.clone();
        bad.avatar = "c:../../etc".into();
        let clean = sanitize(bad).unwrap();
        assert_eq!((clean.avatar.as_str(), clean.looks_ts), ("", 0));
        // Old versions read a group with looks (unknown fields are ignored) and we read theirs.
        let json = serde_json::to_string(&pic).unwrap();
        assert!(json.contains("looks_ts"));
        assert!(!serde_json::to_string(&old).unwrap().contains("looks_ts"));
        let back: GroupInfo = serde_json::from_str(&serde_json::to_string(&old).unwrap()).unwrap();
        assert_eq!(back, old);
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
        let big = g("x", 1, (0..MAX_MEMBERS + 1).map(|i| Member { id: format!("{i:016x}"), name: "p".into(), joined: true, ts: 1, history_from: 0 }).collect());
        assert!(sanitize(big).is_none(), "too many members");
    }
}
