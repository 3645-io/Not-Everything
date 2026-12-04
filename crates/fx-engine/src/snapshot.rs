//! Immutable snapshots published by the writer thread.

use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use arc_swap::ArcSwap;
use fx_fs::FolderRules;
use fx_model::{EntryId, ResumeCursor};
use fx_sort::{MatchSet, Order, SortKey};

use crate::network_jobs::is_network_volume;
use crate::rules::RulesRecord;

/// The sort keys the engine keeps merged, in the order they are stored.
pub const ENGINE_SORT_KEYS: [SortKey; 4] = [
    SortKey::Name,
    SortKey::Path,
    SortKey::Size,
    SortKey::Modified,
];

/// The generation of a published snapshot, as sent to subscribers (see
/// [`Engine::subscribe`](crate::Engine::subscribe)). Converts to the `u64`
/// returned by [`EngineSnapshot::generation`] with `u64::from` and compares
/// with it directly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Generation(pub u64);

impl Generation {
    /// The generation number.
    pub fn get(self) -> u64 {
        self.0
    }
}

impl From<Generation> for u64 {
    fn from(g: Generation) -> u64 {
        g.0
    }
}

impl From<u64> for Generation {
    fn from(g: u64) -> Generation {
        Generation(g)
    }
}

impl PartialEq<u64> for Generation {
    fn eq(&self, other: &u64) -> bool {
        self.0 == *other
    }
}

impl PartialEq<Generation> for u64 {
    fn eq(&self, other: &Generation) -> bool {
        *self == other.0
    }
}

impl PartialOrd<u64> for Generation {
    fn partial_cmp(&self, other: &u64) -> Option<std::cmp::Ordering> {
        Some(self.0.cmp(other))
    }
}

impl PartialOrd<Generation> for u64 {
    fn partial_cmp(&self, other: &Generation) -> Option<std::cmp::Ordering> {
        Some(self.cmp(&other.0))
    }
}

impl std::fmt::Display for Generation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// One published state of the engine: the index, its merged sort orders,
/// the change-source cursor it covers and its generation.
///
/// Snapshots never change after publishing; readers hold them as long as
/// they like while the writer prepares the next one.
#[derive(Debug, Clone)]
pub struct EngineSnapshot {
    pub(crate) index: Arc<fx_index::Snapshot>,
    pub(crate) orders: Arc<Vec<Order>>,
    pub(crate) cursor: Option<ResumeCursor>,
    pub(crate) generation: u64,
    /// The index may hold offline entries: searches check every hit and
    /// leave them out ([`EngineSnapshot::is_offline`]). Off when the
    /// engine knows there are none, so a search pays nothing for it.
    pub(crate) hide_offline: bool,
    /// The priority group of this index; `None` without priority folders.
    pub(crate) priority: Option<Arc<MatchSet>>,
    /// Published only while the writer merges a batch into the orders in
    /// place: the previous snapshot without its orders, which the writer
    /// took over. [`settled`] waits for the snapshot that follows.
    pub(crate) orders_pending: bool,
    /// The folder rules this index follows and what their patterns pruned
    /// (run 2.29), saved with it.
    pub(crate) rules: Arc<RulesRecord>,
    /// The network folder volumes whose entries searches show, sorted
    /// (runs 6.1 and 6.2): every other network folder's entries are hidden,
    /// its share being away or not answering, or the network folders not
    /// started.
    pub(crate) shown_network: Arc<Vec<u32>>,
}

/// The longest [`settled`] waits for the writer to finish merging the
/// orders in place: the owner's bound (11 Nov) for a search waiting on a
/// hidden merge. The writer merges in place only when it expects to finish
/// well inside it (`writer::IN_PLACE_BUDGET`). Past it, `settled` returns
/// the snapshot without orders, which is still correct: a search builds the
/// order it needs on the spot (`order_or_build`), and a save writes the
/// store without orders, which are then built at the next launch.
pub(crate) const SETTLE_LIMIT: Duration = Duration::from_millis(100);

/// The latest published snapshot whose orders are in place.
///
/// While no window shows, the writer merges a batch into the sort orders in
/// place when no reader holds them, instead of copying all four (16 B per
/// entry, about 51 MB at 3.2M entries) while the published snapshot still
/// holds the old ones. For the few milliseconds of the merge it publishes
/// the previous snapshot without its orders (`orders_pending`); this waits
/// for the snapshot that follows, so a reader never has to sort the whole
/// index itself.
pub(crate) fn settled(current: &ArcSwap<EngineSnapshot>) -> Arc<EngineSnapshot> {
    settled_within(current, SETTLE_LIMIT)
}

