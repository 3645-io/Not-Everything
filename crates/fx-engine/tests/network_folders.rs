//! Network folders in the engine (runs 6.1 and 6.2): folders on network
//! shares the user adds, indexed from their listings on a thread of their
//! own, kept through the disk's change batches and rescans, hidden while
//! their share is away.
//!
//! API under test:
//! - `Engine::start_network_folders(NetworkSetup)`: `NetworkSetup::new(
//!   reader, mounts)` with `with_saved`, `with_clock`, `with_walk_options`,
//!   `with_mount_poll`; until it is called, network entries are hidden;
//! - `Engine::add_network_folder(path) -> Result<FolderId, NetworkError>`,
//!   `remove_network_folder(id)`, `set_network_schedule(id, schedule)`,
//!   `rescan_network_folder(id)`, `rescan_network_folders()`,
//!   `set_expensive_network(bool)`;
//! - `Engine::network_folders() -> Vec<FolderView>` (the settings' list),
//!   `network_status() -> Option<String>` ("Rescanning Media… 42,000
//!   items"), `saved_network_folders()`, `subscribe_network()`.
//!
//! Contract pinned here:
//! - A folder added on a mounted share is walked at once; its entries hang
//!   off the share's mount point in the volumes folder, which replaces the
//!   folder the disk scanner lists there, and are searchable.
//! - During a rescan the old entries stay searchable; what the walk didn't
//!   list goes only once it finished.
//! - A share that is unmounted has its entries hidden from searches and
//!   kept in the index, through the disk's change batches and rescans;
//!   mounted again they are shown, with no walk unless one is due.
//! - A share that stops answering (a read past the walker's limit) has its
//!   entries hidden and kept.
//! - The folder rules apply inside shares, both ways.
//! - A removed folder's entries leave the index.
//! - Folders restored from the settings are hidden until their share is
//!   mounted, and walked again on their schedule.

mod common;

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use common::{FakeSource, FakeTree, config, rel_path, start, wait_for};
use fx_engine::network_jobs::{FolderId, FolderState};
use fx_engine::schedule::{FakeClock, Schedule};
use fx_engine::{Engine, EngineSnapshot, NetworkError, NetworkSetup, QueryOptions};
use fx_fs::FolderRules;
use fx_fs::network::{DirReader, ListedEntry, Listing, MountedShare, ShareMounts, WalkOptions};
use fx_index::Index;
use fx_model::{Change, EntryKind, StartOutcome};
use fx_sort::{Direction, SortKey};

const VOLUMES: &str = "/vol/Volumes";
const MOUNT: &str = "/vol/Volumes/Media";
const KEY: &str = "nas.local/media";
/// 2026-12-01 10:00 UTC.
const START: i64 = 1_796_119_200;

/// A gate a read waits at while it is closed.
#[derive(Default)]
struct Gate {
    closed: Mutex<bool>,
    opened: Condvar,
}

impl Gate {
    fn close(&self) {
        *self.closed.lock().unwrap() = true;
    }

    fn open(&self) {
        *self.closed.lock().unwrap() = false;
        self.opened.notify_all();
    }

    fn wait(&self) {
        let mut closed = self.closed.lock().unwrap();
        while *closed {
            closed = self.opened.wait(closed).unwrap();
        }
    }
}

/// An in-memory share mounted at `MOUNT`: folders by path, each with its
/// entries. Reads of `hang_on` wait at the gate.
struct FakeShare {
    dirs: Mutex<BTreeMap<PathBuf, Vec<ListedEntry>>>,
    hang_on: Mutex<Option<PathBuf>>,
    gate: Gate,
    reads: AtomicUsize,
    next_id: AtomicUsize,
}

impl FakeShare {
    fn new() -> Arc<FakeShare> {
        let share = Arc::new(FakeShare {
            dirs: Mutex::new(BTreeMap::new()),
            hang_on: Mutex::new(None),
            gate: Gate::default(),
            reads: AtomicUsize::new(0),
            next_id: AtomicUsize::new(100),
        });
        share
            .dirs
            .lock()
            .unwrap()
            .insert(PathBuf::from(MOUNT), Vec::new());
        share.mkdir("Films");
        share.mkdir("Shows");
        share.mkdir("Shows/Season 1");
        for n in 0..3 {
            share.touch(&format!("Films/movie{n}.mkv"));
            share.touch(&format!("Films/movie{n}.nfo"));
            share.touch(&format!("Shows/Season 1/episode{n}.mkv"));
        }
        share
    }

