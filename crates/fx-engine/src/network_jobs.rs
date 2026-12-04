//! The network folders the user added, as data (runs 6.1 and 6.2).
//!
//! [`NetworkFolders`] holds each folder's identity (its share and its path
//! inside it), schedule, last scan and item count, and its state now:
//! being scanned (with progress), waiting for its turn, not answering, not
//! connected. It decides, from the schedule ([`crate::schedule`]) and what
//! it is told, what its caller should do next ([`Action`]): scan a folder,
//! cancel a walk, hide or show a share's entries, drop a removed folder's
//! entries. It runs nothing itself: no thread, no walk, no clock of its
//! own, so every rule is tested on a fake clock.
//!
//! The rules:
//!
//! * One walk at a time, for all shares: folders wait their turn in order
//!   ([`FolderState::Queued`]).
//! * A folder is known by its share's key ([`ShareRef::key`], the same
//!   wherever macOS mounts the share) and its path inside the share, so
//!   when the share comes back at another mount point the folder is
//!   scanned there.
//! * A share that isn't mounted is offline: its folders are
//!   [`FolderState::NotConnected`] and their entries hidden
//!   ([`Action::Hide`]) until it is back ([`Action::Show`]). The app never
//!   mounts a share and never asks for a password. On its return a folder
//!   is rescanned only when a rescan is due.
//! * A share whose read took longer than the walker's limit is not
//!   answering: the walk stopped, the entries are kept and hidden, and the
//!   next try waits ([`crate::schedule::RETRY_AFTER_FAILURE`]), unless the
//!   user asks or the share is mounted again.
//! * Each folder's entries are keyed on a volume ID of its own
//!   ([`NetworkFolders::volume_of`], from [`NETWORK_VOLUME_FIRST`] on), so
//!   hiding a share is hiding its folders' volumes
//!   ([`NetworkFolders::hidden_volumes`]), and the entries stay the same
//!   entries when the share's device number changes at the next mount.
//! * Folders on one share may not overlap: one inside another would be
//!   walked twice.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};

use fx_model::VolumeId;

use crate::schedule::{Clock, Conditions, Decision, ScanTimes, Schedule, UnixTime, decide};

/// The first volume ID a network folder's entries are keyed on: one per
/// folder, counting up. The range stops below the offline volumes
/// ([`VolumeId::OFFLINE_FIRST`]); a real device number this high (major
/// 254) has not been seen on macOS.
pub const NETWORK_VOLUME_FIRST: u32 = 0xFE00_0000;

/// The last network folder volume ID.
pub const NETWORK_VOLUME_LAST: u32 = VolumeId::OFFLINE_FIRST - 1;

/// Whether `volume` is a network folder's.
#[must_use]
pub fn is_network_volume(volume: VolumeId) -> bool {
    (NETWORK_VOLUME_FIRST..=NETWORK_VOLUME_LAST).contains(&volume.0)
}

/// A network folder's number, stable while it is in the settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FolderId(pub u32);

/// The share a folder is on, as the platform names it (on macOS, from
/// `fx_fs_macos::volumes::ShareIdentity`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ShareRef {
    /// What shares compare by: the same share has the same key wherever it
    /// is mounted (`ShareIdentity::key`).
    pub key: String,
    /// The server, as Settings shows it.
    pub server: String,
    /// The share's name (or exported path), as Settings shows it.
    pub name: String,
}

/// A folder the user added.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderSpec {
    /// Its share.
    pub share: ShareRef,
    /// Its path inside the share; empty for the share itself.
    pub path: PathBuf,
    /// When it is rescanned.
    pub schedule: Schedule,
}

/// A finished scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LastScan {
    /// When it started.
    pub started: UnixTime,
    /// When it finished.
    pub finished: UnixTime,
    /// The entries it listed.
    pub items: u64,
}

/// A folder as the settings save it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedFolder {
    /// Its number.
    pub id: FolderId,
    /// The volume its entries are keyed on.
    pub volume: VolumeId,
    /// What the user added.
    pub spec: FolderSpec,
    /// Its last finished scan.
    pub last_scan: Option<LastScan>,
}

/// A folder's state now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderState {
    /// Its share is mounted and answers; no walk is running or waiting.
    Ready,
    /// Waiting for its turn: another folder is being scanned.
    Queued,
    /// Being scanned: `listed` entries so far; `expected`, the last scan's
    /// count, if any.
    Scanning {
        /// Entries listed so far.
        listed: u64,
        /// The last scan's count.
        expected: Option<u64>,
    },
    /// Its share stopped answering at `since`: entries kept and hidden.
    NotAnswering {
        /// When the walk gave up.
        since: UnixTime,
    },
    /// Its share isn't mounted: entries kept and hidden.
    NotConnected,
}

/// One row of the Settings list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderView {
    /// Its number.
    pub id: FolderId,
    /// A short name: its own name, or the share's.
    pub label: String,
    /// The server.
    pub server: String,
    /// The share's name.
    pub share: String,
    /// The path inside the share.
    pub path: PathBuf,
    /// Where it is now, while its share is mounted.
    pub mounted_at: Option<PathBuf>,
    /// Its schedule.
    pub schedule: Schedule,
    /// Its last finished scan.
    pub last_scan: Option<LastScan>,
    /// Its state.
    pub state: FolderState,
    /// When its next scheduled rescan is due (`None` for a manual
    /// schedule; [`UnixTime::MIN`] for one never scanned).
    pub next_due: Option<UnixTime>,
    /// How many entries its last walk listed before the share stopped
    /// answering ("stopped answering after 1,204 items"); 0 if none did.
    pub stopped_after: u64,
}

