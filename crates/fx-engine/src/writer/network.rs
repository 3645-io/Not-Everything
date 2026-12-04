//! The network folders in the index, the writer's side (runs 6.1 and 6.2).
//!
//! A network folder is walked on the engine's network thread
//! (`crate::network`), never here: the writer only applies what the walk
//! hands it, through the command queue (`crate::commands`), between two
//! change batches.
//!
//! * [`NetworkCommand::Begin`] places the folder: the folders from the
//!   share's mount point down to it hang off the folder the share is
//!   mounted in (`/Volumes`), keyed on the folder's own volume
//!   ([`folder_key`]). The mount point's own entry, as the disk scanner
//!   lists it (the folder the share covers, keyed on the local volume),
//!   gives way to the share's ([`Writer::tidy_network_tops`]).
//! * [`NetworkCommand::Chunk`] upserts a chunk of the walk, so the old
//!   entries stay searchable while the new ones come in.
//! * [`NetworkCommand::End`] of a finished walk removes what the walk
//!   didn't list, except below the folders it couldn't read. A walk that
//!   didn't finish removes nothing.
//! * [`NetworkCommand::Shown`] says which folders' entries searches show:
//!   the others are hidden (`EngineSnapshot::is_offline`), as an unmounted
//!   external volume's are (run 2.4), and stay in the index.
//! * [`NetworkCommand::Drop`] removes a folder the user removed.
//!
//! Entries on a network folder's volume are never removed by a change
//! batch or a rescan of the disk (`Writer::remove_in`): the disk scanner
//! never enters a share, so they are never listed there, and a share that
//! goes away keeps its entries, hidden, until it is back.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use std::sync::Mutex;

use fx_fs::{ChangeSource, PathStat, RulesDiff, VolumeEnumerator};
use fx_index::Upserted;
use fx_model::{Entry, EntryId, EntryKind, FileKey, VolumeId};
use fx_sort::MatchSet;

use super::Writer;
use crate::network_jobs::is_network_volume;
use crate::paths;

/// The file ID of a network folder's own entry, on its volume; the
/// folders above it, up to the share's mount point, count down from it
/// ([`folder_key`]). A server's real file IDs are far below.
pub(crate) const TOP_FILE_ID: u64 = u64::MAX;

/// The key of the entry `up` levels above a network folder's own entry
/// (0: the folder itself), on the folder's `volume`.
pub(crate) fn folder_key(volume: VolumeId, up: usize) -> FileKey {
    FileKey::new(volume, TOP_FILE_ID - up as u64)
}

/// Work the network thread hands the writer. See the module docs.
pub(crate) enum NetworkCommand {
    /// A walk of the folder keyed on `volume` begins.
    Begin {
        /// The folder's volume.
        volume: VolumeId,
        /// Where its share is mounted now.
        mount_point: PathBuf,
        /// The folders from the mount point down to the folder itself, each
        /// the parent of the next, keyed with [`folder_key`]; the first one's
        /// parent is set here.
        chain: Vec<Entry>,
    },
    /// Entries the walk listed, each after its parent.
    Chunk {
        /// The folder's volume.
        volume: VolumeId,
        /// The entries.
        entries: Vec<Entry>,
        /// Folders whose listing failed: what is below them stays.
        unread: Vec<FileKey>,
    },
    /// The walk ended; `finished`: it listed everything it could.
    End {
        /// The folder's volume.
        volume: VolumeId,
        /// Whether it finished.
        finished: bool,
    },
    /// The network folder volumes whose entries searches show, sorted.
    Shown(Vec<u32>),
    /// The folder was removed: its entries go.
    Drop {
        /// The folder's volume.
        volume: VolumeId,
    },
}

/// One walk being applied.
struct Scan {
    /// Every entry the walk listed so far (and the folders placed for it).
    seen: MatchSet,
    /// Folders the walk couldn't read.
    unread: Vec<FileKey>,
    /// The folder's own entry.
    top: FileKey,
    /// Whether the folder could be placed in the index.
    placed: bool,
}

/// A change of folder rules the writer applied, for the network thread to
/// rescan the folders it concerns: the writer takes out what new rules
/// leave out, but only a walk of a share brings back what they no longer
/// do.
pub(crate) enum RulesBack {
    /// The rules changed by this difference.
    Diff(RulesDiff),
    /// The index was rebuilt to the new rules: every folder.
    All,
}

/// The changes of folder rules not yet taken in by the network thread.
pub(crate) type RulesBackQueue = Arc<Mutex<Vec<RulesBack>>>;