    fn add(&self, rel: &str, kind: EntryKind) {
        let path = Path::new(MOUNT).join(rel);
        let parent = path.parent().unwrap().to_path_buf();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) as u64;
        let mut dirs = self.dirs.lock().unwrap();
        dirs.get_mut(&parent)
            .expect("parent folder")
            .push(ListedEntry {
                name: name.into(),
                kind,
                size: if kind == EntryKind::File {
                    1_000 + id
                } else {
                    0
                },
                modified: 1_790_000_000,
                created: 1_780_000_000,
                file_id: id,
                flags: 0,
                enter: kind == EntryKind::Dir,
            });
        if kind == EntryKind::Dir {
            dirs.insert(path, Vec::new());
        }
    }

    fn mkdir(&self, rel: &str) {
        self.add(rel, EntryKind::Dir);
    }

    fn touch(&self, rel: &str) {
        self.add(rel, EntryKind::File);
    }

    fn remove(&self, rel: &str) {
        let path = Path::new(MOUNT).join(rel);
        let parent = path.parent().unwrap().to_path_buf();
        let name = path.file_name().unwrap().to_os_string();
        let mut dirs = self.dirs.lock().unwrap();
        dirs.get_mut(&parent).unwrap().retain(|e| e.name != name);
    }

    fn hang_on(&self, rel: Option<&str>) {
        *self.hang_on.lock().unwrap() = rel.map(|r| Path::new(MOUNT).join(r));
    }

    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }
}

impl DirReader for FakeShare {
    fn list(&self, dir: &Path) -> io::Result<Listing> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        let hang = self.hang_on.lock().unwrap().as_deref() == Some(dir);
        if hang {
            self.gate.wait();
        }
        match self.dirs.lock().unwrap().get(dir) {
            Some(entries) => Ok(Listing {
                dev: 0x3000_0001,
                entries: entries.clone(),
            }),
            None => Err(io::Error::from(io::ErrorKind::NotFound)),
        }
    }
}

/// The mount table: the share mounted at `MOUNT`, or nothing.
#[derive(Default)]
struct FakeMounts {
    mounted: Mutex<Vec<MountedShare>>,
}

impl FakeMounts {
    fn new(mounted: bool) -> Arc<FakeMounts> {
        let mounts = Arc::new(FakeMounts::default());
        mounts.set(mounted);
        mounts
    }

    fn set(&self, mounted: bool) {
        let mut list = self.mounted.lock().unwrap();
        list.clear();
        if mounted {
            list.push(MountedShare {
                key: KEY.to_string(),
                server: "nas.local".to_string(),
                name: "Media".to_string(),
                mount_point: PathBuf::from(MOUNT),
            });
        }
    }
}

impl ShareMounts for FakeMounts {
    fn mounted(&self) -> io::Result<Vec<MountedShare>> {
        Ok(self.mounted.lock().unwrap().clone())
    }
}

/// The disk: `/vol/Volumes/Media` as the disk scanner lists a mount point
/// (a plain folder on the local volume), and a local file.
fn disk() -> FakeTree {
    let tree = FakeTree::new();
    tree.mkdir(VOLUMES);
    tree.mkdir(MOUNT);
    tree.touch("/vol/home.txt", 1);
    tree
}

struct Rig {
    engine: Engine,
    tree: FakeTree,
    source: FakeSource,
    share: Arc<FakeShare>,
    mounts: Arc<FakeMounts>,
    clock: Arc<FakeClock>,
}

fn setup(
    share: &Arc<FakeShare>,
    mounts: &Arc<FakeMounts>,
    clock: &Arc<FakeClock>,
    read_timeout: Duration,
) -> NetworkSetup {
    NetworkSetup::new(
        Arc::clone(share) as Arc<dyn DirReader>,
        Arc::clone(mounts) as Arc<dyn ShareMounts>,
    )
    .with_clock(Arc::clone(clock) as Arc<dyn fx_engine::schedule::Clock>)
    .with_walk_options(WalkOptions {
        read_timeout,
        chunk: 4,
    })
    .with_mount_poll(Duration::from_millis(10))
}

fn rig() -> Rig {
    rig_with(Duration::from_secs(10))
}