/// What the caller should do, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Walk the folder at `path`, keying its entries on `volume`. Report
    /// back with [`NetworkFolders::scan_progress`],
    /// [`NetworkFolders::scan_finished`] or
    /// [`NetworkFolders::scan_failed`].
    Scan {
        /// The folder.
        id: FolderId,
        /// Where it is now.
        path: PathBuf,
        /// Its entries' volume.
        volume: VolumeId,
    },
    /// Stop the walk of this folder; keep what it had.
    Cancel {
        /// The folder.
        id: FolderId,
    },
    /// Hide the entries on these volumes (a share went offline).
    Hide {
        /// The share's folders' volumes.
        volumes: Vec<VolumeId>,
    },
    /// Show the entries on these volumes again.
    Show {
        /// The share's folders' volumes.
        volumes: Vec<VolumeId>,
    },
    /// The folder was removed: drop its entries.
    Drop {
        /// The folder.
        id: FolderId,
        /// Its entries' volume.
        volume: VolumeId,
    },
}

/// How a walk failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanFailure {
    /// A read took longer than the limit.
    NotAnswering,
    /// The folder couldn't be listed, or the share went away mid-walk.
    Gone,
}

/// Why a folder can't be added.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddError {
    /// It is, contains or lies inside a folder already added on the share.
    Overlaps(FolderId),
    /// The network volume IDs are used up.
    TooMany,
}

impl std::fmt::Display for AddError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AddError::Overlaps(_) => {
                f.write_str("the folder overlaps a network folder already added")
            }
            AddError::TooMany => f.write_str("too many network folders"),
        }
    }
}

impl std::error::Error for AddError {}

/// One folder and what is known of its scans.
#[derive(Debug, Clone)]
struct Folder {
    saved: SavedFolder,
    times: ScanTimes,
    /// Entries listed by the walk in progress.
    listed: u64,
    /// Entries the last walk listed before its share stopped answering.
    stopped_after: u64,
}

/// One share's state.
#[derive(Debug, Clone, Default)]
struct Share {
    /// Where it is mounted, when it is.
    mount: Option<PathBuf>,
    /// When it stopped answering, until it answers or mounts again.
    not_answering: Option<UnixTime>,
}

impl Share {
    fn hidden(&self) -> bool {
        self.mount.is_none() || self.not_answering.is_some()
    }
}

/// The network folders and their scans. See the module docs.
#[derive(Debug, Clone, Default)]
pub struct NetworkFolders {
    folders: Vec<Folder>,
    shares: HashMap<String, Share>,
    queue: VecDeque<FolderId>,
    running: Option<FolderId>,
    expensive: bool,
    next_id: u32,
}

impl NetworkFolders {
    /// No folders.
    #[must_use]
    pub fn new() -> NetworkFolders {
        NetworkFolders::default()
    }

    /// The folders the settings saved, every share not mounted until told
    /// ([`share_mounted`](Self::share_mounted)).
    #[must_use]
    pub fn restore(saved: Vec<SavedFolder>) -> NetworkFolders {
        let mut folders = NetworkFolders::new();
        for s in saved {
            folders.next_id = folders.next_id.max(s.id.0 + 1);
            folders.shares.entry(s.spec.share.key.clone()).or_default();
            folders.folders.push(Folder {
                times: ScanTimes {
                    last_scan: s.last_scan.map(|l| l.started),
                    ..ScanTimes::default()
                },
                saved: s,
                listed: 0,
                stopped_after: 0,
            });
        }
        folders
    }

    /// The folders as the settings save them.
    #[must_use]
    pub fn saved(&self) -> Vec<SavedFolder> {
        self.folders.iter().map(|f| f.saved.clone()).collect()
    }

    /// Adds a folder. It is scanned at the next [`poll`](Self::poll) if
    /// its share is mounted.
    ///
    /// # Errors
    ///
    /// [`AddError::Overlaps`] when it is, contains or lies inside a folder
    /// on the same share; [`AddError::TooMany`] when the volume IDs are
    /// used up.
    pub fn add(&mut self, spec: FolderSpec) -> Result<FolderId, AddError> {
        if let Some(other) = self.folders.iter().find(|f| {
            f.saved.spec.share.key == spec.share.key
                && (f.saved.spec.path.starts_with(&spec.path)
                    || spec.path.starts_with(&f.saved.spec.path))
        }) {
            return Err(AddError::Overlaps(other.saved.id));
        }
        let volume = self.free_volume().ok_or(AddError::TooMany)?;
        let id = FolderId(self.next_id);
        self.next_id += 1;
        self.shares.entry(spec.share.key.clone()).or_default();
        self.folders.push(Folder {
            saved: SavedFolder {
                id,
                volume,
                spec,
                last_scan: None,
            },
            times: ScanTimes::default(),
            listed: 0,
            stopped_after: 0,
        });
        Ok(id)
    }