/// The writer's network folder state.
#[derive(Default)]
pub(crate) struct NetworkIndex {
    /// Shared with the network thread.
    pub(crate) rules_back: RulesBackQueue,
    scans: HashMap<VolumeId, Scan>,
    /// The volumes whose entries are shown, sorted.
    pub(crate) shown: Arc<Vec<u32>>,
    /// `shown` changed since the last publish.
    pub(crate) shown_stale: bool,
    /// A walk finished since the last publish: the store is saved after
    /// it, as a walk of a share is costly to repeat.
    pub(crate) walk_done: bool,
    /// Where network folders' first entries sit: the folder the share is
    /// mounted in, and the mount point's name.
    tops: Vec<(PathBuf, String)>,
}

impl NetworkIndex {
    /// Nothing walked yet, every network folder hidden; the rules changes
    /// go to `rules_back`.
    pub(crate) fn new(rules_back: RulesBackQueue) -> NetworkIndex {
        NetworkIndex {
            rules_back,
            ..NetworkIndex::default()
        }
    }

    /// Keeps the walks' sets right after a compaction renumbered the
    /// entries (`remap[old] = new`).
    pub(crate) fn remap(&mut self, remap: &[EntryId]) {
        for scan in self.scans.values_mut() {
            let mut seen = MatchSet::with_bound(remap.len());
            for (old, &new) in remap.iter().enumerate() {
                if new != EntryId::NONE && scan.seen.contains(EntryId(old as u32)) {
                    seen.insert(new);
                }
            }
            scan.seen = seen;
        }
    }

    /// Whether the index may hold network entries that searches hide.
    pub(crate) fn may_hide(&self) -> bool {
        !self.tops.is_empty()
    }

    /// The folder rules the index follows changed (by `diff`, or wholly):
    /// told to the network thread once the change is published.
    pub(crate) fn rules_changed(&self, diff: Option<RulesDiff>) {
        self.rules_back
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(diff.map_or(RulesBack::All, RulesBack::Diff));
    }
}