/// [`rig`] with the walker's limit on one read.
fn rig_with(read_timeout: Duration) -> Rig {
    let tree = disk();
    let source = FakeSource::new(StartOutcome::Resumed);
    let engine = start(
        &tree,
        &source,
        tree.build_index(),
        config().with_volumes_folder(VOLUMES),
    );
    let share = FakeShare::new();
    let mounts = FakeMounts::new(true);
    let clock = Arc::new(FakeClock::new(START, 0));
    engine
        .start_network_folders(setup(&share, &mounts, &clock, read_timeout))
        .expect("started");
    Rig {
        engine,
        tree,
        source,
        share,
        mounts,
        clock,
    }
}

/// Paths (relative to the root) of what a search for `query` finds.
fn found(engine: &Engine, query: &str) -> Vec<String> {
    let page = engine
        .search(
            query,
            QueryOptions::default(),
            SortKey::Path,
            Direction::Ascending,
            0,
            1_000,
        )
        .expect("search");
    let snap = engine.snapshot();
    let idx = snap.index();
    page.ids
        .iter()
        .filter_map(|&id| rel_path(&snap, idx.key(fx_model::EntryId(id))))
        .collect()
}

/// Paths (relative to the root) of every live entry, hidden or not.
fn indexed(snap: &EngineSnapshot) -> Vec<String> {
    let idx = snap.index();
    let mut paths: Vec<String> = idx
        .live_ids()
        .filter_map(|id| rel_path(snap, idx.key(id)))
        .collect();
    paths.sort();
    paths
}