    /// The lowest network volume ID no folder has.
    fn free_volume(&self) -> Option<VolumeId> {
        (NETWORK_VOLUME_FIRST..=NETWORK_VOLUME_LAST)
            .map(VolumeId)
            .find(|v| self.folders.iter().all(|f| f.saved.volume != *v))
    }

    /// Removes a folder: its walk is cancelled and its entries dropped.
    pub fn remove(&mut self, id: FolderId) -> Vec<Action> {
        let Some(at) = self.folders.iter().position(|f| f.saved.id == id) else {
            return Vec::new();
        };
        let mut actions = Vec::new();
        if self.running == Some(id) {
            self.running = None;
            actions.push(Action::Cancel { id });
        }
        self.queue.retain(|q| *q != id);
        let folder = self.folders.remove(at);
        let key = &folder.saved.spec.share.key;
        if !self.folders.iter().any(|f| &f.saved.spec.share.key == key) {
            self.shares.remove(key);
        }
        actions.push(Action::Drop {
            id,
            volume: folder.saved.volume,
        });
        actions
    }

    /// Sets a folder's schedule.
    pub fn set_schedule(&mut self, id: FolderId, schedule: Schedule) {
        if let Some(f) = self.folder_mut(id) {
            f.saved.spec.schedule = schedule;
        }
    }

    /// Asks for a rescan of the folder (Rescan Now): at the next
    /// [`poll`](Self::poll) while its share is mounted, even on an
    /// expensive network or after a failure.
    pub fn rescan_now(&mut self, id: FolderId) {
        if let Some(f) = self.folder_mut(id) {
            f.times.requested = true;
        }
    }

    /// Asks for a rescan of every folder (Rescan All Now, the menu).
    pub fn rescan_all(&mut self) {
        for f in &mut self.folders {
            f.times.requested = true;
        }
    }

    /// Whether the Mac's network is one macOS marks as expensive now.
    pub fn set_expensive(&mut self, expensive: bool) {
        self.expensive = expensive;
    }

    /// The share with `key` is mounted at `mount_point` (at start, for
    /// every share mounted, and at each mount). Its entries are shown
    /// again if they were hidden; a rescan follows at the next
    /// [`poll`](Self::poll) only if one is due.
    pub fn share_mounted(&mut self, key: &str, mount_point: &Path) -> Vec<Action> {
        let Some(share) = self.shares.get_mut(key) else {
            return Vec::new();
        };
        let was_hidden = share.hidden();
        share.mount = Some(mount_point.to_path_buf());
        share.not_answering = None;
        // A new mount is a new chance: a failed try's wait is over.
        for f in &mut self.folders {
            if f.saved.spec.share.key == key {
                f.times.last_failure = None;
            }
        }
        if was_hidden {
            vec![Action::Show {
                volumes: self.volumes_on(key),
            }]
        } else {
            Vec::new()
        }
    }

    /// The share with `key` was unmounted: its walk, if any, is cancelled,
    /// its waiting folders leave the queue and its entries are hidden.
    pub fn share_unmounted(&mut self, key: &str) -> Vec<Action> {
        let Some(share) = self.shares.get_mut(key) else {
            return Vec::new();
        };
        let was_hidden = share.hidden();
        share.mount = None;
        share.not_answering = None;
        let mut actions = self.stop_share(key);
        if !was_hidden {
            actions.push(Action::Hide {
                volumes: self.volumes_on(key),
            });
        }
        actions
    }

    /// The walk on `key`'s share in progress, cancelled, and the share's
    /// folders out of the queue.
    fn stop_share(&mut self, key: &str) -> Vec<Action> {
        let on_share: Vec<FolderId> = self
            .folders
            .iter()
            .filter(|f| f.saved.spec.share.key == key)
            .map(|f| f.saved.id)
            .collect();
        self.queue.retain(|q| !on_share.contains(q));
        match self.running {
            Some(id) if on_share.contains(&id) => {
                self.running = None;
                vec![Action::Cancel { id }]
            }
            _ => Vec::new(),
        }
    }

    /// The share with `key` answers again (a read the walker gave up on
    /// returned): its entries are shown. A rescan waits for its turn as
    /// usual.
    pub fn share_answers(&mut self, key: &str) -> Vec<Action> {
        let Some(share) = self.shares.get_mut(key) else {
            return Vec::new();
        };
        let was_hidden = share.hidden();
        share.not_answering = None;
        if was_hidden && !share.hidden() {
            vec![Action::Show {
                volumes: self.volumes_on(key),
            }]
        } else {
            Vec::new()
        }
    }