impl<C, P, V> Writer<C, P, V>
where
    C: ChangeSource,
    P: PathStat,
    V: VolumeEnumerator,
{
    /// Applies one network command and publishes what it changed.
    pub(super) fn run_network(&mut self, command: NetworkCommand) {
        match command {
            NetworkCommand::Begin {
                volume,
                mount_point,
                chain,
            } => self.network_begin(volume, &mount_point, chain),
            NetworkCommand::Chunk {
                volume,
                entries,
                unread,
            } => self.network_chunk(volume, entries, unread),
            NetworkCommand::End { volume, finished } => self.network_end(volume, finished),
            NetworkCommand::Shown(volumes) => {
                if *self.network.shown != volumes {
                    self.network.shown = Arc::new(volumes);
                    self.network.shown_stale = true;
                }
            }
            NetworkCommand::Drop { volume } => self.network_drop(volume),
        }
    }

    fn network_begin(&mut self, volume: VolumeId, mount_point: &Path, chain: Vec<Entry>) {
        let mut scan = Scan {
            seen: MatchSet::with_bound(self.index.id_bound()),
            unread: Vec::new(),
            top: chain.last().map_or(folder_key(volume, 0), |e| e.key),
            placed: false,
        };
        let parent = mount_point
            .parent()
            .and_then(|p| paths::resolve(&self.index, &self.root, p, None));
        let (Some(mut parent_id), Some(first)) = (parent, chain.first()) else {
            // The folder the share is mounted in is not indexed (outside
            // the root, or left out): nothing to hang the folder on.
            self.network.scans.insert(volume, scan);
            return;
        };
        let top = (
            mount_point.parent().unwrap_or(mount_point).to_path_buf(),
            first.name.clone(),
        );
        if !self.network.tops.contains(&top) {
            self.network.tops.push(top);
        }
        let last = chain.len() - 1;
        scan.placed = true;
        for (i, mut entry) in chain.into_iter().enumerate() {
            if i < last {
                // A folder above this one that another folder on the share
                // placed already: shared, not doubled.
                if let Some(existing) = self
                    .index
                    .children_named(parent_id, &entry.name)
                    .into_iter()
                    .find(|&c| is_network_volume(self.index.key(c).volume))
                {
                    scan.seen.insert(existing);
                    parent_id = existing;
                    continue;
                }
            }
            entry.parent = Some(self.index.key(parent_id));
            let key = entry.key;
            if self.upsert(entry).is_err() {
                scan.placed = false;
                break;
            }
            let Some(id) = self.index.lookup(key) else {
                scan.placed = false;
                break;
            };
            scan.seen.insert(id);
            parent_id = id;
        }
        self.network.scans.insert(volume, scan);
        self.tidy_network_tops();
    }

    fn network_chunk(&mut self, volume: VolumeId, entries: Vec<Entry>, unread: Vec<FileKey>) {
        let Some(scan) = self.network.scans.get_mut(&volume) else {
            return;
        };
        if !scan.placed {
            return;
        }
        for entry in entries {
            // Several hard links: the first listing counts, as on disk.
            if self
                .index
                .lookup(entry.key)
                .is_some_and(|id| scan.seen.contains(id))
            {
                continue;
            }
            let Ok((id, what)) = self.index.upsert_reporting(entry) else {
                // Never a reason to rescan the disk: the entry waits for the
                // folder's next walk.
                continue;
            };
            match what {
                Upserted::Unchanged => {}
                Upserted::Moved => self.batch.moved(id),
                Upserted::Updated | Upserted::Inserted => self.batch.upsert(id),
            }
            scan.seen.insert(id);
        }
        scan.unread.extend(unread);
    }

    fn network_end(&mut self, volume: VolumeId, finished: bool) {
        let Some(scan) = self.network.scans.remove(&volume) else {
            return;
        };
        if !finished || !scan.placed {
            return;
        }
        let Some(top) = self.index.lookup(scan.top) else {
            return;
        };
        let keep: HashSet<FileKey> = scan.unread.into_iter().collect();
        let mut unseen = Vec::new();
        let mut stack = vec![top];
        while let Some(id) = stack.pop() {
            if !scan.seen.contains(id) {
                // Its subtree goes with it.
                unseen.push(id);
                continue;
            }
            if keep.contains(&self.index.key(id)) {
                continue;
            }
            stack.extend(self.index.children(id));
        }
        for id in unseen {
            if self.index.is_live(id) {
                self.remove_now(id);
            }
        }
        self.network.walk_done = true;
    }

    /// Removes the entries on `volume`, deepest first, keeping a folder
    /// that still holds another folder's entries (a folder above two
    /// folders on one share).
    fn network_drop(&mut self, volume: VolumeId) {
        self.network.scans.remove(&volume);
        let snap = self.index.snapshot();
        let mut ids: Vec<(usize, EntryId)> = snap
            .live_ids()
            .filter(|&id| snap.key(id).volume == volume)
            .map(|id| {
                let mut depth = 0;
                let mut cur = id;
                loop {
                    let up = snap.parent(cur);
                    if up.is_none() || up == cur || depth > 4096 {
                        break;
                    }
                    depth += 1;
                    cur = up;
                }
                (depth, id)
            })
            .collect();
        drop(snap);
        ids.sort_unstable_by_key(|&(depth, _)| std::cmp::Reverse(depth));
        for (_, id) in ids {
            if self.index.is_live(id) && self.index.children(id).is_empty() {
                self.remove_now(id);
            }
        }
    }

    /// Where a network folder's first entry sits, removes the other entries
    /// with its name there that are not a network folder's: the folder the
    /// share covers, as the disk scanner lists the mount point.
    pub(super) fn tidy_network_tops(&mut self) {
        let mut places: Vec<(PathBuf, Option<String>)> = self
            .network
            .tops
            .iter()
            .map(|(p, n)| (p.clone(), Some(n.clone())))
            .collect();
        if let Some(folder) = self.volumes_folder.clone() {
            places.push((folder, None));
        }
        for (place, name) in places {
            let Some(parent) = paths::resolve(&self.index, &self.root, &place, None) else {
                continue;
            };
            let children = self.index.children(parent);
            let network_names: Vec<String> = children
                .iter()
                .filter(|&&c| is_network_volume(self.index.key(c).volume))
                .filter_map(|&c| self.index.get(self.index.key(c)).map(|e| e.name))
                .filter(|n| name.as_ref().is_none_or(|want| want == n))
                .collect();
            for name in network_names {
                let covered: Vec<EntryId> = self
                    .index
                    .children_named(parent, &name)
                    .into_iter()
                    .filter(|&c| {
                        let key = self.index.key(c);
                        !is_network_volume(key.volume) && !key.volume.is_offline()
                    })
                    .collect();
                for id in covered {
                    if self.index.is_live(id) {
                        self.remove_now(id);
                    }
                }
                let top = (place.clone(), name);
                if !self.network.tops.contains(&top) {
                    self.network.tops.push(top);
                }
            }
        }
    }
}

/// A folder entry for a network folder's chain, keyed `key`, named `name`.
pub(crate) fn chain_entry(key: FileKey, parent: Option<FileKey>, name: &str) -> Entry {
    Entry {
        key,
        parent,
        name: name.to_string(),
        kind: EntryKind::Dir,
        flags: fx_model::EntryFlags::empty(),
        size: 0,
        modified: 0,
        created: 0,
    }
}