fn wait_until(what: &str, mut cond: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !cond() {
        assert!(Instant::now() < end, "timed out waiting for: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn state(engine: &Engine, id: FolderId) -> FolderState {
    engine
        .network_folders()
        .into_iter()
        .find(|v| v.id == id)
        .expect("listed")
        .state
}

fn scanned(engine: &Engine, id: FolderId) -> u64 {
    engine
        .network_folders()
        .into_iter()
        .find(|v| v.id == id)
        .and_then(|v| v.last_scan)
        .map_or(0, |l| l.items)
}

/// Adds the share's root and waits for its first walk.
fn add_media(r: &Rig) -> FolderId {
    let id = r
        .engine
        .add_network_folder(Path::new(MOUNT))
        .expect("added");
    wait_until("the first walk", || scanned(&r.engine, id) > 0);
    wait_until("the episodes are searchable", || {
        found(&r.engine, "episode").len() == 3
    });
    id
}

#[test]
fn a_folder_added_on_a_share_mounted_before_is_walked_at_once() {
    let r = rig();
    // The network thread has read the mount table, with no folder on the
    // share yet.
    std::thread::sleep(Duration::from_millis(100));
    let id = add_media(&r);
    assert_eq!(scanned(&r.engine, id), 12);
}

#[test]
fn a_folder_on_a_share_is_walked_into_the_index_and_searchable() {
    let r = rig();
    assert!(matches!(
        r.engine.add_network_folder(Path::new("/vol/elsewhere")),
        Err(NetworkError::NotOnAShare)
    ));
    let id = add_media(&r);
    assert_eq!(scanned(&r.engine, id), 12);
    assert_eq!(
        found(&r.engine, "movie1"),
        [
            "Volumes/Media/Films/movie1.mkv",
            "Volumes/Media/Films/movie1.nfo"
        ]
    );
    assert_eq!(
        found(&r.engine, "episode2"),
        ["Volumes/Media/Shows/Season 1/episode2.mkv"]
    );
    // The share's folder replaced the one the disk scanner lists there.
    let snap = r.engine.snapshot();
    let all = indexed(&snap);
    assert_eq!(all.iter().filter(|p| *p == "Volumes/Media").count(), 1);
    assert!(all.contains(&"home.txt".to_string()));
    drop(snap);
    // The settings' list and the status line.
    let view = r.engine.network_folders();
    assert_eq!(view.len(), 1);
    assert_eq!(view[0].label, "Media");
    assert_eq!(view[0].share, "Media");
    assert_eq!(view[0].mounted_at.as_deref(), Some(Path::new(MOUNT)));
    assert_eq!(view[0].schedule, Schedule::DEFAULT);
    assert_eq!(view[0].state, FolderState::Ready);
    assert_eq!(r.engine.network_status(), None);
    assert_eq!(r.engine.saved_network_folders().len(), 1);
    // A folder inside it overlaps.
    assert!(matches!(
        r.engine.add_network_folder(&Path::new(MOUNT).join("Films")),
        Err(NetworkError::Overlaps(_))
    ));
}

#[test]
fn old_entries_stay_searchable_during_a_rescan_and_what_went_goes_after() {
    let r = rig();
    let id = add_media(&r);
    let updates = r.engine.subscribe_network();
    r.share.remove("Films/movie0.mkv");
    r.share.touch("new-movie.mkv");
    r.share.gate.close();
    r.share.hang_on(Some("Shows/Season 1"));
    r.engine.rescan_network_folder(id);
    wait_until(
        "the walk reaches the stuck folder",
        || matches!(state(&r.engine, id), FolderState::Scanning { listed, .. } if listed >= 4),
    );
    // Mid-walk: the new entry is in, the removed one still searchable.
    wait_until("the new movie is searchable", || {
        !found(&r.engine, "new-movie").is_empty()
    });
    assert_eq!(
        found(&r.engine, "movie0.mkv"),
        ["Volumes/Media/Films/movie0.mkv"]
    );
    assert_eq!(found(&r.engine, "episode").len(), 3);
    let status = r.engine.network_status().expect("a status while scanning");
    assert!(status.starts_with("Rescanning Media…"), "{status}");
    assert!(updates.try_iter().count() > 0, "subscribers are told");
    r.share.gate.open();
    wait_until("the removed movie goes", || {
        found(&r.engine, "movie0.mkv").is_empty()
    });
    assert_eq!(found(&r.engine, "episode").len(), 3);
    assert_eq!(found(&r.engine, "new-movie").len(), 1);
    wait_until("the folder is ready", || {
        state(&r.engine, id) == FolderState::Ready
    });
    assert_eq!(scanned(&r.engine, id), 12);
}

#[test]
fn an_unmounted_share_is_hidden_kept_through_disk_rescans_and_shown_again_without_a_walk() {
    let r = rig();
    let id = add_media(&r);
    let reads = r.share.reads();
    // Unmounted: the mount point goes from the disk too.
    r.mounts.set(false);
    r.tree.remove(MOUNT);
    r.source.push(vec![
        Change::CheckPath(PathBuf::from(MOUNT)),
        Change::RescanSubtree(PathBuf::from(VOLUMES)),
    ]);
    wait_until("the share's entries are hidden", || {
        found(&r.engine, "episode").is_empty()
    });
    assert_eq!(state(&r.engine, id), FolderState::NotConnected);
    // A full rescan of the disk, too.
    r.source.push(vec![Change::RescanVolume]);
    wait_for(&r.engine, "the full rescan", |s| {
        indexed(s).contains(&"home.txt".to_string()) && s.generation() > 0
    });
    std::thread::sleep(Duration::from_millis(100));
    let snap = r.engine.snapshot();
    let all = indexed(&snap);
    assert!(
        all.contains(&"Volumes/Media/Shows/Season 1/episode1.mkv".to_string()),
        "kept in the index: {all:?}"
    );
    drop(snap);
    assert!(found(&r.engine, "movie").is_empty());
    // Mounted again: shown, and no walk (none is due).
    r.tree.mkdir(MOUNT);
    r.source
        .push(vec![Change::RescanSubtree(PathBuf::from(VOLUMES))]);
    r.mounts.set(true);
    wait_until("the share's entries are back", || {
        found(&r.engine, "episode").len() == 3
    });
    assert_eq!(
        found(&r.engine, "movie1.mkv"),
        ["Volumes/Media/Films/movie1.mkv"]
    );
    assert_eq!(state(&r.engine, id), FolderState::Ready);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(r.share.reads(), reads, "no walk on return");
    let snap = r.engine.snapshot();
    assert_eq!(
        indexed(&snap)
            .iter()
            .filter(|p| *p == "Volumes/Media")
            .count(),
        1
    );
}

#[test]
fn a_share_that_stops_answering_is_hidden_and_keeps_its_entries() {
    let r = rig_with(Duration::from_millis(300));
    let id = add_media(&r);
    r.share.gate.close();
    r.share.hang_on(Some("Films"));
    r.engine.rescan_network_folder(id);
    wait_until("not answering", || {
        matches!(state(&r.engine, id), FolderState::NotAnswering { .. })
    });
    wait_until("hidden", || found(&r.engine, "episode").is_empty());
    // The root's listing came before the read that hung.
    assert!(r.engine.network_folders()[0].stopped_after > 0);
    let snap = r.engine.snapshot();
    assert!(indexed(&snap).contains(&"Volumes/Media/Films/movie2.nfo".to_string()));
    drop(snap);
    // Searches never wait on the share.
    let t = Instant::now();
    let _ = found(&r.engine, "movie");
    assert!(t.elapsed() < Duration::from_millis(200));
    r.share.hang_on(None);
    r.share.gate.open();
    // Rescan Now tries again at once, and the entries come back.
    r.engine.rescan_network_folder(id);
    wait_until("shown again", || found(&r.engine, "episode").len() == 3);
    wait_until("ready", || state(&r.engine, id) == FolderState::Ready);
}

#[test]
fn folder_rules_apply_inside_shares_both_ways() {
    let r = rig();
    add_media(&r);
    let reads = r.share.reads();
    let rules = FolderRules {
        patterns: vec!["*.nfo".to_string()],
        ..FolderRules::default()
    };
    r.engine.set_folder_rules(rules).expect("valid rules");
    wait_until("the .nfo files leave", || {
        found(&r.engine, ".nfo").is_empty()
    });
    assert_eq!(found(&r.engine, "movie").len(), 3);
    // Taken out with no walk of the share.
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(r.share.reads(), reads);
    // A rescan keeps them out.
    let id = r.engine.network_folders()[0].id;
    r.engine.rescan_network_folder(id);
    wait_until("rescanned", || r.share.reads() > reads + 3);
    wait_until("ready", || state(&r.engine, id) == FolderState::Ready);
    assert!(found(&r.engine, ".nfo").is_empty());
    // Without the pattern they come back: the share is walked again.
    r.engine
        .set_folder_rules(FolderRules::default())
        .expect("valid rules");
    wait_until("the .nfo files are back", || {
        found(&r.engine, ".nfo").len() == 3
    });
    // A folder left out inside the share goes, and comes back.
    let shows = PathBuf::from(MOUNT).join("Shows");
    r.engine
        .set_folder_rules(FolderRules {
            left_out: vec![shows],
            ..FolderRules::default()
        })
        .expect("valid rules");
    wait_until("the shows leave", || found(&r.engine, "episode").is_empty());
    r.engine
        .set_folder_rules(FolderRules::default())
        .expect("valid rules");
    wait_until("the shows are back", || {
        found(&r.engine, "episode").len() == 3
    });
}

#[test]
fn a_removed_folder_leaves_the_index() {
    let r = rig();
    let id = add_media(&r);
    assert!(r.engine.remove_network_folder(id));
    wait_for(&r.engine, "the share's entries go", |s| {
        !indexed(s).iter().any(|p| p.starts_with("Volumes/Media/"))
    });
    assert!(r.engine.network_folders().is_empty());
    assert!(!r.engine.remove_network_folder(id));
    let snap = r.engine.snapshot();
    assert!(indexed(&snap).contains(&"home.txt".to_string()));
}

#[test]
fn two_folders_on_one_share_share_the_folders_above_them() {
    let r = rig();
    let films = r
        .engine
        .add_network_folder(&Path::new(MOUNT).join("Films"))
        .expect("added");
    let season = r
        .engine
        .add_network_folder(&Path::new(MOUNT).join("Shows/Season 1"))
        .expect("added");
    wait_until("both walked", || {
        scanned(&r.engine, films) == 6 && scanned(&r.engine, season) == 3
    });
    wait_until("searchable", || {
        found(&r.engine, "movie").len() == 6 && found(&r.engine, "episode").len() == 3
    });
    let snap = r.engine.snapshot();
    let all = indexed(&snap);
    assert_eq!(
        all.iter().filter(|p| *p == "Volumes/Media").count(),
        1,
        "{all:?}"
    );
    assert!(all.contains(&"Volumes/Media/Shows/Season 1/episode0.mkv".to_string()));
    drop(snap);
    // Removing one keeps the other, and the folder above it.
    assert!(r.engine.remove_network_folder(films));
    wait_until("the films go", || found(&r.engine, "movie").is_empty());
    assert_eq!(found(&r.engine, "episode").len(), 3);
}

#[test]
fn a_due_scheduled_rescan_runs_and_an_expensive_network_holds_it() {
    let r = rig();
    let id = add_media(&r);
    r.engine.set_network_schedule(id, Schedule::every(6));
    r.engine.set_expensive_network(true);
    let reads = r.share.reads();
    r.clock.advance(7 * 3600);
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(r.share.reads(), reads, "held on an expensive network");
    r.share.touch("Films/later.mkv");
    r.engine.set_expensive_network(false);
    wait_until("the scheduled rescan", || {
        !found(&r.engine, "later").is_empty()
    });
}

#[test]
fn restored_folders_are_hidden_until_their_share_is_mounted() {
    let first = rig();
    let id = add_media(&first);
    let saved = first.engine.saved_network_folders();
    let index_snap = first.engine.snapshot();
    // The next launch, from the same index, with the share away.
    let mut index = Index::new();
    let idx = index_snap.index();
    let mut ids: Vec<_> = idx.live_ids().collect();
    // Parents before children.
    ids.sort_by_key(|&id| {
        let mut depth = 0;
        let mut cur = id;
        while !idx.parent(cur).is_none() {
            depth += 1;
            cur = idx.parent(cur);
        }
        depth
    });
    for i in ids {
        let key = idx.key(i);
        let mut e = common::snapshot_entries(&index_snap)
            .remove(&key)
            .expect("entry");
        if idx.parent(i).is_none() {
            e.parent = None;
        }
        index.upsert(e).expect("upsert");
    }
    drop(index_snap);
    let source = FakeSource::new(StartOutcome::Resumed);
    let engine = start(
        &first.tree,
        &source,
        index,
        config().with_volumes_folder(VOLUMES),
    );
    // Not started: hidden.
    assert!(found(&engine, "episode").is_empty());
    let mounts = FakeMounts::new(false);
    let reads = first.share.reads();
    engine
        .start_network_folders(
            setup(&first.share, &mounts, &first.clock, Duration::from_secs(10)).with_saved(saved),
        )
        .expect("started");
    wait_until("not connected", || {
        state(&engine, id) == FolderState::NotConnected
    });
    std::thread::sleep(Duration::from_millis(100));
    assert!(found(&engine, "episode").is_empty());
    mounts.set(true);
    wait_until("shown", || found(&engine, "episode").len() == 3);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(first.share.reads(), reads, "not due: no walk");
}

#[test]
fn folders_are_saved_beside_the_store_and_restored_from_there() {
    let dir = std::env::temp_dir().join(format!("fx-network-store-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let store = dir.join("root.store");
    let saved_file = dir.join("root.store.network");
    let tree = disk();
    let share = FakeShare::new();
    let mounts = FakeMounts::new(true);
    let clock = Arc::new(FakeClock::new(START, 0));
    // Opened from the store, as the app opens it.
    let open = |source: &FakeSource| {
        Engine::open(
            config()
                .with_volumes_folder(VOLUMES)
                .with_store_path(&store),
            source.clone(),
            tree.clone(),
            tree.clone(),
        )
        .expect("engine opens")
    };

    let source = FakeSource::new(StartOutcome::Resumed);
    let engine = open(&source);
    engine
        .start_network_folders(setup(&share, &mounts, &clock, Duration::from_secs(10)))
        .expect("started");
    // The first scan's save is done before the walk.
    wait_until("the first scan saved", || store.exists());
    std::thread::sleep(Duration::from_millis(1_100));
    let walked_at = std::time::SystemTime::now();
    let id = engine.add_network_folder(Path::new(MOUNT)).expect("added");
    engine.set_network_schedule(id, Schedule::every(6));
    wait_until("scanned", || {
        engine
            .network_folders()
            .first()
            .is_some_and(|v| v.last_scan.is_some() && v.state == FolderState::Ready)
    });
    let before = engine.saved_network_folders();
    wait_until("saved beside the store", || {
        std::fs::read(&saved_file).is_ok_and(|b| {
            String::from_utf8_lossy(&b).contains("every:6") && b.ends_with(b"\t12\n")
        })
    });
    // The walk is saved in the store at once: no quit save needed.
    wait_until("the walk saved in the store", || {
        std::fs::metadata(&store)
            .and_then(|m| m.modified())
            .is_ok_and(|t| t > walked_at)
    });
    drop(engine);

    // The next launch: the same folder, volume, schedule and last scan,
    // shown from the store with no walk.
    let reads = share.reads();
    let source = FakeSource::new(StartOutcome::Resumed);
    let engine = open(&source);
    engine
        .start_network_folders(setup(&share, &mounts, &clock, Duration::from_secs(10)))
        .expect("started");
    assert_eq!(engine.saved_network_folders(), before);
    wait_until("shown", || found(&engine, "episode").len() == 3);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(share.reads(), reads, "not due: no walk");

    // Removed: the file says so.
    assert!(engine.remove_network_folder(id));
    wait_until("saved without it", || {
        std::fs::read(&saved_file).is_ok_and(|b| b.iter().filter(|&&c| c == b'\n').count() == 1)
    });
    engine.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}