    /// Queues every folder a rescan is due for, and starts the next walk
    /// when none is running. Call it after each change and at least every
    /// [`crate::schedule::MAX_WAIT`] (and when the Mac wakes).
    pub fn poll(&mut self, clock: &dyn Clock) -> Vec<Action> {
        let now = clock.now();
        for i in 0..self.folders.len() {
            let id = self.folders[i].saved.id;
            if self.running == Some(id) || self.queue.contains(&id) {
                continue;
            }
            if self.decision(&self.folders[i], now, clock) == Decision::RunNow {
                self.queue.push_back(id);
            }
        }
        let mut actions = Vec::new();
        while self.running.is_none() {
            let Some(id) = self.queue.pop_front() else {
                break;
            };
            let Some(f) = self.folders.iter_mut().find(|f| f.saved.id == id) else {
                continue;
            };
            let Some(mount) = self
                .shares
                .get(&f.saved.spec.share.key)
                .and_then(|s| s.mount.clone())
            else {
                continue;
            };
            f.listed = 0;
            f.times.requested = false;
            self.running = Some(id);
            actions.push(Action::Scan {
                id,
                path: mount.join(&f.saved.spec.path),
                volume: f.saved.volume,
            });
        }
        actions
    }

    /// When [`poll`](Self::poll) next has something to start, if nothing
    /// else happens first: the earliest scheduled rescan of a mounted
    /// folder that is neither being walked nor queued. `None` when no
    /// rescan is scheduled.
    #[must_use]
    pub fn next_wake(&self, clock: &dyn Clock) -> Option<UnixTime> {
        let now = clock.now();
        self.folders
            .iter()
            .filter(|f| self.running != Some(f.saved.id) && !self.queue.contains(&f.saved.id))
            .filter_map(|f| match self.decision(f, now, clock) {
                Decision::At(t) => Some(t),
                Decision::RunNow => Some(now),
                _ => None,
            })
            .min()
    }

    /// What the schedule says about `f` now. A share that doesn't answer
    /// holds every folder on it as if each had failed when it stopped
    /// answering: one walk finds out whether it is back.
    fn decision(&self, f: &Folder, now: UnixTime, clock: &dyn Clock) -> Decision {
        let share = self.shares.get(&f.saved.spec.share.key);
        let mut times = f.times;
        if let Some(since) = share.and_then(|s| s.not_answering) {
            times.last_failure = Some(times.last_failure.map_or(since, |t| t.max(since)));
        }
        let conditions = Conditions {
            now,
            mounted: share.is_some_and(|s| s.mount.is_some()),
            expensive: self.expensive,
        };
        decide(&f.saved.spec.schedule, &times, &conditions, clock)
    }

    /// The walk of `id` has listed `listed` entries so far.
    pub fn scan_progress(&mut self, id: FolderId, listed: u64) {
        if self.running == Some(id) {
            if let Some(f) = self.folder_mut(id) {
                f.listed = listed;
            }
        }
    }

    /// The walk of `id`, started at `started`, finished at `now` with
    /// `items` entries. The share answers, so its entries are shown if a
    /// failure had hidden them.
    pub fn scan_finished(
        &mut self,
        id: FolderId,
        started: UnixTime,
        now: UnixTime,
        items: u64,
    ) -> Vec<Action> {
        if self.running == Some(id) {
            self.running = None;
        }
        let Some(f) = self.folder_mut(id) else {
            return Vec::new();
        };
        f.saved.last_scan = Some(LastScan {
            started,
            finished: now,
            items,
        });
        f.times.last_scan = Some(started);
        f.times.last_failure = None;
        f.listed = 0;
        let key = f.saved.spec.share.key.clone();
        self.share_answers(&key)
    }

    /// The walk of `id` failed at `now`. Not answering: the share's walk
    /// queue is cleared and its entries hidden until it answers or mounts
    /// again. Gone: the folder waits for the next try (the caller reports
    /// an unmount with [`share_unmounted`](Self::share_unmounted)).
    pub fn scan_failed(
        &mut self,
        id: FolderId,
        failure: ScanFailure,
        now: UnixTime,
    ) -> Vec<Action> {
        if self.running == Some(id) {
            self.running = None;
        }
        let Some(f) = self.folder_mut(id) else {
            return Vec::new();
        };
        f.times.last_failure = Some(now);
        f.stopped_after = if failure == ScanFailure::NotAnswering {
            f.listed
        } else {
            0
        };
        f.listed = 0;
        let key = f.saved.spec.share.key.clone();
        if failure != ScanFailure::NotAnswering {
            return Vec::new();
        }
        let mut actions = self.stop_share(&key);
        if let Some(share) = self.shares.get_mut(&key) {
            let was_hidden = share.hidden();
            share.not_answering = Some(now);
            if !was_hidden {
                actions.push(Action::Hide {
                    volumes: self.volumes_on(&key),
                });
            }
        }
        actions
    }

    /// The volumes whose entries are hidden now: those of the folders on
    /// shares that aren't mounted or don't answer.
    #[must_use]
    pub fn hidden_volumes(&self) -> Vec<VolumeId> {
        self.folders
            .iter()
            .filter(|f| {
                self.shares
                    .get(&f.saved.spec.share.key)
                    .is_none_or(Share::hidden)
            })
            .map(|f| f.saved.volume)
            .collect()
    }

    /// The volume a folder's entries are keyed on.
    #[must_use]
    pub fn volume_of(&self, id: FolderId) -> Option<VolumeId> {
        self.folder(id).map(|f| f.saved.volume)
    }

    /// The folder whose entries are keyed on `volume`.
    #[must_use]
    pub fn folder_of(&self, volume: VolumeId) -> Option<FolderId> {
        self.folders
            .iter()
            .find(|f| f.saved.volume == volume)
            .map(|f| f.saved.id)
    }