/// [`settled`] with its wait bounded by `limit`.
fn settled_within(current: &ArcSwap<EngineSnapshot>, limit: Duration) -> Arc<EngineSnapshot> {
    let mut waiting_since = None;
    loop {
        let snap = current.load_full();
        if !snap.orders_pending {
            return snap;
        }
        let since = *waiting_since.get_or_insert_with(Instant::now);
        if since.elapsed() >= limit {
            return snap;
        }
        drop(snap);
        thread::sleep(Duration::from_micros(200));
    }
}

impl EngineSnapshot {
    /// The index as of this snapshot.
    pub fn index(&self) -> &fx_index::Snapshot {
        &self.index
    }

    /// Whether entry `id` is on an offline volume: one that was unmounted
    /// and is kept in the index (run 2.4,
    /// [`EngineConfig::with_volumes_folder`](crate::EngineConfig::with_volumes_folder)).
    /// Its path no longer exists until the volume is mounted again. So is
    /// a network folder's entry while its share is away or not answering
    /// (runs 6.1 and 6.2, [`Engine::start_network_folders`](crate::Engine::start_network_folders)).
    ///
    /// Searches leave offline entries out (the owner, 11 Nov 2026: hidden
    /// until the interface has a marker for them); they stay in the index
    /// so that the volume, mounted again, replaces them.
    ///
    /// # Panics
    ///
    /// Panics if `id` is out of range, as [`fx_index::Snapshot::key`] does.
    pub fn is_offline(&self, id: EntryId) -> bool {
        let volume = self.index.key(id).volume;
        volume.is_offline()
            || (is_network_volume(volume) && self.shown_network.binary_search(&volume.0).is_err())
    }

    /// The merged order for `key`, or `None` if the engine does not keep it
    /// (see [`ENGINE_SORT_KEYS`]). Also `None` for every key in the one
    /// case where the engine publishes a snapshot without its orders: its
    /// writer failed while merging a batch into them in place.
    pub fn order(&self, key: SortKey) -> Option<&Order> {
        self.orders.iter().find(|o| o.key == key)
    }

    /// The change-source position covered by this snapshot: every change
    /// before it is applied. `None` when the index was never synchronised
    /// with a change source.
    pub fn cursor(&self) -> Option<ResumeCursor> {
        self.cursor
    }

    /// Increases by one with every published batch; the snapshot available
    /// right after start has generation 0.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The entries of this snapshot in the priority folders ("Your files
    /// first", see
    /// [`EngineConfig::with_priority_folders`](crate::EngineConfig::with_priority_folders)),
    /// by entry ID of this snapshot's index. `None` when the engine has no
    /// priority folders.
    pub fn priority_group(&self) -> Option<&MatchSet> {
        self.priority.as_deref()
    }

    /// The folder rules this index follows (run 2.29): the rules in effect,
    /// once a change of rules is applied
    /// ([`Engine::rules_progress`](crate::Engine::rules_progress) is then
    /// `Done`). The store saves them with the index.
    pub fn folder_rules(&self) -> &FolderRules {
        &self.rules.rules
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(generation: u64, orders_pending: bool) -> EngineSnapshot {
        EngineSnapshot {
            index: fx_index::Index::new().snapshot(),
            orders: Arc::new(Vec::new()),
            cursor: None,
            generation,
            hide_offline: false,
            priority: None,
            orders_pending,
            rules: Arc::default(),
            shown_network: Arc::default(),
        }
    }

    #[test]
    fn settled_waits_for_the_snapshot_after_a_merge_in_place() {
        let current = Arc::new(ArcSwap::from_pointee(snapshot(1, true)));
        let writer = {
            let current = Arc::clone(&current);
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(20));
                current.store(Arc::new(snapshot(2, false)));
            })
        };
        // A limit far above the writer's 20 ms, so a slow test runner can't
        // make it give up first: this checks the wait, not the bound.
        let snap = settled_within(&current, Duration::from_secs(10));
        assert!(!snap.orders_pending);
        assert_eq!(snap.generation, 2);
        writer.join().expect("the writer stored a snapshot");
    }

    #[test]
    fn settled_returns_a_settled_snapshot_at_once() {
        let current = ArcSwap::from_pointee(snapshot(4, false));
        assert_eq!(settled(&current).generation, 4);
    }

    #[test]
    fn settled_gives_up_on_a_merge_that_never_ends() {
        let current = ArcSwap::from_pointee(snapshot(1, true));
        let start = Instant::now();
        let snap = settled(&current);
        let waited = start.elapsed();
        assert!(snap.orders_pending, "the only snapshot there is");
        assert!(waited >= SETTLE_LIMIT);
        // The owner's bound: a search waits under 100 ms for a merge. The
        // upper check only says it gave up instead of hanging: a busy test
        // runner can oversleep the last 200 µs step by far more than 50 ms.
        assert_eq!(SETTLE_LIMIT, Duration::from_millis(100));
        assert!(waited < Duration::from_secs(1), "waited {waited:?}");
    }
}