    /// The volumes of the folders on the share with `key`.
    fn volumes_on(&self, key: &str) -> Vec<VolumeId> {
        self.folders
            .iter()
            .filter(|f| f.saved.spec.share.key == key)
            .map(|f| f.saved.volume)
            .collect()
    }

    /// A folder's state now.
    #[must_use]
    pub fn state(&self, id: FolderId) -> Option<FolderState> {
        let f = self.folder(id)?;
        if self.running == Some(id) {
            return Some(FolderState::Scanning {
                listed: f.listed,
                expected: f.saved.last_scan.map(|l| l.items),
            });
        }
        let share = self.shares.get(&f.saved.spec.share.key);
        Some(match share {
            None => FolderState::NotConnected,
            Some(s) if s.mount.is_none() => FolderState::NotConnected,
            Some(Share {
                not_answering: Some(since),
                ..
            }) => FolderState::NotAnswering { since: *since },
            Some(_) if self.queue.contains(&id) => FolderState::Queued,
            Some(_) => FolderState::Ready,
        })
    }

    /// The Settings list, in the order the folders were added.
    #[must_use]
    pub fn view(&self, clock: &dyn Clock) -> Vec<FolderView> {
        self.folders
            .iter()
            .map(|f| {
                let spec = &f.saved.spec;
                FolderView {
                    id: f.saved.id,
                    label: label(spec),
                    server: spec.share.server.clone(),
                    share: spec.share.name.clone(),
                    path: spec.path.clone(),
                    mounted_at: self
                        .shares
                        .get(&spec.share.key)
                        .and_then(|s| s.mount.as_ref())
                        .map(|m| m.join(&spec.path)),
                    schedule: spec.schedule,
                    last_scan: f.saved.last_scan,
                    state: self.state(f.saved.id).unwrap_or(FolderState::NotConnected),
                    next_due: spec.schedule.next_due(f.times.last_scan, clock),
                    stopped_after: f.stopped_after,
                }
            })
            .collect()
    }

    /// The status line while a folder is scanned: "Rescanning Media…
    /// 42,000 items". `None` when no walk is running.
    #[must_use]
    pub fn status_text(&self) -> Option<String> {
        let id = self.running?;
        let f = self.folder(id)?;
        Some(format!(
            "Rescanning {}\u{2026} {} items",
            label(&f.saved.spec),
            thousands(f.listed)
        ))
    }

    /// The folder being scanned now.
    #[must_use]
    pub fn running(&self) -> Option<FolderId> {
        self.running
    }

    fn folder(&self, id: FolderId) -> Option<&Folder> {
        self.folders.iter().find(|f| f.saved.id == id)
    }

    fn folder_mut(&mut self, id: FolderId) -> Option<&mut Folder> {
        self.folders.iter_mut().find(|f| f.saved.id == id)
    }
}

/// A folder's short name: its own, or its share's last name, or the
/// server's.
fn label(spec: &FolderSpec) -> String {
    if let Some(name) = spec.path.file_name() {
        return name.to_string_lossy().into_owned();
    }
    match spec.share.name.rsplit('/').find(|s| !s.is_empty()) {
        Some(last) => last.to_string(),
        None => spec.share.server.clone(),
    }
}

/// `n` with commas between groups of three digits.
fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schedule::{FakeClock, RETRY_AFTER_FAILURE};

    const HOUR: i64 = 3600;
    /// 2026-12-02 00:00 in Dubai.
    const DEC_2: UnixTime = 1_796_169_600 - 4 * HOUR;
    const DUBAI: i32 = 4 * 3600;

    fn at(day: i64, hour: i64) -> UnixTime {
        DEC_2 + day * 24 * HOUR + hour * HOUR
    }

    fn media() -> ShareRef {
        ShareRef {
            key: "nas.local/media".into(),
            server: "nas.local".into(),
            name: "Media".into(),
        }
    }

    fn backup() -> ShareRef {
        ShareRef {
            key: "nas.local/backup".into(),
            server: "nas.local".into(),
            name: "Backup".into(),
        }
    }

    fn spec(share: ShareRef, path: &str) -> FolderSpec {
        FolderSpec {
            share,
            path: PathBuf::from(path),
            schedule: Schedule::DEFAULT,
        }
    }

    fn scans(actions: &[Action]) -> Vec<(FolderId, PathBuf)> {
        actions
            .iter()
            .filter_map(|a| match a {
                Action::Scan { id, path, .. } => Some((*id, path.clone())),
                _ => None,
            })
            .collect()
    }

    /// Folders with Media mounted, a clock at day 0 10:00.
    fn setup() -> (NetworkFolders, FakeClock) {
        let mut folders = NetworkFolders::new();
        let clock = FakeClock::new(at(0, 10), DUBAI);
        folders.add(spec(media(), "Movies")).unwrap();
        // A share counts as offline until it is reported mounted.
        assert_eq!(
            folders.hidden_volumes(),
            vec![VolumeId(NETWORK_VOLUME_FIRST)]
        );
        assert_eq!(
            folders.share_mounted("nas.local/media", Path::new("/Volumes/Media")),
            vec![Action::Show {
                volumes: vec![VolumeId(NETWORK_VOLUME_FIRST)]
            }]
        );
        assert!(
            folders
                .share_mounted("nas.local/media", Path::new("/Volumes/Media"))
                .is_empty(),
            "told twice: nothing more to show"
        );
        (folders, clock)
    }

    #[test]
    fn a_new_folder_on_a_mounted_share_is_scanned_at_once() {
        let (mut folders, clock) = setup();
        let actions = folders.poll(&clock);
        assert_eq!(
            actions,
            vec![Action::Scan {
                id: FolderId(0),
                path: PathBuf::from("/Volumes/Media/Movies"),
                volume: VolumeId(NETWORK_VOLUME_FIRST),
            }]
        );
        assert!(is_network_volume(VolumeId(NETWORK_VOLUME_FIRST)));
        assert!(!is_network_volume(VolumeId(VolumeId::OFFLINE_FIRST)));
        assert!(!is_network_volume(VolumeId(0x0100_000D)));
        // Polled again while it runs: nothing new.
        assert!(folders.poll(&clock).is_empty());
        assert_eq!(
            folders.state(FolderId(0)),
            Some(FolderState::Scanning {
                listed: 0,
                expected: None
            })
        );
    }

    #[test]
    fn one_walk_at_a_time() {
        let (mut folders, clock) = setup();
        let music = folders.add(spec(media(), "Music")).unwrap();
        let photos = folders.add(spec(backup(), "Photos")).unwrap();
        folders.share_mounted("nas.local/backup", Path::new("/Volumes/Backup"));
        let first = scans(&folders.poll(&clock));
        assert_eq!(
            first,
            vec![(FolderId(0), PathBuf::from("/Volumes/Media/Movies"))]
        );
        assert_eq!(folders.state(music), Some(FolderState::Queued));
        assert_eq!(folders.state(photos), Some(FolderState::Queued));
        folders.scan_finished(FolderId(0), at(0, 10), at(0, 11), 500);
        assert_eq!(
            scans(&folders.poll(&clock)),
            vec![(music, PathBuf::from("/Volumes/Media/Music"))]
        );
        folders.scan_finished(music, at(0, 11), at(0, 11), 20);
        assert_eq!(
            scans(&folders.poll(&clock)),
            vec![(photos, PathBuf::from("/Volumes/Backup/Photos"))]
        );
        folders.scan_finished(photos, at(0, 11), at(0, 11), 7);
        assert!(folders.poll(&clock).is_empty());
        assert_eq!(folders.state(FolderId(0)), Some(FolderState::Ready));
    }

    #[test]
    fn progress_and_the_status_line() {
        let (mut folders, clock) = setup();
        folders.poll(&clock);
        folders.scan_progress(FolderId(0), 42_000);
        assert_eq!(
            folders.status_text().as_deref(),
            Some("Rescanning Movies\u{2026} 42,000 items")
        );
        folders.scan_finished(FolderId(0), at(0, 10), at(0, 11), 120_345);
        assert_eq!(folders.status_text(), None);
        // The next rescan knows how many to expect.
        folders.rescan_now(FolderId(0));
        folders.poll(&clock);
        folders.scan_progress(FolderId(0), 7);
        assert_eq!(
            folders.state(FolderId(0)),
            Some(FolderState::Scanning {
                listed: 7,
                expected: Some(120_345)
            })
        );
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1_000), "1,000");
        assert_eq!(thousands(1_234_567), "1,234,567");
    }

    #[test]
    fn an_unmounted_share_is_hidden_and_comes_back_without_a_rescan_when_none_is_due() {
        let (mut folders, clock) = setup();
        folders.poll(&clock);
        folders.scan_finished(FolderId(0), at(0, 10), at(0, 10), 100);
        let volume = folders.volume_of(FolderId(0)).unwrap();

        assert_eq!(
            folders.share_unmounted("nas.local/media"),
            vec![Action::Hide {
                volumes: vec![volume]
            }]
        );
        assert_eq!(folders.state(FolderId(0)), Some(FolderState::NotConnected));
        assert_eq!(folders.hidden_volumes(), vec![volume]);
        clock.set(at(0, 15));
        assert!(folders.poll(&clock).is_empty());

        // Back at another mount point the same afternoon: shown, not
        // rescanned (next due tomorrow 04:00).
        assert_eq!(
            folders.share_mounted("nas.local/media", Path::new("/Volumes/Media-1")),
            vec![Action::Show {
                volumes: vec![volume]
            }]
        );
        assert!(folders.hidden_volumes().is_empty());
        assert!(folders.poll(&clock).is_empty());
        assert_eq!(folders.next_wake(&clock), Some(at(1, 4)));
        let view = folders.view(&clock);
        assert_eq!(
            view[0].mounted_at,
            Some(PathBuf::from("/Volumes/Media-1/Movies"))
        );
    }

    #[test]
    fn a_rescan_missed_while_away_runs_at_the_new_mount_point() {
        let (mut folders, clock) = setup();
        folders.poll(&clock);
        folders.scan_finished(FolderId(0), at(0, 10), at(0, 10), 100);
        folders.share_unmounted("nas.local/media");
        // 04:00 passes while the share is away.
        clock.set(at(1, 9));
        assert!(folders.poll(&clock).is_empty());
        folders.share_mounted("nas.local/media", Path::new("/Volumes/Media-1"));
        assert_eq!(
            scans(&folders.poll(&clock)),
            vec![(FolderId(0), PathBuf::from("/Volumes/Media-1/Movies"))]
        );
    }

    #[test]
    fn an_unmount_during_a_walk_cancels_it() {
        let (mut folders, clock) = setup();
        let music = folders.add(spec(media(), "Music")).unwrap();
        folders.poll(&clock);
        let volumes = vec![
            folders.volume_of(FolderId(0)).unwrap(),
            folders.volume_of(music).unwrap(),
        ];
        assert_eq!(
            folders.share_unmounted("nas.local/media"),
            vec![Action::Cancel { id: FolderId(0) }, Action::Hide { volumes }]
        );
        assert_eq!(folders.running(), None);
        assert_eq!(folders.state(music), Some(FolderState::NotConnected));
        // Never finished: both are owed a scan when the share returns.
        folders.share_mounted("nas.local/media", Path::new("/Volumes/Media"));
        assert_eq!(scans(&folders.poll(&clock)).len(), 1);
        assert_eq!(folders.state(music), Some(FolderState::Queued));
    }

    #[test]
    fn a_share_that_stops_answering_is_hidden_and_tried_again_later() {
        let (mut folders, clock) = setup();
        let music = folders.add(spec(media(), "Music")).unwrap();
        folders.poll(&clock);
        let actions = folders.scan_failed(FolderId(0), ScanFailure::NotAnswering, at(0, 10));
        assert_eq!(actions.len(), 1, "{actions:?}");
        assert!(matches!(&actions[0], Action::Hide { volumes } if volumes.len() == 2));
        assert_eq!(
            folders.state(FolderId(0)),
            Some(FolderState::NotAnswering { since: at(0, 10) })
        );
        // Music left the queue with it: its share doesn't answer.
        assert_eq!(
            folders.state(music),
            Some(FolderState::NotAnswering { since: at(0, 10) })
        );
        // Music was never scanned, so it is due, but its share doesn't
        // answer: no walk on it until the wait is over.
        assert!(folders.poll(&clock).is_empty());
        assert_eq!(
            folders.next_wake(&clock),
            Some(at(0, 10) + RETRY_AFTER_FAILURE)
        );
        clock.set(at(0, 10) + RETRY_AFTER_FAILURE);
        assert_eq!(
            scans(&folders.poll(&clock)),
            vec![(FolderId(0), PathBuf::from("/Volumes/Media/Movies"))]
        );
        assert_eq!(
            folders.state(music),
            Some(FolderState::NotAnswering { since: at(0, 10) })
        );
        // A finished scan shows the share again.
        let running = folders.running().unwrap();
        let shown = folders.scan_finished(running, at(0, 11), at(0, 11), 5);
        assert!(matches!(&shown[0], Action::Show { volumes } if volumes.len() == 2));
        assert!(folders.hidden_volumes().is_empty());
    }

    #[test]
    fn a_share_that_answers_again_is_shown() {
        let (mut folders, clock) = setup();
        folders.poll(&clock);
        folders.scan_failed(FolderId(0), ScanFailure::NotAnswering, at(0, 10));
        assert_eq!(folders.hidden_volumes().len(), 1);
        assert_eq!(folders.share_answers("nas.local/media").len(), 1);
        assert!(folders.hidden_volumes().is_empty());
        assert_eq!(folders.state(FolderId(0)), Some(FolderState::Ready));
        // Rescan Now doesn't wait out the failure.
        folders.rescan_now(FolderId(0));
        assert_eq!(scans(&folders.poll(&clock)).len(), 1);
    }

    #[test]
    fn a_walk_that_finds_the_folder_gone_waits_for_the_next_try() {
        let (mut folders, clock) = setup();
        folders.poll(&clock);
        assert!(
            folders
                .scan_failed(FolderId(0), ScanFailure::Gone, at(0, 10))
                .is_empty()
        );
        assert_eq!(folders.state(FolderId(0)), Some(FolderState::Ready));
        assert!(folders.poll(&clock).is_empty());
        assert_eq!(
            folders.next_wake(&clock),
            Some(at(0, 10) + RETRY_AFTER_FAILURE)
        );
    }

    #[test]
    fn an_expensive_network_holds_scheduled_rescans_but_not_rescan_now() {
        let (mut folders, clock) = setup();
        folders.poll(&clock);
        folders.scan_finished(FolderId(0), at(0, 10), at(0, 10), 1);
        folders.set_expensive(true);
        clock.set(at(1, 5));
        assert!(folders.poll(&clock).is_empty());
        folders.rescan_all();
        assert_eq!(scans(&folders.poll(&clock)).len(), 1);
        folders.scan_finished(FolderId(0), at(1, 5), at(1, 5), 1);
        folders.set_expensive(false);
        assert!(folders.poll(&clock).is_empty(), "done for today");
    }

    #[test]
    fn manual_folders_wait_for_rescan_now() {
        let (mut folders, clock) = setup();
        folders.set_schedule(FolderId(0), Schedule::Manual);
        // Never scanned, but manual: nothing until asked.
        assert!(folders.poll(&clock).is_empty());
        folders.rescan_now(FolderId(0));
        assert_eq!(scans(&folders.poll(&clock)).len(), 1);
    }

    #[test]
    fn overlapping_folders_are_refused() {
        let (mut folders, _clock) = setup();
        assert_eq!(
            folders.add(spec(media(), "Movies")),
            Err(AddError::Overlaps(FolderId(0)))
        );
        assert_eq!(
            folders.add(spec(media(), "Movies/2024")),
            Err(AddError::Overlaps(FolderId(0)))
        );
        assert_eq!(
            folders.add(spec(media(), "")),
            Err(AddError::Overlaps(FolderId(0)))
        );
        // A sibling, or the same path on another share, is fine.
        assert!(folders.add(spec(media(), "Movies 2")).is_ok());
        assert!(folders.add(spec(backup(), "Movies")).is_ok());
    }

    #[test]
    fn removing_a_folder_cancels_its_walk_and_drops_its_entries() {
        let (mut folders, clock) = setup();
        folders.poll(&clock);
        let volume = folders.volume_of(FolderId(0)).unwrap();
        assert_eq!(
            folders.remove(FolderId(0)),
            vec![
                Action::Cancel { id: FolderId(0) },
                Action::Drop {
                    id: FolderId(0),
                    volume
                }
            ]
        );
        assert!(folders.view(&clock).is_empty());
        assert_eq!(folders.remove(FolderId(0)), Vec::new());
        // Its volume is free again.
        let again = folders.add(spec(media(), "Movies")).unwrap();
        assert_eq!(folders.volume_of(again), Some(volume));
        assert_ne!(again, FolderId(0), "numbers aren't reused");
    }

    #[test]
    fn the_settings_list() {
        let (mut folders, clock) = setup();
        let root = folders.add(spec(backup(), "")).unwrap();
        folders.poll(&clock);
        folders.scan_finished(FolderId(0), at(0, 10), at(0, 10) + 90, 42_000);
        let view = folders.view(&clock);
        assert_eq!(view.len(), 2);
        assert_eq!(view[0].label, "Movies");
        assert_eq!(view[0].server, "nas.local");
        assert_eq!(view[0].share, "Media");
        assert_eq!(view[0].path, PathBuf::from("Movies"));
        assert_eq!(view[0].last_scan.map(|l| l.items), Some(42_000));
        assert_eq!(view[0].next_due, Some(at(1, 4)));
        assert_eq!(view[0].state, FolderState::Ready);
        assert_eq!(view[1].id, root);
        assert_eq!(view[1].label, "Backup");
        assert_eq!(view[1].state, FolderState::NotConnected);
        assert_eq!(view[1].next_due, Some(UnixTime::MIN));
        assert_eq!(view[1].mounted_at, None);
    }

    #[test]
    fn saved_folders_come_back_with_their_numbers_volumes_and_scans() {
        let (mut folders, clock) = setup();
        folders.add(spec(backup(), "Photos")).unwrap();
        folders.poll(&clock);
        folders.scan_finished(FolderId(0), at(0, 10), at(0, 10), 9);
        let saved = folders.saved();
        let mut back = NetworkFolders::restore(saved.clone());
        assert_eq!(back.saved(), saved);
        // Not mounted until told; nothing due for Movies until tomorrow.
        assert_eq!(back.hidden_volumes().len(), 2);
        assert!(back.poll(&clock).is_empty());
        back.share_mounted("nas.local/media", Path::new("/Volumes/Media"));
        assert!(back.poll(&clock).is_empty());
        let new = back.add(spec(media(), "Music")).unwrap();
        assert_eq!(new, FolderId(2));
        assert_eq!(
            back.volume_of(new),
            Some(VolumeId(NETWORK_VOLUME_FIRST + 2))
        );
        assert_eq!(
            back.folder_of(VolumeId(NETWORK_VOLUME_FIRST + 2)),
            Some(new)
        );
    }

    #[test]
    fn a_folder_being_walked_or_queued_sets_no_wake() {
        let clock = FakeClock::new(at(0, 10), DUBAI);
        let mut folders = NetworkFolders::new();
        let a = folders.add(spec(media(), "Films")).unwrap();
        let b = folders.add(spec(media(), "Shows")).unwrap();
        folders.share_mounted("nas.local/media", Path::new("/Volumes/Media"));
        // Both never scanned: one walks, the other waits its turn.
        let started = scans(&folders.poll(&clock));
        assert_eq!(started.len(), 1);
        assert_eq!(folders.state(b), Some(FolderState::Queued));
        // The caller sleeps until the walk ends, not "now" again and again.
        assert_eq!(folders.next_wake(&clock), None);
        let done = folders.scan_finished(a, at(0, 10), at(0, 10), 5);
        assert!(done.is_empty());
        assert_eq!(scans(&folders.poll(&clock)).len(), 1);
        folders.scan_finished(b, at(0, 10), at(0, 10), 5);
        // Both scanned: the next wake is the next 04:00.
        assert_eq!(folders.next_wake(&clock), Some(at(1, 4)));
    }
}
